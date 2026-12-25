// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Soundness-locked Verifiable Subset Gate for Pure TypeScript (`bigint` / `boolean` / `SafeInt53`).
//!
//! NEVER maps unconstrained IEEE-754 `number` (`f64`, `NaN`, `+/-0`, precision loss `> 2^53 - 1`)
//! onto mathematical SMT `Int`. Rejects float literals, `/` float division on non-`bigint`,
//! `any`, `NaN`, `Infinity`, async/DOM side effects, and exceptions.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::strip_ts_noncode;
use crate::subsets::{
    find_word_offsets, is_word_byte, line_of, skip_ws, sort_findings, OutOfSubsetFinding,
    SubsetReport,
};

fn has_float_literal(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let n = bytes.len();
    let mut hits = Vec::new();
    let mut i = 0usize;
    while i < n {
        if bytes[i].is_ascii_digit() && (i == 0 || !is_word_byte(bytes[i - 1])) {
            let start = i;
            while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            if i + 1 < n && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                hits.push(start);
                i += 2;
                while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
        } else {
            i += 1;
        }
    }
    hits
}

pub fn check_ts_pure_subset(text: &str, file_label: &str) -> SubsetReport {
    let code = strip_ts_noncode(text, false);
    let bytes = code.as_bytes();
    let mut findings = Vec::new();

    // Reject unconstrained `any` / `unknown` type annotations
    for kw in ["any", "unknown"] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("TS_UNTYPED_ANY"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: format!("`{kw}` disables static domain typing in ts_pure subset"),
                hint: String::from(
                    "Use explicit `bigint`, `boolean`, or bounded `SafeInt53` types.",
                ),
            });
        }
    }

    // Reject float literals (IEEE-754 `f64` cannot be soundly mapped to SMT `Int`)
    for pos in has_float_literal(&code) {
        let ln = line_of(&code, pos);
        findings.push(OutOfSubsetFinding {
            rule_id: String::from("TS_FLOAT_LITERAL"),
            file: String::from(file_label),
            line_start: ln,
            line_end: ln,
            message: String::from(
                "floating-point literal forbidden in exact-integer ts_pure subset",
            ),
            hint: String::from("Use `bigint` (e.g. `100n`) or scaled fixed-point integers."),
        });
    }

    // Reject `NaN`, `Infinity`, `number` (unconstrained IEEE-754 float64)
    for (kw, rule_id, msg) in [
        (
            "NaN",
            "TS_IEEE754_SPECIAL",
            "`NaN` is outside exact-integer ts_pure subset",
        ),
        (
            "Infinity",
            "TS_IEEE754_SPECIAL",
            "`Infinity` is outside exact-integer ts_pure subset",
        ),
        (
            "number",
            "TS_UNCONSTRAINED_NUMBER",
            "unconstrained IEEE-754 `number` cannot be soundly mapped to SMT Int; use `bigint` or `SafeInt53`",
        ),
    ] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from(rule_id),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from(msg),
                hint: String::from("Declare parameters and returns as `bigint`, `boolean`, or `SafeInt53`."),
            });
        }
    }

    // Reject `/` float division when using `SafeInt53` (only `bigint` `/` is exact integer division)
    let uses_safe_int = !find_word_offsets(&code, "SafeInt53").is_empty();
    if uses_safe_int {
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'/'
                && (i == 0 || bytes[i - 1] != b'/')
                && (i + 1 == bytes.len() || !matches!(bytes[i + 1], b'/' | b'*'))
            {
                let ln = line_of(&code, i);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("TS_FLOAT_DIVISION"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("`/` performs IEEE-754 float division on SafeInt53; use `bigint` for exact division"),
                    hint: String::from("Switch to `bigint` or avoid `/` on SafeInt53."),
                });
            }
        }
    }

    // Reject async/DOM/OOP/exceptions/var
    for (kw, rule_id, msg) in [
        (
            "async",
            "TS_ASYNC_EFFECT",
            "`async` coroutine is outside pure deterministic ts_pure subset",
        ),
        (
            "await",
            "TS_ASYNC_EFFECT",
            "`await` is outside pure deterministic ts_pure subset",
        ),
        (
            "Promise",
            "TS_ASYNC_EFFECT",
            "`Promise` is outside pure deterministic ts_pure subset",
        ),
        (
            "window",
            "TS_IMPURE_GLOBAL",
            "DOM global `window` is forbidden in ts_pure subset",
        ),
        (
            "document",
            "TS_IMPURE_GLOBAL",
            "DOM global `document` is forbidden in ts_pure subset",
        ),
        (
            "fetch",
            "TS_IMPURE_GLOBAL",
            "network call `fetch` is forbidden in ts_pure subset",
        ),
        (
            "class",
            "TS_OOP_STATE",
            "`class` / mutable OOP state is outside ts_pure subset",
        ),
        (
            "this",
            "TS_OOP_STATE",
            "`this` binding is outside ts_pure subset",
        ),
        (
            "var",
            "TS_MUTABLE_VAR",
            "`var` hoisting is forbidden in ts_pure; use `const`",
        ),
        (
            "try",
            "TS_EXCEPTIONS",
            "`try`/`catch`/`throw` unwinding is outside ts_pure subset",
        ),
        (
            "throw",
            "TS_EXCEPTIONS",
            "`throw` unwinding is outside ts_pure subset",
        ),
    ] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from(rule_id),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from(msg),
                hint: String::from(
                    "Keep verified TypeScript functions pure over `bigint`/`boolean`.",
                ),
            });
        }
    }

    // Require explicit return type on `function <name>(...): ReturnType`
    for pos in find_word_offsets(&code, "function") {
        let ln = line_of(&code, pos);
        let j = skip_ws(bytes, pos + "function".len());
        let mut k = j;
        while k < bytes.len() && is_word_byte(bytes[k]) {
            k += 1;
        }
        let lp = skip_ws(bytes, k);
        if lp < bytes.len() && bytes[lp] == b'(' {
            let mut depth = 1usize;
            let mut m = lp + 1;
            while m < bytes.len() && depth > 0 {
                match bytes[m] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                m += 1;
            }
            if depth == 0 {
                let after = &code[m..];
                if let Some(brace) = after.find('{') {
                    let ret_part = after[..brace].trim();
                    if !ret_part.starts_with(':') {
                        findings.push(OutOfSubsetFinding {
                            rule_id: String::from("TS_MISSING_RETURN_TYPE"),
                            file: String::from(file_label),
                            line_start: ln,
                            line_end: ln,
                            message: String::from(
                                "TypeScript function lacks explicit return type annotation",
                            ),
                            hint: String::from("Annotate `: bigint` or `: boolean` explicitly."),
                        });
                    }
                }
            }
        }
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("typescript"),
        in_subset: findings.is_empty(),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_pure_accepts_bigint_and_rejects_unconstrained_number_or_float_div() {
        let ok = "export function clamp(x: bigint, cap: bigint): bigint {\n  if (x > cap) { return cap; }\n  return x;\n}\n";
        let r_ok = check_ts_pure_subset(ok, "clamp.ts");
        assert!(
            r_ok.in_subset,
            "expected clean bigint TS: {:?}",
            r_ok.findings
        );

        let bad_num = "export function half(x: number): number { return x / 2.0; }\n";
        let r_bad = check_ts_pure_subset(bad_num, "half.ts");
        assert!(!r_bad.in_subset);
        assert!(r_bad
            .findings
            .iter()
            .any(|f| f.rule_id == "TS_UNCONSTRAINED_NUMBER"));
        assert!(r_bad
            .findings
            .iter()
            .any(|f| f.rule_id == "TS_FLOAT_LITERAL"));

        let bad_safe_div = "export function q(x: SafeInt53): SafeInt53 { return x / 2; }\n";
        let r_div = check_ts_pure_subset(bad_safe_div, "q.ts");
        assert!(!r_div.in_subset);
        assert!(r_div
            .findings
            .iter()
            .any(|f| f.rule_id == "TS_FLOAT_DIVISION"));
    }
}
