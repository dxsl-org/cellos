---
phase: 2
title: "Live-instance limit and large stack for `/bin/python`"
status: completed
priority: P1
effort: "1d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 2: Live-instance limit and large stack for `/bin/python`

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

A python cell carries ~8 MiB of image plus its link-time PAL heap. Each instance is already bounded by its VA slot (the phase 1
link `ASSERT`), so what needs bounding is how many run at once. This phase adds a kernel live-instance limit (`/bin/python`: 4)
and extends the P0 large-stack rule to `/bin/python`. User decision 2026-11-30, replacing the earlier "charge segment frames to
the child" design (see Deviation Log).

## Requirements

- Functional: `kernel/src/task/live_limit.rs` holds one table `(path, signed program, max)`; `/bin/python`, `python`, 4. A launch
  counts when its measured path is the listed path **or** its verified signed image names the listed program (the same signed
  bytes under another path via the caller-supplied ELF route).
- Functional: both publication points (`publish_prepared` and the cell-session `SessionPublication::reserve`) call `admit_live`
  before any mutation; at the limit the launch is refused with `OutOfMemory` and a `[loader] /bin/python: 4 of 4 …` warning.
- Functional: the admission is a `LiveSlot` kept on the root `Task`; it is released when the `Task` is dropped, which is when its
  image frames are released, so dead-but-unreaped and staged-but-unpublished roots count.
- Functional: `/bin/python` kernel-resolved launches get the 2 MiB user stack (`task::user_stack_pages_for`), like `/bin/monty-smoke`.
- Non-functional: no change for any other program; no quota or accounting change.

## Related Files

- Create: `kernel/src/task/live_limit.rs` (+ host tests)
- Modify: `kernel/src/task.rs` (module, stack rule + self-test), `kernel/src/task/tcb.rs` (`live_slot`), `kernel/src/task/launch.rs`
  (`admit_live` at both publication points), `kernel/residents.toml`, `scripts/mutable-globals.toml`, `docs/generated/mutable-globals.md`

## Success Criteria

- [x] Host tests: refused past the limit until an instance ends; the signed `python` image counts under any path, other programs never.
- [x] Kernel host tests 788/788; mutable-globals `--check` 0 problems; kernel residents OK; `check-catalog.py` OK; rustfmt/clippy clean.
- [x] Test-hooks boot: `stack-sizing policy self-test PASS` (covers `/bin/python` resolved, unresolved and `/tmp/python`); Monty witness PASS.

Not run here: refusing a fifth `/bin/python` at runtime needs the cell (phase 5); it is the phase 7 hostile case.

## Evidence (2026-11-30)

- Step 1 measurement (PT_LOAD pages, canonical x86 and RV64 VIFS1): ocel 20.4 MiB, vfs 17.5 MiB, cellbox/cellbox-ssh/net/lua-net/httpd
  9.1–9.7 MiB. Charging segments to the 16 MiB Memory account would refuse vfs and ocel outright.
- Independent review (`Phase2Review`) of the first cut found 3 defects, all fixed: the cell-session route skipped the check; keying on
  the caller-chosen path let the ELF route bypass it; a scheduler-container count missed roots dropped outside the lock.

## Security Considerations

Any user able to launch `/bin/python` can hold all four instances; that is a per-program availability bound, not a privilege, and
each instance ends with its cell. Unsigned python bytes under another path are not recognised; only a development posture admits
unsigned cells at all.

## Risk Notes

- Four instances × (image + heap) must fit physical RAM on the smallest target; phase 5 fixes the heap per arch and checks it.

## Deviation Log

- Decision: no segment-frame charging; live-instance limit instead (user, 2026-11-30, after step 1).
  Why: per-child charging cannot stop N concurrent children, each image is already capped by its VA slot, and the 16 MiB Memory
  account would refuse vfs (17.5 MiB) and ocel (20.4 MiB). Impact: no `cell_quota` field, no accounting change; plan and phases 4, 5, 7 updated.
  Revert: delete `live_limit.rs`, `Task::live_slot` and `admit_live`.
- Deviation: the limit lives in `task/live_limit.rs`, not as a catalog field. Why: the review showed the key must include the signed
  program name, and the counter must be released at `Task` drop; one table next to its counter is the single source.
  Impact: catalog unchanged. Revert: n/a.
