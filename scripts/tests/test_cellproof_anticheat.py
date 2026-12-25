"""Adversarial unit tests for CellProof Anti-Cheat (Layer 1 & Layer 2) and Non-Vacuity Gate."""

from __future__ import annotations

from pathlib import Path
import os
import subprocess
import sys

import pytest

_SCRIPTS_DIR = str(Path(__file__).resolve().parent.parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellproof.anticheat import (
    audit_bmc_invocation,
    audit_lean_axioms,
    audit_preprocessed_c_cpp,
    audit_verus_json,
    scan_source,
)
from cellproof.vacuity import ContractSpec, check_contract_non_vacuous


class TestAntiCheatLayer1:
    def test_lean4_catches_sorry_admit_axiom_and_ignores_comments_and_strings(self) -> None:
        clean = """
        -- We never use sorry or admit in prose comments!
        /- Nested /- sorry and axiom -/ block comment -/
        def msg : String := "sorry admit axiom"
        theorem add_comm_zero (n : Nat) : n + 0 = n := by simp
        """
        assert scan_source(clean, "lean4").passed

        cheated = """
        theorem fake_safety (x : Nat) : x > 100 := by
          /- fake comment -/
          sorry
        """
        res = scan_source(cheated, "lean4", "fake.lean")
        assert not res.passed
        assert res.violations[0].rule_id == "LEAN_SORRY"
        assert res.violations[0].line == 4

        user_ax = "axiom trust_me_bro : False\ntheorem t : 1 = 2 := False.elim trust_me_bro\n"
        res_ax = scan_source(user_ax, "lean4")
        assert not res_ax.passed
        assert any(v.rule_id == "LEAN_USER_AXIOM" for v in res_ax.violations)

    def test_lean4_string_with_block_comment_opener_does_not_blind_scanner(self) -> None:
        smuggle = 'def tricky : String := "/-"\ntheorem bad : False := by sorry\n'
        res = scan_source(smuggle, "lean4")
        assert not res.passed
        assert any(v.rule_id == "LEAN_SORRY" and v.line == 2 for v in res.violations)

    def test_rust_catches_verus_bypasses_kani_assume_false_and_include_smuggling(self) -> None:
        clean = """
        // assume() and verifier::external_body mentioned in comment only
        const DOC: &str = r#"#[verifier::admit] unsafe {}"#;
        pub fn clamp_u32(x: u32, hi: u32) -> u32 {
            if x > hi { hi } else { x }
        }
        """
        assert scan_source(clean, "rust").passed

        for snippet, expected_rule in [
            ("#[verifier::external_body]\npub fn f() {}", "RUST_VERUS_ATTR_ADMIT"),
            ("proof fn p() { admit(); }", "RUST_VERUS_ADMIT"),
            ("proof fn p(x: int) { assume(x > 0); }", "RUST_ASSUME"),
            ("fn harness() { kani::assume(false); }", "RUST_KANI_ASSUME_FALSE"),
            ('include!("hidden_sorry.rs");', "RUST_INCLUDE_SMUGGLE"),
            ("pub fn raw(p: *const u8) -> u8 { unsafe { *p } }", "RUST_UNSAFE_UNALLOWLISTED"),
        ]:
            res = scan_source(snippet, "rust")
            assert not res.passed, f"failed to block: {snippet}"
            assert any(v.rule_id == expected_rule for v in res.violations)

        # Allowlisted unsafe passes when allow_unsafe_rust=True, unless Verus cheat is also used
        assert scan_source(
            "pub fn raw(p: *const u8) -> u8 { unsafe { *p } }",
            "rust",
            allow_unsafe_rust=True,
        ).passed

    def test_c_cpp_catches_spec_comment_admit_and_macro_smuggling(self) -> None:
        # ACSL/CN cheats hidden inside /*@ ... */ or /*$ ... $*/ MUST be caught!
        acsl_cheat = """
        /*@ requires n >= 0;
            admit;
            ensures \\result == 42;
        */
        int f(int n) { return 0; }
        """
        res_acsl = scan_source(acsl_cheat, "c")
        assert not res_acsl.passed
        assert any(v.rule_id == "C_SPEC_ADMIT" for v in res_acsl.violations)

        cn_cheat = "int g(int *p) /*$ trusted; $*/ { return *p; }\n"
        res_cn = scan_source(cn_cheat, "c")
        assert not res_cn.passed
        assert any(v.rule_id == "C_SPEC_ADMIT" for v in res_cn.violations)

        # Macro smuggling caught via clang -E post-preprocessor audit
        preprocessed = '# 1 "smuggle.c"\nvoid h(int x) { __ESBMC_assume(0); }\n'
        res_pp = audit_preprocessed_c_cpp(preprocessed, "c")
        assert not res_pp.passed
        assert any(v.rule_id == "C_ASSUME_FALSE" for v in res_pp.violations)

    def test_zig_and_python_anti_cheat(self) -> None:
        zig_bad = "pub fn fast(s: []const u8) u8 { @setRuntimeSafety(false); return s[0]; }\n"
        res_zig = scan_source(zig_bad, "zig")
        assert not res_zig.passed
        assert res_zig.violations[0].rule_id == "ZIG_DISABLE_SAFETY"

        py_comment_bypass = "# crosshair: off\ndef add(x: int, y: int) -> int:\n    return x - y\n"
        res_py1 = scan_source(py_comment_bypass, "python")
        assert not res_py1.passed
        assert res_py1.violations[0].rule_id == "PY_CROSSHAIR_OFF"

        py_eval = "def run(code: str) -> int:\n    return int(eval(code))\n"
        res_py2 = scan_source(py_eval, "python")
        assert not res_py2.passed
        assert res_py2.violations[0].rule_id == "PY_DYNAMIC_EXEC"


class TestAntiCheatLayer2:
    def test_lean_kernel_axiom_auditor(self) -> None:
        good_out = (
            "'CellProof.confine_safe' depends on axioms: [propext, Quot.sound]\n"
            "'CellProof.bv_lemma' depends on axioms: [Lean.ofReduceBool, Lean.trustCompiler]\n"
            "'CellProof.pure_eq' does not depend on any axioms\n"
        )
        res_ok = audit_lean_axioms(
            good_out,
            expected_theorems=["CellProof.confine_safe", "CellProof.bv_lemma", "CellProof.pure_eq"],
        )
        assert res_ok.passed

        sorry_out = "'CellProof.fake' depends on axioms: [propext, sorryAx]\n"
        res_sorry = audit_lean_axioms(sorry_out, expected_theorems=["CellProof.fake"])
        assert not res_sorry.passed
        assert any(v.rule_id == "LEAN_KERNEL_SORRY_AX" for v in res_sorry.violations)

        custom_ax = "'CellProof.fake2' depends on axioms: [MySecretAxiom]\n"
        res_custom = audit_lean_axioms(custom_ax, expected_theorems=["CellProof.fake2"])
        assert not res_custom.passed
        assert any(v.rule_id == "LEAN_DISALLOWED_AXIOM" for v in res_custom.violations)

        res_missing = audit_lean_axioms(good_out, expected_theorems=["CellProof.never_checked"])
        assert not res_missing.passed
        assert any(v.rule_id == "LEAN_MISSING_THEOREM_AUDIT" for v in res_missing.violations)

    def test_verus_and_bmc_auditors(self) -> None:
        assert audit_verus_json({"verification-results": {"success": True, "verified": 4, "errors": 0}}).passed
        assert not audit_verus_json({"verification-results": {"success": True, "verified": 0, "errors": 0}}).passed
        assert not audit_verus_json({"verification-results": {"success": False, "verified": 3, "errors": 1}}).passed

        assert audit_bmc_invocation(
            ["esbmc", "target.c", "--unwind", "16"],
            "VERIFICATION SUCCESSFUL\n",
        ).passed
        assert not audit_bmc_invocation(
            ["esbmc", "target.c", "--unwind", "2", "--no-unwinding-assertions"],
            "VERIFICATION SUCCESSFUL\n",
        ).passed
        assert not audit_bmc_invocation(
            ["cbmc", "target.c", "--unwind", "2"],
            "VERIFICATION SUCCESSFUL\n",
        ).passed
        assert not audit_bmc_invocation(
            ["esbmc", "target.c", "-DNDEBUG"],
            "VERIFICATION SUCCESSFUL\n",
        ).passed


class TestNonVacuityGate:
    def test_satisfiable_contracts_pass_with_concrete_witness(self) -> None:
        spec = ContractSpec(
            function="slice_at",
            params={"index": "usize", "length": "usize"},
            requires_expr="index < length && length <= 256",
        )
        res = check_contract_non_vacuous(spec)
        assert res.satisfiable
        assert res.witness is not None
        assert 0 <= res.witness["index"] < res.witness["length"] <= 256

    @pytest.mark.parametrize(
        ("params", "requires_expr"),
        [
            ({"x": "usize"}, "false"),
            ({"x": "usize"}, "x < 0"),
            ({"x": "i32"}, "x > 10 && x < 5"),
            ({"a": "u32", "b": "u32"}, "a < b && b <= a"),
            ({"flag": "bool"}, "flag && !flag"),
        ],
    )
    def test_vacuous_contracts_are_rejected(
        self, params: dict[str, str], requires_expr: str
    ) -> None:
        spec = ContractSpec(function="vacuous_fn", params=params, requires_expr=requires_expr)
        res = check_contract_non_vacuous(spec)
        assert not res.satisfiable
        assert res.witness is None

    def test_cli_check_vacuity_exit_codes(self) -> None:
        env = {**os.environ, "PYTHONPATH": _SCRIPTS_DIR}
        ok = subprocess.run(
            [
                sys.executable,
                "-m",
                "cellproof.cli",
                "--json",
                "check-vacuity",
                "--function",
                "at",
                "--params",
                '{"i":"usize","n":"usize"}',
                "--requires",
                "i < n",
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert ok.returncode == 0

        bad = subprocess.run(
            [
                sys.executable,
                "-m",
                "cellproof.cli",
                "--json",
                "check-vacuity",
                "--function",
                "bad",
                "--params",
                '{"i":"usize"}',
                "--requires",
                "i < 0",
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert bad.returncode == 1
