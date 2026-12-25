// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Soundness-locked Pure TypeScript (`bigint` / `boolean` / `SafeInt53`) -> SMT-LIB2 Z3 adapter.
//!
//! Enforces `subsets::ts_pure` first (rejecting unconstrained IEEE-754 `number`, float literals,
//! `/` float division on `SafeInt53`, `NaN`, `any`, async/DOM effects), translates pure return
//! expressions (`if (...) { return ...; } return ...;`) and JSDoc `@requires`/`@ensures` into
//! SMT-LIB2, and checks `∀ params, requires => ensures(result := body)` via `z3 -in`.

use std::collections::BTreeMap;

use cellproof_core::anticheat::{scan_source, ScanOptions};
use cellproof_core::lexer::strip_ts_noncode;
use cellproof_core::receipt::ObligationRecord;
use cellproof_core::subsets::ts_pure::check_ts_pure_subset;
use cellproof_core::vacuity_ast::parse_predicate;

use crate::adapters::{
    AdapterStatus, AdapterVerifyResult, CounterexampleRecord, VerifierAdapter, VerifyRequestContext,
};
use crate::mutation_sanity::{check_weak_spec, WeakSpecVerdict};
use crate::runner::{CommandRunner, CommandSpec, RunStatus};
use crate::vacuity_smt::{
    build_param_declarations, check_non_vacuous_smt, expr_to_smtlib, parse_z3_model,
};

pub struct TsPureSmtAdapter;

/// Extract `@requires` and `@ensures` lines from JSDoc `/** ... */` blocks.
pub fn extract_jsdoc_contracts(ts_text: &str) -> (Vec<String>, Vec<String>) {
    let mut reqs = Vec::new();
    let mut enss = Vec::new();
    for raw in ts_text.lines() {
        let trimmed = raw.trim().trim_start_matches('*').trim();
        if let Some(r) = trimmed.strip_prefix("@requires ") {
            if !r.trim().is_empty() {
                reqs.push(r.trim().to_string());
            }
        } else if let Some(e) = trimmed.strip_prefix("@ensures ") {
            if !e.trim().is_empty() {
                enss.push(e.trim().to_string());
            }
        }
    }
    (reqs, enss)
}

/// Extract a pure expression SMT-LIB2 formula from a simple TS function body supporting:
///   `if (<cond>) { return <e1>; } return <e2>;` or `return <e>;`
fn translate_pure_ts_body_to_smt(
    ts_code: &str,
    fn_name: &str,
    params: &BTreeMap<String, String>,
) -> Result<String, String> {
    let marker = format!("function {fn_name}");
    let start = ts_code
        .find(&marker)
        .ok_or_else(|| format!("function '{fn_name}' not found in TS source"))?;
    let brace_open = ts_code[start..]
        .find('{')
        .ok_or("missing function body '{'")?
        + start;
    let mut depth = 1usize;
    let mut j = brace_open + 1;
    let bytes = ts_code.as_bytes();
    while j < bytes.len() && depth > 0 {
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        j += 1;
    }
    if depth != 0 {
        return Err(String::from("unterminated function body"));
    }
    let body = ts_code[brace_open + 1..j - 1].trim();
    translate_block_expr(body, params)
}

fn translate_block_expr(body: &str, params: &BTreeMap<String, String>) -> Result<String, String> {
    let trimmed = body.trim();
    if let Some(rest) = trimmed.strip_prefix("if") {
        let rest = rest.trim_start();
        if let Some(after_lp) = rest.strip_prefix('(') {
            let mut depth = 1usize;
            let mut cond_end = None;
            for (idx, ch) in after_lp.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            cond_end = Some(idx);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let ce = cond_end.ok_or("unterminated if condition")?;
            let cond_str = &after_lp[..ce];
            let after_cond = after_lp[ce + 1..].trim_start();
            let after_lb = after_cond
                .strip_prefix('{')
                .ok_or("expected '{' after if (...)")?;
            let mut bdepth = 1usize;
            let mut blk_end = None;
            for (idx, ch) in after_lb.char_indices() {
                match ch {
                    '{' => bdepth += 1,
                    '}' => {
                        bdepth -= 1;
                        if bdepth == 0 {
                            blk_end = Some(idx);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let be = blk_end.ok_or("unterminated if block")?;
            let then_body = &after_lb[..be];
            let else_part = after_lb[be + 1..].trim_start();
            let else_body = if let Some(after_else) = else_part.strip_prefix("else") {
                let ae = after_else.trim_start();
                if let Some(inner) = ae.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    inner
                } else {
                    ae
                }
            } else {
                else_part
            };
            let cond_smt = expr_to_smtlib(&parse_predicate(cond_str)?, params)?;
            let then_smt = translate_block_expr(then_body, params)?;
            let else_smt = translate_block_expr(else_body, params)?;
            return Ok(format!("(ite {cond_smt} {then_smt} {else_smt})"));
        }
    }
    if let Some(ret_expr) = trimmed.strip_prefix("return ") {
        let cleaned = ret_expr.trim().trim_end_matches(';').trim();
        let ast = parse_predicate(cleaned)?;
        return expr_to_smtlib(&ast, params);
    }
    Err(String::from(
        "ts_pure body must consist of pure `if (...) { return ...; } return ...;` expressions",
    ))
}

impl VerifierAdapter for TsPureSmtAdapter {
    fn name(&self) -> &'static str {
        "ts-pure-smt"
    }

    fn supports_language(&self, lang: &str) -> bool {
        matches!(lang.to_ascii_lowercase().as_str(), "typescript" | "ts")
    }

    fn verify(
        &self,
        runner: &dyn CommandRunner,
        ctx: &VerifyRequestContext,
    ) -> AdapterVerifyResult {
        let src_label = ctx.entry_file.to_string_lossy().replace('\\', "/");
        let Ok(ts_text) = std::fs::read_to_string(&ctx.entry_file) else {
            return AdapterVerifyResult::blocked(
                AdapterStatus::Failed,
                "ts-pure-smt",
                "cannot read TS source",
            );
        };

        let ac = scan_source(&ts_text, "typescript", &src_label, ScanOptions::default()).unwrap();
        if !ac.passed {
            return AdapterVerifyResult::blocked(
                AdapterStatus::AntiCheatBlocked,
                "ts-pure-smt",
                ac.violations
                    .iter()
                    .map(|v| format!("[{}] {}", v.rule_id, v.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }

        let sub = check_ts_pure_subset(&ts_text, &src_label);
        if !sub.in_subset {
            let mut r = AdapterVerifyResult::blocked(
                AdapterStatus::SubsetRefused,
                "cellproof-ts-pure-subset",
                AdapterVerifyResult::format_subset_findings(&sub.findings).join("\n"),
            );
            r.subset_findings = AdapterVerifyResult::format_subset_findings(&sub.findings);
            return r;
        }

        let (j_reqs, j_enss) = extract_jsdoc_contracts(&ts_text);
        let mut contract = ctx.contract.clone();
        if !j_reqs.is_empty()
            && (contract.requires_expr.trim().is_empty() || contract.requires_expr == "true")
        {
            contract.requires_expr = j_reqs.join(" && ");
        }
        if !j_enss.is_empty()
            && (contract.ensures_expr.trim().is_empty() || contract.ensures_expr == "true")
        {
            contract.ensures_expr = j_enss.join(" && ");
        }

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
        let mut weak_warning = vac.weak_spec_warning.clone();
        if let Ok(wv) = check_weak_spec(
            runner,
            &contract,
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

        let stripped = strip_ts_noncode(&ts_text, false);
        let body_smt =
            match translate_pure_ts_body_to_smt(&stripped, &ctx.function_name, &contract.params) {
                Ok(s) => s,
                Err(e) => {
                    return AdapterVerifyResult::blocked(
                        AdapterStatus::SubsetRefused,
                        "ts-pure-smt",
                        e,
                    )
                }
            };
        let decls = match build_param_declarations(&contract.params) {
            Ok(d) => d,
            Err(e) => return AdapterVerifyResult::blocked(AdapterStatus::Failed, "ts-pure-smt", e),
        };
        let req_smt = match parse_predicate(&contract.requires_expr)
            .and_then(|ast| expr_to_smtlib(&ast, &contract.params))
        {
            Ok(s) => s,
            Err(e) => return AdapterVerifyResult::blocked(AdapterStatus::Failed, "ts-pure-smt", e),
        };
        let mut vars_with_result = contract.params.clone();
        vars_with_result.insert(String::from("result"), ctx.return_type.clone());
        let ens_smt = match parse_predicate(&contract.ensures_expr)
            .and_then(|ast| expr_to_smtlib(&ast, &vars_with_result))
        {
            Ok(s) => s,
            Err(e) => return AdapterVerifyResult::blocked(AdapterStatus::Failed, "ts-pure-smt", e),
        };
        let ret_sort = if ctx.return_type.eq_ignore_ascii_case("bool")
            || ctx.return_type.eq_ignore_ascii_case("boolean")
        {
            "Bool"
        } else {
            "Int"
        };
        let script = format!(
            "(set-option :smt.random_seed {})\n(set-option :timeout 5000)\n{decls}(declare-const result {ret_sort})\n(assert (= result {body_smt}))\n(assert (and {req_smt} (not {ens_smt})))\n(check-sat)\n(get-model)\n",
            ctx.limits.smt_seed
        );
        let outcome = runner.run(
            &CommandSpec::new("z3", ["-in"]).with_stdin(script.into_bytes()),
            &ctx.limits,
        );
        let combined = format!("{}\n{}", outcome.stdout, outcome.stderr)
            .trim()
            .to_string();
        if outcome.status == RunStatus::ToolUnavailable {
            return AdapterVerifyResult::blocked(AdapterStatus::ToolUnavailable, "z3", combined);
        }
        let first_line = outcome.stdout.lines().next().unwrap_or("").trim();
        if first_line == "unsat" {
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
                        detail: String::from("Z3 proved pure bigint/boolean TS contract"),
                        elapsed_ms: outcome.elapsed_ms,
                        function: ctx.function_name.clone(),
                        kind: String::from("contract"),
                        obligation_id: format!("{}::ts_pure_smt", ctx.function_name),
                        solver: String::from("z3-smtlib2"),
                        status: String::from("Proved"),
                    },
                ],
                counterexamples: Vec::new(),
                subset_findings: Vec::new(),
                verifier_tool: String::from("ts-pure-smt+z3"),
                verifier_version: String::from("z3-smtlib2"),
                artifact_path: None,
                artifact_sha256: None,
                raw_output: combined,
                weak_spec_warning: weak_warning,
            };
        }

        let model = parse_z3_model(&outcome.stdout, &contract.params);
        let inputs: BTreeMap<String, String> = model
            .into_iter()
            .map(|(k, v)| (k, v.display_value()))
            .collect();
        AdapterVerifyResult {
            status: AdapterStatus::Counterexample,
            assurance_level: String::from("V0"),
            obligations: vec![ObligationRecord {
                detail: String::from("TS postcondition refuted by Z3"),
                elapsed_ms: outcome.elapsed_ms,
                function: ctx.function_name.clone(),
                kind: String::from("contract"),
                obligation_id: format!("{}::ts_pure_smt", ctx.function_name),
                solver: String::from("z3-smtlib2"),
                status: String::from("Counterexample"),
            }],
            counterexamples: vec![CounterexampleRecord {
                function: ctx.function_name.clone(),
                file: src_label,
                line: 1,
                property_violated: format!("ensures `{}` violated", contract.ensures_expr),
                inputs,
                trace_summary: combined.clone(),
            }],
            subset_findings: Vec::new(),
            verifier_tool: String::from("ts-pure-smt+z3"),
            verifier_version: String::from("z3-smtlib2"),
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
    use crate::runner::{MockRunner, RunOutcome, RunnerLimits};
    use cellproof_core::vacuity_ast::ContractSpec;

    #[test]
    fn ts_pure_smt_proves_valid_bigint_clamp_and_refutes_float_number() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("clamp.ts");
        std::fs::write(
            &good,
            "/** @requires x >= 0 && cap >= 0\n * @ensures result <= cap && result >= 0\n */\nexport function clamp(x: bigint, cap: bigint): bigint {\n  if (x > cap) { return cap; }\n  return x;\n}\n",
        )
        .unwrap();

        let mut params = BTreeMap::new();
        params.insert(String::from("x"), String::from("bigint"));
        params.insert(String::from("cap"), String::from("bigint"));
        let ctx = VerifyRequestContext {
            language: String::from("typescript"),
            entry_file: good,
            function_name: String::from("clamp"),
            contract: ContractSpec {
                function: String::from("clamp"),
                params: params.clone(),
                requires_expr: String::from("x >= 0 && cap >= 0"),
                ensures_expr: String::from("result <= cap && result >= 0"),
            },
            return_type: String::from("bigint"),
            strict_spec: false,
            unwind: 16,
            lean_model_path: None,
            theorem_name: None,
            v4_spec_path: None,
            v4_spec_sha256: None,
            v4_proof_path: None,
            x86_lean_pkg_dir: None,
            limits: RunnerLimits::default(),
        };
        let mock = MockRunner::new(
            ["z3"],
            vec![
                // 1. vacuity sat
                RunOutcome {
                    status: RunStatus::Success,
                    stdout: String::from(
                        "sat\n(model (define-fun x () Int 1) (define-fun cap () Int 2))\n",
                    ),
                    stderr: String::new(),
                    elapsed_ms: 1,
                },
                // 2..4. weak-spec checks (0, 1, -1 -> sat)
                RunOutcome {
                    status: RunStatus::Success,
                    stdout: String::from("sat\n"),
                    stderr: String::new(),
                    elapsed_ms: 1,
                },
                RunOutcome {
                    status: RunStatus::Success,
                    stdout: String::from("sat\n"),
                    stderr: String::new(),
                    elapsed_ms: 1,
                },
                RunOutcome {
                    status: RunStatus::Success,
                    stdout: String::from("sat\n"),
                    stderr: String::new(),
                    elapsed_ms: 1,
                },
                // 5. main proof -> unsat!
                RunOutcome {
                    status: RunStatus::Success,
                    stdout: String::from("unsat\n"),
                    stderr: String::new(),
                    elapsed_ms: 2,
                },
            ],
        );
        let res = TsPureSmtAdapter.verify(&mock, &ctx);
        assert_eq!(res.status, AdapterStatus::Proved);
        assert_eq!(res.assurance_level, "V2");

        // Unconstrained IEEE-754 `number` must be refused at subset gate before Z3
        let bad = tmp.path().join("bad.ts");
        std::fs::write(
            &bad,
            "export function f(x: number): number { return x / 2.0; }\n",
        )
        .unwrap();
        let mut bad_ctx = ctx;
        bad_ctx.entry_file = bad;
        bad_ctx.function_name = String::from("f");
        let r_bad = TsPureSmtAdapter.verify(&mock, &bad_ctx);
        assert_eq!(r_bad.status, AdapterStatus::SubsetRefused);
    }
}
