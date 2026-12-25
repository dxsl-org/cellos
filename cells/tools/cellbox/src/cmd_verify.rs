//! `verify`: CellProof formal verification CLI client & local integrity/anti-cheat inspector.
//!
//! Keeps `/bin/cellbox` lightweight and free of ambient network authority (`ADR-0028` D04, D11):
//! heavy SMT/theorem solvers run in an isolated `cellproof-daemon` worker over `wire::verify`
//! (`CPW1`), while `cellbox verify` handles spec locking, instant lexical anti-cheat & subset
//! preflight, `CPW1` request bundling, typed reply formatting (`--json` or aligned table), and
//! 64-byte `.note.cellproof` ELF/receipt inspection.
//!
//! Exit status: 0 verified/passed, 1 verification/policy refusal, 2 usage error.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::cmd_fs::vfs_write_chunked;
use crate::cmd_text::{fail, out, read_operand, USAGE as USAGE_CODE};
use crate::cmd_util::{hex, parse_check_line};
use text_engine::pipeline::{Item, PipelineError, RowSource, Value};
use wire::verify::{
    AssuranceLevelWire, VerifyJobReply, VerifyJobRequest, VerifyLanguage, VerifyTargetTier,
    VerifyVerdict, PROOF_NOTE_LEN,
};

pub const USAGE: &str = "usage: verify init LANG [DIR] | verify lock-spec SPEC [--out LOCK] | \
verify scan [--lang LANG] [--json] FILE... | \
verify pack-job ENTRY --spec SPEC --lock LOCK [--lang LANG] [--fn FN] [--tier L2|L3|L4|V4] \
[--extra FILE]... [--allow-partial] -o OUT.cpw1 | \
verify check ENTRY --spec SPEC [--lock LOCK] [--worker HOST:PORT] [--lang LANG] [--fn FN] \
[--tier L2|L3|L4|V4] [--extra FILE]... [--allow-partial] [-o REPLY.cpw1] [--json] | \
verify submit HOST:PORT REQ.cpw1 [-o REPLY.cpw1] [--allow-partial] [--json] | \
verify inspect-reply REPLY.cpw1 [--allow-partial] [--records] [--json] | \
verify receipt ELF_OR_NOTE_OR_JSON [--require V1|V2|V3|V4] [--allow-partial] [--records] [--json]";

const NOTE_MAGIC: &[u8; 4] = b"CPRF";
const NOTE_SECTION_NAME: &[u8] = b".note.cellproof";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedResidual {
    pub assumption_id: String,
    pub file: String,
    pub line_start: u32,
    pub line_end: u32,
    pub reason: String,
    pub approver: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedProofReceipt {
    pub target_name: String,
    pub language: String,
    pub assurance: AssuranceLevelWire,
    pub anticheat_passed: bool,
    pub vacuity_passed: bool,
    pub has_residuals: bool,
    pub proved_count: u16,
    pub total_count: u16,
    pub receipt_sha256_hex: String,
    pub spec_prefix_hex: String,
    pub residuals: Vec<DecodedResidual>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedProofNote {
    pub assurance: AssuranceLevelWire,
    pub anticheat_passed: bool,
    pub vacuity_passed: bool,
    pub has_residuals: bool,
    pub proved_count: u16,
    pub total_count: u16,
    pub receipt_sha256_hex: String,
    pub spec_prefix_hex: String,
}

/// Decode and validate a 64-byte `.note.cellproof` binary payload (`CPRF` v1).
pub fn decode_proof_note(blob: &[u8]) -> Result<DecodedProofNote, &'static str> {
    if blob.len() != PROOF_NOTE_LEN {
        return Err("note length is not 64 bytes");
    }
    if &blob[0..4] != NOTE_MAGIC {
        return Err("bad .note.cellproof magic");
    }
    if blob[4] != 1 {
        return Err("unsupported .note.cellproof version");
    }
    let assurance = AssuranceLevelWire::from_wire(blob[5]).ok_or("unknown assurance level code")?;
    let flags = u16::from_le_bytes([blob[6], blob[7]]);
    let proved_count = u16::from_le_bytes([blob[8], blob[9]]);
    let total_count = u16::from_le_bytes([blob[10], blob[11]]);
    let reserved = u32::from_le_bytes([blob[12], blob[13], blob[14], blob[15]]);
    if reserved != 0 || (flags & !0x7) != 0 {
        return Err("non-zero reserved bits in .note.cellproof");
    }
    let anticheat_passed = (flags & 1) != 0;
    let vacuity_passed = (flags & 2) != 0;
    let has_residuals = (flags & 4) != 0;
    match assurance {
        AssuranceLevelWire::V1
        | AssuranceLevelWire::V2
        | AssuranceLevelWire::V3
        | AssuranceLevelWire::V4 => {
            if !anticheat_passed
                || !vacuity_passed
                || has_residuals
                || total_count == 0
                || proved_count != total_count
            {
                return Err("inconsistent flags/counts for full V1..V4 proof note");
            }
        }
        AssuranceLevelWire::PartialVerified => {
            if !anticheat_passed
                || !vacuity_passed
                || !has_residuals
                || proved_count == 0
                || proved_count >= total_count
            {
                return Err("PartialVerified note must carry residuals and proved < total (<100%)");
            }
        }
        AssuranceLevelWire::V0 => {}
    }
    Ok(DecodedProofNote {
        assurance,
        anticheat_passed,
        vacuity_passed,
        has_residuals,
        proved_count,
        total_count,
        receipt_sha256_hex: hex(&blob[16..48]),
        spec_prefix_hex: hex(&blob[48..64]),
    })
}

fn j_skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

fn j_parse_hex4(bytes: &[u8], i: usize) -> Option<u16> {
    if i + 4 > bytes.len() {
        return None;
    }
    let mut v = 0u16;
    for &b in &bytes[i..i + 4] {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        v = (v << 4) | d;
    }
    Some(v)
}

fn j_parse_str(s: &str, i: &mut usize) -> Result<String, &'static str> {
    let bytes = s.as_bytes();
    j_skip_ws(bytes, i);
    if *i >= bytes.len() || bytes[*i] != b'"' {
        return Err("expected JSON string");
    }
    *i += 1;
    let mut out = String::new();
    while *i < bytes.len() {
        let b = bytes[*i];
        if b == b'"' {
            *i += 1;
            return Ok(out);
        }
        if b == b'\\' {
            *i += 1;
            if *i >= bytes.len() {
                return Err("unterminated escape in JSON string");
            }
            match bytes[*i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{08}'),
                b'f' => out.push('\u{0c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let code = j_parse_hex4(bytes, *i + 1).ok_or("bad \\u escape")?;
                    *i += 4;
                    let ch = char::from_u32(u32::from(code)).ok_or("invalid unicode scalar")?;
                    out.push(ch);
                }
                _ => return Err("invalid JSON escape"),
            }
            *i += 1;
            continue;
        }
        let ch = s[*i..].chars().next().ok_or("invalid utf8")?;
        out.push(ch);
        *i += ch.len_utf8();
    }
    Err("unterminated JSON string")
}

fn j_parse_u64(s: &str, i: &mut usize) -> Result<u64, &'static str> {
    let bytes = s.as_bytes();
    j_skip_ws(bytes, i);
    let start = *i;
    while *i < bytes.len() && bytes[*i].is_ascii_digit() {
        *i += 1;
    }
    if *i == start {
        return Err("expected JSON integer");
    }
    s[start..*i].parse::<u64>().map_err(|_| "integer overflow")
}

fn j_parse_bool(s: &str, i: &mut usize) -> Result<bool, &'static str> {
    let bytes = s.as_bytes();
    j_skip_ws(bytes, i);
    if s[*i..].starts_with("true") {
        *i += 4;
        Ok(true)
    } else if s[*i..].starts_with("false") {
        *i += 5;
        Ok(false)
    } else {
        Err("expected JSON boolean")
    }
}

fn j_skip_val(s: &str, i: &mut usize) -> Result<(), &'static str> {
    let bytes = s.as_bytes();
    j_skip_ws(bytes, i);
    if *i >= bytes.len() {
        return Err("unexpected EOF in JSON");
    }
    match bytes[*i] {
        b'"' => {
            let _ = j_parse_str(s, i)?;
            Ok(())
        }
        b'{' | b'[' => {
            let open = bytes[*i];
            let close = if open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            while *i < bytes.len() {
                if bytes[*i] == b'"' {
                    let _ = j_parse_str(s, i)?;
                    continue;
                }
                if bytes[*i] == open {
                    depth += 1;
                } else if bytes[*i] == close {
                    depth -= 1;
                    *i += 1;
                    if depth == 0 {
                        return Ok(());
                    }
                    continue;
                }
                *i += 1;
            }
            Err("unterminated JSON container")
        }
        _ => {
            let start = *i;
            while *i < bytes.len()
                && !matches!(bytes[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                *i += 1;
            }
            if *i == start {
                return Err("expected JSON scalar");
            }
            Ok(())
        }
    }
}

fn j_parse_residual_obj(s: &str, i: &mut usize) -> Result<DecodedResidual, &'static str> {
    let bytes = s.as_bytes();
    j_skip_ws(bytes, i);
    if *i >= bytes.len() || bytes[*i] != b'{' {
        return Err("residual item must be JSON object");
    }
    *i += 1;
    let mut id = String::new();
    let mut file = String::new();
    let mut line_start = 0u32;
    let mut line_end = 0u32;
    let mut reason = String::new();
    let mut approver = String::new();
    loop {
        j_skip_ws(bytes, i);
        if *i >= bytes.len() {
            return Err("unterminated residual object");
        }
        if bytes[*i] == b'}' {
            *i += 1;
            break;
        }
        let key = j_parse_str(s, i)?;
        j_skip_ws(bytes, i);
        if *i >= bytes.len() || bytes[*i] != b':' {
            return Err("expected ':' in residual object");
        }
        *i += 1;
        match key.as_str() {
            "assumption_id" => id = j_parse_str(s, i)?,
            "file" => file = j_parse_str(s, i)?,
            "line_start" => {
                line_start = u32::try_from(j_parse_u64(s, i)?).map_err(|_| "line_start overflow")?
            }
            "line_end" => {
                line_end = u32::try_from(j_parse_u64(s, i)?).map_err(|_| "line_end overflow")?
            }
            "reason" => reason = j_parse_str(s, i)?,
            "approver" => approver = j_parse_str(s, i)?,
            _ => j_skip_val(s, i)?,
        }
        j_skip_ws(bytes, i);
        if *i < bytes.len() && bytes[*i] == b',' {
            *i += 1;
        } else if *i < bytes.len() && bytes[*i] == b'}' {
            *i += 1;
            break;
        } else {
            return Err("malformed residual object");
        }
    }
    if id.is_empty()
        || file.is_empty()
        || reason.is_empty()
        || approver.is_empty()
        || line_start == 0
        || line_end < line_start
    {
        return Err("invalid residual_assumptions entry");
    }
    Ok(DecodedResidual {
        assumption_id: id,
        file,
        line_start,
        line_end,
        reason,
        approver,
    })
}

/// Decode and validate a `ProofReceipt` JSON (`*.proof.json`), including `residual_assumptions`.
pub fn decode_proof_json(raw: &[u8]) -> Result<DecodedProofReceipt, &'static str> {
    let s = core::str::from_utf8(raw).map_err(|_| "receipt JSON is not UTF-8")?;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    j_skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' {
        return Err("receipt JSON must be an object");
    }
    i += 1;

    let mut target_name = String::new();
    let mut language = String::new();
    let mut assurance: Option<AssuranceLevelWire> = None;
    let mut proved_count: Option<u16> = None;
    let mut total_count: Option<u16> = None;
    let mut anticheat_passed: Option<bool> = None;
    let mut vacuity_passed: Option<bool> = None;
    let mut spec_sha256 = String::new();
    let mut residuals: Vec<DecodedResidual> = Vec::new();

    loop {
        j_skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            return Err("unterminated receipt JSON object");
        }
        if bytes[i] == b'}' {
            break;
        }
        let key = j_parse_str(s, &mut i)?;
        j_skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' {
            return Err("expected ':' in receipt JSON");
        }
        i += 1;
        match key.as_str() {
            "target_name" => target_name = j_parse_str(s, &mut i)?,
            "language" => language = j_parse_str(s, &mut i)?,
            "assurance_level" => {
                let lvl_s = j_parse_str(s, &mut i)?;
                assurance = Some(parse_assurance(&lvl_s).ok_or("unknown assurance_level")?);
            }
            "proved_count" => {
                proved_count = Some(
                    u16::try_from(j_parse_u64(s, &mut i)?).map_err(|_| "proved_count overflow")?,
                );
            }
            "total_count" => {
                total_count = Some(
                    u16::try_from(j_parse_u64(s, &mut i)?).map_err(|_| "total_count overflow")?,
                );
            }
            "anticheat_passed" => anticheat_passed = Some(j_parse_bool(s, &mut i)?),
            "vacuity_passed" => vacuity_passed = Some(j_parse_bool(s, &mut i)?),
            "spec_sha256" => spec_sha256 = j_parse_str(s, &mut i)?,
            "residual_assumptions" => {
                j_skip_ws(bytes, &mut i);
                if i >= bytes.len() || bytes[i] != b'[' {
                    return Err("residual_assumptions must be an array");
                }
                i += 1;
                loop {
                    j_skip_ws(bytes, &mut i);
                    if i >= bytes.len() {
                        return Err("unterminated residual_assumptions array");
                    }
                    if bytes[i] == b']' {
                        i += 1;
                        break;
                    }
                    residuals.push(j_parse_residual_obj(s, &mut i)?);
                    j_skip_ws(bytes, &mut i);
                    if i < bytes.len() && bytes[i] == b',' {
                        i += 1;
                    } else if i < bytes.len() && bytes[i] == b']' {
                        i += 1;
                        break;
                    } else {
                        return Err("malformed residual_assumptions array");
                    }
                }
            }
            _ => j_skip_val(s, &mut i)?,
        }
        j_skip_ws(bytes, &mut i);
        if i < bytes.len() && bytes[i] == b',' {
            i += 1;
        } else if i < bytes.len() && bytes[i] == b'}' {
            break;
        } else {
            return Err("malformed receipt JSON object");
        }
    }

    let assurance = assurance.ok_or("missing assurance_level")?;
    let proved_count = proved_count.ok_or("missing proved_count")?;
    let total_count = total_count.ok_or("missing total_count")?;
    let anticheat_passed = anticheat_passed.ok_or("missing anticheat_passed")?;
    let vacuity_passed = vacuity_passed.ok_or("missing vacuity_passed")?;
    if spec_sha256.len() != 64 {
        return Err("missing or malformed spec_sha256");
    }
    let has_residuals = !residuals.is_empty();
    match assurance {
        AssuranceLevelWire::V1
        | AssuranceLevelWire::V2
        | AssuranceLevelWire::V3
        | AssuranceLevelWire::V4 => {
            if !anticheat_passed
                || !vacuity_passed
                || has_residuals
                || total_count == 0
                || proved_count != total_count
            {
                return Err("inconsistent flags/counts/residuals for full V1..V4 receipt");
            }
        }
        AssuranceLevelWire::PartialVerified => {
            if !anticheat_passed
                || !vacuity_passed
                || !has_residuals
                || proved_count == 0
                || proved_count >= total_count
            {
                return Err(
                    "PartialVerified receipt must carry residuals and proved < total (<100%)",
                );
            }
        }
        AssuranceLevelWire::V0 => {}
    }
    let receipt_sha256_hex = hex(&ostd::session::sha256(raw));
    Ok(DecodedProofReceipt {
        target_name,
        language,
        assurance,
        anticheat_passed,
        vacuity_passed,
        has_residuals,
        proved_count,
        total_count,
        receipt_sha256_hex,
        spec_prefix_hex: String::from(&spec_sha256[..32]),
        residuals,
    })
}

/// Extract `.note.cellproof` from an ELF64 LE binary if present.
pub fn extract_elf_proof_note(elf: &[u8]) -> Result<Option<[u8; PROOF_NOTE_LEN]>, &'static str> {
    if elf.len() < 0x40 || &elf[0..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Ok(None);
    }
    let shoff = u64::from_le_bytes(elf[0x28..0x30].try_into().unwrap()) as usize;
    let shentsize = u16::from_le_bytes([elf[0x3a], elf[0x3b]]) as usize;
    let shnum = u16::from_le_bytes([elf[0x3c], elf[0x3d]]) as usize;
    let shstrndx = u16::from_le_bytes([elf[0x3e], elf[0x3f]]) as usize;
    if shnum == 0 {
        return Ok(None);
    }
    if shentsize < 0x40 || shstrndx >= shnum || shoff.saturating_add(shentsize * shnum) > elf.len()
    {
        return Err("malformed ELF64 section header table");
    }
    let str_hdr = shoff + shstrndx * shentsize;
    let str_off =
        u64::from_le_bytes(elf[str_hdr + 0x18..str_hdr + 0x20].try_into().unwrap()) as usize;
    let str_sz =
        u64::from_le_bytes(elf[str_hdr + 0x20..str_hdr + 0x28].try_into().unwrap()) as usize;
    if str_off.saturating_add(str_sz) > elf.len() {
        return Err("malformed ELF64 .shstrtab bounds");
    }
    let strtab = &elf[str_off..str_off + str_sz];
    for i in 0..shnum {
        let at = shoff + i * shentsize;
        let name_off = u32::from_le_bytes(elf[at..at + 4].try_into().unwrap()) as usize;
        let sh_type = u32::from_le_bytes(elf[at + 4..at + 8].try_into().unwrap());
        if sh_type == 8 || name_off >= strtab.len() {
            continue;
        }
        let end = strtab[name_off..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| name_off + p)
            .unwrap_or(strtab.len());
        if &strtab[name_off..end] == NOTE_SECTION_NAME {
            let off = u64::from_le_bytes(elf[at + 0x18..at + 0x20].try_into().unwrap()) as usize;
            let sz = u64::from_le_bytes(elf[at + 0x20..at + 0x28].try_into().unwrap()) as usize;
            if off.saturating_add(sz) > elf.len() || sz != PROOF_NOTE_LEN {
                return Err("malformed .note.cellproof section size");
            }
            let mut arr = [0u8; PROOF_NOTE_LEN];
            arr.copy_from_slice(&elf[off..off + PROOF_NOTE_LEN]);
            return Ok(Some(arr));
        }
    }
    Ok(None)
}

fn parse_lang(name: &str) -> Option<VerifyLanguage> {
    match name {
        "rust" | "rs" => Some(VerifyLanguage::Rust),
        "c" => Some(VerifyLanguage::C),
        "cpp" | "c++" | "cxx" => Some(VerifyLanguage::Cpp),
        "zig" => Some(VerifyLanguage::Zig),
        "python" | "py" => Some(VerifyLanguage::Python),
        "lean" | "lean4" => Some(VerifyLanguage::Lean4Manual),
        _ => None,
    }
}

fn infer_lang(path: &str) -> Option<VerifyLanguage> {
    let ext = path.rsplit('.').next()?;
    if ext == path {
        return None;
    }
    parse_lang(ext)
}

fn parse_tier(name: &str) -> Option<VerifyTargetTier> {
    match name {
        "L2" | "l2" => Some(VerifyTargetTier::L2Bmc),
        "L3" | "l3" => Some(VerifyTargetTier::L3Contract),
        "L4" | "l4" => Some(VerifyTargetTier::L4Foundational),
        "V4" | "v4" => Some(VerifyTargetTier::V4BinaryX86),
        _ => None,
    }
}

fn parse_assurance(name: &str) -> Option<AssuranceLevelWire> {
    match name {
        "V0" => Some(AssuranceLevelWire::V0),
        "PartialVerified" | "partial" => Some(AssuranceLevelWire::PartialVerified),
        "V1" => Some(AssuranceLevelWire::V1),
        "V2" => Some(AssuranceLevelWire::V2),
        "V3" => Some(AssuranceLevelWire::V3),
        "V4" => Some(AssuranceLevelWire::V4),
        _ => None,
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFinding {
    pub file: String,
    pub line: usize,
    pub rule: &'static str,
    pub detail: &'static str,
}

fn has_word(hay: &str, word: &str) -> bool {
    let hb = hay.as_bytes();
    let wb = word.as_bytes();
    if wb.is_empty() || wb.len() > hb.len() {
        return false;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i + wb.len() <= hb.len() {
        if &hb[i..i + wb.len()] == wb {
            let prev_ok = i == 0 || !is_id(hb[i - 1]);
            let next_ok = i + wb.len() == hb.len() || !is_id(hb[i + wb.len()]);
            if prev_ok && next_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Fast, in-shell anti-cheat & subset preflight scanner (catches obvious cheats in < 1 ms).
pub fn preflight_scan_text(file: &str, lang: VerifyLanguage, text: &str) -> Vec<LocalFinding> {
    let mut out_v = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let ln = idx + 1;
        let trimmed = raw_line.trim();
        match lang {
            VerifyLanguage::Python => {
                if trimmed.to_ascii_lowercase().starts_with("# crosshair: off")
                    || trimmed.to_ascii_lowercase().starts_with("#crosshair: off")
                {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "PY_CROSSHAIR_OFF",
                        detail: "comment directive disabling CrossHair forbidden",
                    });
                }
                let code_part = raw_line.split('#').next().unwrap_or("");
                if has_word(code_part, "eval") || has_word(code_part, "exec") {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "PY_DYNAMIC_EXEC",
                        detail: "eval/exec forbidden in verified Monty-Python subset",
                    });
                }
            }
            VerifyLanguage::Lean4Manual => {
                let code_part = raw_line.split("--").next().unwrap_or("");
                if has_word(code_part, "sorry") || has_word(code_part, "admit") {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "LEAN_SORRY",
                        detail: "sorry/admit proof bypass forbidden",
                    });
                }
                if has_word(code_part, "axiom") {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "LEAN_USER_AXIOM",
                        detail: "unapproved user axiom declaration forbidden",
                    });
                }
            }
            VerifyLanguage::Rust => {
                let code_part = raw_line.split("//").next().unwrap_or("");
                if code_part.contains("verifier::admit")
                    || code_part.contains("verifier::external_body")
                    || code_part.contains("kani::assume(false)")
                {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "RUST_PROOF_BYPASS",
                        detail: "Verus/Kani proof bypass forbidden",
                    });
                }
            }
            VerifyLanguage::Zig => {
                let code_part = raw_line.split("//").next().unwrap_or("");
                if code_part.contains("@setRuntimeSafety(false)") {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "ZIG_SAFETY_OFF",
                        detail: "@setRuntimeSafety(false) forbidden without V3+ proof",
                    });
                }
            }
            VerifyLanguage::C | VerifyLanguage::Cpp => {
                let code_part = raw_line.split("//").next().unwrap_or("");
                if code_part.contains("__ESBMC_assume(0)")
                    || code_part.contains("__ESBMC_assume(false)")
                    || code_part.contains("__CPROVER_assume(0)")
                    || code_part.contains("__builtin_unreachable(")
                {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "C_ASSUME_FALSE",
                        detail: "vacuous BMC assume(0) / __builtin_unreachable forbidden",
                    });
                }
                if lang == VerifyLanguage::Cpp
                    && code_part.contains("extern \"C\"")
                    && code_part.contains('(')
                    && code_part.contains(')')
                    && !code_part.contains("noexcept")
                {
                    out_v.push(LocalFinding {
                        file: String::from(file),
                        line: ln,
                        rule: "CPP_ADR0034_NOEXCEPT",
                        detail: "extern \"C\" C++ entrypoint must be marked noexcept (ADR-0034)",
                    });
                }
            }
        }
    }
    out_v
}

pub fn format_reply_output(reply: &VerifyJobReply, as_json: bool) -> String {
    let ratio_bp = if reply.total_count > 0 {
        (u32::from(reply.proved_count) * 10_000) / u32::from(reply.total_count)
    } else {
        0
    };
    let pct_whole = ratio_bp / 100;
    let pct_frac = ratio_bp % 100;

    if as_json {
        let mut obs_json = String::new();
        for (i, ob) in reply.obligations.iter().enumerate() {
            if i > 0 {
                obs_json.push(',');
            }
            obs_json.push_str(&format!(
                "{{\"function\":\"{}\",\"kind\":\"{}\",\"status\":\"{}\",\"solver\":\"{}\",\"elapsed_ms\":{},\"detail\":\"{}\"}}",
                json_escape(&ob.function),
                ob.kind.as_str(),
                ob.status.as_str(),
                json_escape(&ob.solver),
                ob.elapsed_ms,
                json_escape(&ob.detail),
            ));
        }
        return format!(
            "{{\"job_id\":{},\"verdict\":\"{}\",\"assurance\":\"{}\",\"proved_count\":{},\"total_count\":{},\"verified_pct\":\"{}.{pct_frac:02}\",\"residual_count\":{},\"elapsed_ms\":{},\"summary\":\"{}\",\"counterexample\":\"{}\",\"obligations\":[{}]}}\n",
            reply.job_id,
            reply.verdict.as_str(),
            reply.assurance.as_str(),
            reply.proved_count,
            reply.total_count,
            pct_whole,
            reply.residual_count,
            reply.elapsed_ms,
            json_escape(&reply.summary),
            json_escape(&reply.counterexample),
            obs_json
        );
    }

    let mut s = format!(
        "VERDICT: {} | ASSURANCE: {} | OBLIGATIONS: {}/{} ({}.{:02}%) | RESIDUALS: {} | TIME: {} ms\n",
        reply.verdict.as_str(),
        reply.assurance.as_str(),
        reply.proved_count,
        reply.total_count,
        pct_whole,
        pct_frac,
        reply.residual_count,
        reply.elapsed_ms
    );
    if !reply.summary.is_empty() {
        s.push_str(&format!("SUMMARY: {}\n", reply.summary));
    }
    if !reply.counterexample.is_empty() {
        s.push_str(&format!("COUNTEREXAMPLE: {}\n", reply.counterexample));
    }
    if !reply.obligations.is_empty() {
        s.push_str(
            "FUNCTION                  KIND          STATUS          SOLVER            MS\n",
        );
        for ob in &reply.obligations {
            s.push_str(&format!(
                "{:<25} {:<13} {:<15} {:<17} {}\n",
                ob.function,
                ob.kind.as_str(),
                ob.status.as_str(),
                ob.solver,
                ob.elapsed_ms
            ));
        }
    }
    s
}

fn cmd_init(args: &[String]) -> i32 {
    if args.is_empty() || args.len() > 2 {
        return fail(USAGE, USAGE_CODE);
    }
    let Some(lang) = parse_lang(&args[0]) else {
        return fail(
            &format!("verify init: unsupported language '{}'", args[0]),
            USAGE_CODE,
        );
    };
    let dir = args.get(1).map(String::as_str).unwrap_or(".");
    let spec_path = format!("{dir}/spec.toml");
    let (src_name, src_body, spec_body) = match lang {
        VerifyLanguage::Rust => (
            "verified.rs",
            "use vstd::prelude::*;\nverus! {\npub fn clamp_u32(x: u32, hi: u32) -> (r: u32)\n    requires hi <= 10000,\n    ensures r <= hi,\n{ if x > hi { hi } else { x } }\n}\n",
            "function = \"clamp_u32\"\nrequires = \"hi <= 10000\"\nensures = \"r <= hi\"\n[params]\nx = \"u32\"\nhi = \"u32\"\n",
        ),
        VerifyLanguage::C => (
            "verified.c",
            "#include <stdint.h>\n/*$ requires quota <= 65536 && charge <= quota;\n    ensures result == quota - charge && result <= quota;\n$*/\nuint32_t debit_budget(uint32_t quota, uint32_t charge) { return quota - charge; }\n",
            "function = \"debit_budget\"\nrequires = \"quota <= 65536 && charge <= quota\"\n[params]\nquota = \"u32\"\ncharge = \"u32\"\n",
        ),
        VerifyLanguage::Cpp => (
            "verified.cpp",
            "#include <cstdint>\n#include <cassert>\nextern \"C\" uint32_t clamp_cpp(uint32_t x, uint32_t hi) noexcept {\n    uint32_t r = (x > hi) ? hi : x;\n    assert(r <= hi);\n    return r;\n}\n",
            "function = \"clamp_cpp\"\nrequires = \"hi <= 10000\"\n[params]\nx = \"u32\"\nhi = \"u32\"\n",
        ),
        VerifyLanguage::Zig => (
            "verified.zig",
            "pub export fn ring_next_slot(slot: u64, mask: u64) u64 {\n    if (mask == 0) return 0;\n    return (slot +% 1) & mask;\n}\n",
            "function = \"ring_next_slot\"\nrequires = \"mask > 0 && mask <= 255\"\n[params]\nslot = \"u64\"\nmask = \"u64\"\n",
        ),
        VerifyLanguage::Python => (
            "verified.py",
            "import icontract\n\n@icontract.require(lambda x, hi: 0 <= x and 0 <= hi <= 10000)\n@icontract.ensure(lambda x, hi, result: 0 <= result <= hi)\ndef clamp_py(x: int, hi: int) -> int:\n    return hi if x > hi else x\n",
            "function = \"clamp_py\"\nrequires = \"0 <= x && 0 <= hi && hi <= 10000\"\n[params]\nx = \"int\"\nhi = \"int\"\n",
        ),
        VerifyLanguage::Lean4Manual => (
            "manual.lean",
            "import Std.Tactic.BVDecide\ntheorem mask_bounded (x : BitVec 64) : (x &&& 0xff#64) <= 0xff#64 := by bv_decide\n",
            "function = \"mask_bounded\"\nrequires = \"true\"\n",
        ),
    };
    let src_path = format!("{dir}/{src_name}");
    if !vfs_write_chunked(&spec_path, spec_body.as_bytes(), false) {
        return fail(&format!("verify init: failed to write {spec_path}"), 1);
    }
    if !vfs_write_chunked(&src_path, src_body.as_bytes(), false) {
        return fail(&format!("verify init: failed to write {src_path}"), 1);
    }
    out(format!("initialized {src_path} and {spec_path}\n").as_bytes());
    0
}

fn cmd_lock_spec(args: &[String]) -> i32 {
    let mut spec_file: Option<&str> = None;
    let mut lock_out: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                if i >= args.len() {
                    return fail(USAGE, USAGE_CODE);
                }
                lock_out = Some(&args[i]);
            }
            a if a.starts_with('-') => return fail(USAGE, USAGE_CODE),
            a if spec_file.is_none() => spec_file = Some(a),
            _ => return fail(USAGE, USAGE_CODE),
        }
        i += 1;
    }
    let Some(spec) = spec_file else {
        return fail(USAGE, USAGE_CODE);
    };
    let bytes = match read_operand("verify", spec) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    let digest = hex(&ostd::session::sha256(&bytes));
    let default_lock = format!("{spec}.lock");
    let target_lock = lock_out.unwrap_or(&default_lock);
    let line = format!("{digest}  {spec}\n");
    if !vfs_write_chunked(target_lock, line.as_bytes(), false) {
        return fail(
            &format!("verify lock-spec: failed to write {target_lock}"),
            1,
        );
    }
    out(line.as_bytes());
    0
}

fn cmd_scan(args: &[String]) -> i32 {
    let mut explicit_lang: Option<VerifyLanguage> = None;
    let mut as_json = false;
    let mut files: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--lang" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| parse_lang(s)) else {
                    return fail("verify scan: unknown --lang", USAGE_CODE);
                };
                explicit_lang = Some(val);
            }
            a if a.starts_with('-') => return fail(USAGE, USAGE_CODE),
            a => files.push(a),
        }
        i += 1;
    }
    if files.is_empty() {
        return fail(USAGE, USAGE_CODE);
    }
    let mut all_findings = Vec::new();
    for f in files {
        let Some(lang) = explicit_lang.or_else(|| infer_lang(f)) else {
            return fail(
                &format!("verify scan: cannot infer language for '{f}'; pass --lang"),
                USAGE_CODE,
            );
        };
        let bytes = match read_operand("verify", f) {
            Ok(b) => b,
            Err(why) => return fail(&why, 1),
        };
        let text = String::from_utf8_lossy(&bytes);
        all_findings.extend(preflight_scan_text(f, lang, &text));
    }
    let passed = all_findings.is_empty();
    if as_json {
        let mut items = String::new();
        for (idx, item) in all_findings.iter().enumerate() {
            if idx > 0 {
                items.push(',');
            }
            items.push_str(&format!(
                "{{\"file\":\"{}\",\"line\":{},\"rule\":\"{}\",\"detail\":\"{}\"}}",
                json_escape(&item.file),
                item.line,
                item.rule,
                json_escape(item.detail)
            ));
        }
        out(format!("{{\"passed\":{passed},\"violations\":[{items}]}}\n").as_bytes());
    } else if passed {
        out(b"verify scan: OK (0 anti-cheat/subset violations)\n");
    } else {
        for item in &all_findings {
            crate::executor::shell_stderrln(&format!(
                "REFUSED {}:{}: [{}] {}",
                item.file, item.line, item.rule, item.detail
            ));
        }
    }
    if passed {
        0
    } else {
        1
    }
}

/// Build a validated `CPW1` `VerifyJobRequest` frame from raw entry/spec/lock/extra bytes.
///
/// Supports source verification (`L2..L4`) across all 5 languages as well as `V4` Intel x86-64
/// ELF binary verification (hex-encoding ELF bytes into `elf_hex_file` and pinning `v4_spec_sha256`).
#[allow(clippy::too_many_arguments)]
pub fn build_job_request_frame(
    entry_f: &str,
    entry_bytes: &[u8],
    spec_bytes: &[u8],
    lock_bytes: &[u8],
    lang_opt: Option<VerifyLanguage>,
    tier: VerifyTargetTier,
    fn_opt: Option<&str>,
    allow_partial: bool,
    extras: &[(&str, &[u8])],
) -> Result<Vec<u8>, (String, i32)> {
    let is_elf_v4 = tier == VerifyTargetTier::V4BinaryX86 || entry_bytes.starts_with(b"\x7fELF");
    let language = match lang_opt.or_else(|| infer_lang(entry_f)) {
        Some(l) => l,
        None if is_elf_v4 => VerifyLanguage::Rust,
        None => {
            return Err((
                String::from("verify pack-job: cannot infer language; pass --lang"),
                USAGE_CODE,
            ))
        }
    };

    let spec_sha = ostd::session::sha256(spec_bytes);
    let spec_sha_hex = hex(&spec_sha);
    let lock_text = String::from_utf8_lossy(lock_bytes);
    let first_line = lock_text.lines().next().unwrap_or("");
    let Some((pinned_hex, _)) = parse_check_line(first_line, 64) else {
        return Err((String::from("verify pack-job: malformed spec.lock file"), 1));
    };
    if !pinned_hex.eq_ignore_ascii_case(&spec_sha_hex) {
        return Err((
            String::from(
                "verify pack-job: REFUSED — spec file hash does not match pinned spec.lock",
            ),
            1,
        ));
    }

    let entry_base = entry_f.rsplit('/').next().unwrap_or(entry_f);
    let spec_text = String::from_utf8_lossy(spec_bytes);
    let resolved_fn = fn_opt.unwrap_or_else(|| {
        for line in spec_text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("function") {
                if let Some(q1) = rest.find('"') {
                    let after = &rest[q1 + 1..];
                    if let Some(q2) = after.find('"') {
                        return &after[..q2];
                    }
                }
            }
        }
        "target_fn"
    });

    let mut files_json: String;
    let mut elf_hex_field = String::new();
    let entry_file_name: String;
    if is_elf_v4 {
        let hex_name = format!("{entry_base}.elf.hex");
        let hex_body = hex(entry_bytes);
        entry_file_name = hex_name.clone();
        elf_hex_field = format!(",\"elf_hex_file\":\"{}\"", json_escape(&hex_name));
        files_json = format!(
            "\"{}\":\"{}\",\"spec.toml\":\"{}\"",
            json_escape(&hex_name),
            hex_body,
            json_escape(&spec_text)
        );
    } else {
        let entry_text = String::from_utf8_lossy(entry_bytes);
        let preflight = preflight_scan_text(entry_f, language, &entry_text);
        if !preflight.is_empty() {
            return Err((
                format!(
                    "verify pack-job: anti-cheat blocked {}:{} [{}]",
                    preflight[0].file, preflight[0].line, preflight[0].rule
                ),
                1,
            ));
        }
        entry_file_name = String::from(entry_base);
        files_json = format!(
            "\"{}\":\"{}\",\"spec.toml\":\"{}\"",
            json_escape(entry_base),
            json_escape(&entry_text),
            json_escape(&spec_text)
        );
    }

    let mut zean_field = String::new();
    let mut manual_field = String::new();
    let mut residuals_field = String::new();
    let mut v4_spec_field = String::new();
    let mut v4_proof_field = String::new();
    let mut v4_spec_sha_field = String::new();

    for &(ex_path, ex_bytes) in extras {
        let ex_base = ex_path.rsplit('/').next().unwrap_or(ex_path);
        if ex_bytes.starts_with(b"\x7fELF") && elf_hex_field.is_empty() {
            let hex_name = format!("{ex_base}.elf.hex");
            files_json.push_str(&format!(
                ",\"{}\":\"{}\"",
                json_escape(&hex_name),
                hex(ex_bytes)
            ));
            elf_hex_field = format!(",\"elf_hex_file\":\"{}\"", json_escape(&hex_name));
            continue;
        }
        let ex_text = String::from_utf8_lossy(ex_bytes);
        if ex_base.ends_with(".lean") {
            let pre = preflight_scan_text(ex_path, VerifyLanguage::Lean4Manual, &ex_text);
            if !pre.is_empty() {
                return Err((
                    format!(
                        "verify pack-job: anti-cheat blocked {}:{} [{}]",
                        pre[0].file, pre[0].line, pre[0].rule
                    ),
                    1,
                ));
            }
        }
        files_json.push_str(&format!(
            ",\"{}\":\"{}\"",
            json_escape(ex_base),
            json_escape(&ex_text)
        ));
        if ex_base.ends_with(".zean.lean") {
            zean_field = format!(",\"zean_lean_file\":\"{}\"", json_escape(ex_base));
        } else if ex_base.ends_with(".manual.lean") {
            manual_field = format!(",\"manual_lean_file\":\"{}\"", json_escape(ex_base));
        } else if ex_base.ends_with("residuals.toml") {
            residuals_field = format!(",\"residuals_file\":\"{}\"", json_escape(ex_base));
        } else if ex_base.ends_with(".spec.lean") {
            let v4_sha = hex(&ostd::session::sha256(ex_bytes));
            v4_spec_field = format!(",\"v4_spec_file\":\"{}\"", json_escape(ex_base));
            v4_spec_sha_field = format!(",\"v4_spec_sha256\":\"{v4_sha}\"");
        } else if ex_base.ends_with(".proof.lean") {
            v4_proof_field = format!(",\"v4_proof_file\":\"{}\"", json_escape(ex_base));
        }
    }

    let bundle_json = format!(
        "{{\"entry_file\":\"{}\",\"spec_file\":\"spec.toml\"{}{}{}{}{}{}{},\"files\":{{{}}}}}",
        json_escape(&entry_file_name),
        zean_field,
        manual_field,
        residuals_field,
        elf_hex_field,
        v4_spec_field,
        v4_proof_field,
        v4_spec_sha_field,
        files_json
    );
    let bundle_bytes = bundle_json.into_bytes();
    let bundle_sha = ostd::session::sha256(&bundle_bytes);

    let req = VerifyJobRequest {
        job_id: 1,
        language,
        target_tier: tier,
        allow_partial_manual: allow_partial,
        timeout_ms: 30_000,
        spec_sha256: spec_sha,
        source_bundle_sha256: bundle_sha,
        function: String::from(resolved_fn),
        bundle: bundle_bytes,
    };
    req.encode()
        .map_err(|e| (format!("verify pack-job: wire encode error: {e:?}"), 1))
}

fn cmd_pack_job(args: &[String]) -> i32 {
    let mut entry: Option<&str> = None;
    let mut spec_path: Option<&str> = None;
    let mut lock_path: Option<&str> = None;
    let mut out_path: Option<&str> = None;
    let mut lang_opt: Option<VerifyLanguage> = None;
    let mut tier = VerifyTargetTier::L3Contract;
    let mut fn_name: Option<&str> = None;
    let mut allow_partial = false;
    let mut extras: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--spec" => {
                i += 1;
                spec_path = args.get(i).map(String::as_str);
            }
            "--lock" => {
                i += 1;
                lock_path = args.get(i).map(String::as_str);
            }
            "-o" | "--out" => {
                i += 1;
                out_path = args.get(i).map(String::as_str);
            }
            "--lang" => {
                i += 1;
                lang_opt = args.get(i).and_then(|s| parse_lang(s));
                if lang_opt.is_none() {
                    return fail("verify pack-job: invalid --lang", USAGE_CODE);
                }
            }
            "--tier" => {
                i += 1;
                let Some(t) = args.get(i).and_then(|s| parse_tier(s)) else {
                    return fail("verify pack-job: invalid --tier", USAGE_CODE);
                };
                tier = t;
            }
            "--fn" => {
                i += 1;
                fn_name = args.get(i).map(String::as_str);
            }
            "--extra" => {
                i += 1;
                let Some(ex) = args.get(i).map(String::as_str) else {
                    return fail(USAGE, USAGE_CODE);
                };
                extras.push(ex);
            }
            "--allow-partial" => allow_partial = true,
            a if a.starts_with('-') && a != "-" => return fail(USAGE, USAGE_CODE),
            a if entry.is_none() => entry = Some(a),
            _ => return fail(USAGE, USAGE_CODE),
        }
        i += 1;
    }
    let (Some(entry_f), Some(spec_f), Some(lock_f), Some(out_f)) =
        (entry, spec_path, lock_path, out_path)
    else {
        return fail(USAGE, USAGE_CODE);
    };

    let spec_bytes = match read_operand("verify", spec_f) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    let lock_bytes = match read_operand("verify", lock_f) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    let entry_bytes = match read_operand("verify", entry_f) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    let mut extra_owned: Vec<(&str, Vec<u8>)> = Vec::with_capacity(extras.len());
    for ex in extras {
        let ex_bytes = match read_operand("verify", ex) {
            Ok(b) => b,
            Err(why) => return fail(&why, 1),
        };
        extra_owned.push((ex, ex_bytes));
    }
    let extra_refs: Vec<(&str, &[u8])> = extra_owned
        .iter()
        .map(|(p, b)| (*p, b.as_slice()))
        .collect();

    let frame = match build_job_request_frame(
        entry_f,
        &entry_bytes,
        &spec_bytes,
        &lock_bytes,
        lang_opt,
        tier,
        fn_name,
        allow_partial,
        &extra_refs,
    ) {
        Ok(f) => f,
        Err((msg, code)) => return fail(&msg, code),
    };
    if out_f == "-" {
        out(&frame);
    } else if !vfs_write_chunked(out_f, &frame, false) {
        return fail(&format!("verify pack-job: failed to write {out_f}"), 1);
    }
    0
}

fn cmd_inspect_reply(args: &[String]) -> i32 {
    let mut path: Option<&str> = None;
    let mut allow_partial = false;
    let mut as_json = false;
    for a in args {
        match a.as_str() {
            "--allow-partial" => allow_partial = true,
            "--json" => as_json = true,
            s if s.starts_with('-') && s != "-" => return fail(USAGE, USAGE_CODE),
            s if path.is_none() => path = Some(s),
            _ => return fail(USAGE, USAGE_CODE),
        }
    }
    let Some(target) = path else {
        return fail(USAGE, USAGE_CODE);
    };
    let raw = match read_operand("verify", target) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    // Accept either raw CPW1 frame or 4-byte LE length-prefixed TCP stream response
    let payload = if raw.len() >= 8 && &raw[4..8] == b"CPW1" && &raw[0..4] != b"CPW1" {
        &raw[4..]
    } else {
        &raw[..]
    };
    let reply = match VerifyJobReply::decode(payload) {
        Ok(r) => r,
        Err(e) => {
            return fail(
                &format!("verify inspect-reply: invalid CPW1 reply: {e:?}"),
                1,
            )
        }
    };
    out(format_reply_output(&reply, as_json).as_bytes());
    match reply.verdict {
        VerifyVerdict::Proved => 0,
        VerifyVerdict::PartialVerified if allow_partial => 0,
        _ => 1,
    }
}

fn decode_any_receipt(target: &str, data: &[u8]) -> Result<DecodedProofReceipt, String> {
    let trimmed = data
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .map(|pos| &data[pos..])
        .unwrap_or(&[]);
    if trimmed.starts_with(b"{") {
        return decode_proof_json(data).map_err(|why| format!("verify receipt: {target}: {why}"));
    }

    let note_bytes: [u8; PROOF_NOTE_LEN] =
        if data.len() == PROOF_NOTE_LEN && &data[0..4] == NOTE_MAGIC {
            data.try_into().unwrap()
        } else if data.len() >= 128 && &data[0..4] == b"CPW1" {
            let rep = VerifyJobReply::decode(data)
                .map_err(|e| format!("verify receipt: bad CPW1 reply: {e:?}"))?;
            rep.proof_note
        } else {
            match extract_elf_proof_note(data) {
                Ok(Some(n)) => n,
                Ok(None) => {
                    return Err(format!(
                        "verify receipt: {target}: no .note.cellproof present"
                    ))
                }
                Err(why) => return Err(format!("verify receipt: {target}: {why}")),
            }
        };

    let note =
        decode_proof_note(&note_bytes).map_err(|why| format!("verify receipt: {target}: {why}"))?;
    Ok(DecodedProofReceipt {
        target_name: String::from(target),
        language: String::new(),
        assurance: note.assurance,
        anticheat_passed: note.anticheat_passed,
        vacuity_passed: note.vacuity_passed,
        has_residuals: note.has_residuals,
        proved_count: note.proved_count,
        total_count: note.total_count,
        receipt_sha256_hex: note.receipt_sha256_hex,
        spec_prefix_hex: note.spec_prefix_hex,
        residuals: Vec::new(),
    })
}

fn format_receipt_output(target: &str, rec: &DecodedProofReceipt, as_json: bool) -> String {
    let ratio_bp = if rec.total_count > 0 {
        (u32::from(rec.proved_count) * 10_000) / u32::from(rec.total_count)
    } else {
        0
    };
    if as_json {
        let mut res_json = String::new();
        for (i, r) in rec.residuals.iter().enumerate() {
            if i > 0 {
                res_json.push(',');
            }
            res_json.push_str(&format!(
                "{{\"assumption_id\":\"{}\",\"file\":\"{}\",\"line_start\":{},\"line_end\":{},\"reason\":\"{}\",\"approver\":\"{}\"}}",
                json_escape(&r.assumption_id),
                json_escape(&r.file),
                r.line_start,
                r.line_end,
                json_escape(&r.reason),
                json_escape(&r.approver),
            ));
        }
        return format!(
            "{{\"file\":\"{}\",\"target_name\":\"{}\",\"assurance\":\"{}\",\"proved_count\":{},\"total_count\":{},\"verified_pct\":\"{}.{:02}\",\"has_residuals\":{},\"residual_count\":{},\"anticheat_passed\":{},\"vacuity_passed\":{},\"receipt_sha256\":\"{}\",\"residual_assumptions\":[{}]}}\n",
            json_escape(target),
            json_escape(&rec.target_name),
            rec.assurance.as_str(),
            rec.proved_count,
            rec.total_count,
            ratio_bp / 100,
            ratio_bp % 100,
            rec.has_residuals,
            rec.residuals.len(),
            rec.anticheat_passed,
            rec.vacuity_passed,
            rec.receipt_sha256_hex,
            res_json
        );
    }

    let mut s = format!(
        "{target}: assurance={} obligations={}/{} ({}.{:02}%) residuals={} receipt={}\n",
        rec.assurance.as_str(),
        rec.proved_count,
        rec.total_count,
        ratio_bp / 100,
        ratio_bp % 100,
        rec.has_residuals,
        &rec.receipt_sha256_hex[..16.min(rec.receipt_sha256_hex.len())]
    );
    for r in &rec.residuals {
        s.push_str(&format!(
            "  RESIDUAL [{}] {}:{}-{} ({}): {}\n",
            r.assumption_id, r.file, r.line_start, r.line_end, r.approver, r.reason
        ));
    }
    s
}

fn check_receipt_admission(
    rec: &DecodedProofReceipt,
    req_level: Option<AssuranceLevelWire>,
    allow_partial: bool,
) -> Result<(), String> {
    if rec.assurance == AssuranceLevelWire::PartialVerified && !allow_partial {
        return Err(String::from(
            "verify receipt: PartialVerified (<100%) refused without --allow-partial",
        ));
    }
    if let Some(min_lvl) = req_level {
        if rec.assurance < min_lvl {
            return Err(format!(
                "verify receipt: assurance {} is below required {}",
                rec.assurance.as_str(),
                min_lvl.as_str()
            ));
        }
    }
    Ok(())
}

fn cmd_receipt(args: &[String]) -> i32 {
    let mut path: Option<&str> = None;
    let mut req_level: Option<AssuranceLevelWire> = None;
    let mut allow_partial = false;
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--allow-partial" => allow_partial = true,
            "--json" => as_json = true,
            "--require" => {
                i += 1;
                let Some(lvl) = args.get(i).and_then(|s| parse_assurance(s)) else {
                    return fail("verify receipt: invalid --require level", USAGE_CODE);
                };
                req_level = Some(lvl);
            }
            s if s.starts_with('-') && s != "-" => return fail(USAGE, USAGE_CODE),
            s if path.is_none() => path = Some(s),
            _ => return fail(USAGE, USAGE_CODE),
        }
        i += 1;
    }
    let Some(target) = path else {
        return fail(USAGE, USAGE_CODE);
    };
    let data = match read_operand("verify", target) {
        Ok(b) => b,
        Err(why) => return fail(&why, 1),
    };
    let rec = match decode_any_receipt(target, &data) {
        Ok(r) => r,
        Err(why) => return fail(&why, 1),
    };
    out(format_receipt_output(target, &rec, as_json).as_bytes());
    if let Err(why) = check_receipt_admission(&rec, req_level, allow_partial) {
        return fail(&why, 1);
    }
    0
}

// ─── Typed Record Stream (`--records`, ADR-0028 D04/D05) ────────────────────

fn kv(name: &str, value: Value) -> (String, Value) {
    (String::from(name), value)
}

/// True when `argv` invokes `verify inspect-reply|receipt ... --records` for typed pipelines.
pub fn is_row_producer_invocation(argv: &[String]) -> bool {
    let Some(sub) = argv.get(1).map(String::as_str) else {
        return false;
    };
    if !matches!(sub, "inspect-reply" | "receipt") {
        return false;
    }
    let rest = &argv[2..];
    rest.iter().any(|a| a == "--records") && !rest.iter().any(|a| a == "-h" || a == "--help")
}

/// Build typed `Value::Record` rows from a decoded `VerifyJobReply` (pure, host-testable).
pub fn reply_to_record_rows(reply: &VerifyJobReply) -> Vec<Value> {
    let ratio = format!("{}/{}", reply.proved_count, reply.total_count);
    let mut rows = Vec::new();
    if reply.obligations.is_empty() {
        rows.push(Value::Record(alloc::vec![
            kv("function", Value::String(String::from("*"))),
            kv("kind", Value::String(String::from("summary"))),
            kv(
                "tier",
                Value::String(String::from(reply.assurance.as_str()))
            ),
            kv(
                "verdict",
                Value::String(String::from(reply.verdict.as_str()))
            ),
            kv(
                "status",
                Value::String(String::from(reply.verdict.as_str()))
            ),
            kv("proved_ratio", Value::String(ratio)),
            kv("solver", Value::String(String::from("cellproof-daemon"))),
            kv(
                "counterexample",
                Value::String(reply.counterexample.clone())
            ),
            kv("time_ms", Value::Int(i64::from(reply.elapsed_ms))),
            kv("detail", Value::String(reply.summary.clone())),
        ]));
        return rows;
    }
    for ob in &reply.obligations {
        rows.push(Value::Record(alloc::vec![
            kv("function", Value::String(ob.function.clone())),
            kv("kind", Value::String(String::from(ob.kind.as_str()))),
            kv(
                "tier",
                Value::String(String::from(reply.assurance.as_str()))
            ),
            kv(
                "verdict",
                Value::String(String::from(reply.verdict.as_str()))
            ),
            kv("status", Value::String(String::from(ob.status.as_str()))),
            kv("proved_ratio", Value::String(ratio.clone())),
            kv("solver", Value::String(ob.solver.clone())),
            kv(
                "counterexample",
                Value::String(reply.counterexample.clone())
            ),
            kv("time_ms", Value::Int(i64::from(ob.elapsed_ms))),
            kv("detail", Value::String(ob.detail.clone())),
        ]));
    }
    rows
}

/// Build typed `Value::Record` rows from a decoded `DecodedProofReceipt` (pure, host-testable).
pub fn receipt_to_record_rows(target: &str, rec: &DecodedProofReceipt) -> Vec<Value> {
    let ratio = format!("{}/{}", rec.proved_count, rec.total_count);
    let mut rows = alloc::vec![Value::Record(alloc::vec![
        kv("file", Value::String(String::from(target))),
        kv("target", Value::String(rec.target_name.clone())),
        kv("tier", Value::String(String::from(rec.assurance.as_str()))),
        kv("proved_ratio", Value::String(ratio.clone())),
        kv("has_residuals", Value::Bool(rec.has_residuals)),
        kv("residual_count", Value::Int(rec.residuals.len() as i64)),
        kv(
            "receipt_sha256",
            Value::String(rec.receipt_sha256_hex.clone())
        ),
        kv("detail", Value::String(String::from("receipt-summary"))),
    ])];
    for r in &rec.residuals {
        rows.push(Value::Record(alloc::vec![
            kv("file", Value::String(r.file.clone())),
            kv("target", Value::String(r.assumption_id.clone())),
            kv("tier", Value::String(String::from(rec.assurance.as_str()))),
            kv("proved_ratio", Value::String(ratio.clone())),
            kv("has_residuals", Value::Bool(true)),
            kv("residual_count", Value::Int(rec.residuals.len() as i64)),
            kv(
                "receipt_sha256",
                Value::String(rec.receipt_sha256_hex.clone())
            ),
            kv(
                "detail",
                Value::String(format!(
                    "{}:{}-{} ({}): {}",
                    r.file, r.line_start, r.line_end, r.approver, r.reason
                )),
            ),
        ]));
    }
    rows
}

enum VerifyRecordMode {
    InspectReply {
        path: String,
        allow_partial: bool,
    },
    Receipt {
        path: String,
        req_level: Option<AssuranceLevelWire>,
        allow_partial: bool,
    },
}

struct VerifyRecordSource {
    mode: VerifyRecordMode,
    pending: VecDeque<Value>,
    loaded: bool,
    status: i32,
}

impl RowSource for VerifyRecordSource {
    fn next_item(&mut self) -> Result<Option<Item>, PipelineError> {
        if !self.loaded {
            self.loaded = true;
            match &self.mode {
                VerifyRecordMode::InspectReply {
                    path,
                    allow_partial,
                } => {
                    let raw = read_operand("verify", path).map_err(PipelineError::Source)?;
                    let payload =
                        if raw.len() >= 8 && &raw[4..8] == b"CPW1" && &raw[0..4] != b"CPW1" {
                            &raw[4..]
                        } else {
                            &raw[..]
                        };
                    let reply = VerifyJobReply::decode(payload).map_err(|e| {
                        PipelineError::Source(format!("verify inspect-reply: invalid CPW1: {e:?}"))
                    })?;
                    self.status = match reply.verdict {
                        VerifyVerdict::Proved => 0,
                        VerifyVerdict::PartialVerified if *allow_partial => 0,
                        _ => 1,
                    };
                    self.pending.extend(reply_to_record_rows(&reply));
                }
                VerifyRecordMode::Receipt {
                    path,
                    req_level,
                    allow_partial,
                } => {
                    let data = read_operand("verify", path).map_err(PipelineError::Source)?;
                    let rec = decode_any_receipt(path, &data).map_err(PipelineError::Source)?;
                    self.status = match check_receipt_admission(&rec, *req_level, *allow_partial) {
                        Ok(()) => 0,
                        Err(why) => {
                            crate::executor::shell_stderrln(&why);
                            1
                        }
                    };
                    self.pending.extend(receipt_to_record_rows(path, &rec));
                }
            }
        }
        Ok(self.pending.pop_front().map(Item::Row))
    }

    fn close(&mut self) {
        self.loaded = true;
        self.pending.clear();
    }

    fn completion(&self) -> Option<i32> {
        if self.loaded {
            Some(self.status)
        } else {
            None
        }
    }
}

/// Construct a lazy [`RowSource`] for `verify inspect-reply|receipt --records ...`.
pub fn producer_from_argv(argv: &[String]) -> Result<Box<dyn RowSource>, i32> {
    let sub = argv.get(1).map(String::as_str).unwrap_or("");
    let rest = &argv[2..];
    let mode = match sub {
        "inspect-reply" => {
            let mut path: Option<String> = None;
            let mut allow_partial = false;
            for a in rest {
                match a.as_str() {
                    "--records" => {}
                    "--allow-partial" => allow_partial = true,
                    s if s.starts_with('-') && s != "-" => {
                        crate::executor::shell_stderrln(USAGE);
                        return Err(USAGE_CODE);
                    }
                    s if path.is_none() => path = Some(String::from(s)),
                    _ => {
                        crate::executor::shell_stderrln(USAGE);
                        return Err(USAGE_CODE);
                    }
                }
            }
            let Some(path) = path else {
                crate::executor::shell_stderrln(USAGE);
                return Err(USAGE_CODE);
            };
            VerifyRecordMode::InspectReply {
                path,
                allow_partial,
            }
        }
        "receipt" => {
            let mut path: Option<String> = None;
            let mut req_level: Option<AssuranceLevelWire> = None;
            let mut allow_partial = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--records" => {}
                    "--allow-partial" => allow_partial = true,
                    "--require" => {
                        i += 1;
                        let Some(lvl) = rest.get(i).and_then(|s| parse_assurance(s)) else {
                            crate::executor::shell_stderrln(
                                "verify receipt: invalid --require level",
                            );
                            return Err(USAGE_CODE);
                        };
                        req_level = Some(lvl);
                    }
                    s if s.starts_with('-') && s != "-" => {
                        crate::executor::shell_stderrln(USAGE);
                        return Err(USAGE_CODE);
                    }
                    s if path.is_none() => path = Some(String::from(s)),
                    _ => {
                        crate::executor::shell_stderrln(USAGE);
                        return Err(USAGE_CODE);
                    }
                }
                i += 1;
            }
            let Some(path) = path else {
                crate::executor::shell_stderrln(USAGE);
                return Err(USAGE_CODE);
            };
            VerifyRecordMode::Receipt {
                path,
                req_level,
                allow_partial,
            }
        }
        _ => {
            crate::executor::shell_stderrln(USAGE);
            return Err(USAGE_CODE);
        }
    };
    Ok(Box::new(VerifyRecordSource {
        mode,
        pending: VecDeque::new(),
        loaded: false,
        status: 0,
    }))
}

pub fn cmd_verify(args: &[String]) -> i32 {
    let Some((sub, rest)) = args.split_first() else {
        return fail(USAGE, USAGE_CODE);
    };
    match sub.as_str() {
        "init" => cmd_init(rest),
        "lock-spec" => cmd_lock_spec(rest),
        "scan" => cmd_scan(rest),
        "pack-job" => cmd_pack_job(rest),
        "submit" | "check" => {
            if rest.iter().any(|a| a == "-h" || a == "--help") {
                out(format!("{USAGE}\n").as_bytes());
                return 0;
            }
            #[cfg(all(not(test), not(feature = "shell_test")))]
            {
                crate::executor::spawn_verify_net_foreground(args)
            }
            #[cfg(any(test, feature = "shell_test"))]
            {
                fail(
                    &format!("verify {sub}: unavailable in offline test harness"),
                    1,
                )
            }
        }
        "inspect-reply" => cmd_inspect_reply(rest),
        "receipt" => cmd_receipt(rest),
        "-h" | "--help" => {
            out(format!("{USAGE}\n").as_bytes());
            0
        }
        _ => fail(USAGE, USAGE_CODE),
    }
}

#[cfg(all(not(test), not(feature = "shell_test")))]
mod verify_net_child {
    use super::*;
    use ostd::child_context::ChildContext;
    use ostd::clients::NetClient;
    use ostd::io::{OutputStream, ProcessOutput};
    use ostd::ViError;
    use wire::verify::MAX_SOURCE_BUNDLE_BYTES;

    const WRITE_TIMEOUT_NS: u64 = 30_000_000_000;
    const TCP_TIMEOUT_MS: u64 = 60_000;
    const MAX_WIRE_FRAME: usize = MAX_SOURCE_BUNDLE_BYTES + 4096;

    fn now_ms() -> u64 {
        ostd::syscall::sys_get_time_ms().unwrap_or(0)
    }

    fn write_stream(stream: &OutputStream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let deadline = ostd::session::monotonic_ns()
            .ok()
            .and_then(|now| now.checked_add(WRITE_TIMEOUT_NS))
            .filter(|&d| d != u64::MAX)
            .unwrap_or(0);
        let _ = stream.write_all(bytes, deadline);
    }

    fn parse_host_port(spec: &str) -> Option<(&str, u16)> {
        let (host, port_s) = spec.rsplit_once(':')?;
        if host.is_empty() {
            return None;
        }
        let port = port_s.parse::<u16>().ok().filter(|&p| p > 0)?;
        Some((host, port))
    }

    fn resolve_v4(net: &mut NetClient, host: &str) -> Result<[u8; 4], String> {
        let mut octets = [0u8; 4];
        let mut parts = host.split('.');
        let mut is_v4 = true;
        for slot in &mut octets {
            match parts.next().and_then(|p| p.parse::<u8>().ok()) {
                Some(v) => *slot = v,
                None => {
                    is_v4 = false;
                    break;
                }
            }
        }
        if is_v4 && parts.next().is_none() {
            return Ok(octets);
        }
        net.dns_lookup(host)
            .map_err(|e| format!("verify submit: DNS lookup failed for '{host}': {e:?}"))
    }

    fn tcp_send_all(
        net: &mut NetClient,
        sock: ostd::clients::net::SocketId,
        mut data: &[u8],
    ) -> Result<(), String> {
        let deadline = now_ms().saturating_add(TCP_TIMEOUT_MS);
        while !data.is_empty() {
            let chunk = &data[..data.len().min(wire::ipc::NET_TCP_INLINE_DATA_MAX)];
            match net.tcp_send_some(sock, chunk) {
                Ok(n) if n > 0 => data = &data[n..],
                Ok(_) => {
                    if now_ms() >= deadline {
                        return Err(String::from("verify submit: TCP send timed out"));
                    }
                    ostd::syscall::sys_yield();
                }
                Err(e) => return Err(format!("verify submit: TCP send failed: {e:?}")),
            }
        }
        Ok(())
    }

    fn tcp_recv_exact(
        net: &mut NetClient,
        sock: ostd::clients::net::SocketId,
        want_total: usize,
    ) -> Result<Vec<u8>, String> {
        let deadline = now_ms().saturating_add(TCP_TIMEOUT_MS);
        let mut acc = Vec::with_capacity(want_total);
        while acc.len() < want_total {
            let ask = (want_total - acc.len()).min(4096) as u32;
            match net.tcp_recv(sock, ask) {
                Ok(data) if !data.is_empty() => acc.extend_from_slice(&data),
                Ok(_) => {
                    // `TcpRecv` returns `Ok(&[])` ONLY while `s.may_recv()` is still true
                    // (or handshake is completing). Do NOT break on `CloseWait (0x04)` before
                    // `tcp_recv` itself drains any bytes that arrived together with `FIN`!
                    if now_ms() >= deadline {
                        return Err(String::from("verify submit: TCP reply timed out"));
                    }
                    ostd::syscall::sys_yield();
                }
                Err(ViError::PermissionDenied) => {
                    return Err(String::from("verify submit: TCP recv denied"));
                }
                Err(_) => {
                    // `TcpRecv` returns `Err(TCP_RECV_EOF)` once `!s.can_recv() && !s.may_recv()`
                    // (after all buffered payload bytes before FIN have been drained), or while
                    // still `SynSent`/`SynReceived` (`0x01..=0x02`).
                    match net.tcp_state(sock) {
                        Ok(0x01..=0x02) => {
                            if now_ms() >= deadline {
                                return Err(String::from("verify submit: TCP reply timed out"));
                            }
                            ostd::syscall::sys_yield();
                        }
                        _ => break,
                    }
                }
            }
        }
        if acc.len() != want_total {
            return Err(format!(
                "verify submit: truncated CPW1 reply ({} / {} bytes)",
                acc.len(),
                want_total
            ));
        }
        Ok(acc)
    }

    pub fn run_net_child(context: &ChildContext, args: &[String]) -> i32 {
        let output = ProcessOutput::read_own().ok();
        let emit_err = |msg: &str| {
            if let Some(out_s) = output.as_ref() {
                let mut line = String::from(msg);
                line.push('\n');
                write_stream(out_s.stderr(), line.as_bytes());
            }
        };
        let emit_out = |bytes: &[u8]| {
            if let Some(out_s) = output.as_ref() {
                write_stream(out_s.stdout(), bytes);
            }
        };

        let cwd = context
            .environment()
            .filter(|(k, _)| *k == "PWD")
            .last()
            .map(|(_, v)| String::from(v))
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| String::from("/data"));

        let Some((sub, rest)) = args.split_first() else {
            emit_err(USAGE);
            return USAGE_CODE;
        };
        let default_worker = context
            .environment()
            .filter(|(k, _)| *k == "CELLPROOF_WORKER")
            .last()
            .map(|(_, v)| String::from(v))
            .filter(|v| !v.is_empty());

        let (ep_owned, req_bytes, out_reply, allow_partial, as_json) = if sub == "submit" {
            let mut worker_ep: Option<&str> = None;
            let mut req_file: Option<&str> = None;
            let mut out_reply: Option<&str> = None;
            let mut allow_partial = false;
            let mut as_json = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--allow-partial" => allow_partial = true,
                    "--json" => as_json = true,
                    "-o" | "--out" => {
                        i += 1;
                        let Some(v) = rest.get(i).map(String::as_str) else {
                            emit_err(USAGE);
                            return USAGE_CODE;
                        };
                        out_reply = Some(v);
                    }
                    a if a.starts_with('-') => {
                        emit_err(USAGE);
                        return USAGE_CODE;
                    }
                    a if worker_ep.is_none() => worker_ep = Some(a),
                    a if req_file.is_none() => req_file = Some(a),
                    _ => {
                        emit_err(USAGE);
                        return USAGE_CODE;
                    }
                }
                i += 1;
            }
            let (Some(ep_s), Some(req_rel)) = (worker_ep, req_file) else {
                emit_err(USAGE);
                return USAGE_CODE;
            };
            let req_abs = crate::git::absolute(&cwd, req_rel);
            let req_bytes = match crate::cmd_fs::read_file_vfs_owned(&req_abs, MAX_WIRE_FRAME) {
                Ok(b) => b,
                Err(e) => {
                    emit_err(&format!("verify submit: cannot read {req_abs}: {e:?}"));
                    return 1;
                }
            };
            if let Err(e) = VerifyJobRequest::decode(&req_bytes) {
                emit_err(&format!(
                    "verify submit: invalid CPW1 request in {req_abs}: {e:?}"
                ));
                return 1;
            }
            (
                String::from(ep_s),
                req_bytes,
                out_reply,
                allow_partial,
                as_json,
            )
        } else if sub == "check" {
            let mut entry: Option<&str> = None;
            let mut spec_path: Option<&str> = None;
            let mut lock_path: Option<&str> = None;
            let mut worker_ep: Option<&str> = None;
            let mut out_reply: Option<&str> = None;
            let mut lang_opt: Option<VerifyLanguage> = None;
            let mut tier = VerifyTargetTier::L3Contract;
            let mut fn_name: Option<&str> = None;
            let mut allow_partial = false;
            let mut as_json = false;
            let mut extras: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--spec" => {
                        i += 1;
                        spec_path = rest.get(i).map(String::as_str);
                    }
                    "--lock" => {
                        i += 1;
                        lock_path = rest.get(i).map(String::as_str);
                    }
                    "--worker" => {
                        i += 1;
                        worker_ep = rest.get(i).map(String::as_str);
                    }
                    "-o" | "--out" => {
                        i += 1;
                        out_reply = rest.get(i).map(String::as_str);
                    }
                    "--lang" => {
                        i += 1;
                        lang_opt = rest.get(i).and_then(|s| parse_lang(s));
                        if lang_opt.is_none() {
                            emit_err("verify check: invalid --lang");
                            return USAGE_CODE;
                        }
                    }
                    "--tier" => {
                        i += 1;
                        let Some(t) = rest.get(i).and_then(|s| parse_tier(s)) else {
                            emit_err("verify check: invalid --tier");
                            return USAGE_CODE;
                        };
                        tier = t;
                    }
                    "--fn" => {
                        i += 1;
                        fn_name = rest.get(i).map(String::as_str);
                    }
                    "--extra" => {
                        i += 1;
                        let Some(ex) = rest.get(i).map(String::as_str) else {
                            emit_err(USAGE);
                            return USAGE_CODE;
                        };
                        extras.push(ex);
                    }
                    "--allow-partial" => allow_partial = true,
                    "--json" => as_json = true,
                    a if a.starts_with('-') => {
                        emit_err(USAGE);
                        return USAGE_CODE;
                    }
                    a if entry.is_none() => entry = Some(a),
                    _ => {
                        emit_err(USAGE);
                        return USAGE_CODE;
                    }
                }
                i += 1;
            }
            let (Some(entry_rel), Some(spec_rel)) = (entry, spec_path) else {
                emit_err(USAGE);
                return USAGE_CODE;
            };
            let Some(ep_owned) = worker_ep.map(String::from).or(default_worker) else {
                emit_err("verify check: pass --worker HOST:PORT or export CELLPROOF_WORKER");
                return USAGE_CODE;
            };
            let entry_abs = crate::git::absolute(&cwd, entry_rel);
            let spec_abs = crate::git::absolute(&cwd, spec_rel);
            let lock_abs = match lock_path {
                Some(l) => crate::git::absolute(&cwd, l),
                None => format!("{spec_abs}.lock"),
            };
            let entry_bytes = match crate::cmd_fs::read_file_vfs_owned(&entry_abs, MAX_WIRE_FRAME) {
                Ok(b) => b,
                Err(e) => {
                    emit_err(&format!("verify check: cannot read {entry_abs}: {e:?}"));
                    return 1;
                }
            };
            let spec_bytes = match crate::cmd_fs::read_file_vfs_owned(&spec_abs, MAX_WIRE_FRAME) {
                Ok(b) => b,
                Err(e) => {
                    emit_err(&format!("verify check: cannot read {spec_abs}: {e:?}"));
                    return 1;
                }
            };
            let lock_bytes = match crate::cmd_fs::read_file_vfs_owned(&lock_abs, 4096) {
                Ok(b) => b,
                Err(e) => {
                    emit_err(&format!("verify check: cannot read {lock_abs}: {e:?}"));
                    return 1;
                }
            };
            let mut extra_owned: Vec<(&str, Vec<u8>)> = Vec::with_capacity(extras.len());
            for ex in extras {
                let ex_abs = crate::git::absolute(&cwd, ex);
                let ex_bytes = match crate::cmd_fs::read_file_vfs_owned(&ex_abs, MAX_WIRE_FRAME) {
                    Ok(b) => b,
                    Err(e) => {
                        emit_err(&format!("verify check: cannot read {ex_abs}: {e:?}"));
                        return 1;
                    }
                };
                extra_owned.push((ex, ex_bytes));
            }
            let extra_refs: Vec<(&str, &[u8])> = extra_owned
                .iter()
                .map(|(p, b)| (*p, b.as_slice()))
                .collect();
            let req_bytes = match build_job_request_frame(
                entry_rel,
                &entry_bytes,
                &spec_bytes,
                &lock_bytes,
                lang_opt,
                tier,
                fn_name,
                allow_partial,
                &extra_refs,
            ) {
                Ok(f) => f,
                Err((msg, code)) => {
                    emit_err(&msg);
                    return code;
                }
            };
            (ep_owned, req_bytes, out_reply, allow_partial, as_json)
        } else {
            emit_err(USAGE);
            return USAGE_CODE;
        };

        let Some((host, port)) = parse_host_port(&ep_owned) else {
            emit_err("verify submit: worker endpoint must be HOST:PORT");
            return USAGE_CODE;
        };

        let mut net = NetClient::new();
        let addr = match resolve_v4(&mut net, host) {
            Ok(a) => a,
            Err(why) => {
                emit_err(&why);
                return 1;
            }
        };
        let sock = match net.tcp_connect(addr, port) {
            Ok(s) => s,
            Err(e) => {
                emit_err(&format!(
                    "verify submit: connect {host}:{port} failed: {e:?}"
                ));
                return 1;
            }
        };

        let len_hdr = (req_bytes.len() as u32).to_le_bytes();
        let res = tcp_send_all(&mut net, sock, &len_hdr)
            .and_then(|()| tcp_send_all(&mut net, sock, &req_bytes))
            .and_then(|()| tcp_recv_exact(&mut net, sock, 4))
            .and_then(|hdr4| {
                let rep_len = u32::from_le_bytes([hdr4[0], hdr4[1], hdr4[2], hdr4[3]]) as usize;
                if rep_len == 0 || rep_len > MAX_WIRE_FRAME {
                    return Err(format!("verify submit: invalid reply length {rep_len}"));
                }
                tcp_recv_exact(&mut net, sock, rep_len)
            });
        let _ = net.tcp_close_graceful(sock);

        let reply_bytes = match res {
            Ok(b) => b,
            Err(why) => {
                emit_err(&why);
                return 1;
            }
        };

        if let Some(out_rel) = out_reply {
            let out_abs = crate::git::absolute(&cwd, out_rel);
            if !vfs_write_chunked(&out_abs, &reply_bytes, false) {
                emit_err(&format!("verify submit: failed to write {out_abs}"));
                return 1;
            }
        }

        let reply = match VerifyJobReply::decode(&reply_bytes) {
            Ok(r) => r,
            Err(e) => {
                emit_err(&format!("verify submit: invalid CPW1 reply: {e:?}"));
                return 1;
            }
        };
        emit_out(format_reply_output(&reply, as_json).as_bytes());
        match reply.verdict {
            VerifyVerdict::Proved => 0,
            VerifyVerdict::PartialVerified if allow_partial => 0,
            _ => 1,
        }
    }
}

#[cfg(all(not(test), not(feature = "shell_test")))]
pub use verify_net_child::run_net_child;

#[cfg(test)]
mod tests {
    use super::*;
    use wire::verify::{ObligationKindWire, ObligationStatusRecord, ObligationStatusWire};

    fn sample_note(level: AssuranceLevelWire, flags: u16, proved: u16, total: u16) -> [u8; 64] {
        let mut buf = [0u8; 64];
        buf[0..4].copy_from_slice(b"CPRF");
        buf[4] = 1;
        buf[5] = level as u8;
        buf[6..8].copy_from_slice(&flags.to_le_bytes());
        buf[8..10].copy_from_slice(&proved.to_le_bytes());
        buf[10..12].copy_from_slice(&total.to_le_bytes());
        buf[16..48].fill(0xaa);
        buf[48..64].fill(0xbb);
        buf
    }

    #[test]
    fn decode_proof_note_validates_full_and_partial_invariants() {
        let v3 = sample_note(AssuranceLevelWire::V3, 0x3, 4, 4);
        let d = decode_proof_note(&v3).expect("valid V3 note");
        assert_eq!(d.assurance, AssuranceLevelWire::V3);
        assert!(!d.has_residuals);

        // V3 claiming residuals or proved < total is rejected
        let bad_v3 = sample_note(AssuranceLevelWire::V3, 0x7, 3, 4);
        assert!(decode_proof_note(&bad_v3).is_err());

        // PartialVerified (<100%) with residuals passes
        let partial = sample_note(AssuranceLevelWire::PartialVerified, 0x7, 2, 3);
        let dp = decode_proof_note(&partial).expect("valid PartialVerified note");
        assert!(dp.has_residuals);
        assert_eq!(dp.proved_count, 2);
        assert_eq!(dp.total_count, 3);
    }

    #[test]
    fn preflight_scanner_catches_cheats_across_languages() {
        assert!(!preflight_scan_text(
            "p.lean",
            VerifyLanguage::Lean4Manual,
            "theorem t : True := by sorry"
        )
        .is_empty());
        assert!(!preflight_scan_text(
            "q.py",
            VerifyLanguage::Python,
            "# crosshair: off\ndef f(x: int) -> int: return x"
        )
        .is_empty());
        assert!(!preflight_scan_text(
            "f.cpp",
            VerifyLanguage::Cpp,
            "extern \"C\" int bad(int x) { return x; }"
        )
        .is_empty());
        assert!(preflight_scan_text(
            "ok.cpp",
            VerifyLanguage::Cpp,
            "extern \"C\" int ok(int x) noexcept { return x; }"
        )
        .is_empty());
    }

    #[test]
    fn format_reply_json_emits_typed_fields_without_terminal_decoration() {
        let rep = VerifyJobReply {
            job_id: 9,
            verdict: VerifyVerdict::PartialVerified,
            assurance: AssuranceLevelWire::PartialVerified,
            proved_count: 2,
            total_count: 3,
            residual_count: 1,
            elapsed_ms: 42,
            summary: String::from("PartialVerified (66.67%)"),
            counterexample: String::new(),
            proof_note: sample_note(AssuranceLevelWire::PartialVerified, 0x7, 2, 3),
            worker_sig_tag: [0x11; 32],
            obligations: alloc::vec![ObligationStatusRecord {
                function: String::from("safe_scale_ffi"),
                kind: ObligationKindWire::Theorem,
                status: ObligationStatusWire::Proved,
                elapsed_ms: 40,
                solver: String::from("lean4-trust0"),
                detail: String::new(),
            }],
        };
        let j = format_reply_output(&rep, true);
        assert!(j.contains("\"verdict\":\"PartialVerified\""));
        assert!(j.contains("\"verified_pct\":\"66.66\""));
        assert!(j.contains("\"residual_count\":1"));
    }

    #[test]
    fn decode_proof_json_parses_v3_and_partial_residuals_and_rejects_dishonest_ratios() {
        let sha = "a".repeat(64);
        let partial_json = format!(
            "{{\"target_name\":\"safe_scale_ffi\",\"language\":\"cpp\",\"assurance_level\":\"PartialVerified\",\
              \"proved_count\":2,\"total_count\":3,\"anticheat_passed\":true,\"vacuity_passed\":true,\
              \"spec_sha256\":\"{sha}\",\"residual_assumptions\":[{{\"assumption_id\":\"res-1\",\
              \"file\":\"safe_scale_ffi.cpp\",\"line_start\":12,\"line_end\":18,\
              \"reason\":\"C++ catch boundary\",\"approver\":\"owner\"}}]}}"
        );
        let dec = decode_proof_json(partial_json.as_bytes()).expect("valid PartialVerified JSON");
        assert_eq!(dec.assurance, AssuranceLevelWire::PartialVerified);
        assert_eq!(dec.residuals.len(), 1);
        assert_eq!(dec.residuals[0].assumption_id, "res-1");
        let txt = format_receipt_output("p.proof.json", &dec, false);
        assert!(
            txt.contains("RESIDUAL [res-1] safe_scale_ffi.cpp:12-18 (owner): C++ catch boundary")
        );
        let js = format_receipt_output("p.proof.json", &dec, true);
        assert!(js.contains("\"residual_assumptions\":[{\"assumption_id\":\"res-1\""));
        assert!(check_receipt_admission(&dec, None, false).is_err());
        assert!(check_receipt_admission(&dec, None, true).is_ok());

        // Dishonest PartialVerified claiming 100% (3/3) must be rejected
        let bad = partial_json.replace("\"proved_count\":2", "\"proved_count\":3");
        assert!(decode_proof_json(bad.as_bytes()).is_err());

        // Full V3 with 0 residuals accepted
        let v3_json = format!(
            "{{\"target_name\":\"ring_next_slot\",\"language\":\"zig\",\"assurance_level\":\"V3\",\
              \"proved_count\":2,\"total_count\":2,\"anticheat_passed\":true,\"vacuity_passed\":true,\
              \"spec_sha256\":\"{sha}\",\"residual_assumptions\":[]}}"
        );
        let dec_v3 = decode_proof_json(v3_json.as_bytes()).expect("valid V3 JSON");
        assert!(check_receipt_admission(&dec_v3, Some(AssuranceLevelWire::V3), false).is_ok());
    }

    #[test]
    fn build_job_request_frame_packs_v4_elf_hex_and_pinned_v4_spec_sha256() {
        let fake_elf = b"\x7fELF\x02\x01\x01\x00hello_x86";
        let spec_toml = b"function = \"attenuate_rights_mask\"\nrequires = \"parent > 0\"\n";
        let lock_line = format!("{}  spec.toml\n", hex(&ostd::session::sha256(spec_toml)));
        let v4_spec = b"def cellproofFuel : Nat := 12\n";
        let v4_proof = b"theorem t : cellproofStatement := by trivial\n";
        let frame = build_job_request_frame(
            "hello-pkg",
            fake_elf,
            spec_toml,
            lock_line.as_bytes(),
            None,
            VerifyTargetTier::V4BinaryX86,
            None,
            false,
            &[("hello.spec.lean", v4_spec), ("hello.proof.lean", v4_proof)],
        )
        .expect("V4 frame built");
        let req = VerifyJobRequest::decode(&frame).expect("valid CPW1 request");
        assert_eq!(req.target_tier, VerifyTargetTier::V4BinaryX86);
        assert_eq!(req.function, "attenuate_rights_mask");
        let body = String::from_utf8(req.bundle).expect("utf8 bundle");
        assert!(body.contains("\"elf_hex_file\":\"hello-pkg.elf.hex\""));
        assert!(body.contains("\"v4_spec_file\":\"hello.spec.lean\""));
        assert!(body.contains("\"v4_proof_file\":\"hello.proof.lean\""));
        let expected_v4_sha = hex(&ostd::session::sha256(v4_spec));
        assert!(body.contains(&format!("\"v4_spec_sha256\":\"{expected_v4_sha}\"")));
    }

    #[test]
    fn typed_record_producer_recognizes_records_flag_and_emits_schema_rows() {
        let argv_ok = alloc::vec![
            String::from("verify"),
            String::from("inspect-reply"),
            String::from("--records"),
            String::from("rep.cpw1"),
        ];
        assert!(is_row_producer_invocation(&argv_ok));
        let argv_no = alloc::vec![
            String::from("verify"),
            String::from("inspect-reply"),
            String::from("rep.cpw1"),
        ];
        assert!(!is_row_producer_invocation(&argv_no));

        let rep = VerifyJobReply {
            job_id: 1,
            verdict: VerifyVerdict::Counterexample,
            assurance: AssuranceLevelWire::V0,
            proved_count: 0,
            total_count: 1,
            residual_count: 0,
            elapsed_ms: 15,
            summary: String::from("off-by-one"),
            counterexample: String::from("x=5, hi=4"),
            proof_note: [0u8; 64],
            worker_sig_tag: [0u8; 32],
            obligations: alloc::vec![ObligationStatusRecord {
                function: String::from("clamp_py"),
                kind: ObligationKindWire::Contract,
                status: ObligationStatusWire::Counterexample,
                elapsed_ms: 15,
                solver: String::from("crosshair+z3"),
                detail: String::from("result <= hi violated"),
            }],
        };
        let rows = reply_to_record_rows(&rep);
        assert_eq!(rows.len(), 1);
        match &rows[0] {
            Value::Record(fields) => {
                assert!(
                    fields
                        .iter()
                        .any(|(k, v)| k == "function"
                            && *v == Value::String(String::from("clamp_py")))
                );
                assert!(fields
                    .iter()
                    .any(|(k, v)| k == "proved_ratio" && *v == Value::String(String::from("0/1"))));
                assert!(fields.iter().any(|(k, v)| k == "counterexample"
                    && *v == Value::String(String::from("x=5, hi=4"))));
                assert!(fields
                    .iter()
                    .any(|(k, v)| k == "time_ms" && *v == Value::Int(15)));
            }
            _ => panic!("expected Value::Record"),
        }
    }
}
