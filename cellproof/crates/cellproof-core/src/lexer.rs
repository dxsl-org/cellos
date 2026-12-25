// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Linear-time (`O(n)`), UTF-8-safe, line-preserving non-code strippers for 6 languages.
//!
//! Every removed comment or literal span is replaced by a single space plus the exact number
//! of newlines contained in the span, keeping line numbers and token boundaries intact while
//! preventing false negatives (cheated tokens hiding after fake delimiters) and false positives
//! (prohibited words appearing in prose/comments/strings).

use alloc::string::String;

#[inline]
fn push_blank(out: &mut String, span: &str) {
    out.push(' ');
    for b in span.bytes() {
        if b == b'\n' {
            out.push('\n');
        }
    }
}

#[inline]
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn at_boundary(bytes: &[u8], i: usize) -> bool {
    i == 0 || !is_ident_byte(bytes[i - 1])
}

fn end_of_escaped_string(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    let n = bytes.len();
    while i < n {
        if bytes[i] == b'\\' {
            i = (i + 2).min(n);
        } else if bytes[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    n
}

fn match_rust_raw_string(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    let mut j = i;
    if j < n && matches!(bytes[j], b'b' | b'c') {
        j += 1;
    }
    if j >= n || bytes[j] != b'r' {
        return None;
    }
    j += 1;
    let hash_start = j;
    while j < n && bytes[j] == b'#' {
        j += 1;
    }
    if j >= n || bytes[j] != b'"' {
        return None;
    }
    let hashes = j - hash_start;
    Some((j + 1, hashes))
}

fn match_rust_char_literal(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut j = i;
    if j < n && bytes[j] == b'b' {
        j += 1;
    }
    if j >= n || bytes[j] != b'\'' {
        return None;
    }
    j += 1;
    if j >= n {
        return None;
    }
    if bytes[j] == b'\\' {
        j += 1;
        if j >= n {
            return None;
        }
        match bytes[j] {
            b'x' => {
                if j + 3 <= n
                    && bytes[j + 1].is_ascii_hexdigit()
                    && bytes[j + 2].is_ascii_hexdigit()
                {
                    j += 3;
                } else {
                    return None;
                }
            }
            b'u' => {
                if j + 1 < n && bytes[j + 1] == b'{' {
                    j += 2;
                    let start_hex = j;
                    while j < n && (bytes[j].is_ascii_hexdigit() || bytes[j] == b'_') {
                        j += 1;
                    }
                    let count = j - start_hex;
                    if (1..=6).contains(&count) && j < n && bytes[j] == b'}' {
                        j += 1;
                    } else {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            _ => {
                let ch = text[j..].chars().next()?;
                j += ch.len_utf8();
            }
        }
    } else {
        if bytes[j] == b'\'' || bytes[j] == b'\n' {
            return None;
        }
        let ch = text[j..].chars().next()?;
        j += ch.len_utf8();
    }
    if j < n && bytes[j] == b'\'' {
        Some(j + 1)
    } else {
        None
    }
}

/// Reduce Rust source to code-only text (exact parity with `scripts/cellos_sign/lexer.py`).
///
/// Strips `//` line comments, nesting `/* ... */` block comments, `"..."` / `b"..."` / `c"..."`
/// strings, `r#"..."#` / `br#"..."#` / `cr#"..."#` raw strings, and `'x'` / `b'x'` char literals
/// while preserving lifetimes (`&'a str`) and line numbers.
pub fn strip_rust_noncode(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < n && depth > 0 {
                if j + 1 < n && bytes[j] == b'/' && bytes[j + 1] == b'*' {
                    depth += 1;
                    j += 2;
                } else if j + 1 < n && bytes[j] == b'*' && bytes[j + 1] == b'/' {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            push_blank(&mut out, &text[i..j]);
            i = j;
            continue;
        }
        if b == b'"' || (matches!(b, b'r' | b'b' | b'c') && at_boundary(bytes, i)) {
            if let Some((body_start, hashes)) = match_rust_raw_string(bytes, i) {
                let mut closing = String::with_capacity(hashes + 1);
                closing.push('"');
                for _ in 0..hashes {
                    closing.push('#');
                }
                let end = text[body_start..]
                    .find(closing.as_str())
                    .map_or(n, |off| body_start + off + closing.len());
                push_blank(&mut out, &text[i..end]);
                i = end;
                continue;
            }
            let str_body = if b == b'"' {
                Some(i + 1)
            } else if matches!(b, b'b' | b'c') && i + 1 < n && bytes[i + 1] == b'"' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(body) = str_body {
                let end = end_of_escaped_string(bytes, body, b'"');
                push_blank(&mut out, &text[i..end]);
                i = end;
                continue;
            }
        }
        if b == b'\'' || (b == b'b' && at_boundary(bytes, i)) {
            if let Some(end) = match_rust_char_literal(text, i) {
                push_blank(&mut out, &text[i..end]);
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Blank comments and string/char literals for C, C++, and Zig while preserving line numbers.
///
/// When `keep_spec_comments` is `true`, ACSL `/*@ ... */` / `//@` and CN `/*$ ... $*/` / `//$`
/// annotation bodies are retained so cheated spec directives (`admit`, `trusted`, `assumes false`)
/// remain visible to Layer-1 anti-cheat rules.
pub fn strip_c_zig_noncode(text: &str, keep_spec_comments: bool) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        // Zig multiline raw string `\\...` to end of line
        if b == b'\\' && i + 1 < n && bytes[i + 1] == b'\\' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        // Line comment `//`
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            let is_spec = keep_spec_comments && i + 2 < n && matches!(bytes[i + 2], b'@' | b'$');
            if is_spec {
                out.push_str("  ");
                out.push_str(&text[i + 3..end]);
            } else {
                push_blank(&mut out, &text[i..end]);
            }
            i = end;
            continue;
        }
        // Non-nesting block comment `/* ... */`
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let end_marker = text[i + 2..].find("*/").map(|off| i + 2 + off);
            let end = end_marker.map_or(n, |m| m + 2);
            let is_spec = keep_spec_comments && i + 2 < n && matches!(bytes[i + 2], b'@' | b'$');
            if let (true, Some(marker)) = (is_spec, end_marker) {
                let mut body = &text[i + 3..marker];
                if let Some(trimmed) = body.strip_suffix('@').or_else(|| body.strip_suffix('$')) {
                    body = trimmed;
                }
                out.push(' ');
                out.push_str(body);
                out.push(' ');
            } else {
                push_blank(&mut out, &text[i..end]);
            }
            i = end;
            continue;
        }
        // C++ raw string `R"delim(...)delim"`
        if b == b'R' && i + 1 < n && bytes[i + 1] == b'"' && at_boundary(bytes, i) {
            if let Some(paren_off) = text[i + 2..].find('(') {
                let delim_raw = &text[i + 2..i + 2 + paren_off];
                if !delim_raw.contains('\n') && !delim_raw.contains(' ') {
                    let mut closing = String::with_capacity(delim_raw.len() + 2);
                    closing.push(')');
                    closing.push_str(delim_raw);
                    closing.push('"');
                    let body_start = i + 2 + paren_off + 1;
                    let end = text[body_start..]
                        .find(closing.as_str())
                        .map_or(n, |off| body_start + off + closing.len());
                    push_blank(&mut out, &text[i..end]);
                    i = end;
                    continue;
                }
            }
        }
        if b == b'"' || b == b'\'' {
            let end = end_of_escaped_string(bytes, i + 1, b);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Blank Lean 4 `--` line comments, nesting `/- ... -/` block comments, `"..."` strings,
/// and `'x'` char literals (preserving identifier primes like `x'`).
pub fn strip_lean_noncode(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'-' && i + 1 < n && bytes[i + 1] == b'-' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'-' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < n && depth > 0 {
                if j + 1 < n && bytes[j] == b'/' && bytes[j + 1] == b'-' {
                    depth += 1;
                    j += 2;
                } else if j + 1 < n && bytes[j] == b'-' && bytes[j + 1] == b'/' {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            push_blank(&mut out, &text[i..j]);
            i = j;
            continue;
        }
        if b == b'"' {
            let end = end_of_escaped_string(bytes, i + 1, b'"');
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        if b == b'\'' && at_boundary(bytes, i) {
            if let Some(end) = match_rust_char_literal(text, i) {
                push_blank(&mut out, &text[i..end]);
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Blank Python `#` line comments and string literals (single, double, and triple-quoted)
/// while preserving line numbers.
pub fn strip_python_noncode(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'#' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        // Check optional string prefix (`r`, `b`, `f`, `u`, `rb`, `fr`, etc.) at token boundary.
        let mut q_idx = i;
        if at_boundary(bytes, i) {
            let mut prefix_len = 0usize;
            while q_idx < n
                && prefix_len < 2
                && matches!(bytes[q_idx].to_ascii_lowercase(), b'r' | b'b' | b'f' | b'u')
            {
                q_idx += 1;
                prefix_len += 1;
            }
            if q_idx >= n || !matches!(bytes[q_idx], b'"' | b'\'') {
                q_idx = i;
            }
        }
        if q_idx < n && matches!(bytes[q_idx], b'"' | b'\'') {
            let quote = bytes[q_idx];
            if q_idx + 2 < n && bytes[q_idx + 1] == quote && bytes[q_idx + 2] == quote {
                let mut j = q_idx + 3;
                while j < n {
                    if bytes[j] == b'\\' {
                        j = (j + 2).min(n);
                    } else if j + 2 < n
                        && bytes[j] == quote
                        && bytes[j + 1] == quote
                        && bytes[j + 2] == quote
                    {
                        j += 3;
                        break;
                    } else {
                        j += 1;
                    }
                }
                push_blank(&mut out, &text[i..j]);
                i = j;
                continue;
            } else {
                let end = end_of_escaped_string(bytes, q_idx + 1, quote);
                push_blank(&mut out, &text[i..end]);
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Blank TypeScript/JavaScript comments (`//`, `/* */`) and string/template literals (`'`, `"`, `` ` ``)
/// while preserving line numbers. When `keep_jsdoc_contracts` is `true`, `/** ... */` JSDoc bodies
/// are retained so contract annotations remain inspectable.
pub fn strip_ts_noncode(text: &str, keep_jsdoc_contracts: bool) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            let end = text[i..].find('\n').map_or(n, |off| i + off);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let end_marker = text[i + 2..].find("*/").map(|off| i + 2 + off);
            let end = end_marker.map_or(n, |m| m + 2);
            let is_jsdoc = keep_jsdoc_contracts && i + 2 < n && bytes[i + 2] == b'*';
            if let (true, Some(marker)) = (is_jsdoc, end_marker) {
                out.push(' ');
                out.push_str(&text[i + 3..marker]);
                out.push(' ');
            } else {
                push_blank(&mut out, &text[i..end]);
            }
            i = end;
            continue;
        }
        if matches!(b, b'"' | b'\'' | b'`') {
            let end = end_of_escaped_string(bytes, i + 1, b);
            push_blank(&mut out, &text[i..end]);
            i = end;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_stripper_handles_nested_comments_raw_strings_and_lifetimes() {
        let src = "fn f<'a>(s: &'a str) -> &'static str {\n    /* outer /* inner unsafe */ still comment */\n    let x = r#\"admit()\"#;\n    let c = 'x';\n    s\n}\n";
        let out = strip_rust_noncode(src);
        assert!(!out.contains("unsafe"));
        assert!(!out.contains("admit"));
        assert!(out.contains("'a"));
        assert!(out.contains("'static"));
        assert_eq!(out.lines().count(), src.lines().count());
    }

    #[test]
    fn c_stripper_retains_acsl_and_cn_when_requested() {
        let src = "// normal admit\n/*@ admit */\n/*$ trusted; $*/\nconst char *s = \"admit\";\n";
        let kept = strip_c_zig_noncode(src, true);
        assert!(kept.contains("admit"));
        assert!(kept.contains("trusted;"));
        let stripped = strip_c_zig_noncode(src, false);
        assert!(!stripped.contains("admit"));
        assert!(!stripped.contains("trusted"));
    }

    #[test]
    fn lean_stripper_handles_nesting_and_primes() {
        let src = "/- outer /- sorry -/ end -/\ntheorem x' : True := by trivial\n";
        let out = strip_lean_noncode(src);
        assert!(!out.contains("sorry"));
        assert!(out.contains("x'"));
    }

    #[test]
    fn python_stripper_preserves_lines_across_triple_quotes() {
        let src = "def f(x: int) -> int:\n    \"\"\"eval('1')\n    line2\"\"\"\n    return x\n";
        let out = strip_python_noncode(src);
        assert!(!out.contains("eval"));
        assert_eq!(out.matches('\n').count(), src.matches('\n').count());
    }
}
