"""Verifiable Subset Gate for Zig (`libs/zig-syscall` & Tier-2 Zig modules)."""

from __future__ import annotations

import re

from ..anticheat import strip_c_zig_noncode
from . import OutOfSubsetFinding, SubsetReport


def _line_of(text: str, pos: int) -> int:
    return text.count("\n", 0, pos) + 1


_ZIG_OUT_OF_SUBSET_RULES: tuple[tuple[str, re.Pattern[str], str, str], ...] = (
    (
        "ZIG_RAW_PTR_CAST",
        re.compile(r"@(?:ptrCast|ptrFromInt|intFromPtr|alignCast)\s*\("),
        "raw pointer/integer reinterpretation is outside auto-verifiable Zig subset",
        "Use typed slices `[]const u8` / `[]T` or attach a developer-authored Lean 4 proof.",
    ),
    (
        "ZIG_RUNTIME_SAFETY_OFF",
        re.compile(r"@setRuntimeSafety\s*\(\s*false\s*\)"),
        "@setRuntimeSafety(false) disables bounds/overflow traps without static proof",
        "Keep runtime safety enabled or prove bounds via Lean 4 V3/V4.",
    ),
    (
        "ZIG_INLINE_ASM",
        re.compile(r"\basm\s+volatile\b|\basm\s*\("),
        "Zig inline assembly (e.g. raw syscall) cannot be auto-discharged by AIR VCGen",
        "Isolate raw syscall in `libs/zig-syscall` and supply residual assumption + manual Lean 4 proof.",
    ),
    (
        "ZIG_C_VARIADIC",
        re.compile(r"@cVa(?:Start|Arg|End|Copy)\s*\("),
        "C variadic intrinsics are outside verifiable Zig subset",
        "Use fixed-signature Zig slices or structs.",
    ),
    (
        "ZIG_UNDEFINED_INIT",
        re.compile(r"=\s*undefined\s*;"),
        "uninitialized `undefined` memory requires manual initialization proof",
        "Zero-initialize (`std.mem.zeroes` / `[_]u8{0} ** N`) or provide manual proof.",
    ),
)


def check_zig_subset(text: str, file_label: str = "<zig>") -> SubsetReport:
    code = strip_c_zig_noncode(text, keep_spec_comments=False)
    findings: list[OutOfSubsetFinding] = []
    for rule_id, pat, msg, hint in _ZIG_OUT_OF_SUBSET_RULES:
        for m in pat.finditer(code):
            ln = _line_of(code, m.start())
            findings.append(OutOfSubsetFinding(rule_id, file_label, ln, ln, msg, hint))
    findings.sort(key=lambda f: (f.line_start, f.rule_id))
    return SubsetReport(language="zig", in_subset=(len(findings) == 0), findings=tuple(findings))
