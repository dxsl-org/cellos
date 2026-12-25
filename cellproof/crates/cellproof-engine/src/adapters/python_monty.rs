// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Strict Typed Monty-Python adapter (`CrossHair` + Z3) shared by Cellos `cells/runtimes/python`
//! and Haily `code_run` Monty overlay pre-apply semantic checks.

use std::collections::BTreeMap;

use cellproof_core::anticheat::{scan_source, ScanOptions};
use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::python_monty::check_python_monty_subset;

use crate::adapters::{
    AdapterStatus, AdapterVerifyResult, CounterexampleRecord, VerifierAdapter, VerifyRequestContext,
};
use crate::mutation_sanity::{check_weak_spec, WeakSpecVerdict};
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::check_non_vacuous_smt;

pub struct CrossHairMontyAdapter;

/// Parse CrossHair lines of the form:
/// `<file>:<line>: error: <msg> when calling <fn>(a = 1, b = -2)`
pub fn parse_crosshair_counterexamples(
    output: &str,
    default_fn: &str,
    default_file: &str,
) -> Vec<CounterexampleRecord> {
    let mut cexs = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((loc, after_err)) = line.split_once(": error:") {
            if let Some((f_part, ln_part)) = loc.rsplit_once(':') {
                if let Ok(line_no) = ln_part.trim().parse::<usize>() {
                    let msg = after_err.trim();
                    let (prop, fn_name, inputs) =
                        if let Some((p, call_part)) = msg.split_once("when calling ") {
                            let call = call_part.trim();
                            if let Some((fn_n, rest)) = call.split_once('(') {
                                let args_str = rest.strip_suffix(')').unwrap_or(rest);
                                let mut map = BTreeMap::new();
                                for (idx, part) in args_str.split(',').enumerate() {
                                    let trimmed = part.trim();
                                    if let Some((k, v)) = trimmed.split_once('=') {
                                        map.insert(k.trim().to_string(), v.trim().to_string());
                                    } else if !trimmed.is_empty() {
                                        map.insert(format!("arg{idx}"), trimmed.to_string());
                                    }
                                }
                                (p.trim().to_string(), fn_n.trim().to_string(), map)
                            } else {
                                (msg.to_string(), default_fn.to_string(), BTreeMap::new())
                            }
                        } else {
                            (msg.to_string(), default_fn.to_string(), BTreeMap::new())
                        };
                    cexs.push(CounterexampleRecord {
                        function: fn_name,
                        file: f_part.trim().to_string(),
                        line: line_no,
                        property_violated: prop,
                        inputs,
                        trace_summary: line.to_string(),
                    });
                }
            }
        }
    }
    if cexs.is_empty() && !output.trim().is_empty() {
        cexs.push(CounterexampleRecord {
            function: default_fn.to_string(),
            file: default_file.to_string(),
            line: 1,
            property_violated: String::from("CrossHair symbolic check failed"),
            inputs: BTreeMap::new(),
            trace_summary: output
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .to_string(),
        });
    }
    cexs
}

impl VerifierAdapter for CrossHairMontyAdapter {
    fn name(&self) -> &'static str {
        "crosshair-monty"
    }

    fn supports_language(&self, lang: &str) -> bool {
        matches!(lang.to_ascii_lowercase().as_str(), "python" | "py")
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let src_label = ctx.entry_file.to_string_lossy().replace('\\', "/");
        let Ok(src_text) = std::fs::read_to_string(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "crosshair+z3",
                format!("cannot read {}", ctx.entry_file.display()),
            );
        };

        let ac = scan_source(&src_text, "python", &src_label, ScanOptions::default()).unwrap();
        if !ac.passed {
            let msg = ac
                .violations
                .iter()
                .map(|v| format!("{}:{} [{}] {}", v.file, v.line, v.rule_id, v.message))
                .collect::<Vec<_>>()
                .join("\n");
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "crosshair+z3",
                msg,
            );
        }

        let sub = check_python_monty_subset(&src_text, &src_label);
        if !sub.in_subset {
            let mut r = AdapterVerifyResult::blocked(
                AdapterStatus::SubsetRefused,
                "cellproof-monty-subset-gate",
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
        let mut weak_warning = vac.weak_spec_warning.clone();
        if let Ok(wv) = check_weak_spec(
            runner,
            &ctx.contract,
            &ctx.return_type,
            ctx.strict_spec,
            &ctx.limits,
        ) {
            match wv {
                WeakSpecVerdict::WeakSpecRefused { detail, .. } => {
                    return AdapterVerifyResult::blocked(
                        AdapterStatus::WeakSpecRefused,
                        "mutation-sanity",
                        detail,
                    );
                }
                WeakSpecVerdict::WeakSpecWarning { detail, .. } => weak_warning = Some(detail),
                WeakSpecVerdict::Strong => {}
            }
        }

        let outcome = runner.run(
            &CommandSpec::new(
                "crosshair",
                [
                    "check",
                    "--per_condition_timeout=10",
                    &ctx.entry_file.to_string_lossy(),
                ],
            ),
            &ctx.limits,
        );
        let combined = format!("{}\n{}", outcome.stdout, outcome.stderr)
            .trim()
            .to_string();
        match outcome.status {
            RunStatus::ToolUnavailable => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::ToolUnavailable,
                    "crosshair",
                    combined,
                );
            }
            RunStatus::Timeout => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::Timeout,
                    "crosshair+z3",
                    combined,
                );
            }
            RunStatus::Success if outcome.stdout.trim().is_empty() => {
                return AdapterVerifyResult {
                    status: AdapterStatus::Proved,
                    assurance_level: String::from("V2"),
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
                            elapsed_ms: outcome.elapsed_ms,
                            function: ctx.function_name.clone(),
                            kind: String::from("contract"),
                            obligation_id: format!("{}::symbolic_contract", ctx.function_name),
                            solver: String::from("crosshair+z3"),
                            status: String::from("Proved"),
                        },
                    ],
                    counterexamples: Vec::new(),
                    subset_findings: Vec::new(),
                    verifier_tool: String::from("crosshair+z3"),
                    verifier_version: String::from("crosshair-z3"),
                    artifact_path: None,
                    artifact_sha256: None,
                    raw_output: String::from("CROSSHAIR VERIFIED"),
                    weak_spec_warning: weak_warning,
                };
            }
            _ => {}
        }

        let cexs = parse_crosshair_counterexamples(&combined, &ctx.function_name, &src_label);
        let prop = cexs
            .first()
            .map(|c| c.property_violated.clone())
            .unwrap_or_else(|| String::from("CrossHair failed"));
        AdapterVerifyResult {
            status: AdapterStatus::Counterexample,
            assurance_level: String::from("V0"),
            obligations: vec![ObligationRecord {
                detail: prop,
                elapsed_ms: outcome.elapsed_ms,
                function: ctx.function_name.clone(),
                kind: String::from("contract"),
                obligation_id: format!("{}::symbolic_contract", ctx.function_name),
                solver: String::from("crosshair+z3"),
                status: String::from("Counterexample"),
            }],
            counterexamples: cexs,
            subset_findings: Vec::new(),
            verifier_tool: String::from("crosshair+z3"),
            verifier_version: String::from("crosshair-z3"),
            artifact_path: None,
            artifact_sha256: None,
            raw_output: combined,
            weak_spec_warning: weak_warning,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crosshair_counterexample_inputs() {
        let out = "/tmp/quota.py:14: error: Postcondition failed when calling debit(balance = 5, amount = 9)\n";
        let cexs = parse_crosshair_counterexamples(out, "debit", "quota.py");
        assert_eq!(cexs.len(), 1);
        assert_eq!(cexs[0].function, "debit");
        assert_eq!(cexs[0].line, 14);
        assert_eq!(cexs[0].inputs.get("balance").map(String::as_str), Some("5"));
        assert_eq!(cexs[0].inputs.get("amount").map(String::as_str), Some("9"));
    }
}
