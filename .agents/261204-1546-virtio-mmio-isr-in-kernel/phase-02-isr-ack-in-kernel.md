---
phase: 2
title: "ISR/ACK in the kernel"
status: in-progress
priority: P2
effort: "2-3d"
dependencies: [1]
tier: thinking
checkpoint: true
---

# Phase 2: virtio-mmio InterruptStatus/InterruptACK in the kernel

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md)
- Precedent: `.agents/261203-1900-chrome-guest-net-latency/phase-03-in-kernel-pic.md`
  (`vpic.rs`, ABI record 31)

## Overview
The kernel keeps each virtio slot's ISR bits and serves the guest's 0x060 reads and 0x064
writes without returning to the Cell. The Cell signals "slot S has bits B, its line is L"
instead of keeping `intr_status` and raising the line itself.

## Key Insights
- `mmio_access.rs` already decodes every virtio-window access in the run; serving two offsets
  there adds no new decode path.
- Edge semantics stay as today: the line is raised when bits become set while not raised; an
  ACK clears the acked bits and re-arms; bits still set after the ACK raise the line again
  at once (today: at the next `raise_due`).
- The 8259 latches a masked line (`vpic.rs`), so raising while masked loses nothing.

## Requirements
- HAL: `VirtioIsr` — 32 slots, one `AtomicU32` each (bits 0-1 ISR, bit 2 raised, bits 8-11
  line), lock-free CAS like `VirtualPic`. Operations: `signal(slot, bits, line) -> Option<line>`,
  `ack(slot, val) -> Option<line>`, `read(slot) -> u32`, `clear(slot)`.
- VMX: `RunContext` gains `virtio: &VirtioIsr`; `handle_ept_violation` serves a 4-byte read
  of `slot*0x200 + 0x060` and a 4-byte write of `+0x064` in the window, delivering a returned
  line through the PIC (`pic.raise` + `pic_deliver`). Other widths and offsets exit as today.
- SVM: `run_vcpu_hal` serves the same two accesses between entries (beside `serve_pic_port`),
  writing the read value to the decoded register under the vCPU lock.
- ABI (CP1, Law 1): the `a3` form of `InjectIrq` in [plan.md](plan.md) (or syscall 264 if the
  owner chooses it); `syscalls.toml` text, ostd wrapper, ABI record 33 in
  `docs/abi-boundary-records.md`.
- Cell (x86 only): `VirtioMmio` stops serving 0x060/0x064 on x86; `signal_used` /
  `signal_config_change` call the kernel with the slot and its line; `Status = 0` clears the
  slot; `take_interrupt_edge`, `intr_raised`, `raise_virtio` are removed (clean cutover).
  aarch64 keeps `intr_status`.
- Accesses to slots no device uses: ISR reads 0, ACK does nothing (same as the Cell today).

## Architecture
Cell device completes -> `InjectIrq(vm, 1, line, a3=signal)` -> kernel `VirtioIsr::signal` ->
on edge `pic.raise(line)` -> vector to the BSP. Guest handler -> EPT/NPF on 0x060 -> kernel
returns ISR -> 0x064 -> `VirtioIsr::ack` -> re-raise if bits remain. State lives on the first
vCPU's `VcpuSlot` next to `pic`.

## Related Code Files
- Create: `hal/arch/x86/src/x86_64/virtio_isr.rs` (+ host tests)
- Modify: `hal/arch/x86/src/x86_64.rs`, `vmx_vcpu.rs`, `vmx_vcpu/mmio_access.rs`,
  `kernel/src/arch/x86_64/hypervisor/{svm_registry.rs,vcpu_slot.rs}`,
  `libs/abi/abi/syscalls.toml`, `libs/ostd/src/vmm.rs`,
  `cells/services/hypervisor/src/{virtio_mmio.rs,virtio-mmio-tests.rs,x86-irq-dispatch.rs,
  x86-mmio-dispatch.rs,x86-machine.rs,run_loop_x86.rs,client_clipboard.rs,app_session_x86.rs,
  exit_counts.rs}`, `docs/abi-boundary-records.md`, `CHANGELOG.md`, `docs/project-changelog.md`

## Implementation Steps
1. CP1: owner picks the ABI form; exact text into `syscalls.toml`.
2. `VirtioIsr` + host tests: signal/ack interleavings (signal during ACK, ACK of a subset,
   double signal = one raise, clear after reset, slot >= 32 refused).
3. VMX and SVM serving; kernel side of the ABI.
4. Cell cutover; Cell host tests updated (`virtio-mmio-tests.rs`).
5. Lint (`x86_64-lint`, `aarch64-lint`), lanes `qemu-x86-hypervisor-boot`,
   `qemu-x86-tier3-virtio-e2e`, `qemu-x86-tier3-hostile` (SVM under TCG); Chrome lane, bench
   3 rounds vs `vpic.iso`, 600 s soak (VMX).
6. CP2: owner reads the diff; commit, push, CI green.

## Todo List
- [x] CP1 (user, 2026-12-04: `a3` form)
- [x] `VirtioIsr` + host tests (`hal/arch/x86/src/x86_64/virtio_isr.rs`, 6 tests)
- [x] VMX + SVM serving, ABI kernel side (`InjectIrq` `a3`, ABI record 33)
- [x] Cell cutover (`take_signal` hands status to the kernel in `raise_due`; edge tracking gone)
- [x] lanes, bench (runs 47.1 k -> 24.9 k); soak blocked by a pre-existing guest crash that the
  baseline shows too (research/measurements.md §2)
- [ ] CP2, commit, CI

## Deviations
- The Cell keeps `intr_status` on both arches; on x86 it drains to the kernel each `raise_due`
  (`take_signal`), so the transport's 0x060/0x064 arms stay for aarch64 and its host tests.
- 1- and 2-byte status accesses: Linux `vm_interrupt` uses `readl`/`writel`; phase 01's
  counters saw only 4-byte ones reach the Cell.
- Soak criterion not met on either image (§2): the failure is a Chromium segfault in the guest,
  present before this change; recorded, not fixed here.

## Success Criteria
- Cell exits for 0x060/0x064 during the bench: 0 (phase 01 table re-run).
- vCPU runs per bench drop by at least the phase-01 ISR + ACK count minus 5 %.
- Chrome lane PASS, soak 600 s without trouble, all listed lanes and CI green.

## Risk Assessment
- Lost or stuck interrupt hangs a device (net stalls, blk timeouts at boot). Gate: host tests of
  the interleavings, Chrome lane, soak, virtio-e2e persistence. Rollback: revert the commit
  (ABI `a3 = 0` path unchanged, so an older Cell keeps working on the new kernel).
- A guest using 1- or 2-byte ISR accesses still exits to the Cell, which no longer answers them
  on x86: it reads 0. Linux uses 4-byte accesses [ASSUMPTION: verify in `virtio_mmio.c` usage
  of `readl`/`writel` before CP2].

## Security Considerations
- Slot and bits come from the hypervisor Cell (HypervisorCap-gated `InjectIrq`); slot >= 32,
  bits outside 0..=3 and lines >= 16 are refused.
- A guest's ACK only clears its own VM's ISR bits; no cross-VM state.

## Next Steps
Queue notify without a Cell round trip (ioeventfd-like: the vCPU continues, the Cell is woken)
— measurements §6 puts `vm_notify` at 16.6 % of guest time; separate plan.
