// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Verifiable Subset Gates (`< 1 ms`, `no_std`) for Rust, C, C++, Zig, Monty-Python,
//! and soundness-restricted pure TypeScript (`bigint`/`boolean`/`SafeInt53`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub mod c_cpp;
pub mod python_monty;
pub mod rust_safe;
pub mod ts_pure;
pub mod zig;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutOfSubsetFinding {
    pub rule_id: String,
    pub file: String,
    pub line_start: usize,
    pub line_end: usize,
    pub message: String,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubsetReport {
    pub language: String,
    pub in_subset: bool,
    pub findings: Vec<OutOfSubsetFinding>,
}

pub(crate) fn line_of(text: &str, pos: usize) -> usize {
    text.as_bytes()[..pos.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

pub(crate) fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

pub(crate) fn find_word_offsets(text: &str, word: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let bytes = text.as_bytes();
    let wlen = word.len();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find(word) {
        let start = pos + rel;
        let end = start + wlen;
        let left_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if left_ok && right_ok {
            hits.push(start);
        }
        pos = start + 1;
    }
    hits
}

pub(crate) fn sort_findings(findings: &mut [OutOfSubsetFinding]) {
    findings.sort_by(|a, b| {
        a.line_start
            .cmp(&b.line_start)
            .then(a.rule_id.cmp(&b.rule_id))
    });
}

/// Run the verifiable subset gate for `language` on `text`.
pub fn check_language_subset(
    text: &str,
    language: &str,
    file_label: &str,
) -> Result<SubsetReport, String> {
    let lang = language.to_ascii_lowercase();
    match lang.as_str() {
        "c" => Ok(c_cpp::check_c_subset(text, file_label)),
        "cpp" | "c++" => Ok(c_cpp::check_cpp_subset(text, file_label)),
        "zig" => Ok(zig::check_zig_subset(text, file_label)),
        "python" | "py" => Ok(python_monty::check_python_monty_subset(text, file_label)),
        "rust" | "rs" => Ok(rust_safe::check_rust_safe_subset(text, file_label)),
        "typescript" | "ts" => Ok(ts_pure::check_ts_pure_subset(text, file_label)),
        "lean4" | "lean" => Ok(SubsetReport {
            language: String::from("lean4"),
            in_subset: true,
            findings: Vec::new(),
        }),
        _ => Err(format!("unsupported language for subset gate: {language}")),
    }
}
