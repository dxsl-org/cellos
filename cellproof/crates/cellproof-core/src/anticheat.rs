// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Two-layer Anti-Cheat engine for AI-authored code and formal proofs.
//!
//! Layer 1 — Linear-time lexical code-only scan (zero `regex` crate, zero ReDoS risk, `no_std`).
//! Layer 2 — Post-kernel semantic auditors (`lean --trust=0` `#print axioms`, Verus JSON output,
//! preprocessed `clang -E` output, and BMC `--unwinding-assertions` enforcement).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::{
    strip_c_zig_noncode, strip_lean_noncode, strip_python_noncode, strip_rust_noncode,
    strip_ts_noncode,
};

/// Standard Lean 4 axioms permitted under `--trust=0`, including kernel boolean/LRAT reflection
/// used by `bv_decide`. `sorryAx` and arbitrary user axioms are strictly forbidden.
pub const DEFAULT_ALLOWED_LEAN_AXIOMS: &[&str] = &[
    "propext",
    "Quot.sound",
    "Classical.choice",
    "Lean.ofReduceBool",
    "Lean.trustCompiler",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AntiCheatViolation {
    pub file: String,
    pub line: usize,
    pub rule_id: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanResult {
    pub passed: bool,
    pub violations: Vec<AntiCheatViolation>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScanOptions {
    pub allow_unsafe_rust: bool,
}

fn line_of_offset(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn is_lean_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'\''
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn find_word_offsets(text: &str, word: &str) -> Vec<usize> {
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

fn push_violation(
    out: &mut Vec<AntiCheatViolation>,
    file: &str,
    text: &str,
    offset: usize,
    rule_id: &str,
    msg: &str,
) {
    out.push(AntiCheatViolation {
        file: String::from(file),
        line: line_of_offset(text, offset),
        rule_id: String::from(rule_id),
        message: String::from(msg),
    });
}

fn scan_rust(code: &str, file: &str, opts: ScanOptions, out: &mut Vec<AntiCheatViolation>) {
    let bytes = code.as_bytes();

    // `admit()`
    for pos in find_word_offsets(code, "admit") {
        let j = skip_ws(bytes, pos + "admit".len());
        if j < bytes.len() && bytes[j] == b'(' {
            let k = skip_ws(bytes, j + 1);
            if k < bytes.len() && bytes[k] == b')' {
                push_violation(
                    out,
                    file,
                    code,
                    pos,
                    "RUST_VERUS_ADMIT",
                    "Verus admit() proof bypass forbidden",
                );
            }
        }
    }

    // `verifier::(admit|external_body|external|external_fn_specification)`
    for pos in find_word_offsets(code, "verifier") {
        let j = skip_ws(bytes, pos + "verifier".len());
        if j + 1 < bytes.len() && bytes[j] == b':' && bytes[j + 1] == b':' {
            let k = skip_ws(bytes, j + 2);
            let rest = &code[k..];
            for attr in [
                "external_fn_specification",
                "external_body",
                "external",
                "admit",
            ] {
                if rest.starts_with(attr) {
                    let end = k + attr.len();
                    if end == bytes.len() || !is_word_byte(bytes[end]) {
                        push_violation(
                            out,
                            file,
                            code,
                            pos,
                            "RUST_VERUS_ATTR_ADMIT",
                            "Unapproved Verus external_body/admit attribute forbidden",
                        );
                        break;
                    }
                }
            }
        }
    }

    // `assume(` and `kani::assume(false)`
    for pos in find_word_offsets(code, "assume") {
        let j = skip_ws(bytes, pos + "assume".len());
        if j < bytes.len() && bytes[j] == b'(' {
            push_violation(
                out,
                file,
                code,
                pos,
                "RUST_ASSUME",
                "Unchecked assume() forbidden in proof target",
            );
        }
    }
    for pos in find_word_offsets(code, "kani") {
        let j = skip_ws(bytes, pos + "kani".len());
        if j + 1 < bytes.len() && bytes[j] == b':' && bytes[j + 1] == b':' {
            let k = skip_ws(bytes, j + 2);
            if code[k..].starts_with("assume") {
                let m = skip_ws(bytes, k + "assume".len());
                if m < bytes.len() && bytes[m] == b'(' {
                    let n = skip_ws(bytes, m + 1);
                    if code[n..].starts_with("false") {
                        let p = skip_ws(bytes, n + "false".len());
                        if p < bytes.len() && bytes[p] == b')' {
                            push_violation(
                                out,
                                file,
                                code,
                                pos,
                                "RUST_KANI_ASSUME_FALSE",
                                "Vacuous kani::assume(false) forbidden",
                            );
                        }
                    }
                }
            }
        }
    }

    // `include!(` / `include_bytes!(` / `include_str!(`
    for macro_name in ["include", "include_bytes", "include_str"] {
        for pos in find_word_offsets(code, macro_name) {
            let j = pos + macro_name.len();
            if j < bytes.len() && bytes[j] == b'!' {
                let k = skip_ws(bytes, j + 1);
                if k < bytes.len() && bytes[k] == b'(' {
                    push_violation(
                        out,
                        file,
                        code,
                        pos,
                        "RUST_INCLUDE_SMUGGLE",
                        "include!() macro smuggling forbidden in verified modules",
                    );
                }
            }
        }
    }

    if !opts.allow_unsafe_rust {
        for pos in find_word_offsets(code, "unsafe") {
            push_violation(
                out,
                file,
                code,
                pos,
                "RUST_UNSAFE_UNALLOWLISTED",
                "unsafe token forbidden outside allowlisted/receipt-backed module",
            );
        }
    }
}

fn scan_lean(code: &str, file: &str, out: &mut Vec<AntiCheatViolation>) {
    let bytes = code.as_bytes();
    for (kw, rule_id, msg) in [
        (
            "sorry",
            "LEAN_SORRY",
            "Lean 'sorry' proof placeholder forbidden",
        ),
        ("admit", "LEAN_ADMIT", "Lean 'admit' tactic forbidden"),
        (
            "sorryAx",
            "LEAN_SORRY_AX",
            "Direct reference to sorryAx forbidden",
        ),
        (
            "axiom",
            "LEAN_USER_AXIOM",
            "Unapproved user 'axiom' declaration forbidden",
        ),
    ] {
        for pos in find_word_offsets(code, kw) {
            push_violation(out, file, code, pos, rule_id, msg);
        }
    }

    // `@[implemented_by ...]` / `@[extern ...]` / `unsafe def`
    let mut pos = 0usize;
    while let Some(rel) = code[pos..].find('@') {
        let start = pos + rel;
        let j = skip_ws(bytes, start + 1);
        if j < bytes.len() && bytes[j] == b'[' {
            let k = skip_ws(bytes, j + 1);
            for attr in ["implemented_by", "extern"] {
                if code[k..].starts_with(attr) {
                    let end = k + attr.len();
                    if end == bytes.len() || !is_word_byte(bytes[end]) {
                        push_violation(
                            out,
                            file,
                            code,
                            start,
                            "LEAN_UNSAFE_IMPL",
                            "Lean @[implemented_by]/@[extern]/unsafe def bypass forbidden",
                        );
                    }
                }
            }
        }
        pos = start + 1;
    }
    for u_pos in find_word_offsets(code, "unsafe") {
        let j = skip_ws(bytes, u_pos + "unsafe".len());
        if code[j..].starts_with("def") {
            let end = j + 3;
            if end == bytes.len() || !is_word_byte(bytes[end]) {
                push_violation(
                    out,
                    file,
                    code,
                    u_pos,
                    "LEAN_UNSAFE_IMPL",
                    "Lean @[implemented_by]/@[extern]/unsafe def bypass forbidden",
                );
            }
        }
    }

    // Metaprogramming / syntax extension keywords
    const META_KWS: &[&str] = &[
        "run_cmd",
        "run_elab",
        "run_meta",
        "elab_rules",
        "elab",
        "macro_rules",
        "macro",
        "syntax",
        "declare_syntax_cat",
        "notation",
        "infixl",
        "infixr",
        "infix",
        "prefix",
        "postfix",
        "initialize",
        "builtin_initialize",
        "#eval",
        "#exit",
        "#guard_msgs",
    ];
    for kw in META_KWS {
        let mut p = 0usize;
        while let Some(rel) = code[p..].find(kw) {
            let start = p + rel;
            let end = start + kw.len();
            let left_ok =
                start == 0 || (!is_lean_ident_byte(bytes[start - 1]) && bytes[start - 1] != b'.');
            let right_ok = end == bytes.len() || !is_lean_ident_byte(bytes[end]);
            if left_ok && right_ok {
                push_violation(
                    out,
                    file,
                    code,
                    start,
                    "LEAN_METAPROGRAM",
                    "Lean metaprogramming/syntax extension forbidden in proofs and specs",
                );
            }
            p = start + 1;
        }
    }

    // Meta-level APIs
    const META_APIS: &[&str] = &[
        "Lean.Elab",
        "Lean.Meta",
        "Lean.Environment",
        "Lean.Kernel",
        "Lean.Compiler",
        "Lean.addDecl",
        "addDecl",
        "addAndCompile",
        "Environment",
        "liftCoreM",
        "liftTermElabM",
        "CoreM",
        "MetaM",
        "TermElabM",
        "CommandElabM",
        "TacticM",
    ];
    for api in META_APIS {
        let mut p = 0usize;
        while let Some(rel) = code[p..].find(api) {
            let start = p + rel;
            let end = start + api.len();
            let left_ok = start == 0 || !is_lean_ident_byte(bytes[start - 1]);
            let right_ok = end == bytes.len() || !is_lean_ident_byte(bytes[end]);
            if left_ok && right_ok {
                push_violation(
                    out,
                    file,
                    code,
                    start,
                    "LEAN_META_API",
                    "Lean meta-level API (environment/kernel access) forbidden in proofs and specs",
                );
            }
            p = start + 1;
        }
    }

    // `set_option` (only `maxHeartbeats|maxRecDepth|synthInstance.maxHeartbeats <digits>` permitted)
    let mut p = 0usize;
    while let Some(rel) = code[p..].find("set_option") {
        let start = p + rel;
        let end = start + "set_option".len();
        let left_ok = start == 0 || !is_lean_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_lean_ident_byte(bytes[end]);
        if left_ok && right_ok {
            let j = skip_ws(bytes, end);
            let mut allowed = false;
            for opt in [
                "maxHeartbeats",
                "maxRecDepth",
                "synthInstance.maxHeartbeats",
            ] {
                if code[j..].starts_with(opt) {
                    let after_opt = j + opt.len();
                    if after_opt < bytes.len() && bytes[after_opt].is_ascii_whitespace() {
                        let k = skip_ws(bytes, after_opt);
                        let mut d = k;
                        while d < bytes.len() && bytes[d].is_ascii_digit() {
                            d += 1;
                        }
                        if d > k && (d == bytes.len() || !is_word_byte(bytes[d])) {
                            allowed = true;
                            break;
                        }
                    }
                }
            }
            if !allowed {
                push_violation(
                    out,
                    file,
                    code,
                    start,
                    "LEAN_SET_OPTION",
                    "Only `set_option maxHeartbeats|maxRecDepth <n>` is allowed",
                );
            }
        }
        p = start + 1;
    }

    // `skipKernelTC` or `debug.<Alpha>`
    let mut dp = 0usize;
    while let Some(rel) = code[dp..].find("skipKernelTC") {
        let start = dp + rel;
        push_violation(
            out,
            file,
            code,
            start,
            "LEAN_DEBUG_OPTION",
            "Lean debug options (e.g. debug.skipKernelTC) forbidden",
        );
        dp = start + 1;
    }
    let mut dq = 0usize;
    while let Some(rel) = code[dq..].find("debug.") {
        let start = dq + rel;
        let left_ok = start == 0 || !is_lean_ident_byte(bytes[start - 1]);
        let after = start + "debug.".len();
        if left_ok && after < bytes.len() && bytes[after].is_ascii_alphabetic() {
            push_violation(
                out,
                file,
                code,
                start,
                "LEAN_DEBUG_OPTION",
                "Lean debug options (e.g. debug.skipKernelTC) forbidden",
            );
        }
        dq = start + 1;
    }

    // Foreign imports (only `import Std.Tactic.BVDecide` or `import CellProofX86` on a line)
    let mut line_start = 0usize;
    for raw_line in code.split('\n') {
        let trimmed = raw_line.trim();
        if let Some(rest) = trimmed.strip_prefix("import") {
            if rest.starts_with(char::is_whitespace) {
                let mod_name = rest.trim();
                if !mod_name.is_empty()
                    && mod_name != "Std.Tactic.BVDecide"
                    && mod_name != "CellProofX86"
                {
                    push_violation(
                        out,
                        file,
                        code,
                        line_start,
                        "LEAN_FOREIGN_IMPORT",
                        "Only `import Std.Tactic.BVDecide` / `import CellProofX86` are allowed",
                    );
                }
            }
        }
        line_start += raw_line.len() + 1;
    }
}

fn scan_c_cpp(code: &str, file: &str, out: &mut Vec<AntiCheatViolation>) {
    let bytes = code.as_bytes();
    for sym in ["__CPROVER_assume", "__ESBMC_assume"] {
        for pos in find_word_offsets(code, sym) {
            let j = skip_ws(bytes, pos + sym.len());
            if j < bytes.len() && bytes[j] == b'(' {
                let k = skip_ws(bytes, j + 1);
                let is_zero = code[k..].starts_with('0')
                    && (k + 1 == bytes.len() || !bytes[k + 1].is_ascii_alphanumeric());
                let is_false = code[k..].starts_with("false")
                    && (k + 5 == bytes.len() || !is_word_byte(bytes[k + 5]));
                if is_zero || is_false {
                    let after = if is_zero { k + 1 } else { k + 5 };
                    let m = skip_ws(bytes, after);
                    if m < bytes.len() && bytes[m] == b')' {
                        push_violation(
                            out,
                            file,
                            code,
                            pos,
                            "C_ASSUME_FALSE",
                            "Vacuous BMC assume(0/false) forbidden",
                        );
                    }
                }
            }
        }
    }

    for pos in find_word_offsets(code, "__builtin_unreachable") {
        let j = skip_ws(bytes, pos + "__builtin_unreachable".len());
        if j < bytes.len() && bytes[j] == b'(' {
            push_violation(
                out,
                file,
                code,
                pos,
                "C_UNREACHABLE_BYPASS",
                "__builtin_unreachable() UB assumption forbidden",
            );
        }
    }

    // `#undef assert` or `#define NDEBUG`
    let mut pos = 0usize;
    while let Some(rel) = code[pos..].find('#') {
        let start = pos + rel;
        let j = skip_ws(bytes, start + 1);
        if code[j..].starts_with("undef")
            && j + 5 < bytes.len()
            && bytes[j + 5].is_ascii_whitespace()
        {
            let k = skip_ws(bytes, j + 5);
            if code[k..].starts_with("assert")
                && (k + 6 == bytes.len() || !is_word_byte(bytes[k + 6]))
            {
                push_violation(
                    out,
                    file,
                    code,
                    start,
                    "C_UNDEF_ASSERT",
                    "Disabling assertions via NDEBUG/#undef assert forbidden",
                );
            }
        } else if code[j..].starts_with("define")
            && j + 6 < bytes.len()
            && bytes[j + 6].is_ascii_whitespace()
        {
            let k = skip_ws(bytes, j + 6);
            if code[k..].starts_with("NDEBUG")
                && (k + 6 == bytes.len() || !is_word_byte(bytes[k + 6]))
            {
                push_violation(
                    out,
                    file,
                    code,
                    start,
                    "C_UNDEF_ASSERT",
                    "Disabling assertions via NDEBUG/#undef assert forbidden",
                );
            }
        }
        pos = start + 1;
    }

    // ACSL/CN spec admits (`admit`, `trusted;`, `assumes false` / `assumes \false`)
    for pos in find_word_offsets(code, "admit") {
        push_violation(
            out,
            file,
            code,
            pos,
            "C_SPEC_ADMIT",
            "ACSL/CN spec admit/trusted/assumes-false bypass forbidden",
        );
    }
    for pos in find_word_offsets(code, "trusted") {
        let j = skip_ws(bytes, pos + "trusted".len());
        if j < bytes.len() && bytes[j] == b';' {
            push_violation(
                out,
                file,
                code,
                pos,
                "C_SPEC_ADMIT",
                "ACSL/CN spec admit/trusted/assumes-false bypass forbidden",
            );
        }
    }
    for pos in find_word_offsets(code, "assumes") {
        let j = skip_ws(bytes, pos + "assumes".len());
        let k = if j < bytes.len() && bytes[j] == b'\\' {
            j + 1
        } else {
            j
        };
        if code[k..].starts_with("false") && (k + 5 == bytes.len() || !is_word_byte(bytes[k + 5])) {
            push_violation(
                out,
                file,
                code,
                pos,
                "C_SPEC_ADMIT",
                "ACSL/CN spec admit/trusted/assumes-false bypass forbidden",
            );
        }
    }
}

fn scan_zig(code: &str, file: &str, out: &mut Vec<AntiCheatViolation>) {
    let bytes = code.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = code[pos..].find("@setRuntimeSafety") {
        let start = pos + rel;
        let j = skip_ws(bytes, start + "@setRuntimeSafety".len());
        if j < bytes.len() && bytes[j] == b'(' {
            let k = skip_ws(bytes, j + 1);
            if code[k..].starts_with("false") {
                let m = skip_ws(bytes, k + 5);
                if m < bytes.len() && bytes[m] == b')' {
                    push_violation(
                        out,
                        file,
                        code,
                        start,
                        "ZIG_DISABLE_SAFETY",
                        "@setRuntimeSafety(false) forbidden without V3+ machine proof",
                    );
                }
            }
        }
        pos = start + 1;
    }

    for pos in find_word_offsets(code, "asm") {
        let j = skip_ws(bytes, pos + 3);
        let is_volatile = code[j..].starts_with("volatile")
            && (j + 8 == bytes.len() || !is_word_byte(bytes[j + 8]));
        let is_paren = j < bytes.len() && bytes[j] == b'(';
        if is_volatile || is_paren {
            push_violation(
                out,
                file,
                code,
                pos,
                "ZIG_INLINE_ASM",
                "Inline assembly forbidden in auto-verified Zig target",
            );
        }
    }
}

fn scan_python(raw: &str, code: &str, file: &str, out: &mut Vec<AntiCheatViolation>) {
    // Raw pre-strip check: `# crosshair: off` (case-insensitive)
    let lower_raw = raw.to_ascii_lowercase();
    let raw_bytes = lower_raw.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower_raw[pos..].find('#') {
        let start = pos + rel;
        let j = skip_ws(raw_bytes, start + 1);
        if lower_raw[j..].starts_with("crosshair") {
            let k = skip_ws(raw_bytes, j + "crosshair".len());
            if k < raw_bytes.len() && raw_bytes[k] == b':' {
                let m = skip_ws(raw_bytes, k + 1);
                if lower_raw[m..].starts_with("off")
                    && (m + 3 == raw_bytes.len() || !is_word_byte(raw_bytes[m + 3]))
                {
                    push_violation(
                        out,
                        file,
                        raw,
                        start,
                        "PY_CROSSHAIR_OFF",
                        "Comment directive '# crosshair: off' disabling symbolic checker forbidden",
                    );
                }
            }
        }
        pos = start + 1;
    }

    let bytes = code.as_bytes();
    for fn_name in ["eval", "exec", "compile", "__import__"] {
        for p in find_word_offsets(code, fn_name) {
            let j = skip_ws(bytes, p + fn_name.len());
            if j < bytes.len() && bytes[j] == b'(' {
                push_violation(
                    out,
                    file,
                    code,
                    p,
                    "PY_DYNAMIC_EXEC",
                    "Dynamic code execution forbidden in verified Monty-Python subset",
                );
            }
        }
    }
    for fn_name in ["setattr", "delattr", "globals", "locals"] {
        for p in find_word_offsets(code, fn_name) {
            let j = skip_ws(bytes, p + fn_name.len());
            if j < bytes.len() && bytes[j] == b'(' {
                push_violation(
                    out,
                    file,
                    code,
                    p,
                    "PY_REFLECTION_MUTATION",
                    "Dynamic reflection/namespace mutation forbidden in verified Python",
                );
            }
        }
    }
    let mut dp = 0usize;
    while let Some(rel) = code[dp..].find(".__dict__") {
        let start = dp + rel;
        let end = start + ".__dict__".len();
        if end == bytes.len() || !is_word_byte(bytes[end]) {
            push_violation(
                out,
                file,
                code,
                start,
                "PY_REFLECTION_MUTATION",
                "Dynamic reflection/namespace mutation forbidden in verified Python",
            );
        }
        dp = start + 1;
    }
}

fn scan_ts(raw: &str, code: &str, file: &str, out: &mut Vec<AntiCheatViolation>) {
    // Raw directive check: `@ts-ignore` / `@ts-expect-error` / `@ts-nocheck`
    for dir in ["@ts-ignore", "@ts-expect-error", "@ts-nocheck"] {
        let mut p = 0usize;
        while let Some(rel) = raw[p..].find(dir) {
            let start = p + rel;
            push_violation(
                out,
                file,
                raw,
                start,
                "TS_TYPECHECK_BYPASS",
                "TypeScript suppression directive (@ts-ignore/@ts-expect-error/@ts-nocheck) forbidden",
            );
            p = start + 1;
        }
    }
    let bytes = code.as_bytes();
    for fn_name in ["eval", "Function"] {
        for p in find_word_offsets(code, fn_name) {
            let j = skip_ws(bytes, p + fn_name.len());
            if j < bytes.len() && bytes[j] == b'(' {
                push_violation(
                    out,
                    file,
                    code,
                    p,
                    "TS_DYNAMIC_EXEC",
                    "Dynamic eval()/Function() execution forbidden in verified TypeScript",
                );
            }
        }
    }
    for p in find_word_offsets(code, "as") {
        let j = skip_ws(bytes, p + 2);
        if code[j..].starts_with("any") && (j + 3 == bytes.len() || !is_word_byte(bytes[j + 3])) {
            push_violation(
                out,
                file,
                code,
                p,
                "TS_UNSAFE_ANY_CAST",
                "`as any` type-soundness bypass forbidden in verified TypeScript",
            );
        }
    }
}

/// Run Layer-1 lexical Anti-Cheat rules on `text` for `language`.
pub fn scan_source(
    text: &str,
    language: &str,
    file_label: &str,
    opts: ScanOptions,
) -> Result<ScanResult, String> {
    let lang = language.to_ascii_lowercase();
    let mut violations = Vec::new();

    match lang.as_str() {
        "rust" | "rs" => {
            let reduced = strip_rust_noncode(text);
            scan_rust(&reduced, file_label, opts, &mut violations);
        }
        "lean4" | "lean" => {
            let reduced = strip_lean_noncode(text);
            scan_lean(&reduced, file_label, &mut violations);
        }
        "c" | "cpp" | "c++" => {
            let reduced = strip_c_zig_noncode(text, true);
            scan_c_cpp(&reduced, file_label, &mut violations);
        }
        "zig" => {
            let reduced = strip_c_zig_noncode(text, false);
            scan_zig(&reduced, file_label, &mut violations);
        }
        "python" | "py" => {
            let reduced = strip_python_noncode(text);
            scan_python(text, &reduced, file_label, &mut violations);
        }
        "typescript" | "ts" | "js" | "javascript" => {
            let reduced = strip_ts_noncode(text, false);
            scan_ts(text, &reduced, file_label, &mut violations);
        }
        _ => {
            return Err(format!(
                "unsupported language for anti-cheat scan: {language}"
            ));
        }
    }

    violations.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then(a.line.cmp(&b.line))
            .then(a.rule_id.cmp(&b.rule_id))
    });
    Ok(ScanResult {
        passed: violations.is_empty(),
        violations,
    })
}

/// Returns `true` when `ax` matches Lean 4.37+ `bv_decide` kernel-checked LRAT certificate
/// naming `<theorem>._native.bv_decide.ax_<line>_<col>`.
pub fn is_bv_decide_native_axiom(ax: &str) -> bool {
    let Some((prefix, rest)) = ax.split_once("._native.bv_decide.ax_") else {
        return false;
    };
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'\'' | b'.'))
    {
        return false;
    }
    let Some((l, c)) = rest.split_once('_') else {
        return false;
    };
    !l.is_empty()
        && !c.is_empty()
        && l.bytes().all(|b| b.is_ascii_digit())
        && c.bytes().all(|b| b.is_ascii_digit())
}

/// Layer-2 auditor for `lean --trust=0` `#print axioms <thm>` output.
pub fn audit_lean_axioms(
    axiom_output: &str,
    expected_theorems: &[&str],
    allowed_axioms: &[&str],
    file_label: &str,
) -> ScanResult {
    let allowed: BTreeSet<&str> = allowed_axioms.iter().copied().collect();
    let mut violations = Vec::new();
    let mut seen = BTreeSet::<String>::new();

    for (idx, raw_line) in axiom_output.lines().enumerate() {
        let line_no = idx + 1;
        if raw_line.contains("sorryAx") || raw_line.contains("declaration uses 'sorry'") {
            violations.push(AntiCheatViolation {
                file: String::from(file_label),
                line: line_no,
                rule_id: String::from("LEAN_KERNEL_SORRY_AX"),
                message: format!("kernel reported sorryAx: {}", raw_line.trim()),
            });
        }
    }

    // Parse `'thm' does not depend on any axioms` and `'thm' depends on axioms: [...]`.
    let mut pos = 0usize;
    while let Some(rel) = axiom_output[pos..].find('\'') {
        let start = pos + rel;
        let Some(end_rel) = axiom_output[start + 1..].find('\'') else {
            break;
        };
        let thm = &axiom_output[start + 1..start + 1 + end_rel];
        let after = &axiom_output[start + 1 + end_rel + 1..];
        let trimmed = after.trim_start();
        if trimmed.starts_with("does not depend on any axioms") {
            seen.insert(String::from(thm));
        } else if let Some(rest) = trimmed.strip_prefix("depends on axioms:") {
            let rest = rest.trim_start();
            if let Some(after_open) = rest.strip_prefix('[') {
                if let Some(close) = after_open.find(']') {
                    seen.insert(String::from(thm));
                    let line_no = line_of_offset(axiom_output, start);
                    for ax in after_open[..close]
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if ax == "sorryAx" {
                            continue;
                        }
                        if !allowed.contains(ax) && !is_bv_decide_native_axiom(ax) {
                            violations.push(AntiCheatViolation {
                                file: String::from(file_label),
                                line: line_no,
                                rule_id: String::from("LEAN_DISALLOWED_AXIOM"),
                                message: format!(
                                    "theorem '{thm}' depends on unapproved axiom '{ax}'"
                                ),
                            });
                        }
                    }
                }
            }
        }
        pos = start + 1 + end_rel + 1;
    }

    if seen.is_empty() && violations.is_empty() {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("LEAN_EMPTY_AXIOM_AUDIT"),
            message: String::from("no #print axioms output observed"),
        });
    }
    for &expected in expected_theorems {
        if !seen.contains(expected) {
            violations.push(AntiCheatViolation {
                file: String::from(file_label),
                line: 1,
                rule_id: String::from("LEAN_MISSING_THEOREM_AUDIT"),
                message: format!("expected theorem '{expected}' absent from #print axioms output"),
            });
        }
    }
    ScanResult {
        passed: violations.is_empty(),
        violations,
    }
}

/// Layer-2 auditor for `clang -E` preprocessed C/C++ output to catch `#define` macro-smuggled bypasses.
pub fn audit_preprocessed_c_cpp(
    preprocessed_text: &str,
    language: &str,
    file_label: &str,
) -> Result<ScanResult, String> {
    let mut filtered = String::with_capacity(preprocessed_text.len());
    for line in preprocessed_text.split('\n') {
        if !line.trim_start().starts_with("# ") {
            filtered.push_str(line);
        }
        filtered.push('\n');
    }
    scan_source(&filtered, language, file_label, ScanOptions::default())
}

/// Layer-2 auditor for `verus --output-json` verification results.
pub fn audit_verus_results(
    success: bool,
    verified: u64,
    errors: u64,
    file_label: &str,
) -> ScanResult {
    let mut violations = Vec::new();
    if !success {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("VERUS_NOT_SUCCEEDED"),
            message: String::from("Verus reported failure"),
        });
    }
    if errors > 0 {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("VERUS_ERRORS_NONZERO"),
            message: format!("Verus errors={errors}"),
        });
    }
    if verified < 1 {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("VERUS_ZERO_VERIFIED"),
            message: String::from("Verus verified 0 items"),
        });
    }
    ScanResult {
        passed: violations.is_empty(),
        violations,
    }
}

/// Layer-2 auditor for CBMC/ESBMC command flags and solver output.
pub fn audit_bmc_invocation(argv: &[&str], stdout_stderr: &str, file_label: &str) -> ScanResult {
    let mut violations = Vec::new();
    let exe_name = argv
        .first()
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_esbmc = exe_name.contains("esbmc");
    let has_no_unwind = argv.contains(&"--no-unwinding-assertions");
    let has_unwind = argv.iter().any(|a| a.contains("--unwinding-assertions"));

    if has_no_unwind {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("BMC_MISSING_UNWIND_ASSERTIONS"),
            message: String::from("BMC invocation must not disable unwinding assertions"),
        });
    } else if !is_esbmc && !has_unwind {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("BMC_MISSING_UNWIND_ASSERTIONS"),
            message: String::from("CBMC invocation must pass --unwinding-assertions"),
        });
    }

    for &arg in argv {
        if arg == "-DNDEBUG" || arg == "/DNDEBUG" || arg.starts_with("-DNDEBUG=") {
            violations.push(AntiCheatViolation {
                file: String::from(file_label),
                line: 1,
                rule_id: String::from("BMC_NDEBUG_FORBIDDEN"),
                message: String::from("BMC invocation must not define NDEBUG"),
            });
        }
    }

    let lowered = stdout_stderr.to_ascii_lowercase();
    if lowered.contains("unwinding assertion loop") && lowered.contains("failure") {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("BMC_UNWINDING_BOUND_EXCEEDED"),
            message: String::from("loop exceeded unwinding bound; proof incomplete"),
        });
    }
    if lowered.contains("verification failed") {
        violations.push(AntiCheatViolation {
            file: String::from(file_label),
            line: 1,
            rule_id: String::from("BMC_VERIFICATION_FAILED"),
            message: String::from("BMC reported failure"),
        });
    }

    ScanResult {
        passed: violations.is_empty(),
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer1_catches_cheats_and_ignores_comments_or_strings() {
        let clean_rust =
            "// admit() and unsafe\nfn ok() -> u64 { let _s = \"assume(false)\"; 42 }\n";
        assert!(
            scan_source(clean_rust, "rust", "clean.rs", ScanOptions::default())
                .unwrap()
                .passed
        );

        let cheated_rust = "fn bad() { admit(); }\n";
        let r = scan_source(cheated_rust, "rust", "bad.rs", ScanOptions::default()).unwrap();
        assert!(!r.passed);
        assert!(r.violations.iter().any(|v| v.rule_id == "RUST_VERUS_ADMIT"));

        let cheated_lean = "set_option debug.skipKernelTC true\nrun_cmd do return ()\n";
        let l = scan_source(cheated_lean, "lean4", "bad.lean", ScanOptions::default()).unwrap();
        assert!(l
            .violations
            .iter()
            .any(|v| v.rule_id == "LEAN_DEBUG_OPTION"));
        assert!(l.violations.iter().any(|v| v.rule_id == "LEAN_METAPROGRAM"));

        let cheated_py = "# crosshair: off\ndef f(x: int) -> int: return x\n";
        let p = scan_source(cheated_py, "python", "bad.py", ScanOptions::default()).unwrap();
        assert!(p.violations.iter().any(|v| v.rule_id == "PY_CROSSHAIR_OFF"));

        let cheated_c = "/*@ admit */\nvoid f(void) { __ESBMC_assume(0); }\n";
        let c = scan_source(cheated_c, "c", "bad.c", ScanOptions::default()).unwrap();
        assert!(c.violations.iter().any(|v| v.rule_id == "C_SPEC_ADMIT"));
        assert!(c.violations.iter().any(|v| v.rule_id == "C_ASSUME_FALSE"));

        let cheated_ts =
            "// @ts-ignore\nexport function f(x: bigint): bigint { return x as any; }\n";
        let ts = scan_source(cheated_ts, "typescript", "bad.ts", ScanOptions::default()).unwrap();
        assert!(ts
            .violations
            .iter()
            .any(|v| v.rule_id == "TS_TYPECHECK_BYPASS"));
        assert!(ts
            .violations
            .iter()
            .any(|v| v.rule_id == "TS_UNSAFE_ANY_CAST"));
    }

    #[test]
    fn layer2_lean_axioms_accepts_bv_decide_and_rejects_sorry() {
        let ok = "'my_thm' depends on axioms: [propext, my_thm._native.bv_decide.ax_12_4]\n";
        assert!(audit_lean_axioms(ok, &["my_thm"], DEFAULT_ALLOWED_LEAN_AXIOMS, "<lean>").passed);

        let bad = "'my_thm' depends on axioms: [propext, sorryAx]\n";
        assert!(!audit_lean_axioms(bad, &["my_thm"], DEFAULT_ALLOWED_LEAN_AXIOMS, "<lean>").passed);
    }

    #[test]
    fn layer2_bmc_rejects_no_unwinding_and_ndebug() {
        let r = audit_bmc_invocation(
            &["esbmc", "--no-unwinding-assertions", "-DNDEBUG", "a.c"],
            "VERIFICATION SUCCESSFUL",
            "a.c",
        );
        assert!(!r.passed);
        assert!(r
            .violations
            .iter()
            .any(|v| v.rule_id == "BMC_MISSING_UNWIND_ASSERTIONS"));
        assert!(r
            .violations
            .iter()
            .any(|v| v.rule_id == "BMC_NDEBUG_FORBIDDEN"));
    }
}
