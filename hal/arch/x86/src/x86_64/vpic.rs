// SPDX-License-Identifier: MIT
//! A VM's 8259A pair, kept by the kernel so the guest's mask and EOI port
//! accesses (four per interrupt under Linux) need no trip to the VMM.
//!
//! The model is the VMM's former one: each chip keeps its vector base (ICW2),
//! its interrupt mask (OCW1) and where it is in an ICW sequence; ICW3/ICW4 and
//! OCW2/OCW3 (EOI, register selection) change nothing, the command ports read
//! 0 and the data ports read the mask. A raised line is latched until the
//! master has a vector base and the line is unmasked, then it leaves as the
//! vector `base + line`, once. Slave lines (8..=15) are latched and never
//! delivered: the guest's devices sit on master lines.
//!
//! State is one word per pair, changed by compare-and-swap, so vCPUs and the
//! VMM's `InjectIrq` reach it from any CPU without a lock (a vCPU serves port
//! accesses inside its run, IRQs off).

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

const SEQ: Ordering = Ordering::SeqCst;
/// ICW1 marker in a command-port write.
const ICW1: u8 = 0x10;
/// ICW1: an ICW4 follows.
const ICW1_IC4: u8 = 0x01;
/// Vectors 0..16 are exceptions: a base that maps a line there delivers nothing.
const FIRST_EXTERNAL_VECTOR: u8 = 16;

/// One chip, packed: base (0..8), mask (8..16), latched lines (16..24), ICW
/// step (24..26: 0 = data port is OCW1, 1..=3 = ICWn expected), ICW4 needed (26).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Chip(u32);

impl Chip {
    /// After reset: every line masked until the guest writes OCW1.
    const RESET: Self = Self(0xFF << 8);

    fn base(self) -> u8 {
        self.0 as u8
    }
    fn mask(self) -> u8 {
        (self.0 >> 8) as u8
    }
    fn latched(self) -> u8 {
        (self.0 >> 16) as u8
    }
    fn step(self) -> u8 {
        ((self.0 >> 24) & 0x3) as u8
    }
    fn icw4(self) -> bool {
        self.0 & (1 << 26) != 0
    }

    fn with(base: u8, mask: u8, latched: u8, step: u8, icw4: bool) -> Self {
        Self(
            u32::from(base)
                | u32::from(mask) << 8
                | u32::from(latched) << 16
                | u32::from(step & 0x3) << 24
                | u32::from(icw4) << 26,
        )
    }

    fn command(self, value: u8) -> Self {
        if value & ICW1 == 0 {
            return self;
        }
        Self::with(
            self.base(),
            self.mask(),
            self.latched(),
            1,
            value & ICW1_IC4 != 0,
        )
    }

    fn data(self, value: u8) -> Self {
        let (base, mask, latched, icw4) = (self.base(), self.mask(), self.latched(), self.icw4());
        match self.step() {
            1 => Self::with(value, mask, latched, 2, icw4),
            2 => Self::with(base, mask, latched, if icw4 { 3 } else { 0 }, icw4),
            3 => Self::with(base, mask, latched, 0, icw4),
            _ => Self::with(base, value, latched, 0, icw4),
        }
    }

    fn latch(self, line: u8) -> Self {
        Self::with(
            self.base(),
            self.mask(),
            self.latched() | 1 << line,
            self.step(),
            self.icw4(),
        )
    }

    /// The latched lines that can leave now, and the chip without them.
    fn take_deliverable(self) -> (Self, u8) {
        if self.base() == 0 {
            return (self, 0);
        }
        let lines = self.latched() & !self.mask();
        let rest = Self::with(
            self.base(),
            self.mask(),
            self.latched() & !lines,
            self.step(),
            self.icw4(),
        );
        (rest, lines)
    }
}

/// The master and slave chips as one word.
#[derive(Clone, Copy)]
struct Pair {
    master: Chip,
    slave: Chip,
}

impl Pair {
    const RESET: Self = Self {
        master: Chip::RESET,
        slave: Chip::RESET,
    };

    fn unpack(word: u64) -> Self {
        Self {
            master: Chip(word as u32),
            slave: Chip((word >> 32) as u32),
        }
    }

    fn pack(self) -> u64 {
        u64::from(self.master.0) | u64::from(self.slave.0) << 32
    }
}

/// Lines that left the master at one change: their vectors are `base + line`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Deliverable {
    base: u8,
    lines: u8,
}

impl Deliverable {
    /// Vectors to raise on the VM's first vCPU, lowest line first. A line the
    /// guest's base maps below 16 (an exception vector) or past 255 is dropped.
    pub fn vectors(self) -> impl Iterator<Item = u8> {
        (0..8u8)
            .filter(move |&line| self.lines & (1 << line) != 0)
            .filter_map(move |line| self.base.checked_add(line))
            .filter(|vector| *vector >= FIRST_EXTERNAL_VECTOR)
    }
}

pub struct VirtualPic {
    pair: AtomicU64,
    /// Edge/level control registers (ports 0x4D0/0x4D1): kept and read back.
    elcr: [AtomicU8; 2],
}

impl Default for VirtualPic {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualPic {
    pub const fn new() -> Self {
        Self {
            pair: AtomicU64::new(Pair::RESET.master.0 as u64 | (Pair::RESET.slave.0 as u64) << 32),
            elcr: [AtomicU8::new(0), AtomicU8::new(0)],
        }
    }

    /// Whether `port` is one of the pair's or its edge/level control registers.
    pub fn owns(port: u16) -> bool {
        matches!(port, 0x20 | 0x21 | 0xA0 | 0xA1 | 0x4D0 | 0x4D1)
    }

    /// Apply `change` to the pair atomically, then take what the master can
    /// deliver.
    fn update(&self, change: impl Fn(Pair) -> Pair) -> Deliverable {
        let mut word = self.pair.load(SEQ);
        loop {
            let mut pair = change(Pair::unpack(word));
            let (master, lines) = pair.master.take_deliverable();
            pair.master = master;
            match self.pair.compare_exchange_weak(word, pair.pack(), SEQ, SEQ) {
                Ok(_) => {
                    return Deliverable {
                        base: master.base(),
                        lines,
                    }
                }
                Err(current) => word = current,
            }
        }
    }

    /// A guest `OUT` of `value` (its low byte) to a port [`Self::owns`].
    pub fn write(&self, port: u16, value: u8) -> Deliverable {
        match port {
            0x4D0 | 0x4D1 => {
                self.elcr[usize::from(port == 0x4D1)].store(value, SEQ);
                Deliverable::default()
            }
            0x20 => self.update(|pair| Pair {
                master: pair.master.command(value),
                ..pair
            }),
            0x21 => self.update(|pair| Pair {
                master: pair.master.data(value),
                ..pair
            }),
            0xA0 => self.update(|pair| Pair {
                slave: pair.slave.command(value),
                ..pair
            }),
            0xA1 => self.update(|pair| Pair {
                slave: pair.slave.data(value),
                ..pair
            }),
            _ => Deliverable::default(),
        }
    }

    /// A guest `IN` from a port [`Self::owns`].
    pub fn read(&self, port: u16) -> u8 {
        let pair = Pair::unpack(self.pair.load(SEQ));
        match port {
            0x21 => pair.master.mask(),
            0xA1 => pair.slave.mask(),
            0x4D0 | 0x4D1 => self.elcr[usize::from(port == 0x4D1)].load(SEQ),
            _ => 0,
        }
    }

    /// Raise ISA line `line` (0..=15; anything else is ignored).
    pub fn raise(&self, line: u8) -> Deliverable {
        match line {
            0..=7 => self.update(|pair| Pair {
                master: pair.master.latch(line),
                ..pair
            }),
            8..=15 => self.update(|pair| Pair {
                slave: pair.slave.latch(line - 8),
                ..pair
            }),
            _ => Deliverable::default(),
        }
    }

    /// The master's interrupt mask register.
    pub fn master_mask(&self) -> u8 {
        Pair::unpack(self.pair.load(SEQ)).master.mask()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn leaves(deliverable: Deliverable, expected: &[u8]) {
        assert!(
            deliverable.vectors().eq(expected.iter().copied()),
            "{deliverable:?} does not deliver {expected:?}"
        );
    }

    /// Linux's `init_8259A`: ICW1..ICW4 on both chips, masks written after.
    fn linux_init(pic: &VirtualPic) {
        for (command, data, base, wiring) in [(0x20, 0x21, 0x30, 0x04), (0xA0, 0xA1, 0x38, 0x02)] {
            pic.write(command, 0x11);
            pic.write(data, base);
            pic.write(data, wiring);
            pic.write(data, 0x01);
        }
    }

    #[test]
    fn lines_wait_for_a_vector_base_and_an_unmask() {
        let pic = VirtualPic::new();
        leaves(pic.raise(6), &[]); // no base yet
        linux_init(&pic);
        assert_eq!(pic.master_mask(), 0xFF, "ICWs leave the mask");
        leaves(pic.write(0x21, 0xFF), &[]);
        // Unmasking line 6 releases the latched raise as base + 6, once.
        leaves(pic.write(0x21, 0xBF), &[0x36]);
        leaves(pic.write(0x21, 0xBF), &[]);
        leaves(pic.raise(6), &[0x36]);
    }

    #[test]
    fn a_masked_line_keeps_one_raise_and_others_pass() {
        let pic = VirtualPic::new();
        linux_init(&pic);
        pic.write(0x21, 0xFB); // only line 2 (cascade) open
        leaves(pic.raise(5), &[]);
        leaves(pic.raise(5), &[]);
        leaves(pic.write(0x21, 0x00), &[0x35]);
        leaves(pic.raise(0), &[0x30]);
    }

    #[test]
    fn ports_read_back_like_the_vmm_model() {
        let pic = VirtualPic::new();
        linux_init(&pic);
        pic.write(0x21, 0xA5);
        pic.write(0xA1, 0x5A);
        pic.write(0x20, 0x20); // OCW2 EOI: no state
        pic.write(0x4D1, 0x0C);
        assert_eq!(pic.read(0x21), 0xA5);
        assert_eq!(pic.read(0xA1), 0x5A);
        assert_eq!(pic.read(0x20), 0);
        assert_eq!(pic.read(0xA0), 0);
        assert_eq!((pic.read(0x4D0), pic.read(0x4D1)), (0, 0x0C));
        assert!(VirtualPic::owns(0x4D0) && !VirtualPic::owns(0x40));
    }

    #[test]
    fn slave_lines_and_exception_vectors_never_leave() {
        let pic = VirtualPic::new();
        linux_init(&pic);
        pic.write(0xA1, 0x00);
        pic.write(0x21, 0x00);
        leaves(pic.raise(9), &[]);
        leaves(pic.raise(16), &[]);
        // A base below 16 would alias exceptions: nothing is raised.
        pic.write(0x20, 0x11);
        pic.write(0x21, 0x08);
        pic.write(0x21, 0x04);
        pic.write(0x21, 0x01);
        leaves(pic.raise(1), &[]);
    }

    #[test]
    fn icw_without_icw4_ends_after_icw3() {
        let pic = VirtualPic::new();
        pic.write(0x20, 0x10);
        pic.write(0x21, 0x40);
        pic.write(0x21, 0x04);
        // The next data write is OCW1 again.
        leaves(pic.write(0x21, 0x7F), &[]);
        assert_eq!(pic.read(0x21), 0x7F);
        leaves(pic.raise(7), &[0x47]);
    }
}
