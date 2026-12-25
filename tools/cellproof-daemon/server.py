#!/usr/bin/env python3
"""Sandboxed CellProof Worker Daemon serving C2C `CPW1` verification jobs (TCP + watch-dir)."""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import socketserver
import struct
import sys
import tempfile
import threading
import time
import tomllib

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = str(REPO_ROOT / "scripts")
DAEMON_DIR = str(Path(__file__).resolve().parent)
for _p in (SCRIPTS_DIR, DAEMON_DIR):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from cellproof.adapters.cn_cerberus import verify_c_cn_contract  # noqa: E402
from cellproof.adapters.crosshair_dafny import verify_python_monty  # noqa: E402
from cellproof.adapters.esbmc import verify_c_cpp_esbmc  # noqa: E402
from cellproof.adapters.zean_lean import verify_zig_zean_lean  # noqa: E402
from cellproof.anticheat import audit_verus_json, scan_file, strip_lean_noncode  # noqa: E402
from cellproof.manual_proof import verify_with_manual_fallback  # noqa: E402
from cellproof.receipt import (  # noqa: E402
    NOTE_SIZE,
    ObligationRecord,
    ProofReceipt,
    compute_closure_digest,
    pack_elf_note,
    sha256_bytes,
    sha256_file,
)
from cellproof.runner import RunnerLimits, run_bounded  # noqa: E402
from cellproof.vacuity import ContractSpec, check_contract_non_vacuous  # noqa: E402
import protocol as proto  # noqa: E402

DEFAULT_WORKER_KEY = b"cellproof-dev-worker-hmac-key-v1"
_PROC_MACRO_RE = re.compile(r"proc-macro\s*=\s*true")
_LEAN_THEOREM_RE = re.compile(r"\btheorem\s+([A-Za-z_][A-Za-z0-9_']*)\b")


def _discover_lean_theorems(lean_text: str) -> tuple[str, ...]:
    stripped = strip_lean_noncode(lean_text)
    ns_stack: list[str] = []
    seen: list[str] = []
    tok_re = re.compile(
        r"\b(namespace|section|end|theorem)\s+([A-Za-z_][A-Za-z0-9_'.]*)"
    )
    scope_kinds: list[tuple[str, str]] = []
    for kind, ident in tok_re.findall(stripped):
        if kind == "namespace":
            parts = [p for p in ident.split(".") if p]
            ns_stack.extend(parts)
            scope_kinds.append(("ns", ident))
        elif kind == "section":
            scope_kinds.append(("sec", ident))
        elif kind == "end":
            if scope_kinds:
                sk, sname = scope_kinds.pop()
                if sk == "ns":
                    n_pop = len([p for p in sname.split(".") if p])
                    if n_pop <= len(ns_stack):
                        del ns_stack[-n_pop:]
                    else:
                        ns_stack.clear()
        elif kind == "theorem":
            fq = ".".join((*ns_stack, ident)) if ns_stack else ident
            if fq not in seen:
                seen.append(fq)
    return tuple(seen)


def _safe_rel_path(rel: str) -> str | None:
    if not rel or rel.startswith("/") or "\\" in rel or "\x00" in rel:
        return None
    parts = rel.split("/")
    if any(p in ("", ".", "..") for p in parts):
        return None
    return rel


def _security_audit_bundle_files(files: dict[str, str]) -> str | None:
    """RT-03 defense: refuse arbitrary `build.rs`, `proc-macro = true`, or path traversal."""
    if not files:
        return "empty source bundle"
    for raw_name, content in files.items():
        clean = _safe_rel_path(raw_name)
        if clean is None:
            return f"unsafe relative path in bundle: {raw_name!r}"
        base = Path(clean).name
        if base == "build.rs":
            return "untrusted build.rs execution is forbidden on verification worker"
        if base == "Cargo.toml" and _PROC_MACRO_RE.search(content):
            return "untrusted proc-macro crates are forbidden on verification worker"
    return None


def _sign_reply_tag(worker_key: bytes, job_id: int, verdict: str, note: bytes) -> bytes:
    msg = struct.pack("<Q", job_id) + verdict.encode("utf-8") + note
    return hmac.new(worker_key, msg, hashlib.sha256).digest()


def _verify_rust_verus_file(
    src_path: Path, contract: ContractSpec, lim: RunnerLimits
) -> tuple[str, str, tuple[ObligationRecord, ...], str]:
    ac = scan_file(src_path, language="rust")
    if not ac.passed:
        return (
            "AntiCheatBlocked",
            "V0",
            (),
            "; ".join(f"{v.rule_id}@{v.line}: {v.message}" for v in ac.violations),
        )
    vac = check_contract_non_vacuous(contract)
    if not vac.satisfiable:
        return ("VacuousSpec", "V0", (), vac.reason)

    out = run_bounded(
        ["verus", "--crate-type=lib", "--output-json", str(src_path)],
        limits=lim,
        extra_env={"RUSTUP_TOOLCHAIN": "1.100.1-x86_64-unknown-linux-gnu"},
    )
    if out.status == "ToolUnavailable":
        return ("ToolUnavailable", "V0", (), out.stderr)
    if out.status == "Timeout":
        return (
            "Timeout",
            "V0",
            (ObligationRecord(f"{contract.function}::verus", contract.function, "contract", "Timeout", "verus", out.elapsed_ms),),
            "Verus timed out",
        )
    idx = out.stdout.find("{")
    report = json.loads(out.stdout[idx:]) if idx >= 0 else {}
    if out.status == "Success" and audit_verus_json(report).passed:
        obs = (
            ObligationRecord(f"{contract.function}::vacuity_sat", contract.function, "vacuity_sat", "Proved", vac.engine, 1),
            ObligationRecord(f"{contract.function}::verus_contract", contract.function, "contract", "Proved", "verus+z3", out.elapsed_ms),
        )
        return ("Proved", "V2", obs, "Verus verification succeeded")
    return (
        "Counterexample",
        "V0",
        (ObligationRecord(f"{contract.function}::verus_contract", contract.function, "contract", "Counterexample", "verus+z3", out.elapsed_ms),),
        (out.stderr + "\n" + out.stdout).strip()[-480:],
    )


class CellProofWorkerEngine:
    """Bounded, thread-safe verification engine executing jobs inside isolated tempdirs."""

    def __init__(
        self,
        max_concurrent_jobs: int = 4,
        worker_key: bytes = DEFAULT_WORKER_KEY,
    ) -> None:
        self._sem = threading.BoundedSemaphore(max_concurrent_jobs)
        self._worker_key = worker_key
        self._cancelled: set[int] = set()
        self._lock = threading.Lock()

    def cancel_job(self, job_id: int) -> None:
        with self._lock:
            self._cancelled.add(job_id)

    def _is_cancelled(self, job_id: int) -> bool:
        with self._lock:
            return job_id in self._cancelled

    def execute_job(self, req: proto.VerifyJobRequestPy) -> proto.VerifyJobReplyPy:
        t0 = time.monotonic_ns()
        empty_note = b"\x00" * NOTE_SIZE

        def _finish(
            verdict: str,
            assurance: str,
            obs: tuple[ObligationRecord, ...],
            summary: str,
            cex: str = "",
            note: bytes = empty_note,
            residuals_n: int = 0,
        ) -> proto.VerifyJobReplyPy:
            elapsed = max(0, (time.monotonic_ns() - t0) // 1_000_000)
            proved_n = sum(1 for o in obs if o.status == "Proved")
            total_n = len(obs)
            wire_obs = tuple(
                proto.ObligationStatusRecordPy(
                    function=o.function,
                    kind=o.kind,
                    status=o.status,
                    elapsed_ms=o.elapsed_ms,
                    solver=o.solver,
                    detail=o.detail[: proto.MAX_DETAIL_BYTES],
                )
                for o in obs[: proto.MAX_OBLIGATIONS]
            )
            tag = _sign_reply_tag(self._worker_key, req.job_id, verdict, note)
            return proto.VerifyJobReplyPy(
                job_id=req.job_id,
                verdict=verdict,
                assurance=assurance,
                proved_count=proved_n,
                total_count=total_n,
                residual_count=residuals_n,
                elapsed_ms=elapsed,
                summary=summary[: proto.MAX_DETAIL_BYTES],
                counterexample=cex[: proto.MAX_DETAIL_BYTES],
                proof_note=note,
                worker_sig_tag=tag,
                obligations=wire_obs,
            )

        if self._is_cancelled(req.job_id):
            return _finish("Cancelled", "V0", (), "job cancelled before execution")

        # Validate bundle digest
        actual_bundle_sha = bytes.fromhex(sha256_bytes(req.bundle))
        if actual_bundle_sha != req.source_bundle_sha256:
            return _finish("SecurityRefused", "V0", (), "source_bundle_sha256 mismatch")

        try:
            bundle_obj = json.loads(req.bundle.decode("utf-8"))
            if not isinstance(bundle_obj, dict) or not isinstance(bundle_obj.get("files"), dict):
                return _finish("Failed", "V0", (), "bundle must be JSON object with 'files' map")
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            return _finish("Failed", "V0", (), f"invalid JSON source bundle: {exc}")

        files_map: dict[str, str] = {str(k): str(v) for k, v in bundle_obj["files"].items()}
        sec_err = _security_audit_bundle_files(files_map)
        if sec_err is not None:
            return _finish("SecurityRefused", "V0", (), sec_err)

        with self._sem, tempfile.TemporaryDirectory(prefix="cellproof_job_") as tmp:
            ws = Path(tmp)
            for rel, content in files_map.items():
                dest = ws / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(content.encode("utf-8"))

            spec_rel = str(bundle_obj.get("spec_file", "spec.toml"))
            if _safe_rel_path(spec_rel) is None or not (ws / spec_rel).is_file():
                return _finish("Failed", "V0", (), f"missing spec_file in bundle: {spec_rel}")
            spec_path = ws / spec_rel
            if bytes.fromhex(sha256_file(spec_path)) != req.spec_sha256:
                return _finish("SecurityRefused", "V0", (), "pinned spec_sha256 mismatch (spec tampered)")

            spec_toml = tomllib.loads(spec_path.read_text(encoding="utf-8"))
            contract = ContractSpec(
                function=req.function,
                params={str(k): str(v) for k, v in spec_toml.get("params", {}).items()},
                requires_expr=str(spec_toml.get("requires", "true")),
                ensures_expr=str(spec_toml.get("ensures", "true")),
            )
            entry_rel = str(bundle_obj.get("entry_file", next(iter(files_map.keys()))))
            entry_path = ws / entry_rel
            lim = RunnerLimits(timeout_ms=req.timeout_ms, smt_seed=42)

            # Check if manual proof fallback bundle was supplied
            manual_rel = bundle_obj.get("manual_lean_file")
            residuals_rel = bundle_obj.get("residuals_file")
            theorems = tuple(str(t) for t in bundle_obj.get("theorems", []))
            if manual_rel and not theorems and (ws / str(manual_rel)).is_file():
                theorems = _discover_lean_theorems((ws / str(manual_rel)).read_text(encoding="utf-8"))
            if manual_rel and residuals_rel:
                if not req.allow_partial_manual:
                    return _finish(
                        "SubsetRefused",
                        "V0",
                        (),
                        "manual partial proof supplied, but request did not set allow_partial_manual",
                    )
                mf = verify_with_manual_fallback(
                    ws,
                    entry_path,
                    req.language,
                    spec_path,
                    contract,
                    manual_lean_path=ws / str(manual_rel),
                    theorem_names=theorems,
                    residuals_toml_path=ws / str(residuals_rel),
                    limits=lim,
                )
                if mf.status == "PartialVerified" and mf.receipt is not None:
                    note = pack_elf_note(mf.receipt)
                    return _finish(
                        "PartialVerified",
                        "PartialVerified",
                        mf.receipt.obligations,
                        mf.message,
                        note=note,
                        residuals_n=len(mf.receipt.residual_assumptions),
                    )
                verdict_map = {
                    "SubsetRefused": "SubsetRefused",
                    "UncoveredResiduals": "SubsetRefused",
                    "AntiCheatBlocked": "AntiCheatBlocked",
                    "VacuousSpec": "VacuousSpec",
                }
                return _finish(verdict_map.get(mf.status, "Failed"), "V0", (), mf.message)

            # Standard automated verification dispatch across all 5 languages (+ V4 Binary in Phase 06)
            if req.target_tier == "V4":
                try:
                    from cellproof.adapters.x86_elf_lean import verify_x86_elf_symbol_v4
                except ImportError:
                    return _finish("ToolUnavailable", "V0", (), "V4 binary adapter not loaded")
                elf_hex_rel = str(bundle_obj.get("elf_hex_file", ""))
                v4_spec_rel = bundle_obj.get("v4_spec_file")
                v4_proof_rel = bundle_obj.get("v4_proof_file")
                if not v4_spec_rel or not v4_proof_rel:
                    # Tier-0: a single author-supplied Lean file could choose its own statement.
                    return _finish(
                        "SecurityRefused", "V0", (),
                        "V4 requires separate v4_spec_file (locked) and v4_proof_file (untrusted)",
                    )
                v4_spec_path = ws / str(v4_spec_rel)
                pinned_v4 = bundle_obj.get("v4_spec_sha256")
                if not pinned_v4 or sha256_file(v4_spec_path) != str(pinned_v4):
                    return _finish("SecurityRefused", "V0", (), "pinned v4_spec_sha256 mismatch (spec tampered)")
                elf_bytes = bytes.fromhex((ws / elf_hex_rel).read_text(encoding="utf-8").strip())
                elf_bin = ws / "target.elf"
                elf_bin.write_bytes(elf_bytes)
                res = verify_x86_elf_symbol_v4(
                    elf_bin,
                    req.function,
                    v4_spec_path,
                    ws / str(v4_proof_rel),
                    theorems[0] if theorems else f"{req.function}_v4_correct",
                    contract,
                    limits=lim,
                )
            elif req.language == "rust":
                v_stat, v_lvl, v_obs, v_msg = _verify_rust_verus_file(entry_path, contract, lim)
                if v_stat == "Proved":
                    fmap, csha = compute_closure_digest(ws, [entry_path])
                    rec = ProofReceipt(
                        target_name=req.function,
                        language="rust",
                        assurance_level=v_lvl,
                        source_files=fmap,
                        source_closure_sha256=csha,
                        spec_path=spec_rel,
                        spec_sha256=sha256_file(spec_path),
                        verifier_tool="verus",
                        verifier_version="0.2026.12",
                        proved_count=len(v_obs),
                        total_count=len(v_obs),
                        verified_ratio=1.0,
                        vacuity_passed=True,
                        anticheat_passed=True,
                        obligations=v_obs,
                    )
                    return _finish("Proved", v_lvl, v_obs, v_msg, note=pack_elf_note(rec))
                return _finish(
                    v_stat,
                    "V0",
                    v_obs,
                    v_msg,
                    cex=v_msg if v_stat == "Counterexample" else "",
                )
            elif req.language == "c":
                res = verify_c_cn_contract(
                    entry_path, req.function, contract.params, limits=lim
                )
            elif req.language == "cpp":
                res = verify_c_cpp_esbmc(
                    entry_path, req.function, language="cpp", contract=contract, limits=lim
                )
            elif req.language == "zig":
                lean_rel = str(bundle_obj.get("zean_lean_file", ""))
                if not lean_rel or not (ws / lean_rel).is_file():
                    return _finish("Failed", "V0", (), "zig verification requires zean_lean_file")
                if not theorems:
                    theorems = _discover_lean_theorems((ws / lean_rel).read_text(encoding="utf-8"))
                thm = theorems[0] if theorems else f"{req.function}_correct"
                res = verify_zig_zean_lean(
                    entry_path, ws / lean_rel, thm, contract, limits=lim
                )
            elif req.language == "python":
                res = verify_python_monty(entry_path, contract, limits=lim)
            else:
                return _finish("Failed", "V0", (), f"unsupported language: {req.language}")

            if res.status == "Proved":
                fmap, csha = compute_closure_digest(ws, [entry_path])
                rec = ProofReceipt(
                    target_name=req.function,
                    language=req.language if req.language != "lean4" else "rust",
                    assurance_level=res.assurance_level,
                    source_files=fmap,
                    source_closure_sha256=csha,
                    spec_path=spec_rel,
                    spec_sha256=sha256_file(spec_path),
                    verifier_tool=res.verifier_tool,
                    verifier_version=res.verifier_version,
                    proved_count=len(res.obligations),
                    total_count=len(res.obligations),
                    verified_ratio=1.0,
                    vacuity_passed=True,
                    anticheat_passed=True,
                    obligations=res.obligations,
                    artifact_path=res.artifact_path,
                    artifact_sha256=res.artifact_sha256,
                )
                return _finish(
                    "Proved",
                    res.assurance_level,
                    res.obligations,
                    f"{res.assurance_level} proved via {res.verifier_tool}",
                    note=pack_elf_note(rec),
                )

            cex_text = ""
            if res.counterexamples:
                c0 = res.counterexamples[0]
                cex_text = f"{c0.function}@{c0.line}: {c0.property_violated} inputs={c0.inputs}"
            return _finish(
                res.status,
                "V0",
                res.obligations,
                res.raw_output.splitlines()[-1] if res.raw_output else res.status,
                cex=cex_text,
            )


def handle_raw_frame(engine: CellProofWorkerEngine, raw: bytes) -> bytes:
    if len(raw) > proto.REQUEST_HEADER_LEN + proto.MAX_IDENT_BYTES + proto.MAX_SOURCE_BUNDLE_BYTES:
        job_id = struct.unpack_from("<Q", raw, 16)[0] if len(raw) >= 24 else 0
        note = b"\x00" * NOTE_SIZE
        return proto.VerifyJobReplyPy(
            job_id=job_id,
            verdict="PayloadTooLarge",
            assurance="V0",
            proved_count=0,
            total_count=0,
            residual_count=0,
            elapsed_ms=0,
            summary="frame exceeds 2 MiB maximum bundle limit",
            counterexample="",
            proof_note=note,
            worker_sig_tag=_sign_reply_tag(DEFAULT_WORKER_KEY, job_id, "PayloadTooLarge", note),
            obligations=(),
        ).encode()

    if len(raw) == proto.CANCEL_FRAME_LEN and raw[5] == proto.FRAME_CANCEL_JOB:
        c = proto.CancelVerifyJobPy.decode(raw)
        engine.cancel_job(c.job_id)
        note = b"\x00" * NOTE_SIZE
        return proto.VerifyJobReplyPy(
            job_id=c.job_id,
            verdict="Cancelled",
            assurance="V0",
            proved_count=0,
            total_count=0,
            residual_count=0,
            elapsed_ms=0,
            summary="job cancellation registered",
            counterexample="",
            proof_note=note,
            worker_sig_tag=_sign_reply_tag(DEFAULT_WORKER_KEY, c.job_id, "Cancelled", note),
            obligations=(),
        ).encode()

    req = proto.VerifyJobRequestPy.decode(raw)
    return engine.execute_job(req).encode()


class _ThreadedTCPServer(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address = True
    daemon_threads = True


class _CPW1RequestHandler(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        engine: CellProofWorkerEngine = self.server.engine  # type: ignore[attr-defined]
        hdr = self._recv_exact(4)
        if not hdr or len(hdr) < 4:
            return
        max_frame = proto.REQUEST_HEADER_LEN + proto.MAX_IDENT_BYTES + proto.MAX_SOURCE_BUNDLE_BYTES + 1024
        raw_mode = hdr == proto.MAGIC
        if raw_mode:
            tail12 = self._recv_exact(12)
            if len(tail12) != 12:
                return
            prefix16 = hdr + tail12
            if prefix16[5] == proto.FRAME_CANCEL_JOB:
                body = prefix16
            else:
                rest80 = self._recv_exact(proto.REQUEST_HEADER_LEN - 16)
                if len(rest80) != proto.REQUEST_HEADER_LEN - 16:
                    return
                full_hdr = prefix16 + rest80
                job_id = struct.unpack_from("<Q", full_hdr, 16)[0]
                fn_len, bundle_len = struct.unpack_from("<HI", full_hdr, 88)
                rem_len = fn_len + bundle_len
                if rem_len > max_frame:
                    empty_note = b"\x00" * NOTE_SIZE
                    reply = proto.VerifyJobReplyPy(
                        job_id=job_id,
                        verdict="PayloadTooLarge",
                        assurance="V0",
                        proved_count=0,
                        total_count=0,
                        residual_count=0,
                        elapsed_ms=0,
                        summary=f"bundle_len {bundle_len} exceeds limit",
                        counterexample="",
                        proof_note=empty_note,
                        worker_sig_tag=_sign_reply_tag(
                            engine._worker_key, job_id, "PayloadTooLarge", empty_note
                        ),
                        obligations=(),
                    ).encode()
                    self.request.sendall(reply)
                    return
                payload = self._recv_exact(rem_len)
                if len(payload) != rem_len:
                    return
                body = full_hdr + payload
        else:
            (frame_len,) = struct.unpack("<I", hdr)
            if frame_len == 0 or frame_len > max_frame:
                empty_note = b"\x00" * NOTE_SIZE
                reply = proto.VerifyJobReplyPy(
                    job_id=0,
                    verdict="PayloadTooLarge",
                    assurance="V0",
                    proved_count=0,
                    total_count=0,
                    residual_count=0,
                    elapsed_ms=0,
                    summary=f"frame_len {frame_len} exceeds limit",
                    counterexample="",
                    proof_note=empty_note,
                    worker_sig_tag=_sign_reply_tag(
                        engine._worker_key, 0, "PayloadTooLarge", empty_note
                    ),
                    obligations=(),
                ).encode()
                self.request.sendall(struct.pack("<I", len(reply)) + reply)
                return
            body = self._recv_exact(frame_len)
            if len(body) != frame_len:
                return
        reply = handle_raw_frame(engine, body)
        if raw_mode:
            self.request.sendall(reply)
        else:
            self.request.sendall(struct.pack("<I", len(reply)) + reply)
        try:
            self.request.shutdown(1)  # SHUT_WR: send FIN cleanly after all reply bytes
            self.request.settimeout(1.0)
            while self.request.recv(256):
                pass
        except OSError:
            pass

    def _recv_exact(self, n: int) -> bytes:
        chunks = bytearray()
        while len(chunks) < n:
            part = self.request.recv(min(65536, n - len(chunks)))
            if not part:
                break
            chunks.extend(part)
        return bytes(chunks)


def process_watch_dir_once(engine: CellProofWorkerEngine, watch_dir: Path) -> int:
    """Process every pending `*.req.cpw1` job in `watch_dir`, writing atomic `*.rep.cpw1` replies."""
    watch_dir.mkdir(parents=True, exist_ok=True)
    processed = 0
    for req_file in sorted(watch_dir.glob("*.req.cpw1")):
        if not req_file.is_file():
            continue
        raw = req_file.read_bytes()
        if len(raw) >= 8 and raw[:4] != proto.MAGIC and raw[4:8] == proto.MAGIC:
            raw = raw[4:]
        reply_bytes = handle_raw_frame(engine, raw)
        stem = req_file.name.removesuffix(".req.cpw1")
        tmp_path = watch_dir / f".{stem}.rep.tmp"
        final_path = watch_dir / f"{stem}.rep.cpw1"
        tmp_path.write_bytes(reply_bytes)
        os.replace(tmp_path, final_path)
        req_file.unlink(missing_ok=True)
        processed += 1
    return processed


def serve_watch_dir(
    engine: CellProofWorkerEngine,
    watch_dir: Path,
    poll_interval_s: float = 0.1,
    stop_event: threading.Event | None = None,
) -> None:
    """Continuously poll `watch_dir` for offline/virtio-dir `CPW1` verification requests."""
    watch_dir.mkdir(parents=True, exist_ok=True)
    while stop_event is None or not stop_event.is_set():
        process_watch_dir_once(engine, watch_dir)
        if stop_event is not None:
            stop_event.wait(poll_interval_s)
        else:
            time.sleep(poll_interval_s)


def start_tcp_daemon(
    host: str = "127.0.0.1", port: int = 0, max_concurrent_jobs: int = 4
) -> tuple[_ThreadedTCPServer, threading.Thread]:
    srv = _ThreadedTCPServer((host, port), _CPW1RequestHandler)
    srv.engine = CellProofWorkerEngine(max_concurrent_jobs=max_concurrent_jobs)  # type: ignore[attr-defined]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv, t


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="CellProof C2C verification worker daemon")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=9477)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument(
        "--transport",
        choices=("tcp", "virtio-dir", "both"),
        default="tcp",
        help="Transport mode: tcp (default), virtio-dir (offline queue dir), or both",
    )
    ap.add_argument(
        "--watch-dir",
        type=Path,
        default=None,
        help="Queue directory for --transport virtio-dir|both (*.req.cpw1 -> *.rep.cpw1)",
    )
    args = ap.parse_args(argv)
    if args.transport in ("virtio-dir", "both") and args.watch_dir is None:
        ap.error("--watch-dir is required when --transport is virtio-dir or both")

    engine = CellProofWorkerEngine(max_concurrent_jobs=args.jobs)
    if args.transport == "virtio-dir":
        assert args.watch_dir is not None
        print(
            f"[cellproof-daemon] watching {args.watch_dir} (CPW1 v1 offline queue)",
            flush=True,
        )
        try:
            serve_watch_dir(engine, args.watch_dir)
        except KeyboardInterrupt:
            pass
        return 0

    stop_event = threading.Event()
    if args.transport == "both":
        assert args.watch_dir is not None
        threading.Thread(
            target=serve_watch_dir,
            args=(engine, args.watch_dir, 0.1, stop_event),
            daemon=True,
        ).start()
        print(
            f"[cellproof-daemon] watching {args.watch_dir} alongside TCP",
            flush=True,
        )

    srv = _ThreadedTCPServer((args.host, args.port), _CPW1RequestHandler)
    srv.engine = engine  # type: ignore[attr-defined]
    print(f"[cellproof-daemon] listening on {args.host}:{args.port} (CPW1 v1)", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        stop_event.set()
        srv.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
