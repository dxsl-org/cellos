#!/usr/bin/env python3
"""Phase 06 End-to-End Qualification Driver: CellProof AI-Assisted Formal Verification on Cellos x86-64.

Boots an isolated x86-64 dev-sshd Cellos image in QEMU alongside a live host `cellproof-daemon`
(`CPW1` TCP worker reachable from Cellos at `10.0.2.2:<daemon_port>`), enables `sshd` from the
local serial console, and drives all 4 end-to-end flows from inside the `cellbox` terminal:
  1. Spec-Guard & Anti-Cheat preflight (`verify lock-spec`, tamper refusal, multi-lang `verify scan`).
  2. Live multi-language formal verification (`Rust` Verus V2, `C` CN/ESBMC V2, `Zig` Zean+Lean4 V3,
     `Monty-Python` CrossHair+Z3 V1 + off-by-one counterexample refusal & fix) over TCP `CPW1`.
  3. Out-of-subset C++ (`try`/`catch`/`throw`): automatic refusal (`SubsetRefused`), then developer
     manual Lean 4 proof + `residuals.toml` admitted ONLY with `--allow-partial` as `PartialVerified`
     (`< 100%`, `66.66%`) and honestly labeled by `verify receipt`.
  4. Intel x86-64 ELF `.text` Binary Verification (`V4` via `CellProofX86` Lean 4 `bv_decide`),
     packaged & signed via `cellos-pkg-build.py --attach-proof ... --require-proof V4 --sign`,
     pushed & installed with `pkg install` into `/data/bin/hello-pkg`, inspected on-device with
     `verify receipt /data/bin/hello-pkg --require V4 --json`, and executed live on Cellos!
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import shutil
import socket
import subprocess
import sys
import time

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = str(REPO_ROOT / "scripts")
DAEMON_DIR = str(REPO_ROOT / "tools/cellproof-daemon")
for _p in (SCRIPTS_DIR, DAEMON_DIR):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from cellproof.adapters.x86_elf_lean import verify_x86_elf_symbol_v4  # noqa: E402
from cellproof.receipt import (  # noqa: E402
    ProofReceipt,
    compute_closure_digest,
    sha256_file,
)
from cellproof.vacuity import ContractSpec  # noqa: E402
import server as daemon_server  # noqa: E402

ANSI = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]|\x1b[78=>]|\r")
USER_PREFIX = re.compile(r"^USER[:+] ", re.M)
PROMPT = r"Cellos > $"
results: list[bool] = []


def check(name: str, ok: bool, detail: str = "") -> None:
    results.append(bool(ok))
    suffix = "" if ok else f"  :: {detail[-800:]!r}"
    print(("PASS " if ok else "FAIL ") + name + suffix, flush=True)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def resolve_qemu(default_bin: str, firmware_file: str | None = None) -> str:
    override = os.environ.get("QEMU_BIN", "").strip()
    if override:
        return override
    found = shutil.which(default_bin)
    if firmware_file and found and found != f"/usr/bin/{default_bin}":
        prefix = os.path.dirname(os.path.dirname(os.path.realpath(found)))
        sys_bin = f"/usr/bin/{default_bin}"
        if (
            not os.path.exists(os.path.join(prefix, "share", "qemu", firmware_file))
            and os.path.isfile(sys_bin)
            and os.access(sys_bin, os.X_OK)
        ):
            return sys_bin
    return default_bin


def x86_accel_args() -> list[str]:
    accel = os.environ.get("X86_ACCEL", "")
    cpu = os.environ.get("X86_CPU_MODEL", "")
    if not accel:
        accel = "kvm" if os.access("/dev/kvm", os.W_OK) else ""
    if not cpu:
        cpu = "host" if accel == "kvm" else "qemu64,+pdpe1gb,+smep,+smap,+umip"
    out: list[str] = []
    if accel:
        out += ["-accel", accel]
    out += ["-cpu", cpu]
    return out


class Ssh:
    def __init__(self, port: int, key: str) -> None:
        self.opts = [
            "-o", "StrictHostKeyChecking=no",
            "-o", "UserKnownHostsFile=/dev/null",
            "-o", "LogLevel=ERROR",
            "-o", "IdentitiesOnly=yes",
            "-o", "ConnectTimeout=15",
            "-i", key,
        ]
        self.port = str(port)

    def tty(self) -> list[str]:
        return ["ssh", "-tt", *self.opts, "-p", self.port, "dev@127.0.0.1"]

    def exec(self, command: str, timeout: int = 120) -> tuple[int, str, str]:
        r = subprocess.run(
            ["ssh", *self.opts, "-p", self.port, "dev@127.0.0.1", command],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return r.returncode, r.stdout, r.stderr

    def sftp_put(self, local_path: Path, remote_path: str, timeout: int = 120) -> tuple[int, str]:
        batch = f"put {local_path} {remote_path}\n"
        r = subprocess.run(
            ["sftp", *self.opts, "-P", self.port, "-b", "-", "dev@127.0.0.1"],
            capture_output=True,
            text=True,
            timeout=timeout,
            input=batch,
        )
        return r.returncode, r.stdout + r.stderr


class Term:
    """Interactive SSH PTY terminal session driving `cellbox sh`."""

    def __init__(self, argv: list[str]) -> None:
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvp(argv[0], argv)
        self.buf = b""

    def read(self, secs: float) -> None:
        end = time.time() + secs
        while time.time() < end:
            ready, _, _ = select.select([self.fd], [], [], 0.1)
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    return
                if not data:
                    return
                self.buf += data

    def text(self) -> str:
        return ANSI.sub(b"", self.buf).decode("utf-8", "replace")

    def wait(self, pattern: str, secs: float = 60.0) -> bool:
        end = time.time() + secs
        while time.time() < end:
            if re.search(pattern, self.text(), re.M):
                return True
            self.read(0.25)
        return False

    def send_line(self, cmd: str, expect: str = PROMPT, secs: float = 120.0) -> tuple[bool, str]:
        self.buf = b""
        os.write(self.fd, (cmd + "\r").encode("utf-8"))
        ok = self.wait(expect, secs)
        return ok, self.text()

    def close(self) -> None:
        try:
            os.write(self.fd, b"exit\r")
            time.sleep(0.3)
            os.kill(self.pid, 9)
        except OSError:
            pass
        os.waitpid(self.pid, 0)


class SerialConsole:
    def __init__(self, qemu: subprocess.Popen[bytes], log_path: str) -> None:
        self.qemu = qemu
        self.log_path = log_path
        self.nonce = secrets.token_hex(6)

    def raw(self) -> bytes:
        with open(self.log_path, "rb") as f:
            return f.read()

    def clean(self) -> str:
        data = self.raw().replace(b"\x00", b"")
        text = ANSI.sub(b"", data).decode("utf-8", "replace")
        return USER_PREFIX.sub("", text)

    def wait_raw(self, needle: bytes, secs: float = 180.0) -> bool:
        end = time.time() + secs
        while time.time() < end:
            if needle in self.raw():
                return True
            if self.qemu.poll() is not None:
                return False
            time.sleep(0.5)
        return False

    def wait_clean(self, pattern: str, secs: float = 240.0) -> bool:
        end = time.time() + secs
        while time.time() < end:
            if re.search(pattern, self.clean(), re.M):
                return True
            if self.qemu.poll() is not None:
                return False
            time.sleep(0.5)
        return False

    def run(self, command: str, secs: float = 90.0) -> tuple[int | None, str]:
        before = self.clean()
        marker = f"SERIAL-RC-{self.nonce}-"
        before_count = len(re.findall(rf"^{re.escape(marker)}[0-9]+$", before, re.M))
        sep = "\n" if command.rstrip().endswith("&") else " ; "
        payload = f"{command}{sep}echo {marker}$?\n".encode("utf-8")
        assert self.qemu.stdin is not None
        self.qemu.stdin.write(payload)
        self.qemu.stdin.flush()
        end = time.time() + secs
        while time.time() < end:
            now = self.clean()
            matches = re.findall(rf"^{re.escape(marker)}([0-9]+)$", now, re.M)
            if len(matches) > before_count:
                return int(matches[-1]), now[len(before) :]
            if self.qemu.poll() is not None:
                return None, now[len(before) :]
            time.sleep(0.25)
        return None, self.clean()[len(before) :]


def boot_x86_64(iso: str, disk: str, work: str, ssh_port: int) -> tuple[subprocess.Popen[bytes] | None, SerialConsole | None]:
    log_path = os.path.join(work, "qemu.log")
    log = open(log_path, "wb")
    qemu = subprocess.Popen(
        [
            resolve_qemu("qemu-system-x86_64", "bios-256k.bin"),
            "-machine", "q35",
            *x86_accel_args(),
            "-m", "512M",
            "-nographic",
            "-no-reboot",
            "-cdrom", iso,
            "-boot", "d",
            "-drive", f"file={disk},format=raw,id=hd0,if=none",
            "-device", "virtio-blk-pci,drive=hd0",
            "-nic", "none",
            "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{ssh_port}-:22",
            "-device", "virtio-net-pci,netdev=n0",
        ],
        stdin=subprocess.PIPE,
        stdout=log,
        stderr=subprocess.STDOUT,
        bufsize=0,
    )
    console = SerialConsole(qemu, log_path)
    if not console.wait_clean(r"Cellos > ", 240):
        check("x86_64 serial shell prompt", False, console.clean()[-800:])
        qemu.kill()
        qemu.wait()
        return None, None
    time.sleep(1)
    return qemu, console


def enable_local_sshd(console: SerialConsole, pubkey_path: str) -> bool:
    pubkey_line = ""
    with open(pubkey_path, "r", encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("ssh-ed25519 "):
                pubkey_line = line.strip()
                break
    if not pubkey_line:
        check("pubkey file valid", False, pubkey_path)
        return False
    rc, out = console.run(f'sshd enable --key "{pubkey_line}"')
    check("local console enables sshd", rc == 0 and "sshd: enabled" in out, f"rc={rc} out={out}")
    rc, out = console.run("sshd &")
    up = rc == 0 and console.wait_raw(b"TCP listener active on 0.0.0.0:22", 60)
    check("local console starts sshd listener", up, f"rc={rc} tail={console.clean()[-500:]}")
    time.sleep(1.5)
    return up


def build_and_verify_v4_hello_pkg(work_dir: Path) -> Path | None:
    """Build `hello-pkg` for `x86_64`, prove `attenuate_rights_mask` at `V4` from `.text`, and sign."""
    r1 = subprocess.run(
        [sys.executable, str(REPO_ROOT / "scripts/cellos-pkg-build.py"), "build", "-p", "hello-pkg", "--arch", "x86_64"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    if r1.returncode != 0:
        check("host cargo build hello-pkg (x86_64)", False, r1.stdout + r1.stderr)
        return None
    elf_path = REPO_ROOT / "target/x86_64-unknown-none/release/hello-pkg"
    check("host cargo build hello-pkg (x86_64)", elf_path.is_file(), r1.stdout)

    spec_lean = REPO_ROOT / "tools/proofs/specs/hello_pkg_v4.spec.lean"
    proof_lean = REPO_ROOT / "tools/proofs/specs/hello_pkg_v4.proof.lean"
    spec_toml = REPO_ROOT / "tools/proofs/specs/hello_pkg_v4.spec.toml"
    contract = ContractSpec(
        function="attenuate_rights_mask",
        params={"parent_mask": "u64", "requested_mask": "u64"},
        requires_expr="parent_mask > 0",
    )
    v4_res = verify_x86_elf_symbol_v4(
        elf_path,
        "hello_pkg::attenuate_rights_mask",
        spec_lean,
        proof_lean,
        "hello_pkg_attenuate_v4_correct",
        contract,
    )
    check(
        "V4 Lean 4 --trust=0 binary equivalence proof on hello-pkg ELF .text",
        v4_res.status == "Proved" and v4_res.assurance_level == "V4",
        v4_res.raw_output,
    )
    if v4_res.status != "Proved":
        return None

    hello_src = REPO_ROOT / "cells/demos/hello-pkg/src/main.rs"
    fmap, csha = compute_closure_digest(REPO_ROOT, [hello_src, spec_lean, proof_lean])
    receipt = ProofReceipt(
        target_name="hello-pkg::attenuate_rights_mask",
        language="rust",
        assurance_level="V4",
        source_files=fmap,
        source_closure_sha256=csha,
        spec_path="tools/proofs/specs/hello_pkg_v4.spec.toml",
        spec_sha256=sha256_file(spec_toml),
        verifier_tool=v4_res.verifier_tool,
        verifier_version=v4_res.verifier_version,
        proved_count=len(v4_res.obligations),
        total_count=len(v4_res.obligations),
        verified_ratio=1.0,
        vacuity_passed=True,
        anticheat_passed=True,
        obligations=v4_res.obligations,
        artifact_path=elf_path.as_posix(),
        artifact_sha256=v4_res.artifact_sha256,
    )
    receipt_path = work_dir / "hello-pkg.v4.proof.json"
    receipt.write(receipt_path)

    r2 = subprocess.run(
        [
            sys.executable,
            str(REPO_ROOT / "scripts/cellos-pkg-build.py"),
            "build",
            "-p", "hello-pkg",
            "--arch", "x86_64",
            "--attach-proof", str(receipt_path),
            "--require-proof", "V4",
            "--sign",
        ],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    check(
        "cellos-pkg-build --attach-proof --require-proof V4 --sign",
        r2.returncode == 0 and "proof=V4" in r2.stdout,
        r2.stdout + r2.stderr,
    )
    return elf_path if r2.returncode == 0 else None


def run_cellproof_flows(ssh: Ssh, ssh_port: int, key_path: str, daemon_port: int, work_dir: Path, v4_elf: Path) -> None:
    worker_ep = f"10.0.2.2:{daemon_port}"
    term = Term(ssh.tty())
    check("SSH PTY cellbox prompt ready", term.wait(PROMPT, 90), term.text())

    # ── Flow 1: Spec-Guard & Anti-Cheat Preflight ────────────────────────────
    ok, out = term.send_line(
        "rm -r /data/prooflab; mkdir /data/prooflab /data/prooflab/cheats /data/prooflab/rs "
        "/data/prooflab/c /data/prooflab/zig /data/prooflab/py /data/prooflab/cpp; echo mk=$?",
        r"^mk=0$",
    )
    check("Flow 1.1: prepare /data/prooflab workspace", ok, out)

    ok, out = term.send_line(
        "verify init c /data/prooflab/c && verify lock-spec /data/prooflab/c/spec.toml && echo lock=$?",
        r"^lock=0$",
    )
    check("Flow 1.2: verify init c + verify lock-spec pins SHA-256", ok, out)

    # Simulate AI tampering with spec.toml after lock-spec
    ok, out = term.send_line(
        "cp /data/prooflab/c/spec.toml /data/prooflab/c/spec.bak && "
        "vappend /data/prooflab/c/spec.toml '# tampered' && "
        "verify pack-job /data/prooflab/c/verified.c --spec /data/prooflab/c/spec.toml "
        "--lock /data/prooflab/c/spec.toml.lock -o /data/prooflab/c/bad.cpw1; echo tamper_rc=$?; "
        "mv -f /data/prooflab/c/spec.bak /data/prooflab/c/spec.toml",
        PROMPT,
    )
    check(
        "Flow 1.3: verify pack-job refuses tampered spec.toml after lock-spec",
        ok and "tamper_rc=1" in out and "REFUSED" in out,
        out,
    )

    # Stage cheat fixtures via SFTP and verify in-shell `verify scan` blocks all 4 cheats
    cheat_lean = work_dir / "cheat.lean"
    cheat_lean.write_text("theorem fake_thm : True := by sorry\n", encoding="utf-8")
    cheat_py = work_dir / "cheat.py"
    cheat_py.write_text("# crosshair: off\ndef f(x: int) -> int:\n    return x\n", encoding="utf-8")
    cheat_cpp = work_dir / "cheat.cpp"
    cheat_cpp.write_text('extern "C" int bad_abi(int x) { return x; }\n', encoding="utf-8")
    for lf in (cheat_lean, cheat_py, cheat_cpp):
        rc_s, out_s = ssh.sftp_put(lf, f"/data/prooflab/cheats/{lf.name}")
        assert rc_s == 0, out_s

    ok, out = term.send_line(
        "verify scan /data/prooflab/cheats/cheat.lean; r1=$?; "
        "verify scan /data/prooflab/cheats/cheat.py; r2=$?; "
        "verify scan /data/prooflab/cheats/cheat.cpp; r3=$?; "
        "echo cheats=$r1-$r2-$r3",
        r"^cheats=1-1-1$",
    )
    check(
        "Flow 1.4: verify scan catches Lean sorry, Python crosshair:off, and non-noexcept C++",
        ok and "LEAN_SORRY" in out and "PY_CROSSHAIR_OFF" in out and "CPP_ADR0034_NOEXCEPT" in out,
        out,
    )

    # ── Flow 2: Live Multi-Language Auto-Verification + Off-by-One Counterexample ──
    # 2a. Rust (Verus + Z3 -> V2)
    ok, out = term.send_line(
        "verify init rust /data/prooflab/rs && "
        "verify lock-spec /data/prooflab/rs/spec.toml && "
        "verify pack-job /data/prooflab/rs/verified.rs --spec /data/prooflab/rs/spec.toml "
        "--lock /data/prooflab/rs/spec.toml.lock -o /data/prooflab/rs/req.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/rs/req.cpw1 -o /data/prooflab/rs/rep.cpw1 --json; "
        "echo rs_rc=$?",
        r"^rs_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 2.1: live Rust (Verus + Z3) verification over TCP CPW1 achieves V2 (100%)",
        ok
        and "rs_rc=0" in out
        and '"verdict":"Proved"' in out
        and '"assurance":"V2"' in out
        and '"verified_pct":"100.00"' in out,
        out,
    )

    # 2b. C (CN/ESBMC -> V2)
    ok, out = term.send_line(
        "verify pack-job /data/prooflab/c/verified.c --spec /data/prooflab/c/spec.toml "
        "--lock /data/prooflab/c/spec.toml.lock -o /data/prooflab/c/req.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/c/req.cpw1 -o /data/prooflab/c/rep.cpw1 --json; "
        "echo c_rc=$?",
        r"^c_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 2.2: live C (CN/ESBMC) verification over TCP CPW1 achieves V2 (100%)",
        ok and "c_rc=0" in out and '"verdict":"Proved"' in out and '"assurance":"V2"' in out,
        out,
    )

    # 2c. Zig (Zean + Lean 4 --trust=0 -> V3)
    zig_src = REPO_ROOT / "tools/proofs/examples/zig/ring_slot.zig"
    zig_lean = REPO_ROOT / "tools/proofs/examples/zig/ring_slot.zean.lean"
    zig_spec = work_dir / "zig_spec.toml"
    zig_spec.write_text(
        'function = "ring_next_slot"\nrequires = "mask > 0 && mask <= 255"\n[params]\nslot = "u64"\nmask = "u64"\n',
        encoding="utf-8",
    )
    ssh.sftp_put(zig_src, "/data/prooflab/zig/ring_slot.zig")
    ssh.sftp_put(zig_lean, "/data/prooflab/zig/ring_slot.zean.lean")
    ssh.sftp_put(zig_spec, "/data/prooflab/zig/spec.toml")

    ok, out = term.send_line(
        "verify lock-spec /data/prooflab/zig/spec.toml && "
        "verify pack-job /data/prooflab/zig/ring_slot.zig --spec /data/prooflab/zig/spec.toml "
        "--lock /data/prooflab/zig/spec.toml.lock --extra /data/prooflab/zig/ring_slot.zean.lean "
        "-o /data/prooflab/zig/req.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/zig/req.cpw1 -o /data/prooflab/zig/rep.cpw1 --json; "
        "echo zig_rc=$?",
        r"^zig_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 2.3: live Zig (Zean + Lean 4 --trust=0) verification over TCP CPW1 achieves V3 (100%)",
        ok and "zig_rc=0" in out and '"verdict":"Proved"' in out and '"assurance":"V3"' in out,
        out,
    )

    # 2d. Monty-Python: off-by-one bug caught with counterexample, then fixed -> Proved (V1)
    py_bug = work_dir / "buggy.py"
    py_bug.write_text(
        "import icontract\n\n"
        "@icontract.require(lambda x, hi: 0 <= x <= 1000 and 0 <= hi <= 1000)\n"
        "@icontract.ensure(lambda x, hi, result: 0 <= result <= hi)\n"
        "def clamp_py(x: int, hi: int) -> int:\n"
        "    return hi + 1 if x > hi else x\n",
        encoding="utf-8",
    )
    ssh.sftp_put(py_bug, "/data/prooflab/py/buggy.py")

    ok, out = term.send_line(
        "verify init python /data/prooflab/py && "
        "verify lock-spec /data/prooflab/py/spec.toml && "
        "verify pack-job /data/prooflab/py/buggy.py --spec /data/prooflab/py/spec.toml "
        "--lock /data/prooflab/py/spec.toml.lock -o /data/prooflab/py/bug.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/py/bug.cpw1; "
        "echo py_bug_rc=$?",
        r"^py_bug_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 2.4: Monty-Python off-by-one bug refused with concrete CrossHair/Z3 counterexample",
        ok and "py_bug_rc=1" in out and "VERDICT: Counterexample" in out and "COUNTEREXAMPLE:" in out,
        out,
    )

    ok, out = term.send_line(
        "verify pack-job /data/prooflab/py/verified.py --spec /data/prooflab/py/spec.toml "
        "--lock /data/prooflab/py/spec.toml.lock -o /data/prooflab/py/ok.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/py/ok.cpw1 --json; "
        "echo py_ok_rc=$?",
        r"^py_ok_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 2.5: fixed Monty-Python module achieves Proved (V2 contract, 100%)",
        ok and "py_ok_rc=0" in out and '"verdict":"Proved"' in out and '"assurance":"V2"' in out,
        out,
    )

    # ── Flow 3: Out-of-Subset C++ -> Refused -> Manual Lean 4 Proof + Residuals (<100% PartialVerified) ──
    cpp_dir = REPO_ROOT / "tools/proofs/examples/manual_fallback"
    ssh.sftp_put(cpp_dir / "safe_scale_ffi.cpp", "/data/prooflab/cpp/safe_scale_ffi.cpp")
    ssh.sftp_put(cpp_dir / "safe_scale_ffi.manual.lean", "/data/prooflab/cpp/safe_scale_ffi.manual.lean")
    ssh.sftp_put(cpp_dir / "residuals.toml", "/data/prooflab/cpp/residuals.toml")
    ssh.sftp_put(cpp_dir / "safe_scale_ffi.spec.toml", "/data/prooflab/cpp/spec.toml")

    ok, out = term.send_line(
        "verify lock-spec /data/prooflab/cpp/spec.toml && "
        "verify pack-job /data/prooflab/cpp/safe_scale_ffi.cpp --spec /data/prooflab/cpp/spec.toml "
        "--lock /data/prooflab/cpp/spec.toml.lock -o /data/prooflab/cpp/auto.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/cpp/auto.cpw1; "
        "echo cpp_auto_rc=$?",
        r"^cpp_auto_rc=[0-9]+$",
        120.0,
    )
    check(
        "Flow 3.1: out-of-subset C++ (try/catch/throw) refused automatic certification (SubsetRefused)",
        ok and "cpp_auto_rc=1" in out and "VERDICT: SubsetRefused" in out,
        out,
    )

    ok, out = term.send_line(
        "verify pack-job /data/prooflab/cpp/safe_scale_ffi.cpp --spec /data/prooflab/cpp/spec.toml "
        "--lock /data/prooflab/cpp/spec.toml.lock "
        "--extra /data/prooflab/cpp/safe_scale_ffi.manual.lean "
        "--extra /data/prooflab/cpp/residuals.toml --allow-partial "
        "-o /data/prooflab/cpp/manual.cpw1 && "
        f"verify submit {worker_ep} /data/prooflab/cpp/manual.cpw1 "
        "-o /data/prooflab/cpp/manual_rep.cpw1 --allow-partial --json; "
        "echo cpp_man_rc=$?",
        r"^cpp_man_rc=[0-9]+$",
        180.0,
    )
    check(
        "Flow 3.2: developer Lean 4 proof + residuals.toml admitted as PartialVerified (<100%)",
        ok
        and "cpp_man_rc=0" in out
        and '"verdict":"PartialVerified"' in out
        and '"assurance":"PartialVerified"' in out
        and '"residual_count":1' in out
        and '"verified_pct":"100.00"' not in out,
        out,
    )

    ok, out = term.send_line(
        "verify receipt /data/prooflab/cpp/manual_rep.cpw1; strict_rc=$?; "
        "verify receipt /data/prooflab/cpp/manual_rep.cpw1 --allow-partial --json; part_rc=$?; "
        "echo rec_rcs=$strict_rc-$part_rc",
        r"^rec_rcs=1-0$",
    )
    check(
        "Flow 3.3: verify receipt refuses PartialVerified by default and reports <100% with --allow-partial",
        ok and '"assurance":"PartialVerified"' in out and '"has_residuals":true' in out,
        out,
    )

    # ── Flow 4: V4 Intel x86-64 ELF Binary Install (`pkg install`) & Execution on Cellos ──
    r_push = subprocess.run(
        [
            sys.executable,
            str(REPO_ROOT / "scripts/cellos-pkg-build.py"),
            "push",
            str(v4_elf),
            "--name", "hello-pkg",
            "--arch", "x86_64",
            "--require-proof", "V4",
            "--port", str(ssh_port),
            "-i", key_path,
        ],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    check(
        "Flow 4.1: cellos-pkg-build push --require-proof V4 installs /data/bin/hello-pkg",
        r_push.returncode == 0 and "installed as /data/bin/hello-pkg" in r_push.stdout,
        r_push.stdout + r_push.stderr,
    )

    ok, out = term.send_line(
        "verify receipt /data/bin/hello-pkg --require V4 --json && "
        "hello-pkg verified-v4-on-x86 && echo v4_run_rc=$?",
        r"^v4_run_rc=0$",
        120.0,
    )
    check(
        "Flow 4.2: on-device verify receipt confirms V4 (100%) and /data/bin/hello-pkg executes cleanly",
        ok
        and '"assurance":"V4"' in out
        and '"verified_pct":"100.00"' in out
        and "hello from /data/bin: verified-v4-on-x86" in out,
        out,
    )

    term.close()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--iso", required=True)
    ap.add_argument("--disk", required=True)
    ap.add_argument("--key", required=True)
    ap.add_argument("--pubkey", required=True)
    ap.add_argument("--work", required=True)
    args = ap.parse_args()

    work_dir = Path(args.work)
    v4_elf = build_and_verify_v4_hello_pkg(work_dir)
    if v4_elf is None:
        return 1

    # Start live CellProof worker daemon bound to 0.0.0.0 so QEMU user-net `10.0.2.2` reaches it
    srv, _srv_thread = daemon_server.start_tcp_daemon(host="0.0.0.0", port=0, max_concurrent_jobs=4)
    daemon_port = int(srv.server_address[1])
    print(f"[cellproof-dev-day] cellproof-daemon listening on 0.0.0.0:{daemon_port}", flush=True)

    ssh_port = free_port()
    qemu, console = boot_x86_64(args.iso, args.disk, args.work, ssh_port)
    if qemu is None or console is None:
        srv.shutdown()
        srv.server_close()
        return 1

    ssh = Ssh(ssh_port, args.key)
    try:
        if enable_local_sshd(console, args.pubkey):
            run_cellproof_flows(ssh, ssh_port, args.key, daemon_port, work_dir, v4_elf)
            rc_dis, out_dis = console.run("sshd disable")
            check("local console disables sshd cleanly", rc_dis == 0 and "sshd: disabled" in out_dis, out_dis)
    finally:
        qemu.kill()
        qemu.wait()
        srv.shutdown()
        srv.server_close()

    passed = sum(results)
    total = len(results)
    print(f"{passed}/{total} passed", flush=True)
    return 0 if results and all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
