// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Human-Authored Proof Fallback (`PartialVerified < 100%`) for code outside Verifiable Subsets.
//!
//! Enforces 1-to-1 coverage of every `OutOfSubsetFinding` span in `residuals.toml`, runs Layer-1
//! Anti-Cheat on source and `.manual.lean`, checks non-vacuity, executes `lean --trust=0` +
//! `#print axioms` + `leanchecker` clean-kernel replay, and emits an honest `PartialVerified`
//! receipt (`proved_count < total_count`).

use std::path::Path;

use cellproof_core::anticheat::{
    audit_lean_axioms, scan_source, ScanOptions, DEFAULT_ALLOWED_LEAN_AXIOMS,
};
use cellproof_core::receipt::{ObligationRecord, ProofReceipt, ResidualAssumption};
use cellproof_core::subsets::{check_language_subset, OutOfSubsetFinding};
use cellproof_core::vacuity_ast::ContractSpec;
use serde::Deserialize;

use crate::freshness::{compute_closure_digest, sha256_file};
use crate::lean_replay::replay_module;
use crate::runner::{CommandRunner, CommandSpec, RunStatus, RunnerLimits};
use crate::vacuity_smt::check_non_vacuous_smt;

#[derive(Clone, Debug, PartialEq)]
pub struct ManualFallbackOutcome {
    pub status: &'static str,
    pub receipt: Option<ProofReceipt>,
    pub subset_findings: Vec<OutOfSubsetFinding>,
    pub message: String,
}

#[derive(Deserialize)]
struct ResidualsDoc {
    #[serde(default)]
    residual: Vec<ResidualRow>,
}

#[derive(Deserialize)]
struct ResidualRow {
    id: String,
    file: String,
    line_start: usize,
    line_end: usize,
    reason: String,
    approver: String,
}

pub fn load_residuals_toml(path: &Path) -> Result<Vec<ResidualAssumption>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("failed to read residuals.toml: {e}"))?;
    let doc: ResidualsDoc =
        toml::from_str(&text).map_err(|e| format!("invalid residuals.toml: {e}"))?;
    let mut rows = Vec::new();
    for r in doc.residual {
        let item = ResidualAssumption {
            approver: r.approver,
            assumption_id: r.id,
            file: r.file,
            line_end: r.line_end,
            line_start: r.line_start,
            reason: r.reason,
        };
        item.validate().map_err(|e| e.to_string())?;
        rows.push(item);
    }
    Ok(rows)
}

fn finding_covered(finding: &OutOfSubsetFinding, residuals: &[ResidualAssumption]) -> bool {
    let f_norm = finding.file.replace('\\', "/");
    for r in residuals {
        let r_norm = r.file.replace('\\', "/");
        let path_matches = f_norm == r_norm
            || f_norm.ends_with(&format!("/{r_norm}"))
            || r_norm.ends_with(&format!("/{f_norm}"));
        if path_matches && r.line_start <= finding.line_start && finding.line_end <= r.line_end {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub fn verify_with_manual_fallback(
    runner: &dyn CommandRunner,
    root: &Path,
    source_path: &Path,
    language: &str,
    spec_path: &Path,
    contract: &ContractSpec,
    manual_lean_path: Option<&Path>,
    theorem_names: &[&str],
    residuals_toml_path: Option<&Path>,
    limits: &RunnerLimits,
) -> ManualFallbackOutcome {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let src_canon =
        std::fs::canonicalize(source_path).unwrap_or_else(|_| source_path.to_path_buf());
    let rel_src = src_canon
        .strip_prefix(&root_canon)
        .unwrap_or(&src_canon)
        .to_string_lossy()
        .replace('\\', "/");

    let src_text = match std::fs::read_to_string(&src_canon) {
        Ok(t) => t,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: vec![],
                message: format!("failed to read source file: {e}"),
            };
        }
    };

    // 1. Anti-Cheat on target source
    let ac_src = match scan_source(
        &src_text,
        language,
        &rel_src,
        ScanOptions {
            allow_unsafe_rust: language.eq_ignore_ascii_case("rust"),
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: vec![],
                message: e,
            };
        }
    };
    if !ac_src.passed {
        return ManualFallbackOutcome {
            status: "AntiCheatBlocked",
            receipt: None,
            subset_findings: vec![],
            message: ac_src
                .violations
                .iter()
                .map(|v| format!("{}@{}: {}", v.rule_id, v.line, v.message))
                .collect::<Vec<_>>()
                .join("; "),
        };
    }

    // 2. Verifiable Subset Gate
    let sub = match check_language_subset(&src_text, language, &rel_src) {
        Ok(s) => s,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: vec![],
                message: e,
            };
        }
    };
    let (Some(lean_path), Some(res_path)) = (manual_lean_path, residuals_toml_path) else {
        return ManualFallbackOutcome {
            status: "SubsetRefused",
            receipt: None,
            subset_findings: sub.findings,
            message: format!(
                "{} construct(s) outside auto-verifiable {language} subset; supply manual Lean 4 proof and residuals.toml",
                0
            ),
        };
    };
    if theorem_names.is_empty() {
        return ManualFallbackOutcome {
            status: "SubsetRefused",
            receipt: None,
            subset_findings: sub.findings,
            message: String::from("manual fallback requires at least one theorem name"),
        };
    }

    // 3. Anti-Cheat on developer's Lean 4 proof
    let lean_text = match std::fs::read_to_string(lean_path) {
        Ok(t) => t,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: sub.findings,
                message: format!("failed to read manual Lean proof: {e}"),
            };
        }
    };
    let ac_lean = scan_source(
        &lean_text,
        "lean4",
        &lean_path.to_string_lossy(),
        ScanOptions::default(),
    )
    .unwrap();
    if !ac_lean.passed {
        return ManualFallbackOutcome {
            status: "AntiCheatBlocked",
            receipt: None,
            subset_findings: sub.findings,
            message: ac_lean
                .violations
                .iter()
                .map(|v| format!("{}@{}: {}", v.rule_id, v.line, v.message))
                .collect::<Vec<_>>()
                .join("; "),
        };
    }

    // 4. Non-Vacuity
    let vac = match check_non_vacuous_smt(runner, contract, limits) {
        Ok(v) => v,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "VacuousSpec",
                receipt: None,
                subset_findings: sub.findings,
                message: e,
            };
        }
    };
    if !vac.satisfiable {
        return ManualFallbackOutcome {
            status: "VacuousSpec",
            receipt: None,
            subset_findings: sub.findings,
            message: vac.reason,
        };
    }

    // 5. 1-to-1 residual coverage
    let residuals = match load_residuals_toml(res_path) {
        Ok(r) => r,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "UncoveredResiduals",
                receipt: None,
                subset_findings: sub.findings,
                message: e,
            };
        }
    };
    if residuals.is_empty() {
        return ManualFallbackOutcome {
            status: "UncoveredResiduals",
            receipt: None,
            subset_findings: sub.findings,
            message: String::from("residuals.toml must declare at least one [[residual]] boundary"),
        };
    }
    let uncovered: Vec<OutOfSubsetFinding> = sub
        .findings
        .iter()
        .filter(|f| !finding_covered(f, &residuals))
        .cloned()
        .collect();
    if !uncovered.is_empty() {
        let msg = format!(
            "uncovered out-of-subset spans missing from residuals.toml: {}",
            uncovered
                .iter()
                .map(|u| format!("{}:{} ({})", u.file, u.line_start, u.rule_id))
                .collect::<Vec<_>>()
                .join(", ")
        );
        return ManualFallbackOutcome {
            status: "UncoveredResiduals",
            receipt: None,
            subset_findings: uncovered,
            message: msg,
        };
    }

    // 6. Lean 4 `--trust=0` + `#print axioms` + mandatory `leanchecker` replay
    let tmp = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: sub.findings,
                message: format!("tempdir error: {e}"),
            };
        }
    };
    let driver = tmp.path().join("manual_check.lean");
    let prints = theorem_names
        .iter()
        .map(|t| format!("#print axioms {t}"))
        .collect::<Vec<_>>()
        .join("\n");
    if let Err(e) = std::fs::write(&driver, format!("{lean_text}\n{prints}\n")) {
        return ManualFallbackOutcome {
            status: "ProofFailed",
            receipt: None,
            subset_findings: sub.findings,
            message: format!("failed to write driver: {e}"),
        };
    }

    let lean_out = runner.run(
        &CommandSpec::new("lean", ["--trust=0", &driver.to_string_lossy()]),
        limits,
    );
    if lean_out.status != RunStatus::Success {
        return ManualFallbackOutcome {
            status: "ProofFailed",
            receipt: None,
            subset_findings: sub.findings,
            message: format!(
                "Lean 4 rejected developer proof: {}",
                format!("{}\n{}", lean_out.stdout, lean_out.stderr).trim()
            ),
        };
    }
    let ax_audit = audit_lean_axioms(
        &lean_out.stdout,
        theorem_names,
        DEFAULT_ALLOWED_LEAN_AXIOMS,
        "<lean-manual>",
    );
    if !ax_audit.passed {
        return ManualFallbackOutcome {
            status: "AntiCheatBlocked",
            receipt: None,
            subset_findings: sub.findings,
            message: ax_audit
                .violations
                .iter()
                .map(|v| v.message.clone())
                .collect::<Vec<_>>()
                .join("; "),
        };
    }

    // Mandatory clean-kernel `leanchecker` replay (hardened over v1 manual_proof.py)
    let replay = replay_module(runner, &driver, limits, None);
    if !replay.ok {
        return ManualFallbackOutcome {
            status: "ProofFailed",
            receipt: None,
            subset_findings: sub.findings,
            message: format!(
                "leanchecker replay failed ({:?}): {}",
                replay.status, replay.message
            ),
        };
    }

    // 7. Build honest PartialVerified (< 100%) ProofReceipt
    let closure_paths = [source_path, lean_path, res_path];
    let (file_map, closure_sha) = match compute_closure_digest(&root_canon, &closure_paths) {
        Ok(x) => x,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: sub.findings,
                message: e.to_string(),
            };
        }
    };
    let spec_canon = std::fs::canonicalize(spec_path).unwrap_or_else(|_| spec_path.to_path_buf());
    let rel_spec = spec_canon
        .strip_prefix(&root_canon)
        .unwrap_or(&spec_canon)
        .to_string_lossy()
        .replace('\\', "/");
    let spec_sha = match sha256_file(&spec_canon) {
        Ok(s) => s,
        Err(e) => {
            return ManualFallbackOutcome {
                status: "ProofFailed",
                receipt: None,
                subset_findings: sub.findings,
                message: e.to_string(),
            };
        }
    };

    let mut obligations = vec![ObligationRecord {
        detail: format!("witness={:?}", vac.witness),
        elapsed_ms: 1,
        function: contract.function.clone(),
        kind: String::from("vacuity_sat"),
        obligation_id: format!("{}::vacuity_sat", contract.function),
        solver: vac.engine,
        status: String::from("Proved"),
    }];
    let per_thm_ms = (lean_out.elapsed_ms / theorem_names.len() as u64).max(1);
    for &thm in theorem_names {
        obligations.push(ObligationRecord {
            detail: String::new(),
            elapsed_ms: per_thm_ms,
            function: contract.function.clone(),
            kind: String::from("theorem"),
            obligation_id: format!("{}::manual::{thm}", contract.function),
            solver: String::from("lean4-trust0-manual+leanchecker"),
            status: String::from("Proved"),
        });
    }
    for r in &residuals {
        obligations.push(ObligationRecord {
            detail: format!("{}:{}-{}: {}", r.file, r.line_start, r.line_end, r.reason),
            elapsed_ms: 0,
            function: contract.function.clone(),
            kind: String::from("safety"),
            obligation_id: format!("{}::residual::{}", contract.function, r.assumption_id),
            solver: format!("human-attested:{}", r.approver),
            status: String::from("Residual"),
        });
    }

    let proved_count = obligations.iter().filter(|o| o.status == "Proved").count();
    let total_count = obligations.len();
    let ratio = ((proved_count as f64 / total_count as f64) * 1_000_000.0).round() / 1_000_000.0;

    let receipt = ProofReceipt {
        anticheat_passed: true,
        artifact_path: None,
        artifact_sha256: None,
        assurance_level: String::from("PartialVerified"),
        language: language.to_ascii_lowercase(),
        obligations,
        proved_count,
        residual_assumptions: residuals,
        schema_version: 1,
        smt_seed: limits.smt_seed,
        source_closure_sha256: closure_sha,
        source_files: file_map,
        spec_path: rel_spec,
        spec_sha256: spec_sha,
        target_name: contract.function.clone(),
        total_count,
        vacuity_passed: true,
        verified_ratio: ratio,
        verifier_tool: String::from("lean4-manual+residual-ledger"),
        verifier_version: String::from("lean4-trust0"),
    };
    if let Err(e) = receipt.validate_invariants() {
        return ManualFallbackOutcome {
            status: "ProofFailed",
            receipt: None,
            subset_findings: sub.findings,
            message: e.to_string(),
        };
    }

    ManualFallbackOutcome {
        status: "PartialVerified",
        receipt: Some(receipt),
        subset_findings: sub.findings,
        message: format!(
            "PartialVerified ({proved_count}/{total_count} obligations = {:.1}%)",
            ratio * 100.0
        ),
    }
}
