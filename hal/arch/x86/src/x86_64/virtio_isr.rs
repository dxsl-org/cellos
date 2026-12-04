// SPDX-License-Identifier: MIT
//! A VM's virtio-mmio InterruptStatus registers, kept by the kernel so the
//! guest's interrupt handler (a status read and an InterruptACK write per
//! device on the line, virtio 1.x §4.2.2) needs no trip to the VMM.
//!
//! The VMM sets status bits ([`VirtioIsr::signal`], from `InjectIrq` with a
//! signal in `a3`); the guest reads them at offset 0x060 of the device's slot
//! and clears them with a write to 0x064. A slot's ISA line is raised when bits
//! become pending while the guest has not been interrupted for them, and again
//! at an acknowledgement that leaves bits pending, so a completion that lands
//! while the guest's handler runs is not lost.
//!
//! State is one word per slot, changed by compare-and-swap, so vCPUs and the
//! VMM reach it from any CPU without a lock (a vCPU serves the accesses inside
//! its run, IRQs off).

use core::ops::Range;
use core::sync::atomic::{AtomicU32, Ordering};

use hal_hypervisor::ViVmExit;

const SEQ: Ordering = Ordering::SeqCst;

/// The virtio-mmio window: 32 slots of 0x200 bytes.
pub const WINDOW: Range<u64> = 0xd000_0000..0xd000_4000;
const STRIDE: u64 = 0x200;
pub const SLOTS: usize = 32;
const INTERRUPT_STATUS: u64 = 0x060;
const INTERRUPT_ACK: u64 = 0x064;

/// Used-buffer (bit 0) and configuration-change (bit 1) notifications.
const STATUS_BITS: u32 = 0b11;
/// The guest has been interrupted for the pending bits and not acknowledged.
const RAISED: u32 = 1 << 2;
const LINE_SHIFT: u32 = 8;

/// `InjectIrq` `a3`: set status bits on a slot and raise its line on an edge.
const SIGNAL: u32 = 1 << 31;
/// `InjectIrq` `a3`: clear a slot (the device was reset).
const CLEAR: u32 = 1 << 30;
const SLOT_MASK: u32 = 0x1F;
const BITS_SHIFT: u32 = 8;

/// What the VMM asked for in `InjectIrq`'s `a3`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signal {
    /// Set `bits` on `slot`.
    Set { slot: usize, bits: u32 },
    /// Clear `slot`.
    Clear { slot: usize },
}

impl Signal {
    /// Decode a non-zero `a3`; `None` for a value with reserved bits set, no
    /// or both operations, or no status bits to set.
    pub const fn decode(a3: u32) -> Option<Self> {
        let slot = (a3 & SLOT_MASK) as usize;
        let bits = (a3 >> BITS_SHIFT) & STATUS_BITS;
        match a3 & (SIGNAL | CLEAR) {
            SIGNAL if a3 & !(SIGNAL | SLOT_MASK | STATUS_BITS << BITS_SHIFT) == 0 && bits != 0 => {
                Some(Self::Set { slot, bits })
            }
            CLEAR if a3 & !(CLEAR | SLOT_MASK) == 0 => Some(Self::Clear { slot }),
            _ => None,
        }
    }
}

/// A guest access the kernel served.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Served {
    /// A status read: `value` goes to register `reg`, zero-extended.
    Read { reg: u8, value: u32 },
    /// An acknowledgement; `Some(line)` when bits are still pending and the
    /// line is to be raised again.
    Ack(Option<u8>),
}

pub struct VirtioIsr {
    slots: [AtomicU32; SLOTS],
}

impl Default for VirtioIsr {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtioIsr {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; SLOTS],
        }
    }

    /// Apply `change` to `slot`'s word; returns the line to raise, if any.
    fn update(&self, slot: usize, change: impl Fn(u32) -> (u32, bool)) -> Option<u8> {
        let word = &self.slots[slot];
        let mut current = word.load(SEQ);
        loop {
            let (next, raise) = change(current);
            match word.compare_exchange_weak(current, next, SEQ, SEQ) {
                Ok(_) => return raise.then_some((next >> LINE_SHIFT) as u8),
                Err(seen) => current = seen,
            }
        }
    }

    /// Apply a VMM `signal` for ISA `line` (0..=15). Returns the line to raise
    /// when the slot's status went from not interrupted to pending.
    pub fn signal(&self, signal: Signal, line: u8) -> Option<u8> {
        match signal {
            Signal::Set { slot, bits } => self.update(slot, |word| {
                let raise = word & RAISED == 0;
                let status = (word | bits) & STATUS_BITS;
                (status | RAISED | u32::from(line) << LINE_SHIFT, raise)
            }),
            Signal::Clear { slot } => {
                self.slots[slot].store(0, SEQ);
                None
            }
        }
    }

    /// Serve `access` if it is a 4-byte status read or acknowledgement in the
    /// window; `None` for anything else, which goes to the VMM as before.
    pub fn serve(&self, access: &ViVmExit) -> Option<Served> {
        let (ViVmExit::MmioRead { ipa, size: 4, .. } | ViVmExit::MmioWrite { ipa, size: 4, .. }) =
            *access
        else {
            return None;
        };
        if !WINDOW.contains(&ipa) {
            return None;
        }
        let slot = ((ipa - WINDOW.start) / STRIDE) as usize;
        match (*access, (ipa - WINDOW.start) % STRIDE) {
            (ViVmExit::MmioRead { reg, .. }, INTERRUPT_STATUS) => Some(Served::Read {
                reg,
                value: self.slots[slot].load(SEQ) & STATUS_BITS,
            }),
            (ViVmExit::MmioWrite { val, .. }, INTERRUPT_ACK) => {
                let acked = val as u32 & STATUS_BITS;
                Some(Served::Ack(self.update(slot, |word| {
                    let status = word & STATUS_BITS & !acked;
                    let line = word & !(STATUS_BITS | RAISED);
                    if status == 0 {
                        (line, false)
                    } else {
                        (line | status | RAISED, true)
                    }
                })))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: u64 = 0xd000_0200;
    const GPU: u64 = 0xd000_0600;

    fn set(slot: usize, bits: u32) -> Signal {
        Signal::Set { slot, bits }
    }

    fn read(isr: &VirtioIsr, base: u64) -> u32 {
        match isr.serve(&ViVmExit::MmioRead {
            ipa: base + INTERRUPT_STATUS,
            size: 4,
            reg: 0,
        }) {
            Some(Served::Read { value, .. }) => value,
            other => panic!("not a status read: {other:?}"),
        }
    }

    fn ack(isr: &VirtioIsr, base: u64, val: u64) -> Option<u8> {
        match isr.serve(&ViVmExit::MmioWrite {
            ipa: base + INTERRUPT_ACK,
            size: 4,
            val,
        }) {
            Some(Served::Ack(line)) => line,
            other => panic!("not an acknowledgement: {other:?}"),
        }
    }

    #[test]
    fn a3_decodes_only_well_formed_signals() {
        assert_eq!(Signal::decode(SIGNAL | 1 | 1 << 8), Some(set(1, 1)));
        assert_eq!(Signal::decode(SIGNAL | 31 | 3 << 8), Some(set(31, 3)));
        assert_eq!(Signal::decode(CLEAR | 6), Some(Signal::Clear { slot: 6 }));
        assert_eq!(Signal::decode(SIGNAL | 1), None, "no bits");
        assert_eq!(Signal::decode(SIGNAL | 1 | 4 << 8), None, "bit 2 reserved");
        assert_eq!(Signal::decode(SIGNAL | CLEAR | 1 | 1 << 8), None, "both");
        assert_eq!(Signal::decode(CLEAR | 1 << 8), None, "bits on clear");
        assert_eq!(Signal::decode(1 << 8 | 1), None, "no operation");
        assert_eq!(Signal::decode(SIGNAL | 1 << 20 | 1 << 8), None, "reserved");
    }

    #[test]
    fn one_raise_until_the_guest_acknowledges() {
        let isr = VirtioIsr::new();
        assert_eq!(isr.signal(set(1, 1), 6), Some(6));
        assert_eq!(isr.signal(set(1, 1), 6), None, "still waiting");
        assert_eq!(isr.signal(set(1, 2), 6), None, "same edge");
        assert_eq!(read(&isr, NET), 3);
        assert_eq!(ack(&isr, NET, 3), None);
        assert_eq!(read(&isr, NET), 0);
        assert_eq!(isr.signal(set(1, 1), 6), Some(6), "re-armed");
    }

    #[test]
    fn bits_set_during_the_handler_raise_again_at_the_ack() {
        let isr = VirtioIsr::new();
        isr.signal(set(3, 1), 3);
        assert_eq!(read(&isr, GPU), 1);
        // A configuration change lands after the read: the ACK of bit 0
        // leaves bit 1 pending, and the line goes up again at once.
        assert_eq!(isr.signal(set(3, 2), 3), None);
        assert_eq!(ack(&isr, GPU, 1), Some(3));
        assert_eq!(read(&isr, GPU), 2);
        assert_eq!(isr.signal(set(3, 2), 3), None, "raised by the ACK");
        assert_eq!(ack(&isr, GPU, 2), None);
    }

    #[test]
    fn an_empty_ack_changes_nothing_pending() {
        let isr = VirtioIsr::new();
        // Another device's handler on a shared line reads 0 and writes 0.
        assert_eq!(read(&isr, NET), 0);
        assert_eq!(ack(&isr, NET, 0), None);
        isr.signal(set(1, 1), 6);
        assert_eq!(ack(&isr, NET, 0), Some(6), "bits pending after an ACK");
        assert_eq!(read(&isr, NET), 1);
    }

    #[test]
    fn a_reset_device_reads_zero_and_raises_afresh() {
        let isr = VirtioIsr::new();
        isr.signal(set(1, 1), 6);
        isr.signal(Signal::Clear { slot: 1 }, 6);
        assert_eq!(read(&isr, NET), 0);
        assert_eq!(isr.signal(set(1, 1), 6), Some(6));
    }

    #[test]
    fn other_accesses_go_to_the_vmm() {
        let isr = VirtioIsr::new();
        let at = |ipa, size| ViVmExit::MmioRead { ipa, size, reg: 0 };
        assert_eq!(isr.serve(&at(NET + INTERRUPT_STATUS, 1)), None, "byte read");
        assert_eq!(isr.serve(&at(NET + 0x070, 4)), None, "status register");
        assert_eq!(
            isr.serve(&at(WINDOW.end + INTERRUPT_STATUS, 4)),
            None,
            "outside"
        );
        let notify = ViVmExit::MmioWrite {
            ipa: NET + 0x050,
            size: 4,
            val: 0,
        };
        assert_eq!(isr.serve(&notify), None);
        assert!(matches!(
            isr.serve(&ViVmExit::MmioRead {
                ipa: WINDOW.end - STRIDE + INTERRUPT_STATUS,
                size: 4,
                reg: 2
            }),
            Some(Served::Read { reg: 2, value: 0 })
        ));
    }
}
