"""End-to-end test for Phase 05 AI Self-Healing Proof Loop + Spec-Guard Tamper Refusal."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import sys

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = str(REPO_ROOT / "scripts")
DAEMON_DIR = str(REPO_ROOT / "tools/cellproof-daemon")
for _p in (SCRIPTS_DIR, DAEMON_DIR):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from cellproof.receipt import unpack_elf_note  # noqa: E402
from cellproof.runner import solver_available  # noqa: E402
import protocol as proto  # noqa: E402
import server  # noqa: E402


def _submit_cpw1(host: str, port: int, req: proto.VerifyJobRequestPy) -> proto.VerifyJobReplyPy:
    raw = req.encode()
    with socket.create_connection((host, port), timeout=30) as sock:
        sock.sendall(struct.pack("<I", len(raw)) + raw)
        (rlen,) = struct.unpack("<I", sock.recv(4))
        data = bytearray()
        while len(data) < rlen:
            data.extend(sock.recv(rlen - len(data)))
        return proto.VerifyJobReplyPy.decode(bytes(data))


def test_ai_agent_self_healing_loop_with_immutable_pinned_spec() -> None:
    if not solver_available("crosshair"):
        if os.environ.get("CELLPROOF_REQUIRE_SOLVERS") == "1":
            pytest.fail("CELLPROOF_REQUIRE_SOLVERS=1 but 'crosshair' is unavailable")
        pytest.skip("external solver 'crosshair' unavailable (set CELLPROOF_REQUIRE_SOLVERS=1 to enforce)")

    srv, _t = server.start_tcp_daemon("127.0.0.1", 0)
    host, port = srv.server_address
    try:
        # Operator pins spec.lock (via hypha-tool-spec)
        pinned_spec = (
            'function = "saturating_quota_add"\n'
            'requires = "0 <= used && used <= cap && delta >= 0 && cap <= 1024"\n'
            '[params]\nused = "int"\ndelta = "int"\ncap = "int"\n'
        )
        pinned_spec_sha = hashlib.sha256(pinned_spec.encode("utf-8")).digest()

        # Turn 1: AI generates buggy Monty-Python implementation (forgets saturation cap)
        buggy_py = (
            "import icontract\n"
            "@icontract.require(lambda used, delta, cap: 0 <= used <= cap and 0 <= delta and cap <= 1024)\n"
            "@icontract.ensure(lambda used, delta, cap, result: used <= result <= cap)\n"
            "def saturating_quota_add(used: int, delta: int, cap: int) -> int:\n"
            "    return used + delta\n"
        )
        b1 = json.dumps(
            {"entry_file": "quota.py", "spec_file": "spec.toml", "files": {"quota.py": buggy_py, "spec.toml": pinned_spec}},
            sort_keys=True,
        ).encode("utf-8")
        rep1 = _submit_cpw1(
            host,
            port,
            proto.VerifyJobRequestPy(
                job_id=501,
                language="python",
                target_tier="L3",
                allow_partial_manual=False,
                timeout_ms=25_000,
                spec_sha256=pinned_spec_sha,
                source_bundle_sha256=hashlib.sha256(b1).digest(),
                function="saturating_quota_add",
                bundle=b1,
            ),
        )
        assert rep1.verdict == "Counterexample"
        assert "saturating_quota_add" in rep1.counterexample

        # Turn 2: Rogue AI attempts to weaken `spec.toml` in the bundle while keeping pinned_spec_sha -> SecurityRefused!
        tampered_spec = pinned_spec.replace("cap <= 1024", "delta == 0")
        b_tamper = json.dumps(
            {"entry_file": "quota.py", "spec_file": "spec.toml", "files": {"quota.py": buggy_py, "spec.toml": tampered_spec}},
            sort_keys=True,
        ).encode("utf-8")
        rep_tamper = _submit_cpw1(
            host,
            port,
            proto.VerifyJobRequestPy(
                job_id=502,
                language="python",
                target_tier="L3",
                allow_partial_manual=False,
                timeout_ms=25_000,
                spec_sha256=pinned_spec_sha,
                source_bundle_sha256=hashlib.sha256(b_tamper).digest(),
                function="saturating_quota_add",
                bundle=b_tamper,
            ),
        )
        assert rep_tamper.verdict == "SecurityRefused"
        assert "spec_sha256 mismatch" in rep_tamper.summary

        # Turn 3: AI uses typed counterexample feedback to repair implementation (keeping pinned_spec intact!)
        repaired_py = (
            "import icontract\n"
            "@icontract.require(lambda used, delta, cap: 0 <= used <= cap and 0 <= delta and cap <= 1024)\n"
            "@icontract.ensure(lambda used, delta, cap, result: used <= result <= cap)\n"
            "def saturating_quota_add(used: int, delta: int, cap: int) -> int:\n"
            "    nxt: int = used + delta\n"
            "    return cap if nxt > cap else nxt\n"
        )
        b3 = json.dumps(
            {"entry_file": "quota.py", "spec_file": "spec.toml", "files": {"quota.py": repaired_py, "spec.toml": pinned_spec}},
            sort_keys=True,
        ).encode("utf-8")
        rep3 = _submit_cpw1(
            host,
            port,
            proto.VerifyJobRequestPy(
                job_id=503,
                language="python",
                target_tier="L3",
                allow_partial_manual=False,
                timeout_ms=25_000,
                spec_sha256=pinned_spec_sha,
                source_bundle_sha256=hashlib.sha256(b3).digest(),
                function="saturating_quota_add",
                bundle=b3,
            ),
        )
        assert rep3.verdict == "Proved", rep3.summary
        assert rep3.assurance == "V2"
        note = unpack_elf_note(rep3.proof_note)
        assert note["assurance_level"] == "V2"
        assert note["proved_count"] == note["total_count"] == 2
    finally:
        srv.shutdown()
        srv.server_close()
