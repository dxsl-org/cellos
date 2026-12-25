#!/usr/bin/env python3
"""Build a user program on the host and get it onto a running Cellos (B8).

A developer writes a Cell crate (start from `cells/demos/hello-pkg`), cross-builds
it here, and installs it into the `/data/bin` sandbox with the shell builtin
`pkg install`. Guide: docs/guides/cli-dev-workflow.md.

    scripts/cellos-pkg-build.py build  -p hello-pkg [--arch riscv64|aarch64|x86_64] [--sign]
    scripts/cellos-pkg-build.py check  FILE [--arch …]
    scripts/cellos-pkg-build.py push   FILE [--name NAME] [--host H] [--port P] [--user U]
    scripts/cellos-pkg-build.py stage  FILE [--name NAME] [--disk disk_v3.img]

`build` runs cargo with the image lanes' codegen flags, then `check`.
`check` repeats `pkg install`'s structural refusal on the host (cells/tools/cellbox/src/pkg.rs
`inspect`, `valid_name`) so a bad image fails before it is copied: ELF64 LE, the
machine of the target arch, a valid `__ViCell_manifest` that requests no capability,
at most 2 MiB. Like `pkg`, it is early refusal only; the kernel spawn gate decides.
`push` copies FILE to `/data/NAME.pkg` over SFTP (`scp`, needs an sshd built with
`dev-sshd-sftp`), then runs `pkg install /data/NAME.pkg NAME` and `rm` over
`ssh` exec (needs a kernel built with `dev-sshd-shell`). Both are dev-only builds.
`stage` needs neither: with QEMU stopped it copies FILE (mtools `mcopy`) to the FAT32
interop partition P1 of the disk image, which Cellos mounts as `/mnt/sd`; after boot,
`pkg install /mnt/sd/NAME` installs it.

`--sign` signs with the in-repo signer (`scripts/cellos-sign`, dev key unless
`--seed-hex`); a dev-posture kernel also runs an unsigned image, release does not.
"""

from __future__ import annotations

import argparse
import os
import re
import shlex
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellproof.receipt import (  # noqa: E402
    ASSURANCE_ORDER,
    ProofReceipt,
    ReceiptVerificationError,
    pack_elf_note,
    unpack_elf_note,
    verify_receipt_freshness,
)

PROOF_NOTE_SECTION = b".note.cellproof"

# --- mirrors cells/tools/cellbox/src/pkg.rs and libs/abi/src/manifest*.rs -------------
PKG_MAX = 2 * 1024 * 1024
NAME_MAX = 32
PREV_SUFFIX = ".prev"
MANIFEST_MAGIC = 0x5649_4345
MANIFEST_VERSION_V1 = 1
MANIFEST_VERSION = 2
PROTECTION_CLASS_UNTRUSTED = 3
PROTECTION_CLASS_LEGACY = 0xFF
MANIFEST_FLAGS_MASK = (1 << 12) - 1

ARCHES = {
    # arch: (rust target, ELF e_machine, RUSTFLAGS of the image lanes)
    "riscv64": ("riscv64gc-unknown-none-elf", 243, "-C relocation-model=pic"),
    "aarch64": (
        "aarch64-unknown-none-softfloat",
        183,
        "-C relocation-model=pic -C target-feature=+bti,+paca,+pacg",
    ),
    "x86_64": ("x86_64-unknown-none", 62, "-C relocation-model=pic"),
}
OBJCOPY = {
    "riscv64": ["riscv64-unknown-elf-objcopy", "riscv-none-elf-objcopy", "llvm-objcopy"],
    "aarch64": ["aarch64-linux-gnu-objcopy", "llvm-objcopy", "objcopy"],
    "x86_64": ["objcopy", "llvm-objcopy"],
}


class Refused(Exception):
    """The image or name `pkg install` would refuse."""


def valid_name(name: str) -> bool:
    return (
        0 < len(name) <= NAME_MAX
        and name[0].isascii()
        and name[0].isalnum()
        and re.fullmatch(r"[a-z0-9._-]+", name) is not None
        and not name.endswith(PREV_SUFFIX)
    )


def _section(elf: bytes, wanted: bytes) -> bytes | None:
    """The first section named `wanted` (`pkg.rs::section`): only its bounds are
    checked, so NOBITS sections such as `.bss` never fail the image."""
    try:
        shoff = struct.unpack_from("<Q", elf, 0x28)[0]
        shentsize, shnum, shstrndx = struct.unpack_from("<HHH", elf, 0x3A)
    except struct.error as exc:
        raise Refused("malformed ELF section table") from exc
    if shentsize < 0x40 or shnum == 0 or shstrndx >= shnum:
        raise Refused("malformed ELF section table")
    table = []
    for i in range(shnum):
        at = shoff + i * shentsize
        if at + 0x28 > len(elf):
            raise Refused("malformed ELF section table")
        name = struct.unpack_from("<I", elf, at)[0]
        offset, size = struct.unpack_from("<QQ", elf, at + 0x18)
        table.append((name, offset, size))
    _, str_off, str_size = table[shstrndx]
    if str_off + str_size > len(elf):
        raise Refused("malformed ELF section table")
    strtab = elf[str_off : str_off + str_size]
    for name, offset, size in table:
        if name >= len(strtab):
            continue
        end = strtab.find(b"\0", name)
        if strtab[name : end if end >= 0 else len(strtab)] == wanted:
            if offset + size > len(elf):
                raise Refused("malformed ELF section table")
            return elf[offset : offset + size]
    return None


def manifest_flags(record: bytes) -> int:
    """The flags of a valid manifest record (`CellManifest::from_bytes`)."""
    bad = Refused("invalid __ViCell_manifest")
    if len(record) not in (8, 16) or struct.unpack_from("<I", record)[0] != MANIFEST_MAGIC:
        raise bad
    version = record[4]
    if version == MANIFEST_VERSION_V1:
        if len(record) != 8 or record[6] or record[7]:
            raise bad
        flags = record[5]
    elif version == MANIFEST_VERSION:
        if len(record) != 16:
            raise bad
        tier = record[5]
        if tier > PROTECTION_CLASS_UNTRUSTED and tier != PROTECTION_CLASS_LEGACY:
            raise bad
        flags, cap_args_off, reserved = struct.unpack_from("<HII", record, 6)
        if cap_args_off or reserved:
            raise bad
    else:
        raise bad
    if flags & ~MANIFEST_FLAGS_MASK:
        raise bad
    return flags


def inspect(elf: bytes, machine: int) -> bool:
    """`pkg.rs::inspect` for `machine`: raise Refused, else return whether it is signed."""
    if len(elf) > PKG_MAX:
        raise Refused("larger than the 2 MiB package limit")
    if len(elf) < 0x40 or elf[:4] != b"\x7fELF" or elf[4] != 2 or elf[5] != 1:
        raise Refused("not a 64-bit little-endian ELF")
    found = struct.unpack_from("<H", elf, 0x12)[0]
    if found != machine:
        raise Refused(f"built for another architecture (e_machine {found}, want {machine})")
    manifest = _section(elf, b"__ViCell_manifest")
    if manifest is None:
        raise Refused("no __ViCell_manifest section (not a Cell)")
    if manifest_flags(manifest):
        raise Refused(
            "manifest requests capabilities; the kernel only runs that from /bin (not installable)"
        )
    return bool(_section(elf, b"__ViCell_sig"))


def inspect_proof_note(elf: bytes) -> dict | None:
    """Decode `.note.cellproof` if present; raise `Refused` if malformed."""
    raw = _section(elf, PROOF_NOTE_SECTION)
    if raw is None:
        return None
    try:
        return unpack_elf_note(raw)
    except ReceiptVerificationError as exc:
        raise Refused(f"invalid .note.cellproof section: {exc.detail}") from exc


def enforce_proof_policy(
    elf: bytes,
    require_proof: str | None = None,
    allow_partial: bool = False,
) -> dict | None:
    """Validate optional/required `.note.cellproof` assurance ceiling."""
    note = inspect_proof_note(elf)
    if require_proof is None:
        return note
    if require_proof not in ASSURANCE_ORDER:
        raise Refused(f"unknown required proof level {require_proof!r}")
    if note is None:
        raise Refused(
            f"missing .note.cellproof section (required >= {require_proof})"
        )
    level = note["assurance_level"]
    if level == "PartialVerified" and not allow_partial:
        raise Refused(
            f"package carries PartialVerified proof ({note['proved_count']}/"
            f"{note['total_count']} proved); pass --allow-partial to admit human residuals"
        )
    if ASSURANCE_ORDER[level] < ASSURANCE_ORDER[require_proof]:
        raise Refused(
            f"proof level {level} is below required {require_proof}"
        )
    return note
# --- commands ---------------------------------------------------------------------------
def _run(argv: list[str], env: dict[str, str] | None = None) -> None:
    print("+ " + " ".join(shlex.quote(a) for a in argv), flush=True)
    subprocess.run(argv, check=True, env=env, cwd=ROOT)


def _objcopy(arch: str) -> str:
    if os.environ.get("OBJCOPY"):
        return os.environ["OBJCOPY"]
    from shutil import which

    for candidate in OBJCOPY[arch]:
        if which(candidate):
            return candidate
    raise SystemExit(f"no objcopy for {arch} (tried {', '.join(OBJCOPY[arch])}); set OBJCOPY")


def cmd_check(
    path: Path,
    arch: str,
    require_proof: str | None = None,
    allow_partial: bool = False,
) -> int:
    try:
        raw = path.read_bytes()
        signed = inspect(raw, ARCHES[arch][1])
        note = enforce_proof_policy(raw, require_proof=require_proof, allow_partial=allow_partial)
    except OSError as why:
        print(f"check: {path}: {why.strerror}", file=sys.stderr)
        return 1
    except Refused as why:
        print(f"check: {path}: {why}", file=sys.stderr)
        return 1
    proof_tag = (
        f", proof={note['assurance_level']}({note['proved_count']}/{note['total_count']})"
        if note is not None
        else ""
    )
    print(
        f"check: {path}: ok ({arch}, "
        f"{'signed' if signed else 'unsigned: dev posture only'}{proof_tag})"
    )
    return 0


def attach_proof_note_to_elf(elf_path: Path, receipt_path: Path, arch: str, allow_partial: bool = True) -> None:
    """Verify `receipt_path` against ROOT and embed its 64B `.note.cellproof` before signing."""
    receipt = ProofReceipt.load(receipt_path)
    verify_receipt_freshness(receipt, ROOT, allow_partial=allow_partial)
    note_bytes = pack_elf_note(receipt)
    objcopy_bin = _objcopy(arch)
    has_existing = _section(elf_path.read_bytes(), PROOF_NOTE_SECTION) is not None
    with tempfile.NamedTemporaryFile(prefix="cellproof_note_", suffix=".bin", delete=False) as tmp:
        tmp.write(note_bytes)
        tmp_path = Path(tmp.name)
    try:
        flag = "--update-section" if has_existing else "--add-section"
        _run([objcopy_bin, flag, f".note.cellproof={tmp_path}", str(elf_path)])
    finally:
        tmp_path.unlink(missing_ok=True)


def cmd_build(args: argparse.Namespace) -> int:
    target, _, rustflags = ARCHES[args.arch]
    env = dict(os.environ)
    env[f"CARGO_TARGET_{target.upper().replace('-', '_')}_RUSTFLAGS"] = rustflags
    argv = ["cargo", "build", "--release", "--target", target, "-p", args.package]
    if args.arch == "x86_64":
        argv += ["-Z", "build-std=core,alloc"]
    _run(argv, env)
    out = ROOT / "target" / target / "release" / (args.bin or args.package)
    if not out.is_file():
        print(f"build: {out} not found (pass --bin for a crate whose binary has another name)",
              file=sys.stderr)
        return 1
    if getattr(args, "attach_proof", None):
        try:
            attach_proof_note_to_elf(
                out,
                Path(args.attach_proof),
                args.arch,
                allow_partial=getattr(args, "allow_partial", False),
            )
        except ReceiptVerificationError as why:
            print(f"build: proof receipt refused: {why}", file=sys.stderr)
            return 1
    if args.sign:
        sign = [sys.executable, "scripts/cellos-sign", "--quiet", "--objcopy", _objcopy(args.arch)]
        if args.seed_hex:
            sign += ["--seed-hex", args.seed_hex]
        _run(sign + ["--sign", str(out)])
    status = cmd_check(
        out,
        args.arch,
        require_proof=getattr(args, "require_proof", None),
        allow_partial=getattr(args, "allow_partial", False),
    )
    if status == 0:
        print(out)
    return status


def push_commands(name: str) -> tuple[str, str]:
    """Remote staging path and the one shell line that installs it and cleans up."""
    staged = f"/data/{name}.pkg"
    return staged, f"pkg install {staged} {name}; rm {staged}"


def _named(args: argparse.Namespace) -> tuple[Path, str] | int:
    """FILE and its package name after the checks `pkg install` makes, or an exit status."""
    path = Path(args.file)
    name = args.name or path.name
    if not valid_name(name):
        print(f"{args.cmd}: invalid package name {name!r} ([a-z0-9._-], max {NAME_MAX}, "
              f"no {PREV_SUFFIX!r} suffix); pass --name", file=sys.stderr)
        return 2
    if cmd_check(
        path,
        args.arch,
        require_proof=getattr(args, "require_proof", None),
        allow_partial=getattr(args, "allow_partial", False),
    ) != 0:
        return 1
    return path, name


def cmd_push(args: argparse.Namespace) -> int:
    named = _named(args)
    if isinstance(named, int):
        return named
    path, name = named
    staged, line = push_commands(name)
    dest = f"{args.user}@{args.host}"
    common = ["-o", "StrictHostKeyChecking=accept-new"]
    if args.identity:
        common += ["-i", args.identity]
    # OpenSSH 9 scp speaks SFTP by default; -s forces it on older clients.
    _run(["scp", "-s", "-P", str(args.port), *common, str(path), f"{dest}:{staged}"])
    _run(["ssh", "-p", str(args.port), *common, dest, line])
    print(f"push: installed as /data/bin/{name}; run it as `{name}`")
    return 0


# Byte offset of the FAT32 interop partition P1 (`/mnt/sd`): LBA 2048 (gen_disk.ps1, abi::disk).
P1_OFFSET = 2048 * 512


def cmd_stage(args: argparse.Namespace) -> int:
    named = _named(args)
    if isinstance(named, int):
        return named
    path, name = named
    disk = Path(args.disk)
    if not disk.is_file():
        print(f"stage: {disk}: no such disk image", file=sys.stderr)
        return 1
    _run(["mcopy", "-o", "-i", f"{disk}@@{P1_OFFSET}", str(path), f"::/{name}"])
    print(f"stage: {disk}: /mnt/sd/{name}; after boot: pkg install /mnt/sd/{name}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    arch = dict(choices=sorted(ARCHES), default="riscv64", help="target (default riscv64)")

    build = sub.add_parser("build", help="cross-build a package and check it")
    build.add_argument("-p", "--package", required=True)
    build.add_argument("--bin", help="binary name when it differs from the package")
    build.add_argument("--arch", **arch)
    build.add_argument("--attach-proof", help="embed 64B .note.cellproof from verified ProofReceipt JSON")
    build.add_argument("--require-proof", choices=sorted(ASSURANCE_ORDER), help="minimum proof level")
    build.add_argument("--allow-partial", action="store_true", help="admit PartialVerified residuals")
    build.add_argument("--sign", action="store_true", help="sign with scripts/cellos-sign")
    build.add_argument("--seed-hex", help="signing seed (default: the dev key)")

    check = sub.add_parser("check", help="refuse what `pkg install` would refuse")
    check.add_argument("file")
    check.add_argument("--arch", **arch)
    check.add_argument("--require-proof", choices=sorted(ASSURANCE_ORDER), help="minimum proof level")
    check.add_argument("--allow-partial", action="store_true", help="admit PartialVerified residuals")

    push = sub.add_parser("push", help="scp + `pkg install` over ssh")
    push.add_argument("file")
    push.add_argument("--name", help="package name (default: the file name)")
    push.add_argument("--arch", **arch)
    push.add_argument("--require-proof", choices=sorted(ASSURANCE_ORDER), help="minimum proof level")
    push.add_argument("--allow-partial", action="store_true", help="admit PartialVerified residuals")
    push.add_argument("--host", default="127.0.0.1")
    push.add_argument("--port", type=int, default=2222, help="default 2222 (gui/run-desktop.sh hostfwd)")
    push.add_argument("--user", default="dev", help="ignored by sshd (key-only); default dev")
    push.add_argument("-i", "--identity", help="ssh private key")

    stage = sub.add_parser("stage", help="copy into the stopped disk image's /mnt/sd")
    stage.add_argument("file")
    stage.add_argument("--name", help="package name (default: the file name)")
    stage.add_argument("--arch", **arch)
    stage.add_argument("--require-proof", choices=sorted(ASSURANCE_ORDER), help="minimum proof level")
    stage.add_argument("--allow-partial", action="store_true", help="admit PartialVerified residuals")
    stage.add_argument("--disk", default="disk_v3.img", help="default disk_v3.img (run.ps1)")

    args = parser.parse_args(argv)
    if args.cmd == "build":
        return cmd_build(args)
    if args.cmd == "check":
        return cmd_check(
            Path(args.file),
            args.arch,
            require_proof=args.require_proof,
            allow_partial=args.allow_partial,
        )
    if args.cmd == "stage":
        return cmd_stage(args)
    return cmd_push(args)


if __name__ == "__main__":
    sys.exit(main())
