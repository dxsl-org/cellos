// SPDX-License-Identifier: Apache-2.0 OR MIT
//! ESBMC v8.9 adapter for C (`posix-shim`/`mlibc`) and C++17 (`cpp-hosted`, ADR-0034).

use std::collections::BTreeMap;

use cellproof_core::anticheat::{
    audit_bmc_invocation, audit_preprocessed_c_cpp, scan_source, ScanOptions,
};
use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::check_language_subset;

use crate::adapters::{
    AdapterStatus, AdapterVerifyResult, CounterexampleRecord, VerifierAdapter, VerifyRequestContext,
};
use crate::mutation_sanity::{check_weak_spec, WeakSpecVerdict};
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::check_non_vacuous_smt;

pub struct EsbmcAdapter;

pub fn parse_esbmc_counterexample(
    output: &str,
    default_fn: &str,
    default_file: &str,
) -> CounterexampleRecord {
    let mut fn_name = default_fn.to_string();
    let mut file_name = default_file.to_string();
    let mut line_no = 1usize;
    let mut prop = String::from("assertion / safety violation");
    let mut inputs = BTreeMap::new();

    let lines: Vec<&str> = output.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some(after_file) = trimmed.strip_prefix("file ") {
            let parts: Vec<&str> = after_file.split_whitespace().collect();
            if parts.len() >= 5 && parts[1] == "line" && parts[3] == "function" {
                file_name = parts[0].to_string();
                if let Ok(ln) = parts[2].parse::<usize>() {
                    line_no = ln;
                }
                fn_name = parts[4].to_string();
                if let Some(next_line) = lines.get(idx + 1) {
                    if !next_line.trim().is_empty() {
                        prop = next_line.trim().to_string();
                    }
                }
                continue;
            }
        }
        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            let var = lhs.trim();
            if !var.is_empty()
                && !var.starts_with("__")
                && var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && inputs.len() < 12
            {
                inputs.insert(
                    var.to_string(),
                    rhs.trim().trim_end_matches(';').to_string(),
                );
            }
        }
    }

    let tail = lines
        .iter()
        .rev()
        .take(12)
        .copied()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    CounterexampleRecord {
        function: fn_name,
        file: file_name,
        line: line_no,
        property_violated: prop,
        inputs,
        trace_summary: tail,
    }
}

impl VerifierAdapter for EsbmcAdapter {
    fn name(&self) -> &'static str {
        "esbmc"
    }

    fn supports_language(&self, lang: &str) -> bool {
        matches!(lang.to_ascii_lowercase().as_str(), "c" | "cpp" | "c++")
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let lang = if ctx.language.eq_ignore_ascii_case("c") {
            "c"
        } else {
            "cpp"
        };
        let src_label = ctx.entry_file.to_string_lossy().replace('\\', "/");
        let Ok(src_text) = std::fs::read_to_string(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "esbmc",
                "cannot read source",
            );
        };

        let ac1 = scan_source(&src_text, lang, &src_label, ScanOptions::default()).unwrap();
        if !ac1.passed {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "esbmc",
                ac1.violations
                    .iter()
                    .map(|v| format!("{}:{} [{}] {}", v.file, v.line, v.rule_id, v.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }

        let sub = check_language_subset(&src_text, lang, &src_label).unwrap();
        if !sub.in_subset {
            let mut r = AdapterVerifyResult::blocked(
                AdapterStatus::SubsetRefused,
                "cellproof-subset-gate",
                AdapterVerifyResult::format_subset_findings(&sub.findings).join("\n"),
            );
            r.subset_findings = AdapterVerifyResult::format_subset_findings(&sub.findings);
            return r;
        }

        // Layer-2 preprocessor macro-smuggling audit (`clang -E`, skipping system header blocks)
        let cc = if lang == "cpp" { "clang++" } else { "clang" };
        let std_flag = if lang == "cpp" {
            "-std=c++17"
        } else {
            "-std=c11"
        };
        let pp = runner.run(
            &CommandSpec::new(cc, ["-E", std_flag, &ctx.entry_file.to_string_lossy()]),
            &ctx.limits,
        );
        if pp.status == RunStatus::Success {
            let mut user_lines = Vec::new();
            let mut in_sys = false;
            for line in pp.stdout.lines() {
                if line.starts_with("# ") {
                    let parts: Vec<&str> = line.split('"').collect();
                    if parts.len() >= 3 {
                        let hdr = parts[1];
                        let flags: Vec<&str> = parts[2].split_whitespace().collect();
                        in_sys = flags.contains(&"3") || hdr.starts_with("/usr/");
                    }
                    continue;
                }
                if !in_sys {
                    user_lines.push(line);
                }
            }
            let ac2 = audit_preprocessed_c_cpp(&user_lines.join("\n"), lang, &src_label).unwrap();
            if !ac2.passed {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::AntiCheatBlocked,
                    "clang-E+anticheat",
                    ac2.violations
                        .iter()
                        .map(|v| format!("[{}] {}", v.rule_id, v.message))
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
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

        let unwind_str = ctx.unwind.max(1).to_string();
        let entry_str = ctx.entry_file.to_string_lossy().into_owned();
        let mut args = vec![
            entry_str.clone(),
            String::from("--function"),
            ctx.function_name.clone(),
            String::from("--unwind"),
            unwind_str,
            String::from("--overflow-check"),
            String::from("--memory-leak-check"),
        ];
        if lang == "cpp" {
            args.push(String::from("--std"));
            args.push(String::from("c++17"));
        }

        let outcome = runner.run(&CommandSpec::new("esbmc", args.clone()), &ctx.limits);
        let combined = format!("{}\n{}", outcome.stdout, outcome.stderr)
            .trim()
            .to_string();
        match outcome.status {
            RunStatus::ToolUnavailable => {
                return AdapterVerifyResult::blocked(
                    AdapterStatus::ToolUnavailable,
                    "esbmc",
                    combined,
                );
            }
            RunStatus::Timeout => {
                return AdapterVerifyResult::blocked(AdapterStatus::Timeout, "esbmc", combined);
            }
            _ => {}
        }

        let mut argv_refs = vec!["esbmc"];
        argv_refs.extend(args.iter().map(String::as_str));
        let bmc_audit = audit_bmc_invocation(&argv_refs, &combined, &src_label);
        if outcome.status == RunStatus::Success
            && bmc_audit.passed
            && combined.contains("VERIFICATION SUCCESSFUL")
        {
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
                        obligation_id: format!("{}::bmc_safety", ctx.function_name),
                        solver: String::from("esbmc"),
                        status: String::from("Proved"),
                    },
                ],
                counterexamples: Vec::new(),
                subset_findings: Vec::new(),
                verifier_tool: String::from("esbmc"),
                verifier_version: String::from("esbmc"),
                artifact_path: None,
                artifact_sha256: None,
                raw_output: combined,
                weak_spec_warning: weak_warning,
            };
        }

        let cex = parse_esbmc_counterexample(&combined, &ctx.function_name, &src_label);
        AdapterVerifyResult {
            status: AdapterStatus::Counterexample,
            assurance_level: String::from("V0"),
            obligations: vec![ObligationRecord {
                detail: cex.property_violated.clone(),
                elapsed_ms: outcome.elapsed_ms,
                function: ctx.function_name.clone(),
                kind: String::from("contract"),
                obligation_id: format!("{}::bmc_safety", ctx.function_name),
                solver: String::from("esbmc"),
                status: String::from("Counterexample"),
            }],
            counterexamples: vec![cex],
            subset_findings: Vec::new(),
            verifier_tool: String::from("esbmc"),
            verifier_version: String::from("esbmc"),
            artifact_path: None,
            artifact_sha256: None,
            raw_output: combined,
            weak_spec_warning: weak_warning,
        }
    }
}
