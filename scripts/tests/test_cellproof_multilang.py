"""End-to-end tests for Phase 03: C, C++, Zig, Monty-Python adapters & Manual-Proof Fallback."""

from __future__ import annotations

import os
from pathlib import Path
import sys

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
_SCRIPTS_DIR = str(REPO_ROOT / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellproof.adapters.cn_cerberus import verify_c_cn_contract  # noqa: E402
from cellproof.adapters.crosshair_dafny import verify_python_monty  # noqa: E402
from cellproof.adapters.esbmc import verify_c_cpp_esbmc  # noqa: E402
from cellproof.adapters.zean_lean import verify_zig_zean_lean  # noqa: E402
from cellproof.manual_proof import verify_with_manual_fallback  # noqa: E402
from cellproof.receipt import verify_receipt_freshness  # noqa: E402
from cellproof.runner import solver_available  # noqa: E402
from cellproof.vacuity import ContractSpec  # noqa: E402

EXAMPLES = REPO_ROOT / "tools/proofs/examples"


def _require_solvers(*tools: str) -> None:
    missing = [t for t in tools if not solver_available(t)]
    if missing:
        if os.environ.get("CELLPROOF_REQUIRE_SOLVERS") == "1":
            pytest.fail(f"CELLPROOF_REQUIRE_SOLVERS=1 but missing solver(s): {missing}")
        pytest.skip(
            f"external solver(s) {missing} unavailable (set CELLPROOF_REQUIRE_SOLVERS=1 to enforce)"
        )


class TestPhase03MultiLanguageVerifiers:
    def test_c_cn_contract_pass_counterexample_and_subset_refusal(self, tmp_path: Path) -> None:
        # 1. Out-of-subset C (uses VLA / goto) is refused even without external solvers
        vla_c = tmp_path / "vla.c"
        vla_c.write_text(
            "#include <stdint.h>\n"
            "uint32_t bad_vla(uint32_t n) { uint8_t buf[n]; buf[0] = 1; return buf[0]; }\n",
            encoding="utf-8",
        )
        res_sub = verify_c_cn_contract(vla_c, function="bad_vla", params={"n": "u32"})
        assert res_sub.status == "SubsetRefused"
        assert any(f.rule_id == "C_VLA" for f in res_sub.subset_findings)

        _require_solvers("esbmc")

        # 2. Valid CN-annotated C passes at V2
        res_ok = verify_c_cn_contract(
            EXAMPLES / "c/debit_budget.c",
            function="debit_budget_c",
            params={"quota": "u32", "charge": "u32"},
        )
        assert res_ok.status == "Proved", res_ok.raw_output
        assert res_ok.assurance_level == "V2"

        # 3. Buggy C (underflow bug when charge == quota + 1 allowed by buggy implementation)
        buggy_c = tmp_path / "buggy.c"
        buggy_c.write_text(
            "#include <stdint.h>\n"
            "/*$ requires quota <= 100 && charge <= quota;\n"
            "    ensures result <= quota;\n"
            "$*/\n"
            "uint32_t debit_bug(uint32_t quota, uint32_t charge) {\n"
            "    return quota - charge - 1;\n"  # underflows when quota == charge!
            "}\n",
            encoding="utf-8",
        )
        res_cex = verify_c_cn_contract(
            buggy_c,
            function="debit_bug",
            params={"quota": "u32", "charge": "u32"},
        )
        assert res_cex.status == "Counterexample"
        assert len(res_cex.counterexamples) >= 1

    def test_cpp_hosted_esbmc_pass_counterexample_and_adr0034_subset(self, tmp_path: Path) -> None:
        # 1. Missing `noexcept` on `extern "C"` violates ADR-0034 C++ subset (solver-free)
        no_noexcept = tmp_path / "bad_ffi.cpp"
        no_noexcept.write_text(
            '#include <cstdint>\nextern "C" uint32_t f(uint32_t x) { return x; }\n',
            encoding="utf-8",
        )
        res_ffi = verify_c_cpp_esbmc(no_noexcept, function="f", language="cpp")
        assert res_ffi.status == "SubsetRefused"
        assert any(f.rule_id == "CPP_ADR0034_MISSING_NOEXCEPT" for f in res_ffi.subset_findings)

        _require_solvers("esbmc")

        # 2. Valid ADR-0034 compliant C++17 passes
        res_ok = verify_c_cpp_esbmc(
            EXAMPLES / "cpp/clamp_window.cpp",
            function="clamp_window_cpp",
            language="cpp",
            contract=ContractSpec("clamp_window_cpp", {"requested": "u32", "limit": "u32"}, "limit <= 10000"),
        )
        assert res_ok.status == "Proved", res_ok.raw_output
        assert res_ok.assurance_level == "V2"

        # 3. Off-by-one bug in C++ caught with counterexample
        bug_cpp = tmp_path / "bug.cpp"
        bug_cpp.write_text(
            "#include <cstdint>\n#include <cassert>\n"
            'extern "C" uint32_t bad_clamp(uint32_t x, uint32_t hi) noexcept {\n'
            "    uint32_t r = (x > hi) ? (hi + 1) : x;\n"
            "    assert(r <= hi);\n"
            "    return r;\n"
            "}\n",
            encoding="utf-8",
        )
        res_bug = verify_c_cpp_esbmc(bug_cpp, function="bad_clamp", language="cpp")
        assert res_bug.status == "Counterexample"

    def test_zig_zean_lean_pass_counterexample_and_subset_refusal(self, tmp_path: Path) -> None:
        contract = ContractSpec(
            function="ring_next_slot",
            params={"slot": "u64", "mask": "u64"},
            requires_expr="mask > 0 && mask <= 255",
        )
        # 1. Out-of-subset Zig (@ptrFromInt) is refused (solver-free)
        bad_zig = tmp_path / "raw_ptr.zig"
        bad_zig.write_text(
            "pub export fn read_addr(addr: usize) u8 {\n"
            "    const p: *const u8 = @ptrFromInt(addr);\n"
            "    return p.*;\n"
            "}\n",
            encoding="utf-8",
        )
        res_sub = verify_zig_zean_lean(
            bad_zig,
            EXAMPLES / "zig/ring_slot.zean.lean",
            theorem_name="CellProofZig.ring_next_slot_bounded",
            contract=contract,
        )
        assert res_sub.status == "SubsetRefused"

        _require_solvers("zig", "lean")

        # 2. Valid Zig + Lean 4 bv_decide proof passes at V3
        res_ok = verify_zig_zean_lean(
            EXAMPLES / "zig/ring_slot.zig",
            EXAMPLES / "zig/ring_slot.zean.lean",
            theorem_name="CellProofZig.ring_next_slot_bounded",
            contract=contract,
        )
        assert res_ok.status == "Proved", res_ok.raw_output
        assert res_ok.assurance_level == "V3"

        # 3. Buggy Lean model of a faulty Zig bitwise OR instead of AND produces concrete counterexample
        bad_lean = tmp_path / "bad_ring.lean"
        bad_lean.write_text(
            "import Std.Tactic.BVDecide\n"
            "def bad_slot (slot : BitVec 64) (mask : BitVec 64) : BitVec 64 := (slot + 1#64) ||| mask\n"
            "theorem bad_thm (slot : BitVec 64) (mask : BitVec 64) : bad_slot slot mask <= mask := by\n"
            "  unfold bad_slot\n"
            "  bv_decide\n",
            encoding="utf-8",
        )
        res_cex = verify_zig_zean_lean(
            EXAMPLES / "zig/ring_slot.zig",
            bad_lean,
            theorem_name="bad_thm",
            contract=contract,
        )
        assert res_cex.status == "Counterexample"
        assert len(res_cex.counterexamples) == 1
        assert "slot" in res_cex.counterexamples[0].inputs or "mask" in res_cex.counterexamples[0].inputs

    def test_python_monty_crosshair_pass_counterexample_and_subset_refusal(
        self, tmp_path: Path
    ) -> None:
        contract = ContractSpec(
            function="saturating_quota_add",
            params={"used": "int", "delta": "int", "cap": "int"},
            requires_expr="0 <= used && used <= cap && delta >= 0 && cap <= 1048576",
        )
        # 1. Untyped Python is refused by Strict Typed Monty Subset Gate (solver-free)
        untyped_py = tmp_path / "untyped.py"
        untyped_py.write_text("def add(x, y):\n    return x + y\n", encoding="utf-8")
        res_sub = verify_python_monty(untyped_py, contract=contract)
        assert res_sub.status == "SubsetRefused"
        assert any(f.rule_id == "PY_MISSING_PARAM_TYPE" for f in res_sub.subset_findings)

        _require_solvers("crosshair")

        # 2. Valid Strict Typed Monty-Python passes CrossHair Z3 symbolic execution at V2
        res_ok = verify_python_monty(EXAMPLES / "python/quota_monty.py", contract=contract)
        assert res_ok.status == "Proved", res_ok.raw_output
        assert res_ok.assurance_level == "V2"

        # 3. Buggy Python caught by CrossHair Z3 with counterexample inputs
        bug_py = tmp_path / "bug_quota.py"
        bug_py.write_text(
            "import icontract\n"
            "@icontract.require(lambda used, delta, cap: 0 <= used <= cap and 0 <= delta and cap <= 100)\n"
            "@icontract.ensure(lambda used, delta, cap, result: used <= result <= cap)\n"
            "def saturating_quota_add(used: int, delta: int, cap: int) -> int:\n"
            "    return used + delta\n",  # forgets saturation cap!
            encoding="utf-8",
        )
        res_cex = verify_python_monty(bug_py, contract=contract)
        assert res_cex.status == "Counterexample"
        assert len(res_cex.counterexamples) >= 1

    def test_manual_proof_fallback_enforces_honest_partial_verified_sub_100(self) -> None:
        mf_dir = EXAMPLES / "manual_fallback"
        cpp_src = mf_dir / "safe_scale_ffi.cpp"
        spec_toml = mf_dir / "safe_scale_ffi.spec.toml"
        contract = ContractSpec(
            function="safe_scale_ffi",
            params={"units": "u32", "factor": "u32"},
            requires_expr="units <= 4096 && factor <= 4096",
        )

        # 1. Without developer's manual Lean 4 proof, out-of-subset C++ (try/catch/throw) is REFUSED
        refused = verify_with_manual_fallback(
            REPO_ROOT,
            cpp_src,
            "cpp",
            spec_toml,
            contract,
        )
        assert refused.status == "SubsetRefused"
        assert refused.receipt is None
        assert any(f.rule_id == "CPP_EXCEPTIONS" for f in refused.subset_findings)

        _require_solvers("lean")

        # 2. With developer's Lean 4 proof (`--trust=0`) + signed residuals.toml -> PartialVerified (<100%)
        admitted = verify_with_manual_fallback(
            REPO_ROOT,
            cpp_src,
            "cpp",
            spec_toml,
            contract,
            manual_lean_path=mf_dir / "safe_scale_ffi.manual.lean",
            theorem_names=("CellProofManual.safe_scale_no_overflow",),
            residuals_toml_path=mf_dir / "residuals.toml",
        )
        assert admitted.status == "PartialVerified", admitted.message
        assert admitted.receipt is not None
        assert admitted.receipt.assurance_level == "PartialVerified"
        assert admitted.receipt.proved_count == 2
        assert admitted.receipt.total_count == 3
        assert admitted.receipt.verified_ratio < 1.0
        assert len(admitted.receipt.residual_assumptions) == 1
        verify_receipt_freshness(admitted.receipt, REPO_ROOT, allow_partial=True)
