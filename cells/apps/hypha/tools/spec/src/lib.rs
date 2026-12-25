//! Host-testable policy for the Hypha `tool-spec` (`Spec-Guard`) Cell.
//!
//! Enforces two hard invariants:
//!   1. Path confinement: ONLY paths strictly beneath `/data/hypha/specs/` may be written.
//!   2. Operator gate: `pin_spec` refuses every request unless `operator_confirmed == true`
//!      (obtained by `hypha-core` from human operator confirmation `y` on the terminal).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;

#[path = "../../tool-owner.rs"]
pub mod tool_owner;

pub const SPECS_ROOT: &str = "/data/hypha/specs";
pub const SPEC_LOCK_PATH: &str = "/data/hypha/specs/spec.lock";
pub const MAX_PATH_BYTES: usize = 192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecGateError {
    EmptyPath,
    PathTooLong,
    NotAbsolute,
    BadByte,
    BadComponent,
    OutsideSpecsNamespace,
    CannotOverwriteLockDirectly,
    OperatorApprovalRequired,
    MalformedArgsJson,
}

/// Confine `path` strictly to a file inside `/data/hypha/specs/<name>` (never `spec.lock` directly).
pub fn confine_spec_file(path: &str) -> Result<&str, SpecGateError> {
    cellproof_core::spec_guard::SpecRoot::new(SPECS_ROOT)
        .confine_spec_file(path)
        .map_err(|e| match e {
            cellproof_core::spec_guard::SpecGateError::EmptyPath => SpecGateError::EmptyPath,
            cellproof_core::spec_guard::SpecGateError::PathTooLong => SpecGateError::PathTooLong,
            cellproof_core::spec_guard::SpecGateError::NotAbsolute => SpecGateError::NotAbsolute,
            cellproof_core::spec_guard::SpecGateError::BadByte => SpecGateError::BadByte,
            cellproof_core::spec_guard::SpecGateError::BadComponent => SpecGateError::BadComponent,
            cellproof_core::spec_guard::SpecGateError::OutsideSpecsNamespace => {
                SpecGateError::OutsideSpecsNamespace
            }
            cellproof_core::spec_guard::SpecGateError::CannotOverwriteLockDirectly => {
                SpecGateError::CannotOverwriteLockDirectly
            }
            cellproof_core::spec_guard::SpecGateError::OperatorApprovalRequired => {
                SpecGateError::OperatorApprovalRequired
            }
            _ => SpecGateError::MalformedArgsJson,
        })
}

/// Authorize a spec-pinning mutation and build its canonical `spec.lock` line (`<sha256>  <path>\n`).
pub fn authorize_and_format_lock<'a>(
    spec_path: &'a str,
    spec_sha256: &[u8; 32],
    operator_confirmed: bool,
) -> Result<(&'a str, String), SpecGateError> {
    cellproof_core::spec_guard::SpecRoot::new(SPECS_ROOT)
        .authorize_and_format_lock(spec_path, spec_sha256, operator_confirmed)
        .map_err(|e| match e {
            cellproof_core::spec_guard::SpecGateError::EmptyPath => SpecGateError::EmptyPath,
            cellproof_core::spec_guard::SpecGateError::PathTooLong => SpecGateError::PathTooLong,
            cellproof_core::spec_guard::SpecGateError::NotAbsolute => SpecGateError::NotAbsolute,
            cellproof_core::spec_guard::SpecGateError::BadByte => SpecGateError::BadByte,
            cellproof_core::spec_guard::SpecGateError::BadComponent => SpecGateError::BadComponent,
            cellproof_core::spec_guard::SpecGateError::OutsideSpecsNamespace => {
                SpecGateError::OutsideSpecsNamespace
            }
            cellproof_core::spec_guard::SpecGateError::CannotOverwriteLockDirectly => {
                SpecGateError::CannotOverwriteLockDirectly
            }
            cellproof_core::spec_guard::SpecGateError::OperatorApprovalRequired => {
                SpecGateError::OperatorApprovalRequired
            }
            _ => SpecGateError::MalformedArgsJson,
        })
}

/// Escape a string as a JSON string literal body (without surrounding quotes).
pub fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

fn parse_hex4(bytes: &[u8], i: usize) -> Option<u16> {
    if i + 4 > bytes.len() {
        return None;
    }
    let mut v = 0u16;
    for &b in &bytes[i..i + 4] {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        v = (v << 4) | d;
    }
    Some(v)
}

fn parse_json_string(s: &str, i: &mut usize) -> Result<String, SpecGateError> {
    let bytes = s.as_bytes();
    if *i >= bytes.len() || bytes[*i] != b'"' {
        return Err(SpecGateError::MalformedArgsJson);
    }
    *i += 1;
    let mut out = String::new();
    while *i < bytes.len() {
        let b = bytes[*i];
        if b == b'"' {
            *i += 1;
            return Ok(out);
        }
        if b == b'\\' {
            *i += 1;
            if *i >= bytes.len() {
                return Err(SpecGateError::MalformedArgsJson);
            }
            match bytes[*i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{08}'),
                b'f' => out.push('\u{0c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let code = parse_hex4(bytes, *i + 1).ok_or(SpecGateError::MalformedArgsJson)?;
                    *i += 4;
                    let ch =
                        char::from_u32(u32::from(code)).ok_or(SpecGateError::MalformedArgsJson)?;
                    out.push(ch);
                }
                _ => return Err(SpecGateError::MalformedArgsJson),
            }
            *i += 1;
            continue;
        }
        if b < 0x20 {
            return Err(SpecGateError::MalformedArgsJson);
        }
        let ch = s[*i..]
            .chars()
            .next()
            .ok_or(SpecGateError::MalformedArgsJson)?;
        out.push(ch);
        *i += ch.len_utf8();
    }
    Err(SpecGateError::MalformedArgsJson)
}

fn skip_json_value(s: &str, i: &mut usize) -> Result<(), SpecGateError> {
    let bytes = s.as_bytes();
    skip_ws(bytes, i);
    if *i >= bytes.len() {
        return Err(SpecGateError::MalformedArgsJson);
    }
    match bytes[*i] {
        b'"' => {
            let _ = parse_json_string(s, i)?;
            Ok(())
        }
        b'{' | b'[' => {
            let open = bytes[*i];
            let close = if open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            while *i < bytes.len() {
                let b = bytes[*i];
                if b == b'"' {
                    let _ = parse_json_string(s, i)?;
                    continue;
                }
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    *i += 1;
                    if depth == 0 {
                        return Ok(());
                    }
                    continue;
                }
                *i += 1;
            }
            Err(SpecGateError::MalformedArgsJson)
        }
        _ => {
            let start = *i;
            while *i < bytes.len()
                && !matches!(bytes[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                *i += 1;
            }
            if *i == start {
                return Err(SpecGateError::MalformedArgsJson);
            }
            Ok(())
        }
    }
}

/// Strictly parse top-level `pin_spec` JSON arguments with full JSON string unescaping.
///
/// Rejects malformed JSON or duplicate `"operator_confirmed"` keys so an untrusted model
/// cannot smuggle approval flags.
pub fn parse_pin_spec_args(args_json: &str) -> Result<(String, String, bool), SpecGateError> {
    let bytes = args_json.as_bytes();
    let mut i = 0usize;
    skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' {
        return Err(SpecGateError::MalformedArgsJson);
    }
    i += 1;

    let mut path: Option<String> = None;
    let mut content: Option<String> = None;
    let mut confirmed: Option<bool> = None;

    loop {
        skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            return Err(SpecGateError::MalformedArgsJson);
        }
        if bytes[i] == b'}' {
            i += 1;
            break;
        }
        let key = parse_json_string(args_json, &mut i)?;
        skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' {
            return Err(SpecGateError::MalformedArgsJson);
        }
        i += 1;
        skip_ws(bytes, &mut i);

        match key.as_str() {
            "path" => {
                if path.is_some() {
                    return Err(SpecGateError::MalformedArgsJson);
                }
                path = Some(parse_json_string(args_json, &mut i)?);
            }
            "content" => {
                if content.is_some() {
                    return Err(SpecGateError::MalformedArgsJson);
                }
                content = Some(parse_json_string(args_json, &mut i)?);
            }
            "operator_confirmed" => {
                if confirmed.is_some() {
                    return Err(SpecGateError::MalformedArgsJson);
                }
                if args_json[i..].starts_with("true") {
                    i += 4;
                    confirmed = Some(true);
                } else if args_json[i..].starts_with("false") {
                    i += 5;
                    confirmed = Some(false);
                } else {
                    return Err(SpecGateError::MalformedArgsJson);
                }
            }
            _ => skip_json_value(args_json, &mut i)?,
        }

        skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            return Err(SpecGateError::MalformedArgsJson);
        }
        if bytes[i] == b',' {
            i += 1;
        } else if bytes[i] == b'}' {
            i += 1;
            break;
        } else {
            return Err(SpecGateError::MalformedArgsJson);
        }
    }

    skip_ws(bytes, &mut i);
    if i != bytes.len() {
        return Err(SpecGateError::MalformedArgsJson);
    }
    let path = path.ok_or(SpecGateError::EmptyPath)?;
    Ok((
        path,
        content.unwrap_or_default(),
        confirmed.unwrap_or(false),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unconfirmed_or_out_of_namespace_spec_writes() {
        let dummy_sha = [0xab; 32];
        assert_eq!(
            authorize_and_format_lock("/data/hypha/specs/clamp.spec.toml", &dummy_sha, false),
            Err(SpecGateError::OperatorApprovalRequired)
        );
        assert_eq!(
            authorize_and_format_lock("/data/hypha/src/main.rs", &dummy_sha, true),
            Err(SpecGateError::OutsideSpecsNamespace)
        );
        assert_eq!(
            authorize_and_format_lock(SPEC_LOCK_PATH, &dummy_sha, true),
            Err(SpecGateError::CannotOverwriteLockDirectly)
        );
        assert_eq!(
            authorize_and_format_lock("/data/hypha/specs/../src/x.rs", &dummy_sha, true),
            Err(SpecGateError::BadComponent)
        );

        let (clean, line) =
            authorize_and_format_lock("/data/hypha/specs/clamp.spec.toml", &dummy_sha, true)
                .expect("operator-confirmed spec accepted");
        assert_eq!(clean, "/data/hypha/specs/clamp.spec.toml");
        assert!(line.ends_with("  /data/hypha/specs/clamp.spec.toml\n"));
        assert_eq!(line.len(), 64 + 2 + clean.len() + 1);
    }

    #[test]
    fn parse_pin_spec_args_unescapes_multiline_toml_and_blocks_duplicate_keys() {
        let raw_toml = "function = \"clamp\"\nrequires = \"x > 0\"\n[params]\nx = \"u32\"\n";
        let args = format!(
            "{{\"path\":\"/data/hypha/specs/clamp.spec.toml\",\"content\":\"{}\",\"operator_confirmed\":true}}",
            json_escape_str(raw_toml)
        );
        let (path, content, confirmed) = parse_pin_spec_args(&args).expect("parse ok");
        assert_eq!(path, "/data/hypha/specs/clamp.spec.toml");
        assert_eq!(content, raw_toml);
        assert!(confirmed);
        assert_eq!(
            ostd::session::sha256(content.as_bytes()),
            ostd::session::sha256(raw_toml.as_bytes())
        );

        // Duplicate operator_confirmed key is rejected
        let dup = r#"{"path":"/data/hypha/specs/a.toml","content":"x","operator_confirmed":false,"operator_confirmed":true}"#;
        assert_eq!(
            parse_pin_spec_args(dup),
            Err(SpecGateError::MalformedArgsJson)
        );
    }
}
