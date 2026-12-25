"""Bounded, deterministic subprocess runner for verification solvers and proof kernels."""

from __future__ import annotations

from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import subprocess
import time
from typing import Mapping, Sequence

try:
    import resource as _resource
except ImportError:  # pragma: no cover (Windows host fallback; WSL2 Linux has resource)
    _resource = None  # type: ignore[assignment]


@dataclass(frozen=True)
class RunnerLimits:
    timeout_ms: int = 15_000
    max_memory_mib: int = 4096
    smt_seed: int = 42


@dataclass(frozen=True)
class CommandOutcome:
    status: str  # "Success" | "Failed" | "Timeout" | "ToolUnavailable"
    returncode: int | None
    stdout: str
    stderr: str
    elapsed_ms: int
    tool_path: str | None


_SAFE_ENV_KEYS = ("PATH", "HOME", "USER", "TMPDIR", "ELAN_HOME", "CARGO_HOME", "RUSTUP_HOME")


def build_deterministic_env(
    limits: RunnerLimits, extra_env: Mapping[str, str] | None = None
) -> dict[str, str]:
    """Construct a scrubbed, seed-pinned environment so solver runs are reproducible."""
    env: dict[str, str] = {}
    for key in _SAFE_ENV_KEYS:
        val = os.environ.get(key)
        if val is not None:
            env[key] = val
    # Ensure ~/.local/bin, ~/.cargo/bin, ~/.elan/bin are discoverable on WSL2/Linux
    home = env.get("HOME", "")
    search_dirs = [
        f"{home}/.elan/bin" if home else "",
        f"{home}/.cargo/bin" if home else "",
        f"{home}/.local/cellproof-venv/bin" if home else "",
        f"{home}/.local/bin" if home else "",
        env.get("PATH", "/usr/bin:/bin"),
    ]
    env["PATH"] = ":".join(p for p in search_dirs if p)
    env["LC_ALL"] = "C.UTF-8"
    env["LANG"] = "C.UTF-8"
    env["PYTHONHASHSEED"] = "0"
    env["Z3_PARAM_SMT_RANDOM_SEED"] = str(limits.smt_seed)
    env["CELLPROOF_SMT_SEED"] = str(limits.smt_seed)
    if extra_env:
        env.update(extra_env)
    return env


def solver_available(tool: str, limits: RunnerLimits | None = None) -> bool:
    """Return True when `tool` resolves to an executable file on the deterministic solver PATH."""
    env = build_deterministic_env(limits or RunnerLimits())
    return shutil.which(tool, path=env.get("PATH")) is not None


def run_bounded(
    argv: Sequence[str],
    *,
    cwd: Path | None = None,
    limits: RunnerLimits | None = None,
    extra_env: Mapping[str, str] | None = None,
    enforce_rlimit_as: bool = False,
) -> CommandOutcome:
    """Execute `argv` without a shell, enforcing wall-clock timeout and deterministic seed."""
    if not argv:
        raise ValueError("argv must not be empty")
    lim = limits or RunnerLimits()
    env = build_deterministic_env(lim, extra_env)

    exe = shutil.which(argv[0], path=env.get("PATH"))
    if exe is None:
        return CommandOutcome(
            status="ToolUnavailable",
            returncode=None,
            stdout="",
            stderr=f"tool not installed or not in PATH: {argv[0]}",
            elapsed_ms=0,
            tool_path=None,
        )

    def _preexec() -> None:
        if enforce_rlimit_as and _resource is not None and lim.max_memory_mib > 0:
            cap_bytes = lim.max_memory_mib * 1024 * 1024
            _resource.setrlimit(_resource.RLIMIT_AS, (cap_bytes, cap_bytes))

    resolved_argv = [exe, *argv[1:]]
    start_ns = time.monotonic_ns()
    try:
        proc = subprocess.run(
            resolved_argv,
            cwd=str(cwd) if cwd is not None else None,
            env=env,
            shell=False,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=max(0.05, lim.timeout_ms / 1000.0),
            preexec_fn=_preexec if (enforce_rlimit_as and os.name == "posix") else None,
            check=False,
        )
        elapsed_ms = max(0, (time.monotonic_ns() - start_ns) // 1_000_000)
        return CommandOutcome(
            status="Success" if proc.returncode == 0 else "Failed",
            returncode=proc.returncode,
            stdout=proc.stdout,
            stderr=proc.stderr,
            elapsed_ms=elapsed_ms,
            tool_path=exe,
        )
    except subprocess.TimeoutExpired as exc:
        elapsed_ms = max(lim.timeout_ms, (time.monotonic_ns() - start_ns) // 1_000_000)
        out = exc.stdout.decode("utf-8", "replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        err = exc.stderr.decode("utf-8", "replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
        return CommandOutcome(
            status="Timeout",
            returncode=None,
            stdout=out,
            stderr=err or f"exceeded timeout_ms={lim.timeout_ms}",
            elapsed_ms=elapsed_ms,
            tool_path=exe,
        )
