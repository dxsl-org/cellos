---
phase: 1
title: "PAL heap: per-cell size, faster allocator, governance repair"
status: completed
priority: P1
effort: "3d"
dependencies: []
tier: thinking
checkpoint: false
---

# Phase 1: PAL heap: per-cell size, faster allocator, governance repair

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

The rust-std PAL heap is a fixed 4 MiB static array with an allocator that walks every block on each alloc and each free
(`patches/rust-std-cellos.patch:283-367`, under one spin-yield lock). Real Python needs a larger heap and an allocator whose cost
does not grow with the live object count. This phase makes the size a per-cell link-time choice, replaces the algorithm, and
repairs the PAL governance gate, which already fails at HEAD.

## Requirements

- Functional: a std cell can set its PAL heap size at link time; a cell that sets nothing keeps exactly 4 MiB and today's
  `std-smoke` behaviour. The python size is **not** chosen here: phase 5 picks it per arch after measuring the ELF
  (RV64 has no `large-cell-va`, `kernel/Cargo.toml:81`, so its VA slot is 32 MiB, `va_alloc.rs:84-87`).
- Functional: `cell-build` fails the link when image + heap + 2 MiB margin exceeds the target's VA slot.
- Functional: the allocator becomes `linked_list_allocator` (user decision 2026-11-30; ostd already depends on it,
  `libs/ostd/Cargo.toml`): its free list holds only free blocks, so cost no longer grows with live objects. An allocation that
  does not fit returns null. The throughput witness (step 3) is the acceptance bound.
- Non-functional: only std cells change. The heap section comes from a linker fragment that only
  `cell_build::emit_linker_script_heap(bytes)` pulls in; the 149 no_std cells calling `emit_linker_script` keep identical bytes
  (the canonical `kernel/src/embedded-x86_64/manifest.json` pins every `/bin` sha256, checked at `kernel/build.rs:343-366`).
- Non-functional: no new syscall, no runtime discovery.

## Architecture

```mermaid
flowchart LR
  B["std cell build.rs: emit_linker_script_heap(N)"] --> F["heap.ld fragment: .cellos_heap NOLOAD, __cellos_heap_start/end"]
  F --> P[PAL alloc.rs: allocator over linker bounds]
  N[no_std cells: emit_linker_script] --> U[unchanged cell.ld]
```

Without the fragment the PAL keeps a 4 MiB static array (default path), so `std-smoke` does not need a build change.

## Assumptions

- **Claim:** the loader treats a `NOLOAD` section inside a `PT_LOAD` as zero-fill, as it does `.bss`.
  **Confidence:** medium. **How to verify:** `readelf -lW` of the witness; its boot must pass.
- **Claim:** the approval-input manifest can take `patches/rust-std-cellos.patch` and `libs/cell-build/src/*.ld*` as inputs
  without a new decision format. **Confidence:** medium. **How to verify:** `approval-input-manifest.json` schema and
  `tests/rust-std-promotion/test_validator.py`.

## Related Files

- Modify: `patches/rust-std-cellos.patch` (`pal/cellos/alloc.rs`), `libs/cell-build/src/lib.rs`; create `libs/cell-build/src/heap.ld.in`
- Modify: `.agents/260821-1800-tier1-rust-std-pal-feasibility/{artifacts/*,approvals/*}` (inventory, approval inputs, re-decision)
- Modify: `scripts/rust_std_promotion/regen_pal_inventory.py` (also re-hash `kernel_security_backing_inventory`)
- Modify: `docs/roadmap/runtime-and-platform-tracks.md` (PAL heap paragraph)

## Implementation Steps

1. Governance repair first: `tests/rust-std-promotion` is 31/33 at HEAD (stale `kernel_security_backing_inventory` digests for
   `kernel/src/task/syscall/grant.rs`, `libs/abi/src/syscall.rs`, `libs/ostd/src/syscall.rs` after `18e6a5e31a`). Teach the regen tool
   to re-hash that inventory and its `inventory_digest`; add the patch and the linker fragment to the approval inputs. 33/33 before any PAL edit.
2. Implement the heap fragment and the size helper; rebuild the sysroots (×3); `run-std-smoke-qemu.sh` on riscv64/aarch64/x86_64
   with the default size; confirm no_std cell bytes are unchanged (diff the x86 assembler's ELF digests before/after).
3. Replace the allocator. Host-side allocator tests (alloc/free/realloc balance, alignment tag, zero-size, OOM → null) and a
   throughput witness in monty-smoke: 100 000 small objects allocated and freed within a fixed time bound.
4. Point monty-smoke at a provisional size (largest that fits x86 and riscv64 today) and add a case holding more than 4 MiB live.
5. Do **not** sign yet: the re-decision is signed once, at the end of phase 5, after the last edit to a pinned path
   (phase 5 touches `libs/ostd`). Record the pending re-decision in the PAL feasibility plan.

## Success Criteria

- [x] `tests/rust-std-promotion` 33/33 after step 1 (before PAL edits); still 33/33 after them.
- [x] `run-std-smoke-qemu.sh` PASS ×3; no_std cell digests unchanged.
- [x] Allocator host tests and the throughput witness pass; Monty witness PASS with the >4 MiB case.

## Evidence (2026-11-30)

- Step 1: condition-6 re-bind, owner-approved, commit `ab57bee677` (manifest `75debede…` → `c1c2f037…`); promotion tests 31/33 → 33/33.
  `regen_pal_inventory.py --channel nightly-2026-11-21` (dry run) now also re-hashes the kernel inventory: 0 changed, digest unchanged.
- `tests/rust-std-pal-heap` (hole list extracted from the patch): 5/5. Patch round-trip (pristine rust-src + patch = edited tree): identical.
- `build-cellos-sysroot.sh` ×3 PASS; `run-std-smoke-qemu.sh` riscv64/aarch64/x86_64 PASS; std-smoke's heap is the linker region
  (`__cellos_heap_start`..`end` = 0x400000, own RW PT_LOAD, no file bytes).
- no_std identity: x86_64 `cellbox`, `service-vfs` and riscv64 `cellbox` built with the old and new cell-build: identical SHA-256.
- `qemu-monty-smoke.sh` (KVM, 2 runs): 8/8 cases ×2 incl. `heap-over-4mib` (5 MiB string) and `heap-throughput` (100 000 strs, 30 s
  bound), 2 domains released. `--link-only` riscv64 (8.98 MB) and aarch64 (8.73 MB) PASS; a 24 MiB heap on riscv64 fails the link
  with the slot ASSERT (negative check, reverted).

## Security Considerations

The heap stays private to the cell's domain and is fixed at link time. Out-of-memory still fails closed. The allocator is PAL
code under the compiler-strategy decision; it gets the independent review in phase 5's signing step.

## Risk Notes

- Signing late means phases 2–5 build on an unsigned PAL change: acceptable on dev images, never released before signing.
- `heap-throughput` was not run against the old allocator (not rebuildable beside the linker heap); its bound is argued, not measured.

## Deviation Log

- Decision: port linked_list_allocator's HoleList into `pal/cellos/hole_list.rs` (MIT/Apache-2.0, attributed) instead of a crate dependency.
  Why: std dependencies need a `rustc-dep-of-std` feature (`library/std/Cargo.toml`); linked_list_allocator 0.10.6 has none. User chose the port.
  Impact: `patches/rust-std-cellos.patch` (new `hole_list.rs`, rewritten `alloc.rs`); host tests in `tests/rust-std-pal-heap`, CI step in rust-std-lane.
  Revert: restore the previous `alloc.rs` block of the patch and drop `hole_list.rs`.
- Deviation: no in-place `realloc`; it stays alloc + copy + free (`sys/alloc/cellos.rs`).
  Why: HoleList has none upstream; the throughput witness passes without it.
  Impact: none on contracts. Revert: n/a.
- Deviation: the heap is a placeholder in `cell.ld.in`'s `.bss` (plus an image-size `ASSERT`) filled only for `*-unknown-cellos` targets,
  not a separate `heap.ld.in` fragment; `emit_linker_script` gives std cells 4 MiB, `emit_linker_script_heap(n)` another size.
  Why: one template, and the target OS already tells std from no_std cells. Impact: `libs/cell-build`. Revert: drop the placeholders.
- Deviation: a refused free (foreign pointer, double or wrong-size free) now aborts the cell; the old allocator ignored it silently.
  Why: a heap that took a bad free can no longer be trusted. Impact: PAL behaviour on caller UB only. Revert: ignore `Err`.
- Deviation: the witness heap is 8 MiB, not 16 MiB; the >4 MiB case uses a 5 MiB string.
  Why: at 16 MiB, `PrepareChild … OutOfMemory`: the kernel bills two ELF copies plus per-page load records to Cellbox's 16 MiB quota
  (phase 3 removes the scratch copy). Impact: provisional size only; phase 5 picks the final per-arch size. Revert: n/a.
- Deviation: the patch and `cell.ld.in` join the approval inputs at the phase 5 signing step, not in step 1.
  Why: adding inputs changes the manifest digest, which only the signed re-decision may bind. Impact: phase 5 step 6. Revert: n/a.
- Deviation: no roadmap edit; `docs/roadmap/runtime-and-platform-tracks.md` has no PAL heap paragraph. Impact: none. Revert: n/a.
