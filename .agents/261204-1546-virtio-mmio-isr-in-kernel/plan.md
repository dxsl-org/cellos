# Plan — virtio-mmio InterruptStatus/InterruptACK served in the kernel (x86 guest)

Goal: an x86 guest's virtio interrupt costs no return to the hypervisor Cell for reading
InterruptStatus (`0x060`) and writing InterruptACK (`0x064`); only queue notifies and
configuration still exit. Follows `.agents/261203-1900-chrome-guest-net-latency` phase 03
(8259 in the kernel, done). User request 2026-12-04: "lập plan cho virtio-mmio ISR/ACK trong
kernel". Orientation: [scout-report.md](scout-report.md).

## Why

- Each return to the Cell costs ~108 us of kernel time in the bench's nesting (measurements §8)
  plus the Cell's own work; ISR + ACK are 2 of the ~2.8 virtio-net exits per net IRQ (§3).
- Line 3 is shared by five devices: one interrupt there runs five handlers, each reading its ISR.
- The ISR state is two bits per slot; its only writers are the device models (set) and the
  guest's ACK (clear): it moves without moving any device model.

## Phases

| # | Phase | Outcome | Law 1 | Status |
|---|---|---|---|---|
| 01 | [ISR/ACK share of Cell exits](phase-01-measure-isr-ack.md) | per-register split of virtio exits in one bench run and one soak | none (temporary counters) | done: ISR + ACK = 48.0 % of returns to the Cell (263 k of 548 k in the soak); line 3 alone 40 % ([research/measurements.md](research/measurements.md) §1) |
| 02 | [ISR/ACK in the kernel](phase-02-isr-ack-in-kernel.md) | kernel holds ISR per slot, serves 0x060/0x064 (VMX in the run, SVM between entries), raises the slot's ISA line; Cell signals instead of raising | kernel/HAL, `libs/abi` text (CP1: `a3` form, approved) | implemented, awaiting CP2: vCPU runs 47.1 k -> 24.9 k per bench, lanes pass; soak blocked by a pre-existing Chromium segfault the baseline shows too ([research/measurements.md](research/measurements.md) §2) |

Dependencies: 01 -> 02. 02 only if 01 shows ISR + ACK are at least 20 % of all returns to the
Cell in the bench (below that the gain is inside the bench's spread).

## Decision for CP1 (phase 02 ABI) — approved by the owner 2026-12-04 with the plan

Recommended: extend `InjectIrq` (225) line form with `a3` = virtio slot signal, no new syscall:
`a3 = 0` unchanged (today's callers); `a3 = 0x8000_0000 | slot | bits << 8` sets ISR `bits`
(1 used, 2 config) on `slot` (0..=31) and raises line `intid` on the slot's rising edge;
`a3 = 0x4000_0000 | slot` clears the slot's ISR (device reset). Alternative: a new syscall 264
`VirtioIrq` (needs a number, allowlist bit, ostd wrapper) — cleaner name, more surface.

## Rules

- Bench every phase: `scripts/qemu-tier3-chrome-bench-x86.sh`, head vs
  `~/.cache/cellos-chrome-bench/vpic.iso`, 3 rounds, plus the per-register table of phase 01.
- Device models follow the virtio 1.x specification (ADR-0030: no QEMU/KVM source).
- aarch64 keeps its Cell-side ISR (GIC path, not measured); only the x86 path cuts over.
- Nothing is committed until the owner has read the diff (CP2).

## Top risks

1. Lost interrupt: an ACK racing a new completion. The kernel re-raises when bits remain after
   an ACK; host tests cover the interleavings.
2. Stale ISR after a device reset: the Cell clears the slot on `Status = 0`.
3. VMX is not in CI (SVM under TCG): the Chrome lane and a 10-minute soak are the VMX gate.
