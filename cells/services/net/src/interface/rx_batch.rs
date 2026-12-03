//! Draining the NIC driver with `OP_RX_BATCH`: every ready frame per command.
//!
//! One `OP_RX` per frame made each received frame cost a driver round trip;
//! under nested virtualization that bounded a guest's download at a few MiB/s.
//! A batch lands as `wire::l2_batch` records in a Grant this service owns and
//! shares, write-only, with the driver.

extern crate alloc;

use alloc::vec::Vec;
use wire::l2_batch;
use wire::proto::nic::{
    NicStatus, OP_RX_BATCH, RX_BATCH_GRANT_BYTES, RX_BATCH_REPLY_LEN, RX_BATCH_REQUEST_LEN,
};

use super::VirtioNetDevice;

/// Batches per turn at most; each after the first only when the last was full.
const BATCHES_PER_TURN: usize = 4;
/// `GrantShare` permission: the driver only writes the Grant.
const WRITE_ONLY: u8 = 1;

/// The Grant batches land in and what this service knows of the driver.
#[derive(Default)]
pub(super) struct RxBatch {
    /// `(grant, tid it is shared with)`, once allocated.
    grant: Option<(usize, usize)>,
    /// A driver tid that answered without the op; it is drained with `OP_RX`.
    unsupported: usize,
    /// A driver tid that has served a batch, so its `Failed` is a failure and
    /// not a missing op.
    served: usize,
    /// Where the records are read back to.
    records: Vec<u8>,
}

impl VirtioNetDevice {
    /// Drain driver `tid` with `OP_RX_BATCH`, routing every frame. `None`
    /// when this driver has no batch op (or no Grant can be had): the caller
    /// drains it with `OP_RX`. `Some(frames)` otherwise, failures included.
    pub(super) fn pump_rx_batch(&mut self, tid: usize) -> Option<usize> {
        if self.rx_batch.unsupported == tid {
            return None;
        }
        let grant = self.rx_batch_grant(tid)?;
        let mut request = [0u8; RX_BATCH_REQUEST_LEN];
        request[0] = OP_RX_BATCH;
        request[1..].copy_from_slice(&(grant as u64).to_le_bytes());
        let mut received = 0usize;
        for _ in 0..BATCHES_PER_TURN {
            let mut reply = [0u8; RX_BATCH_REPLY_LEN];
            match Self::command_outcome(tid, &request, &mut reply) {
                Ok(_) => {}
                // A late reply may still come, and the driver may still write
                // the Grant: never share it again. It stays allocated, so no
                // late write lands in memory anyone else holds.
                Err(true) => {
                    self.rx_batch.grant = None;
                    break;
                }
                Err(false) => break,
            }
            if reply[0] != NicStatus::Ok as u8 {
                if self.rx_batch.served != tid {
                    self.rx_batch.unsupported = tid;
                    return None;
                }
                break;
            }
            self.rx_batch.served = tid;
            let count = u16::from_le_bytes([reply[1], reply[2]]);
            let bytes = u32::from_le_bytes([reply[3], reply[4], reply[5], reply[6]]) as usize;
            if count == 0 || bytes > RX_BATCH_GRANT_BYTES {
                break;
            }
            let mut records = core::mem::take(&mut self.rx_batch.records);
            records.resize(bytes, 0);
            if ostd::syscall::sys_grant_copy_to_slice(grant, &mut records) == Some(bytes) {
                for frame in l2_batch::frames(&records) {
                    self.route_rx(frame);
                    received += 1;
                }
            }
            self.rx_batch.records = records;
            // Only a full batch can have left frames on the device.
            if bytes + l2_batch::record_len(l2_batch::MAX_FRAME) <= RX_BATCH_GRANT_BYTES {
                break;
            }
        }
        Some(received)
    }

    /// The batch Grant, allocated on first use and shared with `tid` whenever
    /// the driver changed since it was last shared.
    fn rx_batch_grant(&mut self, tid: usize) -> Option<usize> {
        if self.rx_batch.grant.is_none() {
            let id = ostd::syscall::sys_grant_alloc(RX_BATCH_GRANT_BYTES)?;
            self.rx_batch.grant = Some((id, 0));
        }
        let (id, shared_with) = self.rx_batch.grant.as_mut()?;
        if *shared_with != tid {
            if !ostd::syscall::sys_grant_share(*id, tid, WRITE_ONLY) {
                return None;
            }
            *shared_with = tid;
        }
        Some(*id)
    }
}
