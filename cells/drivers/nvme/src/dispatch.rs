//! IPC request dispatcher — translates `DrvRequest` messages into NVMe I/O.
//!
//! Wire format: `types::block_wire`, shared with the AHCI/virtio-blk cells.

use crate::bounce::BounceBuffer;
use crate::controller::{IoFailure, NvmeController};
use types::block_wire::{self, BlockOutcome, ReadGrantRequest, SECTOR_SIZE};

pub const REPLY_SIZE: usize = block_wire::REPLY_SIZE;

#[derive(Debug, PartialEq, Eq)]
pub enum DrvOp {
    Read,
    Write,
    Flush,
}

fn parse_op(data: &[u8]) -> Option<(DrvOp, u64)> {
    if data.len() < 2 {
        return None;
    }
    let op = match u16::from_le_bytes([data[0], data[1]]) {
        block_wire::OP_READ => DrvOp::Read,
        block_wire::OP_WRITE => DrvOp::Write,
        block_wire::OP_FLUSH => return Some((DrvOp::Flush, 0)),
        _ => return None,
    };
    if data.len() < 10 {
        return None;
    }
    let sector = u64::from_le_bytes(data[2..10].try_into().ok()?);
    Some((op, sector))
}

fn status(out: &mut [u8; REPLY_SIZE], outcome: BlockOutcome) -> usize {
    out[0] = outcome.to_byte();
    1
}

/// An issued command that failed: its outcome is unknown, and a timed-out one
/// still owns its buffer page, so that page is quarantined before any reuse.
fn failed(bounce: &mut BounceBuffer, failure: IoFailure, out: &mut [u8; REPLY_SIZE]) -> usize {
    if failure == IoFailure::TimedOut {
        bounce.quarantine();
    }
    status(out, BlockOutcome::Indeterminate)
}

/// `OP_READ_GRANT`: NVMe reads into the bulk buffer, each as long as MDTS allows
/// (the whole run when the device takes 64 KiB), gathered and copied into the
/// VFS's Grant once every piece completed.
fn read_grant(
    ctrl: &mut NvmeController,
    bulk: &mut BounceBuffer,
    request: &ReadGrantRequest,
    vfs_tid: usize,
) -> BlockOutcome {
    let in_range = request
        .sector
        .checked_add(u64::from(request.count))
        .is_some_and(|end| end <= ctrl.n_sectors);
    if !in_range {
        let _ = ostd::io::print_fmt(format_args!(
            "[nvme] out-of-range run: sector={} count={} namespace_sectors={}\n",
            request.sector, request.count, ctrl.n_sectors
        ));
        return BlockOutcome::NotIssued;
    }
    let sectors = ctrl.n_sectors;
    let piece_sectors = ctrl
        .max_blocks
        .min(usize::from(block_wire::MAX_GRANT_SECTORS)) as u16;
    let mut staging = alloc::vec![0u8; request.byte_len()];
    block_wire::serve_read_grant(
        request,
        sectors,
        piece_sectors,
        &mut staging,
        |lba, piece| {
            let (Some(buf), Some(prps)) = (bulk.page(), bulk.prps(piece.len())) else {
                return Err(BlockOutcome::NotIssued);
            };
            let data = buf.inner().virt();
            if let Err(failure) = ctrl.read_blocks(lba, (piece.len() / SECTOR_SIZE) as u16, prps) {
                // A timed-out command still owns its buffer: quarantine it.
                if failure == IoFailure::TimedOut {
                    bulk.quarantine();
                }
                return Err(BlockOutcome::Indeterminate);
            }
            // SAFETY: the read completed, so the bulk buffer's data pages hold
            // `piece.len()` stable bytes from their start (`prps` refused a piece
            // longer than those pages).
            unsafe {
                core::ptr::copy_nonoverlapping(data as *const u8, piece.as_mut_ptr(), piece.len());
            }
            Ok(())
        },
        |run| {
            ostd::syscall::sys_grant_copy_from_slice_owned_by(request.grant as usize, vfs_tid, run)
        },
    )
}

/// Handle one incoming IPC message from the VFS (`vfs_tid`, already checked).
/// Writes the reply into `out` and returns the number of bytes to send back:
/// the outcome byte plus the sector of a completed `OP_READ`, else 1.
pub fn handle(
    ctrl: &mut NvmeController,
    bounce: &mut BounceBuffer,
    bulk: &mut BounceBuffer,
    vfs_tid: usize,
    data: &[u8],
    out: &mut [u8; REPLY_SIZE],
) -> usize {
    if let Some(request) = ReadGrantRequest::decode(data) {
        return status(out, read_grant(ctrl, bulk, &request, vfs_tid));
    }
    let Some((op, sector)) = parse_op(data) else {
        return status(out, BlockOutcome::NotIssued);
    };

    // A sector past the end of the namespace cannot be served, and the device
    // only answers it with an opaque status - which is how the Tier-3 lane's
    // persistence failures surface. Name the caller's sector and the namespace
    // size instead, so a failing boot says whether the request or the size was
    // wrong, and refuse it before anything reaches the device.
    if matches!(op, DrvOp::Read | DrvOp::Write) && sector >= ctrl.n_sectors {
        let _ = ostd::io::print_fmt(format_args!(
            "[nvme] out-of-range request: op={:?} sector={} namespace_sectors={}\n",
            op, sector, ctrl.n_sectors
        ));
        return status(out, BlockOutcome::NotIssued);
    }

    if op == DrvOp::Flush {
        return match ctrl.flush() {
            Ok(()) => status(out, BlockOutcome::Completed),
            Err(failure) => failed(bounce, failure, out),
        };
    }
    // `None` after too many abandoned commands, or when no clean page could
    // replace the last one.
    let Some((page, iova)) = bounce.page().map(|buf| (buf.inner().virt(), buf.iova())) else {
        return status(out, BlockOutcome::NotIssued);
    };

    if op == DrvOp::Read {
        return match ctrl.read_sector(sector, iova) {
            Ok(()) => {
                out[0] = BlockOutcome::Completed.to_byte();
                // SAFETY: read_sector completed; DMA data is now stable in
                // the CPU mapping of the live bounce page.
                unsafe {
                    core::ptr::copy_nonoverlapping(page, out[1..].as_mut_ptr(), SECTOR_SIZE);
                }
                block_wire::REPLY_SIZE
            }
            Err(failure) => failed(bounce, failure, out),
        };
    }

    if data.len() < 10 + SECTOR_SIZE {
        return status(out, BlockOutcome::NotIssued);
    }
    // SAFETY: write the caller payload into the CPU mapping before
    // submitting the authorized device-visible IOVA.
    unsafe {
        core::ptr::copy_nonoverlapping(data[10..].as_ptr(), page, SECTOR_SIZE);
    }
    // Fault-injection witnesses only. `F08B-DIE` kills this cell before
    // the write is issued, with its controller still enabled;
    // `F09C-DIE-ISSUED` kills it right after the write's doorbell;
    // `F12-FREEZE` keeps it alive but never answers or serves again (a hung
    // driver, Phase 12: VFS must bound the request, not hang with it).
    #[cfg(feature = "fault-inject")]
    {
        let payload = &data[10..10 + SECTOR_SIZE];
        if payload.windows(10).any(|window| window == b"F12-FREEZE") {
            let _ = ostd::io::print_fmt(format_args!(
                "[nvme] fault-inject: driver frozen at lba={}\n",
                sector
            ));
            loop {
                let _ = ostd::syscall::sys_set_timer(100_000);
            }
        }
        if payload.windows(8).any(|window| window == b"F08B-DIE") {
            let _ = ostd::io::print_fmt(format_args!(
                "[nvme] fault-inject: driver exiting at lba={}\n",
                sector
            ));
            ostd::syscall::sys_exit(70);
        }
        if payload
            .windows(15)
            .any(|window| window == b"F09C-DIE-ISSUED")
        {
            ctrl.exit_after_next_doorbell();
        }
    }
    match ctrl.write_sector(sector, iova) {
        Ok(()) => status(out, BlockOutcome::Completed),
        Err(failure) => failed(bounce, failure, out),
    }
}
