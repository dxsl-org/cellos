#![allow(dead_code)]
//! virtio-mmio Version=2 register-block emulator for one device slot.
//!
//! Handshake: ACK(1)→DRIVER(2)→feature exchange→FEATURES_OK(8)→queue setup→DRIVER_OK(4).
//! VERSION_1 (bit 32 = DriverFeatures high-word bit 0) is mandatory; rejected otherwise.
use ostd::io::println;

/// Most queues one slot serves (virtio-snd has four). A device has
/// [`VirtioDevice::num_queues`] of them; selecting one past that is refused.
pub const MAX_QUEUES: usize = 4;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const QUEUE_SIZE_MAX: u16 = crate::virtqueue_guard::MAX_QUEUE_SIZE as u16;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const QUEUE_SIZE_MAX: u16 = 256;
#[allow(dead_code)]
const INVALID_QUEUE: usize = MAX_QUEUES;
const STATUS_DRIVER_OK: u32 = 0x04;
const STATUS_NEEDS_RESET: u32 = 0x40;
const STATUS_FAILED: u32 = 0x80;

// VIRTIO_F_VERSION_1 sits in feature high-word bit 0 (bit 32 of the 64-bit field).
const VIRTIO_F_VERSION_1_HI: u32 = 1;

/// Per-queue GPA layout written by the driver during initialization.
#[derive(Default, Clone, Copy)]
pub struct QueueCfg {
    pub num: u16,
    pub ready: bool,
    pub desc_gpa: u64,
    pub avail_gpa: u64,
    pub used_gpa: u64,
}

impl QueueCfg {
    pub fn is_valid(&self) -> bool {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        return crate::virtqueue_guard::valid_queue_config(
            self.num,
            self.desc_gpa,
            self.avail_gpa,
            self.used_gpa,
        );
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        return self.num > 0 && self.desc_gpa != 0 && self.avail_gpa != 0 && self.used_gpa != 0;
    }
}

/// Device model contract.
pub trait VirtioDevice {
    fn device_id(&self) -> u32;
    fn device_features_lo(&self) -> u32 {
        0
    }
    fn device_features_hi(&self) -> u32 {
        VIRTIO_F_VERSION_1_HI
    }
    /// Queues the device has, at most [`MAX_QUEUES`]. Two unless overridden.
    fn num_queues(&self) -> usize {
        2
    }
    /// Guest rang QueueNotify for queue `q` with the confirmed queue config.
    ///
    /// Returns `true` only if one or more used-ring entries were published.
    fn notify(&mut self, q: usize, qcfg: &QueueCfg, vm_id: usize, vcpu_id: usize) -> bool;
    fn config_read(&self, _offset: usize) -> u32 {
        0
    }
    fn config_write(&mut self, _offset: usize, _val: u32) {}
    fn reset(&mut self) {}
    #[cfg(feature = "hostile-backend-recovery")]
    fn hostile_backend_fault(&mut self, _command: u32) {}
}

/// Register state for one virtio-mmio slot.
#[derive(Default)]
pub struct VirtioMmio {
    status: u32,
    feat_sel: u32,
    drv_feat_sel: u32,
    drv_feat_lo: u32,
    drv_feat_hi: u32,
    queue_sel: usize,
    queues: [QueueCfg; MAX_QUEUES],
    /// Status bits set and not acknowledged (aarch64, where this Cell serves
    /// InterruptStatus). On x86 the kernel keeps the guest-visible status:
    /// these are the bits set since they were last handed to it
    /// ([`Self::take_signal`]).
    pub intr_status: u32,
    /// x86: the device was reset and the kernel has not been told.
    reset_unsignalled: bool,
}

impl VirtioMmio {
    pub fn mmio_read(&self, offset: u64, dev: &dyn VirtioDevice) -> u64 {
        let q = selected_queue(self.queue_sel, dev);
        match offset {
            0x000 => 0x7472_6976, // Magic "virt"
            0x004 => 2,           // Version=2 (modern)
            0x008 => dev.device_id() as u64,
            0x00c => 0xFFFF_FFFF, // VendorID
            0x010 => {
                if self.feat_sel == 0 {
                    dev.device_features_lo() as u64
                } else {
                    dev.device_features_hi() as u64
                }
            }
            0x034 if q < MAX_QUEUES => QUEUE_SIZE_MAX as u64, // QueueNumMax
            0x038 if q < MAX_QUEUES => self.queues[q].num as u64,
            0x044 if q < MAX_QUEUES && self.queues[q].ready => 1,
            0x060 => self.intr_status as u64,
            // SHMLenLow/High: all-ones means "no such shared memory region".
            // Answering 0 made Linux's virtio-gpu reserve a zero-length host
            // region at address 0 and fail its probe with -EBUSY.
            0x0b0 | 0x0b4 => 0xFFFF_FFFF,
            0x070 => self.status as u64,
            // Config space is addressed in **bytes**: the guest reads a `u8` field,
            // or the 6-byte virtio-net MAC (which `memcpy_fromio` copies one byte
            // per access), with an MMIO access at `0x100 + byte_offset`, while a
            // device answers one 32-bit word per *aligned* offset. Shifting the
            // containing word down puts the requested byte in the low bits, which
            // is where a sub-word load reads it (a 4-byte access still sees the
            // whole aligned word). Answering only offsets 0 and 4 made every other
            // byte zero — the ARM guest's `eth0` came up as `52:00:00:00:BB:00`
            // instead of the advertised `52:54:00:AA:BB:CC`, and the L2 bridge then
            // routed its replies to an address the guest never used. x86's dispatch
            // has had the equivalent `size == 1` shift.
            o if o >= 0x100 => {
                let off = o - 0x100;
                (dev.config_read((off & !3) as usize) as u64) >> ((off & 3) * 8)
            }
            _ => 0,
        }
    }

    pub fn mmio_write(
        &mut self,
        offset: u64,
        val: u32,
        dev: &mut dyn VirtioDevice,
        vm_id: usize,
        vcpu_id: usize,
    ) {
        let q = selected_queue(self.queue_sel, dev);
        match offset {
            0x014 => self.feat_sel = val,
            0x020 => {
                if self.drv_feat_sel == 0 {
                    self.drv_feat_lo = val;
                } else {
                    self.drv_feat_hi = val;
                }
            }
            0x024 => self.drv_feat_sel = val,
            0x030 => {
                self.queue_sel = val as usize;
                if selected_queue(self.queue_sel, dev) == INVALID_QUEUE {
                    println("[hv-virtio-host] reject queue-select");
                }
            }
            0x038 if q < MAX_QUEUES => {
                let queue = &mut self.queues[q];
                queue.ready = false;
                queue.num = {
                    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                    let ok = crate::virtqueue_guard::valid_queue_size(val as usize);
                    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
                    let ok = val > 0 && val <= QUEUE_SIZE_MAX as u32;
                    if ok {
                        val as u16
                    } else {
                        0
                    }
                };
            }
            0x044 => {
                if q < MAX_QUEUES && val == 0 {
                    self.queues[q].ready = false;
                } else if q < MAX_QUEUES && val == 1 && self.queues[q].is_valid() {
                    self.queues[q].ready = true;
                } else {
                    if q < MAX_QUEUES {
                        self.queues[q].ready = false;
                    }
                    println("[hv-virtio-host] reject queue-ready");
                }
            }
            0x050 => {
                let nq = val as usize;
                if self.status & STATUS_DRIVER_OK == 0
                    || self.status & (STATUS_NEEDS_RESET | STATUS_FAILED) != 0
                {
                    println("[hv-virtio-host] reject queue-notify-before-driver-ok");
                    return;
                }
                if nq >= dev.num_queues().min(MAX_QUEUES)
                    || !self.queues[nq].ready
                    || !self.queues[nq].is_valid()
                {
                    println("[hv-virtio-host] reject queue-notify-invalid");
                    return;
                }
                let qcfg = self.queues[nq];
                let notified = dev.notify(nq, &qcfg, vm_id, vcpu_id);
                if notified {
                    self.signal_used();
                }
            }
            #[cfg(feature = "hostile-backend-recovery")]
            0x0fc => dev.hostile_backend_fault(val),
            0x064 => {
                // InterruptACK (aarch64; on x86 the kernel serves it).
                self.intr_status &= !val;
            }
            0x070 => {
                if val == 0 {
                    dev.reset();
                    *self = VirtioMmio::default();
                    self.reset_unsignalled = true;
                    println("[hv-virtio-host] reset");
                }
                if self.status & (STATUS_NEEDS_RESET | STATUS_FAILED) != 0 {
                    return;
                }
                if val & 0x8 != 0 && self.drv_feat_hi & VIRTIO_F_VERSION_1_HI == 0 {
                    // Guest did not negotiate VERSION_1; signal NEEDS_RESET.
                    self.status |= STATUS_NEEDS_RESET;
                    return;
                }
                self.status = val;
                if val & STATUS_FAILED != 0 {
                    self.status |= STATUS_NEEDS_RESET;
                }
            }
            0x080 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_lo(&mut self.queues[q].desc_gpa, val);
            }
            0x084 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_hi(&mut self.queues[q].desc_gpa, val);
            }
            0x090 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_lo(&mut self.queues[q].avail_gpa, val);
            }
            0x094 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_hi(&mut self.queues[q].avail_gpa, val);
            }
            0x0a0 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_lo(&mut self.queues[q].used_gpa, val);
            }
            0x0a4 if q < MAX_QUEUES => {
                self.queues[q].ready = false;
                set_hi(&mut self.queues[q].used_gpa, val);
            }
            o if o >= 0x100 => dev.config_write((o - 0x100) as usize, val),
            _ => {}
        }
    }

    /// Return a copy of the queue configuration for queue `q`.
    pub fn queue_cfg(&self, q: usize) -> QueueCfg {
        if q < MAX_QUEUES {
            self.queues[q]
        } else {
            QueueCfg::default()
        }
    }
    /// Mark a used-buffer completion pending until the guest ACKs ISR bit 0.
    pub fn signal_used(&mut self) {
        self.intr_status |= 1;
    }

    /// Mark a device-configuration change pending until the guest ACKs ISR bit 1.
    pub fn signal_config_change(&mut self) {
        self.intr_status |= 2;
    }

    #[cfg(test)]
    pub fn interrupt_pending(&self) -> bool {
        self.intr_status != 0
    }

    /// x86: what the kernel, which serves the guest's InterruptStatus and
    /// InterruptACK, has not been told yet: whether the device was reset, and
    /// the status bits set since the last call. Both are taken.
    #[cfg(any(target_arch = "x86_64", test))]
    pub fn take_signal(&mut self) -> (bool, u32) {
        (
            core::mem::take(&mut self.reset_unsignalled),
            core::mem::take(&mut self.intr_status),
        )
    }
}

/// The selected queue if `dev` has it, else [`INVALID_QUEUE`], which every
/// queue register refuses: a device with fewer queues than the transport
/// keeps answering `QueueNumMax` 0 for the rest.
fn selected_queue(queue_sel: usize, dev: &dyn VirtioDevice) -> usize {
    if queue_sel < dev.num_queues().min(MAX_QUEUES) {
        queue_sel
    } else {
        INVALID_QUEUE
    }
}

#[inline]
fn set_lo(v: &mut u64, lo: u32) {
    *v = (*v & 0xFFFF_FFFF_0000_0000) | lo as u64;
}
#[inline]
fn set_hi(v: &mut u64, hi: u32) {
    *v = (*v & 0x0000_0000_FFFF_FFFF) | ((hi as u64) << 32);
}

#[path = "virtio-mmio-address.rs"]
mod address;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub use address::{owns, slot_and_offset};

#[cfg(test)]
#[path = "virtio-mmio-tests.rs"]
mod tests;
