---
phase: 1
title: "PAL heap: per-cell size, faster allocator, governance repair"
status: pending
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

- [ ] `tests/rust-std-promotion` 33/33 after step 1 (before PAL edits).
- [ ] `run-std-smoke-qemu.sh` PASS ×3; no_std cell digests unchanged.
- [ ] Allocator host tests and the throughput witness pass; Monty witness PASS with the >4 MiB case.

## Security Considerations

The heap stays private to the cell's domain and is fixed at link time. Out-of-memory still fails closed. The allocator is PAL
code under the compiler-strategy decision; it gets the independent review in phase 5's signing step.

## Risk Notes

- If `linked_list_allocator` cannot be built inside the PAL patch (sysroot crate graph), a size-class allocator (~150 lines) is the
  fallback; log it and escalate, since it changes the user's choice.
- Signing late means phases 2–5 build on an unsigned PAL change: acceptable on dev images, never released before signing.

## Deviation Log

None.
