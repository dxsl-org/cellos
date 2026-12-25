// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Pure-Rust SMT-LIB2 translator and `z3 -in` subprocess non-vacuity verifier (0 C/C++ FFI).
//!
//! Falls back seamlessly to `cellproof_core::vacuity_ast` when `z3` is unavailable or when a
//! predicate uses string/bitwise constructs outside integer/boolean SMT-LIB2.

use std::collections::BTreeMap;

use cellproof_core::vacuity_ast::{
    check_contract_non_vacuous, parse_predicate, type_bounds, BinaryOp, ContractSpec, Expr,
    UnaryOp, VacuityResult, Val,
};

use crate::runner::{CommandRunner, CommandSpec, RunStatus, RunnerLimits};

pub fn expr_to_smtlib(
    expr: &Expr,
    known_vars: &BTreeMap<String, String>,
) -> Result<String, String> {
    match expr {
        Expr::Int(v) => {
            if *v < 0 {
                Ok(format!("(- {})", v.unsigned_abs()))
            } else {
                Ok(format!("{v}"))
            }
        }
        Expr::Bool(b) => Ok(String::from(if *b { "true" } else { "false" })),
        Expr::Str(_) => Err(String::from("string literals delegate to AST engine")),
        Expr::Var(name) => {
            if !known_vars.contains_key(name) {
                return Err(format!("unknown SMT variable '{name}'"));
            }
            Ok(name.clone())
        }
        Expr::Unary(op, inner) => {
            let s = expr_to_smtlib(inner, known_vars)?;
            match op {
                UnaryOp::Not => Ok(format!("(not {s})")),
                UnaryOp::Neg => Ok(format!("(- {s})")),
                UnaryOp::BitNot => Err(String::from("bitwise ~ delegates to AST engine")),
            }
        }
        Expr::Binary(op, l, r) => {
            let ls = expr_to_smtlib(l, known_vars)?;
            let rs = expr_to_smtlib(r, known_vars)?;
            let sym = match op {
                BinaryOp::Implies => "=>",
                BinaryOp::Or => "or",
                BinaryOp::And => "and",
                BinaryOp::Eq => "=",
                BinaryOp::Ne => return Ok(format!("(not (= {ls} {rs}))")),
                BinaryOp::Lt => "<",
                BinaryOp::Le => "<=",
                BinaryOp::Gt => ">",
                BinaryOp::Ge => ">=",
                BinaryOp::Add => "+",
                BinaryOp::Sub => "-",
                BinaryOp::Mul => "*",
                BinaryOp::Div => "div",
                BinaryOp::Mod => "mod",
                BinaryOp::BitAnd
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Shl
                | BinaryOp::Shr => {
                    return Err(String::from("bitwise ops delegate to AST engine"));
                }
            };
            Ok(format!("({sym} {ls} {rs})"))
        }
        Expr::Call(name, args) => match name.as_str() {
            "abs" if args.len() == 1 => {
                let a = expr_to_smtlib(&args[0], known_vars)?;
                Ok(format!("(ite (< {a} 0) (- {a}) {a})"))
            }
            "min" if args.len() == 2 => {
                let a = expr_to_smtlib(&args[0], known_vars)?;
                let b = expr_to_smtlib(&args[1], known_vars)?;
                Ok(format!("(ite (<= {a} {b}) {a} {b})"))
            }
            "max" if args.len() == 2 => {
                let a = expr_to_smtlib(&args[0], known_vars)?;
                let b = expr_to_smtlib(&args[1], known_vars)?;
                Ok(format!("(ite (>= {a} {b}) {a} {b})"))
            }
            _ => Err(format!("call '{name}' delegates to AST engine")),
        },
    }
}

pub fn build_param_declarations(params: &BTreeMap<String, String>) -> Result<String, String> {
    let mut script = String::new();
    for (name, ty) in params {
        let lower = ty.trim().to_ascii_lowercase();
        if lower == "bool" || lower == "boolean" {
            script.push_str(&format!("(declare-const {name} Bool)\n"));
        } else if let Some((lo, hi)) = type_bounds(&lower) {
            script.push_str(&format!("(declare-const {name} Int)\n"));
            let lo_s = if lo < 0 {
                format!("(- {})", lo.unsigned_abs())
            } else {
                format!("{lo}")
            };
            script.push_str(&format!(
                "(assert (and (>= {name} {lo_s}) (<= {name} {hi})))\n"
            ));
        } else {
            return Err(format!("type '{ty}' delegates to AST engine"));
        }
    }
    Ok(script)
}

/// Parse `(get-value (x y ...))` or `(define-fun name () Type val)` lines from Z3 output.
pub fn parse_z3_model(output: &str, params: &BTreeMap<String, String>) -> BTreeMap<String, Val> {
    let mut witness = BTreeMap::new();
    for (name, ty) in params {
        let needle = format!("(define-fun {name} ()");
        if let Some(pos) = output.find(&needle) {
            let after = &output[pos + needle.len()..];
            if let Some(close) = after.find(')') {
                let rest = &after[..close];
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if let Some(&last) = tokens.last() {
                    let lower_ty = ty.trim().to_ascii_lowercase();
                    if lower_ty == "bool" || lower_ty == "boolean" {
                        if last == "true" {
                            witness.insert(name.clone(), Val::Bool(true));
                        } else if last == "false" {
                            witness.insert(name.clone(), Val::Bool(false));
                        }
                    } else if let Ok(v) = last.parse::<i128>() {
                        witness.insert(name.clone(), Val::Int(v));
                    }
                }
            }
        }
        // Also handle negative integer form `(define-fun x () Int (- 5))`
        if !witness.contains_key(name) {
            let neg_needle = format!("(define-fun {name} () Int");
            if let Some(pos) = output.find(&neg_needle) {
                let after = &output[pos + neg_needle.len()..];
                if let Some(m) = after.find("(- ") {
                    let num_start = m + 3;
                    if let Some(end) = after[num_start..].find(')') {
                        if let Ok(v) = after[num_start..num_start + end].trim().parse::<i128>() {
                            witness.insert(name.clone(), Val::Int(-v));
                        }
                    }
                }
            }
        }
    }
    witness
}

/// Verify non-vacuity (`exists params, requires(params)`) via SMT-LIB2 over `z3 -in`,
/// automatically falling back to `cellproof_core::vacuity_ast` when `z3` is unavailable.
pub fn check_non_vacuous_smt(
    runner: &dyn CommandRunner,
    spec: &ContractSpec,
    limits: &RunnerLimits,
) -> Result<VacuityResult, String> {
    let req_ast = parse_predicate(&spec.requires_expr)?;
    let Ok(decls) = build_param_declarations(&spec.params) else {
        return check_contract_non_vacuous(spec);
    };
    let Ok(req_smt) = expr_to_smtlib(&req_ast, &spec.params) else {
        return check_contract_non_vacuous(spec);
    };

    let mut script = String::new();
    script.push_str(&format!(
        "(set-option :smt.random_seed {})\n",
        limits.smt_seed
    ));
    script.push_str("(set-option :timeout 5000)\n");
    script.push_str(&decls);
    script.push_str(&format!("(assert {req_smt})\n(check-sat)\n(get-model)\n"));

    let cmd = CommandSpec::new("z3", ["-in"]).with_stdin(script.into_bytes());
    let outcome = runner.run(&cmd, limits);
    if outcome.status == RunStatus::ToolUnavailable {
        return check_contract_non_vacuous(spec);
    }

    let first_line = outcome.stdout.lines().next().unwrap_or("").trim();
    if first_line == "sat" {
        let witness = parse_z3_model(&outcome.stdout, &spec.params);
        let weak = if !witness.is_empty() {
            cellproof_core::vacuity_ast::check_weak_spec_ast(
                &spec.ensures_expr,
                std::slice::from_ref(&witness),
            )
        } else {
            None
        };
        return Ok(VacuityResult {
            function: spec.function.clone(),
            satisfiable: true,
            witness: Some(witness),
            engine: String::from("z3-smtlib2"),
            reason: String::from("SAT witness found by Z3 over SMT-LIB2"),
            weak_spec_warning: weak,
        });
    }
    if first_line == "unsat" {
        return Ok(VacuityResult {
            function: spec.function.clone(),
            satisfiable: false,
            witness: None,
            engine: String::from("z3-smtlib2"),
            reason: String::from("precondition proven UNSAT (vacuous specification)"),
            weak_spec_warning: None,
        });
    }

    check_contract_non_vacuous(spec)
}

/// Generate up to `max_examples` distinct concrete boundary witnesses for human spec review
/// (`cellproof explain-spec`).
pub fn explain_spec_witnesses(
    runner: &dyn CommandRunner,
    spec: &ContractSpec,
    max_examples: usize,
    limits: &RunnerLimits,
) -> Result<Vec<BTreeMap<String, Val>>, String> {
    let mut results = Vec::new();
    let req_ast = parse_predicate(&spec.requires_expr)?;
    if let (Ok(decls), Ok(req_smt)) = (
        build_param_declarations(&spec.params),
        expr_to_smtlib(&req_ast, &spec.params),
    ) {
        let mut blocking_clauses: Vec<String> = Vec::new();
        for _ in 0..max_examples.max(1) {
            let mut script = String::new();
            script.push_str(&format!(
                "(set-option :smt.random_seed {})\n",
                limits.smt_seed
            ));
            script.push_str("(set-option :timeout 5000)\n");
            script.push_str(&decls);
            script.push_str(&format!("(assert {req_smt})\n"));
            for block in &blocking_clauses {
                script.push_str(block);
            }
            script.push_str("(check-sat)\n(get-model)\n");
            let outcome = runner.run(
                &CommandSpec::new("z3", ["-in"]).with_stdin(script.into_bytes()),
                limits,
            );
            if outcome.status == RunStatus::ToolUnavailable {
                break;
            }
            if outcome.stdout.lines().next().unwrap_or("").trim() != "sat" {
                break;
            }
            let model = parse_z3_model(&outcome.stdout, &spec.params);
            if model.is_empty() {
                break;
            }
            let mut eqs = Vec::new();
            for (k, v) in &model {
                let lit = match v {
                    Val::Int(i) if *i < 0 => format!("(- {})", i.unsigned_abs()),
                    Val::Int(i) => format!("{i}"),
                    Val::Bool(b) => String::from(if *b { "true" } else { "false" }),
                    Val::Str(_) => continue,
                };
                eqs.push(format!("(= {k} {lit})"));
            }
            if !eqs.is_empty() {
                blocking_clauses.push(format!("(assert (not (and {})))\n", eqs.join(" ")));
            }
            results.push(model);
        }
    }

    if results.len() < max_examples {
        // Supplement with deterministic AST boundary witnesses
        let ast_res = check_contract_non_vacuous(spec)?;
        if let Some(w) = ast_res.witness {
            if !results.contains(&w) {
                results.push(w);
            }
        }
        // Try nudging integer params +1 to obtain a distinct second witness when valid
        if results.len() < max_examples && !results.is_empty() {
            let base = results[0].clone();
            for (k, v) in &base {
                if let Val::Int(i) = v {
                    for delta in [1i128, 2, -1, 10] {
                        let cand = i.saturating_add(delta);
                        if let Some((lo, hi)) = spec.params.get(k).and_then(|t| type_bounds(t)) {
                            if cand < lo || cand > hi {
                                continue;
                            }
                        }
                        let mut next_env = base.clone();
                        next_env.insert(k.clone(), Val::Int(cand));
                        if matches!(
                            cellproof_core::vacuity_ast::eval_expr(&req_ast, &next_env),
                            Ok(Val::Bool(true))
                        ) && !results.contains(&next_env)
                        {
                            results.push(next_env);
                            if results.len() >= max_examples {
                                return Ok(results);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(results)
}
