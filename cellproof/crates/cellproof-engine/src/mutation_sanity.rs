// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `WeakSpec` Mutation Sanity Gate: detects tautological or trivially satisfiable postconditions
//! (e.g. `ensures true`, or `ensures result >= 0` for unsigned `result: u64`) by testing whether
//! any trivial constant return value satisfies `∀x, requires(x) => ensures(x, const)`.

use std::collections::BTreeMap;

use cellproof_core::vacuity_ast::{
    check_contract_non_vacuous, parse_predicate, ContractSpec, Expr, Val,
};

use crate::runner::{CommandRunner, CommandSpec, RunStatus, RunnerLimits};
use crate::vacuity_smt::{build_param_declarations, expr_to_smtlib};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeakSpecVerdict {
    Strong,
    WeakSpecWarning {
        trivial_constant: String,
        detail: String,
    },
    WeakSpecRefused {
        trivial_constant: String,
        detail: String,
    },
}

fn substitute_result(expr: &Expr, replacement: &Expr) -> Expr {
    match expr {
        Expr::Var(name) if name == "result" => replacement.clone(),
        Expr::Unary(op, inner) => Expr::Unary(*op, Box::new(substitute_result(inner, replacement))),
        Expr::Binary(op, l, r) => Expr::Binary(
            *op,
            Box::new(substitute_result(l, replacement)),
            Box::new(substitute_result(r, replacement)),
        ),
        Expr::Call(name, args) => Expr::Call(
            name.clone(),
            args.iter()
                .map(|a| substitute_result(a, replacement))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Check whether `spec.ensures_expr` is trivially satisfied by a constant output (`0`, `1`, `-1`,
/// `false`, `true`) for ALL valid inputs satisfying `spec.requires_expr`.
pub fn check_weak_spec(
    runner: &dyn CommandRunner,
    spec: &ContractSpec,
    return_type: &str,
    strict_spec: bool,
    limits: &RunnerLimits,
) -> Result<WeakSpecVerdict, String> {
    let trimmed = spec.ensures_expr.trim();
    if trimmed.is_empty() || matches!(trimmed, "true" | "True") {
        let detail = String::from("ensures clause is trivially true");
        return Ok(if strict_spec {
            WeakSpecVerdict::WeakSpecRefused {
                trivial_constant: String::from("*"),
                detail,
            }
        } else {
            WeakSpecVerdict::WeakSpecWarning {
                trivial_constant: String::from("*"),
                detail,
            }
        });
    }

    let req_ast = parse_predicate(&spec.requires_expr)?;
    let ens_ast = parse_predicate(trimmed)?;

    let ret_lower = return_type.trim().to_ascii_lowercase();
    let candidates: Vec<(String, Expr)> = if ret_lower == "bool" || ret_lower == "boolean" {
        vec![
            (String::from("false"), Expr::Bool(false)),
            (String::from("true"), Expr::Bool(true)),
        ]
    } else if matches!(
        ret_lower.as_str(),
        "u8" | "u16" | "u32" | "u64" | "usize" | "nat"
    ) {
        vec![
            (String::from("0"), Expr::Int(0)),
            (String::from("1"), Expr::Int(1)),
        ]
    } else {
        vec![
            (String::from("0"), Expr::Int(0)),
            (String::from("1"), Expr::Int(1)),
            (String::from("-1"), Expr::Int(-1)),
        ]
    };

    // Try Z3 SMT-LIB2 universal check: `requires(x) && !ensures(x, const)` is UNSAT
    if let (Ok(decls), Ok(req_smt)) = (
        build_param_declarations(&spec.params),
        expr_to_smtlib(&req_ast, &spec.params),
    ) {
        let mut z3_usable = true;
        for (label, c_expr) in &candidates {
            let sub = substitute_result(&ens_ast, c_expr);
            let Ok(ens_smt) = expr_to_smtlib(&sub, &spec.params) else {
                z3_usable = false;
                break;
            };
            let mut script = String::new();
            script.push_str(&format!(
                "(set-option :smt.random_seed {})\n",
                limits.smt_seed
            ));
            script.push_str("(set-option :timeout 5000)\n");
            script.push_str(&decls);
            script.push_str(&format!(
                "(assert (and {req_smt} (not {ens_smt})))\n(check-sat)\n"
            ));
            let outcome = runner.run(
                &CommandSpec::new("z3", ["-in"]).with_stdin(script.into_bytes()),
                limits,
            );
            if outcome.status == RunStatus::ToolUnavailable {
                z3_usable = false;
                break;
            }
            let verdict = outcome.stdout.lines().next().unwrap_or("").trim();
            if verdict == "unsat" {
                let detail = format!(
                    "trivial constant result={label} satisfies `requires => ensures` universally"
                );
                return Ok(if strict_spec {
                    WeakSpecVerdict::WeakSpecRefused {
                        trivial_constant: label.clone(),
                        detail,
                    }
                } else {
                    WeakSpecVerdict::WeakSpecWarning {
                        trivial_constant: label.clone(),
                        detail,
                    }
                });
            }
        }
        if z3_usable {
            return Ok(WeakSpecVerdict::Strong);
        }
    }

    // Fallback: AST boundary witness sampling
    let vac = check_contract_non_vacuous(spec)?;
    if let Some(msg) = vac.weak_spec_warning {
        let trivial_constant = String::from("const");
        return Ok(if strict_spec {
            WeakSpecVerdict::WeakSpecRefused {
                trivial_constant,
                detail: msg,
            }
        } else {
            WeakSpecVerdict::WeakSpecWarning {
                trivial_constant,
                detail: msg,
            }
        });
    }

    let _ = BTreeMap::<String, Val>::new();
    Ok(WeakSpecVerdict::Strong)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{MockRunner, RunOutcome};

    #[test]
    fn mutation_sanity_catches_weak_specs_and_allows_strong_specs() {
        let mut params = BTreeMap::new();
        params.insert(String::from("a"), String::from("u64"));
        params.insert(String::from("b"), String::from("u64"));

        // 1. Trivial `ensures true` refused under strict_spec
        let trivial = ContractSpec {
            function: String::from("f"),
            params: params.clone(),
            requires_expr: String::from("a <= 10"),
            ensures_expr: String::from("true"),
        };
        let empty_mock = MockRunner::new(Vec::<String>::new(), vec![]);
        assert!(matches!(
            check_weak_spec(&empty_mock, &trivial, "u64", true, &RunnerLimits::default()).unwrap(),
            WeakSpecVerdict::WeakSpecRefused { .. }
        ));

        // 2. Weak `result >= 0` on u64 caught via Z3 UNSAT
        let weak_u64 = ContractSpec {
            function: String::from("f"),
            params: params.clone(),
            requires_expr: String::from("a <= 10 && b <= 10"),
            ensures_expr: String::from("result >= 0"),
        };
        let z3_unsat = MockRunner::new(
            ["z3"],
            vec![RunOutcome {
                status: RunStatus::Success,
                stdout: String::from("unsat\n"),
                stderr: String::new(),
                elapsed_ms: 1,
            }],
        );
        assert!(matches!(
            check_weak_spec(&z3_unsat, &weak_u64, "u64", true, &RunnerLimits::default()).unwrap(),
            WeakSpecVerdict::WeakSpecRefused { .. }
        ));

        // 3. Strong `result == a + b` passes (both 0 and 1 have counterexamples -> sat)
        let strong = ContractSpec {
            function: String::from("add"),
            params,
            requires_expr: String::from("a <= 10 && b <= 10"),
            ensures_expr: String::from("result == a + b"),
        };
        let z3_sat = MockRunner::new(
            ["z3"],
            vec![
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
            ],
        );
        assert_eq!(
            check_weak_spec(&z3_sat, &strong, "u64", true, &RunnerLimits::default()).unwrap(),
            WeakSpecVerdict::Strong
        );
    }
}
