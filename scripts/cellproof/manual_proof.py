"""Human-Authored Proof Fallback (`PartialVerified < 100%`) for code outside Verifiable Subsets.

Implements the owner-ratified governance rule:
  * Code outside the automatic Verifiable Subset CANNOT be auto-certified or claim 100% verification.
  * To pass Cellos admission, the developer must supply:
      1. A machine-checked mathematical proof function in Lean 4 (`.manual.lean`) or Verus, with
         ZERO `sorry` / `admit` / unapproved `axiom`, AND
      2. A `residuals.toml` ledger explicitly covering every `OutOfSubsetFinding` span with
         (`assumption_id`, `file`, `line_start`, `line_end`, `reason`, `approver`).
  * CellProof mechanically verifies the developer's proof and emits a `ProofReceipt` stamped
    `assurance_level = "PartialVerified"` with `proved_count < total_count` (`verified_ratio < 1.0`).
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import tempfile
import tomllib

from .anticheat import audit_lean_axioms, scan_file
from .receipt import (
    ObligationRecord,
    ProofReceipt,
    ResidualAssumption,
    compute_closure_digest,
    sha256_file,
)
from .runner import RunnerLimits, run_bounded
from .subsets import OutOfSubsetFinding, check_language_subset
from .vacuity import ContractSpec, check_contract_non_vacuous


@dataclass(frozen=True)
class ManualFallbackOutcome:
    status: str  # "PartialVerified" | "SubsetRefused" | "UncoveredResiduals" | "AntiCheatBlocked" | "VacuousSpec" | "ProofFailed"
    receipt: ProofReceipt | None
    subset_findings: tuple[OutOfSubsetFinding, ...]
    message: str


def _load_residuals_toml(path: Path) -> tuple[ResidualAssumption, ...]:
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    rows: list[ResidualAssumption] = []
    for raw in data.get("residual", []):
        res = ResidualAssumption(
            assumption_id=str(raw["id"]),
            file=str(raw["file"]),
            line_start=int(raw["line_start"]),
            line_end=int(raw["line_end"]),
            reason=str(raw["reason"]),
            approver=str(raw["approver"]),
        )
        res.validate()
        rows.append(res)
    return tuple(rows)


def _finding_covered(finding: OutOfSubsetFinding, residuals: tuple[ResidualAssumption, ...]) -> bool:
    f_norm = Path(finding.file).as_posix()
    for r in residuals:
        r_norm = Path(r.file).as_posix()
        path_matches = (
            f_norm == r_norm
            or f_norm.endswith("/" + r_norm)
            or r_norm.endswith("/" + f_norm)
        )
        if path_matches and r.line_start <= finding.line_start and finding.line_end <= r.line_end:
            return True
    return False


def verify_with_manual_fallback(
    root: Path,
    source_path: Path,
    language: str,
    spec_path: Path,
    contract: ContractSpec,
    *,
    manual_lean_path: Path | None = None,
    theorem_names: tuple[str, ...] = (),
    residuals_toml_path: Path | None = None,
    limits: RunnerLimits | None = None,
) -> ManualFallbackOutcome:
    """Validate out-of-subset source paired with a developer's Lean 4 proof + residual ledger."""
    lim = limits or RunnerLimits(timeout_ms=45_000)
    root_resolved = root.resolve()
    rel_src = source_path.resolve().relative_to(root_resolved).as_posix()

    # 1. Anti-Cheat on target source
    ac_src = scan_file(source_path, language=language, allow_unsafe_rust=(language == "rust"))
    if not ac_src.passed:
        return ManualFallbackOutcome(
            status="AntiCheatBlocked",
            receipt=None,
            subset_findings=(),
            message="; ".join(f"{v.rule_id}@{v.line}: {v.message}" for v in ac_src.violations),
        )

    # 2. Run Verifiable Subset Gate to discover all non-automatable spans
    sub = check_language_subset(source_path.read_text(encoding="utf-8"), language, rel_src)
    if not sub.in_subset and (manual_lean_path is None or residuals_toml_path is None or not theorem_names):
        return ManualFallbackOutcome(
            status="SubsetRefused",
            receipt=None,
            subset_findings=sub.findings,
            message=(
                f"{len(sub.findings)} construct(s) outside auto-verifiable {language} subset; "
                "developer must supply manual Lean 4 proof (--manual-proof) and residuals.toml"
            ),
        )

    assert manual_lean_path is not None and residuals_toml_path is not None

    # 3. Anti-Cheat on developer's Lean 4 proof (zero sorry / admit / unapproved axiom!)
    ac_lean = scan_file(manual_lean_path, language="lean4")
    if not ac_lean.passed:
        return ManualFallbackOutcome(
            status="AntiCheatBlocked",
            receipt=None,
            subset_findings=sub.findings,
            message="; ".join(f"{v.rule_id}@{v.line}: {v.message}" for v in ac_lean.violations),
        )

    # 4. Non-Vacuity check on spec
    vac = check_contract_non_vacuous(contract)
    if not vac.satisfiable:
        return ManualFallbackOutcome(
            status="VacuousSpec",
            receipt=None,
            subset_findings=sub.findings,
            message=vac.reason,
        )

    # 5. Verify 1-to-1 coverage of every out-of-subset finding by human-signed residuals
    residuals = _load_residuals_toml(residuals_toml_path)
    if not residuals:
        return ManualFallbackOutcome(
            status="UncoveredResiduals",
            receipt=None,
            subset_findings=sub.findings,
            message="residuals.toml must declare at least one [[residual]] boundary",
        )
    uncovered = [f for f in sub.findings if not _finding_covered(f, residuals)]
    if uncovered:
        return ManualFallbackOutcome(
            status="UncoveredResiduals",
            receipt=None,
            subset_findings=tuple(uncovered),
            message=(
                "uncovered out-of-subset spans missing from residuals.toml: "
                + ", ".join(f"{u.file}:{u.line_start} ({u.rule_id})" for u in uncovered)
            ),
        )

    # 6. Mechanically verify developer's Lean 4 proof under `lean --trust=0` + `#print axioms`
    with tempfile.TemporaryDirectory(prefix="cellproof_manual_") as tmpdir:
        driver = Path(tmpdir) / "manual_check.lean"
        prints = "\n".join(f"#print axioms {thm}" for thm in theorem_names)
        driver.write_text(
            manual_lean_path.read_text(encoding="utf-8") + "\n" + prints + "\n",
            encoding="utf-8",
        )
        lean_out = run_bounded(["lean", "--trust=0", str(driver)], limits=lim)
        if lean_out.status != "Success":
            return ManualFallbackOutcome(
                status="ProofFailed",
                receipt=None,
                subset_findings=sub.findings,
                message=f"Lean 4 rejected developer proof: {(lean_out.stdout + lean_out.stderr).strip()}",
            )
        ax_audit = audit_lean_axioms(lean_out.stdout, expected_theorems=list(theorem_names))
        if not ax_audit.passed:
            return ManualFallbackOutcome(
                status="AntiCheatBlocked",
                receipt=None,
                subset_findings=sub.findings,
                message="; ".join(v.message for v in ax_audit.violations),
            )

    lean_ver_out = run_bounded(["lean", "--version"], limits=lim)
    ver_str = (
        lean_ver_out.stdout.strip().splitlines()[0]
        if lean_ver_out.stdout.strip()
        else "lean4-trust0"
    )

    # 7. Emit honest PartialVerified (<100%) ProofReceipt binding source + manual proof + residuals
    file_map, closure_sha = compute_closure_digest(
        root_resolved, [source_path, manual_lean_path, residuals_toml_path]
    )
    rel_spec = spec_path.resolve().relative_to(root_resolved).as_posix()

    obligations: list[ObligationRecord] = [
        ObligationRecord(
            obligation_id=f"{contract.function}::vacuity_sat",
            function=contract.function,
            kind="vacuity_sat",
            status="Proved",
            solver=vac.engine,
            elapsed_ms=1,
            detail=f"witness={vac.witness}",
        )
    ]
    per_thm_ms = max(1, lean_out.elapsed_ms // len(theorem_names))
    for thm in theorem_names:
        obligations.append(
            ObligationRecord(
                obligation_id=f"{contract.function}::manual::{thm}",
                function=contract.function,
                kind="theorem",
                status="Proved",
                solver="lean4-trust0-manual",
                elapsed_ms=per_thm_ms,
            )
        )
    for res in residuals:
        obligations.append(
            ObligationRecord(
                obligation_id=f"{contract.function}::residual::{res.assumption_id}",
                function=contract.function,
                kind="safety",
                status="Residual",
                solver=f"human-attested:{res.approver}",
                elapsed_ms=0,
                detail=f"{res.file}:{res.line_start}-{res.line_end}: {res.reason}",
            )
        )

    proved_count = sum(1 for o in obligations if o.status == "Proved")
    total_count = len(obligations)
    ratio = round(proved_count / total_count, 6)

    receipt = ProofReceipt(
        target_name=contract.function,
        language=language.lower(),
        assurance_level="PartialVerified",
        source_files=file_map,
        source_closure_sha256=closure_sha,
        spec_path=rel_spec,
        spec_sha256=sha256_file(spec_path),
        verifier_tool="lean4-manual+residual-ledger",
        verifier_version=ver_str,
        proved_count=proved_count,
        total_count=total_count,
        verified_ratio=ratio,
        vacuity_passed=True,
        anticheat_passed=True,
        obligations=tuple(obligations),
        residual_assumptions=residuals,
    )
    receipt.validate_invariants()
    return ManualFallbackOutcome(
        status="PartialVerified",
        receipt=receipt,
        subset_findings=sub.findings,
        message=(
            f"PartialVerified ({proved_count}/{total_count} obligations = {ratio * 100:.1f}%, "
            f"{len(residuals)} unverified boundary assumption(s) human-attested)"
        ),
    )
