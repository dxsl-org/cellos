// SPDX-License-Identifier: Apache-2.0
//! `upgrade` Control-to-Bulk Handoff wire contract: caller-allocated `LocalPipe`
//! with sentinel integrity trailer (`[chunk_len, bytes]* + [0u32, status, total_bytes, crc32]`)
//! and explicit `FramedBulkStream` for VM/remote boundaries.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Maximum payload per `FramedBulkChunk` across VM or remote boundaries (`3_584 B`).
pub const MAX_FRAMED_BULK_CHUNK_BYTES: usize = 3_584;
/// Maximum payload per `LocalPipe` chunk record (`16 KiB`).
pub const MAX_LOCAL_PIPE_CHUNK_BYTES: usize = 16 * 1024;
/// Fixed length of the terminal sentinel trailer (`[0u32, status: u8, total_bytes: u64, crc32: u32]`).
pub const BULK_TRAILER_LEN: usize = 17;

/// Sentinel trailer status: stream completed cleanly and matches `total_bytes` + `crc32`.
pub const BULK_STATUS_OK: u8 = 0;
/// Sentinel trailer status: provider aborted due to application error.
pub const BULK_STATUS_APP_ABORT: u8 = 1;
/// Sentinel trailer status: provider aborted due to byte budget / lease expiry.
pub const BULK_STATUS_QUOTA_ABORT: u8 = 2;

/// Pure `const fn` IEEE 802.3 CRC-32 incremental update (reflected poly `0xEDB8_8320`).
pub const fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    crc = !crc;
    let mut i = 0;
    while i < bytes.len() {
        crc ^= bytes[i] as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        i += 1;
    }
    !crc
}

/// Compute IEEE 802.3 CRC-32 over `bytes`.
pub const fn crc32(bytes: &[u8]) -> u32 {
    crc32_update(0, bytes)
}

/// Data flow direction of an upgraded bulk pipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum BulkDirection {
    /// Provider writes bulk bytes, caller reads (`peer_end` must be `PipeEnd::Write`, bit 0 == 1).
    ProviderToCaller = 1,
    /// Caller writes bulk bytes, provider reads (`peer_end` must be `PipeEnd::Read`, bit 0 == 0).
    CallerToProvider = 2,
}

impl BulkDirection {
    /// Expected low direction bit on the kernel `PipeHandle` shared with the provider.
    pub const fn expected_peer_end_bit(self) -> usize {
        match self {
            Self::ProviderToCaller => 1, // PipeEnd::Write
            Self::CallerToProvider => 0, // PipeEnd::Read
        }
    }
}

/// Locality-explicit transport negotiated during `CallMode::BulkUpgrade`.
///
/// Kernel `PipeHandle`s are valid only inside one node's kernel pipe table;
/// remote and Tier-3 guest bridges use `FramedBulkStream` and never serialize a `PipeHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BulkTransportKind {
    CallerLocalPipe {
        peer_end_raw: u64,
        direction: BulkDirection,
    },
    FramedBulkStream {
        initial_credit: u16,
    },
}

/// Handshake request body for a `CallMode::BulkUpgrade` method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeHandshake<Req> {
    pub transport: BulkTransportKind,
    pub max_bytes: u64,
    pub request: Req,
}

/// Handshake acceptance reply returned on the control operation before bulk pumping completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeAccepted<Resp> {
    pub session_id: u64,
    pub response: Resp,
}

/// Pre-stream upgrade refusal reasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpgradeError {
    DuplicatePipeHandle,
    WrongPipeDirection,
    InvalidPipeHandle,
    QuotaExceeded,
    UnsupportedTransport,
}

/// Credit-paced chunk used on `FramedBulkStream` (Tier-3 VM / cross-node boundary).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramedBulkChunk {
    pub session_id: u64,
    pub seq: u32,
    pub data: Vec<u8>,
    pub fin: bool,
    pub total_crc32: u32,
}

/// Control pull request for `FramedBulkStream` (`export_id = EXPORT_ID_BULK_PULL = 0xFFFC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramedBulkPull {
    pub session_id: u64,
    pub max_bytes: u16,
}

/// Control abort request for `FramedBulkStream` (`export_id = EXPORT_ID_BULK_ABORT = 0xFFFD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramedBulkAbort {
    pub session_id: u64,
}

/// Strip `UpgradeAccepted.session_id` out of an encoded
/// `C2cWireReply::Ok(UpgradeAccepted<Resp>)`, returning `(host_session_id, C2cWireReply::Ok(Resp))`
/// so the Tier-3 guest never sees `host_session_id` and decodes `Resp` directly.
pub fn unwrap_upgrade_accepted_wire_reply(
    wire_bytes: &[u8],
) -> Result<Option<(u64, Vec<u8>)>, UpgradeError> {
    let Some((&arm, mut cursor)) = wire_bytes.split_first() else {
        return Err(UpgradeError::UnsupportedTransport);
    };
    if arm != 0 {
        return Ok(None);
    }
    let mut session_id = 0u64;
    let mut shift = 0u32;
    let mut found = false;
    for i in 0..10 {
        let Some((&b, rest)) = cursor.split_first() else {
            return Err(UpgradeError::UnsupportedTransport);
        };
        cursor = rest;
        let low = (b & 0x7F) as u64;
        if shift == 63 && low > 1 {
            return Err(UpgradeError::UnsupportedTransport);
        }
        session_id |= low << shift;
        if (b & 0x80) == 0 {
            found = true;
            break;
        }
        shift += 7;
        if i == 9 {
            return Err(UpgradeError::UnsupportedTransport);
        }
    }
    if !found {
        return Err(UpgradeError::UnsupportedTransport);
    }
    let mut stripped = Vec::with_capacity(1 + cursor.len());
    stripped.push(0x00);
    stripped.extend_from_slice(cursor);
    Ok(Some((session_id, stripped)))
}

/// Encoder for `[chunk_len: u32 > 0, bytes]* + [0u32, status: u8, total_bytes: u64, crc32: u32]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct BulkPipeEncoder {
    total_bytes: u64,
    running_crc: u32,
    finished: bool,
}

impl BulkPipeEncoder {
    pub const fn new() -> Self {
        Self {
            total_bytes: 0,
            running_crc: 0,
            finished: false,
        }
    }

    pub const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub const fn running_crc32(&self) -> u32 {
        self.running_crc
    }

    /// Frame one non-empty data chunk `[len: u32 LE, data...]`.
    /// Empty slices are ignored (0-length prefix is reserved exclusively for the sentinel).
    pub fn encode_chunk(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), UpgradeError> {
        if self.finished || data.len() > MAX_LOCAL_PIPE_CHUNK_BYTES {
            return Err(UpgradeError::QuotaExceeded);
        }
        if data.is_empty() {
            return Ok(());
        }
        out.reserve(4 + data.len());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        self.total_bytes = self.total_bytes.saturating_add(data.len() as u64);
        self.running_crc = crc32_update(self.running_crc, data);
        Ok(())
    }

    /// Append the 17-byte terminal sentinel trailer `[0u32, status, total_bytes, crc32]`.
    pub fn encode_trailer(&mut self, status: u8) -> [u8; BULK_TRAILER_LEN] {
        self.finished = true;
        let mut trailer = [0u8; BULK_TRAILER_LEN];
        trailer[0..4].copy_from_slice(&0u32.to_le_bytes());
        trailer[4] = status;
        trailer[5..13].copy_from_slice(&self.total_bytes.to_le_bytes());
        trailer[13..17].copy_from_slice(&self.running_crc.to_le_bytes());
        trailer
    }
}

/// Verified terminal summary returned once the 17-byte sentinel trailer is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BulkTrailerSummary {
    pub status: u8,
    pub total_bytes: u64,
    pub crc32: u32,
}

/// Integrity errors detected by [`BulkPipeDecoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulkDecodeError {
    /// Raw pipe returned `Ok(0)` EOF before the `0u32` sentinel + trailer arrived
    /// (e.g., provider crashed or was hot-swapped mid-stream) -> `CallOutcome::Uncertain`!
    PrematureEofWithoutSentinel,
    ChunkTooLarge,
    MaxBytesExceeded,
    IntegrityMismatch,
    Aborted(u8),
    TrailingBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecoderPhase {
    ChunkLen,
    ChunkData { remaining: usize },
    TrailerTail,
    Done(BulkTrailerSummary),
}

/// Streaming byte-accurate decoder for `LocalPipe` bulk frames.
///
/// Accepts arbitrary partial reads (`1 B` at a time or `4 KiB` pipe slices)
/// and refuses to report clean completion unless the exact 17-byte sentinel
/// trailer matches both `total_bytes` and `crc32`.
pub struct BulkPipeDecoder {
    phase: DecoderPhase,
    scratch: [u8; 13],
    scratch_len: usize,
    max_bytes: u64,
    observed_bytes: u64,
    observed_crc: u32,
}

impl BulkPipeDecoder {
    pub const fn new(max_bytes: u64) -> Self {
        Self {
            phase: DecoderPhase::ChunkLen,
            scratch: [0u8; 13],
            scratch_len: 0,
            max_bytes,
            observed_bytes: 0,
            observed_crc: 0,
        }
    }

    pub const fn is_complete(&self) -> bool {
        matches!(self.phase, DecoderPhase::Done(_))
    }

    /// Feed incoming pipe bytes, appending verified payload chunks into `payload_out`.
    pub fn push_bytes(
        &mut self,
        mut input: &[u8],
        payload_out: &mut Vec<u8>,
    ) -> Result<(), BulkDecodeError> {
        while !input.is_empty() {
            match self.phase {
                DecoderPhase::Done(_) => return Err(BulkDecodeError::TrailingBytes),
                DecoderPhase::ChunkLen => {
                    let need = 4 - self.scratch_len;
                    let take = need.min(input.len());
                    self.scratch[self.scratch_len..self.scratch_len + take]
                        .copy_from_slice(&input[..take]);
                    self.scratch_len += take;
                    input = &input[take..];
                    if self.scratch_len == 4 {
                        let len = u32::from_le_bytes([
                            self.scratch[0],
                            self.scratch[1],
                            self.scratch[2],
                            self.scratch[3],
                        ]) as usize;
                        self.scratch_len = 0;
                        if len == 0 {
                            self.phase = DecoderPhase::TrailerTail;
                        } else if len > MAX_LOCAL_PIPE_CHUNK_BYTES {
                            return Err(BulkDecodeError::ChunkTooLarge);
                        } else {
                            let next_total = self
                                .observed_bytes
                                .checked_add(len as u64)
                                .ok_or(BulkDecodeError::MaxBytesExceeded)?;
                            if next_total > self.max_bytes {
                                return Err(BulkDecodeError::MaxBytesExceeded);
                            }
                            self.phase = DecoderPhase::ChunkData { remaining: len };
                        }
                    }
                }
                DecoderPhase::ChunkData { remaining } => {
                    let take = remaining.min(input.len());
                    let slice = &input[..take];
                    payload_out.extend_from_slice(slice);
                    self.observed_bytes += take as u64;
                    self.observed_crc = crc32_update(self.observed_crc, slice);
                    input = &input[take..];
                    let left = remaining - take;
                    self.phase = if left == 0 {
                        DecoderPhase::ChunkLen
                    } else {
                        DecoderPhase::ChunkData { remaining: left }
                    };
                }
                DecoderPhase::TrailerTail => {
                    let need = 13 - self.scratch_len;
                    let take = need.min(input.len());
                    self.scratch[self.scratch_len..self.scratch_len + take]
                        .copy_from_slice(&input[..take]);
                    self.scratch_len += take;
                    input = &input[take..];
                    if self.scratch_len == 13 {
                        let status = self.scratch[0];
                        let total_bytes = u64::from_le_bytes([
                            self.scratch[1],
                            self.scratch[2],
                            self.scratch[3],
                            self.scratch[4],
                            self.scratch[5],
                            self.scratch[6],
                            self.scratch[7],
                            self.scratch[8],
                        ]);
                        let expected_crc = u32::from_le_bytes([
                            self.scratch[9],
                            self.scratch[10],
                            self.scratch[11],
                            self.scratch[12],
                        ]);
                        self.scratch_len = 0;
                        if status != BULK_STATUS_OK {
                            return Err(BulkDecodeError::Aborted(status));
                        }
                        if total_bytes != self.observed_bytes || expected_crc != self.observed_crc {
                            return Err(BulkDecodeError::IntegrityMismatch);
                        }
                        self.phase = DecoderPhase::Done(BulkTrailerSummary {
                            status,
                            total_bytes,
                            crc32: expected_crc,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Finalize when the underlying `LocalPipe` reports raw `Ok(0)` EOF.
    pub fn finish_on_eof(&self) -> Result<BulkTrailerSummary, BulkDecodeError> {
        match self.phase {
            DecoderPhase::Done(summary) => Ok(summary),
            _ => Err(BulkDecodeError::PrematureEofWithoutSentinel),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_ieee_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn bulk_pipe_roundtrips_byte_by_byte_and_flags_premature_eof() {
        let mut enc = BulkPipeEncoder::new();
        let mut wire = Vec::new();
        enc.encode_chunk(b"hello ", &mut wire).unwrap();
        enc.encode_chunk(b"cellos bulk!", &mut wire).unwrap();
        let trailer = enc.encode_trailer(BULK_STATUS_OK);
        wire.extend_from_slice(&trailer);

        // 1) Truncated stream (provider crash before sentinel 0u32) MUST NOT report clean EOF
        let truncated = &wire[..wire.len() - BULK_TRAILER_LEN];
        let mut dec_trunc = BulkPipeDecoder::new(1024);
        let mut out_trunc = Vec::new();
        dec_trunc.push_bytes(truncated, &mut out_trunc).unwrap();
        assert_eq!(
            dec_trunc.finish_on_eof(),
            Err(BulkDecodeError::PrematureEofWithoutSentinel)
        );

        // 2) Truncated mid-trailer also fails closed
        let half_trailer = &wire[..wire.len() - 3];
        let mut dec_half = BulkPipeDecoder::new(1024);
        let mut out_half = Vec::new();
        dec_half.push_bytes(half_trailer, &mut out_half).unwrap();
        assert_eq!(
            dec_half.finish_on_eof(),
            Err(BulkDecodeError::PrematureEofWithoutSentinel)
        );

        // 3) Full stream fed 1 byte at a time verifies CRC32 & total_bytes
        let mut dec = BulkPipeDecoder::new(1024);
        let mut out = Vec::new();
        for b in &wire {
            dec.push_bytes(core::slice::from_ref(b), &mut out).unwrap();
        }
        let summary = dec.finish_on_eof().expect("verified sentinel trailer");
        assert_eq!(out, b"hello cellos bulk!");
        assert_eq!(summary.total_bytes, 18);
        assert_eq!(summary.crc32, crc32(b"hello cellos bulk!"));

        // 4) Corrupted payload bit fails CRC32 check
        let mut corrupted = wire.clone();
        corrupted[5] ^= 0x01;
        let mut dec_bad = BulkPipeDecoder::new(1024);
        let mut out_bad = Vec::new();
        assert_eq!(
            dec_bad.push_bytes(&corrupted, &mut out_bad),
            Err(BulkDecodeError::IntegrityMismatch)
        );
    }
}
