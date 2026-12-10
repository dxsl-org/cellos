#!/usr/bin/env python3
"""The core workspace must not reach into the graphical stack (gui/).

Cellos core is the kernel, the terminal and the CLI cells; the compositor,
Lipos and the GUI apps live in their own Cargo workspace (gui/Cargo.toml), in
the git submodule gui/ (dxsl-org/cellos-gui). This gate keeps the dependency
edge one-way (gui → core, never core → gui):

  * no member of the root workspace lives under gui/;
  * no package of the root workspace has a path dependency under gui/;
  * the root manifest excludes gui/, so cargo never adopts a gui crate;
  * gui/ is registered as a submodule in .gitmodules.

The checks read only the core's manifests, so they hold with or without the
submodule checked out. Exit 0 when the boundary holds, 1 otherwise.
"""

from __future__ import annotations

import json
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GUI = ROOT / "gui"


def under_gui(path: str | Path) -> bool:
    return Path(path).resolve().is_relative_to(GUI.resolve())


def main() -> int:
    errors: list[str] = []
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if "gui" not in manifest.get("workspace", {}).get("exclude", []):
        errors.append('Cargo.toml: [workspace] exclude must list "gui"')
    gitmodules = ROOT / ".gitmodules"
    if not gitmodules.is_file() or not any(
            line.split("=", 1)[0].strip() == "path" and line.split("=", 1)[1].strip() == "gui"
            for line in gitmodules.read_text(encoding="utf-8").splitlines() if "=" in line):
        errors.append(".gitmodules: gui/ must be the cellos-gui submodule (path = gui)")

    meta = json.loads(subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1",
         "--manifest-path", str(ROOT / "Cargo.toml")],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout)
    for package in meta["packages"]:
        manifest_path = Path(package["manifest_path"])
        rel = manifest_path.relative_to(ROOT).as_posix() if manifest_path.is_relative_to(ROOT) else str(manifest_path)
        if under_gui(manifest_path):
            errors.append(f"{rel}: core workspace member lives under gui/")
        for dep in package["dependencies"]:
            if dep.get("path") and under_gui(dep["path"]):
                errors.append(f"{rel}: depends on `{dep['name']}` under gui/ (core must not depend on the GUI)")

    for error in errors:
        print(f"FAIL {error}")
    if errors:
        return 1
    state = "checked out" if (GUI / "Cargo.toml").is_file() else "not checked out"
    print(f"gui boundary: OK ({len(meta['packages'])} core packages, none reach into gui/; "
          f"gui/ submodule {state})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
