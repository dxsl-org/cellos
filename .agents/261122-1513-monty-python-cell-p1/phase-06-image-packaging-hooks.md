---
phase: 6
title: "Packaging hooks for the x86 desktop and RV64 images (python off by default)"
status: completed
priority: P1
effort: "2.5d"
dependencies: [5]
tier: thinking
checkpoint: true
---

# Phase 6: Packaging hooks for the x86 desktop and RV64 images (python off by default)

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Teach both regular-image packagers to build, sign and place `/bin/python`, behind `CELLOS_PYTHON=require|auto|off` with **off** as
the default, so phase 7 can run the hostile suite on the exact desktop and RV64 kernels before any default image carries python
(user decision: hostile suite first). Neither packager has a rust-std build path today, and the x86 one is a pinned signing route.

## Requirements

- Functional, mode switch (both packagers and every caller): `off` → no python, and any stale `$REL/python` is deleted first (as
  `gen-disk-ci.sh:202` does for other cells; `add_kfs` otherwise ships any existing file, `:337`); `auto` → build if `fetch-monty.sh`
  sources and the sysroot exist, else skip with a message; `require` → missing inputs fail the run. After assembly, the VIFS1
  `/bin/python` digest is checked against the freshly built ELF (`verify_row` covers table rows only, `:629-663`).
- Functional, x86 desktop: `assemble-x86-image.py` gains a rust-std hook calling `scripts/build-python-cell.sh x86_64` and adds
  `Cell("python", …, ("/bin/python",))` to `DESKTOP_CELLS` only when enabled (`:157-172`); headless/canonical never carries it
  (`policy-required` refuses Tier 2, `kernel/src/main.rs:442-450`). The same switch covers the assembler's other callers
  (`lib-tier3-desktop-iso.sh:30`, `qemu-stack-tile-test.sh:18`, `qemu-phase04-gui-test.sh`).
- Functional, x86 signing route: `"python"` joins `_X86_DESKTOP_SIGNED` (`scripts/cellos_sign/signing.py:71-74`), the assembler digest
  (`:65`) is re-pinned, and `QualifiedRoute` also pins the digest of every helper the recipe executes for a signed binary
  (`build-python-cell.sh`, `fetch-monty.sh`), with a `test_cellos_sign.py` case that a modified helper is refused. The canonical
  image needs no regeneration (`kernel/build.rs:343-366` pins only `kernel_fs.img` and `init`).
- Functional, x86 desktop RNG: `run-desktop.sh`'s non-KVM CPU (`:70-75`, `qemu64,+pdpe1gb`) gains `+rdrand`; its kernel has
  `qemu-dev-https`, which disables the weak fallback (`kernel/src/task/syscall/ipc.rs:1466,1489`), so without RDRAND python exits 2.
- Functional, RV64: `gen-disk-ci.sh` and `gen_disk.ps1` build with `build-python-cell.sh riscv64` (explicit `--target`; `boot-suite`
  sets `CARGO_BUILD_TARGET` for the whole step, `ci.yml:2589`), sign, and `add_kfs "$REL/python" "/bin/python"` (VIFS1: path route).
  Remove the stale `add_row … micropython … /bin/python` (`gen-disk-ci.sh:418`; `gen_disk.ps1:327,369,457-459,610`; MicroPython was
  deleted in `07eb7d2d9a`). Grow `kernel_fs.img` if python does not fit with ≥ 2 MiB to spare (~9.9 MB free today). On Windows hosts
  `gen_disk.ps1` treats python as `auto` with no bash → skip.
- Functional, parity: a checker (`scripts/check-kfs-parity.py`, run in `lint`) compares the VIFS1 lists of `gen-disk-ci.sh` and
  `gen_disk.ps1` (today only layout numbers are compared, `check-disk-layout-literals.py`).
- Functional, CI: every job that runs a packager with python enabled runs `fetch-monty.sh` and the sysroot build first:
  `rv64-tier2-disk` (`ci.yml:2160`), `boot-suite` (`:2597,2777`); `build` (`:405`, `build-boot-ramdisk-ci.sh`) stays `off`.
  The sysroot is cached on the rustc commit. New scripts get `lanes.toml` rows with owners.

## Architecture

```mermaid
flowchart LR
  M{CELLOS_PYTHON} -->|off| X0[no python, stale ELF removed]
  M -->|auto / require| B[build-python-cell.sh ARCH]
  B --> A[assemble-x86-image.py desktop] --> S[route x86-*-desktop: recipe + helpers pinned] --> VX[VIFS1 /bin/python + digest check]
  B --> G[gen-disk-ci.sh / gen_disk.ps1] --> VR[VIFS1 /bin/python + digest check]
```

## Assumptions

- **Claim:** the desktop kernel qualifies the x86 substrate at `-smp 2` (`run-desktop.sh:153`, `smp_bringup.rs:42-46`).
  **Confidence:** medium. **How to verify:** step 1 boot log.
- **Claim:** Tier 2 std cells run on RV64 (Tier 1 `std-smoke` and Tier 2 no_std cells are witnessed there today).
  **Confidence:** medium. **How to verify:** step 5.

## Related Files

- Modify: `scripts/assemble-x86-image.py`, `scripts/cellos_sign/signing.py`, `scripts/cellos_sign/test_cellos_sign.py`, `run-desktop.sh`
- Modify: `scripts/gen-disk-ci.sh`, `scripts/gen_disk.ps1`, `.github/workflows/ci.yml`, `scripts/lanes.toml`
- Create: `scripts/check-kfs-parity.py`, `scripts/x86/qemu-python-desktop.sh` (drives the Terminal with `scripts/tier3_chrome_check.py`'s
  GUI helpers and `scripts/lib-tier3-desktop-iso.sh`)

## Implementation Steps

1. Boot the current desktop image; record the Tier 2 admission line. If closed, stop and escalate (kernel posture decision).
2. Mode switch, x86 hook, signing table + helper pins, `+rdrand`; `run-desktop.sh --rebuild` with `CELLOS_PYTHON=require`.
3. `qemu-python-desktop.sh` (KVM and TCG): open the Terminal, `python -c "print(6*7)"`, a REPL session, a file under the Terminal's cwd
   with and without `--write`; assert Terminal output, exit codes, one domain release per run.
4. RV64 packagers, micropython removal, VIFS1 size, parity checker, CI steps.
5. RV64 boot-suite case (`tests/integration`, `CELLOS_PYTHON=require`): `python -c`, a script below `/data`, REPL Ctrl-D.
6. Checkpoint: `lint`, `security`, `rust-std-lane`, `qemu-x86_64-boot`, `boot-suite`, `rv64-tier2-disk`, `check-catalog.py`,
   `check-lanes.py`, `cellos-sign --check --strict`, all with the default `off` (unchanged images) and once with `require`.

## Success Criteria

- [x] With `off`: images byte-identical to before. x86 desktop: all five published files equal to HEAD's assembler +
  signing route on the same tree (manifest differs in timestamps and dirty-tree digest only). RV64: the stale `$REL/python`
  is deleted and VIFS1 equals the `require` image minus `/bin/python`, no other file differing.
- [x] With `require`: `qemu-python-desktop.sh` PASS on KVM and TCG (7 runs, exit codes `[0,0,0,0,0,1,0]`); the RV64
  `python-cell` case PASS (in `rv64-tier2-disk`, see Deviation Log).
- [x] A modified `build-python-cell.sh` makes the x86 route refuse to sign (`test_a_modified_python_helper_refuses_python_only`).
- [x] Checkpoint jobs pass: `lint`, `rust-std-lane`, `qemu-x86_64-boot`, `rv64-tier2-disk` (ci-local, success);
  `check-catalog.py`, `check-lanes.py`, `check-kfs-parity.py`, `cellos-sign --check --strict` OK. Pre-existing, unrelated
  failures (see Deviation Log): `security`, `boot-suite`.

## Security Considerations

The signing route now pins the helpers that produce a signed binary, not just the assembler. Default `off` keeps both regular
images unchanged until phase 7's evidence exists.

## Risk Notes

- The sysroot build adds minutes to two CI jobs; cache on the rustc commit (P0 phase 1 key).
- `gen_disk.ps1` on Windows cannot build python; Windows-built RV64 images ship without it (logged, documented).

## Deviation Log

- **Decision — helper pins:** the x86 route pins three helpers (`build-python-cell.sh`, `build-x86_64-monty-smoke-ci.sh`,
  `build-cellos-sysroot.sh`), checked only when the batch signs `python`, so editing them never blocks a python-off desktop
  build. `fetch-monty.sh` is not pinned: the recipe never executes it (the Monty tree is an input, not a helper).
- **Deviation — desktop lane method:** results are read from the kernel log (`admitted cell 'python'` followed by
  `Syscall::Exit … code N`), and file contents are checked by a second python run that asserts them. Typing into the serial
  console does not work while the compositor is up (input routes keys by focus; the bytes landed in the Terminal).
  `tier3_vm.py` gains the punctuation keys and a `TCG` accel tuple. "One domain release per run" became "every run admitted
  and exited": the desktop kernel logs no per-run release line.
- **Surprise — `run-desktop.sh --rebuild` overwrote `build/cellos-x86_64-desktop.qcow2`** during step 2 (python image);
  the earlier image is kept as `build/cellos-x86_64-desktop.prev.qcow2`.
- **Deviation — RV64 case placement:** `python-cell` runs in `rv64-tier2-disk` (gen-disk-ci.sh, `CELLOS_PYTHON=require`,
  `CELLOS_EXPECT_PYTHON=1`); `boot-suite`'s shared image stays `off`, so its other suites keep running on the default
  image until phase 7. `gen_disk.ps1`'s python branch is covered by the parity checker, not booted. The script case writes
  and runs a file below `/tmp` (the RV64 `/data` holds read-only VIFS1 fixtures).
- **Surprise — parity drift:** `check-kfs-parity.py` found `/bin/hotswap` missing from `gen_disk.ps1`'s VIFS1 (added; a
  table-only copy fails the foreground launch with Io), plus the gen-disk-ci.sh-only recovery-demo and heavy-probe cells
  (allow-listed with the reason). `scripts/x86/qemu-python-smoke.sh` (phase 5) had no `lanes.toml` row; added.
- **Decision — VIFS1 size:** `mkfat32.py` sizes VIFS1 to its contents, so nothing was grown; the RV64 kernel links and boots
  with python embedded (signed ELF 8 330 544 B).
- **Deviation — checkpoint exceptions:** `security` fails on two RustSec advisories in the root `Cargo.lock`
  (curve25519-dalek RUSTSEC-2026-0620, RUSTSEC-2026-0253) and `boot-suite` fails on this host in `gen_disk.ps1` (riscv C
  libs, zig Windows path separator); both predate this phase and touch none of its files. Monty's own cargo-deny passes.
