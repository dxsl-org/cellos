"""Verifiable Subset Gates for C (`posix-shim`/`mlibc`) and C++ (`cpp-hosted`, ADR-0034)."""

from __future__ import annotations

import re

from ..anticheat import strip_c_zig_noncode
from . import OutOfSubsetFinding, SubsetReport


def _line_of(text: str, pos: int) -> int:
    return text.count("\n", 0, pos) + 1


_C_OUT_OF_SUBSET_RULES: tuple[tuple[str, re.Pattern[str], str, str], ...] = (
    (
        "C_ALLOCA",
        re.compile(r"\b(?:__builtin_)?alloca\s*\("),
        "dynamic stack allocation alloca() is unbounded",
        "Use a fixed-capacity buffer with explicit length precondition.",
    ),
    (
        "C_SETJMP_LONGJMP",
        re.compile(r"\b(?:setjmp|longjmp|_setjmp|_longjmp)\s*\("),
        "non-local control flow setjmp/longjmp breaks structured VCGen",
        "Return explicit status codes instead of longjmp.",
    ),
    (
        "C_GOTO",
        re.compile(r"\bgoto\s+[A-Za-z_][A-Za-z0-9_]*\s*;"),
        "unstructured goto jump outside verifiable C subset",
        "Rewrite using structured loops/early return or provide a manual Lean 4 proof.",
    ),
    (
        "C_INLINE_ASM",
        re.compile(r"\b(?:__asm__|__asm|asm)\s*(?:volatile\b|\()"),
        "inline assembly requires ISA-level manual proof",
        "Move assembly behind an attested hardware trait or V4/manual Lean 4 proof.",
    ),
    (
        "C_VARIADIC_DEF",
        re.compile(r",\s*\.\.\.\s*\)"),
        "variadic C function definition lacks static type safety",
        "Use fixed-arity typed parameters.",
    ),
)

_CPP_EXTRA_RULES: tuple[tuple[str, re.Pattern[str], str, str], ...] = (
    (
        "CPP_EXCEPTIONS",
        re.compile(r"\b(?:throw|try|catch)\b"),
        "C++ exception unwinding is outside automated deductive subset",
        "Compile logic without exceptions or provide a developer-authored Lean 4 proof + residual boundary.",
    ),
    (
        "CPP_RTTI",
        re.compile(r"\b(?:dynamic_cast|typeid)\b"),
        "dynamic RTTI dispatch is outside verifiable C++ subset",
        "Use static polymorphism/enums or manual Lean 4 proof.",
    ),
    (
        "CPP_REINTERPRET_CAST",
        re.compile(r"\breinterpret_cast\s*<"),
        "reinterpret_cast violates typed memory aliasing model",
        "Use explicit byte serialization or supply a manual proof + residual assumption.",
    ),
)

# ADR-0034 §4 & §5: every `extern "C"` entrypoint must be `noexcept` and pass no float/double.
_EXTERN_C_SIG_RE = re.compile(
    r'extern\s+"C"\s+([^{;]+?)\s*(?:\{|;)',
    re.DOTALL,
)
_FLOAT_TYPE_RE = re.compile(r"\b(?:float|double|__m128|__m256|__m512)\b")


def check_c_subset(text: str, file_label: str = "<c>") -> SubsetReport:
    code = strip_c_zig_noncode(text, keep_spec_comments=False)
    findings: list[OutOfSubsetFinding] = []
    for rule_id, pat, msg, hint in _C_OUT_OF_SUBSET_RULES:
        for m in pat.finditer(code):
            ln = _line_of(code, m.start())
            findings.append(OutOfSubsetFinding(rule_id, file_label, ln, ln, msg, hint))

    # Detect obvious runtime Variable-Length Array declarations inside function bodies:
    # e.g., `uint8_t buf[n];` where `n` starts with a lowercase identifier (not ALL_CAPS macro/const or literal)
    vla_re = re.compile(
        r"\b(?:u?int(?:8|16|32|64)_t|char|int|long|size_t)\s+[A-Za-z_]\w*\s*\[\s*([a-z]\w*)\s*\]\s*;"
    )
    for m in vla_re.finditer(code):
        ln = _line_of(code, m.start())
        findings.append(
            OutOfSubsetFinding(
                "C_VLA",
                file_label,
                ln,
                ln,
                f"variable-length array indexed by runtime variable '{m.group(1)}'",
                "Use a constant upper-bounded array size and check `n <= MAX`.",
            )
        )

    findings.sort(key=lambda f: (f.line_start, f.rule_id))
    return SubsetReport(language="c", in_subset=(len(findings) == 0), findings=tuple(findings))


def check_cpp_subset(text: str, file_label: str = "<cpp>") -> SubsetReport:
    # Strip C++ raw/normal strings and comments, EXCEPT preserve `"C"` in `extern "C"` first!
    extern_marked = re.sub(r'extern\s+"C"', "extern __EXTERN_C__", text)
    code = strip_c_zig_noncode(extern_marked, keep_spec_comments=False)
    code = code.replace("extern __EXTERN_C__", 'extern "C"')

    findings: list[OutOfSubsetFinding] = []
    for rule_id, pat, msg, hint in (*_C_OUT_OF_SUBSET_RULES, *_CPP_EXTRA_RULES):
        for m in pat.finditer(code):
            ln = _line_of(code, m.start())
            findings.append(OutOfSubsetFinding(rule_id, file_label, ln, ln, msg, hint))

    for m in _EXTERN_C_SIG_RE.finditer(code):
        sig = m.group(1)
        if "(" not in sig or ")" not in sig:
            continue
        ln = _line_of(code, m.start())
        end_ln = _line_of(code, m.end())
        if "noexcept" not in sig:
            findings.append(
                OutOfSubsetFinding(
                    "CPP_ADR0034_MISSING_NOEXCEPT",
                    file_label,
                    ln,
                    end_ln,
                    'ADR-0034 violation: extern "C" C++ entrypoint lacks `noexcept`',
                    'Add `noexcept` to every `extern "C"` signature so unwinding never crosses FFI.',
                )
            )
        if _FLOAT_TYPE_RE.search(sig):
            findings.append(
                OutOfSubsetFinding(
                    "CPP_ADR0034_FLOAT_FFI",
                    file_label,
                    ln,
                    end_ln,
                    'ADR-0034 H1 violation: float/vector type across extern "C" ABI boundary',
                    "Pass fixed-point integers or byte buffers across the FFI boundary.",
                )
            )

    findings.sort(key=lambda f: (f.line_start, f.rule_id))
    return SubsetReport(language="cpp", in_subset=(len(findings) == 0), findings=tuple(findings))
