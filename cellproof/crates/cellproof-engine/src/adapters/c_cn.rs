// SPDX-License-Identifier: Apache-2.0 OR MIT
//! CN (Cerberus) C contract adapter (`/*$ requires ...; ensures ...; $*/`) with ESBMC fallback.

use cellproof_core::anticheat::{scan_source, ScanOptions};
use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::c_cpp::check_c_subset;
use cellproof_core::vacuity_ast::ContractSpec;

use crate::adapters::c_cpp_esbmc::EsbmcAdapter;
use crate::adapters::{AdapterStatus, AdapterVerifyResult, VerifierAdapter, VerifyRequestContext};
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::check_non_vacuous_smt;

pub struct CnCerberusAdapter;

/// Extract `requires ...;` and `ensures ...;` clauses from `/*$ ... $*/` CN contract blocks.
pub fn extract_cn_contracts(c_text: &str) -> (Vec<String>, Vec<String>) {
    let mut reqs = Vec::new();
    let mut enss = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = c_text[pos..].find("/*$") {
        let body_start = pos + rel + 3;
        let Some(end_rel) = c_text[body_start..].find("$*/") else {
            break;
        };
        let body = &c_text[body_start..body_start + end_rel];
        for stmt in body.split(';') {
            let trimmed = stmt.trim();
            if let Some(r) = trimmed.strip_prefix("requires ") {
                if !r.trim().is_empty() {
                    reqs.push(r.trim().to_string());
                }
            } else if let Some(e) = trimmed.strip_prefix("ensures ") {
                if !e.trim().is_empty() {
                    enss.push(e.trim().to_string());
                }
            }
        }
        pos = body_start + end_rel + 3;
    }
    (reqs, enss)
}

impl VerifierAdapter for CnCerberusAdapter {
    fn name(&self) -> &'static str {
        "cn-cerberus"
    }

    fn supports_language(&self, lang: &str) -> bool {
        lang.eq_ignore_ascii_case("c")
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let src_label = ctx.entry_file.to_string_lossy().replace('\\', "/");
        let Ok(c_text) = std::fs::read_to_string(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "cn-cerberus",
                "cannot read source",
            );
        };
        let ac = scan_source(&c_text, "c", &src_label, ScanOptions::default()).unwrap();
        if !ac.passed {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "cn-cerberus",
                ac.violations
                    .iter()
                    .map(|v| format!("[{}] {}", v.rule_id, v.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        let sub = check_c_subset(&c_text, &src_label);
        if !sub.in_subset {
            let mut r = AdapterVerifyResult::blocked(
                AdapterStatus::SubsetRefused,
                "cellproof-subset-gate",
                AdapterVerifyResult::format_subset_findings(&sub.findings).join("\n"),
            );
            r.subset_findings = AdapterVerifyResult::format_subset_findings(&sub.findings);
            return r;
        }

        let (reqs, enss) = extract_cn_contracts(&c_text);
        let req_expr = if reqs.is_empty() {
            ctx.contract.requires_expr.clone()
        } else {
            reqs.iter()
                .map(|r| format!("({r})"))
                .collect::<Vec<_>>()
                .join(" && ")
        };
        let ens_expr = if enss.is_empty() {
            ctx.contract.ensures_expr.clone()
        } else {
            enss.iter()
                .map(|e| format!("({e})"))
                .collect::<Vec<_>>()
                .join(" && ")
        };
        let contract = ContractSpec {
            function: ctx.function_name.clone(),
            params: ctx.contract.params.clone(),
            requires_expr: req_expr,
            ensures_expr: ens_expr,
        };
        let vac = match check_non_vacuous_smt(runner, &contract, &ctx.limits) {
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

        // Prefer native `cn verify` when available
        let cn_try = runner.run(
            &CommandSpec::new("cn", ["verify", &ctx.entry_file.to_string_lossy()]),
            &ctx.limits,
        );
        if cn_try.status == RunStatus::Success {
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
                        elapsed_ms: cn_try.elapsed_ms,
                        function: ctx.function_name.clone(),
                        kind: String::from("contract"),
                        obligation_id: format!("{}::cn_contract", ctx.function_name),
                        solver: String::from("cn"),
                        status: String::from("Proved"),
                    },
                ],
                counterexamples: Vec::new(),
                subset_findings: Vec::new(),
                verifier_tool: String::from("cn"),
                verifier_version: String::from("cerberus-cn"),
                artifact_path: None,
                artifact_sha256: None,
                raw_output: cn_try.stdout,
                weak_spec_warning: vac.weak_spec_warning,
            };
        }

        // Synthesize ESBMC C contract harness fallback
        let Ok(tmp) = tempfile::tempdir() else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "cn+esbmc",
                "tempdir failed",
            );
        };
        let driver_fn = format!("__cellproof_cn_harness_{}", ctx.function_name);
        let mut harness = String::from(
            "#include <stdint.h>\n#include <stddef.h>\n#include <stdbool.h>\n#include <assert.h>\n",
        );
        harness.push_str(&c_text);
        harness.push_str(&format!("\nvoid {driver_fn}(void) {{\n"));
        let mut call_args = Vec::new();
        for (idx, (pname, pty)) in ctx.contract.params.iter().enumerate() {
            let pty_lower = pty.to_ascii_lowercase();
            let ct = match pty_lower.as_str() {
                "u8" => "uint8_t",
                "u16" => "uint16_t",
                "u32" => "uint32_t",
                "u64" => "uint64_t",
                "usize" => "size_t",
                "i32" => "int32_t",
                "i64" => "int64_t",
                "bool" => "_Bool",
                other => other,
            };
            harness.push_str(&format!("    extern {ct} __nondet_{idx}(void);\n"));
            harness.push_str(&format!("    {ct} {pname} = __nondet_{idx}();\n"));
            call_args.push(pname.clone());
        }
        for r in &reqs {
            harness.push_str(&format!("    __ESBMC_assume({r});\n"));
        }
        let ret_lower = ctx.return_type.to_ascii_lowercase();
        let ret_ct = match ret_lower.as_str() {
            "u8" => "uint8_t",
            "u16" => "uint16_t",
            "u32" => "uint32_t",
            "u64" => "uint64_t",
            "usize" => "size_t",
            "i32" => "int32_t",
            "i64" => "int64_t",
            "bool" => "_Bool",
            "void" => "void",
            other => other,
        };
        if ret_ct == "void" {
            harness.push_str(&format!(
                "    {}({});\n",
                ctx.function_name,
                call_args.join(", ")
            ));
        } else {
            harness.push_str(&format!(
                "    {ret_ct} result = {}({});\n    (void)result;\n",
                ctx.function_name,
                call_args.join(", ")
            ));
        }
        for e in &enss {
            harness.push_str(&format!("    assert({e});\n"));
        }
        harness.push_str("}\n");

        let harness_path = tmp.path().join("cn_harness.c");
        if std::fs::write(&harness_path, harness).is_err() {
            return AdapterVerifyResult::blocked(AdapterStatus::Failed, "cn+esbmc", "write failed");
        }
        let mut sub_ctx = ctx.clone();
        sub_ctx.entry_file = harness_path;
        sub_ctx.function_name = driver_fn;
        sub_ctx.contract = contract;
        let mut res = EsbmcAdapter.verify(runner, &sub_ctx);
        res.verifier_tool = String::from("cn+esbmc");
        res
    }
}
