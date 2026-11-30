---
phase: 2
title: "Charge segment frames to the child; per-path quota and large stack for `/bin/python`"
status: pending
priority: P1
effort: "3d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 2: Charge segment frames to the child; per-path quota and large stack for `/bin/python`

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Today a cell's segment and bss frames (its code, data and, after phase 1, the PAL heap) are taken from the frame allocator with
no quota charge and retired as `Charge::KERNEL` (`kernel/src/loader/elf.rs:285,317,415`; `memory/cell_segments.rs:228`). The quota
account covers only kernel heap, stacks, SHM and page tables (`memory/cell_quota.rs:107-109`), and the quota row is registered
after the load (`loader/governed_spawn.rs:213-226`). So several python cells (~20+ MiB each) could exhaust physical memory with no
quota stopping them. User decision 2026-11-30: fix this in P1 for every cell, then give `/bin/python` a quota that fits its image + heap,
and the 2 MiB stack.

## Requirements

- Functional: segment and bss frames are charged to the spawned cell's (cell, generation) on `Account::Memory`, allocated through the
  charged path (`OwnedFrame::allocate`, `memory/frame.rs:875`) or an equivalent reservation made before the load; a load that exceeds the
  quota fails with `OutOfMemory` and unwinds every frame. Teardown refunds the same owner.
- Functional: a catalog row may declare `cell_quota` bytes (0 = default). It applies **only** to kernel-resolved launches of that exact
  path (`catalog::quota_for(path, kernel_resolved)`), never by basename. Compile-time ceiling with an assert.
- Functional: `/bin/python` and `/bin/monty-smoke` get quota = image + PAL heap + slack, computed from the build output (phase 5 prints it),
  not a hand constant; both get the 2 MiB user stack (`task.rs:720-724`).
- Functional: every existing cell still spawns. A cell whose image now exceeds its quota gets a catalog `cell_quota` row (logged per cell).
  `set_default_quota_bytes` lower bound (1 MiB, `cell_quota.rs:44`) is reviewed: a `system.toml` default below the largest
  default-quota image would now refuse that cell, so the lower bound or the doc changes (logged).
- Constraint: large stack and catalog quota apply only on the Path route, so `/bin/python` must be in VIFS1 (phase 6).

## Architecture

```mermaid
sequenceDiagram
  participant G as governed_spawn
  participant Q as cell_quota
  participant L as elf::load_segments
  G->>Q: register owner (cell, gen) with quota_for(path, kernel_resolved)
  G->>L: load with Charge::cell(owner)
  L->>Q: charge per frame (fail → unwind, OutOfMemory)
  Note over G: publish task only after load succeeds
```

The ordering change is the TCB part: the owner identity must exist before `prepare_elf_task_with_user_stack` (today called with
`CellId(0)`, `governed_spawn.rs:213-219`) and must be released on every failure path.

## Assumptions

- **Claim:** an owner (cell, generation) can be reserved before the load without publishing the task.
  **Confidence:** medium. **How to verify:** read `TaskLaunchState::complete` and cell-id allocation in `governed_spawn.rs`.
- **Claim:** the largest existing cells (ocel, doom, chrome launcher, compositor) fit 16 MiB including segments.
  **Confidence:** low. **How to verify:** step 1 table of `PT_LOAD` mem sizes for every cell in the x86 desktop and RV64 images.

## Related Files

- Modify: `kernel/src/loader/elf.rs`, `kernel/src/loader/governed_spawn.rs`, `kernel/src/memory/cell_segments.rs`,
  `kernel/src/memory/cell_quota.rs`, `kernel/src/catalog.rs`, `kernel/src/catalog_export.rs`, `scripts/catalog.generated.json`, `kernel/src/task.rs`
- Modify (if needed): `scripts/check-catalog.py`, `scripts/sign-policy.py`, `docs` for `system.toml` quota

## Implementation Steps

1. Measure: `PT_LOAD` mem size of every cell in both target images and the canonical image; list any over 16 MiB − its kernel-heap high-water.
2. Reserve the owner before load; charge segment frames; refund on teardown and on every unwind path. Host tests: charge/refund balance,
   over-quota load unwinds with no leaked frame, refund goes to the right generation after a replacement.
3. Catalog `cell_quota` + `quota_for` with host tests (resolved path gets it; same basename elsewhere or non-resolved gets default).
4. `user_stack_pages_for` + `stack_sizing_policy_self_test` cover `/bin/python`.
5. Regenerate the catalog export; `check-catalog.py`, `cellos-sign --check --strict`, kernel host tests.
6. Boot the monty-smoke witness with the new charging and quota; then `qemu-x86_64-boot`, `x86-c2c`, `rv64-tier2-disk`, `boot-suite`
   (every cell's spawn path changes), plus the x86 desktop image boot to the taskbar.

## Success Criteria

- [ ] Host tests for charging/refund/unwind, `quota_for` and the stack policy pass.
- [ ] A witness case: spawning `/bin/monty-smoke` with its quota lowered below its image fails with `OutOfMemory`, no fault, no leak.
- [ ] The four ci-local jobs and the desktop boot pass; no cell newly refused (or each one has a logged catalog row).

## Security Considerations

This closes an existing gap for every cell: image and bss memory was unbounded by quota. Quota and stack stay keyed on the resolved
path, so naming a binary `python` elsewhere gains nothing (P0 review finding 2). Every failure path must refund exactly once.

## Risk Notes

- Biggest blast radius in the plan: every spawn changes. Step 1's measurement decides whether default quotas move.
- Root stacks stay unbilled (out of scope).

## Deviation Log

None.
