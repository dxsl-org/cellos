"""Verifiable Subset Gates for C, C++, Zig, and Monty-Python (Phase 03).

Functions inside the declared subset qualify for automated mechanical verification (`V1..V4`).
Functions using constructs outside the subset are flagged with exact line spans so CellProof
refuses fake automatic verification and requires a developer-authored mathematical proof
(`PartialVerified < 100%`).
"""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class OutOfSubsetFinding:
    rule_id: str
    file: str
    line_start: int
    line_end: int
    message: str
    hint: str


@dataclass(frozen=True)
class SubsetReport:
    language: str
    in_subset: bool
    findings: tuple[OutOfSubsetFinding, ...]


from .c_cpp import check_c_subset, check_cpp_subset  # noqa: E402
from .python_monty import check_python_monty_subset  # noqa: E402
from .zig import check_zig_subset  # noqa: E402


def check_language_subset(text: str, language: str, file_label: str = "<memory>") -> SubsetReport:
    lang = language.lower()
    if lang == "c":
        return check_c_subset(text, file_label)
    if lang == "cpp":
        return check_cpp_subset(text, file_label)
    if lang == "zig":
        return check_zig_subset(text, file_label)
    if lang == "python":
        return check_python_monty_subset(text, file_label)
    if lang in ("rust", "lean4"):
        return SubsetReport(language=lang, in_subset=True, findings=())
    raise ValueError(f"unsupported language for subset gate: {language}")


__all__ = [
    "OutOfSubsetFinding",
    "SubsetReport",
    "check_c_subset",
    "check_cpp_subset",
    "check_language_subset",
    "check_python_monty_subset",
    "check_zig_subset",
]
