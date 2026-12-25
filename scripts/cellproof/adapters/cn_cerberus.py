"""CN (Cerberus C ownership/contract semantics) + ESBMC contract harness adapter for C."""

from __future__ import annotations

from pathlib import Path
import re
import tempfile

from ..anticheat import scan_file
from ..runner import RunnerLimits, run_bounded
from ..subsets import check_c_subset
from ..vacuity import ContractSpec, check_contract_non_vacuous
from . import AdapterVerifyResult
from .esbmc import verify_c_cpp_esbmc

_CN_BLOCK_RE = re.compile(r"/\*\$(.*?)\$\*/", re.DOTALL)
_REQ_RE = re.compile(r"\brequires\s+([^;]+);")
_ENS_RE = re.compile(r"\bensures\s+([^;]+);")


def extract_cn_contracts(c_text: str) -> tuple[list[str], list[str]]:
    """Extract `requires` and `ensures` clauses from `/*$ ... $*/` CN contract blocks."""
    reqs: list[str] = []
    enss: list[str] = []
    for m in _CN_BLOCK_RE.finditer(c_text):
        body = m.group(1)
        reqs.extend(r.strip() for r in _REQ_RE.findall(body) if r.strip())
        enss.extend(e.strip() for e in _ENS_RE.findall(body) if e.strip())
    return reqs, enss


def verify_c_cn_contract(
    source_path: Path,
    function: str,
    params: dict[str, str],
    return_c_type: str = "uint32_t",
    *,
    unwind: int = 16,
    limits: RunnerLimits | None = None,
) -> AdapterVerifyResult:
    """Verify a CN-annotated C function (`/*$ requires ...; ensures ...; $*/`).

    Uses native `cn verify` when installed; otherwise synthesizes a non-vacuity-checked C
    contract harness (`__ESBMC_assume(Pre)` + `result = fn(...)` + `assert(Post)`) and
    discharges it bit-precisely via ESBMC v8.9 (`V2`).
    """
    lim = limits or RunnerLimits(timeout_ms=30_000)
    c_text = source_path.read_text(encoding="utf-8")

    ac = scan_file(source_path, language="c")
    if not ac.passed:
        return AdapterVerifyResult(
            status="AntiCheatBlocked",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="cn-cerberus",
            verifier_version="n/a",
            raw_output="\n".join(f"{v.rule_id}: {v.message}" for v in ac.violations),
        )

    sub = check_c_subset(c_text, source_path.as_posix())
    if not sub.in_subset:
        return AdapterVerifyResult(
            status="SubsetRefused",
            assurance_level="V0",
            obligations=(),
            counterexamples=(),
            subset_findings=sub.findings,
            verifier_tool="cellproof-subset-gate",
            verifier_version="1.0",
        )

    reqs, enss = extract_cn_contracts(c_text)
    req_expr = " && ".join(f"({r})" for r in reqs) if reqs else "true"
    ens_expr = " && ".join(f"({e})" for e in enss) if enss else "true"

    contract = ContractSpec(
        function=function,
        params=params,
        requires_expr=req_expr,
        ensures_expr=ens_expr,
    )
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

    # Prefer native `cn verify` if installed on the worker
    cn_try = run_bounded(["cn", "verify", str(source_path)], limits=lim)
    if cn_try.status == "Success":
        from ..receipt import ObligationRecord

        return AdapterVerifyResult(
            status="Proved",
            assurance_level="V2",
            obligations=(
                ObligationRecord(f"{function}::vacuity_sat", function, "vacuity_sat", "Proved", vac.engine, 1),
                ObligationRecord(f"{function}::cn_contract", function, "contract", "Proved", "cn", cn_try.elapsed_ms),
            ),
            counterexamples=(),
            subset_findings=(),
            verifier_tool="cn",
            verifier_version="cerberus-cn",
            raw_output=cn_try.stdout,
        )

    # Synthesize bit-exact ESBMC contract driver harness
    c_type_map = {
        "u8": "uint8_t",
        "u16": "uint16_t",
        "u32": "uint32_t",
        "u64": "uint64_t",
        "usize": "size_t",
        "i32": "int32_t",
        "i64": "int64_t",
        "bool": "_Bool",
    }
    decls: list[str] = []
    call_args: list[str] = []
    for idx, (pname, ptype) in enumerate(params.items()):
        ct = c_type_map.get(ptype.lower(), ptype)
        decls.append(f"extern {ct} __nondet_{idx}(void);")
        decls.append(f"{ct} {pname} = __nondet_{idx}();")
        call_args.append(pname)

    driver_fn = f"__cellproof_cn_harness_{function}"
    harness_Lines = [
        "#include <stdint.h>",
        "#include <stddef.h>",
        "#include <stdbool.h>",
        "#include <assert.h>",
        c_text,
        f"void {driver_fn}(void) {{",
        *[f"    {d}" for d in decls],
    ]
    for r in reqs:
        harness_Lines.append(f"    __ESBMC_assume({r});")
    if return_c_type == "void":
        harness_Lines.append(f"    {function}({', '.join(call_args)});")
    else:
        harness_Lines.append(f"    {return_c_type} result = {function}({', '.join(call_args)});")
        harness_Lines.append("    (void)result;")
    for e in enss:
        harness_Lines.append(f"    assert({e});")
    harness_Lines.append("}")

    with tempfile.TemporaryDirectory(prefix="cellproof_cn_") as tmpdir:
        harness_path = Path(tmpdir) / f"{source_path.stem}_cn_harness.c"
        harness_path.write_text("\n".join(harness_Lines) + "\n", encoding="utf-8")
        res = verify_c_cpp_esbmc(
            harness_path,
            driver_fn,
            language="c",
            contract=contract,
            unwind=unwind,
            limits=lim,
        )
        return AdapterVerifyResult(
            status=res.status,
            assurance_level="V2" if res.status == "Proved" else "V0",
            obligations=res.obligations,
            counterexamples=res.counterexamples,
            subset_findings=res.subset_findings,
            verifier_tool="cn+esbmc",
            verifier_version=res.verifier_version,
            raw_output=res.raw_output,
        )
