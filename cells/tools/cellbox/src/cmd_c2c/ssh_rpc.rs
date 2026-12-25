// SPDX-License-Identifier: Apache-2.0
//! Safe `ssh://` C2C operational bridge (`--` before `<host>`, stdin-only payload,
//! schema-checked JSONL rows, `512 KiB` heap cap, and dual `c2c_end` + `CompletionV1` check).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use text_engine::pipeline::{decode_json, value_to_json, Value};
use wire::c2c_schema::{
    lookup_builtin_interface, C2cDynamicValue, CallMode, InterfaceDescriptor, MethodDescriptor,
};
use wire::c2c_stream::is_valid_stream_credit;
use wire::c2c_uri::{is_valid_c2c_ident, validate_method_name};
use wire::ssh_completion::{CompletionV1, Dispatch, Outcome as SshOutcome};

use super::value_bridge::{
    dynamic_to_value, sanitize_terminal_text, validate_and_sanitize_remote_row,
};
use super::{EXIT_REFUSED, EXIT_UNCERTAIN};
use crate::typed::MAX_TABLE_HEAP_BYTES;

/// Fixed compile-time remote command passed to `--command` (0% user interpolation,
/// strictly <= 20 bytes so `sshd`'s `480 B` `ARGV_COMMAND` ceiling can never overflow).
pub const REMOTE_STDIO_RPC_CMD: &str = "c2c call --stdio-rpc";

/// Build the argv for `/bin/cellbox-ssh` (`ssh` entry) with `--` strictly preceding `<host>`.
pub fn build_ssh_rpc_argv(
    user: &str,
    host: &str,
    port: Option<u16>,
    auth: &str,
    identity: &str,
    timeout_ms: u32,
) -> Vec<String> {
    let mut argv = alloc::vec![
        String::from("ssh"),
        String::from("--user"),
        String::from(user),
        String::from("--auth"),
        String::from(auth),
    ];
    if auth == "publickey" {
        argv.push(String::from("--identity"));
        argv.push(String::from(identity));
    }
    if let Some(p) = port {
        argv.push(String::from("-p"));
        argv.push(format!("{p}"));
    }
    let timeout_secs = timeout_ms.div_ceil(1000).clamp(1, 3600);
    argv.push(String::from("--timeout"));
    argv.push(format!("{timeout_secs}"));
    // Mandatory `--` option terminator before `<host>` to block flag injection.
    argv.push(String::from("--"));
    argv.push(String::from(host));
    argv.push(String::from("--command"));
    argv.push(String::from(REMOTE_STDIO_RPC_CMD));
    argv
}

/// Serialize the stdin request envelope sent to remote `c2c call --stdio-rpc`.
pub fn encode_stdio_rpc_request(
    service: &str,
    method: &str,
    more: bool,
    credit: u16,
    oneway: bool,
    timeout_ms: u32,
    args: &[(String, C2cDynamicValue)],
) -> Result<Vec<u8>, String> {
    let args_val = Value::Record(
        args.iter()
            .map(|(k, v)| (k.clone(), dynamic_to_value(v.clone())))
            .collect(),
    );
    let envelope = Value::Record(alloc::vec![
        (
            String::from("service"),
            Value::String(String::from(service))
        ),
        (String::from("method"), Value::String(String::from(method))),
        (String::from("more"), Value::Bool(more)),
        (String::from("credit"), Value::Int(credit as i64)),
        (String::from("oneway"), Value::Bool(oneway)),
        (String::from("timeout_ms"), Value::Int(timeout_ms as i64)),
        (String::from("args"), args_val),
    ]);
    let mut json = value_to_json(&envelope, false)
        .map_err(|e| format!("failed to serialize stdio-rpc request: {e}"))?;
    json.push('\n');
    Ok(json.into_bytes())
}

/// Verified outcome of an `ssh://` C2C RPC call.
#[derive(Debug)]
pub struct VerifiedSshRpc {
    pub rows: Vec<Value>,
    pub exit_code: i32,
    pub error_message: Option<String>,
}

/// Verify remote JSONL output + `c2c_end` trailer + slot-5 `CompletionV1`.
///
/// Rules:
/// 1. `CompletionV1.dispatch == Dispatch::NotSent` -> `75` (`Refused`).
/// 2. Missing `{"c2c_end":true,"status":...}`, truncated stream, heap > `512 KiB`,
///    schema mismatch, or `CompletionV1` without `RemoteExit` + `stdout_complete` -> `78` (`Uncertain`)!
pub fn verify_ssh_rpc_output(
    iface: &InterfaceDescriptor,
    method: &MethodDescriptor,
    raw_stdout: &[u8],
    completion: Option<&CompletionV1>,
) -> VerifiedSshRpc {
    if let Some(comp) = completion {
        if comp.dispatch == Dispatch::NotSent {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_REFUSED,
                error_message: Some(String::from("c2c ssh: request not sent (Refused)")),
            };
        }
    }

    if raw_stdout.len() > MAX_TABLE_HEAP_BYTES {
        return VerifiedSshRpc {
            rows: Vec::new(),
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from(
                "c2c ssh: response exceeded 512 KiB safety ceiling (Uncertain)",
            )),
        };
    }

    let Ok(text) = core::str::from_utf8(raw_stdout) else {
        return VerifiedSshRpc {
            rows: Vec::new(),
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from("c2c ssh: invalid UTF-8 response (Uncertain)")),
        };
    };

    let mut rows = Vec::new();
    let mut accumulated_heap = 0usize;
    let mut seen_end: Option<(i32, Option<String>)> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if seen_end.is_some() {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c ssh: trailing data after c2c_end trailer (Uncertain)",
                )),
            };
        }
        let Ok(Value::Record(fields)) = decode_json(line.as_bytes()) else {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c ssh: malformed JSONL frame from remote peer (Uncertain)",
                )),
            };
        };

        let is_end = fields
            .iter()
            .any(|(k, v)| k == "c2c_end" && *v == Value::Bool(true));
        if is_end {
            let status_code = fields.iter().find_map(|(k, v)| {
                if k == "status" {
                    match v {
                        Value::Int(i) => i32::try_from(*i).ok(),
                        Value::UInt(u) => i32::try_from(*u).ok(),
                        _ => None,
                    }
                } else {
                    None
                }
            });
            let Some(code) = status_code else {
                return VerifiedSshRpc {
                    rows: Vec::new(),
                    exit_code: EXIT_UNCERTAIN,
                    error_message: Some(String::from(
                        "c2c ssh: c2c_end trailer missing numeric status (Uncertain)",
                    )),
                };
            };
            let err_msg = fields.iter().find_map(|(k, v)| {
                if k == "error" {
                    if let Value::String(s) = v {
                        Some(sanitize_terminal_text(s))
                    } else {
                        None
                    }
                } else {
                    None
                }
            });
            seen_end = Some((code, err_msg));
            continue;
        }

        let Some((_, row_payload)) = fields.iter().find(|(k, _)| k == "c2c_row") else {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c ssh: unexpected JSONL object without c2c_row/c2c_end (Uncertain)",
                )),
            };
        };

        if method.mode == CallMode::Oneway {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c ssh: unexpected c2c_row for oneway method (Uncertain)",
                )),
            };
        }

        let verified_row =
            match validate_and_sanitize_remote_row(iface, method.outputs, row_payload) {
                Ok(r) => r,
                Err(reason) => {
                    return VerifiedSshRpc {
                        rows: Vec::new(),
                        exit_code: EXIT_UNCERTAIN,
                        error_message: Some(format!("c2c ssh: {reason} (Uncertain)")),
                    };
                }
            };
        accumulated_heap = accumulated_heap.saturating_add(verified_row.payload_bytes() + 64);
        if accumulated_heap > MAX_TABLE_HEAP_BYTES {
            return VerifiedSshRpc {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c ssh: decoded row AST exceeded 512 KiB bound (Uncertain)",
                )),
            };
        }
        rows.push(verified_row);
    }

    // Both the stdout `c2c_end` trailer AND clean SSH `CompletionV1` must agree!
    let Some((remote_code, remote_err)) = seen_end else {
        return VerifiedSshRpc {
            rows,
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from(
                "c2c ssh: stream ended before c2c_end trailer (Uncertain)",
            )),
        };
    };

    let Some(comp) = completion else {
        return VerifiedSshRpc {
            rows,
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from(
                "c2c ssh: missing SSH CompletionV1 record (Uncertain)",
            )),
        };
    };
    if comp.outcome != SshOutcome::RemoteExit || !comp.stdout_complete {
        return VerifiedSshRpc {
            rows,
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from(
                "c2c ssh: SSH session ended without complete RemoteExit (Uncertain)",
            )),
        };
    }

    let Some(ssh_remote_status) = comp.remote_status else {
        return VerifiedSshRpc {
            rows: Vec::new(),
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from(
                "c2c ssh: CompletionV1 missing remote_status (Uncertain)",
            )),
        };
    };

    let normalized_code = match remote_code {
        0 | 1 | 2 | EXIT_REFUSED | EXIT_UNCERTAIN => remote_code,
        _ => EXIT_UNCERTAIN,
    };
    if ssh_remote_status != normalized_code as u32 {
        return VerifiedSshRpc {
            rows: Vec::new(),
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(format!(
                "c2c ssh: remote_status ({ssh_remote_status}) disagrees with c2c_end status ({normalized_code}) (Uncertain)"
            )),
        };
    }
    if method.mode == CallMode::Oneway && normalized_code == 0 {
        rows.push(Value::Record(alloc::vec![
            (
                String::from("status"),
                Value::String(String::from("dispatched"))
            ),
            (String::from("oneway"), Value::Bool(true)),
        ]));
    }
    VerifiedSshRpc {
        rows,
        exit_code: normalized_code,
        error_message: remote_err,
    }
}

/// Server side of `c2c call --stdio-rpc`: reads one JSON request from `stdin_bytes`,
/// executes strictly against `local:<service>`, and writes `c2c_row` + `c2c_end` JSONL.
pub fn execute_stdio_rpc_request(stdin_bytes: &[u8]) -> (String, i32) {
    let emit_end = |out: &mut String, status: i32, err: Option<&str>| -> i32 {
        let err_val = match err {
            Some(msg) => Value::String(sanitize_terminal_text(msg)),
            None => Value::Null,
        };
        let trailer = Value::Record(alloc::vec![
            (String::from("c2c_end"), Value::Bool(true)),
            (String::from("status"), Value::Int(status as i64)),
            (String::from("error"), err_val),
        ]);
        if let Ok(line) = value_to_json(&trailer, false) {
            out.push_str(&line);
            out.push('\n');
        }
        status
    };

    let mut out = String::new();
    if stdin_bytes.is_empty() || stdin_bytes.len() > MAX_TABLE_HEAP_BYTES {
        let code = emit_end(&mut out, 2, Some("invalid stdio-rpc stdin length"));
        return (out, code);
    }
    let first_line = stdin_bytes
        .split(|&b| b == b'\n')
        .next()
        .unwrap_or(stdin_bytes);
    let Ok(Value::Record(fields)) = decode_json(first_line) else {
        let code = emit_end(&mut out, 2, Some("malformed stdio-rpc request JSON"));
        return (out, code);
    };

    let get_str = |key: &str| -> Option<&str> {
        fields.iter().find_map(|(k, v)| {
            if k == key {
                if let Value::String(s) = v {
                    Some(s.as_str())
                } else {
                    None
                }
            } else {
                None
            }
        })
    };
    let get_bool = |key: &str| -> bool {
        fields
            .iter()
            .find_map(|(k, v)| {
                if k == key {
                    if let Value::Bool(b) = v {
                        Some(*b)
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .unwrap_or(false)
    };
    let get_u32 = |key: &str, default: u32| -> u32 {
        fields
            .iter()
            .find_map(|(k, v)| {
                if k == key {
                    match v {
                        Value::Int(i) => u32::try_from(*i).ok(),
                        Value::UInt(u) => u32::try_from(*u).ok(),
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .unwrap_or(default)
    };

    let Some(service) = get_str("service") else {
        let code = emit_end(&mut out, 2, Some("missing service"));
        return (out, code);
    };
    let Some(method_name) = get_str("method") else {
        let code = emit_end(&mut out, 2, Some("missing method"));
        return (out, code);
    };
    if !is_valid_c2c_ident(service) || validate_method_name(method_name).is_err() {
        let code = emit_end(&mut out, 2, Some("invalid service or method identifier"));
        return (out, code);
    }
    let Some(iface) = lookup_builtin_interface(service) else {
        let code = emit_end(&mut out, 2, Some("unknown service interface"));
        return (out, code);
    };
    let Some(method) = iface.find_method_by_name(method_name) else {
        let code = emit_end(&mut out, 2, Some("unknown method"));
        return (out, code);
    };

    let args_record = fields
        .iter()
        .find_map(|(k, v)| if k == "args" { Some(v) } else { None });
    let mut dyn_args = Vec::new();
    match args_record {
        Some(Value::Record(arg_pairs)) => {
            for (k, v) in arg_pairs {
                match super::value_bridge::value_to_dynamic(v) {
                    Ok(dv) => dyn_args.push((k.clone(), dv)),
                    Err(e) => {
                        let code = emit_end(&mut out, 2, Some(&e));
                        return (out, code);
                    }
                }
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => {
            let code = emit_end(&mut out, 2, Some("args must be a JSON object"));
            return (out, code);
        }
    }

    let more = get_bool("more");
    let oneway = get_bool("oneway");
    if more && oneway {
        let code = emit_end(&mut out, 2, Some("more and oneway are mutually exclusive"));
        return (out, code);
    }
    // H-7: Enforce exact `(method.mode, more, oneway)` compatibility before touching any provider.
    match (method.mode, more, oneway) {
        (CallMode::ServerStream, true, false) => {}
        (CallMode::ServerStream, false, _) => {
            let code = emit_end(&mut out, 2, Some("streaming method requires more=true"));
            return (out, code);
        }
        (CallMode::Oneway, false, true) => {}
        (CallMode::Oneway, _, _) => {
            let code = emit_end(
                &mut out,
                2,
                Some("oneway method requires oneway=true and more=false"),
            );
            return (out, code);
        }
        (CallMode::Unary, false, false) => {}
        (CallMode::BulkUpgrade, _, _) => {
            let code = emit_end(
                &mut out,
                2,
                Some("bulk upgrade is only supported on local: endpoints"),
            );
            return (out, code);
        }
        (_, true, _) => {
            let code = emit_end(
                &mut out,
                2,
                Some("more=true is only valid on streaming methods"),
            );
            return (out, code);
        }
        (_, _, true) => {
            let code = emit_end(
                &mut out,
                2,
                Some("oneway=true is only valid on oneway methods"),
            );
            return (out, code);
        }
    }

    let credit_raw = get_u32("credit", 4);
    let credit = match u16::try_from(credit_raw) {
        Ok(c) if is_valid_stream_credit(c) => c,
        _ if more => {
            let code = emit_end(&mut out, 2, Some("stream credit must be in 1..=8"));
            return (out, code);
        }
        _ => 4,
    };
    let timeout_ms = get_u32("timeout_ms", 5_000).clamp(1, 300_000);

    let result =
        super::execute_local_collect(iface, method, &dyn_args, more, credit, oneway, timeout_ms);
    if method.mode != CallMode::Oneway {
        for row in result.rows {
            let wrapped = Value::Record(alloc::vec![(String::from("c2c_row"), row)]);
            if let Ok(line) = value_to_json(&wrapped, false) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    let code = emit_end(&mut out, result.exit_code, result.error_message.as_deref());
    (out, code)
}
