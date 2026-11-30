---
phase: 7
title: "Hostile suite on the shipping kernels, then enable python by default"
status: pending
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

- [ ] Hostile runner PASS on desktop (KVM and TCG) and RV64: every case meets its expectation, one release per run, no unexpected writes.
- [ ] Independent security review: no unresolved blocking or major findings.
- [ ] Default `run-desktop.sh --rebuild` and `gen-disk-ci.sh` images carry `/bin/python` in VIFS1; checkpoint jobs pass; guide linked.

## Security Considerations

This phase is the evidence that the regular images may run untrusted Python. Every review finding is fixed or accepted by the owner
and recorded in the Deviation Log before step 4.

## Risk Notes

- Hard-limit, timeout and Ctrl+C cases end the cell by design; the runner tells a contained end from a regression by nonce-anchored
  kernel lines and exit status, never by output text.

## Deviation Log

None.
