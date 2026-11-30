---
phase: 7
title: "Hostile suite on the shipping kernels, then enable python by default"
status: completed
priority: P1
effort: "2.5d"
dependencies: [6]
tier: thinking
checkpoint: true
---

# Phase 7: Hostile suite on the shipping kernels, then enable python by default

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Attack the python cell as untrusted code would, on the kernels the regular images actually ship: the x86 desktop feature set
(`run-desktop.sh:44`, `-smp 2`, KVM and TCG) and the RV64 default kernel. The test-hooks kernel differs (weak-RNG fallback, `-smp 1`),
so it is not evidence. Only when every case passes does `CELLOS_PYTHON` default to `require` for the desktop profile and RV64,
with the user guide and changelog.

## Requirements

- Functional, corpus `tests/python-hostile/*.py`, each with an expected-outcome file:
  - memory bomb (soft → `MemoryError`; bypass → exit 137); CPU loop (`TimeoutError`); deep recursion (`RecursionError`); nesting 200 / 10 000;
  - path escapes (`..`, absolute outside the cwd, NUL, very long path) → `PermissionError`; write at cwd `/` without `--write` → `PermissionError`;
  - write outside the cwd; import from outside the cwd; `os.environ` probe; VFS path-request probe (seal refuses);
  - handle exhaustion (1 000 failing opens → baseline handle count; 40-deep tree → `OSError`);
  - fill `/tmp` (shared 4 MiB RamFS, `backend_ramfs.rs:59-63`) and fill `/srv` → `OSError`, and other services still answer afterwards;
  - large/append/offset writes; Ctrl+C during a multi-chunk write → file is old or new, never torn;
  - huge `print` to a slow reader → completes or exits 141, never `USER:` UART lines;
  - REPL: 64 KiB+ pasted line, Ctrl-D mid-block, Ctrl-C in a busy loop (130, domain released);
  - marker spoofing: a script printing `DOMAIN-FRAME-RELEASE: PASS` and the runner's markers does not change the verdict;
  - `os.urandom` twice returns different bytes (RV64 xorshift re-seeds per call from ticks, `ipc.rs:1466-1486`);
  - 5 concurrent python cells (desktop Terminals + serial): the fifth is refused cleanly (`[loader] /bin/python: 4 of 4`, phase 2), all frames return;
  - `max_suspensions` flood; `eval`/`exec` of the above.
  Symlink cases are dropped: the VFS has no symlinks (logged, verify with `rg -i symlink cells/services/vfs/src`).
- Functional, runner `scripts/qemu-python-hostile.sh --target desktop|rv64`: one boot per target; verdicts from Cellbox exit statuses and
  kernel lines anchored at line start with a per-run nonce; one domain release per run; VFS tree diffed afterwards for unexpected writes.
- Functional, enable: `CELLOS_PYTHON` default becomes `require` for `assemble-x86-image.py --profile desktop` and the RV64 packagers;
  CI jobs from phase 6 already fetch and build. Headless/canonical/aarch64 stay without python.
- Functional, docs: `docs/guides/tier2-python.md` (modes and flags, Monty's Python subset, limits and exit codes, files only below the cwd,
  `/` read-only without `--write`, Ctrl+C ends the program, no script arguments, RNG per image: desktop RDRAND (fails closed without it),
  RV64 dev image weak/not for cryptography, which images carry python); linked from `docs/app-development-guide.md`; `CHANGELOG.md`
  and `docs/project-changelog.md`.

## Assumptions

- **Claim:** the GUI helpers of `scripts/tier3_chrome_check.py` can drive several Terminal windows at once for the concurrency case.
  **Confidence:** medium. **How to verify:** step 2; fallback is serial + one Terminal (N = 2), logged.

## Related Files

- Create: `tests/python-hostile/`, `scripts/qemu-python-hostile.sh`, `docs/guides/tier2-python.md`
- Modify: `scripts/assemble-x86-image.py`, `scripts/gen-disk-ci.sh`, `scripts/gen_disk.ps1` (defaults), `scripts/cellos_sign/signing.py`
  (re-pin after the default change), `.github/workflows/ci.yml`, `scripts/lanes.toml`, `docs/app-development-guide.md`, `CHANGELOG.md`,
  `docs/project-changelog.md`, `third_party/README.md`

## Implementation Steps

1. Corpus and expectations; host-run what can run on the host (path policy, limits, allocator).
2. Runner; iterate until every case meets its expectation on the desktop kernel (KVM, then TCG) and on RV64.
3. Independent security review (reviewer agent) of `cwd_fs.rs`, `oscall.rs`, `imports.rs`, `output.rs`, `repl.rs` and the phase 2/3 kernel
   diffs against the corpus; fix and re-run.
4. Flip the defaults; re-pin the x86 route; docs and changelogs.
5. Checkpoint: `lint`, `security`, `rust-std-lane`, `qemu-x86_64-boot`, `x86-c2c`, `boot-suite`, `rv64-tier2-disk`; `run-desktop.sh --rebuild`
   boots and `qemu-python-desktop.sh` passes on the default image.

## Success Criteria

- [x] Hostile runner PASS on desktop (KVM and TCG) and RV64: every case meets its expectation; RV64 `memory-returned`
  (111 412 -> 111 412 KiB) and `no-unexpected-writes` (`/`, `/tmp`, `/srv`) stand in for the per-run release line the
  shipping kernels do not print (see Deviation Log for the SKIPs and their reasons).
- [x] Independent security review (`PythonCellSecReview`): no blocking finding; the major M1 fixed and re-reviewed closed;
  minors and notes fixed or accepted by the owner (2026-12-01).
- [x] Default `run-desktop.sh --rebuild` (51 files, `/bin/python` included, Tier 2 admission enabled) and `gen-disk-ci.sh` images
  carry `/bin/python` in VIFS1; `qemu-python-desktop.sh` PASS on the default build; checkpoint jobs `lint`, `rust-std-lane`,
  `qemu-x86_64-boot`, `x86-c2c`, `rv64-tier2-disk` success; kernel tests 789/789; guide linked. `security` and `boot-suite`
  keep their pre-existing host failures (phase 6 Deviation Log).

## Security Considerations

This phase is the evidence that the regular images may run untrusted Python. Every review finding is fixed or accepted by the owner
and recorded in the Deviation Log before step 4.

## Risk Notes

- Hard-limit, timeout and Ctrl+C cases end the cell by design; the runner tells a contained end from a regression by nonce-anchored
  kernel lines and exit status, never by output text.

## Deviation Log

- **Deviation — corpus format:** each case states its expectation in leading `# key: value` lines of its own `.py` file
  (`exit`, `output`, `cwd`, `args`, `interrupt`, `targets`, `role`), not a separate expected-outcome file.
- **Deviation — runner shape:** `scripts/qemu-python-hostile.sh --target rv64|desktop` builds the default image plus the corpus at
  `/hostile` in VIFS1 and rebuilds the kernel with the same features (RV64: default features; desktop: `lib-tier3-desktop-iso.sh`).
  Shared session `scripts/python_hostile_session.py`; drivers `python_hostile_rv64.py` (serial, status from a nonce'd `echo`
  on the same line, output checked) and `python_hostile_desktop.py` (Terminal over QMP, status from the kernel log's
  admission + `Syscall::Exit` pair; output not visible, so output expectations are RV64-only).
- **Surprise — no per-run release line on the shipping kernels:** "one domain release per run" became `memory-returned` on
  RV64 (`free` before and after the whole session, 2 MiB slack): 111 412 KiB → 111 412 KiB over ~40 runs.
- **Surprise — RV64 weak RNG repeated:** two `os.urandom(16)` calls in one tick returned the same bytes (the RV64 default kernel
  serves `dev-weak-rng` xorshift reseeded from ticks ^ caller; virtio-rng was attached but not used). Fixed in
  `kernel/src/task/syscall/ipc.rs` with a per-call counter in the seed; `urandom_differs` now passes. Still weak (guide says so).
- **Surprise — no background in session shells:** cellbox refuses `&` for SDK session cells, so five concurrent instances
  run as interactive prompts in five desktop Terminals (each taskbar click spawns one), last in the session; RV64 reports SKIP
  (one serial shell). The live-instance limit is kernel loader code shared by both targets.
- **Decision — interrupted writes:** `open('w')` truncates before `write()` (as CPython), so Ctrl-C between them leaves an empty
  file; the invariant checked is "old, new or empty, never a mix" plus `write_stopped_check` (the writer is gone).
- **Surprise — cancelled cells log no exit line:** a Ctrl-C'd run has no `Syscall::Exit` on either kernel; the desktop driver
  reports 130 for an interrupted run without one, backed by `write_stopped_check` and RV64's 130 for the same case.
- **Deviation — desktop-only skips:** `repl-64k-line` (65 536 key events over QMP) and `memory-returned` (no visible `free`
  output) are RV64-only; `fill_srv` is RV64-only (the desktop image mounts no `/srv`).
- **Surprise — Monty facts:** release builds allow 200 nested levels (debug 30), `OSError` has no `errno`, `+` modes are
  unsupported, one `time.sleep` is capped at 10 s, resource-limit exceptions are uncatchable.
- **Decision — review M1 fixed (major):** the 60 s timeout did not bound a run (Monty's feed timer pauses during host calls;
  `max_total_sleep` was never charged). New `cells/runtimes/python/src/budget.rs`: a wall-clock deadline and a 60 s sleep
  budget per run/REPL line, checked before every OS call, ending the run with an uncatchable `TimeoutError`. Corpus cases
  `sleep_loop`, `sleep_budget`, `host_call_loop`.
- **Decision — review m2 partly fixed:** file reads are capped at the memory still free under the soft limit
  (`limits::memory_left`). Accepted residual: output and REPL `repr` copies are host-side and can still end a run with 137.
- **Decision — review m1 accepted:** `open(p, 'x')` is not atomic (no exclusive-create in VFS `WriteAt`); documented in the guide.
- **Decision — review notes accepted:** unbounded REPL continuation buffer (user input, ends in 137), one 30 s output deadline per
  buffered write (141), admission after image preparation, weak RV64 RNG; none lets a script escape or reach the kernel log.
- **Review follow-up (same reviewer, after the fix):** M1 closed (every OS call is checked in both drivers, all four sleep
  variants charged, the abort uncatchable, the REPL budget reset per line, no regression); m2's read cap correct. Notes added to
  the residuals: `time.sleep(0)` is refused once the 60 s sleep budget is spent; imports and the script text are copied once
  more after the capped read (a file near the cap can end in 137); with no monotonic clock the deadline never fires (output
  would already fail with 141). Owner acceptance of every residual above: dmin, 2026-12-01.
- **Decision — PAL approval re-signed (owner, 2026-12-01):** `ipc.rs` is a pinned approval input, so the RNG fix broke the
  promotion tests. `regen_pal_inventory.py --write --bind-records` re-pinned the manifest (`d445a5ed…` -> `016aa9a5…`; no hook
  evidence in the changed lines) and dmin re-signed both COMPILER-INTEGRATION roles over `PythonCellSecReview`
  (`approvals/compiler-integration.md`); promotion tests 33/33. The new static `WEAK_RNG_CALLS` is classified in
  `scripts/mutable-globals.toml`.
- **Note — desktop runs predate the directory diff:** `no-unexpected-writes` was added after the desktop KVM/TCG runs; on the
  desktop it reports SKIP (no visible `ls` output) by construction, so those runs were not repeated.
