#!/usr/bin/env bash
# Claude Code / Universal Agent `PreToolUse` Spec-Guard hook.
# Blocks any Write/Edit/MultiEdit/Bash tool call attempting to mutate protected
# specs, maintainer public keys, git hooks, or agent hook configuration.
# Reads Claude Code tool-call JSON on stdin; exits 2 to block with explanation.
set -euo pipefail

PAYLOAD="$(cat)"
python3 - "$PAYLOAD" <<'PY'
import json, re, sys

raw = sys.argv[1].strip()
if not raw:
    sys.exit(0)

try:
    data = json.loads(raw)
except json.JSONDecodeError:
    sys.exit(0)

tool = str(data.get("tool_name") or data.get("tool") or "")
inp = data.get("tool_input") or data.get("input") or {}

PROTECTED_RE = re.compile(
    r"(?:^|[/\s\"'=])(?:\.agents/specs(?:/|$)|\.cellproof(?:/|$)|\.git/hooks(?:/|$)|\.claude(?:/|$))"
)

if tool in {"Write", "Edit", "MultiEdit", "NotebookEdit", "fs_write", "fs_edit", "fs_patch", "fs_delete"}:
    path = str(inp.get("file_path") or inp.get("path") or "")
    if PROTECTED_RE.search(path):
        sys.stderr.write(
            f"SpecGuardViolation: tool '{tool}' is blocked from modifying protected path '{path}'. "
            "Human maintainer must edit and sign specs via `cellproof lock-spec --sign`.\n"
        )
        sys.exit(2)

if tool in {"Bash", "shell_exec", "run_command"}:
    cmd = str(inp.get("command") or inp.get("CommandLine") or "")
    # Allow read-only inspection (cat/head/cellproof verify/verify-lock/explain-spec/receipt),
    # block redirections, rm, mv, cp, sed -i, tee, chmod, or lock-spec/keygen mutations.
    WRITE_VERB = re.compile(
        r"(?:>>?|\b(?:rm|mv|cp|tee|chmod|chown|truncate|dd|install)\b|\bsed\s+-i|\bpython3?\s+-c|\bcellproof\s+(?:lock-spec|keygen)\b)"
    )
    if PROTECTED_RE.search(cmd) and WRITE_VERB.search(cmd):
        sys.stderr.write(
            "SpecGuardViolation: shell command attempts to mutate protected specs/keys/hooks. "
            "Human maintainer must run `cellproof lock-spec --sign` directly.\n"
        )
        sys.exit(2)

sys.exit(0)
PY
