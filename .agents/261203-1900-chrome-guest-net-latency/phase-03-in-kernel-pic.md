---
phase: 3
title: "In-kernel 8259 for the x86 guest"
status: done
priority: P2
effort: "3-5d"
dependencies: [1, 2]
tier: thinking
checkpoint: true
---

# Phase 3: In-kernel 8259 for the x86 guest

## Context Links
- [plan.md](plan.md), [research/measurements.md](research/measurements.md) §3
- `.agents/261125-1100-chrome-kiosk-guest-resources/phase-04-guest-apic-timer.md` (in-kernel LAPIC precedent)

## Overview
Every guest interrupt makes four 8259 port accesses (EOI on 0x20, IMR read and two IMR writes on
0x21), each a full exit to the Cell: 2194 of 8192 runs in the network window. Serving these ports
in the kernel removes about four Cell exits per interrupt. Decided only if phases 01-02 leave exits
as the main cost.

## Key Insights
- The Cell's PIC model is small (`cells/services/hypervisor/src/pic_8259.rs`); its state must move
  to the kernel so EOI/IMR need no exit, and the Cell must raise lines, not vectors.
- The LAPIC timer already lives in the kernel; the same pattern (state per VM, mailbox, kick) applies.

## Requirements
- Kernel: 8259 master/slave state per VM; port I/O 0x20/0x21/0xA0/0xA1 served in the VMX exit
  handler; vectors delivered through the existing pending-interrupt path.
- ABI: `InjectIrq` gains a line form (or a new call) so the Cell raises ISA lines; the vector form
  stays for the SVM backend until it moves too. Recorded in `docs/abi-boundary-records.md`.
- The Cell's `pic_8259.rs` is removed for VMX guests (clean cutover), kept for SVM until migrated.

## Architecture
Kernel `svm_registry.rs` / `vmx_vcpu.rs` own the PIC; the Cell's `raise_virtio`/`raise_due` call the
line form; `x86-port-dispatch.rs` no longer sees PIC ports on VMX.

## Related Code Files
- Modify: `hal/arch/x86/src/x86_64/vmx_vcpu.rs`, `kernel/src/arch/x86_64/hypervisor/svm_registry.rs`,
  `libs/abi` (InjectIrq text), `cells/services/hypervisor/src/x86-irq-dispatch.rs`, `x86-port-dispatch.rs`,
  `pic_8259.rs`
- Tests: kernel host tests for the PIC state machine (ICW/OCW sequences Linux uses, EOI, masking).

## Implementation Steps
1. CP1 with the exact ABI text and kernel files.
2. Kernel PIC model + host tests; port exits served in the kernel.
3. Line-form raise from the Cell; remove the Cell model for VMX.
4. Bench, exit table, Chrome lane, x86 Tier 3 CI jobs (SVM path unchanged).

## Todo List
- [x] CP1 (user, 2026-12-04)
- [x] kernel PIC + tests (`hal/arch/x86/src/x86_64/vpic.rs`; VMX in the run, SVM between entries)
- [x] Cell cutover (`pic_8259.rs` removed; `IsaLines` raises lines)
- [x] bench and lanes (bench, lint, x86_64-lint, hypervisor-boot, virtio-e2e, hostile; Chrome lane
  38 checks PASS and 627 s soak, 20 rounds, 0 `cell_pic` exits on `f6d62daf9d`; CI run 47285584524 green)

## Success Criteria
- PIC exits to the Cell during the download: 0. Bench improves beyond the spread.

## Risk Assessment
Interrupt delivery bugs hang the guest at boot; the Chrome lane and a 10-minute soak are the gate.
VMX is not in CI (SVM under TCG): nested-KVM lanes only.

## Security Considerations
Guest-controlled ICW/OCW bytes only change that VM's PIC state; vectors outside 16..255 are refused
as today.

## Next Steps
If exits still dominate: in-kernel virtio-mmio ISR/ACK (separate plan).
