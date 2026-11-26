//! Multi-sector reads through a per-device read Grant (`OP_READ_GRANT`).
//!
//! The VFS owns one 64 KiB Grant per device and shares it, write-only, with the
//! device's current provider; one request moves up to `MAX_GRANT_SECTORS` into
//! it, and the VFS copies them out only after a `Completed` reply.

use alloc::format;
use types::block_wire::{
    BlockOutcome, ReadGrantRequest, GRANT_BYTES, MAX_GRANT_SECTORS, SECTOR_SIZE,
};

use super::router::{Exchange, Router, Target};
use super::{BlockSys, DeviceRef};

/// A device's read Grant and the provider tid it is shared with.
#[derive(Clone, Copy, Debug)]
pub struct ReadGrant {
    id: usize,
    shared_with: Option<usize>,
}

impl Router {
    /// Read `buf.len() / 512` whole sectors starting at `lba`: one
    /// `OP_READ_GRANT` per [`MAX_GRANT_SECTORS`] for a routed device.
    pub fn read_sectors(
        &mut self,
        sys: &mut impl BlockSys,
        dev: DeviceRef,
        lba: u64,
        buf: &mut [u8],
    ) -> bool {
        if !buf.len().is_multiple_of(SECTOR_SIZE) {
            return false;
        }
        buf.chunks_mut(GRANT_BYTES).enumerate().all(|(k, chunk)| {
            let first = lba + (k * usize::from(MAX_GRANT_SECTORS)) as u64;
            match self.target(sys, dev) {
                Target::Refused => false,
                Target::Provider(i, tid) => self.read_grant(sys, i, tid, first, chunk),
                Target::Kernel => chunk
                    .as_chunks_mut::<SECTOR_SIZE>()
                    .0
                    .iter_mut()
                    .enumerate()
                    .all(|(n, sector)| sys.kernel_read(first + n as u64, sector)),
            }
        })
    }

    /// One `OP_READ_GRANT` to device `i`'s provider `tid`; the sectors are
    /// copied out of the Grant only when it completed.
    fn read_grant(
        &mut self,
        sys: &mut impl BlockSys,
        i: usize,
        tid: usize,
        lba: u64,
        buf: &mut [u8],
    ) -> bool {
        let Some(grant) = self.grant_for(sys, i, tid) else {
            return false;
        };
        let request = ReadGrantRequest {
            sector: lba,
            count: (buf.len() / SECTOR_SIZE) as u16,
            grant: grant as u64,
        };
        let mut reply = [0u8; 1];
        match self.exchange(sys, i, tid, &request.encode(), &mut reply) {
            Exchange::Replied(1) if BlockOutcome::from_byte(reply[0]).is_completed() => {
                sys.grant_read(grant, buf)
            }
            // A provider still alive past its bound may yet finish this read and
            // write the Grant while it serves a later request's data. Retire the
            // Grant: kept allocated (freeing it would hand memory the provider
            // may still write to the allocator), and a fresh one takes its place.
            Exchange::Stalled { dispatched: true } => {
                let device = self.device_mut(i);
                device.read_grant = None;
                sys.log(&format!(
                    "[blk-router] {}: read Grant {grant:#x} retired after an unanswered read",
                    device.name
                ));
                false
            }
            _ => false,
        }
    }

    /// Device `i`'s read Grant, allocated on first use and shared with `tid`
    /// whenever the provider changed since it was last shared.
    fn grant_for(&mut self, sys: &mut impl BlockSys, i: usize, tid: usize) -> Option<usize> {
        let device = self.device_mut(i);
        let mut grant = match device.read_grant {
            Some(grant) => grant,
            None => {
                let Some(id) = sys.grant_alloc(GRANT_BYTES) else {
                    sys.log(&format!(
                        "[blk-router] {}: read Grant allocation failed",
                        device.name
                    ));
                    return None;
                };
                ReadGrant {
                    id,
                    shared_with: None,
                }
            }
        };
        if grant.shared_with != Some(tid) {
            if !sys.grant_share(grant.id, tid) {
                sys.log(&format!(
                    "[blk-router] {}: read Grant share with tid={tid} refused",
                    device.name
                ));
                device.read_grant = Some(grant);
                return None;
            }
            grant.shared_with = Some(tid);
        }
        device.read_grant = Some(grant);
        Some(grant.id)
    }
}
