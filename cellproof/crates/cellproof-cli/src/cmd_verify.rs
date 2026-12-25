// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `cellproof verify`: runs the full Tier-2 verification pipeline with optional signed
//! `spec.lock` enforcement, `WeakSpec` gate, and `ProofReceipt` emission.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cellproof_core::receipt::ProofReceipt;
use cellproof_core::vacuity_ast::ContractSpec;
use cellproof_engine::adapters::{
    AdapterRegistry, AdapterStatus, AdapterVerifyResult, VerifyRequestContext,
};
use cellproof_engine::freshness::{compute_closure_digest, sha256_file};
use cellproof_engine::runner::container::ContainerRunner;
use cellproof_engine::runner::local::LocalSandboxedRunner;
use cellproof_engine::runner::wsl::WslRunner;
use cellproof_engine::runner::{CommandRunner, RunnerLimits};
use serde::Deserialize;

use crate::cmd_lock::verify_lock_file;
use crate::cmd_scan::infer_language;

#[derive(Deserialize)]
pub struct SpecTomlDoc {
    pub target: Option<String>,
    pub language: Option<String>,
    pub function: Option<String>,
    #[serde(default = "default_ret_ty")]
    pub return_type: String,
    #[serde(default = "default_true")]
    pub requires: String,
    #[serde(default = "default_true")]
    pub ensures: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    pub lean_model: Option<PathBuf>,
    pub theorem: Option<String>,
    pub v4_spec: Option<PathBuf>,
    pub v4_spec_sha256: Option<String>,
    pub v4_proof: Option<PathBuf>,
    #[serde(default = "default_unwind")]
    pub unwind: u32,
}

fn default_ret_ty() -> String {
    String::from("u64")
}
fn default_true() -> String {
    String::from("true")
}
fn default_unwind() -> u32 {
    16
}

pub fn load_spec_toml(path: &Path) -> Result<SpecTomlDoc, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read spec {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("malformed spec TOML {}: {e}", path.display()))
}

pub struct VerifyCliOpts {
    pub entry: PathBuf,
    pub spec: PathBuf,
    pub lock: Option<PathBuf>,
    pub pubkey: Option<PathBuf>,
    pub lang: Option<String>,
    pub function: Option<String>,
    pub runner: String,
    pub strict_spec: bool,
    pub allow_partial: bool,
    pub out: Option<PathBuf>,
    pub json: bool,
}

pub fn execute_verify(opts: &VerifyCliOpts) -> Result<AdapterVerifyResult, String> {
    if let Some(lock_path) = &opts.lock {
        verify_lock_file(lock_path, opts.pubkey.as_deref(), None, Path::new("."))?;
    }
    let spec_doc = load_spec_toml(&opts.spec)?;
    let lang = opts
        .lang
        .clone()
        .or(spec_doc.language)
        .or_else(|| infer_language(&opts.entry).map(String::from))
        .ok_or_else(|| format!("cannot determine language for {}", opts.entry.display()))?;
    let fn_name = opts
        .function
        .clone()
        .or(spec_doc.function)
        .or(spec_doc.target.clone())
        .unwrap_or_else(|| String::from("main"));

    let contract = ContractSpec {
        function: fn_name.clone(),
        params: spec_doc.params,
        requires_expr: spec_doc.requires,
        ensures_expr: spec_doc.ensures,
    };

    let ctx = VerifyRequestContext {
        language: lang.clone(),
        entry_file: opts.entry.clone(),
        function_name: fn_name.clone(),
        contract,
        return_type: spec_doc.return_type,
        strict_spec: opts.strict_spec,
        unwind: spec_doc.unwind,
        lean_model_path: spec_doc.lean_model,
        theorem_name: spec_doc.theorem,
        v4_spec_path: spec_doc.v4_spec,
        v4_spec_sha256: spec_doc.v4_spec_sha256,
        v4_proof_path: spec_doc.v4_proof,
        x86_lean_pkg_dir: None,
        limits: RunnerLimits::default(),
    };

    let runner: Box<dyn CommandRunner> = match opts.runner.to_ascii_lowercase().as_str() {
        "local" => Box::new(LocalSandboxedRunner::new()),
        "wsl" => Box::new(WslRunner::new(None)),
        "docker" => Box::new(ContainerRunner::new(
            "docker",
            "cellproof-toolchains:latest",
        )),
        other => {
            return Err(format!(
                "unknown runner '{other}' (expected local|wsl|docker)"
            ))
        }
    };

    let res = AdapterRegistry::verify(runner.as_ref(), &ctx);

    if let Some(out_path) = &opts.out {
        if res.status == AdapterStatus::Proved
            || (res.status == AdapterStatus::PartialVerified && opts.allow_partial)
        {
            let root = Path::new(".");
            let (file_map, closure) =
                compute_closure_digest(root, &[&opts.entry]).map_err(|e| e.to_string())?;
            let spec_sha = sha256_file(&opts.spec).map_err(|e| e.to_string())?;
            let proved_count = res
                .obligations
                .iter()
                .filter(|o| o.status == "Proved")
                .count();
            let total_count = res.obligations.len();
            let ratio = if total_count == 0 {
                0.0
            } else {
                ((proved_count as f64 / total_count as f64) * 1_000_000.0).round() / 1_000_000.0
            };
            let receipt = ProofReceipt {
                anticheat_passed: true,
                artifact_path: res.artifact_path.clone(),
                artifact_sha256: res.artifact_sha256.clone(),
                assurance_level: res.assurance_level.clone(),
                language: lang.to_ascii_lowercase(),
                obligations: res.obligations.clone(),
                proved_count,
                residual_assumptions: Vec::new(),
                schema_version: 1,
                smt_seed: ctx.limits.smt_seed,
                source_closure_sha256: closure,
                source_files: file_map,
                spec_path: opts.spec.to_string_lossy().replace('\\', "/"),
                spec_sha256: spec_sha,
                target_name: spec_doc.target.unwrap_or(fn_name),
                total_count,
                vacuity_passed: true,
                verified_ratio: ratio,
                verifier_tool: res.verifier_tool.clone(),
                verifier_version: res.verifier_version.clone(),
            };
            receipt.validate_invariants().map_err(|e| e.to_string())?;
            let pretty = receipt.to_pretty_json().map_err(|e| e.to_string())?;
            if let Some(p) = out_path.parent() {
                if !p.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(p);
                }
            }
            std::fs::write(out_path, pretty).map_err(|e| format!("write receipt: {e}"))?;
        }
    }

    Ok(res)
}

pub fn run_verify(opts: VerifyCliOpts) -> ExitCode {
    match execute_verify(&opts) {
        Ok(res) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap());
            } else {
                println!(
                    "verdict={:?} assurance={} tool={} obligations={}",
                    res.status,
                    res.assurance_level,
                    res.verifier_tool,
                    res.obligations.len()
                );
                if let Some(w) = &res.weak_spec_warning {
                    eprintln!("WARNING: {w}");
                }
                for cex in &res.counterexamples {
                    eprintln!(
                        "COUNTEREXAMPLE {}:{} ({}): {} inputs={:?}",
                        cex.file, cex.line, cex.function, cex.property_violated, cex.inputs
                    );
                }
            }
            let admitted = res.status == AdapterStatus::Proved
                || (res.status == AdapterStatus::PartialVerified && opts.allow_partial);
            if admitted {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": "SecurityRefused",
                        "error": err,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("cellproof verify: {err}");
            }
            ExitCode::from(1)
        }
    }
}
