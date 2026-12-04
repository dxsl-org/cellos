//! Raising the x86 guest's interrupts.
//!
//! The guest's 8259 pair is the kernel's (`InjectIrq` with an ISA line): it
//! serves the guest's mask and EOI port accesses itself, latches a line the
//! guest has masked, and keeps a vector until the guest can take it. So every
//! source is raised as soon as it has something: the PIT when a tick is due, a
//! virtio device when it sets interrupt status bits. The kernel also keeps the
//! virtio interrupt status (`InjectIrq` with a signal): it raises a device's
//! line on the status's rising edge and serves the guest's status reads and
//! acknowledgements. Only the UART is level-polled, at the guest's idle and
//! preemption boundaries.

use super::x86_mmio_dispatch::{BLOCK_SLOT, NET_SLOT};
use crate::{
    net_backend, pit_8253::Pit8253, uart_16550::Uart16550, virtio_mmio::VirtioMmio,
    virtio_net::NetDev, vmm,
};

/// ISA line shared by virtio-gpu, virtio-input, the clipboard virtio-console,
/// the Downloads virtio-9p and virtio-snd (Linux's virtio-mmio IRQs are
/// `IRQF_SHARED`).
/// Slave lines are never delivered, so the free master lines are 3 and 7, and
/// 7 is the 8259 spurious line.
pub const DISPLAY_IRQ: u8 = 3;
const BLOCK_IRQ: u8 = 5;
const NET_IRQ: u8 = 6;
const UART_IRQ: u8 = 4;
const PIT_IRQ: u8 = 0;

/// The guest's ISA lines, raised on the kernel's 8259 pair, and the master's
/// interrupt mask as the latest raise reported it.
pub struct IsaLines {
    mask: u8,
}

impl IsaLines {
    /// Every line masked: what the 8259 holds until the guest programs it.
    pub const fn new() -> Self {
        Self { mask: 0xFF }
    }

    fn raise(&mut self, vm_id: usize, vcpu_id: usize, line: u8) {
        self.keep_mask(vmm::inject_irq(vm_id, vcpu_id, u32::from(line)));
    }

    /// Hand virtio-mmio `slot`'s new status `bits` (0: the device was reset)
    /// on `line` to the kernel.
    fn signal(&mut self, vm_id: usize, vcpu_id: usize, line: u8, slot: u8, bits: u32) {
        self.keep_mask(ostd::vmm::virtio_interrupt(
            vm_id, vcpu_id, line, slot, bits,
        ));
    }

    fn keep_mask(&mut self, mask: usize) {
        if let Ok(mask) = u8::try_from(mask) {
            self.mask = mask;
        }
    }

    /// Whether the PIT's line was open at the latest raise: a tick the guest
    /// has masked is not worth ending a run for.
    pub fn pit_open(&self) -> bool {
        self.mask & (1 << PIT_IRQ) == 0
    }
}

fn drain_host_input(uart: &mut Uart16550) {
    let mut buf = [0u8; 32];
    while let Ok(n) = ostd::syscall::sys_read(0, &mut buf) {
        if n == 0 {
            break;
        }
        for &byte in &buf[..n] {
            uart.push_rx(byte);
        }
        if n < buf.len() {
            break;
        }
    }
}

/// Hand each of `devices`' (slot, transport) new interrupt status to the
/// kernel, which raises `line` on a slot's rising edge, serves the guest's
/// status reads and acknowledgements, and keeps the line for the guest while
/// it is masked.
fn raise_virtio(
    vm_id: usize,
    vcpu_id: usize,
    lines: &mut IsaLines,
    line: u8,
    devices: &mut [(u8, &mut VirtioMmio)],
) {
    for (slot, device) in devices.iter_mut() {
        let (reset, bits) = device.take_signal();
        if reset {
            lines.signal(vm_id, vcpu_id, line, *slot, 0);
        }
        if bits != 0 {
            lines.signal(vm_id, vcpu_id, line, *slot, bits);
        }
    }
}

/// Raise what the timer and the virtio devices have for the guest. Run before
/// every entry: a tick or a completion then reaches the guest at once instead
/// of at its next idle boundary. `display_mmio` are the devices on
/// [`DISPLAY_IRQ`] the caller holds, with their slots (the GPU stays with the
/// first vCPU's thread).
pub fn raise_due(
    vm_id: usize,
    vcpu_id: usize,
    pit: &mut Pit8253,
    lines: &mut IsaLines,
    block_mmio: &mut VirtioMmio,
    net_mmio: &mut VirtioMmio,
    display_mmio: &mut [(u8, &mut VirtioMmio)],
) {
    if pit.take_irq0_due() {
        lines.raise(vm_id, vcpu_id, PIT_IRQ);
    }
    raise_virtio(
        vm_id,
        vcpu_id,
        lines,
        BLOCK_IRQ,
        &mut [(BLOCK_SLOT, block_mmio)],
    );
    raise_virtio(vm_id, vcpu_id, lines, NET_IRQ, &mut [(NET_SLOT, net_mmio)]);
    raise_virtio(vm_id, vcpu_id, lines, DISPLAY_IRQ, display_mmio);
}

/// Batched receives per idle boundary at most. One usually empties the port: a
/// batch takes as many frames as the guest has buffers posted (up to a 64 KiB
/// Grant, about 43 full-size frames).
const RX_BATCHES: usize = 4;

/// What only an idle or preempted guest is polled for: the host console, the
/// UART's interrupt level and the inbound network frames queued for it, as
/// many as the guest has receive buffers posted (a frame taken from the net
/// service without one would be lost). Returns whether a frame arrived.
pub fn service_idle(
    vm_id: usize,
    vcpu_id: usize,
    uart: &mut Uart16550,
    lines: &mut IsaLines,
    net_device: &mut NetDev,
    net_mmio: &mut VirtioMmio,
    host_console: bool,
) -> bool {
    // The host serial input is one system-wide queue. Only the console guest
    // (`hv`) is the operator's terminal; a launcher's guest (Chrome) has no
    // interactive console and must not receive what is typed at CellOS.
    if host_console {
        drain_host_input(uart);
    }
    if uart.irq_pending() {
        lines.raise(vm_id, vcpu_id, UART_IRQ);
    }
    let mut delivered = 0;
    for _ in 0..RX_BATCHES {
        let free = net_device.rx_free(vm_id, net_mmio);
        if free == 0 {
            break;
        }
        let wanted = u16::try_from(free).unwrap_or(u16::MAX);
        let Some(records) = net_backend::batch::receive(&mut net_device.backend, wanted) else {
            break;
        };
        for frame in wire::l2_batch::frames(&records) {
            if net_device.push_rx_frame(frame, vm_id, vcpu_id, net_mmio) {
                delivered += 1;
            }
        }
    }
    if delivered > 0 {
        net_mmio.signal_used();
    }
    delivered > 0
}
