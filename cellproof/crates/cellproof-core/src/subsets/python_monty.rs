// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Verifiable Subset Gate for Strict Typed Monty-Python (`cells/runtimes/python` & Haily `code_run`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::strip_python_noncode;
use crate::subsets::{
    find_word_offsets, is_word_byte, line_of, skip_ws, sort_findings, OutOfSubsetFinding,
    SubsetReport,
};

const FORBIDDEN_CALLS: &[&str] = &[
    "eval",
    "exec",
    "compile",
    "__import__",
    "getattr",
    "setattr",
    "delattr",
    "globals",
    "locals",
];

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

pub fn check_python_monty_subset(text: &str, file_label: &str) -> SubsetReport {
    let code = strip_python_noncode(text);
    let bytes = code.as_bytes();
    let mut findings = Vec::new();

    // Check `async def` and `def <name>(...) -> Ret:` signatures (handles multi-line defs).
    for pos in find_word_offsets(&code, "def") {
        let ln = line_of(&code, pos);
        // Check preceding non-whitespace word for `async`
        let before = code[..pos].trim_end();
        let is_async = before.ends_with("async")
            && (before.len() == 5 || !is_word_byte(before.as_bytes()[before.len() - 6]));

        let name_start = skip_ws(bytes, pos + 3);
        let mut name_end = name_start;
        while name_end < bytes.len() && is_word_byte(bytes[name_end]) {
            name_end += 1;
        }
        let fn_name = &code[name_start..name_end];
        if fn_name.is_empty() {
            continue;
        }
        if is_async {
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("PY_ASYNC_COROUTINE"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: format!(
                    "async function '{fn_name}' is outside synchronous Monty verifiable subset"
                ),
                hint: String::from(
                    "Write pure deterministic functions or verify state machine manually in Lean 4.",
                ),
            });
            continue;
        }

        let lparen = skip_ws(bytes, name_end);
        if lparen >= bytes.len() || bytes[lparen] != b'(' {
            continue;
        }
        let mut depth = 1usize;
        let mut j = lparen + 1;
        while j < bytes.len() && depth > 0 {
            match bytes[j] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("PY_SYNTAX_ERROR"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: format!("unterminated parameter list in function '{fn_name}'"),
                hint: String::from("Fix syntax before running verification."),
            });
            continue;
        }
        let params_str = &code[lparen + 1..j - 1];
        let mut has_varargs = false;
        for raw_param in split_top_level_commas(params_str) {
            if raw_param.is_empty() || raw_param == "/" || raw_param == "*" {
                continue;
            }
            if raw_param.starts_with('*') {
                has_varargs = true;
                continue;
            }
            let head = raw_param.split('=').next().unwrap_or("").trim();
            let param_name = head.split(':').next().unwrap_or("").trim();
            if matches!(param_name, "self" | "cls" | "") {
                continue;
            }
            if !head.contains(':') {
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("PY_MISSING_PARAM_TYPE"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: format!("parameter '{param_name}' in '{fn_name}' lacks type annotation"),
                    hint: String::from(
                        "Annotate every parameter (e.g. `x: int`) so Z3/CrossHair can build symbolic domains.",
                    ),
                });
            }
        }
        if has_varargs {
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("PY_UNTYPED_VARARGS"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: format!("function '{fn_name}' uses *args/**kwargs dynamic arity"),
                hint: String::from("Declare explicit typed parameters."),
            });
        }

        // Scan until `:` at top level after `)` for `-> ReturnType`
        let after_rparen = &code[j..];
        let mut colon_pos = None;
        let mut bdepth = 0usize;
        for (idx, ch) in after_rparen.char_indices() {
            match ch {
                '(' | '[' | '{' => bdepth += 1,
                ')' | ']' | '}' => bdepth = bdepth.saturating_sub(1),
                ':' if bdepth == 0 => {
                    colon_pos = Some(idx);
                    break;
                }
                '\n' if bdepth == 0 => break,
                _ => {}
            }
        }
        let header_tail = colon_pos.map_or("", |c| &after_rparen[..c]);
        if !header_tail.contains("->") {
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("PY_MISSING_RETURN_TYPE"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: format!("function '{fn_name}' lacks return type annotation"),
                hint: String::from("Add explicit `-> ReturnType` annotation."),
            });
        }
    }

    for kw in ["global", "nonlocal"] {
        for pos in find_word_offsets(&code, kw) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("PY_MUTABLE_GLOBAL"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from(
                    "global/nonlocal state mutation breaks modular functional verification",
                ),
                hint: String::from("Pass state explicitly via typed arguments and return values."),
            });
        }
    }

    for pos in find_word_offsets(&code, "yield") {
        let ln = line_of(&code, pos);
        findings.push(OutOfSubsetFinding {
            rule_id: String::from("PY_GENERATOR_YIELD"),
            file: String::from(file_label),
            line_start: ln,
            line_end: ln,
            message: String::from("lazy generator yield is outside Monty auto-verifiable subset"),
            hint: String::from("Return an explicit bounded list/tuple."),
        });
    }

    for &fn_name in FORBIDDEN_CALLS {
        for pos in find_word_offsets(&code, fn_name) {
            let j = skip_ws(bytes, pos + fn_name.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let ln = line_of(&code, pos);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("PY_DYNAMIC_BUILTIN"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: format!("dynamic builtin '{fn_name}()' cannot be statically verified"),
                    hint: String::from("Replace dynamic dispatch with explicit match/if branches."),
                });
            }
        }
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("python"),
        in_subset: findings.is_empty(),
        findings,
    }
}
