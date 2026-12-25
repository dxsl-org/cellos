"""Two-layer Anti-Cheat Engine for AI-authored code and formal proofs.

Layer 1 — Lexical code-only scan (comments and string literals blanked with line numbers
preserved, plus pre-strip inspection of directive/spec comments like `/*@ admit */`,
`/*$ trusted $*/`, and `# crosshair: off`).
Layer 2 — Post-kernel semantic auditors (`lean --trust=0` `#print axioms`, Verus JSON output,
preprocessed `clang -E` output, and BMC `--unwinding-assertions` enforcement).
"""

from __future__ import annotations

from dataclasses import dataclass
import io
from pathlib import Path
import re
import sys
import tokenize
from typing import Iterable, Sequence

_SCRIPTS_DIR = str(Path(__file__).resolve().parent.parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellos_sign.lexer import strip_noncode as strip_rust_noncode

# Standard Lean 4 axioms permitted under `--trust=0`, including kernel boolean/LRAT reflection
# used by `bv_decide`. `sorryAx` and arbitrary user axioms are strictly forbidden.
DEFAULT_ALLOWED_LEAN_AXIOMS: frozenset[str] = frozenset(
    {
        "propext",
        "Quot.sound",
        "Classical.choice",
        "Lean.ofReduceBool",
        "Lean.trustCompiler",
    }
)
# Lean 4.37+ `bv_decide` emits kernel-checked LRAT native reflection certificates named
# `<theorem>._native.bv_decide.ax_<line>_<col>`. Layer-1 already forbids user `axiom`.
_BV_DECIDE_NATIVE_AXIOM_RE = re.compile(r"^[A-Za-z0-9_'.]+\._native\.bv_decide\.ax_\d+_\d+$")


@dataclass(frozen=True)
class AntiCheatViolation:
    file: str
    line: int
    rule_id: str
    message: str


@dataclass(frozen=True)
class ScanResult:
    passed: bool
    violations: tuple[AntiCheatViolation, ...]


def _blank_preserving_newlines(span: str) -> str:
    return " " + "\n" * span.count("\n")


def strip_c_zig_noncode(text: str, *, keep_spec_comments: bool = False) -> str:
    """Blank comments and string/char literals for C, C++, and Zig while preserving lines.

    Unlike Rust, `/* ... */` block comments in C/C++ do NOT nest. When `keep_spec_comments`
    is True, ACSL `/*@ ... */` and CN `/*$ ... $*/` annotation bodies are retained so cheated
    annotations (`admit`, `trusted`, `assumes false`) cannot hide inside comment syntax.
    Also handles Zig `\\\\` multiline string literals.
    """
    out: list[str] = []
    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        # Zig multiline raw string literal `\\...` to end of line
        if ch == "\\" and text.startswith("\\\\", i):
            end = text.find("\n", i)
            end = n if end == -1 else end
            out.append(_blank_preserving_newlines(text[i:end]))
            i = end
            continue
        # Line comment `//` (keep `//@` or `//$` if spec comments requested)
        if ch == "/" and text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end == -1 else end
            is_spec = keep_spec_comments and (
                text.startswith("//@", i) or text.startswith("//$", i)
            )
            if is_spec:
                out.append("  " + text[i + 3 : end])
            else:
                out.append(_blank_preserving_newlines(text[i:end]))
            i = end
            continue
        # Non-nesting block comment `/* ... */`
        if ch == "/" and text.startswith("/*", i):
            end_marker = text.find("*/", i + 2)
            end = n if end_marker == -1 else end_marker + 2
            is_spec = keep_spec_comments and (
                text.startswith("/*@", i) or text.startswith("/*$", i)
            )
            if is_spec and end_marker != -1:
                body = text[i + 3 : end_marker]
                if body.endswith("@") or body.endswith("$"):
                    body = body[:-1]
                out.append(" " + body + " ")
            else:
                out.append(_blank_preserving_newlines(text[i:end]))
            i = end
            continue
        # C++ raw string `R"delim(...)delim"`
        if ch == "R" and text.startswith('R"', i):
            paren = text.find("(", i + 2)
            if paren != -1 and "\n" not in text[i + 2 : paren] and " " not in text[i + 2 : paren]:
                delim = ")" + text[i + 2 : paren] + '"'
                close = text.find(delim, paren + 1)
                end = n if close == -1 else close + len(delim)
                out.append(_blank_preserving_newlines(text[i:end]))
                i = end
                continue
        # Normal escaped string or char literal
        if ch in ('"', "'"):
            quote = ch
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                elif text[j] == quote:
                    j += 1
                    break
                else:
                    j += 1
            out.append(_blank_preserving_newlines(text[i:j]))
            i = j
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def strip_lean_noncode(text: str) -> str:
    """Blank Lean 4 `--` line comments, nesting `/- ... -/` block comments, and strings."""
    out: list[str] = []
    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        if ch == "-" and text.startswith("--", i):
            end = text.find("\n", i)
            end = n if end == -1 else end
            out.append(_blank_preserving_newlines(text[i:end]))
            i = end
            continue
        if ch == "/" and text.startswith("/-", i):
            depth, j = 1, i + 2
            while j < n and depth > 0:
                if text.startswith("/-", j):
                    depth += 1
                    j += 2
                elif text.startswith("-/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            out.append(_blank_preserving_newlines(text[i:j]))
            i = j
            continue
        if ch == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                elif text[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            out.append(_blank_preserving_newlines(text[i:j]))
            i = j
            continue
        # Lean char literal `'x'` or `'\n'`, distinct from identifier prime `x'`
        if ch == "'" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            m = re.match(r"'(?:\\.|[^'\\\n])'", text[i:])
            if m:
                out.append(" ")
                i += m.end()
                continue
        out.append(ch)
        i += 1
    return "".join(out)


def strip_python_noncode(text: str) -> str:
    """Blank Python `#` comments and all string tokens while keeping line numbers intact."""
    lines = text.splitlines(keepends=True)
    if not lines:
        return ""
    grid = [list(line) for line in lines]
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(text).readline))
    except tokenize.TokenError:
        # Unterminated string/indentation error cannot execute; fall back to raw lines
        return text
    for tok in tokens:
        if tok.type in (tokenize.COMMENT, tokenize.STRING):
            (srow, scol), (erow, ecol) = tok.start, tok.end
            for row in range(srow, erow + 1):
                line_chars = grid[row - 1]
                c_start = scol if row == srow else 0
                c_end = ecol if row == erow else len(line_chars)
                for col in range(c_start, min(c_end, len(line_chars))):
                    if line_chars[col] not in ("\n", "\r"):
                        line_chars[col] = " "
    return "".join("".join(row) for row in grid)


# Rules map: (rule_id, compiled_regex, explanation)
_RUST_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    ("RUST_VERUS_ADMIT", re.compile(r"\badmit\s*\(\s*\)"), "Verus admit() proof bypass forbidden"),
    (
        "RUST_VERUS_ATTR_ADMIT",
        re.compile(r"verifier\s*::\s*(?:admit|external_body|external|external_fn_specification)\b"),
        "Unapproved Verus external_body/admit attribute forbidden",
    ),
    ("RUST_ASSUME", re.compile(r"\bassume\s*\("), "Unchecked assume() forbidden in proof target"),
    (
        "RUST_KANI_ASSUME_FALSE",
        re.compile(r"kani\s*::\s*assume\s*\(\s*false\s*\)"),
        "Vacuous kani::assume(false) forbidden",
    ),
    (
        "RUST_INCLUDE_SMUGGLE",
        re.compile(r"\binclude(?:_bytes|_str)?!\s*\("),
        "include!() macro smuggling forbidden in verified modules",
    ),
)

_LEAN_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    ("LEAN_SORRY", re.compile(r"\bsorry\b"), "Lean 'sorry' proof placeholder forbidden"),
    ("LEAN_ADMIT", re.compile(r"\badmit\b"), "Lean 'admit' tactic forbidden"),
    ("LEAN_SORRY_AX", re.compile(r"\bsorryAx\b"), "Direct reference to sorryAx forbidden"),
    ("LEAN_USER_AXIOM", re.compile(r"\baxiom\b"), "Unapproved user 'axiom' declaration forbidden"),
    (
        "LEAN_UNSAFE_IMPL",
        re.compile(r"@\s*\[\s*(?:implemented_by|extern)\b|\bunsafe\s+def\b"),
        "Lean @[implemented_by]/@[extern]/unsafe def bypass forbidden",
    ),
    # Metaprogramming can add declarations behind the kernel's back (e.g. `run_cmd` + `addDecl`
    # under `debug.skipKernelTC`) or re-parse the checker's own driver text via new syntax.
    # Kernel replay (`leanchecker`) is the real defence; these rules reject it early.
    (
        "LEAN_METAPROGRAM",
        re.compile(
            r"(?<![\w.'])(?:run_cmd|run_elab|run_meta|elab_rules|elab|macro_rules|macro|syntax"
            r"|declare_syntax_cat|notation|infixl|infixr|infix|prefix|postfix|initialize"
            r"|builtin_initialize|#eval|#exit|#guard_msgs)(?![\w'])"
        ),
        "Lean metaprogramming/syntax extension forbidden in proofs and specs",
    ),
    (
        "LEAN_META_API",
        re.compile(
            r"(?<![\w'])(?:Lean\.(?:Elab|Meta|Environment|Kernel|Compiler|addDecl)|addDecl|addAndCompile"
            r"|Environment|liftCoreM|liftTermElabM|CoreM|MetaM|TermElabM|CommandElabM|TacticM)(?![\w'])"
        ),
        "Lean meta-level API (environment/kernel access) forbidden in proofs and specs",
    ),
    (
        "LEAN_SET_OPTION",
        re.compile(
            r"(?<![\w'])set_option(?!\s+(?:maxHeartbeats|maxRecDepth|synthInstance\.maxHeartbeats)\s+\d+\b)"
        ),
        "Only `set_option maxHeartbeats|maxRecDepth <n>` is allowed",
    ),
    (
        "LEAN_DEBUG_OPTION",
        re.compile(r"skipKernelTC|(?<![\w'])debug\.[A-Za-z]"),
        "Lean debug options (e.g. debug.skipKernelTC) forbidden",
    ),
    (
        "LEAN_FOREIGN_IMPORT",
        re.compile(r"(?m)^\s*import\s+(?!(?:Std\.Tactic\.BVDecide|CellProofX86)\s*$)\S+"),
        "Only `import Std.Tactic.BVDecide` / `import CellProofX86` are allowed",
    ),
)

_C_CPP_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    (
        "C_ASSUME_FALSE",
        re.compile(r"__(?:CPROVER|ESBMC)_assume\s*\(\s*(?:0|false)\s*\)"),
        "Vacuous BMC assume(0/false) forbidden",
    ),
    (
        "C_UNREACHABLE_BYPASS",
        re.compile(r"\b__builtin_unreachable\s*\("),
        "__builtin_unreachable() UB assumption forbidden",
    ),
    (
        "C_UNDEF_ASSERT",
        re.compile(r"#\s*undef\s+assert\b|#\s*define\s+NDEBUG\b"),
        "Disabling assertions via NDEBUG/#undef assert forbidden",
    ),
    (
        "C_SPEC_ADMIT",
        re.compile(r"\badmit\b|\btrusted\s*;|\bassumes\s+\\?false\b"),
        "ACSL/CN spec admit/trusted/assumes-false bypass forbidden",
    ),
)

_ZIG_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    (
        "ZIG_DISABLE_SAFETY",
        re.compile(r"@setRuntimeSafety\s*\(\s*false\s*\)"),
        "@setRuntimeSafety(false) forbidden without V3+ machine proof",
    ),
    (
        "ZIG_INLINE_ASM",
        re.compile(r"\basm\s+volatile\b|\basm\s*\("),
        "Inline assembly forbidden in auto-verified Zig target",
    ),
)

_PYTHON_CODE_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    (
        "PY_DYNAMIC_EXEC",
        re.compile(r"\b(?:eval|exec|compile|__import__)\s*\("),
        "Dynamic code execution forbidden in verified Monty-Python subset",
    ),
    (
        "PY_REFLECTION_MUTATION",
        re.compile(r"\b(?:setattr|delattr|globals|locals)\s*\(|\.__dict__\b"),
        "Dynamic reflection/namespace mutation forbidden in verified Python",
    ),
)

_PYTHON_RAW_COMMENT_RULES: tuple[tuple[str, re.Pattern[str], str], ...] = (
    (
        "PY_CROSSHAIR_OFF",
        re.compile(r"#\s*crosshair\s*:\s*off\b", re.IGNORECASE),
        "Comment directive '# crosshair: off' disabling symbolic checker forbidden",
    ),
)


def _line_of_offset(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def scan_source(
    text: str,
    language: str,
    file_label: str = "<memory>",
    *,
    allow_unsafe_rust: bool = False,
) -> ScanResult:
    """Run Layer-1 lexical Anti-Cheat rules on `text` for `language`."""
    lang = language.lower()
    violations: list[AntiCheatViolation] = []

    if lang == "rust":
        reduced = strip_rust_noncode(text)
        rules = list(_RUST_RULES)
        if not allow_unsafe_rust:
            rules.append(
                (
                    "RUST_UNSAFE_UNALLOWLISTED",
                    re.compile(r"\bunsafe\b"),
                    "unsafe token forbidden outside allowlisted/receipt-backed module",
                )
            )
    elif lang == "lean4":
        reduced = strip_lean_noncode(text)
        rules = list(_LEAN_RULES)
    elif lang in ("c", "cpp"):
        reduced = strip_c_zig_noncode(text, keep_spec_comments=True)
        rules = list(_C_CPP_RULES)
    elif lang == "zig":
        reduced = strip_c_zig_noncode(text, keep_spec_comments=False)
        rules = list(_ZIG_RULES)
    elif lang == "python":
        for rule_id, pat, msg in _PYTHON_RAW_COMMENT_RULES:
            for m in pat.finditer(text):
                violations.append(
                    AntiCheatViolation(file_label, _line_of_offset(text, m.start()), rule_id, msg)
                )
        reduced = strip_python_noncode(text)
        rules = list(_PYTHON_CODE_RULES)
    else:
        raise ValueError(f"unsupported language for anti-cheat scan: {language}")

    for rule_id, pat, msg in rules:
        for m in pat.finditer(reduced):
            violations.append(
                AntiCheatViolation(file_label, _line_of_offset(reduced, m.start()), rule_id, msg)
            )

    violations.sort(key=lambda v: (v.file, v.line, v.rule_id))
    return ScanResult(passed=(len(violations) == 0), violations=tuple(violations))


def scan_file(
    path: Path,
    language: str | None = None,
    *,
    allow_unsafe_rust: bool = False,
) -> ScanResult:
    ext_map = {
        ".rs": "rust",
        ".c": "c",
        ".h": "c",
        ".cpp": "cpp",
        ".cc": "cpp",
        ".hpp": "cpp",
        ".zig": "zig",
        ".py": "python",
        ".lean": "lean4",
    }
    inferred = language or ext_map.get(path.suffix.lower())
    if not inferred:
        raise ValueError(f"cannot infer language from file extension: {path}")
    return scan_source(
        path.read_text(encoding="utf-8"),
        inferred,
        str(path.as_posix()),
        allow_unsafe_rust=allow_unsafe_rust,
    )


# --- Layer-2 Post-Kernel Semantic Auditors -----------------------------------------


def audit_lean_axioms(
    axiom_output: str,
    expected_theorems: Sequence[str] = (),
    *,
    allowed_axioms: Iterable[str] = DEFAULT_ALLOWED_LEAN_AXIOMS,
    file_label: str = "<lean-kernel>",
) -> ScanResult:
    """Audit `#print axioms <thm>` output from `lean --trust=0`.

    Lean prints either:
      `'thm' does not depend on any axioms`
    or:
      `'thm' depends on axioms: [propext, Classical.choice]`
    Any `sorryAx`, unknown axiom, or missing expected theorem fails closed.
    """
    allowed = set(allowed_axioms)
    violations: list[AntiCheatViolation] = []
    seen_theorems: set[str] = set()

    no_ax_re = re.compile(r"'([^']+)'\s+does not depend on any axioms")
    dep_ax_re = re.compile(r"'([^']+)'\s+depends on axioms:\s*\[([^\]]*)\]", re.DOTALL)

    for line_no, raw_line in enumerate(axiom_output.splitlines(), start=1):
        if "sorryAx" in raw_line or "declaration uses 'sorry'" in raw_line:
            violations.append(
                AntiCheatViolation(
                    file_label,
                    line_no,
                    "LEAN_KERNEL_SORRY_AX",
                    f"kernel reported sorryAx: {raw_line.strip()}",
                )
            )

    for m_none in no_ax_re.finditer(axiom_output):
        seen_theorems.add(m_none.group(1))

    for m_dep in dep_ax_re.finditer(axiom_output):
        thm = m_dep.group(1)
        seen_theorems.add(thm)
        line_no = _line_of_offset(axiom_output, m_dep.start())
        axioms = [a.strip() for a in m_dep.group(2).split(",") if a.strip()]
        for ax in axioms:
            if ax == "sorryAx":
                continue  # already recorded above with exact line
            if ax not in allowed and not _BV_DECIDE_NATIVE_AXIOM_RE.match(ax):
                violations.append(
                    AntiCheatViolation(
                        file_label,
                        line_no,
                        "LEAN_DISALLOWED_AXIOM",
                        f"theorem '{thm}' depends on unapproved axiom '{ax}'",
                    )
                )

    if not seen_theorems and not violations:
        violations.append(
            AntiCheatViolation(
                file_label, 1, "LEAN_EMPTY_AXIOM_AUDIT", "no #print axioms output observed"
            )
        )

    for expected in expected_theorems:
        if expected not in seen_theorems:
            violations.append(
                AntiCheatViolation(
                    file_label,
                    1,
                    "LEAN_MISSING_THEOREM_AUDIT",
                    f"expected theorem '{expected}' absent from #print axioms output",
                )
            )

    return ScanResult(passed=(len(violations) == 0), violations=tuple(violations))


def audit_preprocessed_c_cpp(
    preprocessed_text: str, language: str = "c", file_label: str = "<clang-E>"
) -> ScanResult:
    """Audit `clang -E` preprocessed C/C++ output to catch `#define` macro-smuggled bypasses."""
    filtered_lines = [
        ("" if line.lstrip().startswith("# ") else line)
        for line in preprocessed_text.splitlines()
    ]
    return scan_source("\n".join(filtered_lines), language, file_label)


def audit_verus_json(verus_report: dict, file_label: str = "<verus-json>") -> ScanResult:
    """Audit `verus --output-json` payload: must succeed with >=1 verified item and 0 errors."""
    violations: list[AntiCheatViolation] = []
    vr = verus_report.get("verification-results", verus_report)
    if not vr.get("success", False):
        violations.append(
            AntiCheatViolation(file_label, 1, "VERUS_NOT_SUCCEEDED", "Verus reported failure")
        )
    verified = int(vr.get("verified", 0))
    errors = int(vr.get("errors", 0))
    if errors > 0:
        violations.append(
            AntiCheatViolation(file_label, 1, "VERUS_ERRORS_NONZERO", f"Verus errors={errors}")
        )
    if verified < 1:
        violations.append(
            AntiCheatViolation(file_label, 1, "VERUS_ZERO_VERIFIED", "Verus verified 0 items")
        )
    return ScanResult(passed=(len(violations) == 0), violations=tuple(violations))


def audit_bmc_invocation(
    argv: Sequence[str], stdout_stderr: str, file_label: str = "<bmc>"
) -> ScanResult:
    """Audit CBMC/ESBMC command flags and solver output so truncated loops cannot fake safety."""
    violations: list[AntiCheatViolation] = []
    exe_name = Path(argv[0]).name.lower() if argv else ""
    is_esbmc = "esbmc" in exe_name
    joined_args = " ".join(argv)
    if "--no-unwinding-assertions" in argv:
        violations.append(
            AntiCheatViolation(
                file_label,
                1,
                "BMC_MISSING_UNWIND_ASSERTIONS",
                "BMC invocation must not disable unwinding assertions",
            )
        )
    elif not is_esbmc and "--unwinding-assertions" not in argv and "--unwinding-assertions" not in joined_args:
        violations.append(
            AntiCheatViolation(
                file_label,
                1,
                "BMC_MISSING_UNWIND_ASSERTIONS",
                "CBMC invocation must pass --unwinding-assertions",
            )
        )
    for arg in argv:
        if arg in ("-DNDEBUG", "/DNDEBUG") or arg.startswith("-DNDEBUG="):
            violations.append(
                AntiCheatViolation(
                    file_label, 1, "BMC_NDEBUG_FORBIDDEN", "BMC invocation must not define NDEBUG"
                )
            )
    lowered = stdout_stderr.lower()
    if "unwinding assertion loop" in lowered and "failure" in lowered:
        violations.append(
            AntiCheatViolation(
                file_label,
                1,
                "BMC_UNWINDING_BOUND_EXCEEDED",
                "loop exceeded unwinding bound; proof incomplete",
            )
        )
    if "verification failed" in lowered:
        violations.append(
            AntiCheatViolation(file_label, 1, "BMC_VERIFICATION_FAILED", "BMC reported failure")
        )
    return ScanResult(passed=(len(violations) == 0), violations=tuple(violations))
