// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `cellproof explain-spec`: generates concrete positive & boundary input witnesses from a
//! `.spec.toml` contract so human reviewers can sanity-check the specification before signing.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use cellproof_core::vacuity_ast::ContractSpec;
use cellproof_engine::mutation_sanity::{check_weak_spec, WeakSpecVerdict};
use cellproof_engine::runner::local::LocalSandboxedRunner;
use cellproof_engine::runner::{CommandRunner, RunnerLimits};
use cellproof_engine::vacuity_smt::explain_spec_witnesses;
use serde::Serialize;

use crate::cmd_verify::load_spec_toml;

#[derive(Serialize)]
pub struct ExplainSpecDto {
    pub function: String,
    pub requires: String,
    pub ensures: String,
    pub weak_spec_verdict: String,
    pub witnesses: Vec<BTreeMap<String, String>>,
}

pub fn explain_spec_with_runner(
    runner: &dyn CommandRunner,
    spec_path: &Path,
    count: usize,
) -> Result<ExplainSpecDto, String> {
    let doc = load_spec_toml(spec_path)?;
    let fn_name = doc
        .function
        .or(doc.target)
        .unwrap_or_else(|| String::from("target"));
    let contract = ContractSpec {
        function: fn_name.clone(),
        params: doc.params,
        requires_expr: doc.requires.clone(),
        ensures_expr: doc.ensures.clone(),
    };
    let limits = RunnerLimits::default();
    let raw_witnesses = explain_spec_witnesses(runner, &contract, count.max(2), &limits)?;
    let witnesses = raw_witnesses
        .into_iter()
        .map(|w| w.into_iter().map(|(k, v)| (k, v.display_value())).collect())
        .collect();
    let weak = match check_weak_spec(runner, &contract, &doc.return_type, false, &limits)? {
        WeakSpecVerdict::Strong => String::from("Strong"),
        WeakSpecVerdict::WeakSpecWarning { detail, .. } => format!("WeakSpecWarning: {detail}"),
        WeakSpecVerdict::WeakSpecRefused { detail, .. } => format!("WeakSpecRefused: {detail}"),
    };
    Ok(ExplainSpecDto {
        function: fn_name,
        requires: doc.requires,
        ensures: doc.ensures,
        weak_spec_verdict: weak,
        witnesses,
    })
}

pub fn run_explain(spec_path: &Path, count: usize, as_json: bool) -> ExitCode {
    let runner = LocalSandboxedRunner::new();
    match explain_spec_with_runner(&runner, spec_path, count) {
        Ok(dto) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&dto).unwrap());
            } else {
                println!(
                    "Spec `{}`:\n  requires: {}\n  ensures:  {}\n  strength: {}",
                    dto.function, dto.requires, dto.ensures, dto.weak_spec_verdict
                );
                for (idx, w) in dto.witnesses.iter().enumerate() {
                    println!("  witness #{}: {:?}", idx + 1, w);
                }
            }
            if dto.witnesses.is_empty() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("cellproof explain-spec: {e}");
            ExitCode::from(1)
        }
    }
}
