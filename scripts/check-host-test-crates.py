#!/usr/bin/env python3
"""Every workspace crate that contains `#[test]` must be listed in
scripts/host-test-crates.txt; `ci` rows must be named with `-p <crate>` in
.github/workflows/ci.yml, `gui-ci` rows in gui/.github/workflows/ci.yml (when
the gui/ submodule is checked out), and other rows need a reason. Stops new
test suites from silently never running (architecture review: 46+ crates had
unrun tests). Exit 0 when consistent, 1 otherwise.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STATUSES = {"ci", "gui-ci", "untested", "not-host-testable"}
# The core workspace and the graphical stack's (gui/Cargo.toml, the gui/ git
# submodule; absent from a CLI-only checkout).
WORKSPACES = ("Cargo.toml", "gui/Cargo.toml")


def present(manifest: str) -> bool:
    return (ROOT / manifest).is_file()


def crates_with_tests() -> set[str]:
    packages = []
    for manifest in filter(present, WORKSPACES):
        packages += json.loads(subprocess.run(
            ["cargo", "metadata", "--no-deps", "--format-version", "1",
             "--manifest-path", str(ROOT / manifest)],
            cwd=ROOT, check=True, capture_output=True, text=True).stdout)["packages"]
    found = set()
    for package in packages:
        crate_dir = Path(package["manifest_path"]).parent
        for source in crate_dir.rglob("*.rs"):
            if "target" in source.relative_to(crate_dir).parts:
                continue
            if "#[test]" in source.read_text(errors="ignore"):
                found.add(package["name"])
                break
    return found


def main() -> int:
    rows: dict[str, tuple[str, str]] = {}
    errors: list[str] = []
    for number, line in enumerate((ROOT / "scripts/host-test-crates.txt").read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        name, status, *reason = line.split()
        if status not in STATUSES:
            errors.append(f"line {number}: unknown status {status!r}")
        rows[name] = (status, " ".join(reason))

    ci_named = set(re.findall(r"-p\s+([\w-]+)", (ROOT / ".github/workflows/ci.yml").read_text()))
    gui_ci_path = ROOT / "gui/.github/workflows/ci.yml"
    gui_ci_named = (
        set(re.findall(r"-p\s+([\w-]+)", gui_ci_path.read_text()))
        if present("gui/Cargo.toml") and gui_ci_path.is_file()
        else set()
    )
    present_crates = crates_with_tests()
    partial = not all(map(present, WORKSPACES))
    unseen: list[str] = []
    for name in sorted(present_crates - rows.keys()):
        errors.append(f"{name}: contains #[test] but is missing from scripts/host-test-crates.txt")
    for name, (status, reason) in sorted(rows.items()):
        if name not in present_crates:
            # Without the gui/ submodule its crates' rows name nothing on disk.
            (unseen if partial else errors).append(
                f"{name}: listed but no workspace crate with #[test] has that name")
        elif status == "ci" and name not in ci_named:
            errors.append(f"{name}: status ci but ci.yml never runs `-p {name}`")
        elif status == "gui-ci" and name not in gui_ci_named:
            errors.append(f"{name}: status gui-ci but gui/.github/workflows/ci.yml never runs `-p {name}`")
        elif status not in {"ci", "gui-ci"} and not reason:
            errors.append(f"{name}: status {status} needs a reason")

    for error in errors:
        print(f"FAIL {error}")
    if errors:
        return 1
    if unseen:
        print(f"NOTE: gui/ is not checked out; {len(unseen)} row(s) not checked "
              f"({', '.join(line.split(':', 1)[0] for line in unseen)})")
    run_core = sum(1 for status, _ in rows.values() if status == "ci")
    run_gui = sum(1 for status, _ in rows.values() if status == "gui-ci")
    print(f"host test crates: OK ({run_core} run by ci.yml, {run_gui} run by gui CI, "
          f"{len(rows) - run_core - run_gui} listed with a reason)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
