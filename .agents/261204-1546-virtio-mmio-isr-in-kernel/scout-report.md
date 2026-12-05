# Scout report — virtio-mmio ISR/ACK in the kernel (2026-12-04, HEAD `f6d62daf9d`)

## Transport today (Cell)

- `cells/services/hypervisor/src/virtio_mmio.rs` (323 lines, shared x86/aarch64): `VirtioMmio`
  holds `intr_status` (ISR bit 0 used buffer, bit 1 config change) and `intr_raised`.
  - read `0x060` -> `intr_status`; write `0x064` (InterruptACK) -> `intr_status &= !val`,
    `intr_raised = false`; write `0x070 = 0` -> `dev.reset()` and the whole slot reset.
  - `signal_used()` / `signal_config_change()` set the bits; `take_interrupt_edge()` (x86 + test)
    reports a rising edge once until the next ACK.
- Setters: `x86-irq-dispatch.rs:151` (net RX), `run_loop_x86.rs:305` (input), `x86-machine.rs:185`
  (snd), `client_clipboard.rs:113` (console), `app_session_x86.rs:165` (gpu config change), and
  `mmio_write` 0x050 after `dev.notify` returns true. aarch64: `run_loop.rs:227,272,422`.
- `x86-irq-dispatch.rs`: `IsaLines::raise` = `InjectIrq` line form (0..=15), returns the master
  IMR; `raise_virtio` raises a line on any device's edge; `raise_due` runs before every entry.
- Slots (`x86-mmio-dispatch.rs`): 0 blk (line 5), 1 net (line 6), 2 console, 3 gpu, 4 input,
  5 9p, 6 snd (2-6 share `DISPLAY_IRQ` = line 3). Window `0xd000_0000`, stride `0x200`, 32 slots
  (`virtio-mmio-address.rs`).
- `exit_counts.rs` classifies Cell exits by device (slot), not by register.

## Kernel / HAL today

- VMX: `hal/arch/x86/src/x86_64/vmx_vcpu.rs::run_loaded` serves PIC ports (`RunContext.pic`,
  `pic_deliver`) and LAPIC-page EPT violations in the run; `vmx_vcpu/mmio_access.rs` already
  fetches and decodes the faulting instruction (`decode_mmio`) for `MMIO_WINDOW`
  `0xd000_0000..0xd000_4000` and returns `ViVmExit::MmioRead/MmioWrite` for virtio.
- SVM: `kernel/src/arch/x86_64/hypervisor/svm_registry.rs::run_vcpu_hal` serves PIC ports
  between entries (`serve_pic_port`, RAX written under the vCPU lock).
- Per-VM state on the first vCPU's slot: `vcpu_slot.rs` `VcpuSlot.pic: VirtualPic`,
  `deliver_pic`. `hal/arch/x86/src/x86_64/vpic.rs`: one atomic word, lock-free CAS.
- `InjectIrq` (225): `svm_registry.rs:915` — 0..=15 ISA line (returns IMR), 16..=255 vector.
  ostd wrapper `libs/ostd/src/vmm.rs::inject_irq` passes `a3 = 0`; the kernel ignores `a3`.
- Free syscall numbers: 201..=263 all used; next free 264 (needs an allowlist bit).

## Guest side (Linux virtio-mmio driver, per virtio 1.x §4.2.2)

The interrupt handler reads InterruptStatus, writes the bits back to InterruptACK, then runs the
used-ring / config callbacks. A shared line runs every device's handler: one line-3 interrupt
costs up to 5 ISR reads (one per device on the line) plus an ACK per device with bits set.

## Measurements on file

`.agents/261203-1900-chrome-guest-net-latency/research/measurements.md`: §3 (virtio-net
~2.8 MMIO exits per net IRQ, 41 us Cell time each), §6 (`vm_notify` 16.6 % of guest time,
3/4 virtio-gpu), §8 (each return to the Cell ~108 us in this nesting), §9 soak
(589 519 runs: `cell_net` 59 390, `cell_gpu` 71 384, `cell_blk` 9 546; no per-register split).
