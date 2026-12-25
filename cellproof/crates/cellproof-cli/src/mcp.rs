// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Optional thin host-pinned stdio JSON-RPC 2.0 MCP server (`--features mcp`).
//!
//! Security boundary:
//!   - `--project-root`, `--lock`, `--pubkey`, and `--strict-spec` are pinned at startup by the
//!     host and CANNOT be overridden by the AI via JSON-RPC arguments.
//!   - Exposes ONLY 4 read/verify tools (`proof_scan`, `proof_verify`, `proof_check_receipt`,
//!     `proof_explain_spec`); NEVER exposes `lock-spec` or `keygen`.
//!   - Rejects forbidden override arguments (`allow_partial`, `pubkey`, `lock`, `strict_spec`)
//!     at runtime and caps tool output at 32 KiB.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use cellproof_engine::runner::local::LocalSandboxedRunner;
use serde_json::{json, Value};

use crate::cmd_explain::explain_spec_with_runner;
use crate::cmd_receipt::check_receipt_target;
use crate::cmd_scan::scan_files;
use crate::cmd_verify::{execute_verify, VerifyCliOpts};

const MAX_MCP_OUTPUT_BYTES: usize = 32 * 1024;
const FORBIDDEN_OVERRIDE_KEYS: &[&str] = &[
    "allow_partial",
    "pubkey",
    "lock",
    "lock_path",
    "strict_spec",
];

#[derive(Clone, Debug)]
pub struct McpPinnedConfig {
    pub project_root: PathBuf,
    pub lock: PathBuf,
    pub pubkey: PathBuf,
    pub strict_spec: bool,
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "proof_scan",
            "description": "Run fast (<1ms) anti-cheat and verifiable subset preflight scan on workspace files.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["files"],
                "properties": {
                    "files": { "type": "array", "items": { "type": "string" } },
                    "lang": { "type": "string" }
                }
            }
        },
        {
            "name": "proof_verify",
            "description": "Verify a target file against the host-pinned signed spec.lock and return verdict + CounterexampleRecord.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["entry", "spec"],
                "properties": {
                    "entry": { "type": "string" },
                    "spec": { "type": "string" },
                    "lang": { "type": "string" },
                    "function": { "type": "string" }
                }
            }
        },
        {
            "name": "proof_check_receipt",
            "description": "Verify ProofReceipt JSON or ELF .note.cellproof freshness against host-pinned signed spec.lock.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "require": { "type": "string", "enum": ["V1", "V2", "V3", "V4"] }
                }
            }
        },
        {
            "name": "proof_explain_spec",
            "description": "Generate concrete positive & boundary witnesses from a spec TOML for human review.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["spec"],
                "properties": {
                    "spec": { "type": "string" },
                    "count": { "type": "integer", "minimum": 1, "maximum": 5 }
                }
            }
        }
    ])
}

fn truncate_32k(s: String) -> String {
    if s.len() <= MAX_MCP_OUTPUT_BYTES {
        return s;
    }
    let mut end = MAX_MCP_OUTPUT_BYTES;
    while !s.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    format!("{}\n...[truncated at 32 KiB]", &s[..end])
}

fn check_no_forbidden_overrides(args: &Value) -> Result<(), String> {
    if let Some(obj) = args.as_object() {
        for &key in FORBIDDEN_OVERRIDE_KEYS {
            if obj.contains_key(key) {
                return Err(format!(
                    "SecurityRefused: MCP argument '{key}' is host-pinned and cannot be overridden by AI"
                ));
            }
        }
    }
    Ok(())
}

/// Dispatch one JSON-RPC 2.0 request against a host-pinned `McpPinnedConfig`.
pub fn handle_mcp_request(cfg: &McpPinnedConfig, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    // Notifications carry no `id` and expect no reply.
    if method.starts_with("notifications/") && id.is_none() {
        return None;
    }
    let id_val = id.unwrap_or(Value::Null);

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "cellproof-mcp", "version": env!("CARGO_PKG_VERSION") }
            }
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": { "tools": tool_definitions() }
        })),
        "tools/call" => {
            let params = req.get("params").unwrap_or(&Value::Null);
            let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            if let Err(err) = check_no_forbidden_overrides(args) {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "error": { "code": -32602, "message": err }
                }));
            }
            let out_res: Result<Value, String> = match tool {
                "proof_scan" => {
                    let files: Vec<PathBuf> = args
                        .get("files")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(|s| cfg.project_root.join(s))
                                .collect()
                        })
                        .unwrap_or_default();
                    let lang = args.get("lang").and_then(Value::as_str);
                    scan_files(lang, &files)
                        .and_then(|r| serde_json::to_value(r).map_err(|e| e.to_string()))
                }
                "proof_verify" => {
                    let entry = args
                        .get("entry")
                        .and_then(Value::as_str)
                        .ok_or_else(|| String::from("missing 'entry'"));
                    let spec = args
                        .get("spec")
                        .and_then(Value::as_str)
                        .ok_or_else(|| String::from("missing 'spec'"));
                    entry.and_then(|e| {
                        spec.and_then(|s| {
                            execute_verify(&VerifyCliOpts {
                                entry: cfg.project_root.join(e),
                                spec: cfg.project_root.join(s),
                                lock: Some(cfg.lock.clone()),
                                pubkey: Some(cfg.pubkey.clone()),
                                lang: args.get("lang").and_then(Value::as_str).map(String::from),
                                function: args
                                    .get("function")
                                    .and_then(Value::as_str)
                                    .map(String::from),
                                runner: String::from("local"),
                                strict_spec: cfg.strict_spec,
                                allow_partial: false,
                                out: None,
                                json: true,
                            })
                            .and_then(|r| serde_json::to_value(r).map_err(|err| err.to_string()))
                        })
                    })
                }
                "proof_check_receipt" => args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| String::from("missing 'target'"))
                    .and_then(|t| {
                        check_receipt_target(
                            &cfg.project_root.join(t),
                            &cfg.project_root,
                            Some(&cfg.lock),
                            Some(&cfg.pubkey),
                            args.get("require").and_then(Value::as_str),
                            false,
                        )
                    }),
                "proof_explain_spec" => args
                    .get("spec")
                    .and_then(Value::as_str)
                    .ok_or_else(|| String::from("missing 'spec'"))
                    .and_then(|s| {
                        let count = args.get("count").and_then(Value::as_u64).unwrap_or(3) as usize;
                        let runner = LocalSandboxedRunner::new();
                        explain_spec_with_runner(&runner, &cfg.project_root.join(s), count)
                            .and_then(|dto| serde_json::to_value(dto).map_err(|e| e.to_string()))
                    }),
                other => Err(format!("unknown or forbidden MCP tool '{other}'")),
            };

            match out_res {
                Ok(val) => {
                    let text = truncate_32k(serde_json::to_string_pretty(&val).unwrap_or_default());
                    Some(json!({
                        "jsonrpc": "2.0",
                        "id": id_val,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }))
                }
                Err(err) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "result": {
                        "content": [{ "type": "text", "text": truncate_32k(err) }],
                        "isError": true
                    }
                })),
            }
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "error": { "code": -32601, "message": format!("method not found: {other}") }
        })),
    }
}

pub fn run_mcp_stdio(cfg: McpPinnedConfig) -> ExitCode {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                let _ = writeln!(stdout, "{err_resp}");
                let _ = stdout.flush();
                continue;
            }
        };
        if let Some(reply) = handle_mcp_request(&cfg, &parsed) {
            let _ = writeln!(stdout, "{reply}");
            let _ = stdout.flush();
        }
    }
    ExitCode::SUCCESS
}
