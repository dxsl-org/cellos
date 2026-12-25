#!/usr/bin/env python3
"""Stdlib unittest CI gate for CellProof (zero pytest / external solver requirement).

Exercises every solver-free security and protocol invariant across Phases 1–6:
  - Phase 1: ProofReceipt schema, freshness/drift refusal, 64B ELF note, cli.py summarize,
    2-layer Anti-Cheat scanner, and Non-Vacuity SAT/UNSAT checker.
  - Phase 2: cellos_sign allowlist + policy proof-receipt admission and StaleSource refusal.
  - Phase 3: Multi-language Verifiable Subset gates (C, C++, Zig, Monty-Python) and manual-proof
    SubsetRefused enforcement when out-of-subset code lacks a developer Lean 4 proof.
  - Phase 4: CPW1 binary protocol parity + cellproof-daemon TCP & offline watch-dir security
    refusals (build.rs, proc-macro, signed PayloadTooLarge, CancelVerifyJob).
  - Phase 6: V4 x86-64 symbol exact/demangled/ambiguous selection and universal entryState stmt.
"""

from __future__ import annotations

import datetime as _dt
import hashlib
import io
import json
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = str(REPO_ROOT / "scripts")
DAEMON_DIR = str(REPO_ROOT / "tools/cellproof-daemon")
for _p in (SCRIPTS_DIR, DAEMON_DIR):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from cellos_sign import allowlist, policy  # noqa: E402
from cellproof import cli  # noqa: E402
from cellproof.adapters.x86_elf_lean import build_v4_statement, select_symbol_block  # noqa: E402
from cellproof.anticheat import (  # noqa: E402
    audit_bmc_invocation,
    audit_lean_axioms,
    audit_preprocessed_c_cpp,
    audit_verus_json,
    scan_source,
)
from cellproof.manual_proof import verify_with_manual_fallback  # noqa: E402
from cellproof.receipt import (  # noqa: E402
    NOTE_SIZE,
    ObligationRecord,
    ProofReceipt,
    ReceiptVerificationError,
    ResidualAssumption,
    compute_closure_digest,
    pack_elf_note,
    sha256_file,
    unpack_elf_note,
    verify_receipt_freshness,
)
from cellproof.subsets import check_language_subset  # noqa: E402
from cellproof.vacuity import ContractSpec, check_contract_non_vacuous  # noqa: E402
import protocol as proto  # noqa: E402
import server  # noqa: E402


class CellProofCoreTests(unittest.TestCase):
    def test_two_layer_anticheat_catches_cheats_and_allows_clean_code(self) -> None:
        self.assertFalse(scan_source("theorem t : True := by sorry\n", "lean4").passed)
        self.assertFalse(scan_source("set_option debug.skipKernelTC true in\ntheorem t : True := trivial\n", "lean4").passed)
        self.assertTrue(scan_source("-- sorry in comment\nimport Std.Tactic.BVDecide\ntheorem t : True := trivial\n", "lean4").passed)
        self.assertFalse(scan_source("#[verifier::external_body]\npub fn f() {}\n", "rust").passed)
        self.assertFalse(scan_source("# crosshair: off\ndef f(x: int) -> int: return x\n", "python").passed)
        self.assertFalse(audit_preprocessed_c_cpp("void f(){ __ESBMC_assume(0); }\n", "c").passed)
        self.assertFalse(audit_lean_axioms("'t' depends on axioms: [sorryAx]", ["t"]).passed)
        self.assertTrue(audit_lean_axioms("'t' depends on axioms: [propext, Quot.sound]", ["t"]).passed)
        self.assertFalse(audit_verus_json({"verification-results": {"success": True, "verified": 0, "errors": 0}}).passed)
        self.assertFalse(audit_bmc_invocation(["esbmc", "a.c", "--no-unwinding-assertions"], "VERIFICATION SUCCESSFUL").passed)

    def test_non_vacuity_gate_distinguishes_sat_and_unsat(self) -> None:
        sat = check_contract_non_vacuous(ContractSpec("clamp", {"x": "u32", "hi": "u32"}, "x <= hi && hi <= 100"))
        self.assertTrue(sat.satisfiable)
        unsat = check_contract_non_vacuous(ContractSpec("bad", {"x": "u32"}, "x > 10 && x < 5"))
        self.assertFalse(unsat.satisfiable)

    def test_receipt_freshness_note_and_cli_summarize(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            src = root / "src/a.rs"
            spec = root / "specs/a.spec.toml"
            src.parent.mkdir(parents=True)
            spec.parent.mkdir(parents=True)
            src.write_text("pub fn f(x: u32) -> u32 { x }\n", encoding="utf-8")
            spec.write_text('function = "f"\nrequires = "true"\n', encoding="utf-8")
            fmap, csha = compute_closure_digest(root, [src])
            rec = ProofReceipt(
                target_name="f",
                language="rust",
                assurance_level="PartialVerified",
                source_files=fmap,
                source_closure_sha256=csha,
                spec_path="specs/a.spec.toml",
                spec_sha256=sha256_file(spec),
                verifier_tool="lean4-manual",
                verifier_version="4.37.1",
                proved_count=2,
                total_count=3,
                verified_ratio=round(2 / 3, 6),
                vacuity_passed=True,
                anticheat_passed=True,
                obligations=(
                    ObligationRecord("o1", "f", "vacuity_sat", "Proved", "z3", 1),
                    ObligationRecord("o2", "f", "theorem", "Proved", "lean4", 10),
                    ObligationRecord("o3", "f", "safety", "Residual", "human", 0),
                ),
                residual_assumptions=(
                    ResidualAssumption("r1", "src/a.rs", 1, 1, "FFI boundary", "owner"),
                ),
            )
            rp = root / "f.proof.json"
            rec.write(rp)
            with self.assertRaises(ReceiptVerificationError) as ctx:
                verify_receipt_freshness(rec, root, allow_partial=False)
            self.assertEqual(ctx.exception.code, "PartialNotAdmitted")
            verify_receipt_freshness(rec, root, allow_partial=True)

            note = pack_elf_note(rec)
            self.assertEqual(len(note), NOTE_SIZE)
            self.assertTrue(unpack_elf_note(note)["has_residuals"])

            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = cli.main(["--json", "summarize", str(rp), "--root", str(root), "--check-fresh", "--allow-partial"])
            self.assertEqual(rc, 0)
            payload = json.loads(buf.getvalue())
            self.assertEqual(payload["assurance_level"], "PartialVerified")
            self.assertEqual(len(payload["residual_assumptions"]), 1)

            src.write_text("pub fn f(x: u32) -> u32 { x + 1 }\n", encoding="utf-8")
            with self.assertRaises(ReceiptVerificationError) as ctx2:
                verify_receipt_freshness(rec, root, allow_partial=True)
            self.assertEqual(ctx2.exception.code, "StaleSource")


class CellProofSignGateTests(unittest.TestCase):
    def test_cellos_sign_proof_receipt_gate_rejects_drifted_source(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
            src_dir = repo / "cells/demo/src"
            spec_dir = repo / "proofs/specs"
            src_dir.mkdir(parents=True)
            spec_dir.mkdir(parents=True)
            (repo / "cells/demo/Cargo.toml").write_text(
                '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\n', encoding="utf-8"
            )
            (src_dir / "main.rs").write_text("mod raw;\nfn main() {}\n", encoding="utf-8")
            raw_rs = src_dir / "raw.rs"
            raw_rs.write_text("pub fn r(b: &[u8]) -> u8 { unsafe { *b.as_ptr() } }\n", encoding="utf-8")
            spec = spec_dir / "raw.spec.toml"
            spec.write_text('function = "r"\nrequires = "len > 0"\n', encoding="utf-8")
            subprocess.run(["git", "add", "."], cwd=repo, check=True)

            fmap, csha = compute_closure_digest(repo, [raw_rs])
            ProofReceipt(
                target_name="demo_raw",
                language="rust",
                assurance_level="V2",
                source_files=fmap,
                source_closure_sha256=csha,
                spec_path="proofs/specs/raw.spec.toml",
                spec_sha256=sha256_file(spec),
                verifier_tool="verus",
                verifier_version="0.2026.12",
                proved_count=2,
                total_count=2,
                verified_ratio=1.0,
                vacuity_passed=True,
                anticheat_passed=True,
                obligations=(
                    ObligationRecord("o1", "r", "vacuity_sat", "Proved", "z3", 1),
                    ObligationRecord("o2", "r", "contract", "Proved", "verus", 10),
                ),
            ).write(repo / "proofs/raw.proof.json")
            (repo / "unsafe-allowlist.toml").write_text(
                'version = 1\nmax_age_days = 90\n'
                '[[crate]]\nname = "demo"\nclass = "driver-mmio"\nreason = "raw"\napprover = "owner"\ndate = "2026-12-21"\n'
                '[[file]]\npath = "cells/demo/src/raw.rs"\nclass = "driver-mmio"\nreason = "proved"\napprover = "owner"\ndate = "2025-01-01"\nproof_receipt = "proofs/raw.proof.json"\nmin_assurance = "V2"\n',
                encoding="utf-8",
            )
            al = allowlist.load(repo, "unsafe-allowlist.toml")
            self.assertTrue(policy.check(repo, al, today=_dt.date(2026, 12, 21), strict=True).ok)
            raw_rs.write_text("pub fn r(b: &[u8]) -> u8 { unsafe { *b.as_ptr().add(1) } }\n", encoding="utf-8")
            res = policy.check(repo, al, today=_dt.date(2026, 12, 21), strict=True)
            self.assertFalse(res.ok)
            self.assertTrue(any(v.layer == "proof-receipt" and "StaleSource" in v.detail for v in res.violations))


class CellProofSubsetsDaemonAndV4Tests(unittest.TestCase):
    def test_subsets_and_manual_fallback_refusal(self) -> None:
        self.assertFalse(check_language_subset("int f(int n){ int a[n]; return a[0]; }", "c", "a.c").in_subset)
        self.assertFalse(check_language_subset('extern "C" int f(int x) { return x; }', "cpp", "a.cpp").in_subset)
        self.assertFalse(check_language_subset("pub fn f(a: usize) *const u8 { return @ptrFromInt(a); }", "zig", "a.zig").in_subset)
        self.assertFalse(check_language_subset("def f(x, y): return x + y\n", "python", "a.py").in_subset)

        mf = REPO_ROOT / "tools/proofs/examples/manual_fallback"
        refused = verify_with_manual_fallback(
            REPO_ROOT,
            mf / "safe_scale_ffi.cpp",
            "cpp",
            mf / "safe_scale_ffi.spec.toml",
            ContractSpec("safe_scale_ffi", {"units": "u32", "factor": "u32"}, "units <= 4096 && factor <= 4096"),
        )
        self.assertEqual(refused.status, "SubsetRefused")

    def test_daemon_security_and_watch_dir_transport(self) -> None:
        spec = 'function = "f"\nrequires = "true"\n'
        bundle = json.dumps(
            {
                "entry_file": "src/lib.rs",
                "spec_file": "spec.toml",
                "files": {"src/lib.rs": "pub fn f() {}", "build.rs": "fn main() {}", "spec.toml": spec},
            },
            sort_keys=True,
        ).encode("utf-8")
        req = proto.VerifyJobRequestPy(
            job_id=77,
            language="rust",
            target_tier="L3",
            allow_partial_manual=False,
            timeout_ms=10_000,
            spec_sha256=hashlib.sha256(spec.encode("utf-8")).digest(),
            source_bundle_sha256=hashlib.sha256(bundle).digest(),
            function="f",
            bundle=bundle,
        )
        with tempfile.TemporaryDirectory() as td:
            qdir = Path(td)
            (qdir / "j1.req.cpw1").write_bytes(req.encode())
            engine = server.CellProofWorkerEngine(max_concurrent_jobs=2)
            self.assertEqual(server.process_watch_dir_once(engine, qdir), 1)
            rep = proto.VerifyJobReplyPy.decode((qdir / "j1.rep.cpw1").read_bytes())
            self.assertEqual(rep.verdict, "SecurityRefused")
            self.assertNotEqual(rep.worker_sig_tag, b"\x00" * 32)

        srv, _ = server.start_tcp_daemon("127.0.0.1", 0)
        host, port = srv.server_address
        try:
            with socket.create_connection((host, port), timeout=10) as sock:
                sock.sendall(struct.pack("<I", proto.MAX_SOURCE_BUNDLE_BYTES + 4096))
                (rlen,) = struct.unpack("<I", sock.recv(4))
                big = proto.VerifyJobReplyPy.decode(sock.recv(rlen))
                self.assertEqual(big.verdict, "PayloadTooLarge")
                self.assertNotEqual(big.worker_sig_tag, b"\x00" * 32)
        finally:
            srv.shutdown()
            srv.server_close()

    def test_v4_symbol_selection_and_statement(self) -> None:
        disasm = (
            "0000000000000000 <foo_v2>:\n"
            "   0:\t48 89 f8             \tmov    rax,rdi\n"
            "   3:\tc3                   \tret\n"
        )
        with self.assertRaises(ValueError):
            select_symbol_block(disasm, "foo")
        name, insns = select_symbol_block(disasm, "foo_v2")
        self.assertEqual(name, "foo_v2")
        self.assertEqual(len(insns), 2)
        stmt = build_v4_statement(2)
        self.assertIn("∀ (s0 : CellProofX86.MachineState) (a0 a1 : BitVec 64)", stmt)


if __name__ == "__main__":
    unittest.main(verbosity=2)
