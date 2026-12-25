// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Pure Safe-Rust Intel x86-64 ELF64 `.text` Binary Verification Adapter (`V4` on Lean 4 `bv_decide`).
//!
//! Parses ELF64 LE (`e_machine == 62`) `.symtab`/`.strtab`/`.text` and decodes compiled x86-64
//! machine instructions directly in Safe Rust (`#![forbid(unsafe_code)]`, 0 `objdump` scraping,
//! 0 C FFI), demangling Rust symbols via `rustc-demangle`, failing closed via `.unsupported` on
//! any unmodeled opcode or memory side effect, and enforcing split human-pinned `v4_spec_file` vs
//! untrusted AI `v4_proof_file` + `lean --trust=0` + `#print axioms` + `leanchecker` replay.

use std::collections::BTreeMap;

use cellproof_core::anticheat::{
    audit_lean_axioms, scan_source, ScanOptions, DEFAULT_ALLOWED_LEAN_AXIOMS,
};
use cellproof_core::receipt::{sha256_hex, ObligationRecord};

use crate::adapters::{AdapterStatus, AdapterVerifyResult, VerifierAdapter, VerifyRequestContext};
use crate::lean_replay::replay_module;
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::check_non_vacuous_smt;

pub struct X86ElfLeanV4Adapter;

const REG_NAMES: [&str; 16] = [
    ".rax", ".rcx", ".rdx", ".rbx", ".rsp", ".rbp", ".rsi", ".rdi", ".r8", ".r9", ".r10", ".r11",
    ".r12", ".r13", ".r14", ".r15",
];

fn cond_from_cc_nibble(cc: u8) -> Option<&'static str> {
    match cc & 0x0f {
        0x2 => Some(".b"),
        0x3 => Some(".ae"),
        0x4 => Some(".e"),
        0x5 => Some(".ne"),
        0x6 => Some(".be"),
        0x7 => Some(".a"),
        0xc => Some(".l"),
        0xd => Some(".ge"),
        0xe => Some(".le"),
        0xf => Some(".g"),
        _ => None,
    }
}

fn read_u16(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}
fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}
fn read_u64(buf: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(buf.get(off..off + 8)?.try_into().ok()?))
}

fn strip_rust_hash_suffix(demangled: &str) -> &str {
    if let Some((prefix, suffix)) = demangled.rsplit_once("::h") {
        if suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return prefix;
        }
    }
    demangled
}

#[derive(Clone, Debug)]
pub struct ExtractedSymbol<'a> {
    pub raw_name: String,
    pub vaddr: u64,
    pub bytes: &'a [u8],
}

/// Parse an ELF64 LE x86-64 binary and extract the exact machine-code bytes of `symbol_query`.
/// Fails closed on non-ELF64, non-EM_X86_64 (`62`), missing symbol, zero-sized symbol, or
/// ambiguous matches (exact raw name or exact demangled Rust name without `::h<16hex>`).
pub fn extract_elf64_x86_symbol<'a>(
    elf: &'a [u8],
    symbol_query: &str,
) -> Result<ExtractedSymbol<'a>, String> {
    if elf.len() < 64 || &elf[0..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Err(String::from("not a 64-bit little-endian ELF binary"));
    }
    let machine = read_u16(elf, 0x12).ok_or("truncated ELF header")?;
    if machine != 62 {
        return Err(format!(
            "ELF e_machine is {machine}, expected 62 (EM_X86_64)"
        ));
    }
    let shoff = read_u64(elf, 40).ok_or("bad shoff")? as usize;
    let shentsize = read_u16(elf, 58).ok_or("bad shentsize")? as usize;
    let shnum = read_u16(elf, 60).ok_or("bad shnum")? as usize;
    if shoff == 0 || shentsize < 64 || shnum == 0 {
        return Err(String::from("ELF binary has no section header table"));
    }

    struct Sec {
        sh_type: u32,
        sh_addr: u64,
        sh_offset: usize,
        sh_size: usize,
        sh_link: u32,
        sh_entsize: usize,
    }
    let mut secs = Vec::with_capacity(shnum);
    for idx in 0..shnum {
        let h = shoff
            .checked_add(idx * shentsize)
            .ok_or("section header overflow")?;
        if h + 64 > elf.len() {
            return Err(String::from("truncated section header table"));
        }
        secs.push(Sec {
            sh_type: read_u32(elf, h + 4).unwrap(),
            sh_addr: read_u64(elf, h + 16).unwrap(),
            sh_offset: read_u64(elf, h + 24).unwrap() as usize,
            sh_size: read_u64(elf, h + 32).unwrap() as usize,
            sh_link: read_u32(elf, h + 40).unwrap(),
            sh_entsize: read_u64(elf, h + 56).unwrap() as usize,
        });
    }

    let mut matches: Vec<ExtractedSymbol<'a>> = Vec::new();
    for sec in &secs {
        // SHT_SYMTAB (2) or SHT_DYNSYM (11)
        if sec.sh_type != 2 && sec.sh_type != 11 {
            continue;
        }
        let str_idx = sec.sh_link as usize;
        if str_idx >= secs.len() {
            continue;
        }
        let str_sec = &secs[str_idx];
        let Some(strtab) =
            elf.get(str_sec.sh_offset..str_sec.sh_offset.saturating_add(str_sec.sh_size))
        else {
            continue;
        };
        let entsize = sec.sh_entsize.max(24);
        let count = sec.sh_size / entsize;
        for i in 0..count {
            let e = sec.sh_offset + i * entsize;
            if e + 24 > elf.len() {
                break;
            }
            let st_name = read_u32(elf, e).unwrap() as usize;
            let st_shndx = read_u16(elf, e + 6).unwrap() as usize;
            let st_value = read_u64(elf, e + 8).unwrap();
            let st_size = read_u64(elf, e + 16).unwrap() as usize;
            if st_name == 0 || st_name >= strtab.len() || st_shndx == 0 || st_shndx >= secs.len() {
                continue;
            }
            let end = strtab[st_name..]
                .iter()
                .position(|&b| b == 0)
                .map_or(strtab.len(), |p| st_name + p);
            let raw_name = String::from_utf8_lossy(&strtab[st_name..end]).into_owned();
            let dem_full = format!("{}", rustc_demangle::demangle(&raw_name));
            let dem_clean = strip_rust_hash_suffix(&dem_full);
            if raw_name == symbol_query || dem_clean == symbol_query {
                if st_size == 0 {
                    return Err(format!("symbol '{raw_name}' has zero size in ELF .symtab"));
                }
                let target_sec = &secs[st_shndx];
                let rel_off = st_value
                    .checked_sub(target_sec.sh_addr)
                    .ok_or_else(|| format!("symbol '{raw_name}' address precedes section start"))?
                    as usize;
                let file_off = target_sec
                    .sh_offset
                    .checked_add(rel_off)
                    .ok_or("symbol file offset overflow")?;
                let slice = elf
                    .get(file_off..file_off.saturating_add(st_size))
                    .ok_or_else(|| format!("symbol '{raw_name}' bytes exceed ELF file bounds"))?;
                matches.push(ExtractedSymbol {
                    raw_name,
                    vaddr: st_value,
                    bytes: slice,
                });
            }
        }
    }

    if matches.is_empty() {
        return Err(format!(
            "symbol '{symbol_query}' not found in ELF .symtab (exact match required)"
        ));
    }
    if matches.len() > 1 {
        let names = matches
            .iter()
            .map(|m| format!("{}@{:#x}", m.raw_name, m.vaddr))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("symbol '{symbol_query}' is ambiguous: {names}"));
    }
    Ok(matches.remove(0))
}

#[derive(Clone, Debug)]
enum DecodedOp {
    Lean(String),
    JmpTarget(i64),
    JccTarget(&'static str, i64),
}

fn sign_ext_i32_to_u64(v: i32) -> u64 {
    (v as i64) as u64
}

fn sign_ext_i8_to_u64(v: i8) -> u64 {
    (v as i64) as u64
}

/// Pure Safe-Rust x86-64 machine-code lifter to `CellProofX86.Instr` Lean 4 expressions.
/// Any unmodeled opcode, memory side-effect, or out-of-symbol/mid-instruction branch emits
/// `.unsupported <offset>` (fail-closed).
pub fn lift_x86_64_bytes_to_lean(code: &[u8]) -> Vec<String> {
    let mut decoded: Vec<(usize, DecodedOp)> = Vec::new();
    let mut i = 0usize;
    let n = code.len();

    while i < n {
        let start = i;
        // `endbr64` (F3 0F 1E FA)
        if i + 4 <= n && code[i..i + 4] == [0xf3, 0x0f, 0x1e, 0xfa] {
            decoded.push((start, DecodedOp::Lean(String::from(".nop"))));
            i += 4;
            continue;
        }
        // `nop` (90)
        if code[i] == 0x90 {
            decoded.push((start, DecodedOp::Lean(String::from(".nop"))));
            i += 1;
            continue;
        }
        // 66 90 (2-byte nop)
        if i + 2 <= n && code[i] == 0x66 && code[i + 1] == 0x90 {
            decoded.push((start, DecodedOp::Lean(String::from(".nop"))));
            i += 2;
            continue;
        }
        // `ret` (C3)
        if code[i] == 0xc3 {
            decoded.push((start, DecodedOp::Lean(String::from(".ret"))));
            i += 1;
            continue;
        }
        // Optional REX prefix (0x40..=0x4F)
        let mut rex = 0u8;
        if (0x40..=0x4f).contains(&code[i]) {
            rex = code[i];
            i += 1;
            if i >= n {
                decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                break;
            }
        }
        let rex_w = (rex & 0x08) != 0;
        let rex_r = usize::from((rex & 0x04) != 0) << 3;
        let rex_x = usize::from((rex & 0x02) != 0) << 3;
        let rex_b = usize::from((rex & 0x01) != 0) << 3;
        let w_str = if rex_w { ".w64" } else { ".w32" };

        let op = code[i];
        i += 1;

        match op {
            // Multi-byte NOP `0F 1F /0`
            0x0f if i < n && code[i] == 0x1f => {
                i += 1;
                if let Some(skip) = skip_modrm_mem(code, i) {
                    i += skip;
                    decoded.push((start, DecodedOp::Lean(String::from(".nop"))));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                }
            }
            // `push r64` (50..=57)
            0x50..=0x57 => {
                let r = rex_b | usize::from(op - 0x50);
                decoded.push((start, DecodedOp::Lean(format!(".push {}", REG_NAMES[r]))));
            }
            // `pop r64` (58..=5F)
            0x58..=0x5f => {
                let r = rex_b | usize::from(op - 0x58);
                decoded.push((start, DecodedOp::Lean(format!(".pop {}", REG_NAMES[r]))));
            }
            // `mov r, imm32/imm64` (B8..=BF)
            0xb8..=0xbf => {
                let r = rex_b | usize::from(op - 0xb8);
                if rex_w {
                    if let Some(imm) = read_u64(code, i) {
                        i += 8;
                        decoded.push((
                            start,
                            DecodedOp::Lean(format!(".mov .w64 {} (.imm {imm}#64)", REG_NAMES[r])),
                        ));
                    } else {
                        decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        break;
                    }
                } else if let Some(imm) = read_u32(code, i) {
                    i += 4;
                    decoded.push((
                        start,
                        DecodedOp::Lean(format!(".mov .w32 {} (.imm {imm}#64)", REG_NAMES[r])),
                    ));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                }
            }
            // `mov r/m, r` (89) or `mov r, r/m` (8B) — register-only
            0x89 | 0x8b if i < n && (code[i] >> 6) == 0b11 => {
                let modrm = code[i];
                i += 1;
                let reg = rex_r | usize::from((modrm >> 3) & 7);
                let rm = rex_b | usize::from(modrm & 7);
                let (dst, src) = if op == 0x89 { (rm, reg) } else { (reg, rm) };
                decoded.push((
                    start,
                    DecodedOp::Lean(format!(
                        ".mov {w_str} {} (.reg {})",
                        REG_NAMES[dst], REG_NAMES[src]
                    )),
                ));
            }
            // `mov r, imm32` (C7 /0, mod=11)
            0xc7 if i < n && (code[i] >> 6) == 0b11 && ((code[i] >> 3) & 7) == 0 => {
                let rm = rex_b | usize::from(code[i] & 7);
                i += 1;
                if let Some(imm) = read_u32(code, i) {
                    i += 4;
                    let val = if rex_w {
                        sign_ext_i32_to_u64(imm as i32)
                    } else {
                        u64::from(imm)
                    };
                    decoded.push((
                        start,
                        DecodedOp::Lean(format!(".mov {w_str} {} (.imm {val}#64)", REG_NAMES[rm])),
                    ));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                }
            }
            // `lea r, [base + idx*scale + disp]` (8D /r)
            0x8d if i < n => {
                let modrm = code[i];
                let dst = rex_r | usize::from((modrm >> 3) & 7);
                if let Some((consumed, base, idx_opt, scale, disp)) =
                    decode_lea_mem(code, i, rex_x, rex_b)
                {
                    i += consumed;
                    let idx_s = match idx_opt {
                        Some(ir) => format!("(some {})", REG_NAMES[ir]),
                        None => String::from("none"),
                    };
                    decoded.push((
                        start,
                        DecodedOp::Lean(format!(
                            ".lea {w_str} {} {} {idx_s} {scale}#64 {disp}#64",
                            REG_NAMES[dst], REG_NAMES[base]
                        )),
                    ));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                }
            }
            // ALU `r/m, r` (01 add, 09 or, 21 and, 29 sub, 31 xor, 39 cmp, 85 test)
            // and `r, r/m` (03 add, 0B or, 23 and, 2B sub, 33 xor, 3B cmp) — register-only
            0x01 | 0x03 | 0x09 | 0x0b | 0x21 | 0x23 | 0x29 | 0x2b | 0x31 | 0x33 | 0x39 | 0x3b
            | 0x85
                if i < n && (code[i] >> 6) == 0b11 =>
            {
                let modrm = code[i];
                i += 1;
                let reg = rex_r | usize::from((modrm >> 3) & 7);
                let rm = rex_b | usize::from(modrm & 7);
                let (dst, src) = if matches!(op, 0x03 | 0x0b | 0x23 | 0x2b | 0x33 | 0x3b) {
                    (reg, rm)
                } else {
                    (rm, reg)
                };
                let ctor = match op {
                    0x01 | 0x03 => ".add",
                    0x09 | 0x0b => ".or_",
                    0x21 | 0x23 => ".and_",
                    0x29 | 0x2b => ".sub",
                    0x31 | 0x33 => ".xor_",
                    0x39 | 0x3b => ".cmp",
                    0x85 => ".test",
                    _ => unreachable!(),
                };
                decoded.push((
                    start,
                    DecodedOp::Lean(format!(
                        "{ctor} {w_str} {} (.reg {})",
                        REG_NAMES[dst], REG_NAMES[src]
                    )),
                ));
            }
            // ALU `r, imm8` (83 /0..7) or `r, imm32` (81 /0..7) — register-only
            0x81 | 0x83 if i < n && (code[i] >> 6) == 0b11 => {
                let modrm = code[i];
                i += 1;
                let ext = (modrm >> 3) & 7;
                let rm = rex_b | usize::from(modrm & 7);
                let imm_val = if op == 0x83 {
                    if i >= n {
                        decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        break;
                    }
                    let v = sign_ext_i8_to_u64(code[i] as i8);
                    i += 1;
                    v
                } else if let Some(v32) = read_u32(code, i) {
                    i += 4;
                    sign_ext_i32_to_u64(v32 as i32)
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                };
                let ctor = match ext {
                    0 => Some(".add"),
                    1 => Some(".or_"),
                    4 => Some(".and_"),
                    5 => Some(".sub"),
                    6 => Some(".xor_"),
                    7 => Some(".cmp"),
                    _ => None,
                };
                if let Some(c) = ctor {
                    decoded.push((
                        start,
                        DecodedOp::Lean(format!(
                            "{c} {w_str} {} (.imm {imm_val}#64)",
                            REG_NAMES[rm]
                        )),
                    ));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                }
            }
            // `F7 /0` test r, imm32; `F7 /2` not r — register-only
            0xf7 if i < n && (code[i] >> 6) == 0b11 => {
                let modrm = code[i];
                i += 1;
                let ext = (modrm >> 3) & 7;
                let rm = rex_b | usize::from(modrm & 7);
                if ext == 2 {
                    decoded.push((
                        start,
                        DecodedOp::Lean(format!(".not_ {w_str} {}", REG_NAMES[rm])),
                    ));
                } else if ext == 0 {
                    if let Some(v32) = read_u32(code, i) {
                        i += 4;
                        let val = sign_ext_i32_to_u64(v32 as i32);
                        decoded.push((
                            start,
                            DecodedOp::Lean(format!(
                                ".test {w_str} {} (.imm {val}#64)",
                                REG_NAMES[rm]
                            )),
                        ));
                    } else {
                        decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        break;
                    }
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                }
            }
            // `shl`/`shr r, 1` (D1 /4,/5) or `r, imm8` (C1 /4,/5) — register-only
            0xd1 | 0xc1 if i < n && (code[i] >> 6) == 0b11 => {
                let modrm = code[i];
                i += 1;
                let ext = (modrm >> 3) & 7;
                let rm = rex_b | usize::from(modrm & 7);
                let amt = if op == 0xd1 {
                    1u64
                } else if i < n {
                    let v = u64::from(code[i]);
                    i += 1;
                    v
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                };
                match ext {
                    4 => decoded.push((
                        start,
                        DecodedOp::Lean(format!(".shl {w_str} {} {amt}#64", REG_NAMES[rm])),
                    )),
                    5 => decoded.push((
                        start,
                        DecodedOp::Lean(format!(".shr {w_str} {} {amt}#64", REG_NAMES[rm])),
                    )),
                    _ => decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}")))),
                }
            }
            // `jmp rel8` (EB) / `jmp rel32` (E9)
            0xeb if i < n => {
                let rel = code[i] as i8 as i64;
                i += 1;
                decoded.push((start, DecodedOp::JmpTarget(i as i64 + rel)));
            }
            0xe9 => {
                if let Some(rel32) = read_u32(code, i) {
                    i += 4;
                    decoded.push((
                        start,
                        DecodedOp::JmpTarget(i as i64 + (rel32 as i32) as i64),
                    ));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                    break;
                }
            }
            // `jcc rel8` (70..=7F)
            0x70..=0x7f if i < n => {
                let rel = code[i] as i8 as i64;
                i += 1;
                if let Some(cc) = cond_from_cc_nibble(op) {
                    decoded.push((start, DecodedOp::JccTarget(cc, i as i64 + rel)));
                } else {
                    decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                }
            }
            // Two-byte `0F ...` opcodes (`cmovcc`, `setcc`, `jcc rel32`, `movzx`)
            0x0f if i < n => {
                let op2 = code[i];
                i += 1;
                match op2 {
                    0x40..=0x4f if i < n && (code[i] >> 6) == 0b11 => {
                        let modrm = code[i];
                        i += 1;
                        let dst = rex_r | usize::from((modrm >> 3) & 7);
                        let src = rex_b | usize::from(modrm & 7);
                        if let Some(cc) = cond_from_cc_nibble(op2) {
                            decoded.push((
                                start,
                                DecodedOp::Lean(format!(
                                    ".cmov {cc} {w_str} {} {}",
                                    REG_NAMES[dst], REG_NAMES[src]
                                )),
                            ));
                        } else {
                            decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        }
                    }
                    0x90..=0x9f if i < n && (code[i] >> 6) == 0b11 => {
                        let modrm = code[i];
                        i += 1;
                        let dst = rex_b | usize::from(modrm & 7);
                        if let Some(cc) = cond_from_cc_nibble(op2) {
                            decoded.push((
                                start,
                                DecodedOp::Lean(format!(".setcc {cc} {}", REG_NAMES[dst])),
                            ));
                        } else {
                            decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        }
                    }
                    0x80..=0x8f => {
                        if let Some(rel32) = read_u32(code, i) {
                            i += 4;
                            if let Some(cc) = cond_from_cc_nibble(op2) {
                                decoded.push((
                                    start,
                                    DecodedOp::JccTarget(cc, i as i64 + (rel32 as i32) as i64),
                                ));
                            } else {
                                decoded.push((
                                    start,
                                    DecodedOp::Lean(format!(".unsupported {start}")),
                                ));
                            }
                        } else {
                            decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                            break;
                        }
                    }
                    0xb6 if i < n && (code[i] >> 6) == 0b11 => {
                        let modrm = code[i];
                        i += 1;
                        let dst = rex_r | usize::from((modrm >> 3) & 7);
                        let src = rex_b | usize::from(modrm & 7);
                        decoded.push((
                            start,
                            DecodedOp::Lean(format!(
                                ".movzx {w_str} .w8 {} {}",
                                REG_NAMES[dst], REG_NAMES[src]
                            )),
                        ));
                    }
                    _ => {
                        decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                        break;
                    }
                }
            }
            _ => {
                decoded.push((start, DecodedOp::Lean(format!(".unsupported {start}"))));
                break;
            }
        }
    }

    let off_to_pc: BTreeMap<usize, usize> = decoded
        .iter()
        .enumerate()
        .map(|(pc, (off, _))| (*off, pc))
        .collect();

    decoded
        .into_iter()
        .map(|(off, item)| match item {
            DecodedOp::Lean(s) => s,
            DecodedOp::JmpTarget(target) => {
                if let Some(&pc) = usize::try_from(target).ok().and_then(|t| off_to_pc.get(&t)) {
                    format!(".jmp {pc}")
                } else {
                    format!(".unsupported {off}")
                }
            }
            DecodedOp::JccTarget(cc, target) => {
                if let Some(&pc) = usize::try_from(target).ok().and_then(|t| off_to_pc.get(&t)) {
                    format!(".jcc {cc} {pc}")
                } else {
                    format!(".unsupported {off}")
                }
            }
        })
        .collect()
}

fn skip_modrm_mem(code: &[u8], off: usize) -> Option<usize> {
    let modrm = *code.get(off)?;
    let mode = modrm >> 6;
    let rm = modrm & 7;
    let mut len = 1usize;
    if mode == 3 {
        return Some(len);
    }
    if rm == 4 {
        let sib = *code.get(off + len)?;
        len += 1;
        if mode == 0 && (sib & 7) == 5 {
            len += 4;
        }
    } else if mode == 0 && rm == 5 {
        len += 4;
    }
    if mode == 1 {
        len += 1;
    } else if mode == 2 {
        len += 4;
    }
    (off + len <= code.len()).then_some(len)
}

fn decode_lea_mem(
    code: &[u8],
    off: usize,
    rex_x: usize,
    rex_b: usize,
) -> Option<(usize, usize, Option<usize>, u64, u64)> {
    let modrm = *code.get(off)?;
    let mode = modrm >> 6;
    let rm = modrm & 7;
    if mode == 3 || (mode == 0 && rm == 5) {
        return None; // register form or RIP-relative not modeled
    }
    let mut len = 1usize;
    let (base, idx_opt, scale) = if rm == 4 {
        let sib = *code.get(off + len)?;
        len += 1;
        let sc = 1u64 << (sib >> 6);
        let idx_raw = rex_x | usize::from((sib >> 3) & 7);
        let base_raw = sib & 7;
        if mode == 0 && base_raw == 5 {
            return None; // disp32 without base
        }
        let idx_opt = if idx_raw == 4 { None } else { Some(idx_raw) };
        (rex_b | usize::from(base_raw), idx_opt, sc)
    } else {
        (rex_b | usize::from(rm), None, 1u64)
    };
    let disp = match mode {
        0 => 0u64,
        1 => {
            let b = *code.get(off + len)? as i8;
            len += 1;
            sign_ext_i8_to_u64(b)
        }
        2 => {
            let v = read_u32(code, off + len)? as i32;
            len += 4;
            sign_ext_i32_to_u64(v)
        }
        _ => return None,
    };
    Some((len, base, idx_opt, scale, disp))
}

impl VerifierAdapter for X86ElfLeanV4Adapter {
    fn name(&self) -> &'static str {
        "x86-elf-lean4-v4"
    }

    fn supports_language(&self, lang: &str) -> bool {
        matches!(
            lang.to_ascii_lowercase().as_str(),
            "x86-elf-v4" | "v4" | "elf64"
        )
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let Ok(elf_bytes) = std::fs::read(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "x86-elf-v4",
                "cannot read ELF binary",
            );
        };
        let elf_sha = sha256_hex(&elf_bytes);

        // Enforce strict separation of human-pinned v4_spec_file vs untrusted AI v4_proof_file
        let (Some(spec_path), Some(expected_spec_sha), Some(proof_path), Some(theorem_name)) = (
            &ctx.v4_spec_path,
            &ctx.v4_spec_sha256,
            &ctx.v4_proof_path,
            &ctx.theorem_name,
        ) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::SecurityRefused,
                "x86-elf-v4",
                "V4 requires split v4_spec_file + pinned v4_spec_sha256 + v4_proof_file + theorem_name",
            );
        };
        if spec_path == proof_path {
            return AdapterVerifyResult::blocked(
                AdapterStatus::SecurityRefused,
                "x86-elf-v4",
                "v4_spec_file and v4_proof_file must be strictly distinct files",
            );
        }
        let Ok(spec_bytes) = std::fs::read(spec_path) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::SecurityRefused,
                "x86-elf-v4",
                "missing v4_spec_file",
            );
        };
        if sha256_hex(&spec_bytes) != expected_spec_sha.to_ascii_lowercase() {
            return AdapterVerifyResult::blocked(
                AdapterStatus::SecurityRefused,
                "x86-elf-v4",
                "v4_spec_file SHA-256 does not match pinned v4_spec_sha256",
            );
        }
        let spec_text = String::from_utf8_lossy(&spec_bytes);
        let Ok(proof_text) = std::fs::read_to_string(proof_path) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "x86-elf-v4",
                "missing v4_proof_file",
            );
        };

        let ac_spec = scan_source(
            &spec_text,
            "lean4",
            &spec_path.to_string_lossy(),
            ScanOptions::default(),
        )
        .unwrap();
        let ac_proof = scan_source(
            &proof_text,
            "lean4",
            &proof_path.to_string_lossy(),
            ScanOptions::default(),
        )
        .unwrap();
        if !ac_spec.passed || !ac_proof.passed {
            let msg = ac_spec
                .violations
                .iter()
                .chain(ac_proof.violations.iter())
                .map(|v| format!("[{}] {}", v.rule_id, v.message))
                .collect::<Vec<_>>()
                .join("\n");
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "x86-elf-v4",
                msg,
            );
        }

        let vac = match check_non_vacuous_smt(runner, &ctx.contract, &ctx.limits) {
            Ok(v) if v.satisfiable => v,
            Ok(v) => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::VacuousSpec,
                    &v.engine,
                    v.reason,
                );
            }
            Err(e) => {
                return AdapterVerifyResult::blocked(AdapterStatus::VacuousSpec, "vacuity", e);
            }
        };

        let sym = match extract_elf64_x86_symbol(&elf_bytes, &ctx.function_name) {
            Ok(s) => s,
            Err(e) => return AdapterVerifyResult::blocked(AdapterStatus::Failed, "x86-elf-v4", e),
        };
        let lifted = lift_x86_64_bytes_to_lean(sym.bytes);
        if lifted.is_empty() {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "x86-elf-v4",
                "lifted instruction list is empty",
            );
        }

        let Ok(tmp) = tempfile::tempdir() else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "x86-elf-v4",
                "tempdir failed",
            );
        };
        let prog_def = format!(
            "def extractedProg : List CellProofX86.Instr := [\n  {}\n]\n",
            lifted.join(",\n  ")
        );
        let driver = tmp.path().join("v4_driver.lean");
        let driver_src = format!(
            "import CellProofX86\n{prog_def}\n{spec_text}\n{proof_text}\n#print axioms {theorem_name}\n"
        );
        if std::fs::write(&driver, driver_src).is_err() {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "x86-elf-v4",
                "write driver failed",
            );
        }

        let lean_cmd = if let Some(pkg) = &ctx.x86_lean_pkg_dir {
            CommandSpec::new(
                "lake",
                ["env", "lean", "--trust=0", &driver.to_string_lossy()],
            )
            .with_cwd(pkg.clone())
        } else {
            CommandSpec::new("lean", ["--trust=0", &driver.to_string_lossy()])
        };
        let lean_out = runner.run(&lean_cmd, &ctx.limits);
        let combined = format!("{}\n{}", lean_out.stdout, lean_out.stderr)
            .trim()
            .to_string();
        match lean_out.status {
            RunStatus::ToolUnavailable => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::ToolUnavailable,
                    "lean4",
                    combined,
                );
            }
            RunStatus::Timeout => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::Timeout,
                    "x86-elf-v4",
                    combined,
                );
            }
            RunStatus::Success => {}
            _ => {
                return AdapterVerifyResult::blocked(AdapterStatus::Failed, "x86-elf-v4", combined);
            }
        }

        let ax = audit_lean_axioms(
            &lean_out.stdout,
            &[theorem_name.as_str()],
            DEFAULT_ALLOWED_LEAN_AXIOMS,
            "<lean-v4>",
        );
        if !ax.passed {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "lean4-axiom-auditor",
                ax.violations
                    .iter()
                    .map(|v| format!("[{}] {}", v.rule_id, v.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }

        let replay = replay_module(
            runner,
            &driver,
            &ctx.limits,
            ctx.x86_lean_pkg_dir.as_deref(),
        );
        if !replay.ok {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "leanchecker",
                format!(
                    "leanchecker replay failed ({:?}): {}",
                    replay.status, replay.message
                ),
            );
        }

        AdapterVerifyResult {
            status: AdapterStatus::Proved,
            assurance_level: String::from("V4"),
            obligations: vec![
                ObligationRecord {
                    detail: format!("witness={:?}", vac.witness),
                    elapsed_ms: 1,
                    function: ctx.function_name.clone(),
                    kind: String::from("vacuity_sat"),
                    obligation_id: format!("{}::vacuity_sat", ctx.function_name),
                    solver: vac.engine,
                    status: String::from("Proved"),
                },
                ObligationRecord {
                    detail: format!(
                        "lifted {} x86-64 instructions from {}",
                        lifted.len(),
                        sym.raw_name
                    ),
                    elapsed_ms: lean_out.elapsed_ms + replay.elapsed_ms,
                    function: ctx.function_name.clone(),
                    kind: String::from("binary_equiv"),
                    obligation_id: format!("{}::{theorem_name}", ctx.function_name),
                    solver: String::from("lean4-trust0+leanchecker"),
                    status: String::from("Proved"),
                },
            ],
            counterexamples: Vec::new(),
            subset_findings: Vec::new(),
            verifier_tool: String::from("cellproof-x86-elf-lean4"),
            verifier_version: String::from("lean4-trust0"),
            artifact_path: Some(ctx.entry_file.to_string_lossy().replace('\\', "/")),
            artifact_sha256: Some(elf_sha),
            raw_output: combined,
            weak_spec_warning: vac.weak_spec_warning,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_elf64_with_sym(sym_name: &str, machine_code: &[u8]) -> Vec<u8> {
        // Minimal 4-section ELF64 LE (NULL, .text, .symtab, .strtab)
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = 2; // 64-bit
        buf[5] = 1; // little-endian
        buf[6] = 1; // EV_CURRENT
        buf[16..18].copy_from_slice(&1u16.to_le_bytes()); // ET_REL
        buf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        buf[52..54].copy_from_slice(&64u16.to_le_bytes()); // ehsize
        buf[58..60].copy_from_slice(&64u16.to_le_bytes()); // shentsize
        buf[60..62].copy_from_slice(&4u16.to_le_bytes()); // shnum
        buf[62..64].copy_from_slice(&3u16.to_le_bytes()); // shstrndx

        let text_off = buf.len();
        buf.extend_from_slice(machine_code);

        let strtab_off = buf.len();
        let mut strtab = vec![0u8];
        let sym_name_off = strtab.len() as u32;
        strtab.extend_from_slice(sym_name.as_bytes());
        strtab.push(0);
        buf.extend_from_slice(&strtab);

        let symtab_off = buf.len();
        // Symbol 0 (null) + Symbol 1 (target)
        let mut symtab = vec![0u8; 48];
        symtab[24..28].copy_from_slice(&sym_name_off.to_le_bytes());
        symtab[28] = 0x12; // STB_GLOBAL | STT_FUNC
        symtab[30..32].copy_from_slice(&1u16.to_le_bytes()); // .text section index 1
        symtab[32..40].copy_from_slice(&0x1000u64.to_le_bytes()); // st_value
        symtab[40..48].copy_from_slice(&(machine_code.len() as u64).to_le_bytes());
        buf.extend_from_slice(&symtab);

        let shoff = buf.len() as u64;
        buf[40..48].copy_from_slice(&shoff.to_le_bytes());

        let push_shdr =
            |b: &mut Vec<u8>, ty: u32, addr: u64, off: usize, sz: usize, link: u32, ent: u64| {
                let mut h = [0u8; 64];
                h[4..8].copy_from_slice(&ty.to_le_bytes());
                h[16..24].copy_from_slice(&addr.to_le_bytes());
                h[24..32].copy_from_slice(&(off as u64).to_le_bytes());
                h[32..40].copy_from_slice(&(sz as u64).to_le_bytes());
                h[40..44].copy_from_slice(&link.to_le_bytes());
                h[56..64].copy_from_slice(&ent.to_le_bytes());
                b.extend_from_slice(&h);
            };
        push_shdr(&mut buf, 0, 0, 0, 0, 0, 0); // 0: NULL
        push_shdr(&mut buf, 1, 0x1000, text_off, machine_code.len(), 0, 0); // 1: .text
        push_shdr(&mut buf, 2, 0, symtab_off, symtab.len(), 3, 24); // 2: .symtab -> link .strtab (3)
        push_shdr(&mut buf, 3, 0, strtab_off, strtab.len(), 0, 0); // 3: .strtab
        buf
    }

    #[test]
    fn pure_rust_v4_lifts_attenuate_rights_mask_and_fails_closed_on_syscall() {
        // Real x86-64 machine code for `attenuate_rights_mask(rdi, rsi)`:
        //   mov rax, rsi        (48 89 F0)
        //   not rdi             (48 F7 D7)
        //   test rsi, rdi       (48 85 FE)
        //   mov ecx, 0          (B9 00 00 00 00)
        //   cmovne rax, rcx     (48 0F 45 C1)
        //   ret                 (C3)
        let bytes = [
            0x48, 0x89, 0xf0, 0x48, 0xf7, 0xd7, 0x48, 0x85, 0xfe, 0xb9, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x0f, 0x45, 0xc1, 0xc3,
        ];
        let elf = build_minimal_elf64_with_sym("attenuate_rights_mask", &bytes);
        let sym = extract_elf64_x86_symbol(&elf, "attenuate_rights_mask").unwrap();
        let lifted = lift_x86_64_bytes_to_lean(sym.bytes);
        assert_eq!(
            lifted,
            vec![
                ".mov .w64 .rax (.reg .rsi)",
                ".not_ .w64 .rdi",
                ".test .w64 .rsi (.reg .rdi)",
                ".mov .w32 .rcx (.imm 0#64)",
                ".cmov .ne .w64 .rax .rcx",
                ".ret",
            ]
        );

        // Unmodeled opcode `syscall` (0F 05) must fail closed via `.unsupported`
        let bad = lift_x86_64_bytes_to_lean(&[0x0f, 0x05, 0xc3]);
        assert!(bad.iter().any(|s| s.starts_with(".unsupported")));
    }
}
