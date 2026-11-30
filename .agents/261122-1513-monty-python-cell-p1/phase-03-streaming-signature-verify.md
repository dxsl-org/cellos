---
phase: 3
title: "Spawn large ELFs: in-place signature check"
status: completed
priority: P1
effort: "2d"
dependencies: []
tier: thinking
checkpoint: true
---

# Phase 3: Spawn large ELFs: in-place signature check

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
- Non-functional: no allocation on the verification path; no new dependency. The kernel's `ed25519-compact` (pinned **2.3.1** in
  `Cargo.lock`; 2.6.0 is only used by `libs/durable-charge-*`) has `PublicKey::verify_incremental(&sig)` → `VerifyingState::absorb`
  → `verify`, with no feature gate; its one-shot `verify` is exactly `new` + `absorb` + `verify`.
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

- [x] Host tests: `signing::tests::split_verification_matches_one_shot_at_every_offset` (every split of the self-test vector, flipped
      payload/signature/key, reordered and dropped parts) and the existing `aligned_elf` / ELF tamper tests; kernel host tests 789/789.
- [x] A signed ELF larger than the old limit spawns from Cellbox on the x86 test-hooks image: monty-smoke at `opt-level = 3`
      (11.16 MB) PASS ×2 (KVM), no `[signing] OOM` (temporary build, reverted).
- [x] Checkpoint ci-local jobs: `lint`, `f1-admission`, `qemu-x86_64-boot`, `rv64-tier2-disk`, `x86-c2c`, `rust-std-lane` pass.
      `boot-suite` is blocked on this host (see Evidence). Independent review (`Phase3Review`): no blocking findings.

## Evidence (2026-11-30)

- Kernel host tests 789/789; rustfmt/clippy clean on touched files; mutable-globals `--check` 0 problems (PAYLOAD_SCRATCH entry
  removed, `docs/generated/{lock-ranks,mutable-globals}.md` regenerated).
- Review notes (non-blocking): the split test's 17-byte vector never crosses a SHA-512 block; the full-ELF tamper and `aligned_elf`
  tests do (two-part verification of real signed ELFs). Nothing consumed `CellSpawnDenied` code 3, now never emitted. Removing the
  lock also ends a long IRQ-masked window held across a whole verification.
- Checkpoint (2026-11-30, local): `lint` (after regenerating `docs/code-metrics.generated.md`, stale since phase 2, and turning phase 2's
  deferred runtime item into a note), `f1-admission`, `qemu-x86_64-boot` (591 s), `rv64-tier2-disk`, `x86-c2c` and `rust-std-lane`
  (incl. the new PAL heap host tests and the Monty witness) all `success`.
- `boot-suite` fails here before any test runs, in `gen_disk.ps1`'s image build: doom and tetris-lua cannot link (`-lc -lm -lgcc`
  missing: no riscv C runtime on this host) and the zig cells are looked up at `zig-hello\zig-out` (Windows separator). Neither touches
  this plan's files; the RV64 image path through `gen-disk-ci.sh` passed in `rv64-tier2-disk`. Not run to completion.

## Security Considerations

This is the cell-authenticity check. The excluded interval must remain exactly the 64 signature bytes; the section header and
placement stay inside the signed stream (comment at `signing.rs:226-230`). Any mismatch between the absorbed ranges and the old
payload is a forgery window, which is why step 1 tests every split offset.

## Risk Notes

- Elf-route, block-table and VIFS1 spawns still hold one caller-billed copy of the ELF (S bytes); after this phase that is the only
  copy, so Cellbox spawns ELFs up to about its quota less its own use (11.16 MB measured).
- The 2 MiB stack needs 512 contiguous frames with no fallback (`task/stack.rs:440-447`). Long-uptime fragmentation is not proven;
  the "20 parked cells" variant of the spawn check was not run (no fixture parks cells on the monty image).
- Removing the scratch reintroduces nothing per spawn (no allocation), so the 2026-10-03 fragmentation finding does not return.

## Deviation Log

- Deviation: no unbilled VIFS1 read (requirement 3 and step 3 dropped).
  Why: VIFS1 is a FAT image, so a file is not guaranteed contiguous and cannot be borrowed in place; with the scratch gone the single
  caller-billed copy already fits (11.16 MB ELF spawned). Billing a copy to the kernel would let any caller take unaccounted kernel heap.
  Impact: `fs.rs`/`loader.rs` unchanged. Revert: n/a.
- Deviation: `verify_cell` returns `bool` (was `ViResult<bool>`); governed_spawn's capacity branch (audit `CellSpawnDenied` code 3) is gone.
  Why: verification no longer allocates, so it cannot run out of memory. Impact: all callers migrated. Revert: restore the scratch.
