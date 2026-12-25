// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Verifiable Subset Gate for Safe Rust targets (Verus / Kani).

use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::strip_rust_noncode;
use crate::subsets::{
    find_word_offsets, is_word_byte, line_of, skip_ws, sort_findings, OutOfSubsetFinding,
    SubsetReport,
};

pub fn check_rust_safe_subset(text: &str, file_label: &str) -> SubsetReport {
    let code = strip_rust_noncode(text);
    let bytes = code.as_bytes();
    let mut findings = Vec::new();

    for pos in find_word_offsets(&code, "static") {
        let j = skip_ws(bytes, pos + "static".len());
        if code[j..].starts_with("mut") && (j + 3 == bytes.len() || !is_word_byte(bytes[j + 3])) {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("RUST_STATIC_MUT"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from(
                    "`static mut` global mutable state is outside safe Rust subset",
                ),
                hint: String::from(
                    "Pass state explicitly or guard it with a verified cell/lock invariant.",
                ),
            });
        }
    }

    for pos in find_word_offsets(&code, "union") {
        let j = skip_ws(bytes, pos + "union".len());
        if j < bytes.len() && bytes[j].is_ascii_uppercase() {
            let ln = line_of(&code, pos);
            findings.push(OutOfSubsetFinding {
                rule_id: String::from("RUST_UNTAGGED_UNION"),
                file: String::from(file_label),
                line_start: ln,
                line_end: ln,
                message: String::from(
                    "untagged `union` breaks typed memory safety in safe Rust subset",
                ),
                hint: String::from("Use a tagged Rust `enum` or explicit byte serialization."),
            });
        }
    }

    for pat in ["*const", "*mut"] {
        let mut p = 0usize;
        while let Some(rel) = code[p..].find(pat) {
            let start = p + rel;
            let end = start + pat.len();
            if end == bytes.len() || !is_word_byte(bytes[end]) {
                let ln = line_of(&code, start);
                findings.push(OutOfSubsetFinding {
                    rule_id: String::from("RUST_RAW_POINTER"),
                    file: String::from(file_label),
                    line_start: ln,
                    line_end: ln,
                    message: String::from("raw pointer type (*const/*mut) is outside safe Rust verifiable subset"),
                    hint: String::from("Use bounded slices `&[T]` / `&mut [T]` or attach a manual proof + residual."),
                });
            }
            p = start + 1;
        }
    }

    sort_findings(&mut findings);
    SubsetReport {
        language: String::from("rust"),
        in_subset: findings.is_empty(),
        findings,
    }
}
