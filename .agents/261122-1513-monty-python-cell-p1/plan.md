---
title: "Monty P1: `python` command in the regular images"
description: "Turn the P0 monty-smoke witness into /bin/python (script, -c, REPL, cwd file I/O, enforced limits) and ship it in the x86 desktop and RV64 default images"
status: pending
priority: P2
effort: 18.5d
branch: main
tags: [feature, backend, infra]
blockedBy: [261122-1036-monty-thin-port-p0]
blocks: []
created: 2026-11-22
---

# Monty P1: `python` command in the regular images

## Overview

P0 proved Monty runs in an `UNTRUSTED` Tier 2 rust-std cell, but only as `/bin/monty-smoke` on the x86_64 test-hooks image.
P1 ships `/bin/python` in the **regular images**: the x86 desktop image (`run-desktop.sh`, Terminal app) and the RV64 default
image (`gen-disk-ci.sh` / `gen_disk.ps1`). Modes: `python FILE.py`, `python -c CODE`, `python` (REPL). Files are read and
written below the shell's cwd (`/` is read-only without `--write`). Memory and time limits are enforced, and the hostile suite passes
on the shipping kernels before the images carry python. Scope revised by the user on 2026-11-30 (amend this plan; desktop + RV64;
no `python-net`). Codebase map: [scout report](./scout-report.md).

## Phases

| Phase | Name | Status | Checkpoint |
|-------|------|--------|------------|
| 1 | [PAL heap: per-cell size, faster allocator, governance repair](./phase-01-pal-heap-size.md) | completed | |
| 2 | [Live-instance limit and large stack for `/bin/python`](./phase-02-python-path-quota-and-stack.md) | completed | |
| 3 | [Spawn large ELFs: in-place signature check, unbilled VIFS1 read](./phase-03-streaming-signature-verify.md) | pending | ✓ |
| 4 | [Counting allocator and Monty resource limits](./phase-04-memory-limits.md) | pending | |
| 5 | [`python` runtime cell: session I/O, cwd files, script/-c/REPL](./phase-05-python-runtime-cell.md) | pending | ✓ |
| 6 | [Packaging hooks for desktop and RV64 (python off by default)](./phase-06-image-packaging-hooks.md) | pending | ✓ |
| 7 | [Hostile suite on the shipping kernels, then enable by default](./phase-07-hostile-suite-and-ship.md) | pending | ✓ |

Slice A (1–3): platform capacity. Slice B (4–5): the runtime. Slice C (6): packaging, off. Slice D (7): evidence, then on.

## Dependencies

- 2 needs 1 (the limit exists because of the link-time heap). 3 is independent kernel work; it closes slice A. 4 needs 1.
- 5 needs 2, 3 and 4. 6 needs 5. 7 needs 6: the hostile suite runs on the desktop/RV64 kernels built by phase 6 hooks, and only then
  does the default flip (user decision: hostile suite passes before any regular image carries python).
- **Required authority:**
  - PAL (phase 1 change, signed once at the end of phase 5): both COMPILER-INTEGRATION roles (`regen_pal_inventory.py`).
  - Phases 2 and 3 change kernel spawn accounting and signature verification (TCB): independent review plus owner sign-off.
  - Phases 5–7: new catalog constructor for `/bin/python`, unsafe-allowlist entries, and the x86 signing-route change (binary set,
    helper digests, `X86_CANDIDATE_RECIPE_SHA256` re-pin) need owner approval.

## Out of scope (recorded, not dropped)

- `/bin/python-net` and any network module (dropped from P1 on 2026-11-30; the old phase 5 is deleted).
- Images where Tier 2 is closed: x86 canonical/headless and cloud (`policy-required`), release posture, aarch64
  (`kernel/src/loader/domain_admission.rs:149`). aarch64 must still link. Release needs Spec 23 rust-std promotion
  (`docs/specs/23-native-sdk-contract.md:202`) and an RNG decision for release.
- `KeyboardInterrupt` inside running code (Ctrl+C ends the cell, exit 130), the `input()` builtin (Monty has none), script arguments
  (`sys.argv` host args not wired upstream), threads, C extensions, migrating Cellbox onto the new shared line reader.
- Charging root stacks to the quota; the `allocate_contiguous` scan speed; upstream PRs (stacker gate, jiter SSE2 gate, sys.argv).

## Rollback

Each slice reverts on its own. Phase 1: restore the 4 MiB array allocator and re-pin the PAL records. Phase 2: restore `Charge::KERNEL`
segments. Phase 3: restore `PAYLOAD_SCRATCH` and the VIFS1 copy. Phase 7: set `CELLOS_PYTHON` back to `off` (images return to
byte-identical). Phases 5–6: remove `cells/runtimes/python` (restoring `cells/demos/monty-smoke`), catalog rows, hooks, lanes, CI steps.

## Red Team Review (2026-11-30)

4 lenses (security, assumptions, failure modes, dependencies); all findings accepted. Critical: segment/heap frames bypass quota and
the ELF copy is billed to Cellbox (→ phase 3; phase 2 became a live-instance limit after measurement, user 2026-11-30); cwd `/` exposes most of the VFS (→ read-only
without `--write`, user decision); PAL gate already 31/33 and patch not an approval input (→ phase 1 repair, single signing in phase 5).
Major: O(n) PAL allocator; shared linker script; per-arch heap sizing; RNG wrong per image (desktop no weak fallback, RV64 xorshift);
hostile suite on the wrong kernel (→ phases 6/7 swapped, default off until evidence); helper scripts unpinned in the signing route;
monty-smoke workspace settings; LEGACY ceiling; `WriteAt` 4 KiB / handle cap; UART fallback and marker spoofing; `monty-alloc` abort.
Minor: no script args; `/tmp`/`/srv` fill; dead OOM branch; symlink cases dropped. Consistency: OK.

## Validation Log (2026-11-30)

User decisions: ~~segment charging for all cells~~ → live-instance limit for `/bin/python` (phase 2, after measurement); timeout 60 s (`--timeout 0` = none); writes > 4 KiB/append/offset → `OSError` if
`WriteHandleGrant` is unusable; PAL allocator `linked_list_allocator`. No `[UNVERIFIED]` left outside phase Assumptions.
