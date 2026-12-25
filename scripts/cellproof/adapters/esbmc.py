"""ESBMC v8.9 adapter for C (`posix-shim`/`mlibc`) and C++17 (`cpp-hosted`, ADR-0034)."""

from __future__ import annotations

from pathlib import Path
import re

from ..anticheat import audit_bmc_invocation, audit_preprocessed_c_cpp, scan_file
from ..receipt import ObligationRecord
from ..runner import RunnerLimits, run_bounded
from ..subsets import check_language_subset
from ..vacuity import ContractSpec, check_contract_non_vacuous
from . import AdapterVerifyResult, CounterexampleRecord

_VIOLATION_FILE_LINE_RE = re.compile(r"file\s+([^\s]+)\s+line\s+(\d+)\s+function\s+([A-Za-z0-9_:~]+)")
_ASSIGN_RE = re.compile(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^\n(]+)")


def _parse_esbmc_counterexample(
    output: str, default_fn: str, default_file: str
) -> CounterexampleRecord:
    fn_name = default_fn
    file_name = default_file
    line_no = 1
    prop = "assertion / safety violation"
    inputs: dict[str, str] = {}

    lines = output.splitlines()
    in_vio = False
    for idx, raw in enumerate(lines):
        stripped = raw.strip()
        m_loc = _VIOLATION_FILE_LINE_RE.search(stripped)
        if m_loc and ("Violated property" in "\n".join(lines[max(0, idx - 3) : idx + 1])):
            file_name = m_loc.group(1)
            line_no = int(m_loc.group(2))
            fn_name = m_loc.group(3)
            in_vio = True
            if idx + 1 < len(lines) and lines[idx + 1].strip():
                prop = lines[idx + 1].strip()
            continue
        if stripped.startswith("Violated property:"):
            in_vio = True
            continue
        m_asgn = _ASSIGN_RE.match(raw)
        if m_asgn and not m_asgn.group(1).startswith("__"):
            var_name = m_asgn.group(1)
            val = m_asgn.group(2).strip().rstrip(";")
            if len(inputs) < 12:
                inputs[var_name] = val

    tail = "\n".join(lines[-12:]) if lines else "VERIFICATION FAILED"
    if not in_vio and "unwinding assertion" in output.lower():
        prop = "loop unwinding bound exceeded"
    return CounterexampleRecord(
        function=fn_name,
        file=file_name,
        line=line_no,
        property_violated=prop,
        inputs=inputs,
        trace_summary=tail,
    )


def _esbmc_version(limits: RunnerLimits) -> str:
    out = run_bounded(["esbmc", "--version"], limits=limits)
    if out.status == "Success" and out.stdout.strip():
        return out.stdout.strip().splitlines()[0]
    return "esbmc-unknown"


def verify_c_cpp_esbmc(
    source_path: Path,
    function: str,
    *,
    language: str = "c",
    contract: ContractSpec | None = None,
    unwind: int = 16,
    extra_flags: tuple[str, ...] = (),
    limits: RunnerLimits | None = None,
) -> AdapterVerifyResult:
    """Verify a C or C++17 function in the Verifiable Subset with ESBMC."""
    lim = limits or RunnerLimits(timeout_ms=30_000)
    lang = language.lower()
    if lang not in ("c", "cpp"):
        raise ValueError(f"esbmc adapter expects 'c' or 'cpp', got {language}")

    # 1. Layer-1 Anti-Cheat
    ac1 = scan_file(source_path, language=lang)
    if not ac1.passed:
        return AdapterVerifyResult(
            status="AntiCheatBlocked",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="esbmc",
            verifier_version="n/a",
            raw_output="\n".join(f"{v.file}:{v.line} [{v.rule_id}] {v.message}" for v in ac1.violations),
        )

    # 2. Verifiable Subset Gate (before invoking external preprocessor/solver)
    sub = check_language_subset(
        source_path.read_text(encoding="utf-8"), lang, source_path.as_posix()
    )
    if not sub.in_subset:
        return AdapterVerifyResult(
            status="SubsetRefused",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=sub.findings,
            verifier_tool="cellproof-subset-gate",
            verifier_version="1.0",
            raw_output="\n".join(f"{f.file}:{f.line_start} [{f.rule_id}] {f.message}" for f in sub.findings),
        )

    # 3. Layer-2 Preprocessor Macro-Smuggling Audit (`clang -E`, skipping system-header blocks)
    cc = "clang++" if lang == "cpp" else "clang"
    pp_args = [cc, "-E"] + (["-std=c++17"] if lang == "cpp" else ["-std=c11"]) + [str(source_path)]
    pp = run_bounded(pp_args, limits=lim)
    if pp.status == "Success":
        user_pp_lines: list[str] = []
        in_sys_hdr = False
        for line in pp.stdout.splitlines():
            if line.startswith("# "):
                # Clang/GCC linemarker: `# <line> "<file>" [flags...]` (flag `3` = system header)
                parts = line.split('"')
                if len(parts) >= 3:
                    hdr_path = parts[1]
                    flags = parts[2].split()
                    in_sys_hdr = ("3" in flags) or hdr_path.startswith("/usr/")
                continue
            if not in_sys_hdr:
                user_pp_lines.append(line)
        ac2 = audit_preprocessed_c_cpp(
            "\n".join(user_pp_lines), language=lang, file_label=source_path.as_posix()
        )
        if not ac2.passed:
            return AdapterVerifyResult(
                status="AntiCheatBlocked",
                assurance_level="V0",
                obligations=(),
                counterexamples=(),
                subset_findings=(),
                verifier_tool="clang-E+anticheat",
                verifier_version="n/a",
                raw_output="\n".join(f"{v.rule_id}: {v.message}" for v in ac2.violations),
            )

    # 4. Non-Vacuity Gate
    spec = contract or ContractSpec(function=function, params={}, requires_expr="true")
    vac = check_contract_non_vacuous(spec)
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

    # 5. Real ESBMC execution
    argv = [
        "esbmc",
        str(source_path),
        "--function",
        function,
        "--unwind",
        str(unwind),
        "--overflow-check",
        "--memory-leak-check",
    ]
    if lang == "cpp":
        argv += ["--std", "c++17"]
    argv += list(extra_flags)

    outcome = run_bounded(argv, limits=lim)
    combined = (outcome.stdout + "\n" + outcome.stderr).strip()
    if outcome.status == "ToolUnavailable":
        return AdapterVerifyResult(
            status="ToolUnavailable",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="esbmc",
            verifier_version="unavailable",
            raw_output=combined,
        )
    if outcome.status == "Timeout":
        return AdapterVerifyResult(
            status="Timeout",
            assurance_level="V0",
            obligations=(
                ObligationRecord(f"{function}::bmc", function, "safety", "Timeout", "esbmc", outcome.elapsed_ms),
            ),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="esbmc",
            verifier_version=_esbmc_version(lim),
            raw_output=combined,
        )

    bmc_audit = audit_bmc_invocation(argv, combined, source_path.as_posix())
    ver = _esbmc_version(lim)
    if outcome.status == "Success" and bmc_audit.passed and "VERIFICATION SUCCESSFUL" in combined:
        level = "V2" if contract is not None else "V1"
        obs = (
            ObligationRecord(
                f"{function}::vacuity_sat",
                function,
                "vacuity_sat",
                "Proved",
                vac.engine,
                1,
                f"witness={vac.witness}",
            ),
            ObligationRecord(
                f"{function}::bmc_safety",
                function,
                "contract" if contract is not None else "safety",
                "Proved",
                "esbmc",
                outcome.elapsed_ms,
            ),
        )
        return AdapterVerifyResult(
            status="Proved",
            assurance_level=level,
            obligations=obs,
            counterexamples=(),
            subset_findings=(),
            verifier_tool="esbmc",
            verifier_version=ver,
            raw_output=combined,
        )

    cex = _parse_esbmc_counterexample(combined, function, source_path.as_posix())
    return AdapterVerifyResult(
        status="Counterexample",
        assurance_level="V0",
        obligations=(
            ObligationRecord(
                f"{function}::bmc_safety",
                function,
                "contract" if contract is not None else "safety",
                "Counterexample",
                "esbmc",
                outcome.elapsed_ms,
                cex.property_violated,
            ),
        ),
        counterexamples=(cex,),
        subset_findings=(),
        verifier_tool="esbmc",
        verifier_version=ver,
        raw_output=combined,
    )
