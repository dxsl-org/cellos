// SPDX-License-Identifier: MPL-2.0
//! Block Driver Cell IPC contract, shared by every block driver (AHCI, NVMe,
//! virtio-blk) and by VFS's `blk_router`, the only client.
//!
//! Requests (little-endian):
//! - read  (10 B):  `[op=0 (2B)] [sector (8B)]`
//! - write (522 B): `[op=1 (2B)] [sector (8B)] [data (512B)]`
//! - flush (2 B):   `[op=2 (2B)]`
//! - read into a Grant (24 B): `[op=4 (2B)] [count (2B)] [reserved=0 (4B)]
//!   [sector (8B)] [grant (8B)]` — see [`ReadGrantRequest`].
//!
//! Reply byte 0 is a [`BlockOutcome`]. A completed `OP_READ` appends the
//! 512-byte sector (513 B); every other reply is 1 byte. Opcode 3 (the
//! retired inline multi-sector read) is not reused.
//!
//! The outcome reports **issue certainty**, not error cause. Once the device
//! has been notified (AHCI `PxCI`, NVMe SQ doorbell, virtio queue notify), a
//! timeout or a device-reported error does not undo the command: the medium may
//! already hold the new data, or part of it. Such a write or flush is
//! `Indeterminate` and must never be replayed automatically.

/// Request opcode: read one sector.
pub const OP_READ: u16 = 0;
/// Request opcode: write one sector.
pub const OP_WRITE: u16 = 1;
/// Request opcode: flush the device write cache.
pub const OP_FLUSH: u16 = 2;
/// Request opcode: read `count` consecutive sectors into a Grant the client
/// shared with the driver.
pub const OP_READ_GRANT: u16 = 4;
/// Most sectors one `OP_READ_GRANT` may name: 64 KiB, the client's Grant.
pub const MAX_GRANT_SECTORS: u16 = 128;
/// Sectors in one 4 KiB page: the piece a driver whose bounce buffer is one
/// page moves per device command while serving an `OP_READ_GRANT`.
pub const PIECE_SECTORS: u16 = 8;

/// Sector size carried by one request.
pub const SECTOR_SIZE: usize = 512;
/// Reply to a one-sector `OP_READ`: outcome byte plus the sector, the largest reply.
pub const REPLY_SIZE: usize = 1 + SECTOR_SIZE;
/// Bytes of the largest `OP_READ_GRANT`.
pub const GRANT_BYTES: usize = MAX_GRANT_SECTORS as usize * SECTOR_SIZE;

/// `OP_READ_GRANT`: read `count` consecutive sectors starting at `sector` into
/// the first `count * 512` bytes of Grant `grant`, which the client (the VFS)
/// owns and shared with the driver. The reply is the outcome byte alone; the
/// Grant holds the sectors only when it is `Completed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadGrantRequest {
    pub sector: u64,
    pub count: u16,
    pub grant: u64,
}

impl ReadGrantRequest {
    pub const LEN: usize = 24;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..2].copy_from_slice(&OP_READ_GRANT.to_le_bytes());
        out[2..4].copy_from_slice(&self.count.to_le_bytes());
        out[8..16].copy_from_slice(&self.sector.to_le_bytes());
        out[16..24].copy_from_slice(&self.grant.to_le_bytes());
        out
    }

    /// Decode a request; `None` for another opcode, a short frame, non-zero
    /// reserved bytes, or `count` outside `1..=MAX_GRANT_SECTORS`.
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let frame = frame.get(..Self::LEN)?;
        if u16::from_le_bytes([frame[0], frame[1]]) != OP_READ_GRANT || frame[4..8] != [0; 4] {
            return None;
        }
        let count = u16::from_le_bytes([frame[2], frame[3]]);
        if !(1..=MAX_GRANT_SECTORS).contains(&count) {
            return None;
        }
        Some(Self {
            count,
            sector: u64::from_le_bytes(frame[8..16].try_into().ok()?),
            grant: u64::from_le_bytes(frame[16..24].try_into().ok()?),
        })
    }

    /// Bytes the request reads into the Grant.
    pub fn byte_len(&self) -> usize {
        usize::from(self.count) * SECTOR_SIZE
    }
}

/// Serve an `OP_READ_GRANT`: read the run into `staging` with `read_piece`, one
/// device command per at most `piece_sectors` sectors (the most the driver's DMA
/// buffer and device take; at least 1), then hand the whole run to `deliver`,
/// which copies it into the request's Grant.
///
/// A run past `sectors` (the device size) or longer than `staging` is
/// `NotIssued` before any read. The first piece that fails ends the request
/// with its outcome. A Grant `deliver` cannot fill is `NotIssued`: a read never
/// changes the medium, and no data reached the client.
pub fn serve_read_grant(
    request: &ReadGrantRequest,
    sectors: u64,
    piece_sectors: u16,
    staging: &mut [u8],
    mut read_piece: impl FnMut(u64, &mut [u8]) -> Result<(), BlockOutcome>,
    deliver: impl FnOnce(&[u8]) -> bool,
) -> BlockOutcome {
    let in_range = request
        .sector
        .checked_add(u64::from(request.count))
        .is_some_and(|end| end <= sectors);
    let Some(run) = staging
        .get_mut(..request.byte_len())
        .filter(|_| in_range && piece_sectors > 0)
    else {
        return BlockOutcome::NotIssued;
    };
    let piece_bytes = usize::from(piece_sectors) * SECTOR_SIZE;
    for (k, piece) in run.chunks_mut(piece_bytes).enumerate() {
        let lba = request.sector + (k * usize::from(piece_sectors)) as u64;
        if let Err(outcome) = read_piece(lba, piece) {
            return outcome;
        }
    }
    if deliver(run) {
        BlockOutcome::Completed
    } else {
        BlockOutcome::NotIssued
    }
}

/// Result of one block request, as seen by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockOutcome {
    /// The device completed the command successfully.
    Completed,
    /// Refused before the device was notified (malformed request, LBA out of
    /// range, driver not initialised or poisoned, transport refused the send).
    /// Nothing reached the medium; the caller may retry.
    NotIssued,
    /// The device was, or may have been, notified and the command did not
    /// complete cleanly. Medium state is unknown; writes and flushes must not
    /// be replayed automatically.
    Indeterminate,
}

impl BlockOutcome {
    /// Wire byte for this outcome.
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Completed => 0x00,
            Self::NotIssued => 0x01,
            Self::Indeterminate => 0x02,
        }
    }

    /// Decode a reply byte. Any byte this contract does not define is
    /// `Indeterminate`: a reply that cannot be understood proves nothing
    /// about whether the device was notified.
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            0x00 => Self::Completed,
            0x01 => Self::NotIssued,
            _ => Self::Indeterminate,
        }
    }

    pub const fn is_completed(self) -> bool {
        matches!(self, Self::Completed)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        serve_read_grant, BlockOutcome, ReadGrantRequest, GRANT_BYTES, MAX_GRANT_SECTORS, OP_READ,
        PIECE_SECTORS,
    };

    #[test]
    fn read_grant_requests_round_trip_and_bad_frames_are_refused() {
        let request = ReadGrantRequest {
            sector: 0x1_0000_0002,
            count: MAX_GRANT_SECTORS,
            grant: 0x7654_3000,
        };
        let frame = request.encode();
        assert_eq!(ReadGrantRequest::decode(&frame), Some(request));
        assert_eq!(request.byte_len(), GRANT_BYTES);

        assert_eq!(ReadGrantRequest::decode(&frame[..23]), None, "short frame");
        let mut reserved = frame;
        reserved[5] = 1;
        assert_eq!(ReadGrantRequest::decode(&reserved), None, "reserved bytes");
        for count in [0, MAX_GRANT_SECTORS + 1] {
            let mut bad = frame;
            bad[2..4].copy_from_slice(&count.to_le_bytes());
            assert_eq!(ReadGrantRequest::decode(&bad), None, "count {count}");
        }
        let mut other_op = frame;
        other_op[0..2].copy_from_slice(&OP_READ.to_le_bytes());
        assert_eq!(ReadGrantRequest::decode(&other_op), None, "another opcode");
    }

    #[test]
    fn a_served_grant_read_moves_pieces_and_delivers_only_a_whole_run() {
        let request = ReadGrantRequest {
            sector: 10,
            count: 20,
            grant: 1,
        };
        let mut staging = [0u8; GRANT_BYTES];
        let mut pieces = std::vec::Vec::new();
        let mut delivered = std::vec::Vec::new();
        let outcome = serve_read_grant(
            &request,
            30,
            PIECE_SECTORS,
            &mut staging,
            |lba, piece| {
                pieces.push((lba, piece.len() / 512));
                piece.fill(lba as u8);
                Ok(())
            },
            |run| {
                delivered.extend_from_slice(run);
                true
            },
        );
        assert_eq!(outcome, BlockOutcome::Completed);
        assert_eq!(pieces, [(10, 8), (18, 8), (26, 4)]);
        assert_eq!(delivered.len(), 20 * 512);
        assert_eq!(delivered[8 * 512], 18, "pieces land at their sector offset");

        let mut delivered = false;
        let mut reads = 0;
        let outcome = serve_read_grant(
            &request,
            30,
            PIECE_SECTORS,
            &mut staging,
            |_, _| {
                reads += 1;
                if reads == 2 {
                    Err(BlockOutcome::Indeterminate)
                } else {
                    Ok(())
                }
            },
            |_| {
                delivered = true;
                true
            },
        );
        assert_eq!(
            (outcome, reads, delivered),
            (BlockOutcome::Indeterminate, 2, false)
        );

        let whole = serve_read_grant(
            &request,
            30,
            MAX_GRANT_SECTORS,
            &mut staging,
            |lba, piece| {
                assert_eq!((lba, piece.len()), (10, 20 * 512), "one piece for the run");
                Ok(())
            },
            |_| true,
        );
        assert_eq!(whole, BlockOutcome::Completed);

        let refused = |sectors, piece_sectors, staging: &mut [u8], deliver: bool| {
            serve_read_grant(
                &request,
                sectors,
                piece_sectors,
                staging,
                |_, _| Ok(()),
                |_| deliver,
            )
        };
        assert_eq!(
            refused(29, 8, &mut staging, true),
            BlockOutcome::NotIssued,
            "past the end"
        );
        assert_eq!(
            refused(30, 8, &mut staging[..512], true),
            BlockOutcome::NotIssued,
            "short staging"
        );
        assert_eq!(
            refused(30, 0, &mut staging, true),
            BlockOutcome::NotIssued,
            "empty pieces"
        );
        assert_eq!(
            refused(30, 8, &mut staging, false),
            BlockOutcome::NotIssued,
            "Grant not filled"
        );
    }

    #[test]
    fn undefined_reply_bytes_decode_as_indeterminate() {
        for byte in 0x03..=0xFF {
            assert_eq!(BlockOutcome::from_byte(byte), BlockOutcome::Indeterminate);
        }
        for outcome in [
            BlockOutcome::Completed,
            BlockOutcome::NotIssued,
            BlockOutcome::Indeterminate,
        ] {
            assert_eq!(BlockOutcome::from_byte(outcome.to_byte()), outcome);
        }
    }
}
