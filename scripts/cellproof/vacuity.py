"""Non-Vacuity (`witness_sat`) checker preventing `requires false => ensures anything` traps.

Evaluates structured contract preconditions (`ContractSpec`) over typed domains (`bool`, `u8`,
`u16`, `u32`, `u64`, `usize`, `i32`, `i64`, `int`, `str`) using Z3 SMT when available and a
deterministic AST-safe bounded/boundary search engine that requires zero external packages.
"""

from __future__ import annotations

import ast
from dataclasses import dataclass
import itertools
from typing import Any


@dataclass(frozen=True)
class ContractSpec:
    function: str
    params: dict[str, str]  # param_name -> type_name ("usize", "u32", "i64", "bool", "str", ...)
    requires_expr: str      # Python/C/Rust boolean predicate normalized to safe AST expression
    ensures_expr: str = "True"


@dataclass(frozen=True)
class VacuityResult:
    function: str
    satisfiable: bool
    witness: dict[str, Any] | None
    engine: str
    reason: str


_UNSIGNED_BOUNDS: dict[str, tuple[int, int]] = {
    "u8": (0, (1 << 8) - 1),
    "u16": (0, (1 << 16) - 1),
    "u32": (0, (1 << 32) - 1),
    "u64": (0, (1 << 64) - 1),
    "usize": (0, (1 << 64) - 1),
    "nat": (0, (1 << 64) - 1),
}
_SIGNED_BOUNDS: dict[str, tuple[int, int]] = {
    "i8": (-(1 << 7), (1 << 7) - 1),
    "i16": (-(1 << 15), (1 << 15) - 1),
    "i32": (-(1 << 31), (1 << 31) - 1),
    "i64": (-(1 << 63), (1 << 63) - 1),
    "isize": (-(1 << 63), (1 << 63) - 1),
    "int": (-(1 << 63), (1 << 63) - 1),
}

_ALLOWED_AST_NODES = (
    ast.Expression,
    ast.BoolOp,
    ast.BinOp,
    ast.UnaryOp,
    ast.Compare,
    ast.Call,
    ast.Constant,
    ast.Name,
    ast.Load,
    ast.And,
    ast.Or,
    ast.Not,
    ast.Invert,
    ast.UAdd,
    ast.USub,
    ast.Add,
    ast.Sub,
    ast.Mult,
    ast.FloorDiv,
    ast.Mod,
    ast.BitAnd,
    ast.BitOr,
    ast.BitXor,
    ast.LShift,
    ast.RShift,
    ast.Eq,
    ast.NotEq,
    ast.Lt,
    ast.LtE,
    ast.Gt,
    ast.GtE,
)


def normalize_predicate_syntax(expr: str) -> str:
    """Normalize common Rust/C/Lean boolean operators (`&&`, `||`, `!`, `true`/`false`) to AST."""
    s = expr.strip()
    if not s:
        return "True"
    # Replace && and || outside strings; convert standalone true/false and `!x` (preserving `!=`)
    s = s.replace("&&", " and ").replace("||", " or ")
    out: list[str] = []
    i, n = 0, len(s)
    while i < n:
        if s[i] == "!" and (i + 1 >= n or s[i + 1] != "="):
            out.append(" not ")
            i += 1
        else:
            out.append(s[i])
            i += 1
    normalized = "".join(out)
    tree = ast.parse(normalized, mode="eval")

    class _BoolLiteralFixer(ast.NodeTransformer):
        def visit_Name(self, node: ast.Name) -> ast.AST:
            if node.id == "true":
                return ast.Constant(value=True)
            if node.id == "false":
                return ast.Constant(value=False)
            return node

    fixed = ast.fix_missing_locations(_BoolLiteralFixer().visit(tree))
    for sub in ast.walk(fixed):
        if isinstance(sub, ast.Call):
            if not isinstance(sub.func, ast.Name) or sub.func.id not in ("len", "abs", "min", "max"):
                raise ValueError(f"disallowed call in contract predicate: {ast.dump(sub.func)}")
        elif not isinstance(sub, _ALLOWED_AST_NODES):
            raise ValueError(f"disallowed AST node in contract predicate: {type(sub).__name__}")
    return ast.unparse(fixed)


def _extract_integer_constants(tree: ast.AST) -> set[int]:
    consts: set[int] = {0, 1, 2, 8, 16, 32, 64, 192, 255, 256, 4096}
    for node in ast.walk(tree):
        if isinstance(node, ast.Constant) and isinstance(node.value, int) and not isinstance(node.value, bool):
            v = int(node.value)
            consts.update({v - 1, v, v + 1})
        elif (
            isinstance(node, ast.UnaryOp)
            and isinstance(node.op, ast.USub)
            and isinstance(node.operand, ast.Constant)
            and isinstance(node.operand.value, int)
        ):
            v = -int(node.operand.value)
            consts.update({v - 1, v, v + 1})
    return consts


def _candidate_domain(type_name: str, int_consts: set[int]) -> list[Any]:
    t = type_name.lower().strip()
    if t == "bool":
        return [False, True]
    if t in ("str", "&str", "string"):
        return [
            "",
            "a",
            "/data/hypha",
            "/data/hypha/src/main.rs",
            "/bin/cellbox",
        ]
    if t in _UNSIGNED_BOUNDS:
        lo, hi = _UNSIGNED_BOUNDS[t]
        vals = sorted(v for v in int_consts if lo <= v <= hi)
        return vals[:24] if vals else [0, 1]
    if t in _SIGNED_BOUNDS:
        lo, hi = _SIGNED_BOUNDS[t]
        base = int_consts | {-1, -2, -10}
        vals = sorted(v for v in base if lo <= v <= hi)
        return vals[:28] if vals else [-1, 0, 1]
    raise ValueError(f"unsupported parameter type in contract: {type_name}")


def _try_z3_check(spec: ContractSpec, normalized: str) -> VacuityResult | None:
    """Use z3-solver when installed for exact unbounded SMT satisfiability + model extraction."""
    try:
        import z3  # type: ignore[import-not-found]
    except ImportError:
        return None

    solver = z3.Solver()
    solver.set("random_seed", 42)
    solver.set("timeout", 5000)
    z3_vars: dict[str, Any] = {}
    for name, raw_type in spec.params.items():
        t = raw_type.lower().strip()
        if t == "bool":
            z3_vars[name] = z3.Bool(name)
        elif t in _UNSIGNED_BOUNDS:
            lo, hi = _UNSIGNED_BOUNDS[t]
            v = z3.Int(name)
            solver.add(v >= lo, v <= hi)
            z3_vars[name] = v
        elif t in _SIGNED_BOUNDS:
            lo, hi = _SIGNED_BOUNDS[t]
            v = z3.Int(name)
            solver.add(v >= lo, v <= hi)
            z3_vars[name] = v
        else:
            # Delegate string/complex types to AST boundary search
            return None

    tree = ast.parse(normalized, mode="eval")

    def _to_z3(node: ast.AST) -> Any:
        if isinstance(node, ast.Expression):
            return _to_z3(node.body)
        if isinstance(node, ast.Constant):
            if isinstance(node.value, bool):
                return z3.BoolVal(node.value)
            if isinstance(node.value, int):
                return z3.IntVal(node.value)
            raise ValueError("non-int constant")
        if isinstance(node, ast.Name):
            if node.id not in z3_vars:
                raise ValueError(f"unknown identifier '{node.id}'")
            return z3_vars[node.id]
        if isinstance(node, ast.BoolOp):
            args = [_to_z3(v) for v in node.values]
            return z3.And(*args) if isinstance(node.op, ast.And) else z3.Or(*args)
        if isinstance(node, ast.UnaryOp):
            val = _to_z3(node.operand)
            if isinstance(node.op, ast.Not):
                return z3.Not(val)
            if isinstance(node.op, ast.USub):
                return -val
            if isinstance(node.op, ast.UAdd):
                return val
            raise ValueError("unsupported unary op for Z3 Int")
        if isinstance(node, ast.BinOp):
            lhs, rhs = _to_z3(node.left), _to_z3(node.right)
            if isinstance(node.op, ast.Add):
                return lhs + rhs
            if isinstance(node.op, ast.Sub):
                return lhs - rhs
            if isinstance(node.op, ast.Mult):
                return lhs * rhs
            if isinstance(node.op, ast.Mod):
                return lhs % rhs
            raise ValueError("bitwise/div op delegated to bounded bit-exact engine")
        if isinstance(node, ast.Compare):
            cur = _to_z3(node.left)
            conjuncts = []
            for op, comp in zip(node.ops, node.comparators):
                nxt = _to_z3(comp)
                if isinstance(op, ast.Eq):
                    conjuncts.append(cur == nxt)
                elif isinstance(op, ast.NotEq):
                    conjuncts.append(cur != nxt)
                elif isinstance(op, ast.Lt):
                    conjuncts.append(cur < nxt)
                elif isinstance(op, ast.LtE):
                    conjuncts.append(cur <= nxt)
                elif isinstance(op, ast.Gt):
                    conjuncts.append(cur > nxt)
                elif isinstance(op, ast.GtE):
                    conjuncts.append(cur >= nxt)
                else:
                    raise ValueError("unsupported comparison")
                cur = nxt
            return z3.And(*conjuncts) if len(conjuncts) > 1 else conjuncts[0]
        raise ValueError("node not supported in Z3 Int mode")

    try:
        z3_pred = _to_z3(tree)
    except ValueError:
        return None

    solver.add(z3_pred)
    verdict = solver.check()
    if verdict == z3.sat:
        model = solver.model()
        witness: dict[str, Any] = {}
        for name, var in z3_vars.items():
            interp = model.eval(var, model_completion=True)
            if z3.is_bool(interp):
                witness[name] = bool(z3.is_true(interp))
            else:
                witness[name] = int(interp.as_long())
        return VacuityResult(
            function=spec.function,
            satisfiable=True,
            witness=witness,
            engine="z3-smt",
            reason="SAT witness found by Z3",
        )
    if verdict == z3.unsat:
        return VacuityResult(
            function=spec.function,
            satisfiable=False,
            witness=None,
            engine="z3-smt",
            reason="precondition proven UNSAT (vacuous specification)",
        )
    return None


def check_contract_non_vacuous(spec: ContractSpec) -> VacuityResult:
    """Verify `exists params, spec.requires_expr(params) == True`."""
    normalized = normalize_predicate_syntax(spec.requires_expr)

    z3_res = _try_z3_check(spec, normalized)
    if z3_res is not None:
        return z3_res

    tree = ast.parse(normalized, mode="eval")
    compiled = compile(tree, "<contract-requires>", "eval")
    consts = _extract_integer_constants(tree)
    safe_builtins = {"len": len, "abs": abs, "min": min, "max": max}

    if not spec.params:
        ok = bool(eval(compiled, {"__builtins__": safe_builtins}, {}))  # noqa: S307
        return VacuityResult(
            function=spec.function,
            satisfiable=ok,
            witness={} if ok else None,
            engine="ast-boundary-search",
            reason="constant precondition True" if ok else "constant precondition False (vacuous)",
        )

    param_names = list(spec.params.keys())
    domains = [_candidate_domain(spec.params[p], consts) for p in param_names]

    checked = 0
    max_combinations = 50_000
    for combo in itertools.product(*domains):
        checked += 1
        if checked > max_combinations:
            break
        env = dict(zip(param_names, combo))
        try:
            res = bool(eval(compiled, {"__builtins__": safe_builtins}, env))  # noqa: S307
        except ZeroDivisionError:
            continue
        if res:
            return VacuityResult(
                function=spec.function,
                satisfiable=True,
                witness=env,
                engine="ast-boundary-search",
                reason=f"SAT witness found after {checked} boundary evaluations",
            )

    return VacuityResult(
        function=spec.function,
        satisfiable=False,
        witness=None,
        engine="ast-boundary-search",
        reason=f"no satisfying input found across {checked} boundary combinations (vacuous)",
    )
