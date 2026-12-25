"""Kernel replay for Lean 4 proof drivers (`leanchecker`).

`lean --trust=0` only checks what the elaborator hands to the kernel. Metaprogramming (for example
`addDecl` under `debug.skipKernelTC`) can add a declaration that the kernel never saw, and
`#print axioms` then reports it as clean. Replaying the compiled `.olean` through `leanchecker`
re-checks every declaration of the module in a fresh kernel environment, closing that gap.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from .runner import RunnerLimits, run_bounded


@dataclass(frozen=True)
class ReplayOutcome:
    ok: bool
    status: str  # "Replayed" | "ToolUnavailable" | "CompileFailed" | "ReplayRejected" | "Timeout"
    message: str
    elapsed_ms: int


def replay_module(
    driver: Path,
    limits: RunnerLimits,
    *,
    lake_pkg_dir: Path | None = None,
) -> ReplayOutcome:
    """Compile `driver` to an `.olean` and replay it with `leanchecker`.

    With `lake_pkg_dir`, commands run under `lake env` in that package (so its libraries resolve);
    otherwise the plain `lean` on `PATH` and its own library directory are used.
    """
    module = driver.stem
    out_dir = driver.parent / f"{module}.replay"
    out_dir.mkdir(exist_ok=True)
    olean = out_dir / f"{module}.olean"
    prefix: list[str] = ["lake", "env"] if lake_pkg_dir is not None else []
    cwd = lake_pkg_dir

    comp = run_bounded(
        prefix + ["lean", "--trust=0", f"--root={driver.parent}", "-o", str(olean), str(driver)],
        cwd=cwd,
        limits=limits,
    )
    if comp.status != "Success":
        status = {"ToolUnavailable": "ToolUnavailable", "Timeout": "Timeout"}.get(comp.status, "CompileFailed")
        return ReplayOutcome(False, status, (comp.stdout + "\n" + comp.stderr).strip(), comp.elapsed_ms)

    if lake_pkg_dir is not None:
        probe = run_bounded(prefix + ["printenv", "LEAN_PATH"], cwd=cwd, limits=limits)
    else:
        probe = run_bounded(["lean", "--print-libdir"], limits=limits)
    if probe.status != "Success" or not probe.stdout.strip():
        return ReplayOutcome(False, "ToolUnavailable", "cannot resolve the Lean search path", comp.elapsed_ms)
    search = f"{probe.stdout.strip()}:{out_dir}"

    rep = run_bounded(
        prefix + ["env", f"LEAN_PATH={search}", "leanchecker", module],
        cwd=cwd,
        limits=limits,
    )
    elapsed = comp.elapsed_ms + rep.elapsed_ms
    if rep.status == "Success":
        return ReplayOutcome(True, "Replayed", "", elapsed)
    if rep.status == "ToolUnavailable":
        return ReplayOutcome(False, "ToolUnavailable", "leanchecker not found", elapsed)
    if rep.status == "Timeout":
        return ReplayOutcome(False, "Timeout", "leanchecker timed out", elapsed)
    return ReplayOutcome(
        False,
        "ReplayRejected",
        "kernel replay rejected the module:\n" + (rep.stdout + "\n" + rep.stderr).strip(),
        elapsed,
    )
