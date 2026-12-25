// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Unified `VerifierAdapter` plug-in layer enforcing the 5-stage CellProof pipeline:
//! `BundleGuard -> AntiCheat Layer-1 -> SubsetGate -> Non-Vacuity & WeakSpec -> Prover -> Layer-2 / Kernel Replay -> ProofReceipt`.

pub mod c_cn;
pub mod c_cpp_esbmc;
pub mod python_monty;
pub mod rust_verus;
pub mod ts_pure_smt;
pub mod x86_elf_v4;
pub mod zig_zean;

use std::collections::BTreeMap;
use std::path::PathBuf;

use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::OutOfSubsetFinding;
use cellproof_core::vacuity_ast::ContractSpec;
use serde::{Deserialize, Serialize};

use crate::runner::{CommandRunner, RunnerLimits};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterexampleRecord {
    pub function: String,
    pub file: String,
    pub line: usize,
    pub property_violated: String,
    pub inputs: BTreeMap<String, String>,
    pub trace_summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdapterStatus {
    Proved,
    PartialVerified,
    Counterexample,
    Timeout,
    ToolUnavailable,
    AntiCheatBlocked,
    SubsetRefused,
    VacuousSpec,
    WeakSpecRefused,
    SecurityRefused,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterVerifyResult {
    pub status: AdapterStatus,
    pub assurance_level: String,
    pub obligations: Vec<ObligationRecord>,
    pub counterexamples: Vec<CounterexampleRecord>,
    pub subset_findings: Vec<String>,
    pub verifier_tool: String,
    pub verifier_version: String,
    pub artifact_path: Option<String>,
    pub artifact_sha256: Option<String>,
    pub raw_output: String,
    pub weak_spec_warning: Option<String>,
}

impl AdapterVerifyResult {
    pub fn blocked(status: AdapterStatus, tool: &str, raw_output: impl Into<String>) -> Self {
        Self {
            status,
            assurance_level: String::from("V0"),
            obligations: Vec::new(),
            counterexamples: Vec::new(),
            subset_findings: Vec::new(),
            verifier_tool: String::from(tool),
            verifier_version: String::from("n/a"),
            artifact_path: None,
            artifact_sha256: None,
            raw_output: raw_output.into(),
            weak_spec_warning: None,
        }
    }

    pub fn format_subset_findings(findings: &[OutOfSubsetFinding]) -> Vec<String> {
        findings
            .iter()
            .map(|f| format!("{}:{} [{}] {}", f.file, f.line_start, f.rule_id, f.message))
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct VerifyRequestContext {
    pub language: String,
    pub entry_file: PathBuf,
    pub function_name: String,
    pub contract: ContractSpec,
    pub return_type: String,
    pub strict_spec: bool,
    pub unwind: u32,
    pub lean_model_path: Option<PathBuf>,
    pub theorem_name: Option<String>,
    pub v4_spec_path: Option<PathBuf>,
    pub v4_spec_sha256: Option<String>,
    pub v4_proof_path: Option<PathBuf>,
    pub x86_lean_pkg_dir: Option<PathBuf>,
    pub limits: RunnerLimits,
}

pub trait VerifierAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn supports_language(&self, lang: &str) -> bool;
    fn verify(&self, runner: &dyn CommandRunner, ctx: &VerifyRequestContext)
        -> AdapterVerifyResult;
}

/// Dispatch verification requests to the matching `VerifierAdapter` after running `bundle_guard`.
pub struct AdapterRegistry;

impl AdapterRegistry {
    pub fn verify(runner: &dyn CommandRunner, ctx: &VerifyRequestContext) -> AdapterVerifyResult {
        if let Some(parent) = ctx.entry_file.parent() {
            if let Err(vios) = crate::bundle_guard::audit_workspace_dir(parent) {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::SecurityRefused,
                    "bundle-guard",
                    vios.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; "),
                );
            }
        }
        let lang = ctx.language.to_ascii_lowercase();
        match lang.as_str() {
            "rust" | "rs" => rust_verus::VerusAdapter.verify(runner, ctx),
            "rust-kani" | "kani" => rust_verus::KaniAdapter.verify(runner, ctx),
            "python" | "py" => python_monty::CrossHairMontyAdapter.verify(runner, ctx),
            "c" => {
                if std::fs::read_to_string(&ctx.entry_file)
                    .map(|t| t.contains("/*$"))
                    .unwrap_or(false)
                {
                    c_cn::CnCerberusAdapter.verify(runner, ctx)
                } else {
                    c_cpp_esbmc::EsbmcAdapter.verify(runner, ctx)
                }
            }
            "cpp" | "c++" => c_cpp_esbmc::EsbmcAdapter.verify(runner, ctx),
            "zig" => zig_zean::ZeanLeanAdapter.verify(runner, ctx),
            "x86-elf-v4" | "v4" | "elf64" => x86_elf_v4::X86ElfLeanV4Adapter.verify(runner, ctx),
            "typescript" | "ts" => ts_pure_smt::TsPureSmtAdapter.verify(runner, ctx),
            other => AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "registry",
                format!("unsupported language adapter: {other}"),
            ),
        }
    }
}
