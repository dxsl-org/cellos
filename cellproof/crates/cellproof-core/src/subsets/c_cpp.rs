// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Verifiable Subset Gates for C (`posix-shim`/`mlibc`) and C++ (`cpp-hosted`, ADR-0034).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::strip_c_zig_noncode;
use crate::subsets::{
    find_word_offsets, is_word_byte, line_of, skip_ws, sort_findings, OutOfSubsetFinding,
    SubsetReport,
};

fn scan_common_c_rules(code: &str, file_label: &str, findings: &mut Vec<OutOfSubsetFinding>) {
    let bytes = code.as_bytes();

    // alloca / __builtin_alloca
    for kw in ["alloca", "__builtin_alloca"] {
        for pos in find_word_offsets(code, kw) {
            let j = skip_ws(bytes, pos + kw.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let ln = line_of(code, pos);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("C_ALLOCA"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("dynamic stack allocation alloca() is unbounded"),
                    hint: String::from(
                        "Use a fixed-capacity buffer with explicit length precondition.",
                    ),
                });
            }
        }
    }

    // setjmp / longjmp
    for kw in ["setjmp", "longjmp", "_setjmp", "_longjmp"] {
        for pos in find_word_offsets(code, kw) {
            let j = skip_ws(bytes, pos + kw.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let ln = line_of(code, pos);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("C_SETJMP_LONGJMP"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from(
                        "non-local control flow setjmp/longjmp breaks structured VCGen",
                    ),
                    hint: String::from("Return explicit status codes instead of longjmp."),
                });
            }
        }
    }

    // goto <ident>;
    for pos in find_word_offsets(code, "goto") {
        let j = skip_ws(bytes, pos + 4);
        if j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
            let mut k = j + 1;
            while k < bytes.len() && is_word_byte(bytes[k]) {
                k += 1;
            }
            let m = skip_ws(bytes, k);
            if m < bytes.len() && bytes[m] == b';' {
                let ln = line_of(code, pos);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("C_GOTO"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("unstructured goto jump outside verifiable C subset"),
                    hint: String::from("Rewrite using structured loops/early return or provide a manual Lean 4 proof."),
                });
            }
        }
    }

    // inline asm
    for kw in ["__asm__", "__asm", "asm"] {
        for pos in find_word_offsets(code, kw) {
            let j = skip_ws(bytes, pos + kw.len());
            let is_vol = code[j..].starts_with("volatile")
                && (j + 8 == bytes.len() || !is_word_byte(bytes[j + 8]));
            if is_vol || (j < bytes.len() && bytes[j] == b'(') {
                let ln = line_of(code, pos);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("C_INLINE_ASM"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("inline assembly requires ISA-level manual proof"),
                    hint: String::from("Move assembly behind an attested hardware trait or V4/manual Lean 4 proof."),
                });
            }
        }
    }

    // variadic `, ...)`
    let mut p = 0usize;
    while let Some(rel) = code[p..].find(',') {
        let start = p + rel;
        let j = skip_ws(bytes, start + 1);
        if code[j..].starts_with("...") {
            let k = skip_ws(bytes, j + 3);
            if k < bytes.len() && bytes[k] == b')' {
                let ln = line_of(code, start);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("C_VARIADIC_DEF"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from(
                        "variadic C function definition lacks static type safety",
                    ),
                    hint: String::from("Use fixed-arity typed parameters."),
                });
            }
        }
        p = start + 1;
    }
}

pub fn check_c_subset(text: &str, file_label: &str) -> SubsetReport {
    let code = strip_c_zig_noncode(text, false);
    let mut findings = Vec::new();
    scan_common_c_rules(&code, file_label, &mut findings);

    // Detect obvious runtime Variable-Length Array declarations (`uint8_t buf[n];`)
    let bytes = code.as_bytes();
    const TYPES: &[&str] = &[
        "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int8_t", "int16_t", "int32_t", "int64_t",
        "char", "int", "long", "size_t",
    ];
    for ty in TYPES {
        for pos in find_word_offsets(&code, ty) {
            let j = skip_ws(bytes, pos + ty.len());
            if j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
                let mut k = j + 1;
                while k < bytes.len() && is_word_byte(bytes[k]) {
                    k += 1;
                }
                let lb = skip_ws(bytes, k);
                if lb < bytes.len() && bytes[lb] == b'[' {
                    let id_start = skip_ws(bytes, lb + 1);
                    if id_start < bytes.len() && bytes[id_start].is_ascii_lowercase() {
                        let mut id_end = id_start + 1;
                        while id_end < bytes.len() && is_word_byte(bytes[id_end]) {
                            id_end += 1;
                        }
                        let rb = skip_ws(bytes, id_end);
                        if rb < bytes.len() && bytes[rb] == b']' {
                            let sc = skip_ws(bytes, rb + 1);
                            if sc < bytes.len() && bytes[sc] == b';' {
                                let var_name = &code[id_start..id_end];
                                let ln = line_of(&code, pos);
                                findings.push(OutOfSubsetFinding {
                                    rule_id: String::from("C_VLA"),
                                    file: String::from(file_label),
                                    line_start: ln,
                                    line_end: ln,
                                    message: format!(
                                        "variable-length array indexed by runtime variable '{var_name}'"
                                    ),
                                    hint: String::from(
                                        "Use a constant upper-bounded array size and check `n <= MAX`.",
                                    ),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("c"),
        in_subset: findings.is_empty(),
        findings,
    }
}

fn preserve_extern_c_marker(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0usize;
    while i < bytes.len() {
        if text[i..].starts_with("extern")
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && i + 6 < bytes.len()
            && bytes[i + 6].is_ascii_whitespace()
        {
            let j = skip_ws(bytes, i + 6);
            if text[j..].starts_with("\"C\"") {
                out.push_str("extern __EXTERN_C__");
                i = j + 3;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn check_cpp_subset(text: &str, file_label: &str) -> SubsetReport {
    let marked = preserve_extern_c_marker(text);
    let code = strip_c_zig_noncode(&marked, false).replace("extern __EXTERN_C__", "extern \"C\"");
    let bytes = code.as_bytes();
    let mut findings = Vec::new();
    scan_common_c_rules(&code, file_label, &mut findings);

    for kw in ["throw", "try", "catch"] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("CPP_EXCEPTIONS"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from("C++ exception unwinding is outside automated deductive subset"),
                hint: String::from("Compile logic without exceptions or provide a developer-authored Lean 4 proof + residual boundary."),
            });
        }
    }
    for kw in ["dynamic_cast", "typeid"] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("CPP_RTTI"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from("dynamic RTTI dispatch is outside verifiable C++ subset"),
                hint: String::from("Use static polymorphism/enums or manual Lean 4 proof."),
            });
        }
    }
    for pos in find_word_offsets(&code, "reinterpret_cast") {
        let j = skip_ws(bytes, pos + "reinterpret_cast".len());
        if j < bytes.len() && bytes[j] == b'<' {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("CPP_REINTERPRET_CAST"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from("reinterpret_cast violates typed memory aliasing model"),
                hint: String::from("Use explicit byte serialization or supply a manual proof + residual assumption."),
            });
        }
    }

    // ADR-0034 §4 & §5: every `extern "C"` entrypoint must be `noexcept` and pass no float/double.
    let mut pos = 0usize;
    while let Some(rel) = code[pos..].find("extern \"C\"") {
        let start = pos + rel;
        let after = start + "extern \"C\"".len();
        if let Some(end_rel) = code[after..].find(['{', ';']) {
            let end = after + end_rel;
            let sig = &code[after..end];
            if sig.contains('(') && sig.contains(')') {
                let ln = line_of(&code, start);
                let end_ln = line_of(&code, end);
                if find_word_offsets(sig, "noexcept").is_empty() {
                    findings.push(OutOfSubsetFinding {
                        rule_id: String::from("CPP_ADR0034_MISSING_NOEXCEPT"),
                        file: String::from(file_label),
                        line_start: ln,
                        line_end: end_ln,
                        message: String::from("ADR-0034 violation: extern \"C\" C++ entrypoint lacks `noexcept`"),
                        hint: String::from("Add `noexcept` to every `extern \"C\"` signature so unwinding never crosses FFI."),
                    });
                }
                let has_float = ["float", "double", "__m128", "__m256", "__m512"]
                    .iter()
                    .any(|t| !find_word_offsets(sig, t).is_empty());
                if has_float {
                    findings.push(OutOfSubsetFinding {
                        rule_id: String::from("CPP_ADR0034_FLOAT_FFI"),
                        file: String::from(file_label),
                        line_start: ln,
                        line_end: end_ln,
                        message: String::from("ADR-0034 H1 violation: float/vector type across extern \"C\" ABI boundary"),
                        hint: String::from("Pass fixed-point integers or byte buffers across the FFI boundary."),
                    });
                }
            }
        }
        pos = after;
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("cpp"),
        in_subset: findings.is_empty(),
        findings,
    }
}
