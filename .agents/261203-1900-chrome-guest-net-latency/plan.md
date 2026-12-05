# Plan — Chrome guest network latency: fewer exits per packet

Goal: bring the Chrome guest's network round trip toward the plain QEMU/KVM guest
(rtt p50 72 vs 44 ms, fetchN 3.5 vs 0.12 s, 9 vs 294 MiB/s) by removing the per-packet
virtualization cost that measurements put in the guest's turnaround, not in the bridge.

User request (2026-12-03): "đo VM exit mỗi gói và lập kế hoạch". Builds on
`.agents/261125-1100-chrome-kiosk-guest-resources/` (done) and the net batching
(`91fecee692`). Evidence: [research/measurements.md](research/measurements.md).

## Findings that set the order

- The bridge is no longer the bottleneck: with directed yield (kernel, uncommitted, CP1 given
  2026-12-03) net -> NIC commands take < 250 µs, and a helper thread that hands frames to the
  guest at once changed nothing.
- The guest takes 1-5 ms from receiving frames to sending the next one. Each guest interrupt
  costs ~7 exits to the Cell: 4 for the emulated 8259 (EOI, IMR read, mask, unmask) and ~3
  virtio-mmio (ISR read, ACK, notify), at ~93 µs per run: 0.6-0.8 ms per interrupt.
- The virtio-net device offers only `MAC`: no `EVENT_IDX`, no checksum offload, no TSO/GSO,
  no `MRG_RXBUF`. The reference guest gets all of them from QEMU.
- How much of the turnaround is guest CPU (one vCPU running Chromium) is not measured:
  HLT stays in the guest, so "guest time" includes idle.

## Phases

| # | Phase | Outcome | Law 1 | Status |
|---|---|---|---|---|
| 01 | [Guest busy vs idle per packet](phase-01-guest-time-split.md) | the 1-5 ms turnaround split into guest CPU, exits and waiting | none (temporary counters only) | done: guest busy 95 % (72 % user), exits ~1/3 of vCPU time; 4 vCPUs halve fetchN, rtt unchanged (measurements.md §4) |
| 02 | [virtio-net event index and checksum offload](phase-02-virtio-net-features.md) | fewer interrupts and notifies per burst; no software checksums in the guest | none (Cell device model; guest-visible device features) | stopped: EVENT_IDX negotiated (`0x120000020`) but no gain (3 rounds A/B, PIC exits 23308 vs 23280); patch kept in `research/phase02-event-idx.patch`, not applied; checksum offload not started (measurements.md §5) |
| 03 | [In-kernel 8259 for the x86 guest](phase-03-in-kernel-pic.md) | PIC port exits served in the kernel: ~4 Cell exits per interrupt gone | kernel/HAL VMX+SVM, `libs/abi` text (`InjectIrq` 0..=15 = ISA line) | done: committed `4e8f51804a`; PIC exits 23.5k -> 0, vCPU runs 70.5k -> 47.3k; Chrome lane and 10-minute soak pass (measurements.md §9) |

Dependencies: 01 -> 02 -> 03. 03 only if 01 shows exits still dominate after 02.

## Held work

- Directed yield (`kernel/src/sched/hart_local/ready.rs`, `kernel/src/task/async_ipc.rs`,
  `kernel/src/task/completion_wait.rs`): committed `f0c602a96c` with ABI record 32 (CP2 2026-12-04).

## Rules

- Every phase reports the bench (head vs `~/.cache/cellos-chrome-bench/directed-yield.iso`,
  3 rounds) and the per-packet exit table of measurements.md §3, before and after.
- Device models follow the virtio 1.x specification (ADR-0030); no QEMU/KVM source.
- Guest packages only through `scripts/build-chrome-guest-image.sh` (Docker, absent on this
  machine today: phase 01 must not need a guest image rebuild).
- Nothing is committed until the owner has read the diff.

## Top risks

1. Nested virtualization (Hyper-V -> KVM -> CellOS) inflates every exit; ratios rank changes,
   absolute numbers do not transfer to bare metal.
2. Checksum offload moves checksum work to the Cell or the net service; done in software it can
   cost more host CPU than it saves guest CPU.
3. Phase 03 changes the VMX backend, which CI does not run (SVM under TCG).
