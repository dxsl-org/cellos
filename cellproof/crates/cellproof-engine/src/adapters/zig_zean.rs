// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Zean-inspired Zig + Lean 4 (`Std.Tactic.BVDecide` + `leanchecker` replay) adapter (`V3`).

use std::collections::BTreeMap;

use cellproof_core::anticheat::{
    audit_lean_axioms, scan_source, ScanOptions, DEFAULT_ALLOWED_LEAN_AXIOMS,
};
use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::zig::check_zig_subset;

use crate::adapters::{
    AdapterStatus, AdapterVerifyResult, CounterexampleRecord, VerifierAdapter, VerifyRequestContext,
};
use crate::lean_replay::replay_module;
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::check_non_vacuous_smt;

pub struct ZeanLeanAdapter;

impl VerifierAdapter for ZeanLeanAdapter {
    fn name(&self) -> &'static str {
        "zean-lean4"
    }

    fn supports_language(&self, lang: &str) -> bool {
        lang.eq_ignore_ascii_case("zig")
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let zig_label = ctx.entry_file.to_string_lossy().replace('\\', "/");
        let Ok(zig_text) = std::fs::read_to_string(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "cannot read zig source",
            );
        };
        let Some(lean_path) = &ctx.lean_model_path else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "missing .zean.lean model path",
            );
        };
        let Some(theorem_name) = &ctx.theorem_name else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "missing theorem_name for Zean Lean proof",
            );
        };
        let Ok(lean_text) = std::fs::read_to_string(lean_path) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "cannot read .zean.lean",
            );
        };

        let ac_zig = scan_source(&zig_text, "zig", &zig_label, ScanOptions::default()).unwrap();
        let ac_lean = scan_source(
            &lean_text,
            "lean4",
            &lean_path.to_string_lossy(),
            ScanOptions::default(),
        )
        .unwrap();
        if !ac_zig.passed || !ac_lean.passed {
            let msg = ac_zig
                .violations
                .iter()
                .chain(ac_lean.violations.iter())
                .map(|v| format!("{}:{} [{}] {}", v.file, v.line, v.rule_id, v.message))
                .collect::<Vec<_>>()
                .join("\n");
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "zean+lean4",
                msg,
            );
        }

        let sub = check_zig_subset(&zig_text, &zig_label);
        if !sub.in_subset {
            let mut r = AdapterVerifyResult::blocked(
                AdapterStatus::SubsetRefused,
                "cellproof-zig-subset-gate",
                AdapterVerifyResult::format_subset_findings(&sub.findings).join("\n"),
            );
            r.subset_findings = AdapterVerifyResult::format_subset_findings(&sub.findings);
            return r;
        }

        let vac = match check_non_vacuous_smt(runner, &ctx.contract, &ctx.limits) {
            Ok(v) if v.satisfiable => v,
            Ok(v) => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::VacuousSpec,
                    &v.engine,
                    v.reason,
                );
            }
            Err(e) => {
                return AdapterVerifyResult::blocked(AdapterStatus::VacuousSpec, "vacuity", e);
            }
        };

        let Ok(tmp) = tempfile::tempdir() else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "tempdir failed",
            );
        };
        let tmp_str = tmp.path().to_string_lossy().into_owned();
        let zig_check = runner.run(
            &CommandSpec::new(
                "zig",
                [
                    "build-obj",
                    "-fno-emit-bin",
                    "-target",
                    "x86_64-freestanding",
                    "--cache-dir",
                    &tmp_str,
                    "--global-cache-dir",
                    &tmp_str,
                    &ctx.entry_file.to_string_lossy(),
                ],
            ),
            &ctx.limits,
        );
        if zig_check.status == RunStatus::ToolUnavailable {
            return AdapterVerifyResult::blocked(
                AdapterStatus::ToolUnavailable,
                "zig",
                zig_check.stderr,
            );
        }
        if zig_check.status != RunStatus::Success {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zig",
                format!("{}\n{}", zig_check.stdout, zig_check.stderr).trim(),
            );
        }

        let driver = tmp.path().join("zean_driver.lean");
        if std::fs::write(
            &driver,
            format!("{lean_text}\n#print axioms {theorem_name}\n"),
        )
        .is_err()
        {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "zean+lean4",
                "write driver failed",
            );
        }
        let lean_out = runner.run(
            &CommandSpec::new("lean", ["--trust=0", &driver.to_string_lossy()]),
            &ctx.limits,
        );
        let combined = format!("{}\n{}", lean_out.stdout, lean_out.stderr)
            .trim()
            .to_string();
        match lean_out.status {
            RunStatus::ToolUnavailable => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::ToolUnavailable,
                    "lean4",
                    combined,
                );
            }
            RunStatus::Timeout => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::Timeout,
                    "zean+lean4",
                    combined,
                );
            }
            RunStatus::Success => {}
            _ => {
                return AdapterVerifyResult {
                    status: if combined.to_ascii_lowercase().contains("counterexample") {
                        AdapterStatus::Counterexample
                    } else {
                        AdapterStatus::Failed
                    },
                    assurance_level: String::from("V0"),
                    obligations: vec![ObligationRecord {
                        detail: String::from("Lean 4 bv_decide proof failed"),
                        elapsed_ms: lean_out.elapsed_ms,
                        function: ctx.function_name.clone(),
                        kind: String::from("theorem"),
                        obligation_id: format!("{}::{theorem_name}", ctx.function_name),
                        solver: String::from("lean4-bv_decide"),
                        status: String::from("Counterexample"),
                    }],
                    counterexamples: vec![CounterexampleRecord {
                        function: ctx.function_name.clone(),
                        file: zig_label,
                        line: 1,
                        property_violated: String::from("Lean 4 bv_decide contract refuted"),
                        inputs: BTreeMap::new(),
                        trace_summary: combined.clone(),
                    }],
                    subset_findings: Vec::new(),
                    verifier_tool: String::from("zean+lean4"),
                    verifier_version: String::from("lean4"),
                    artifact_path: None,
                    artifact_sha256: None,
                    raw_output: combined,
                    weak_spec_warning: vac.weak_spec_warning,
                };
            }
        }

        let ax_audit = audit_lean_axioms(
            &lean_out.stdout,
            &[theorem_name.as_str()],
            DEFAULT_ALLOWED_LEAN_AXIOMS,
            "<lean-zean>",
        );
        if !ax_audit.passed {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "lean4-axiom-auditor",
                ax_audit
                    .violations
                    .iter()
                    .map(|v| format!("[{}] {}", v.rule_id, v.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }

        let replay = replay_module(runner, &driver, &ctx.limits, None);
        if !replay.ok {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "leanchecker",
                format!(
                    "leanchecker replay failed ({:?}): {}",
                    replay.status, replay.message
                ),
            );
        }

        AdapterVerifyResult {
            status: AdapterStatus::Proved,
            assurance_level: String::from("V3"),
            obligations: vec![
                ObligationRecord {
                    detail: format!("witness={:?}", vac.witness),
                    elapsed_ms: 1,
                    function: ctx.function_name.clone(),
                    kind: String::from("vacuity_sat"),
                    obligation_id: format!("{}::vacuity_sat", ctx.function_name),
                    solver: vac.engine,
                    status: String::from("Proved"),
                },
                ObligationRecord {
                    detail: String::new(),
                    elapsed_ms: zig_check.elapsed_ms,
                    function: ctx.function_name.clone(),
                    kind: String::from("safety"),
                    obligation_id: format!("{}::zig_typecheck", ctx.function_name),
                    solver: String::from("zig"),
                    status: String::from("Proved"),
                },
                ObligationRecord {
                    detail: String::from("replayed via leanchecker"),
                    elapsed_ms: lean_out.elapsed_ms + replay.elapsed_ms,
                    function: ctx.function_name.clone(),
                    kind: String::from("theorem"),
                    obligation_id: format!("{}::{theorem_name}", ctx.function_name),
                    solver: String::from("lean4-trust0+leanchecker"),
                    status: String::from("Proved"),
                },
            ],
            counterexamples: Vec::new(),
            subset_findings: Vec::new(),
            verifier_tool: String::from("zean+lean4"),
            verifier_version: String::from("lean4-trust0"),
            artifact_path: None,
            artifact_sha256: None,
            raw_output: combined,
            weak_spec_warning: vac.weak_spec_warning,
        }
    }
}
