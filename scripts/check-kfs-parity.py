#!/usr/bin/env python3
"""Fail when the two RV64 packagers place different files in VIFS1.

`scripts/gen-disk-ci.sh` (Linux/CI) and `gen_disk.ps1` (Windows) must embed the
same VIFS1 (kernel_fs.img) paths: a cell present in one ramdisk only boots on one
host family, and the shell's foreground launch resolves only through VIFS1.
Compared is the set of destination literals (`"/..."`) in each script's kfs_args
section; conditions (presence guards, env switches) are not compared.
Exit 0 on parity, 1 with the one-sided paths listed.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DESTINATION = re.compile(r'"(/[^"]*)"')
# Built only by gen-disk-ci.sh: the recovery-demo packaging feature (gen_disk.ps1
# deletes these artifacts), the capacity lane's heavy cell and the dev sshd image
# (CELLOS_DEV_SSHD=1, scripts/build-dev-sshd-image.sh; never a Windows/canonical image).
LINUX_ONLY = {
    "/bin/recovery-authority", "/bin/recovery-worker", "/bin/recovery-client",
    "/bin/heavy-probe", "/bin/sshd",
}


def destinations(path: Path, start: str, end: str) -> set:
    text = path.read_text(encoding="utf-8")
    begin = text.index(start)
    section = text[begin:text.index(end, begin)]
    found = set()
    for line in section.splitlines():
        code = line.split("#", 1)[0]
        found.update(DESTINATION.findall(code))
    return found


def main() -> int:
    linux = destinations(ROOT / "scripts/gen-disk-ci.sh", "kfs_args=(", "table_args=(") - LINUX_ONLY
    windows = destinations(ROOT / "gen_disk.ps1", "$kfs_args = @(", "$table_args = @(")
    if not linux:
        print("FAIL: no VIFS1 destinations parsed from scripts/gen-disk-ci.sh", file=sys.stderr)
        return 1
    if linux == windows:
        print(f"OK: VIFS1 parity ({len(linux)} paths)")
        return 0
    for path in sorted(linux - windows):
        print(f"FAIL: {path} is in gen-disk-ci.sh's VIFS1 but not gen_disk.ps1's", file=sys.stderr)
    for path in sorted(windows - linux):
        print(f"FAIL: {path} is in gen_disk.ps1's VIFS1 but not gen-disk-ci.sh's", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
