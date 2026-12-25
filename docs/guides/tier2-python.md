# `python` — Monty Python in a Tier 2 cell

`python` runs Python code from the shell: a script, a `-c` command or an interactive prompt.
The interpreter is [Monty](https://github.com/pydantic/monty), a sandboxed subset of Python,
inside an `UNTRUSTED` Tier 2 rust-std cell (its own address space; a fault ends only that cell).
It reads and writes files only at or below the shell's working directory.

## Where it ships

| Image | `/bin/python` |
|---|---|
| x86 desktop (`gui/run-desktop.sh --rebuild`, `assemble-x86-image.py --profile desktop`) | yes |
| RV64 (`scripts/gen-disk-ci.sh`; `gen_disk.ps1` on Linux) | yes |
| RV64 built by `gen_disk.ps1` on Windows | no (the build needs bash) |
| x86 headless/canonical, AArch64 | no (the canonical kernel refuses Tier 2 cells) |

The build switch is `CELLOS_PYTHON`: `require` (default for the images above: missing inputs fail
the build), `auto` (build when the Monty sources are present), `off` (no python, and a stale
binary is removed). The build needs `bash scripts/fetch-monty.sh` first.

## Usage

```text
python [--write] [--timeout SECS] [--name NAME] [FILE.py | -c CODE | -] [ARG...]
  FILE.py         run a script (relative to the working directory)
  -c CODE         run CODE
  -               run the program read from stdin (how `#!` scripts run)
  (none)          interactive prompt; Ctrl-D exits
  ARG...          the program's arguments: sys.argv[1:]
  --write         allow writes when the working directory is /
  --timeout SECS  stop a run after SECS seconds (default 60, 0 = no limit)
  --name NAME     the program's name (sys.argv[0], tracebacks) for `-`
```

Everything after the program is its own: `python t.py -v x` gives `sys.argv == ['t.py', '-v', 'x']`
(`sys.argv[0]` is the script's last path component; `-c` gives `<string>`). Options go before it.
Output goes to the terminal the shell runs in, never to the kernel log.
At the prompt, open brackets and block headers continue on `...` lines, a blank line ends a block,
and a line is limited to 64 KiB (a longer one is discarded with a message).

## `#!` scripts

A file whose first line is `#!/bin/python`, `#!/bin/python3` or `#!/usr/bin/env python[3]` runs
when named by path (`./tool.py ARG...`, `/data/bin/tool.py`, or by name from a `PATH` directory):
the shell reads it (at most 256 KiB) and runs `python --name ./tool.py - ARG...` with the text as
stdin. The script itself may lie anywhere the shell can read, the files it opens still only at or
below the working directory. It can head a pipeline and its output can be redirected; it cannot
read piped input or `<` (its stdin is the program), so it is refused as a later pipeline stage and
with `&`. A script for another interpreter (`#!/usr/bin/env lua`)
fails with 126. A file with no `#!` line, or one naming `sh`, runs in the shell.

```sh
cat > /data/bin/count.py <<'EOF'
#!/usr/bin/env python3
import sys
from pathlib import Path
for name in sys.argv[1:]:
    print(name, len(Path(name).read_text().splitlines()))
EOF
cd /data/proj && count.py README.md src/main.rs | sort -k2 -n
python -c 'import json; print(json.dumps({"ok": True}))'
```

## Files

- Only the working directory and below: an absolute path or `..` outside it raises
  `PermissionError`. `cd` first, then run `python`. Imports search the working directory.
- At `/` everything is read-only unless you pass `--write`.
- One file write is at most about 4 KB (`OSError: [Errno 27] File too large`). Append and
  positional writes read the file and write it back whole, so they are not atomic against
  another writer; `open(path, 'x')` is not atomic either.
- An interrupted write leaves the old content, the new content or, if Ctrl-C lands between
  `open(..., 'w')` and `write()`, an empty file; never part of a write.
- `os.rename` works only under `/srv` and `/mnt/disk`. `os.walk`, `os.scandir` and `glob` raise
  `NotImplementedError`; use `os.listdir` or `Path.iterdir`.
- The file service reports most failures (a full volume, a non-empty directory) as
  `OSError: [Errno 5] Input/output error`.

## Limits and exit statuses

| Limit | Value | When exceeded |
|---|---|---|
| Memory (Python objects) | 12 MiB on x86, 4 MiB on RV64 | `MemoryError` |
| Cell heap (everything) | 16 MiB on x86, 8 MiB on RV64 | exit 137 |
| Wall-clock time per run (or prompt line), host calls and sleep included | `--timeout`, default 60 s | `TimeoutError` |
| Total `time.sleep` per run | 60 s (one call sleeps at most 10 s) | `TimeoutError` |
| Recursion depth | 1000 | `RecursionError` |
| Source nesting | 200 levels | `SyntaxError: Source is too deeply nested` |
| Live `python` instances, system-wide | 4 | the fifth launch is refused |

`MemoryError`, `TimeoutError` and `RecursionError` from these limits cannot be caught.
A single growing object can exhaust the heap before the memory limit trips (the heap never
grows a buffer in place), which ends the run with 137 instead of `MemoryError`.

| Status | Meaning |
|---|---|
| 0 | finished |
| 1 | uncaught exception (traceback on stderr) |
| 2 | usage error, unreadable script, no terminal, or no entropy source |
| 130 | Ctrl-C |
| 137 | the cell heap ran out |
| 141 | the terminal stopped reading output for 30 s |

## Randomness

`os.urandom` and `random` read the kernel's `GetRandom`. On the x86 desktop that is RDRAND: a CPU
without it makes `python` exit 2 (QEMU TCG needs `-cpu ...,+rdrand`, as `gui/run-desktop.sh` passes).
The RV64 development image may serve a weak software generator (`dev-weak-rng`), so do not use it
for keys or tokens there.

## Language subset

Monty implements a subset of Python 3. The modules are `asyncio base64 binascii
bisect collections dataclasses datetime functools itertools json math os pathlib random re sys
typing unicodedata` (`sys.builtin_module_names`) plus `.py` files from the working directory. There
are no third-party packages, no `subprocess`, sockets or threads, no `+` file modes (`r+`, `w+`), and `OSError` has no `errno` attribute (the code is in
the message). `os.environ` is empty. Language support follows
upstream Monty; see `third_party/README.md` for the pin and the platform patches.

## Evidence

`scripts/qemu-python-hostile.sh --target rv64|desktop` runs the hostile corpus in
`tests/python-hostile/` on the shipping kernels; `scripts/x86/qemu-python-desktop.sh` drives the
desktop Terminal and `tests/integration/tests/python_cell.rs` the RV64 shell.
