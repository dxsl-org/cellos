"""Zean-inspired Zig + Lean 4 (`Std.Tactic.BVDecide`) adapter for `libs/zig-syscall` & Tier-2 Zig."""

from __future__ import annotations

from pathlib import Path
import re
import tempfile

from ..anticheat import audit_lean_axioms, scan_file
from ..receipt import ObligationRecord
from ..runner import RunnerLimits, run_bounded
from ..subsets import check_zig_subset
from ..vacuity import ContractSpec, check_contract_non_vacuous
from . import AdapterVerifyResult, CounterexampleRecord

_CEX_ASSIGN_RE = re.compile(r"^\s*([A-Za-z_][A-Za-z0-9_']*)\s*=\s*(.+)$")


def _parse_lean_bv_counterexample(
    output: str, function: str, file_label: str
) -> CounterexampleRecord:
    inputs: dict[str, str] = {}
    in_assign = False
    for line in output.splitlines():
        if "counterexample" in line.lower() or "consider the following assignment" in line.lower():
            in_assign = True
            continue
        if in_assign:
            if not line.strip() or line.lstrip().startswith("error:"):
                if inputs:
                    break
                continue
            m = _CEX_ASSIGN_RE.match(line)
            if m:
                inputs[m.group(1).strip()] = m.group(2).strip()
    return CounterexampleRecord(
        function=function,
        file=file_label,
        line=1,
        property_violated="Lean 4 bv_decide bitvector contract refuted",
        inputs=inputs,
        trace_summary="\n".join(output.splitlines()[-12:]),
    )


def verify_zig_zean_lean(
    zig_path: Path,
    lean_model_path: Path,
    theorem_name: str,
    contract: ContractSpec,
    *,
    limits: RunnerLimits | None = None,
) -> AdapterVerifyResult:
    """Verify a Zig module via:
      1. Anti-Cheat Layer 1 on BOTH Zig source and Lean 4 model (`0 sorry/admit/axiom`),
      2. Verifiable Zig Subset Gate (`check_zig_subset`),
      3. Non-Vacuity Gate (`check_contract_non_vacuous`),
      4. Real Zig 0.13+ type & comptime compilation (`zig build-obj -fno-emit-bin`),
      5. Real Lean 4 (`lean --trust=0`) + Layer-2 `#print axioms` audit (`0 sorryAx`).
    """
    lim = limits or RunnerLimits(timeout_ms=45_000)

    # 1. Anti-Cheat on Zig + Lean 4
    ac_zig = scan_file(zig_path, language="zig")
    ac_lean = scan_file(lean_model_path, language="lean4")
    if not ac_zig.passed or not ac_lean.passed:
        vios = (*ac_zig.violations, *ac_lean.violations)
        return AdapterVerifyResult(
            status="AntiCheatBlocked",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="zean+lean4",
            verifier_version="n/a",
            raw_output="\n".join(f"{v.file}:{v.line} [{v.rule_id}] {v.message}" for v in vios),
        )

    # 2. Verifiable Zig Subset Gate
    sub = check_zig_subset(zig_path.read_text(encoding="utf-8"), zig_path.as_posix())
    if not sub.in_subset:
        return AdapterVerifyResult(
            status="SubsetRefused",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=sub.findings,
            verifier_tool="cellproof-zig-subset-gate",
            verifier_version="1.0",
            raw_output="\n".join(f"{f.rule_id}: {f.message}" for f in sub.findings),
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

    # 4. Real Zig compiler semantic & type analysis (`zig build-obj -fno-emit-bin`)
    with tempfile.TemporaryDirectory(prefix="cellproof_zig_") as tmpdir:
        zig_check = run_bounded(
            [
                "zig",
                "build-obj",
                "-fno-emit-bin",
                "-target",
                "x86_64-freestanding",
                "--cache-dir",
                tmpdir,
                "--global-cache-dir",
                tmpdir,
                str(zig_path),
            ],
            limits=lim,
        )
        if zig_check.status == "ToolUnavailable":
            return AdapterVerifyResult(
                status="ToolUnavailable",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="zig",
                verifier_version="unavailable",
                raw_output=zig_check.stderr,
            )
        if zig_check.status != "Success":
            return AdapterVerifyResult(
                status="Failed",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="zig",
                verifier_version="0.13",
                raw_output=(zig_check.stdout + "\n" + zig_check.stderr).strip(),
            )

        # 5. Real Lean 4 kernel (`--trust=0`) + `#print axioms` post-kernel audit
        lean_src = lean_model_path.read_text(encoding="utf-8")
        driver_lean = Path(tmpdir) / "zean_driver.lean"
        driver_lean.write_text(
            f"{lean_src}\n#print axioms {theorem_name}\n",
            encoding="utf-8",
        )
        lean_ver = run_bounded(["lean", "--version"], limits=lim)
        ver_str = lean_ver.stdout.strip().splitlines()[0] if lean_ver.stdout.strip() else "lean4"

        lean_out = run_bounded(["lean", "--trust=0", str(driver_lean)], limits=lim)
        combined = (lean_out.stdout + "\n" + lean_out.stderr).strip()
        if lean_out.status == "ToolUnavailable":
            return AdapterVerifyResult(
                status="ToolUnavailable",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="lean4",
                verifier_version="unavailable",
                raw_output=combined,
            )
        if lean_out.status == "Timeout":
            return AdapterVerifyResult(
                status="Timeout",
                assurance_level="V0",
                obligations=(
                    ObligationRecord(
                        f"{contract.function}::{theorem_name}",
                        contract.function,
                        "theorem",
                        "Timeout",
                        "lean4",
                        lean_out.elapsed_ms,
                    ),
                ),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="zean+lean4",
                verifier_version=ver_str,
                raw_output=combined,
            )

        if lean_out.status != "Success":
            if "counterexample" in combined.lower():
                cex = _parse_lean_bv_counterexample(combined, contract.function, zig_path.as_posix())
                return AdapterVerifyResult(
                    status="Counterexample",
                    assurance_level="V0",
                    obligations=(
                        ObligationRecord(
                            f"{contract.function}::{theorem_name}",
                            contract.function,
                            "theorem",
                            "Counterexample",
                            "lean4-bv_decide",
                            lean_out.elapsed_ms,
                            cex.property_violated,
                        ),
                    ),
                    counterexamples=(cex,),
                    subset_findings=(),
                    verifier_tool="zean+lean4",
                    verifier_version=ver_str,
                    raw_output=combined,
                )
            return AdapterVerifyResult(
                status="Failed",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="zean+lean4",
                verifier_version=ver_str,
                raw_output=combined,
            )

        ax_audit = audit_lean_axioms(lean_out.stdout, expected_theorems=[theorem_name])
        if not ax_audit.passed:
            return AdapterVerifyResult(
                status="AntiCheatBlocked",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="lean4-axiom-auditor",
                verifier_version=ver_str,
                raw_output="\n".join(f"{v.rule_id}: {v.message}" for v in ax_audit.violations),
            )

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
                f"{contract.function}::zig_typecheck",
                contract.function,
                "safety",
                "Proved",
                "zig-0.13",
                zig_check.elapsed_ms,
            ),
            ObligationRecord(
                f"{contract.function}::{theorem_name}",
                contract.function,
                "theorem",
                "Proved",
                "lean4-trust0",
                lean_out.elapsed_ms,
            ),
        )
        return AdapterVerifyResult(
            status="Proved",
            assurance_level="V3",
            obligations=obs,
            counterexamples=(),
            subset_findings=(),
            verifier_tool="zean+lean4",
            verifier_version=ver_str,
            raw_output=combined,
        )
