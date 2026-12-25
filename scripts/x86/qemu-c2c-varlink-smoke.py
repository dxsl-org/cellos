#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Intel x86-64 QEMU E2E qualification for Varlink-inspired C2C evolution.

Exercises two isolated QEMU x86_64 witness images built from one shared set of
dev-signed bare-metal Cell binaries (without modifying committed embedded images):

1. Host `cellbox c2c` Typed Pipeline & `LocalPipe` E2E (`vicell-x86-c2c-varlink-host.iso`):
   - `c2c list | where alias == "diag" | to jsonl`
   - `c2c introspect --varlink local:diag`
   - `c2c call local:diag/Ping` (`guest_proxied == false`, `$? == 0`)
   - `c2c call local:diag/Echo` (success `$? == 0` + `LimitExceeded` `$? == 1`)
   - `c2c call --oneway local:diag/Notify` (`$? == 0` + provider log witness)
   - `c2c call --more --credit 2 local:diag/StreamSeq | take 3` (`StreamCancel` on drop)
   - `c2c call local:diag/BulkRead` (`32 KiB` caller-allocated `LocalPipe` + CRC32 sentinel)
   - `c2c call --stdio-rpc` (remote SSH responder framing + H-7 mode rejection),
     `ssh://` H-5 password rejection & fail-closed client dispatch (note: full TCP
     sshd loopback is covered by `cli-dev-day-x86` + `cellbox` unit tests, not this
     diskless ISO), and `node:` refusal (`$? == 75`)

2. Tier-3 Linux Guest `cellos-guest-bridge` + `AC-24` Slot-7 Gate (`vicell-x86-c2c-varlink-guest.iso`):
   - All 6 `AC-24` raw `/dev/hvc0` negative controls (`VFS=1`/`KMS=13` hard-deny,
     unlisted `HostOnlyProbe`, forged `StreamPull` ID, mismatched `schema_digest8`,
     bad CRC32 drop & recovery, and 24-frame undrained `receiveq` flood bounded to
     `<= 16` without vCPU/timer freeze)
   - Full `/run/cellos/c2c.sock` (`0600`) Varlink `JSON + NUL` suite (`GetInfo`,
     `GetInterfaceDescription`, `Ping` with `guest_proxied == true`, `Echo`,
     `Notify` oneway, `StreamSeq` credit-paced `more`, and `64 KiB` `BulkRead`
     `upgrade` with `shutdown(SHUT_WR)` -> `FIN_TX` and `BulkCredit` replenishment).

Scope ceiling: QEMU x86_64 (KVM/TCG) dev-preview evidence only; does NOT claim
physical Intel VMX/EPT hardware qualification (CELL-CONTRACT-0024 P09).
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import time
import zlib


REPO_ROOT = Path(__file__).resolve().parents[2]
WORK_DIR = REPO_ROOT / "build/x86-c2c-varlink"
TARGET_DIR = REPO_ROOT / "target/x86-c2c-varlink"
HOST_ISO = REPO_ROOT / "build/vicell-x86-c2c-varlink-host.iso"
GUEST_ISO = REPO_ROOT / "build/vicell-x86-c2c-varlink-guest.iso"

GUEST_INIT_SCRIPT = """#!/bin/busybox sh
export PATH=/bin:/sbin:/usr/bin:/usr/sbin
/bin/busybox --install -s /bin

fail() {
    echo "C2C_VARLINK_GUEST_E2E_FAIL:$1"
    while :; do sleep 3600; done
}

mkdir -p /proc /sys /dev /tmp /run/cellos
mount -t proc proc /proc || fail mount-proc
mount -t sysfs sysfs /sys || fail mount-sysfs
mount -t devtmpfs devtmpfs /dev || fail mount-devtmpfs
modprobe virtio_console 2>/dev/null || true
echo /bin/mdev > /proc/sys/kernel/hotplug 2>/dev/null || true
mdev -s 2>/dev/null || true

attempts=30
while [ ! -e /dev/hvc0 ] && [ "$attempts" -gt 0 ]; do
    mdev -s 2>/dev/null || true
    sleep 1
    attempts=$((attempts - 1))
done
[ -e /dev/hvc0 ] || fail hvc0-timeout

/bin/c2c-guest-e2e-driver --raw-ac24 || fail raw-ac24
/bin/cellos-guest-bridge --socket /run/cellos/c2c.sock --socket-mode 0600 &
BRIDGE_PID=$!
/bin/c2c-guest-e2e-driver --varlink-e2e /run/cellos/c2c.sock || fail varlink-e2e
kill "$BRIDGE_PID" 2>/dev/null || true
while :; do sleep 3600; done
"""

SYSTEM_TOML = """version = 1

[logging]
level = "info"

[memory]
default_cell_heap_mib = 16
"""

HOST_SERVICES_TOML = """version = 1

[[cells]]
name = "e1000"
path = "/bin/e1000"
restart = "never"

[[cells]]
name = "config"
path = "/bin/config"
service_id = 4
restart = "always"

[[cells]]
name = "input"
path = "/bin/input"
service_id = 3
restart = "always"

[[cells]]
name = "net"
path = "/bin/net"
service_id = 2
required = true
restart = "always"

[[cells]]
name = "c2c-diag"
path = "/bin/vm-runner"
args = ["--serve-c2c-diag"]
service_id = 450
required = true
restart = "always"
"""

HOST_AUTOLOAD_TOML = """version = 1

[[cells]]
name = "cellbox"
path = "/bin/cellbox"
args = ["sh"]
restart = "on-failure"
"""

GUEST_AUTOLOAD_TOML = """version = 1

[[cells]]
name = "hypervisor"
path = "/bin/hypervisor"
service_id = 14
after = ["net", "c2c-diag"]
restart = "never"
"""


def run_checked(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path = REPO_ROOT) -> None:
    print(f"+ {' '.join(cmd)}", flush=True)
    subprocess.run(cmd, cwd=cwd, env=env, check=True)


def detect_accel(requested: str, qemu_bin: str) -> tuple[str, str]:
    if requested == "kvm":
        return ("kvm", "host")
    if requested == "tcg":
        return ("tcg", "qemu64,+pdpe1gb,+svm,+smep,+smap,+umip")
    # auto: prefer nested Intel VMX KVM when /dev/kvm is writable on Linux
    try:
        cpuinfo = Path("/proc/cpuinfo").read_text(errors="ignore")
        has_vmx = re.search(r"\bvmx\b", cpuinfo) is not None
    except OSError:
        has_vmx = False
    if not qemu_bin.lower().endswith(".exe") and os.access("/dev/kvm", os.R_OK | os.W_OK) and has_vmx:
        return ("kvm", "host")
    return ("tcg", "qemu64,+pdpe1gb,+svm,+smep,+smap,+umip")


def build_static_guest_binaries() -> tuple[Path, Path, str]:
    gb_dir = REPO_ROOT / "tools/cellos-guest-bridge"
    installed = subprocess.run(
        ["rustup", "target", "list", "--installed"],
        cwd=REPO_ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.split()

    env = os.environ.copy()
    if "x86_64-unknown-linux-musl" in installed:
        target = "x86_64-unknown-linux-musl"
    else:
        target = "x86_64-unknown-linux-gnu"
        env["RUSTFLAGS"] = "-C target-feature=+crt-static"

    run_checked(
        ["cargo", "build", "--locked", "--release", "--target", target, "--bins"],
        env=env,
        cwd=gb_dir,
    )
    out_dir = gb_dir / "target" / target / "release"
    daemon = out_dir / "cellos-guest-bridge"
    driver = out_dir / "c2c-guest-e2e-driver"
    if not daemon.is_file() or not driver.is_file():
        raise RuntimeError("failed to build static guest bridge binaries")
    daemon_size = daemon.stat().st_size
    print(f"Built {daemon.name} ({target}): {daemon_size} bytes", flush=True)
    if target == "x86_64-unknown-linux-musl" and daemon_size >= 1_048_576:
        raise RuntimeError(
            f"musl cellos-guest-bridge binary exceeded 1 MiB ceiling ({daemon_size} bytes)"
        )

    policy_txt = subprocess.run(
        [str(driver), "--emit-diag-policy"],
        cwd=REPO_ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return (daemon, driver, policy_txt)


def build_witness_isos() -> None:
    WORK_DIR.mkdir(parents=True, exist_ok=True)
    TARGET_DIR.mkdir(parents=True, exist_ok=True)
    for stale in (HOST_ISO, GUEST_ISO):
        if stale.exists():
            stale.unlink()

    alpine_cache = REPO_ROOT / ".alpine-cache-x86"
    if not (alpine_cache / "initramfs-virt").is_file() or not (alpine_cache / "vmlinux").is_file():
        run_checked(["bash", "scripts/fetch-alpine-x86.sh", str(alpine_cache)])

    daemon_bin, driver_bin, policy_txt = build_static_guest_binaries()

    guest_init_path = WORK_DIR / "c2c-guest-init.sh"
    guest_init_path.write_text(GUEST_INIT_SCRIPT, encoding="utf-8", newline="\n")
    guest_initrd = WORK_DIR / "c2c-guest-initramfs.cpio.gz"
    run_checked(
        [
            sys.executable,
            "tools/repack-initramfs.py",
            str(alpine_cache / "initramfs-virt"),
            str(guest_initrd),
            "--add",
            "/bin/virtio-e2e-init",
            str(guest_init_path),
            "100755",
            "--add",
            "/bin/cellos-guest-bridge",
            str(daemon_bin),
            "100755",
            "--add",
            "/bin/c2c-guest-e2e-driver",
            str(driver_bin),
            "100755",
        ]
    )

    cell_env = os.environ.copy()
    cell_env["CARGO_TARGET_DIR"] = str(TARGET_DIR)
    cell_env["CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS"] = "-C relocation-model=pic"
    cell_env.setdefault("CC_x86_64_unknown_none", "cc")
    cell_env.setdefault(
        "CFLAGS_x86_64_unknown_none",
        f"-ffreestanding -fno-stack-protector -mno-red-zone -mno-sse -mno-mmx "
        f"-DLFS_NO_INTRINSICS -I{REPO_ROOT / 'third_party/freestanding-include'}",
    )
    cell_env.setdefault("BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_none", "--target=x86_64-linux-gnu")

    run_checked(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "--target",
            "x86_64-unknown-none",
            "-Z",
            "build-std=core,alloc",
            "--no-default-features",
            "-p",
            "service-vfs",
        ],
        env=cell_env,
    )
    run_checked(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "--target",
            "x86_64-unknown-none",
            "-Z",
            "build-std=core,alloc",
            "--features",
            "app-init/input,app-init/tier3,service-net/tls-roots-embedded,"
            "service-net/tls-ca-private,vm-runner/c2c-diag-responder,"
            "service-hypervisor/volatile-disk,service-hypervisor/guest-c2c-bridge-dev",
            "-p",
            "app-init",
            "-p",
            "app-cellbox",
            "-p",
            "service-machine-pin",
            "-p",
            "service-config",
            "-p",
            "service-input",
            "-p",
            "service-platform",
            "-p",
            "driver-nvme",
            "-p",
            "driver-e1000",
            "-p",
            "service-net",
            "-p",
            "vm-runner",
            "-p",
            "service-hypervisor",
        ],
        env=cell_env,
    )

    rel = TARGET_DIR / "x86_64-unknown-none/release"
    cell_map = [
        (rel / "app-init", "/bin/init"),
        (rel / "service-vfs", "/bin/vfs"),
        (rel / "service-machine-pin", "/bin/machine-pin"),
        (rel / "service-config", "/bin/config"),
        (rel / "service-input", "/bin/input"),
        (rel / "platform", "/bin/platform"),
        (rel / "driver-nvme", "/bin/nvme"),
        (rel / "driver-e1000", "/bin/e1000"),
        (rel / "service-net", "/bin/net"),
        (rel / "cellbox", "/bin/cellbox"),
        (rel / "vm-runner", "/bin/vm-runner"),
        (rel / "hypervisor", "/bin/hypervisor"),
    ]
    objcopy = shutil.which("objcopy") or shutil.which("llvm-objcopy")
    if not objcopy:
        raise RuntimeError("objcopy or llvm-objcopy is required to sign x86_64 cells")
    run_checked(
        [
            sys.executable,
            "scripts/cellos-sign",
            "--quiet",
            "--objcopy",
            objcopy,
            "--sign",
            *[str(src) for src, _ in cell_map],
        ]
    )

    policy_bin = WORK_DIR / "POLICY.BIN"
    run_checked([sys.executable, "scripts/sign-policy.py", "--out", str(policy_bin)])

    sys_toml_path = WORK_DIR / "system.toml"
    svc_toml_path = WORK_DIR / "services.toml"
    host_auto_path = WORK_DIR / "host-autoload.toml"
    guest_auto_path = WORK_DIR / "guest-autoload.toml"
    bridge_cfg_path = WORK_DIR / "guest-c2c-bridge.cfg"
    selector_path = WORK_DIR / "virtio-e2e"

    sys_toml_path.write_text(SYSTEM_TOML, encoding="utf-8", newline="\n")
    svc_toml_path.write_text(HOST_SERVICES_TOML, encoding="utf-8", newline="\n")
    host_auto_path.write_text(HOST_AUTOLOAD_TOML, encoding="utf-8", newline="\n")
    guest_auto_path.write_text(GUEST_AUTOLOAD_TOML, encoding="utf-8", newline="\n")
    bridge_cfg_path.write_text(policy_txt, encoding="utf-8", newline="\n")
    selector_path.write_text("rdinit=/bin/virtio-e2e-init\n", encoding="utf-8", newline="\n")

    def assemble_iso(flavor: str, extra_pairs: list[tuple[Path, str]], out_iso: Path) -> None:
        emb_dir = WORK_DIR / f"embedded-{flavor}"
        emb_dir.mkdir(parents=True, exist_ok=True)
        kfs = emb_dir / "kernel_fs.img"
        if kfs.exists():
            kfs.unlink()
        pairs: list[str] = []
        for src, dst in cell_map:
            if flavor == "host" and dst == "/bin/hypervisor":
                continue
            pairs.extend([str(src), dst])
        pairs.extend([str(policy_bin), "/POLICY.BIN"])
        pairs.extend([str(sys_toml_path), "/etc/cellos/system.toml"])
        pairs.extend([str(svc_toml_path), "/etc/cellos/services.toml"])
        for src, dst in extra_pairs:
            pairs.extend([str(src), dst])

        mkfat_env = os.environ.copy()
        mkfat_env["MSYS2_ARG_CONV_EXCL"] = "*"
        run_checked([sys.executable, "tools/mkfat32.py", str(kfs), *pairs], env=mkfat_env)
        shutil.copy2(rel / "app-init", emb_dir / "init")

        k_target = TARGET_DIR / f"kernel-{flavor}"
        k_env = os.environ.copy()
        k_env["CARGO_TARGET_DIR"] = str(k_target)
        k_env["EMBEDDED_OVERRIDE"] = str(emb_dir)
        k_env["RUSTFLAGS"] = (
            "-C relocation-model=static -C code-model=kernel -C no-redzone=yes -Z cf-protection=full"
        )
        run_checked(
            [
                "cargo",
                "build",
                "--locked",
                "--release",
                "-p",
                "cellos-kernel",
                "--target",
                "x86_64-unknown-none",
                "-Z",
                "build-std=core,alloc",
            ],
            env=k_env,
        )
        kernel_elf = k_target / "x86_64-unknown-none/release/cellos-kernel"
        iso_env = os.environ.copy()
        iso_env["X86_KERNEL"] = str(kernel_elf)
        iso_env["X86_ISO_ROOT"] = str(WORK_DIR / f"iso-root-{flavor}")
        run_checked(["bash", "scripts/x86/make-iso-ci.sh", str(out_iso)], env=iso_env)

    assemble_iso(
        "host",
        [(host_auto_path, "/etc/cellos/autoload.toml")],
        HOST_ISO,
    )
    assemble_iso(
        "guest",
        [
            (guest_auto_path, "/etc/cellos/autoload.toml"),
            (bridge_cfg_path, "/etc/cellos/guest-c2c-bridge.cfg"),
            (selector_path, "/virtio-e2e"),
            (alpine_cache / "vmlinux", "/vmlinux"),
            (guest_initrd, "/initrd.gz"),
        ],
        GUEST_ISO,
    )


def strip_ansi(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text.replace("\x00", "").replace("\r", ""))


def assert_no_kernel_faults(clean_log: str, label: str) -> None:
    for bad in ("KERNEL PANIC", "[fault] Cell", "denied for tid", "C2C_VARLINK_GUEST_E2E_FAIL:"):
        if bad in clean_log:
            raise RuntimeError(f"{label}: fatal marker {bad!r} observed in log:\n{clean_log[-4000:]}")


def run_host_cellbox_leg(qemu_bin: str, accel: str, cpu_model: str, log_path: Path) -> None:
    print(f"==> Leg 1: Host cellbox c2c typed pipeline & LocalPipe smoke ({accel})...", flush=True)
    serial_log = bytearray()
    proc = None
    conn = None
    with socket.socket() as srv:
        srv.bind(("127.0.0.1", 0))
        srv.listen(1)
        srv.settimeout(30)
        iso_arg = str(HOST_ISO)
        cmd = [
            qemu_bin,
            "-machine",
            "q35",
            "-accel",
            accel,
            "-cpu",
            cpu_model,
            "-m",
            "512M",
            "-nographic",
            "-cdrom",
            iso_arg,
            "-boot",
            "d",
            "-no-reboot",
            "-monitor",
            "none",
            "-serial",
            f"tcp:127.0.0.1:{srv.getsockname()[1]}",
        ]
        try:
            proc = subprocess.Popen(
                cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
            )
            conn, _ = srv.accept()
            conn.settimeout(0.3)

            def wait_until(marker: str, start: int = 0, timeout: float = 60.0) -> str:
                deadline = time.monotonic() + timeout
                needle = marker.encode()
                while time.monotonic() < deadline:
                    cur = serial_log[start:]
                    if needle in cur:
                        return strip_ansi(bytes(cur).decode(errors="replace"))
                    if proc.poll() is not None:
                        raise RuntimeError(f"QEMU host leg exited early ({proc.returncode})")
                    try:
                        chunk = conn.recv(65536)
                        if not chunk:
                            break
                        serial_log.extend(chunk)
                    except socket.timeout:
                        pass
                raise TimeoutError(
                    f"timed out waiting for {marker!r} in host leg:\n"
                    + strip_ansi(bytes(serial_log[start:]).decode(errors="replace"))
                )

            def run_cmd(line: str, timeout: float = 30.0) -> str:
                pos = len(serial_log)
                conn.sendall(line.encode() + b"\n")
                raw = wait_until("Cellos >", pos, timeout)
                # Strip CellOS serial `USER: ` prefix and drop everything up through the echoed
                # command line so assertions inspect ONLY actual command stdout!
                cleaned = [
                    ln[6:] if ln.startswith("USER: ") else ln for ln in raw.splitlines()
                ]
                needle = line[:24]
                for idx, ln in enumerate(cleaned):
                    if needle in ln:
                        cleaned = cleaned[idx + 1 :]
                        break
                while cleaned and cleaned[-1].strip().startswith("Cellos >"):
                    cleaned.pop()
                return "\n".join(cleaned)

            def parse_json_lines(output: str) -> list[dict]:
                objs = []
                for ln in output.splitlines():
                    s = ln.strip()
                    if s.startswith("{") and s.endswith("}"):
                        objs.append(json.loads(s))
                return objs

            wait_until("Cellos >", timeout=90.0)

            out_list = run_cmd('c2c list | where alias == \'"diag"\' | to jsonl; echo RC=$?')
            list_rows = parse_json_lines(out_list)
            if (
                "RC=0" not in out_list
                or len(list_rows) != 1
                or list_rows[0].get("service_id") != 450
                or list_rows[0].get("live") is not True
                or list_rows[0].get("alias") != "diag"
            ):
                raise RuntimeError(f"c2c list failed:\n{out_list}")

            out_idl = run_cmd("c2c introspect --varlink local:diag; echo RC=$?")
            if "interface org.cellos.c2c.diag" not in out_idl or "method BulkRead" not in out_idl or "RC=0" not in out_idl:
                raise RuntimeError(f"c2c introspect --varlink failed:\n{out_idl}")

            out_ping = run_cmd('c2c call local:diag Ping --json \'{"nonce":98765}\' | to jsonl; echo RC=$?')
            ping_rows = parse_json_lines(out_ping)
            if (
                "RC=0" not in out_ping
                or len(ping_rows) != 1
                or ping_rows[0] != {"nonce": 98765, "service_id": 450, "guest_proxied": False}
            ):
                raise RuntimeError(f"c2c call Ping failed:\n{out_ping}")

            out_echo = run_cmd('c2c call local:diag Echo --json \'{"message":"ok","repeat":3}\' | to jsonl; echo RC=$?')
            echo_rows = parse_json_lines(out_echo)
            if (
                "RC=0" not in out_echo
                or len(echo_rows) != 1
                or echo_rows[0].get("echoed") != "okokok"
                or echo_rows[0].get("meta") != {"repeats": 3, "byte_len": 6}
            ):
                raise RuntimeError(f"c2c call Echo failed:\n{out_echo}")

            out_apperr = run_cmd('c2c call local:diag Echo --json \'{"message":"no","repeat":999}\'; echo RC=$?')
            if "RC=1" not in out_apperr:
                raise RuntimeError(f"expected application error RC=1, got:\n{out_apperr}")

            out_oneway = run_cmd('c2c call --oneway local:diag Notify --json \'{"tag":"host-cli","code":55}\'; echo RC=$?')
            if "RC=0" not in out_oneway:
                raise RuntimeError(f"c2c call --oneway failed:\n{out_oneway}")

            out_stream = run_cmd(
                'c2c call --more --credit 2 local:diag StreamSeq --json \'{"count":10,"prefix":"item"}\' | take 3 | to jsonl; echo RC=$?'
            )
            stream_rows = parse_json_lines(out_stream)
            if "RC=0" not in out_stream or stream_rows != [
                {"seq": 0, "label": "item-0"},
                {"seq": 1, "label": "item-1"},
                {"seq": 2, "label": "item-2"},
            ]:
                raise RuntimeError(f"c2c stream take 3 mismatch:\n{out_stream}")

            out_bulk = run_cmd('c2c call local:diag BulkRead --json \'{"byte_len":32768,"seed":19}\' | to jsonl; echo RC=$?')
            bulk_rows = parse_json_lines(out_bulk)
            expected_bulk_crc = zlib.crc32(bytes((i + 19) & 0xFF for i in range(32768))) & 0xFFFFFFFF
            if (
                "RC=0" not in out_bulk
                or len(bulk_rows) != 1
                or bulk_rows[0].get("verified_bytes") != 32768
                or bulk_rows[0].get("crc32") != expected_bulk_crc
            ):
                raise RuntimeError(
                    f"c2c LocalPipe BulkRead failed (expected crc={expected_bulk_crc}):\n{out_bulk}"
                )

            out_stdio = run_cmd(
                'echo \'{"service":"diag","method":"Ping","more":false,"credit":4,"oneway":false,"timeout_ms":3000,"args":{"nonce":31337}}\' | c2c call --stdio-rpc; echo RC=$?'
            )
            stdio_rows = parse_json_lines(out_stdio)
            if "RC=0" not in out_stdio or stdio_rows != [
                {"c2c_row": {"nonce": 31337, "service_id": 450, "guest_proxied": False}},
                {"c2c_end": True, "status": 0, "error": None},
            ]:
                raise RuntimeError(f"c2c --stdio-rpc loopback failed:\n{out_stdio}")

            # H-7 negative control: --stdio-rpc rejects mismatched (mode, more, oneway)
            out_h7 = run_cmd(
                'echo \'{"service":"diag","method":"StreamSeq","more":false,"credit":4,"oneway":false,"timeout_ms":3000,"args":{"count":2,"prefix":"x"}}\' | c2c call --stdio-rpc; echo RC=$?'
            )
            h7_rows = parse_json_lines(out_h7)
            if (
                "RC=2" not in out_h7
                or len(h7_rows) != 1
                or h7_rows[0].get("c2c_end") is not True
                or h7_rows[0].get("status") != 2
            ):
                raise RuntimeError(f"H-7 --stdio-rpc mode rejection failed:\n{out_h7}")

            # H-5 negative control: --auth password refused (RC=2), and publickey ssh:// without
            # /bin/cellbox-ssh fails closed to Refused (RC=75) without PATH fallback.
            out_h5 = run_cmd(
                'c2c call --auth password ssh://dmin@127.0.0.1/diag Ping nonce=1; echo RC=$?'
            )
            if "RC=2" not in out_h5:
                raise RuntimeError(f"H-5 expected RC=2 for --auth password, got:\n{out_h5}")

            out_ssh_refused = run_cmd(
                'c2c call ssh://dmin@127.0.0.1/diag Ping nonce=1; echo RC=$?'
            )
            if "RC=75" not in out_ssh_refused:
                raise RuntimeError(
                    f"expected fail-closed RC=75 for ssh:// without /bin/cellbox-ssh, got:\n{out_ssh_refused}"
                )

            out_refused = run_cmd('c2c call node:peer1/diag Ping --json \'{"nonce":1}\'; echo RC=$?')
            if "RC=75" not in out_refused:
                raise RuntimeError(f"expected Refused RC=75 for node:, got:\n{out_refused}")

            full_clean = strip_ansi(bytes(serial_log).decode(errors="replace"))
            assert_no_kernel_faults(full_clean, "host-leg")
            for witness in (
                "[c2c-diag] oneway notify tag=host-cli code=55",
                "[c2c-diag] stream cancelled",
            ):
                if witness not in full_clean:
                    raise RuntimeError(f"host leg missing provider witness {witness!r}")
            print("C2C_VARLINK_HOST_CELLBOX_LEG=PASS", flush=True)
        finally:
            if conn is not None:
                conn.close()
            if proc is not None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_bytes(serial_log)


def run_guest_varlink_leg(qemu_bin: str, accel: str, cpu_model: str, log_path: Path, boot_window: float) -> None:
    print(f"==> Leg 2: Tier-3 Linux Guest Varlink + AC-24 Slot-7 smoke ({accel})...", flush=True)
    serial_log = bytearray()
    proc = None
    conn = None
    with socket.socket() as srv:
        srv.bind(("127.0.0.1", 0))
        srv.listen(1)
        srv.settimeout(30)
        cmd = [
            qemu_bin,
            "-machine",
            "q35",
            "-accel",
            accel,
            "-cpu",
            cpu_model,
            "-m",
            "1G",
            "-nographic",
            "-cdrom",
            str(GUEST_ISO),
            "-boot",
            "d",
            "-no-reboot",
            "-monitor",
            "none",
            "-serial",
            f"tcp:127.0.0.1:{srv.getsockname()[1]}",
        ]
        try:
            proc = subprocess.Popen(
                cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
            )
            conn, _ = srv.accept()
            conn.settimeout(0.5)
            deadline = time.monotonic() + boot_window
            while time.monotonic() < deadline:
                if b"C2C_VARLINK_GUEST_E2E_PASS" in serial_log:
                    break
                if b"C2C_VARLINK_GUEST_E2E_FAIL:" in serial_log or b"KERNEL PANIC" in serial_log:
                    time.sleep(0.3)
                    try:
                        serial_log.extend(conn.recv(65536))
                    except OSError:
                        pass
                    break
                if proc.poll() is not None:
                    break
                try:
                    chunk = conn.recv(65536)
                    if not chunk:
                        break
                    serial_log.extend(chunk)
                except socket.timeout:
                    pass

            clean = strip_ansi(bytes(serial_log).decode(errors="replace"))
            assert_no_kernel_faults(clean, "guest-leg")
            required_markers = [
                "[hv-c2c] loaded AC-24 policy",
                "[hv-x86] virtio-mmio c2c-bridge probe",
                "AC24_SLOT7_DEVICE=/dev/hvc0",
                # Prove Layer 1 (GuestBridgeGate) denied NEG1..NEG4 before any IPC call!
                "[hv-c2c] gate-deny sid=1 eid=1",
                "[hv-c2c] gate-deny sid=13 eid=1",
                "AC24_NEG1_SYSTEM_SERVICES_DENIED=PASS",
                "[hv-c2c] gate-deny sid=450 eid=6",
                "AC24_NEG2_UNLISTED_EXPORT_DENIED=PASS",
                "[hv-c2c] gate-deny sid=450 eid=65534",
                "AC24_NEG3_FORGED_STREAM_ID_DENIED=PASS",
                "[hv-c2c] gate-deny sid=450 eid=1",
                "AC24_NEG4_DIGEST_MISMATCH_DENIED=PASS",
                "[hv-c2c] resync after invalid C2CB guest frame: CrcMismatch",
                "AC24_NEG5_BAD_CRC_DROPPED=PASS",
                "AC24_NEG6_RECEIVEQ_FLOOD_BOUNDED=PASS",
                "VARLINK_SOCK_MODE_0600=PASS",
                "VARLINK_INTROSPECTION=PASS",
                "VARLINK_PING_PROXIED=PASS",
                "VARLINK_ECHO_AND_ERRORS=PASS",
                "VARLINK_ONEWAY=PASS",
                "[c2c-diag] oneway notify tag=guest-varlink code=88",
                "VARLINK_STREAM_MORE=PASS",
                "[c2c-diag] stream cancelled",
                "VARLINK_UPGRADE_64KIB=PASS",
                "C2C_VARLINK_GUEST_E2E_PASS",
            ]
            for marker in required_markers:
                if marker not in clean:
                    raise RuntimeError(
                        f"guest leg missing required marker {marker!r}:\n{clean[-5000:]}"
                    )
            print("C2C_VARLINK_TIER3_GUEST_LEG=PASS", flush=True)
        finally:
            if conn is not None:
                conn.close()
            if proc is not None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_bytes(serial_log)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true", help="Use pre-built witness ISOs")
    parser.add_argument("--build-only", action="store_true", help="Build witness ISOs without booting QEMU")
    parser.add_argument("--accel", choices=("auto", "kvm", "tcg"), default="auto")
    parser.add_argument(
        "--guest-timeout",
        type=float,
        default=float(os.environ.get("BOOT_WINDOW", "900")),
        help="Timeout in seconds for Tier-3 Linux guest leg",
    )
    args = parser.parse_args()

    if not args.skip_build:
        build_witness_isos()
    if args.build_only:
        print(f"C2C_VARLINK_ISOS_READY host={HOST_ISO} guest={GUEST_ISO}")
        return 0

    if not HOST_ISO.is_file() or not GUEST_ISO.is_file():
        raise RuntimeError(
            f"witness ISOs missing ({HOST_ISO}, {GUEST_ISO}); run without --skip-build first"
        )

    qemu_bin = os.environ.get("QEMU_X86_BIN", "qemu-system-x86_64")
    accel, cpu_model = detect_accel(args.accel, qemu_bin)
    run_host_cellbox_leg(qemu_bin, accel, cpu_model, WORK_DIR / "host-leg.log")
    run_guest_varlink_leg(
        qemu_bin, accel, cpu_model, WORK_DIR / "guest-leg.log", args.guest_timeout
    )
    print(
        f"C2C_VARLINK_X86_SMOKE=PASS (accel={accel}; scope: QEMU x86_64 dev-preview evidence only, "
        f"not physical Intel VMX/EPT P09 hardware qualification)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
