// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Verifiable Subset Gate for Zig (`libs/zig-syscall` & Tier-2 Zig modules).

use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::strip_c_zig_noncode;
use crate::subsets::{
    find_word_offsets, is_word_byte, line_of, skip_ws, sort_findings, OutOfSubsetFinding,
    SubsetReport,
};

pub fn check_zig_subset(text: &str, file_label: &str) -> SubsetReport {
    let code = strip_c_zig_noncode(text, false);
    let bytes = code.as_bytes();
    let mut findings = Vec::new();

    for builtin in ["@ptrCast", "@ptrFromInt", "@intFromPtr", "@alignCast"] {
        let mut p = 0usize;
        while let Some(rel) = code[p..].find(builtin) {
            let start = p + rel;
            let j = skip_ws(bytes, start + builtin.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let ln = line_of(&code, start);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("ZIG_RAW_PTR_CAST"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("raw pointer/integer reinterpretation is outside auto-verifiable Zig subset"),
                    hint: String::from("Use typed slices `[]const u8` / `[]T` or attach a developer-authored Lean 4 proof."),
                });
            }
            p = start + 1;
        }
    }

    let mut p = 0usize;
    while let Some(rel) = code[p..].find("@setRuntimeSafety") {
        let start = p + rel;
        let j = skip_ws(bytes, start + "@setRuntimeSafety".len());
        if j < bytes.len() && bytes[j] == b'(' {
            let k = skip_ws(bytes, j + 1);
            if code[k..].starts_with("false") {
                let m = skip_ws(bytes, k + 5);
                if m < bytes.len() && bytes[m] == b')' {
                    let ln = line_of(&code, start);
                    findings.push(OutOfSubsetFinding {
                        rule_id: String::from("ZIG_RUNTIME_SAFETY_OFF"),
                        file: String::from(file_label),
                        line_start: ln,
                        line_end: ln,
                        message: String::from("@setRuntimeSafety(false) disables bounds/overflow traps without static proof"),
                        hint: String::from("Keep runtime safety enabled or prove bounds via Lean 4 V3/V4."),
                    });
                }
            }
        }
        p = start + 1;
    }

    for pos in find_word_offsets(&code, "asm") {
        let j = skip_ws(bytes, pos + 3);
        let is_vol = code[j..].starts_with("volatile")
            && (j + 8 == bytes.len() || !is_word_byte(bytes[j + 8]));
        if is_vol || (j < bytes.len() && bytes[j] == b'(') {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("ZIG_INLINE_ASM"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from("Zig inline assembly (e.g. raw syscall) cannot be auto-discharged by AIR VCGen"),
                hint: String::from("Isolate raw syscall in `libs/zig-syscall` and supply residual assumption + manual Lean 4 proof."),
            });
        }
    }

    for cva in ["@cVaStart", "@cVaArg", "@cVaEnd", "@cVaCopy"] {
        let mut q = 0usize;
        while let Some(rel) = code[q..].find(cva) {
            let start = q + rel;
            let j = skip_ws(bytes, start + cva.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let ln = line_of(&code, start);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("ZIG_C_VARIADIC"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from(
                        "C variadic intrinsics are outside verifiable Zig subset",
                    ),
                    hint: String::from("Use fixed-signature Zig slices or structs."),
                });
            }
            q = start + 1;
        }
    }

    let mut u = 0usize;
    while let Some(rel) = code[u..].find('=') {
        let start = u + rel;
        let j = skip_ws(bytes, start + 1);
        if code[j..].starts_with("undefined") {
            let k = skip_ws(bytes, j + "undefined".len());
            if k < bytes.len() && bytes[k] == b';' {
                let ln = line_of(&code, start);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("ZIG_UNDEFINED_INIT"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("uninitialized `undefined` memory requires manual initialization proof"),
                    hint: String::from("Zero-initialize (`std.mem.zeroes` / `[_]u8{0} ** N`) or provide manual proof."),
                });
            }
        }
        u = start + 1;
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("zig"),
        in_subset: findings.is_empty(),
        findings,
    }
}
