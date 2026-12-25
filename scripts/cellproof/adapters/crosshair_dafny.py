"""Strict Typed Monty-Python adapter using CrossHair (Z3 symbolic execution) + Lean 4 verified core."""

from __future__ import annotations

from pathlib import Path
import re

from ..anticheat import scan_file
from ..receipt import ObligationRecord
from ..runner import RunnerLimits, run_bounded
from ..subsets import check_python_monty_subset
from ..vacuity import ContractSpec, check_contract_non_vacuous
from . import AdapterVerifyResult, CounterexampleRecord

# CrossHair counterexample format: `/path/file.py:12: error: ... when calling fn(a = 1, b = -2)`
_CH_ERR_RE = re.compile(
    r"^(.+?):(\d+):\s*error:\s*(.+?)(?:\s+when calling\s+([A-Za-z_]\w*)\((.*)\))?\s*$"
)


def _parse_crosshair_counterexamples(
    output: str, default_fn: str, default_file: str
) -> list[CounterexampleRecord]:
    cexs: list[CounterexampleRecord] = []
    for raw in output.splitlines():
        line = raw.strip()
        if not line:
            continue
        m = _CH_ERR_RE.match(line)
        if m:
            f_path, ln_str, prop, fn_name, call_args = m.groups()
            inputs: dict[str, str] = {}
            if call_args:
                for idx, part in enumerate(call_args.split(",")):
                    part = part.strip()
                    if "=" in part:
                        k, v = part.split("=", 1)
                        inputs[k.strip()] = v.strip()
                    elif part:
                        inputs[f"arg{idx}"] = part
            cexs.append(
                CounterexampleRecord(
                    function=fn_name or default_fn,
                    file=f_path,
                    line=int(ln_str),
                    property_violated=prop.strip(),
                    inputs=inputs,
                    trace_summary=line,
                )
            )
    if not cexs and output.strip():
        cexs.append(
            CounterexampleRecord(
                function=default_fn,
                file=default_file,
                line=1,
                property_violated="CrossHair symbolic check failed",
                inputs={},
                trace_summary=output.strip().splitlines()[-1],
            )
        )
    return cexs


def verify_python_monty(
    py_path: Path,
    contract: ContractSpec,
    *,
    per_condition_timeout_s: int = 10,
    limits: RunnerLimits | None = None,
) -> AdapterVerifyResult:
    """Verify a Strict Typed Monty-Python module via Anti-Cheat, Subset Gate, Non-Vacuity, and CrossHair."""
    lim = limits or RunnerLimits(timeout_ms=35_000)

    # 1. Layer-1 Anti-Cheat (blocks eval/exec/setattr AND `# crosshair: off` directives!)
    ac = scan_file(py_path, language="python")
    if not ac.passed:
        return AdapterVerifyResult(
            status="AntiCheatBlocked",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="crosshair+z3",
            verifier_version="n/a",
            raw_output="\n".join(f"{v.file}:{v.line} [{v.rule_id}] {v.message}" for v in ac.violations),
        )

    # 2. Strict Typed Monty-Python Subset Gate
    sub = check_python_monty_subset(py_path.read_text(encoding="utf-8"), py_path.as_posix())
    if not sub.in_subset:
        return AdapterVerifyResult(
            status="SubsetRefused",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=sub.findings,
            verifier_tool="cellproof-monty-subset-gate",
            verifier_version="1.0",
            raw_output="\n".join(f"{f.file}:{f.line_start} [{f.rule_id}] {f.message}" for f in sub.findings),
        )

    # 3. Non-Vacuity Gate
    vac = check_contract_non_vacuous(contract)
    if not vac.satisfiable:
        return AdapterVerifyResult(
            status="VacuousSpec",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool=vac.engine,
            verifier_version="1.0",
            raw_output=vac.reason,
        )

    # 4. Real CrossHair symbolic execution (Z3)
    outcome = run_bounded(
        [
            "crosshair",
            "check",
            f"--per_condition_timeout={per_condition_timeout_s}",
            str(py_path),
        ],
        limits=lim,
    )
    combined = (outcome.stdout + "\n" + outcome.stderr).strip()
    if outcome.status == "ToolUnavailable":
        return AdapterVerifyResult(
            status="ToolUnavailable",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="crosshair",
            verifier_version="unavailable",
            raw_output=combined,
        )
    if outcome.status == "Timeout":
        return AdapterVerifyResult(
            status="Timeout",
            assurance_level="V0",
            obligations=(
                ObligationRecord(
                    f"{contract.function}::crosshair",
                    contract.function,
                    "contract",
                    "Timeout",
                    "crosshair+z3",
                    outcome.elapsed_ms,
                ),
            ),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="crosshair+z3",
            verifier_version="z3",
            raw_output=combined,
        )

    if outcome.status == "Success" and not outcome.stdout.strip():
        obs = (
            ObligationRecord(
                f"{contract.function}::vacuity_sat",
                contract.function,
                "vacuity_sat",
                "Proved",
                vac.engine,
                1,
                f"witness={vac.witness}",
            ),
            ObligationRecord(
                f"{contract.function}::symbolic_contract",
                contract.function,
                "contract",
                "Proved",
                "crosshair+z3",
                outcome.elapsed_ms,
            ),
        )
        return AdapterVerifyResult(
            status="Proved",
            assurance_level="V2",
            obligations=obs,
            counterexamples=(),
            subset_findings=(),
            verifier_tool="crosshair+z3",
            verifier_version="crosshair-z3",
            raw_output="CROSSHAIR VERIFIED",
        )

    cexs = _parse_crosshair_counterexamples(combined, contract.function, py_path.as_posix())
    return AdapterVerifyResult(
        status="Counterexample",
        assurance_level="V0",
        obligations=(
            ObligationRecord(
                f"{contract.function}::symbolic_contract",
                contract.function,
                "contract",
                "Counterexample",
                "crosshair+z3",
                outcome.elapsed_ms,
                cexs[0].property_violated,
            ),
        ),
        counterexamples=tuple(cexs),
        subset_findings=(),
        verifier_tool="crosshair+z3",
        verifier_version="crosshair-z3",
        raw_output=combined,
    )
