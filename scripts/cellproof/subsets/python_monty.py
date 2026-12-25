"""Verifiable Subset Gate for Strict Typed Monty-Python (`cells/runtimes/python`)."""

from __future__ import annotations

import ast

from . import OutOfSubsetFinding, SubsetReport

_FORBIDDEN_CALLS = frozenset(
    {"eval", "exec", "compile", "__import__", "getattr", "setattr", "delattr", "globals", "locals"}
)


def check_python_monty_subset(text: str, file_label: str = "<python>") -> SubsetReport:
    findings: list[OutOfSubsetFinding] = []
    try:
        tree = ast.parse(text, filename=file_label)
    except SyntaxError as exc:
        ln = exc.lineno or 1
        return SubsetReport(
            language="python",
            in_subset=False,
            findings=(
                OutOfSubsetFinding(
                    "PY_SYNTAX_ERROR",
                    file_label,
                    ln,
                    ln,
                    f"Python syntax error: {exc.msg}",
                    "Fix syntax before running verification.",
                ),
            ),
        )

    for node in ast.walk(tree):
        if isinstance(node, ast.AsyncFunctionDef):
            end_ln = getattr(node, "end_lineno", node.lineno) or node.lineno
            findings.append(
                OutOfSubsetFinding(
                    "PY_ASYNC_COROUTINE",
                    file_label,
                    node.lineno,
                    end_ln,
                    f"async function '{node.name}' is outside synchronous Monty verifiable subset",
                    "Write pure deterministic functions or verify state machine manually in Lean 4.",
                )
            )
        elif isinstance(node, ast.FunctionDef):
            end_ln = getattr(node, "end_lineno", node.lineno) or node.lineno
            if node.args.vararg is not None or node.args.kwarg is not None:
                findings.append(
                    OutOfSubsetFinding(
                        "PY_UNTYPED_VARARGS",
                        file_label,
                        node.lineno,
                        end_ln,
                        f"function '{node.name}' uses *args/**kwargs dynamic arity",
                        "Declare explicit typed parameters.",
                    )
                )
            all_args = [*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs]
            for arg in all_args:
                if arg.arg in ("self", "cls"):
                    continue
                if arg.annotation is None:
                    findings.append(
                        OutOfSubsetFinding(
                            "PY_MISSING_PARAM_TYPE",
                            file_label,
                            arg.lineno,
                            arg.lineno,
                            f"parameter '{arg.arg}' in '{node.name}' lacks type annotation",
                            "Annotate every parameter (e.g. `x: int`) so Z3/CrossHair can build symbolic domains.",
                        )
                    )
            if node.returns is None:
                findings.append(
                    OutOfSubsetFinding(
                        "PY_MISSING_RETURN_TYPE",
                        file_label,
                        node.lineno,
                        node.lineno,
                        f"function '{node.name}' lacks return type annotation",
                        "Add explicit `-> ReturnType` annotation.",
                    )
                )
        elif isinstance(node, (ast.Global, ast.Nonlocal)):
            ln = node.lineno
            findings.append(
                OutOfSubsetFinding(
                    "PY_MUTABLE_GLOBAL",
                    file_label,
                    ln,
                    ln,
                    "global/nonlocal state mutation breaks modular functional verification",
                    "Pass state explicitly via typed arguments and return values.",
                )
            )
        elif isinstance(node, (ast.Yield, ast.YieldFrom)):
            ln = node.lineno
            findings.append(
                OutOfSubsetFinding(
                    "PY_GENERATOR_YIELD",
                    file_label,
                    ln,
                    ln,
                    "lazy generator yield is outside Monty auto-verifiable subset",
                    "Return an explicit bounded list/tuple.",
                )
            )
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
            if node.func.id in _FORBIDDEN_CALLS:
                ln = node.lineno
                findings.append(
                    OutOfSubsetFinding(
                        "PY_DYNAMIC_BUILTIN",
                        file_label,
                        ln,
                        ln,
                        f"dynamic builtin '{node.func.id}()' cannot be statically verified",
                        "Replace dynamic dispatch with explicit match/if branches.",
                    )
                )

    findings.sort(key=lambda f: (f.line_start, f.rule_id))
    return SubsetReport(language="python", in_subset=(len(findings) == 0), findings=tuple(findings))
