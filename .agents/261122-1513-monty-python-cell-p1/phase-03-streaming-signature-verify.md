---
phase: 3
title: "Spawn large ELFs: in-place signature check, unbilled VIFS1 read"
status: pending
priority: P1
effort: "2d"
dependencies: []
tier: thinking
checkpoint: true
---

# Phase 3: Spawn large ELFs: in-place signature check, unbilled VIFS1 read

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

A path spawn holds the ELF twice in the 32 MiB kernel heap: the read buffer (S bytes, `kernel/src/fs.rs:63`) and `PAYLOAD_SCRATCH`
(S − 64 bytes, `kernel/src/signing.rs:237-253`, never shrunk, `:19-29`). Both are charged to the **caller** (Cellbox), because syscall
entry charges every kernel allocation to the calling cell (`kernel/src/task/syscall/mod.rs:2028-2030`): the spawn must fit Cellbox's
16 MiB quota (or less, `system.toml` may lower it) minus what Cellbox already holds, plus the 8 MiB heap reserve (`memory/heap.rs:163-171`).
P0 hit this at 12.9 MB, and the riscv64 build (17.0 MB at -O3) cannot fit at all. This phase hashes the two signed ranges in place
(no scratch) and stops billing the immutable VIFS1 copy to the spawner. Its own phase: it changes the kernel's signature check (TCB).

## Requirements

- Functional: `verify_cell` feeds `elf_bytes[..signature_offset]` and `elf_bytes[signature_offset + signature_size..]` into one
  incremental Ed25519 verification. Same signed byte stream, same order, same accept/reject result as today for every input.
- Functional: `PAYLOAD_SCRATCH`, its lock rank (`sync::rank::PAYLOAD_SCRATCH`), the `p01-trace` owner tag for it, and the now-dead
  `OutOfMemory` branch and doc of `verify_cell` (`signing.rs:176-182`) are removed.
- Functional: for a kernel-resolved VIFS1 spawn, the ELF bytes are read without a spawner-billed heap copy: borrow the immutable
  VIFS1 bytes in place (`loader/aligned_elf.rs:61-64` already accepts "a disk/VIFS read") or, if alignment requires a copy, make it
  under `Charge::KERNEL` for the duration of the spawn only. Block-table and Elf-route spawns are unchanged.
- Non-functional: no allocation on the verification path; no new dependency. `ed25519-compact` 2.6.0 (already a kernel dependency,
  `kernel/Cargo.toml:26`, `default-features = false`) has `PublicKey::verify_incremental(&sig)` → `VerifyingState::absorb` → `verify`
  (`ed25519-compact-2.6.0/src/ed25519.rs:224-330`), with no feature gate.
- Non-functional: the boot self-test vector and every existing signing host test pass unchanged.

## Architecture

```mermaid
flowchart LR
  E[ELF bytes S, read buffer] --> A["absorb(.. sig_off)"] --> B["absorb(sig_off+64 ..)"] --> V[verify]
```

`kernel/src/ed25519.rs` (the wrapper `verify_cell` calls) gains `verify_parts(pubkey, &[&[u8]], sig) -> bool`. The old
single-slice `verify` either becomes a one-part call of it or stays for the self-test; keep one code path.

## Assumptions

- **Claim:** incremental verification in ed25519-compact computes `SHA-512(R ‖ A ‖ M)` over the concatenated chunks, so it accepts
  exactly the signatures the one-shot `verify` accepts (pure Ed25519, not Ed25519ph).
  **Confidence:** high. **How to verify:** read `VerifyingState::verify`; a host test signs with `scripts/sign-cell.py`'s dev seed and
  checks both paths agree on a valid, a bit-flipped payload and a bit-flipped signature.
- **Claim:** nothing else reads `PAYLOAD_SCRATCH` (capacity sweeps or `p01-trace` reports name it).
  **Confidence:** medium. **How to verify:** `rg PAYLOAD_SCRATCH kernel/ scripts/ tests/`.

## Related Files

- Modify: `kernel/src/signing.rs`, `kernel/src/ed25519.rs`, `kernel/src/sync/rank.rs` (remove the rank), any `p01-trace` table that lists it
- Modify: `kernel/src/fs.rs`, `kernel/src/loader.rs` (VIFS1 read path), `kernel/src/loader/aligned_elf.rs`
- Modify: signing host tests next to `signing.rs`

## Implementation Steps

1. Add `verify_parts` and host tests: one-part equals today's `verify`; two-part split at every offset of a short vector equals one-part;
   flipped payload, flipped signature and wrong key all refuse.
2. Switch `verify_cell` to `verify_parts` over the two ranges; delete `PAYLOAD_SCRATCH`, its rank and trace hooks.
3. VIFS1 path spawn without a spawner-billed copy; host test: a kernel-resolved VIFS1 spawn leaves the caller's charged bytes unchanged.
4. Run the kernel host tests and `cellos-sign --check --strict`.
5. Independent review (reviewer agent) of the diff against the signed-range contract in `signing.rs` comments; owner sign-off.
6. Checkpoint (slice A): `scripts/x86/qemu-monty-smoke.sh` with phases 1–2, plus `qemu-x86_64-boot`, `x86-c2c`, `rv64-tier2-disk`
   and `boot-suite` (the spawn, quota and signing paths are shared by every cell).

## Success Criteria

- [ ] Host tests: two-part split equivalence and the three refusals pass; the boot self-test vector still passes.
- [ ] A signed ELF larger than the old limit (monty-smoke built at `opt-level = 3`, ~12.9 MB) spawns from Cellbox on the x86
      test-hooks image without `[signing] OOM`, after 20 other cells are parked (temporary build, not committed).
- [ ] Checkpoint ci-local jobs above pass; review has no blocking findings.

## Security Considerations

This is the cell-authenticity check. The excluded interval must remain exactly the 64 signature bytes; the section header and
placement stay inside the signed stream (comment at `signing.rs:226-230`). Any mismatch between the absorbed ranges and the old
payload is a forgery window, which is why step 1 tests every split offset.

## Risk Notes

- Elf-route and block-table spawns still hold one caller-billed copy; python avoids them by living in VIFS1.
- The 2 MiB stack needs 512 contiguous frames with no fallback (`task/stack.rs:440-447`); the parked-cells case above exercises a
  fragmented allocator once. Long-uptime fragmentation is not proven.
- Removing the scratch reintroduces nothing per spawn (no allocation), so the 2026-10-03 fragmentation finding does not return.

## Deviation Log

None.
