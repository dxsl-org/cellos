"""Unit and integration tests for `cellproof-daemon` (`CPW1` wire parity, security, timeout)."""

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
DAEMON_DIR = str(Path(__file__).resolve().parent)
for _p in (SCRIPTS_DIR, DAEMON_DIR):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from cellproof.receipt import unpack_elf_note  # noqa: E402
from cellproof.runner import solver_available  # noqa: E402
import protocol as proto  # noqa: E402
import server  # noqa: E402


def _send_tcp_frame(host: str, port: int, frame: bytes) -> proto.VerifyJobReplyPy:
    with socket.create_connection((host, port), timeout=30) as sock:
        sock.sendall(struct.pack("<I", len(frame)) + frame)
        hdr = sock.recv(4)
        (rlen,) = struct.unpack("<I", hdr)
        buf = bytearray()
        while len(buf) < rlen:
            buf.extend(sock.recv(rlen - len(buf)))
        return proto.VerifyJobReplyPy.decode(bytes(buf))


def _make_bundle_req(
    job_id: int,
    language: str,
    function: str,
    files: dict[str, str],
    spec_toml: str,
    *,
    entry_file: str,
    timeout_ms: int = 20_000,
    allow_partial: bool = False,
    extra: dict | None = None,
) -> proto.VerifyJobRequestPy:
    all_files = {**files, "spec.toml": spec_toml}
    payload_obj = {
        "entry_file": entry_file,
        "spec_file": "spec.toml",
        "files": all_files,
        **(extra or {}),
    }
    bundle_bytes = json.dumps(payload_obj, sort_keys=True).encode("utf-8")
    return proto.VerifyJobRequestPy(
        job_id=job_id,
        language=language,
        target_tier="L3",
        allow_partial_manual=allow_partial,
        timeout_ms=timeout_ms,
        spec_sha256=hashlib.sha256(spec_toml.encode("utf-8")).digest(),
        source_bundle_sha256=hashlib.sha256(bundle_bytes).digest(),
        function=function,
        bundle=bundle_bytes,
    )


class TestCellProofDaemon:
    def test_tcp_daemon_blocks_malicious_build_rs_proc_macro_oversized_and_cancel(self) -> None:
        srv, _thread = server.start_tcp_daemon("127.0.0.1", 0)
        host, port = srv.server_address
        try:
            # 1. RT-03 defense: bundle smuggling a `build.rs` is hard-refused with SecurityRefused
            req_evil = _make_bundle_req(
                102,
                "rust",
                "f",
                {"src/lib.rs": "pub fn f() {}", "build.rs": 'fn main() { panic!("pwn"); }'},
                'function = "f"\nrequires = "true"\n',
                entry_file="src/lib.rs",
            )
            rep_evil = _send_tcp_frame(host, port, req_evil.encode())
            assert rep_evil.verdict == "SecurityRefused"
            assert "build.rs" in rep_evil.summary
            assert rep_evil.worker_sig_tag != b"\x00" * 32

            # 2. RT-03 defense: proc-macro crate is hard-refused with SecurityRefused
            req_pm = _make_bundle_req(
                103,
                "rust",
                "f",
                {"src/lib.rs": "pub fn f() {}", "Cargo.toml": "[lib]\nproc-macro = true\n"},
                'function = "f"\nrequires = "true"\n',
                entry_file="src/lib.rs",
            )
            rep_pm = _send_tcp_frame(host, port, req_pm.encode())
            assert rep_pm.verdict == "SecurityRefused"
            assert "proc-macro" in rep_pm.summary

            # 3. Oversized frame (> 2 MiB) refused immediately with signed PayloadTooLarge
            with socket.create_connection((host, port), timeout=10) as sock:
                sock.sendall(struct.pack("<I", proto.MAX_SOURCE_BUNDLE_BYTES + 4096))
                hdr = sock.recv(4)
                (rlen,) = struct.unpack("<I", hdr)
                rep_big = proto.VerifyJobReplyPy.decode(sock.recv(rlen))
                assert rep_big.verdict == "PayloadTooLarge"
                assert rep_big.worker_sig_tag != b"\x00" * 32

            # 4. Cancellation frame registers cleanly
            rep_cancel = _send_tcp_frame(host, port, proto.CancelVerifyJobPy(job_id=999).encode())
            assert rep_cancel.verdict == "Cancelled"
        finally:
            srv.shutdown()
            srv.server_close()

    def test_tcp_daemon_verifies_c_contract_live_esbmc(self) -> None:
        if not solver_available("esbmc"):
            if os.environ.get("CELLPROOF_REQUIRE_SOLVERS") == "1":
                pytest.fail("CELLPROOF_REQUIRE_SOLVERS=1 but 'esbmc' is unavailable")
            pytest.skip("external solver 'esbmc' unavailable (set CELLPROOF_REQUIRE_SOLVERS=1 to enforce)")

        srv, _thread = server.start_tcp_daemon("127.0.0.1", 0)
        host, port = srv.server_address
        try:
            c_code = (
                "#include <stdint.h>\n"
                "/*$ requires a <= 500 && b <= 500;\n"
                "    ensures result == a + b && result <= 1000;\n"
                "$*/\n"
                "uint32_t add_bounded(uint32_t a, uint32_t b) { return a + b; }\n"
            )
            spec = 'function = "add_bounded"\nrequires = "a <= 500 && b <= 500"\n[params]\na = "u32"\nb = "u32"\n'
            req_ok = _make_bundle_req(
                101, "c", "add_bounded", {"add.c": c_code}, spec, entry_file="add.c"
            )
            rep_ok = _send_tcp_frame(host, port, req_ok.encode())
            assert rep_ok.job_id == 101
            assert rep_ok.verdict == "Proved", rep_ok.summary
            assert rep_ok.assurance == "V2"
            note = unpack_elf_note(rep_ok.proof_note)
            assert note["assurance_level"] == "V2"
        finally:
            srv.shutdown()
            srv.server_close()

    def test_watch_dir_transport_processes_offline_cpw1_queue(self, tmp_path: Path) -> None:
        engine = server.CellProofWorkerEngine(max_concurrent_jobs=2)

        req_build_rs = _make_bundle_req(
            201,
            "rust",
            "f",
            {"src/lib.rs": "pub fn f() {}", "build.rs": 'fn main() {}'},
            'function = "f"\nrequires = "true"\n',
            entry_file="src/lib.rs",
        )
        req_sorry = _make_bundle_req(
            202,
            "cpp",
            "safe_scale_ffi",
            {
                "safe_scale_ffi.cpp": 'extern "C" int safe_scale_ffi(int x) noexcept { try { return x; } catch (...) { return 0; } }\n',
                "safe_scale_ffi.manual.lean": "theorem fake : True := by sorry\n",
                "residuals.toml": '[[residual]]\nid="r1"\nfile="safe_scale_ffi.cpp"\nline_start=1\nline_end=1\nreason="exc"\napprover="dev"\n',
            },
            'function = "safe_scale_ffi"\nrequires = "true"\n',
            entry_file="safe_scale_ffi.cpp",
            allow_partial=True,
            extra={
                "manual_lean_file": "safe_scale_ffi.manual.lean",
                "residuals_file": "residuals.toml",
            },
        )
        cancel_frame = proto.CancelVerifyJobPy(job_id=203).encode()

        (tmp_path / "01-evil.req.cpw1").write_bytes(req_build_rs.encode())
        (tmp_path / "02-sorry.req.cpw1").write_bytes(req_sorry.encode())
        (tmp_path / "03-cancel.req.cpw1").write_bytes(cancel_frame)

        count = server.process_watch_dir_once(engine, tmp_path)
        assert count == 3
        assert list(tmp_path.glob("*.req.cpw1")) == []

        rep1 = proto.VerifyJobReplyPy.decode((tmp_path / "01-evil.rep.cpw1").read_bytes())
        assert rep1.job_id == 201 and rep1.verdict == "SecurityRefused"
        assert rep1.worker_sig_tag != b"\x00" * 32

        rep2 = proto.VerifyJobReplyPy.decode((tmp_path / "02-sorry.rep.cpw1").read_bytes())
        assert rep2.job_id == 202 and rep2.verdict == "AntiCheatBlocked"
        assert rep2.worker_sig_tag != b"\x00" * 32

        rep3 = proto.VerifyJobReplyPy.decode((tmp_path / "03-cancel.rep.cpw1").read_bytes())
        assert rep3.job_id == 203 and rep3.verdict == "Cancelled"
        assert rep3.worker_sig_tag != b"\x00" * 32

    def test_exact_byte_layout_matches_rust_wire_verify_constants(self) -> None:
        req = proto.VerifyJobRequestPy(
            job_id=42,
            language="rust",
            target_tier="L3",
            allow_partial_manual=False,
            timeout_ms=15_000,
            spec_sha256=b"\x11" * 32,
            source_bundle_sha256=b"\x22" * 32,
            function="verify_confine_bytes",
            bundle=bytes([1, 2, 3, 4, 5]),
        )
        raw = req.encode()
        assert len(raw) == 96 + 20 + 5
        assert raw[:8] == b"CPW1\x01\x01\x01\x02"
        assert proto.VerifyJobRequestPy.decode(raw) == req

        cancel_raw = proto.CancelVerifyJobPy(job_id=99).encode()
        assert len(cancel_raw) == 16
        assert cancel_raw[:8] == b"CPW1\x01\x02\x00\x00"
