// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Proof receipts, 64-byte `.note.cellproof` (`CPRF` v1) binary ELF notes, ELF64 section
//! extraction, and (under feature `receipt-json`) canonical ASCII-sorted JSON + SHA-256 parity
//! with `scripts/cellproof/receipt.py`.

#[cfg(feature = "receipt-json")]
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
#[cfg(feature = "receipt-json")]
use alloc::vec::Vec;

pub const NOTE_MAGIC: [u8; 4] = *b"CPRF";
pub const NOTE_VERSION: u8 = 1;
pub const NOTE_SIZE: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptError {
    pub code: &'static str,
    pub detail: String,
}

impl ReceiptError {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl core::fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "[{}] {}", self.code, self.detail)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofNoteSummary {
    pub version: u8,
    pub assurance_level: &'static str,
    pub anticheat_passed: bool,
    pub vacuity_passed: bool,
    pub has_residuals: bool,
    pub proved_count: u16,
    pub total_count: u16,
    pub receipt_sha256: [u8; 32],
    pub spec_sha256_prefix: [u8; 16],
}

pub fn assurance_code(level: &str) -> Option<u8> {
    match level {
        "V0" => Some(0),
        "PartialVerified" => Some(1),
        "V1" => Some(2),
        "V2" => Some(3),
        "V3" => Some(4),
        "V4" => Some(5),
        _ => None,
    }
}

pub fn assurance_from_code(code: u8) -> Option<&'static str> {
    match code {
        0 => Some("V0"),
        1 => Some("PartialVerified"),
        2 => Some("V1"),
        3 => Some("V2"),
        4 => Some("V3"),
        5 => Some("V4"),
        _ => None,
    }
}

pub fn is_full_assurance(level: &str) -> bool {
    matches!(level, "V1" | "V2" | "V3" | "V4")
}

/// Pack validated raw receipt summary fields into a 64-byte `.note.cellproof` payload.
#[allow(clippy::too_many_arguments)]
pub fn pack_elf_note_raw(
    assurance_level: &str,
    anticheat_passed: bool,
    vacuity_passed: bool,
    has_residuals: bool,
    proved_count: u16,
    total_count: u16,
    receipt_sha256: &[u8; 32],
    spec_sha256_prefix: &[u8; 16],
) -> Result<[u8; NOTE_SIZE], ReceiptError> {
    let level_code = assurance_code(assurance_level).ok_or_else(|| {
        ReceiptError::new(
            "InvalidInvariant",
            format!("unknown level {assurance_level}"),
        )
    })?;
    let flags: u16 = u16::from(anticheat_passed)
        | (u16::from(vacuity_passed) << 1)
        | (u16::from(has_residuals) << 2);
    let mut out = [0u8; NOTE_SIZE];
    out[0..4].copy_from_slice(&NOTE_MAGIC);
    out[4] = NOTE_VERSION;
    out[5] = level_code;
    out[6..8].copy_from_slice(&flags.to_le_bytes());
    out[8..10].copy_from_slice(&proved_count.to_le_bytes());
    out[10..12].copy_from_slice(&total_count.to_le_bytes());
    // bytes 12..16 reserved u32 == 0
    out[16..48].copy_from_slice(receipt_sha256);
    out[48..64].copy_from_slice(spec_sha256_prefix);
    // Re-validate invariants through unpack
    let _ = unpack_elf_note(&out)?;
    Ok(out)
}

/// Decode and validate a 64-byte `.note.cellproof` (`CPRF` v1) binary section.
pub fn unpack_elf_note(blob: &[u8]) -> Result<ProofNoteSummary, ReceiptError> {
    if blob.len() != NOTE_SIZE {
        return Err(ReceiptError::new(
            "MalformedNote",
            format!("expected {NOTE_SIZE} bytes, got {}", blob.len()),
        ));
    }
    if blob[0..4] != NOTE_MAGIC {
        return Err(ReceiptError::new(
            "MalformedNote",
            "bad .note.cellproof magic",
        ));
    }
    let version = blob[4];
    if version != NOTE_VERSION {
        return Err(ReceiptError::new(
            "MalformedNote",
            format!("unsupported note version {version}"),
        ));
    }
    let level_code = blob[5];
    let level = assurance_from_code(level_code).ok_or_else(|| {
        ReceiptError::new("MalformedNote", format!("unknown level code {level_code}"))
    })?;
    let flags = u16::from_le_bytes([blob[6], blob[7]]);
    let proved_count = u16::from_le_bytes([blob[8], blob[9]]);
    let total_count = u16::from_le_bytes([blob[10], blob[11]]);
    let reserved = u32::from_le_bytes([blob[12], blob[13], blob[14], blob[15]]);
    if reserved != 0 || (flags & !0x7) != 0 {
        return Err(ReceiptError::new(
            "MalformedNote",
            "non-zero reserved bits in .note.cellproof",
        ));
    }
    if is_full_assurance(level) {
        if (flags & 0x3) != 0x3
            || (flags & 0x4) != 0
            || total_count == 0
            || proved_count != total_count
        {
            return Err(ReceiptError::new(
                "MalformedNote",
                format!("inconsistent flags/counts for {level} note"),
            ));
        }
    } else if level == "PartialVerified"
        && ((flags & 0x7) != 0x7 || proved_count == 0 || proved_count >= total_count)
    {
        return Err(ReceiptError::new(
            "MalformedNote",
            "inconsistent flags/counts for PartialVerified note",
        ));
    }
    let mut receipt_sha256 = [0u8; 32];
    receipt_sha256.copy_from_slice(&blob[16..48]);
    let mut spec_sha256_prefix = [0u8; 16];
    spec_sha256_prefix.copy_from_slice(&blob[48..64]);
    Ok(ProofNoteSummary {
        version,
        assurance_level: level,
        anticheat_passed: (flags & 1) != 0,
        vacuity_passed: (flags & 2) != 0,
        has_residuals: (flags & 4) != 0,
        proved_count,
        total_count,
        receipt_sha256,
        spec_sha256_prefix,
    })
}

/// Extract a 64-byte `.note.cellproof` payload from an ELF64 little-endian binary.
pub fn extract_elf64_proof_note(elf: &[u8]) -> Option<&[u8]> {
    if elf.len() < 64 || &elf[0..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return None;
    }
    let shoff = u64::from_le_bytes(elf[40..48].try_into().ok()?) as usize;
    let shentsize = u16::from_le_bytes([elf[58], elf[59]]) as usize;
    let shnum = u16::from_le_bytes([elf[60], elf[61]]) as usize;
    let shstrndx = u16::from_le_bytes([elf[62], elf[63]]) as usize;
    if shoff == 0 || shentsize < 64 || shnum == 0 || shstrndx >= shnum {
        return None;
    }
    let strtab_hdr = shoff.checked_add(shstrndx.checked_mul(shentsize)?)?;
    if strtab_hdr + 64 > elf.len() {
        return None;
    }
    let strtab_off =
        u64::from_le_bytes(elf[strtab_hdr + 24..strtab_hdr + 32].try_into().ok()?) as usize;
    let strtab_sz =
        u64::from_le_bytes(elf[strtab_hdr + 32..strtab_hdr + 40].try_into().ok()?) as usize;
    if strtab_off.checked_add(strtab_sz)? > elf.len() {
        return None;
    }
    let strtab = &elf[strtab_off..strtab_off + strtab_sz];

    for idx in 0..shnum {
        let hdr = shoff.checked_add(idx.checked_mul(shentsize)?)?;
        if hdr + 64 > elf.len() {
            return None;
        }
        let name_off = u32::from_le_bytes(elf[hdr..hdr + 4].try_into().ok()?) as usize;
        if name_off >= strtab.len() {
            continue;
        }
        let name_end = strtab[name_off..]
            .iter()
            .position(|&b| b == 0)
            .map_or(strtab.len(), |p| name_off + p);
        if &strtab[name_off..name_end] == b".note.cellproof" {
            let sec_off = u64::from_le_bytes(elf[hdr + 24..hdr + 32].try_into().ok()?) as usize;
            let sec_sz = u64::from_le_bytes(elf[hdr + 32..hdr + 40].try_into().ok()?) as usize;
            if sec_sz == NOTE_SIZE && sec_off.checked_add(sec_sz)? <= elf.len() {
                return Some(&elf[sec_off..sec_off + sec_sz]);
            }
        }
    }
    None
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

pub fn hex_decode_exact<const N: usize>(hex: &str) -> Result<[u8; N], ReceiptError> {
    if hex.len() != N * 2 {
        return Err(ReceiptError::new(
            "InvalidInvariant",
            format!("expected {} hex chars, got {}", N * 2, hex.len()),
        ));
    }
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    for i in 0..N {
        let hi = from_hex_digit(bytes[i * 2])
            .ok_or_else(|| ReceiptError::new("InvalidInvariant", "non-hex digest"))?;
        let lo = from_hex_digit(bytes[i * 2 + 1])
            .ok_or_else(|| ReceiptError::new("InvalidInvariant", "non-hex digest"))?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

#[inline]
fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(feature = "receipt-json")]
mod json_receipt {
    use super::*;
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};

    const SUPPORTED_LANGUAGES: &[&str] =
        &["rust", "c", "cpp", "zig", "python", "lean4", "typescript"];
    const OBLIGATION_KINDS: &[&str] = &[
        "safety",
        "contract",
        "vacuity_sat",
        "theorem",
        "binary_equiv",
    ];
    const OBLIGATION_STATUSES: &[&str] =
        &["Proved", "Residual", "Counterexample", "Timeout", "Failed"];

    pub fn sha256_hex(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let digest = hasher.finalize();
        hex_encode(&digest)
    }

    /// Compute canonical Merkle closure SHA-256 over a sorted `rel_path -> sha256_hex` map
    /// matching `scripts/cellproof/receipt.py:compute_closure_digest`.
    pub fn compute_merkle_closure_digest(
        sorted_files: &BTreeMap<String, String>,
    ) -> Result<String, ReceiptError> {
        if sorted_files.is_empty() {
            return Err(ReceiptError::new(
                "EmptyClosure",
                "source closure cannot be empty",
            ));
        }
        let mut hasher = Sha256::new();
        for (rel_path, digest) in sorted_files {
            hasher.update(rel_path.as_bytes());
            hasher.update([0u8]);
            hasher.update(digest.as_bytes());
            hasher.update(b"\n");
        }
        Ok(hex_encode(&hasher.finalize()))
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ObligationRecord {
        #[serde(default)]
        pub detail: String,
        pub elapsed_ms: u64,
        pub function: String,
        pub kind: String,
        pub obligation_id: String,
        pub solver: String,
        pub status: String,
    }

    impl ObligationRecord {
        pub fn validate(&self) -> Result<(), ReceiptError> {
            if self.obligation_id.is_empty() || self.function.is_empty() {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    "obligation requires non-empty id and function",
                ));
            }
            if !OBLIGATION_KINDS.contains(&self.kind.as_str()) {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!("unknown obligation kind: {}", self.kind),
                ));
            }
            if !OBLIGATION_STATUSES.contains(&self.status.as_str()) {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!("unknown obligation status: {}", self.status),
                ));
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ResidualAssumption {
        pub approver: String,
        pub assumption_id: String,
        pub file: String,
        pub line_end: usize,
        pub line_start: usize,
        pub reason: String,
    }

    impl ResidualAssumption {
        pub fn validate(&self) -> Result<(), ReceiptError> {
            if self.assumption_id.is_empty()
                || self.file.is_empty()
                || self.reason.is_empty()
                || self.approver.is_empty()
            {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    "residual assumption requires assumption_id, file, reason, and approver",
                ));
            }
            if self.line_start < 1 || self.line_end < self.line_start {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!(
                        "invalid residual line span {}..{}",
                        self.line_start, self.line_end
                    ),
                ));
            }
            Ok(())
        }
    }

    fn default_schema_version() -> u32 {
        1
    }

    fn default_smt_seed() -> u32 {
        42
    }

    /// Formal verification proof receipt matching `scripts/cellproof/receipt.py` schema v1.
    ///
    /// Fields are ordered strictly lexicographically by ASCII key name and serialized via
    /// `to_canonical_json()` to guarantee byte-for-byte SHA-256 parity with Python.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    pub struct ProofReceipt {
        pub anticheat_passed: bool,
        #[serde(default)]
        pub artifact_path: Option<String>,
        #[serde(default)]
        pub artifact_sha256: Option<String>,
        pub assurance_level: String,
        pub language: String,
        pub obligations: Vec<ObligationRecord>,
        pub proved_count: usize,
        #[serde(default)]
        pub residual_assumptions: Vec<ResidualAssumption>,
        #[serde(default = "default_schema_version")]
        pub schema_version: u32,
        #[serde(default = "default_smt_seed")]
        pub smt_seed: u32,
        pub source_closure_sha256: String,
        pub source_files: BTreeMap<String, String>,
        pub spec_path: String,
        pub spec_sha256: String,
        pub target_name: String,
        pub total_count: usize,
        pub vacuity_passed: bool,
        pub verified_ratio: f64,
        pub verifier_tool: String,
        pub verifier_version: String,
    }

    fn push_ascii_json_string(out: &mut String, s: &str) {
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c if (c as u32) <= 0x7f => out.push(c),
                c => {
                    let cp = c as u32;
                    if cp <= 0xffff {
                        out.push_str(&format!("\\u{cp:04x}"));
                    } else {
                        let adj = cp - 0x10000;
                        let hi = 0xd800 + (adj >> 10);
                        let lo = 0xdc00 + (adj & 0x3ff);
                        out.push_str(&format!("\\u{hi:04x}\\u{lo:04x}"));
                    }
                }
            }
        }
        out.push('"');
    }

    fn format_py_float(v: f64) -> String {
        let s = format!("{v}");
        if s.contains('.') || s.contains('e') || s.contains('E') {
            s
        } else {
            format!("{s}.0")
        }
    }

    fn push_opt_str(out: &mut String, v: &Option<String>) {
        match v {
            Some(s) => push_ascii_json_string(out, s),
            None => out.push_str("null"),
        }
    }

    impl ProofReceipt {
        pub fn validate_invariants(&self) -> Result<(), ReceiptError> {
            if self.schema_version != 1 {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!("unsupported schema_version: {}", self.schema_version),
                ));
            }
            if !SUPPORTED_LANGUAGES.contains(&self.language.as_str()) {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!("unsupported language: {}", self.language),
                ));
            }
            if assurance_code(&self.assurance_level).is_none() {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!("unknown assurance_level: {}", self.assurance_level),
                ));
            }
            let _ = hex_decode_exact::<32>(&self.source_closure_sha256)?;
            let _ = hex_decode_exact::<32>(&self.spec_sha256)?;
            for ob in &self.obligations {
                ob.validate()?;
            }
            for res in &self.residual_assumptions {
                res.validate()?;
            }
            if self.assurance_level == "V4" {
                let (Some(ap), Some(ash)) = (&self.artifact_path, &self.artifact_sha256) else {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        "V4 requires artifact_path and artifact_sha256",
                    ));
                };
                if ap.is_empty() {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        "V4 requires non-empty artifact_path",
                    ));
                }
                let _ = hex_decode_exact::<32>(ash)?;
            }
            if self.total_count != self.obligations.len() {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!(
                        "total_count ({}) != len(obligations) ({})",
                        self.total_count,
                        self.obligations.len()
                    ),
                ));
            }
            let actual_proved = self
                .obligations
                .iter()
                .filter(|ob| ob.status == "Proved")
                .count();
            if self.proved_count != actual_proved {
                return Err(ReceiptError::new(
                    "InvalidInvariant",
                    format!(
                        "proved_count ({}) != actual Proved obligations ({actual_proved})",
                        self.proved_count
                    ),
                ));
            }
            if is_full_assurance(&self.assurance_level) {
                if !self.anticheat_passed {
                    return Err(ReceiptError::new(
                        "AntiCheatFailed",
                        format!("{} requires anticheat_passed=true", self.assurance_level),
                    ));
                }
                if !self.vacuity_passed {
                    return Err(ReceiptError::new(
                        "VacuousSpec",
                        format!("{} requires vacuity_passed=true", self.assurance_level),
                    ));
                }
                if !self.residual_assumptions.is_empty() {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        format!(
                            "{} forbids residual_assumptions; use PartialVerified",
                            self.assurance_level
                        ),
                    ));
                }
                if self.total_count < 1 || self.proved_count != self.total_count {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        format!(
                            "{} requires 100% obligations Proved ({}/{})",
                            self.assurance_level, self.proved_count, self.total_count
                        ),
                    ));
                }
                let has_vacuity = self
                    .obligations
                    .iter()
                    .any(|o| o.kind == "vacuity_sat" && o.status == "Proved");
                if !has_vacuity {
                    return Err(ReceiptError::new(
                        "VacuousSpec",
                        format!(
                            "{} requires at least one Proved vacuity_sat obligation",
                            self.assurance_level
                        ),
                    ));
                }
                if (self.verified_ratio - 1.0).abs() > 1e-9 {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        format!("{} requires verified_ratio == 1.0", self.assurance_level),
                    ));
                }
                if self.assurance_level == "V4"
                    && !self
                        .obligations
                        .iter()
                        .any(|o| o.kind == "binary_equiv" && o.status == "Proved")
                {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        "V4 requires at least one Proved binary_equiv obligation",
                    ));
                }
            } else if self.assurance_level == "PartialVerified" {
                if !self.anticheat_passed {
                    return Err(ReceiptError::new(
                        "AntiCheatFailed",
                        "PartialVerified requires anticheat_passed=true",
                    ));
                }
                if !self.vacuity_passed {
                    return Err(ReceiptError::new(
                        "VacuousSpec",
                        "PartialVerified requires vacuity_passed=true",
                    ));
                }
                if self.residual_assumptions.is_empty() {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        "PartialVerified requires explicit residual_assumptions",
                    ));
                }
                let residual_obs = self
                    .obligations
                    .iter()
                    .filter(|o| o.status == "Residual")
                    .count();
                if residual_obs != self.residual_assumptions.len() {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        format!(
                            "Residual obligations ({residual_obs}) must match residual_assumptions ({})",
                            self.residual_assumptions.len()
                        ),
                    ));
                }
                if self.proved_count < 1 || self.proved_count >= self.total_count {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        "PartialVerified must have 1 <= proved_count < total_count (never 100%)",
                    ));
                }
                let expected_ratio = ((self.proved_count as f64 / self.total_count as f64)
                    * 1_000_000.0
                    + 0.5) as i64 as f64
                    / 1_000_000.0;
                if self.verified_ratio >= 1.0 || (self.verified_ratio - expected_ratio).abs() > 1e-5
                {
                    return Err(ReceiptError::new(
                        "InvalidInvariant",
                        format!(
                            "PartialVerified verified_ratio ({}) must equal {} (< 1.0)",
                            self.verified_ratio, expected_ratio
                        ),
                    ));
                }
            }
            Ok(())
        }

        /// Canonical compact JSON with strict ASCII-sorted object keys at every nesting level,
        /// byte-for-byte identical to Python `json.dumps(..., sort_keys=True, separators=(",", ":"), ensure_ascii=True)`.
        pub fn to_canonical_json(&self) -> String {
            let mut out = String::with_capacity(512);
            out.push('{');
            out.push_str("\"anticheat_passed\":");
            out.push_str(if self.anticheat_passed {
                "true"
            } else {
                "false"
            });
            out.push_str(",\"artifact_path\":");
            push_opt_str(&mut out, &self.artifact_path);
            out.push_str(",\"artifact_sha256\":");
            push_opt_str(&mut out, &self.artifact_sha256);
            out.push_str(",\"assurance_level\":");
            push_ascii_json_string(&mut out, &self.assurance_level);
            out.push_str(",\"language\":");
            push_ascii_json_string(&mut out, &self.language);
            out.push_str(",\"obligations\":[");
            for (idx, ob) in self.obligations.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str("{\"detail\":");
                push_ascii_json_string(&mut out, &ob.detail);
                out.push_str(&format!(",\"elapsed_ms\":{},\"function\":", ob.elapsed_ms));
                push_ascii_json_string(&mut out, &ob.function);
                out.push_str(",\"kind\":");
                push_ascii_json_string(&mut out, &ob.kind);
                out.push_str(",\"obligation_id\":");
                push_ascii_json_string(&mut out, &ob.obligation_id);
                out.push_str(",\"solver\":");
                push_ascii_json_string(&mut out, &ob.solver);
                out.push_str(",\"status\":");
                push_ascii_json_string(&mut out, &ob.status);
                out.push('}');
            }
            out.push_str(&format!(
                "],\"proved_count\":{},\"residual_assumptions\":[",
                self.proved_count
            ));
            for (idx, r) in self.residual_assumptions.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str("{\"approver\":");
                push_ascii_json_string(&mut out, &r.approver);
                out.push_str(",\"assumption_id\":");
                push_ascii_json_string(&mut out, &r.assumption_id);
                out.push_str(",\"file\":");
                push_ascii_json_string(&mut out, &r.file);
                out.push_str(&format!(
                    ",\"line_end\":{},\"line_start\":{},\"reason\":",
                    r.line_end, r.line_start
                ));
                push_ascii_json_string(&mut out, &r.reason);
                out.push('}');
            }
            out.push_str(&format!(
                "],\"schema_version\":{},\"smt_seed\":{},\"source_closure_sha256\":",
                self.schema_version, self.smt_seed
            ));
            push_ascii_json_string(&mut out, &self.source_closure_sha256);
            out.push_str(",\"source_files\":{");
            for (idx, (k, v)) in self.source_files.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                push_ascii_json_string(&mut out, k);
                out.push(':');
                push_ascii_json_string(&mut out, v);
            }
            out.push_str("},\"spec_path\":");
            push_ascii_json_string(&mut out, &self.spec_path);
            out.push_str(",\"spec_sha256\":");
            push_ascii_json_string(&mut out, &self.spec_sha256);
            out.push_str(",\"target_name\":");
            push_ascii_json_string(&mut out, &self.target_name);
            out.push_str(&format!(
                ",\"total_count\":{},\"vacuity_passed\":{},\"verified_ratio\":{},\"verifier_tool\":",
                self.total_count,
                if self.vacuity_passed { "true" } else { "false" },
                format_py_float(self.verified_ratio)
            ));
            push_ascii_json_string(&mut out, &self.verifier_tool);
            out.push_str(",\"verifier_version\":");
            push_ascii_json_string(&mut out, &self.verifier_version);
            out.push('}');
            out
        }

        pub fn to_pretty_json(&self) -> Result<String, ReceiptError> {
            let val: serde_json::Value = serde_json::from_str(&self.to_canonical_json())
                .map_err(|e| ReceiptError::new("MalformedReceipt", format!("{e}")))?;
            let mut pretty = serde_json::to_string_pretty(&val)
                .map_err(|e| ReceiptError::new("MalformedReceipt", format!("{e}")))?;
            pretty.push('\n');
            Ok(pretty)
        }

        pub fn receipt_sha256(&self) -> String {
            sha256_hex(self.to_canonical_json().as_bytes())
        }

        pub fn from_json_str(raw: &str) -> Result<Self, ReceiptError> {
            let receipt: Self = serde_json::from_str(raw)
                .map_err(|e| ReceiptError::new("MalformedReceipt", format!("JSON error: {e}")))?;
            receipt.validate_invariants()?;
            Ok(receipt)
        }

        pub fn pack_elf_note(&self) -> Result<[u8; NOTE_SIZE], ReceiptError> {
            self.validate_invariants()?;
            let proved_u16 = u16::try_from(self.proved_count).map_err(|_| {
                ReceiptError::new("InvalidInvariant", "obligation count exceeds u16 cap")
            })?;
            let total_u16 = u16::try_from(self.total_count).map_err(|_| {
                ReceiptError::new("InvalidInvariant", "obligation count exceeds u16 cap")
            })?;
            let receipt_digest = hex_decode_exact::<32>(&self.receipt_sha256())?;
            let spec_full = hex_decode_exact::<32>(&self.spec_sha256)?;
            let mut spec_prefix = [0u8; 16];
            spec_prefix.copy_from_slice(&spec_full[..16]);
            pack_elf_note_raw(
                &self.assurance_level,
                self.anticheat_passed,
                self.vacuity_passed,
                !self.residual_assumptions.is_empty(),
                proved_u16,
                total_u16,
                &receipt_digest,
                &spec_prefix,
            )
        }
    }
}

#[cfg(feature = "receipt-json")]
pub use json_receipt::{
    compute_merkle_closure_digest, sha256_hex, ObligationRecord, ProofReceipt, ResidualAssumption,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_note_roundtrip_and_rejects_cheated_partial() {
        let digest = [0xabu8; 32];
        let spec_prefix = [0x11u8; 16];
        let packed =
            pack_elf_note_raw("V2", true, true, false, 4, 4, &digest, &spec_prefix).unwrap();
        let unpacked = unpack_elf_note(&packed).unwrap();
        assert_eq!(unpacked.assurance_level, "V2");
        assert_eq!(unpacked.proved_count, 4);
        assert_eq!(unpacked.total_count, 4);
        assert_eq!(unpacked.receipt_sha256, digest);

        // V2 with residuals or proved < total must fail
        assert!(pack_elf_note_raw("V2", true, true, true, 3, 4, &digest, &spec_prefix).is_err());
        // PartialVerified with proved == total (100%) must fail
        assert!(pack_elf_note_raw(
            "PartialVerified",
            true,
            true,
            true,
            4,
            4,
            &digest,
            &spec_prefix
        )
        .is_err());
    }

    #[cfg(feature = "receipt-json")]
    #[test]
    fn golden_parity_with_committed_cellos_receipts() {
        const CHARGE_JSON: &str = include_str!("../tests/fixtures/charge_journal.proof.json");
        const CSPACE_JSON: &str = include_str!("../tests/fixtures/cspace_model.proof.json");
        const HYPHA_JSON: &str = include_str!("../tests/fixtures/hypha_workspace.proof.json");

        for raw in [CHARGE_JSON, CSPACE_JSON, HYPHA_JSON] {
            let parsed = ProofReceipt::from_json_str(raw).unwrap();
            let pretty = parsed.to_pretty_json().unwrap();
            assert_eq!(
                pretty, raw,
                "pretty JSON diverged from committed golden receipt"
            );
            let closure = compute_merkle_closure_digest(&parsed.source_files).unwrap();
            assert_eq!(closure, parsed.source_closure_sha256);
            let note = parsed.pack_elf_note().unwrap();
            let summary = unpack_elf_note(&note).unwrap();
            assert_eq!(hex_encode(&summary.receipt_sha256), parsed.receipt_sha256());
        }
    }
}
