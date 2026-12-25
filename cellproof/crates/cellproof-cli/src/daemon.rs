// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Rust `CPW1` formal verification worker daemon (drop-in replacement for `tools/cellproof-daemon/server.py`).
//!
//! Supports both raw `CPW1` frames (`magic == b"CPW1"`) and `<u32 LE><frame>` length-prefixed
//! TCP framing, signed `PayloadTooLarge` replies on frames `> MAX_SOURCE_BUNDLE_BYTES`,
//! `CancelVerifyJob`, `RT-03` `bundle_guard`, HMAC-SHA256 `worker_sig_tag`, and atomic
//! `--watch-dir` (`*.req.cpw1 -> *.rep.cpw1`) for offline QEMU lanes.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use cellproof_core::receipt::sha256_hex;
use cellproof_core::vacuity_ast::ContractSpec;
use cellproof_core::wire::{
    AssuranceLevelWire, CancelVerifyJob, ObligationKindWire, ObligationStatusRecord,
    ObligationStatusWire, VerifyJobReply, VerifyJobRequest, VerifyLanguage, VerifyVerdict, MAGIC,
    MAX_SOURCE_BUNDLE_BYTES, PROOF_NOTE_LEN,
};
use cellproof_engine::adapters::{AdapterRegistry, AdapterStatus, VerifyRequestContext};
use cellproof_engine::bundle_guard::audit_bundle_entries;
use cellproof_engine::runner::local::LocalSandboxedRunner;
use cellproof_engine::runner::{CommandRunner, RunnerLimits};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const DEFAULT_WORKER_KEY: &[u8] = b"cellproof-dev-worker-key-v1";
const MAX_FRAME_WIRE_BYTES: usize = MAX_SOURCE_BUNDLE_BYTES + 65_536;

pub struct DaemonOpts {
    pub host: String,
    pub port: u16,
    pub transport: String,
    pub watch_dir: Option<PathBuf>,
    pub worker_key: Option<String>,
    pub once: bool,
}

fn compute_worker_sig(key: &[u8], job_id: u64, verdict: VerifyVerdict, summary: &str) -> [u8; 32] {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(b"CPW1-REPLY-V1");
    mac.update(&job_id.to_le_bytes());
    mac.update(&[verdict as u8]);
    mac.update(summary.as_bytes());
    mac.finalize().into_bytes().into()
}

fn signed_error_reply(
    worker_key: &[u8],
    job_id: u64,
    verdict: VerifyVerdict,
    summary: impl Into<String>,
    elapsed_ms: u32,
) -> VerifyJobReply {
    let summary_s = summary.into();
    let sig = compute_worker_sig(worker_key, job_id, verdict, &summary_s);
    VerifyJobReply {
        job_id,
        verdict,
        assurance: AssuranceLevelWire::V0,
        proved_count: 0,
        total_count: 0,
        residual_count: 0,
        elapsed_ms,
        proof_note: [0u8; PROOF_NOTE_LEN],
        worker_sig_tag: sig,
        summary: summary_s,
        counterexample: String::new(),
        obligations: Vec::new(),
    }
}

/// Process a single raw `CPW1` request frame (`VerifyJobRequest` or `CancelVerifyJob`) and
/// return an encoded `VerifyJobReply` frame.
pub fn handle_cpw1_frame(frame: &[u8], runner: &dyn CommandRunner, worker_key: &[u8]) -> Vec<u8> {
    let start = Instant::now();
    if frame.len() > MAX_FRAME_WIRE_BYTES {
        let rep = signed_error_reply(
            worker_key,
            0,
            VerifyVerdict::PayloadTooLarge,
            "CPW1 frame exceeds 2 MiB ceiling",
            start.elapsed().as_millis() as u32,
        );
        return rep.encode().unwrap_or_default();
    }
    if let Ok(cancel) = CancelVerifyJob::decode(frame) {
        let rep = signed_error_reply(
            worker_key,
            cancel.job_id,
            VerifyVerdict::Cancelled,
            "verification job cancelled",
            start.elapsed().as_millis() as u32,
        );
        return rep.encode().unwrap_or_default();
    }
    let req = match VerifyJobRequest::decode(frame) {
        Ok(r) => r,
        Err(err) => {
            let rep = signed_error_reply(
                worker_key,
                0,
                VerifyVerdict::Failed,
                format!("malformed CPW1 request: {err:?}"),
                start.elapsed().as_millis() as u32,
            );
            return rep.encode().unwrap_or_default();
        }
    };

    // Parse JSON source bundle: `{"entry_file": "...", "function": "...", "files": {"path": "content", ...}}`
    let bundle_val: serde_json::Value = match serde_json::from_slice(&req.bundle) {
        Ok(v) => v,
        Err(e) => {
            let rep = signed_error_reply(
                worker_key,
                req.job_id,
                VerifyVerdict::Failed,
                format!("invalid JSON source bundle: {e}"),
                start.elapsed().as_millis() as u32,
            );
            return rep.encode().unwrap_or_default();
        }
    };
    let Some(files_obj) = bundle_val.get("files").and_then(|f| f.as_object()) else {
        let rep = signed_error_reply(
            worker_key,
            req.job_id,
            VerifyVerdict::Failed,
            "bundle missing 'files' map",
            start.elapsed().as_millis() as u32,
        );
        return rep.encode().unwrap_or_default();
    };

    let mut bundle_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(files_obj.len());
    for (rel, content_v) in files_obj {
        let content_str = content_v.as_str().unwrap_or("");
        bundle_entries.push((rel.clone(), content_str.as_bytes().to_vec()));
    }

    // RT-03 bundle guard BEFORE writing a single byte to tempdir!
    if let Err(vios) = audit_bundle_entries(&bundle_entries) {
        let summary = vios
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        let rep = signed_error_reply(
            worker_key,
            req.job_id,
            VerifyVerdict::SecurityRefused,
            summary,
            start.elapsed().as_millis() as u32,
        );
        return rep.encode().unwrap_or_default();
    }

    // Verify pinned spec digest when `spec_file` is present in bundle
    let tmp = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            let rep = signed_error_reply(
                worker_key,
                req.job_id,
                VerifyVerdict::Failed,
                format!("tempdir error: {e}"),
                start.elapsed().as_millis() as u32,
            );
            return rep.encode().unwrap_or_default();
        }
    };
    for (rel, bytes) in &bundle_entries {
        let dest = tmp.path().join(rel);
        if let Some(p) = dest.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if let Err(e) = std::fs::write(&dest, bytes) {
            let rep = signed_error_reply(
                worker_key,
                req.job_id,
                VerifyVerdict::Failed,
                format!("write bundle file failed: {e}"),
                start.elapsed().as_millis() as u32,
            );
            return rep.encode().unwrap_or_default();
        }
    }

    if let Some(spec_rel) = bundle_val.get("spec_file").and_then(|v| v.as_str()) {
        if let Ok(spec_bytes) = std::fs::read(tmp.path().join(spec_rel)) {
            let live_hex = sha256_hex(&spec_bytes);
            let pinned_hex = cellproof_core::receipt::hex_encode(&req.spec_sha256);
            if req.spec_sha256 != [0u8; 32] && live_hex != pinned_hex {
                let rep = signed_error_reply(
                    worker_key,
                    req.job_id,
                    VerifyVerdict::SecurityRefused,
                    "spec_file digest mismatch against CPW1 pinned spec_sha256",
                    start.elapsed().as_millis() as u32,
                );
                return rep.encode().unwrap_or_default();
            }
        }
    }

    let entry_rel = bundle_val
        .get("entry_file")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let fn_name = if !req.function.is_empty() {
        req.function.clone()
    } else {
        bundle_val
            .get("function")
            .and_then(|v| v.as_str())
            .unwrap_or("main")
            .to_string()
    };
    let lang_str = match req.language {
        VerifyLanguage::Rust => "rust",
        VerifyLanguage::C => "c",
        VerifyLanguage::Cpp => "cpp",
        VerifyLanguage::Zig => "zig",
        VerifyLanguage::Python => "python",
        VerifyLanguage::Lean4Manual => "lean4",
    };

    let ctx = VerifyRequestContext {
        language: String::from(lang_str),
        entry_file: tmp.path().join(entry_rel),
        function_name: fn_name.clone(),
        contract: ContractSpec {
            function: fn_name,
            params: BTreeMap::new(),
            requires_expr: String::from("true"),
            ensures_expr: String::from("true"),
        },
        return_type: String::from("u64"),
        strict_spec: false,
        unwind: 16,
        lean_model_path: None,
        theorem_name: None,
        v4_spec_path: None,
        v4_spec_sha256: None,
        v4_proof_path: None,
        x86_lean_pkg_dir: None,
        limits: RunnerLimits {
            timeout_ms: req.timeout_ms,
            ..RunnerLimits::default()
        },
    };

    let result = AdapterRegistry::verify(runner, &ctx);
    let elapsed_ms = start.elapsed().as_millis() as u32;
    let verdict = match result.status {
        AdapterStatus::Proved => VerifyVerdict::Proved,
        AdapterStatus::PartialVerified => VerifyVerdict::PartialVerified,
        AdapterStatus::Counterexample => VerifyVerdict::Counterexample,
        AdapterStatus::Timeout => VerifyVerdict::Timeout,
        AdapterStatus::ToolUnavailable => VerifyVerdict::ToolUnavailable,
        AdapterStatus::AntiCheatBlocked => VerifyVerdict::AntiCheatBlocked,
        AdapterStatus::SubsetRefused => VerifyVerdict::SubsetRefused,
        AdapterStatus::VacuousSpec | AdapterStatus::WeakSpecRefused => VerifyVerdict::VacuousSpec,
        AdapterStatus::SecurityRefused => VerifyVerdict::SecurityRefused,
        AdapterStatus::Failed => VerifyVerdict::Failed,
    };
    let assurance = match result.assurance_level.as_str() {
        "PartialVerified" => AssuranceLevelWire::PartialVerified,
        "V1" => AssuranceLevelWire::V1,
        "V2" => AssuranceLevelWire::V2,
        "V3" => AssuranceLevelWire::V3,
        "V4" => AssuranceLevelWire::V4,
        _ => AssuranceLevelWire::V0,
    };
    let proved_count = result
        .obligations
        .iter()
        .filter(|o| o.status == "Proved")
        .count() as u16;
    let total_count = result.obligations.len() as u16;
    let residual_count = result
        .obligations
        .iter()
        .filter(|o| o.status == "Residual")
        .count() as u16;
    let wire_obs: Vec<ObligationStatusRecord> = result
        .obligations
        .iter()
        .map(|o| ObligationStatusRecord {
            kind: match o.kind.as_str() {
                "safety" => ObligationKindWire::Safety,
                "contract" => ObligationKindWire::Contract,
                "vacuity_sat" => ObligationKindWire::VacuitySat,
                "theorem" => ObligationKindWire::Theorem,
                _ => ObligationKindWire::BinaryEquiv,
            },
            status: match o.status.as_str() {
                "Proved" => ObligationStatusWire::Proved,
                "Residual" => ObligationStatusWire::Residual,
                "Counterexample" => ObligationStatusWire::Counterexample,
                "Timeout" => ObligationStatusWire::Timeout,
                _ => ObligationStatusWire::Failed,
            },
            elapsed_ms: o.elapsed_ms as u32,
            function: o.function.clone(),
            solver: o.solver.clone(),
            detail: o.detail.clone(),
        })
        .collect();
    let summary = result.raw_output.chars().take(480).collect::<String>();
    let cex = result
        .counterexamples
        .first()
        .map(|c| c.property_violated.clone())
        .unwrap_or_default();
    let sig = compute_worker_sig(worker_key, req.job_id, verdict, &summary);

    let reply = VerifyJobReply {
        job_id: req.job_id,
        verdict,
        assurance,
        proved_count,
        total_count,
        residual_count,
        elapsed_ms,
        proof_note: [0u8; PROOF_NOTE_LEN],
        worker_sig_tag: sig,
        summary,
        counterexample: cex,
        obligations: wire_obs,
    };
    reply.encode().unwrap_or_else(|_| {
        signed_error_reply(
            worker_key,
            req.job_id,
            VerifyVerdict::Failed,
            "failed to encode CPW1 reply",
            elapsed_ms,
        )
        .encode()
        .unwrap_or_default()
    })
}

/// Process all pending `*.req.cpw1` files in `watch_dir` atomically (`*.rep.cpw1.tmp -> *.rep.cpw1`).
pub fn process_watch_dir_once(
    watch_dir: &Path,
    runner: &dyn CommandRunner,
    worker_key: &[u8],
) -> Result<usize, String> {
    std::fs::create_dir_all(watch_dir).map_err(|e| format!("watch_dir mkdir: {e}"))?;
    let mut processed = 0usize;
    let mut reqs: Vec<PathBuf> = std::fs::read_dir(watch_dir)
        .map_err(|e| format!("watch_dir read: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.ends_with(".req.cpw1"))
        })
        .collect();
    reqs.sort();

    for req_path in reqs {
        let name = req_path.file_name().unwrap().to_string_lossy();
        let stem = name.trim_end_matches(".req.cpw1");
        let rep_path = watch_dir.join(format!("{stem}.rep.cpw1"));
        if rep_path.exists() {
            continue;
        }
        let raw = std::fs::read(&req_path).unwrap_or_default();
        let reply_bytes = handle_cpw1_frame(&raw, runner, worker_key);
        let tmp_rep = watch_dir.join(format!("{stem}.rep.cpw1.tmp"));
        std::fs::write(&tmp_rep, &reply_bytes).map_err(|e| format!("write tmp reply: {e}"))?;
        std::fs::rename(&tmp_rep, &rep_path).map_err(|e| format!("rename reply: {e}"))?;
        processed += 1;
    }
    Ok(processed)
}

fn handle_tcp_client(mut stream: TcpStream, runner: &dyn CommandRunner, worker_key: &[u8]) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut prefix = [0u8; 4];
    if stream.read_exact(&mut prefix).is_err() {
        return;
    }
    let (frame, use_length_prefix) = if prefix == MAGIC {
        // Raw CPW1 frame: read until EOF bounded by MAX_FRAME_WIRE_BYTES + 1
        let mut buf = prefix.to_vec();
        let _ = (&mut stream)
            .take((MAX_FRAME_WIRE_BYTES + 1) as u64)
            .read_to_end(&mut buf);
        (buf, false)
    } else {
        let frame_len = u32::from_le_bytes(prefix) as usize;
        if frame_len > MAX_FRAME_WIRE_BYTES {
            let rep = signed_error_reply(
                worker_key,
                0,
                VerifyVerdict::PayloadTooLarge,
                "CPW1 TCP frame exceeds 2 MiB ceiling",
                0,
            )
            .encode()
            .unwrap_or_default();
            let _ = stream.write_all(&(rep.len() as u32).to_le_bytes());
            let _ = stream.write_all(&rep);
            return;
        }
        let mut buf = vec![0u8; frame_len];
        if stream.read_exact(&mut buf).is_err() {
            return;
        }
        (buf, true)
    };

    let rep = handle_cpw1_frame(&frame, runner, worker_key);
    if use_length_prefix {
        let _ = stream.write_all(&(rep.len() as u32).to_le_bytes());
    }
    let _ = stream.write_all(&rep);
}

pub fn run_daemon(opts: DaemonOpts) -> ExitCode {
    let worker_key: Vec<u8> = opts
        .worker_key
        .or_else(|| std::env::var("CELLPROOF_WORKER_KEY").ok())
        .map(String::into_bytes)
        .unwrap_or_else(|| DEFAULT_WORKER_KEY.to_vec());
    let runner = LocalSandboxedRunner::new();

    match opts.transport.as_str() {
        "virtio-dir" => {
            let Some(dir) = opts.watch_dir else {
                eprintln!("cellproof daemon: --watch-dir required for --transport virtio-dir");
                return ExitCode::from(2);
            };
            loop {
                if let Err(e) = process_watch_dir_once(&dir, &runner, &worker_key) {
                    eprintln!("cellproof daemon: {e}");
                    return ExitCode::from(1);
                }
                if opts.once {
                    return ExitCode::SUCCESS;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "tcp" | "both" => {
            let bind_addr = format!("{}:{}", opts.host, opts.port);
            let listener = match TcpListener::bind(&bind_addr) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("cellproof daemon: bind {bind_addr} failed: {e}");
                    return ExitCode::from(1);
                }
            };
            eprintln!("cellproof daemon listening on {bind_addr}");
            for stream in listener.incoming().flatten() {
                handle_tcp_client(stream, &runner, &worker_key);
                if opts.once {
                    break;
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("cellproof daemon: unknown --transport '{other}'");
            ExitCode::from(2)
        }
    }
}
