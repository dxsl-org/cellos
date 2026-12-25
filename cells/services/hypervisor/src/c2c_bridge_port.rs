// SPDX-License-Identifier: Apache-2.0
//! VirtIO-MMIO Slot 7 (`0xd000_0e00`, `C2C_BRIDGE_SLOT = 7`) `virtio-console`
//! (`DeviceID = 3`) port for the dev-only Tier-3 Linux guest C2C bridge.
//!
//! Enforces a static 16-frame RX reservation ring (`<= 64 KiB` bounded memory)
//! reserved **before** `PendingCall::submit`, plus 8 tiny 48-byte refusal slots
//! so a hostile guest that never drains `receiveq` cannot starve VMM's 64-slot
//! kernel operation table and still receives `ReplyRefused` (`Busy`) responses.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use ostd::io::println;
use wire::c2c_guest_bridge::{C2cbFrame, C2cbStreamDecoder, C2CB_HEADER_LEN, C2CB_MAX_FRAME_LEN};

use crate::virtio_mmio::{QueueCfg, VirtioDevice};
use crate::virtqueue::read_descriptor_chain;
use crate::virtqueue_guard::{avail_entry_gpa, checked_gpa, pending_count, used_entry_gpa};

/// VirtIO-MMIO slot 7 (`0xd000_0000 + 7 * 0x200 = 0xd000_0e00`), sharing `DISPLAY_IRQ = 3`.
pub const C2C_BRIDGE_SLOT: u8 = 7;
/// Hard ceiling on simultaneously reserved/queued async RX reply frames (`16 * 3748 B < 60 KiB`).
pub const MAX_BRIDGE_RX_SLOTS: usize = 16;
/// Bounded queue of decoded inbound `C2CB` frames awaiting BSP gate dispatch.
pub const MAX_INBOUND_QUEUE: usize = 32;
/// Small dedicated refusal queue (36-byte headers only) when all 16 async RX slots are full.
const MAX_IMMEDIATE_REFUSALS: usize = 8;
/// Cap bytes read from a single guest TX notify chain.
const MAX_TX_NOTIFY_BYTES: usize = 32 * 1024;
const TX_READ_SLICE: usize = 2048;

enum RxSlot {
    Free,
    Reserved { token: u64 },
    Ready { bytes: Vec<u8> },
}

/// VirtIO-console device model (`DeviceID = 3`) backing Slot 7.
pub struct C2cBridgeDevice {
    last_avail_rx: u16,
    last_avail_tx: u16,
    used_rx: u16,
    used_tx: u16,
    decoder: C2cbStreamDecoder,
    inbound: VecDeque<C2cbFrame>,
    rx_slots: [RxSlot; MAX_BRIDGE_RX_SLOTS],
    ready_order: VecDeque<usize>,
    refusal_queue: VecDeque<[u8; C2CB_HEADER_LEN]>,
    active_out: Vec<u8>,
    active_sent: usize,
    next_reservation_token: u64,
    reset_triggered: bool,
    tx_backlogged: bool,
    bad_frame_logs: u8,
}

impl Default for C2cBridgeDevice {
    fn default() -> Self {
        Self::new()
    }
}

impl C2cBridgeDevice {
    pub fn new() -> Self {
        Self {
            last_avail_rx: 0,
            last_avail_tx: 0,
            used_rx: 0,
            used_tx: 0,
            decoder: C2cbStreamDecoder::new(),
            inbound: VecDeque::with_capacity(MAX_INBOUND_QUEUE),
            rx_slots: core::array::from_fn(|_| RxSlot::Free),
            ready_order: VecDeque::with_capacity(MAX_BRIDGE_RX_SLOTS),
            refusal_queue: VecDeque::with_capacity(MAX_IMMEDIATE_REFUSALS),
            active_out: Vec::new(),
            active_sent: 0,
            next_reservation_token: 1,
            reset_triggered: false,
            tx_backlogged: false,
            bad_frame_logs: 0,
        }
    }

    /// Take whether the guest wrote `Status = 0` (reset) since the last BSP check.
    pub fn take_reset_triggered(&mut self) -> bool {
        core::mem::take(&mut self.reset_triggered)
    }

    /// Drain up to `max_count` decoded inbound `C2CB` frames for BSP gate processing.
    pub fn drain_inbound(&mut self, max_count: usize) -> Vec<C2cbFrame> {
        let take = max_count.min(self.inbound.len());
        let mut out = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(f) = self.inbound.pop_front() {
                out.push(f);
            }
        }
        out
    }

    pub fn has_pending_work(&self) -> bool {
        self.reset_triggered
            || self.tx_backlogged
            || !self.inbound.is_empty()
            || self.active_sent < self.active_out.len()
            || !self.ready_order.is_empty()
            || !self.refusal_queue.is_empty()
    }

    pub fn is_tx_backlogged(&self) -> bool {
        self.tx_backlogged
    }

    /// Reserve one static RX frame slot **before** submitting an async `PendingCall`.
    /// Returns `None` if all 16 slots are reserved or queued waiting for guest `receiveq`.
    pub fn try_reserve_rx(&mut self) -> Option<u64> {
        let free_idx = self
            .rx_slots
            .iter()
            .position(|s| matches!(s, RxSlot::Free))?;
        let token = self.next_reservation_token;
        self.next_reservation_token = self.next_reservation_token.wrapping_add(1).max(1);
        self.rx_slots[free_idx] = RxSlot::Reserved { token };
        Some(token)
    }

    /// Release an unused RX reservation (e.g. `Oneway` ack or failed `submit_raw_bound`).
    pub fn cancel_reservation(&mut self, token: u64) {
        for slot in &mut self.rx_slots {
            if matches!(slot, RxSlot::Reserved { token: t } if *t == token) {
                *slot = RxSlot::Free;
                return;
            }
        }
    }

    /// Commit an encoded `C2CB` reply frame into its pre-reserved RX slot.
    pub fn commit_reserved_rx(&mut self, token: u64, encoded_frame: Vec<u8>) -> bool {
        if encoded_frame.is_empty() || encoded_frame.len() > C2CB_MAX_FRAME_LEN {
            self.cancel_reservation(token);
            return false;
        }
        for (idx, slot) in self.rx_slots.iter_mut().enumerate() {
            if matches!(slot, RxSlot::Reserved { token: t } if *t == token) {
                *slot = RxSlot::Ready {
                    bytes: encoded_frame,
                };
                self.ready_order.push_back(idx);
                return true;
            }
        }
        false
    }

    /// Queue a 36-byte header-only `ReplyRefused` / `ReplyUncertain` without consuming
    /// one of the 16 async `PendingCall` slots (or using a free RX slot when available).
    pub fn queue_immediate_header(&mut self, frame: &C2cbFrame) {
        let Ok(bytes) = frame.encode() else {
            return;
        };
        if bytes.len() == C2CB_HEADER_LEN && self.refusal_queue.len() < MAX_IMMEDIATE_REFUSALS {
            let mut hdr = [0u8; C2CB_HEADER_LEN];
            hdr.copy_from_slice(&bytes);
            self.refusal_queue.push_back(hdr);
        } else if let Some(tok) = self.try_reserve_rx() {
            let _ = self.commit_reserved_rx(tok, bytes);
        }
    }

    /// Feed raw guest TX bytes into the `C2CB` stream decoder (used by `QueueNotify(1)` and tests).
    pub fn ingest_tx_bytes(&mut self, bytes: &[u8]) {
        if let Err(err) = self.decoder.push_bytes(bytes) {
            if self.bad_frame_logs < 8 {
                self.bad_frame_logs += 1;
                println(&alloc::format!(
                    "[hv-c2c] drop oversized guest stream: {err:?}"
                ));
            }
            return;
        }
        let mut err_steps = 0usize;
        loop {
            match self.decoder.pop_frame() {
                Ok(Some(frame)) => {
                    if self.inbound.len() < MAX_INBOUND_QUEUE {
                        self.inbound.push_back(frame);
                    } else if let Ok(refused) = C2cbFrame::new(
                        wire::c2c_guest_bridge::C2cbKind::ReplyRefused,
                        0,
                        frame.header.request_id,
                        frame.header.service_id,
                        frame.header.export_id,
                        0,
                        0,
                        Vec::new(),
                    ) {
                        self.queue_immediate_header(&refused);
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    if self.bad_frame_logs < 8 {
                        self.bad_frame_logs += 1;
                        println(&alloc::format!(
                            "[hv-c2c] resync after invalid C2CB guest frame: {err:?}"
                        ));
                    }
                    err_steps += 1;
                    if err_steps >= 16 {
                        break;
                    }
                }
            }
        }
    }

    fn load_next_active_out(&mut self) -> bool {
        if self.active_sent < self.active_out.len() {
            return true;
        }
        self.active_out.clear();
        self.active_sent = 0;

        if let Some(hdr) = self.refusal_queue.pop_front() {
            self.active_out.extend_from_slice(&hdr);
            return true;
        }
        while let Some(idx) = self.ready_order.pop_front() {
            if let RxSlot::Ready { bytes } =
                core::mem::replace(&mut self.rx_slots[idx], RxSlot::Free)
            {
                self.active_out = bytes;
                return true;
            }
        }
        false
    }

    /// Publish queued `C2CB` reply frames into the guest's `receiveq` (queue 0).
    pub fn flush_rx(&mut self, qcfg: &QueueCfg, vm_id: usize) -> bool {
        if !qcfg.ready || !qcfg.is_valid() || !self.load_next_active_out() {
            return false;
        }
        let q_size = usize::from(qcfg.num);
        let (Some(avail_idx_gpa), Some(used_idx_gpa)) = (
            checked_gpa(qcfg.avail_gpa, 2, 2),
            checked_gpa(qcfg.used_gpa, 2, 2),
        ) else {
            return false;
        };
        let mut b2 = [0u8; 2];
        if crate::vmm::read_guest_memory(vm_id, avail_idx_gpa, &mut b2) != 2 {
            return false;
        }
        let avail_idx = u16::from_le_bytes(b2);
        if pending_count(q_size, self.last_avail_rx, avail_idx).is_none() {
            return false;
        }

        let mut published = false;
        while self.last_avail_rx != avail_idx && self.load_next_active_out() {
            let Some(ring_gpa) = avail_entry_gpa(qcfg.avail_gpa, self.last_avail_rx, q_size) else {
                break;
            };
            if crate::vmm::read_guest_memory(vm_id, ring_gpa, &mut b2) != 2 {
                break;
            }
            let head = u16::from_le_bytes(b2);
            self.last_avail_rx = self.last_avail_rx.wrapping_add(1);

            let written = read_descriptor_chain(vm_id, qcfg, usize::from(head)).map_or(0, |bufs| {
                let mut total_written = 0usize;
                for buf in bufs.iter().filter(|b| b.writable) {
                    total_written += self.write_into_guest(vm_id, buf.gpa, buf.len as usize);
                }
                total_written
            });

            let Some(elem_gpa) = used_entry_gpa(qcfg.used_gpa, self.used_rx, q_size) else {
                break;
            };
            let mut elem = [0u8; 8];
            elem[0..4].copy_from_slice(&u32::from(head).to_le_bytes());
            elem[4..8].copy_from_slice(&(written as u32).to_le_bytes());
            if crate::vmm::write_guest_memory(vm_id, elem_gpa, &elem) != 8 {
                break;
            }
            let next_used = self.used_rx.wrapping_add(1);
            if crate::vmm::write_guest_memory(vm_id, used_idx_gpa, &next_used.to_le_bytes()) != 2 {
                break;
            }
            self.used_rx = next_used;
            published = true;
        }
        published
    }

    fn write_into_guest(&mut self, vm_id: usize, gpa: u64, cap: usize) -> usize {
        if !self.load_next_active_out() || cap == 0 {
            return 0;
        }
        let mut copied = 0usize;
        while copied < cap && self.load_next_active_out() {
            let rem = &self.active_out[self.active_sent..];
            let n = rem.len().min(cap - copied);
            if n == 0 || crate::vmm::write_guest_memory(vm_id, gpa + copied as u64, &rem[..n]) != n
            {
                break;
            }
            self.active_sent += n;
            copied += n;
        }
        copied
    }
    /// Drain available guest TX descriptor chains up to `MAX_TX_NOTIFY_BYTES`
    /// without silently dropping overflow chains: any remaining chains stay in
    /// the avail ring (`tx_backlogged = true`) for the next BSP poll pass.
    pub fn drain_tx(&mut self, qcfg: &QueueCfg, vm_id: usize) -> bool {
        if !qcfg.ready || !qcfg.is_valid() {
            self.tx_backlogged = false;
            return false;
        }
        let q_size = usize::from(qcfg.num);
        let (Some(avail_idx_gpa), Some(used_idx_gpa)) = (
            checked_gpa(qcfg.avail_gpa, 2, 2),
            checked_gpa(qcfg.used_gpa, 2, 2),
        ) else {
            self.tx_backlogged = false;
            return false;
        };
        let mut b2 = [0u8; 2];
        if crate::vmm::read_guest_memory(vm_id, avail_idx_gpa, &mut b2) != 2 {
            return false;
        }
        let avail_idx = u16::from_le_bytes(b2);
        if pending_count(q_size, self.last_avail_tx, avail_idx).is_none() {
            self.tx_backlogged = false;
            return false;
        }

        let mut published = 0usize;
        let mut batch_bytes = 0usize;
        let mut scratch = [0u8; TX_READ_SLICE];
        while self.last_avail_tx != avail_idx && self.inbound.len() < MAX_INBOUND_QUEUE {
            let Some(ring_gpa) = avail_entry_gpa(qcfg.avail_gpa, self.last_avail_tx, q_size) else {
                break;
            };
            if crate::vmm::read_guest_memory(vm_id, ring_gpa, &mut b2) != 2 {
                break;
            }
            let head = u16::from_le_bytes(b2);
            let chain_opt = read_descriptor_chain(vm_id, qcfg, usize::from(head));
            let chain_readable: usize = chain_opt
                .as_ref()
                .map(|bufs| {
                    bufs.iter()
                        .filter(|b| !b.writable)
                        .map(|b| b.len as usize)
                        .fold(0usize, usize::saturating_add)
                })
                .unwrap_or(0);

            // Reject any single descriptor chain exceeding `MAX_TX_NOTIFY_BYTES` (32 KiB) so a
            // hostile root guest cannot stall `Mutex<Machine>` with a multi-MiB TX chain.
            if chain_readable > MAX_TX_NOTIFY_BYTES {
                self.last_avail_tx = self.last_avail_tx.wrapping_add(1);
                self.decoder.reset();
                if self.bad_frame_logs < 8 {
                    self.bad_frame_logs += 1;
                    ostd::io::println("[hv-c2c] drop oversized VirtIO TX chain");
                }
                let Some(elem_gpa) = used_entry_gpa(qcfg.used_gpa, self.used_tx, q_size) else {
                    break;
                };
                let mut elem = [0u8; 8];
                elem[0..4].copy_from_slice(&u32::from(head).to_le_bytes());
                elem[4..8].copy_from_slice(&0u32.to_le_bytes());
                if crate::vmm::write_guest_memory(vm_id, elem_gpa, &elem) != 8 {
                    break;
                }
                let next_used = self.used_tx.wrapping_add(1);
                if crate::vmm::write_guest_memory(vm_id, used_idx_gpa, &next_used.to_le_bytes())
                    != 2
                {
                    break;
                }
                self.used_tx = next_used;
                published += 1;
                continue;
            }

            // Leave subsequent chains in the avail ring instead of silently truncating
            // once this batch reaches `MAX_TX_NOTIFY_BYTES`.
            if batch_bytes > 0 && batch_bytes.saturating_add(chain_readable) > MAX_TX_NOTIFY_BYTES {
                break;
            }

            self.last_avail_tx = self.last_avail_tx.wrapping_add(1);
            let mut chain_total = 0u32;
            if let Some(bufs) = chain_opt {
                for buf in bufs {
                    if buf.writable {
                        continue;
                    }
                    let mut off = 0usize;
                    let total_len = buf.len as usize;
                    while off < total_len {
                        let take = (total_len - off).min(TX_READ_SLICE);
                        if crate::vmm::read_guest_memory(
                            vm_id,
                            buf.gpa + off as u64,
                            &mut scratch[..take],
                        ) != take
                        {
                            break;
                        }
                        self.ingest_tx_bytes(&scratch[..take]);
                        off += take;
                        batch_bytes = batch_bytes.saturating_add(take);
                    }
                    chain_total = chain_total.saturating_add(off as u32);
                }
            }

            let Some(elem_gpa) = used_entry_gpa(qcfg.used_gpa, self.used_tx, q_size) else {
                break;
            };
            let mut elem = [0u8; 8];
            elem[0..4].copy_from_slice(&u32::from(head).to_le_bytes());
            elem[4..8].copy_from_slice(&chain_total.to_le_bytes());
            if crate::vmm::write_guest_memory(vm_id, elem_gpa, &elem) != 8 {
                break;
            }
            let next_used = self.used_tx.wrapping_add(1);
            if crate::vmm::write_guest_memory(vm_id, used_idx_gpa, &next_used.to_le_bytes()) != 2 {
                break;
            }
            self.used_tx = next_used;
            published += 1;
            if batch_bytes >= MAX_TX_NOTIFY_BYTES {
                break;
            }
        }
        self.tx_backlogged = self.last_avail_tx != avail_idx;
        published > 0
    }
}

impl VirtioDevice for C2cBridgeDevice {
    fn device_id(&self) -> u32 {
        3 // VIRTIO_ID_CONSOLE
    }

    fn notify(&mut self, q: usize, qcfg: &QueueCfg, vm_id: usize, _vcpu_id: usize) -> bool {
        match q {
            0 => self.flush_rx(qcfg, vm_id),
            1 => self.drain_tx(qcfg, vm_id),
            _ => false,
        }
    }

    fn reset(&mut self) {
        self.last_avail_rx = 0;
        self.last_avail_tx = 0;
        self.used_rx = 0;
        self.used_tx = 0;
        self.decoder.reset();
        self.inbound.clear();
        for slot in &mut self.rx_slots {
            *slot = RxSlot::Free;
        }
        self.ready_order.clear();
        self.refusal_queue.clear();
        self.active_out.clear();
        self.active_sent = 0;
        self.tx_backlogged = false;
        self.reset_triggered = true;
    }
}
