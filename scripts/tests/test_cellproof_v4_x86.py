"""End-to-end tests for `V4` Intel x86-64 ELF `.text` binary verification in Lean 4.

Includes the Tier-0 soundness regressions: each `fake_*` case was accepted before the hardening
(arbitrary entry state, shift flags, callee-saved ABI, generated statements, exact symbols,
metaprogramming bans and kernel replay) and must now be rejected.
"""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
_SCRIPTS_DIR = str(REPO_ROOT / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

import cellproof.adapters.x86_elf_lean as v4mod  # noqa: E402
from cellproof.adapters.x86_elf_lean import (  # noqa: E402
    build_v4_statement,
    select_symbol_block,
    verify_x86_elf_symbol_v4,
)
from cellproof.anticheat import ScanResult, scan_source  # noqa: E402
from cellproof.receipt import (  # noqa: E402
    ProofReceipt,
    compute_closure_digest,
    pack_elf_note,
    sha256_file,
    unpack_elf_note,
)
from cellproof.runner import solver_available  # noqa: E402
from cellproof.vacuity import ContractSpec  # noqa: E402


def _require_lean_lake() -> None:
    missing = [t for t in ("lake", "lean") if not solver_available(t)]
    if missing:
        if os.environ.get("CELLPROOF_REQUIRE_SOLVERS") == "1":
            pytest.fail(f"CELLPROOF_REQUIRE_SOLVERS=1 but missing solver(s): {missing}")
        pytest.skip(
            f"external solver(s) {missing} unavailable (set CELLPROOF_REQUIRE_SOLVERS=1 to enforce)"
        )

TWO_ARGS = {"a": "u64", "b": "u64"}

STANDARD_PROOF = (
    "theorem v4_proof : cellproofStatement := by\n"
    "  intro s0 a b _hpre\n"
    "  simp\n"
    "  all_goals bv_decide\n"
)


def _spec(tmp: Path, name: str, post: str, *, pre: str = "true", fuel: int = 12,
          params: str = "(a b : BitVec 64)") -> Path:
    p = tmp / f"{name}.spec.lean"
    p.write_text(
        f"@[simp] def cellproofFuel : Nat := {fuel}\n"
        f"@[simp] def cellproofPre {params} : Bool := {pre}\n"
        f"@[simp] def cellproofPost {params} : BitVec 64 := {post}\n",
        encoding="utf-8",
    )
    return p


def _proof(tmp: Path, name: str, text: str = STANDARD_PROOF) -> Path:
    p = tmp / f"{name}.proof.lean"
    p.write_text(text, encoding="utf-8")
    return p


def _asm_obj(tmp: Path, name: str, body: str) -> Path:
    src = tmp / f"{name}.s"
    src.write_text(
        ".intel_syntax noprefix\n.text\n"
        f".globl {name}\n.type {name},@function\n{name}:\n{body}\n"
        f".size {name}, .-{name}\n",
        encoding="utf-8",
    )
    obj = tmp / f"{name}.o"
    subprocess.run(
        ["clang", "-target", "x86_64-unknown-none-elf", "-c", str(src), "-o", str(obj)], check=True
    )
    return obj


def _verify(obj: Path, sym: str, spec: Path, proof: Path, contract: ContractSpec,
            thm: str = "v4_proof"):
    return verify_x86_elf_symbol_v4(obj, sym, spec, proof, thm, contract)


class TestPhase06X86BinaryVerificationV4:
    def test_real_rustc_o2_and_os_x86_64_elf_verified_at_v4_and_catches_miscompilation(
        self, tmp_path: Path
    ) -> None:
        _require_lean_lake()
        rust_src = tmp_path / "gate.rs"
        rust_src.write_text(
            "#![no_std]\n"
            "#[panic_handler]\n"
            "fn ph(_: &core::panic::PanicInfo) -> ! { loop {} }\n\n"
            "#[no_mangle]\n"
            "#[inline(never)]\n"
            'pub extern "C" fn attenuate_mask_x86(parent: u64, req: u64) -> u64 {\n'
            "    if (req & !parent) != 0 { 0 } else { req }\n"
            "}\n",
            encoding="utf-8",
        )
        spec_lean = _spec(
            tmp_path, "attenuate",
            "if (b &&& ~~~a) != 0#64 then 0#64 else b",
            pre="a != 0#64", params="(a b : BitVec 64)",
        )
        proof_lean = _proof(tmp_path, "attenuate")
        spec_toml = tmp_path / "attenuate.spec.toml"
        spec_toml.write_text(
            'function = "attenuate_mask_x86"\nrequires = "a > 0"\n[params]\na = "u64"\nb = "u64"\n',
            encoding="utf-8",
        )
        contract = ContractSpec(function="attenuate_mask_x86", params=TWO_ARGS, requires_expr="a > 0")

        rustc = str(Path.home() / ".cargo/bin/rustc")
        for opt in ("2", "s"):
            elf_obj = tmp_path / f"gate_O{opt}.o"
            subprocess.run(
                [rustc, "--crate-type=lib", "--edition=2021", "--target", "x86_64-unknown-none",
                 "-C", f"opt-level={opt}", "-C", "relocation-model=pic", "--emit=obj",
                 str(rust_src), "-o", str(elf_obj)],
                check=True,
            )
            res = _verify(elf_obj, "attenuate_mask_x86", spec_lean, proof_lean, contract)
            assert res.status == "Proved", f"-O{opt} failed: {res.raw_output}"
            assert res.assurance_level == "V4"
            assert res.artifact_path == elf_obj.as_posix()
            assert res.artifact_sha256 is not None and len(res.artifact_sha256) == 64
            bin_ob = next(o for o in res.obligations if o.kind == "binary_equiv")
            assert "elf_sha256=" in bin_ob.detail and "addr=0x" in bin_ob.detail
            assert "leanchecker" in bin_ob.solver

            fmap, csha = compute_closure_digest(tmp_path, [rust_src, spec_lean, proof_lean])
            receipt = ProofReceipt(
                target_name="attenuate_mask_x86",
                language="rust",
                assurance_level="V4",
                source_files=fmap,
                source_closure_sha256=csha,
                spec_path="attenuate.spec.toml",
                spec_sha256=sha256_file(spec_toml),
                verifier_tool=res.verifier_tool,
                verifier_version=res.verifier_version,
                proved_count=len(res.obligations),
                total_count=len(res.obligations),
                verified_ratio=1.0,
                vacuity_passed=True,
                anticheat_passed=True,
                obligations=res.obligations,
                artifact_path=elf_obj.as_posix(),
                artifact_sha256=res.artifact_sha256,
            )
            note = unpack_elf_note(pack_elf_note(receipt))
            assert note["assurance_level"] == "V4"

        # Corrupted machine semantics granting unpermitted bits must not verify.
        bad_src = tmp_path / "miscompiled.c"
        bad_src.write_text(
            "unsigned long attenuate_mask_x86(unsigned long parent, unsigned long req) {\n"
            "    return req | (~parent);\n"
            "}\n",
            encoding="utf-8",
        )
        bad_elf = tmp_path / "miscompiled.o"
        subprocess.run(
            ["clang", "-target", "x86_64-unknown-none-elf", "-O2", "-c", str(bad_src), "-o", str(bad_elf)],
            check=True,
        )
        res_bad = _verify(bad_elf, "attenuate_mask_x86", spec_lean, proof_lean, contract)
        assert res_bad.status in ("Counterexample", "Failed")
        assert res_bad.assurance_level == "V0"

    def test_clang_o2_os_v4_and_unmodeled_opcode_fails_closed(self, tmp_path: Path) -> None:
        _require_lean_lake()
        c_src = tmp_path / "clamp_quota.c"
        c_src.write_text(
            "unsigned long clamp_quota_x86(unsigned long req, unsigned long lim) {\n"
            "    return (req > lim) ? lim : req;\n"
            "}\n",
            encoding="utf-8",
        )
        spec_lean = _spec(tmp_path, "clamp", "if a > b then b else a")
        proof_lean = _proof(tmp_path, "clamp")
        contract = ContractSpec(function="clamp_quota_x86", params=TWO_ARGS, requires_expr="b <= 100000")
        for opt in ("-O2", "-Os"):
            obj = tmp_path / f"clamp_{opt[1:]}.o"
            subprocess.run(
                ["clang", "-target", "x86_64-unknown-none-elf", opt, "-c", str(c_src), "-o", str(obj)],
                check=True,
            )
            res = _verify(obj, "clamp_quota_x86", spec_lean, proof_lean, contract)
            assert res.status == "Proved", f"clang {opt} failed: {res.raw_output}"
            assert res.assurance_level == "V4"

        sys_src = tmp_path / "illegal_syscall.c"
        sys_src.write_text(
            "unsigned long clamp_quota_x86(unsigned long req, unsigned long lim) {\n"
            '    __asm__ volatile("syscall" ::: "rcx", "r11", "memory");\n'
            "    return (req > lim) ? lim : req;\n"
            "}\n",
            encoding="utf-8",
        )
        sys_obj = tmp_path / "illegal_syscall.o"
        subprocess.run(
            ["clang", "-target", "x86_64-unknown-none-elf", "-O2", "-c", str(sys_src), "-o", str(sys_obj)],
            check=True,
        )
        res_sys = _verify(sys_obj, "clamp_quota_x86", spec_lean, proof_lean, contract)
        assert res_sys.status in ("Counterexample", "Failed")
        assert res_sys.assurance_level == "V0"


class TestTier0SoundnessRegressions:
    """Every case below was accepted by CellProof V4 before Tier-0 and must now be refused."""

    contract = ContractSpec(function="f", params=TWO_ARGS, requires_expr="True")

    def test_uninitialised_register_is_not_zero(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "leak", "  mov rax, rdx\n  ret")
        res = _verify(obj, "leak", _spec(tmp_path, "leak", "0#64"), _proof(tmp_path, "leak"), self.contract)
        assert res.status in ("Failed", "Counterexample") and res.assurance_level == "V0"

    def test_shift_updates_flags(self, tmp_path: Path) -> None:
        _require_lean_lake()
        body = "  xor eax, eax\n  cmp rsi, rsi\n  shr rdi, 1\n  cmove rax, rsi\n  ret"
        obj = _asm_obj(tmp_path, "stale", body)
        bad = _verify(obj, "stale", _spec(tmp_path, "stale_bad", "b"),
                      _proof(tmp_path, "stale_bad"), self.contract)
        assert bad.status in ("Failed", "Counterexample") and bad.assurance_level == "V0"
        good = _verify(obj, "stale",
                       _spec(tmp_path, "stale_ok", "if (a >>> 1#64) == 0#64 then b else 0#64"),
                       _proof(tmp_path, "stale_ok"), self.contract)
        assert good.status == "Proved", good.raw_output

    def test_callee_saved_clobber_rejected(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "clob", "  mov rbx, 7\n  mov rax, rdi\n  ret")
        res = _verify(obj, "clob", _spec(tmp_path, "clob", "a"), _proof(tmp_path, "clob"), self.contract)
        assert res.status in ("Failed", "Counterexample") and res.assurance_level == "V0"

    def test_balanced_spill_accepted(self, tmp_path: Path) -> None:
        _require_lean_lake()
        obj = _asm_obj(tmp_path, "spill", "  push rbx\n  mov rbx, rdi\n  mov rax, rbx\n  pop rbx\n  ret")
        res = _verify(obj, "spill", _spec(tmp_path, "spill", "a"), _proof(tmp_path, "spill"), self.contract)
        assert res.status == "Proved", res.raw_output

    def test_rsp_write_fails_closed(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "rspw", "  sub rsp, 8\n  add rsp, 8\n  mov rax, rdi\n  ret")
        res = _verify(obj, "rspw", _spec(tmp_path, "rspw", "a"), _proof(tmp_path, "rspw"), self.contract)
        assert res.status in ("Failed", "Counterexample")

    def test_proof_cannot_choose_its_statement(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "leak2", "  mov rax, rdx\n  ret")
        sneaky = (
            "def otherProg : List Instr := [ .mov .w64 .rax (.imm 0#64), .ret ]\n"
            "theorem v4_proof (s0 : MachineState) (a b : BitVec 64) :\n"
            "    runSysV2 otherProg 4 s0 a b = (true, 0#64) := by\n"
            "  simp\n"
        )
        res = _verify(obj, "leak2", _spec(tmp_path, "leak2", "0#64"),
                      _proof(tmp_path, "leak2", sneaky), self.contract)
        assert res.status == "Failed" and res.assurance_level == "V0"

    def test_metaprogramming_blocked_lexically(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "evil", "  mov rax, rdi\n  ret")
        res = _verify(obj, "evil", _spec(tmp_path, "evil", "42#64"),
                      _proof(tmp_path, "evil", EVIL_PROOF), self.contract)
        assert res.status == "AntiCheatBlocked"

    def test_kernel_replay_catches_skip_kernel_tc(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        # Simulate a lexical-scan bypass: only `leanchecker` stands between the exploit and V4.
        monkeypatch.setattr(v4mod, "scan_file", lambda *_a, **_k: ScanResult(passed=True, violations=()))
        obj = _asm_obj(tmp_path, "evil2", "  mov rax, rdi\n  ret")
        res = _verify(obj, "evil2", _spec(tmp_path, "evil2", "42#64"),
                      _proof(tmp_path, "evil2", EVIL_PROOF), self.contract)
        assert res.status == "AntiCheatBlocked", res.raw_output
        assert "kernel replay" in res.raw_output

    def test_spec_precondition_must_accept_toml_witness(self, tmp_path: Path) -> None:
        obj = _asm_obj(tmp_path, "idf", "  mov rax, rdi\n  ret")
        contract = ContractSpec(function="idf", params=TWO_ARGS, requires_expr="a > 5")
        # Lean precondition contradicts the toml one: the Z3 witness (a > 5) fails `a == 0`.
        res = _verify(obj, "idf", _spec(tmp_path, "idf", "a", pre="a == 0#64"),
                      _proof(tmp_path, "idf"), contract)
        assert res.status == "Failed" and res.assurance_level == "V0"


EVIL_PROOF = (
    "set_option debug.skipKernelTC true in\n"
    "run_cmd Lean.Elab.Command.liftCoreM do\n"
    "  Lean.addDecl (Lean.Declaration.thmDecl { name := `evilFalse, levelParams := [], "
    "type := Lean.mkConst ``False, value := Lean.mkConst ``True.intro })\n"
    "theorem v4_proof : cellproofStatement := (evilFalse).elim\n"
)


class TestSymbolSelection:
    DISASM = (
        "0000000000000000 <attenuate_rights_mask_v2>:\n"
        "   0:\t48 89 f8             \tmov    rax,rdi\n"
        "   3:\tc3                   \tret\n"
        "0000000000000010 <_ZN9hello_pkg21attenuate_rights_mask17h0123456789abcdefE>:\n"
        "  10:\t48 89 f0             \tmov    rax,rsi\n"
        "  13:\tc3                   \tret\n"
    )
    DEMANGLED = (
        "0000000000000000 <attenuate_rights_mask_v2>:\n"
        "   0:\t48 89 f8             \tmov    rax,rdi\n"
        "   3:\tc3                   \tret\n"
        "0000000000000010 <hello_pkg::attenuate_rights_mask::h0123456789abcdef>:\n"
        "  10:\t48 89 f0             \tmov    rax,rsi\n"
        "  13:\tc3                   \tret\n"
    )

    def test_substring_is_refused(self) -> None:
        with pytest.raises(ValueError, match="exact match"):
            select_symbol_block(self.DISASM, "attenuate_rights_mask", self.DEMANGLED)

    def test_demangled_path_selects_exactly(self) -> None:
        name, insns = select_symbol_block(self.DISASM, "hello_pkg::attenuate_rights_mask", self.DEMANGLED)
        assert name.startswith("_ZN9hello_pkg") and insns[0][0] == 0x10

    def test_duplicate_names_are_ambiguous(self) -> None:
        dup = self.DISASM + self.DISASM.replace("0000000000000000 <", "0000000000000020 <").replace(
            "0000000000000010 <", "0000000000000030 <")
        with pytest.raises(ValueError, match="ambiguous"):
            select_symbol_block(dup, "attenuate_rights_mask_v2")


def test_statement_quantifies_entry_state() -> None:
    stmt = build_v4_statement(2)
    assert "∀ (s0 : CellProofX86.MachineState) (a0 a1 : BitVec 64)" in stmt
    assert "entryState s0 with rdi := a0, rsi := a1" in stmt


@pytest.mark.parametrize(
    "snippet",
    [
        "run_cmd pure ()",
        "set_option debug.skipKernelTC true in\ntheorem x : True := trivial",
        "macro \"x\" : term => `(1)",
        "#eval 1",
        "import Mathlib",
        "theorem t : True := by\n  run_tac pure ()\n  trivial\nopen Lean in def e := Environment",
    ],
)
def test_lean_meta_bans(snippet: str) -> None:
    assert not scan_source(snippet, "lean4").passed


def test_lean_allowed_options_pass() -> None:
    ok = "import Std.Tactic.BVDecide\nset_option maxHeartbeats 400000 in\ntheorem t : True := trivial\n"
    assert scan_source(ok, "lean4").passed
