// SPDX-License-Identifier: Apache-2.0
//! `C2CB` v1 binary multiplexed guest-bridge framing across VirtIO-MMIO Slot 7 (`/dev/hvc*`).
//!
//! Fixed 36-byte little-endian header with IEEE CRC-32 covering header bytes `0..32`
//! plus `payload[0..payload_len]` (`<= 3_712 B`), strict zero-reserved & known-flag
//! validation, and full multiplexed bulk lifecycle (`BulkCredit`, `FIN_TX`, `BulkAbort`).

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::c2c_upgrade::crc32_update;

/// 4-byte frame magic `"C2CB"`.
pub const C2CB_MAGIC: [u8; 4] = *b"C2CB";
/// Supported `C2CB` wire version.
pub const C2CB_VERSION: u8 = 1;
/// Exact little-endian header length in bytes.
pub const C2CB_HEADER_LEN: usize = 36;
/// Maximum payload bytes per `C2CB` frame (`3_712 B`).
pub const C2CB_MAX_PAYLOAD_LEN: usize = 3_712;
/// Maximum total encoded `C2CB` frame bytes (`3_748 B`).
pub const C2CB_MAX_FRAME_LEN: usize = C2CB_HEADER_LEN + C2CB_MAX_PAYLOAD_LEN;

/// Frame flag bit 0: server stream reply continues (`"continues": true`).
pub const C2CB_FLAG_CONTINUES: u16 = 1 << 0;
/// Frame flag bit 1: connection upgraded to raw bulk stream (`"upgrade": true`).
pub const C2CB_FLAG_UPGRADED: u16 = 1 << 1;
/// Frame flag bit 2: sender half-closed its transmit direction (`shutdown(SHUT_WR)`).
pub const C2CB_FLAG_FIN_TX: u16 = 1 << 2;
/// Mask of all defined v1 `C2CB` flags.
pub const C2CB_KNOWN_FLAGS: u16 = C2CB_FLAG_CONTINUES | C2CB_FLAG_UPGRADED | C2CB_FLAG_FIN_TX;

/// `C2CB` v1 frame kinds (`1..=15`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C2cbKind {
    Hello = 1,
    Introspect = 2,
    Call = 3,
    Oneway = 4,
    StreamOpen = 5,
    StreamPull = 6,
    StreamCancel = 7,
    BulkOpen = 8,
    BulkChunk = 9,
    ReplyOk = 10,
    ReplyAppErr = 11,
    ReplyRefused = 12,
    ReplyUncertain = 13,
    BulkCredit = 14,
    BulkAbort = 15,
}

impl C2cbKind {
    pub const fn from_wire(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Hello),
            2 => Some(Self::Introspect),
            3 => Some(Self::Call),
            4 => Some(Self::Oneway),
            5 => Some(Self::StreamOpen),
            6 => Some(Self::StreamPull),
            7 => Some(Self::StreamCancel),
            8 => Some(Self::BulkOpen),
            9 => Some(Self::BulkChunk),
            10 => Some(Self::ReplyOk),
            11 => Some(Self::ReplyAppErr),
            12 => Some(Self::ReplyRefused),
            13 => Some(Self::ReplyUncertain),
            14 => Some(Self::BulkCredit),
            15 => Some(Self::BulkAbort),
            _ => None,
        }
    }
}

/// Validation and framing errors on `C2CB` v1 frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C2cbError {
    Truncated,
    BadMagic,
    UnsupportedVersion,
    UnknownKind,
    UnknownFlags,
    ReservedNonZero,
    PayloadTooLarge,
    CrcMismatch,
    DecoderBufferFull,
}

/// Fixed 36-byte `C2CB` v1 header (without trailing payload).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct C2cbHeader {
    pub kind: C2cbKind,
    pub flags: u16,
    pub request_id: u64,
    pub service_id: u16,
    pub export_id: u16,
    pub credit: u16,
    pub payload_len: u16,
    pub deadline_ms: u32,
}

/// Complete `C2CB` v1 frame (`36 B` header + `payload`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct C2cbFrame {
    pub header: C2cbHeader,
    pub payload: Vec<u8>,
}

impl C2cbFrame {
    /// Build a validated `C2cbFrame` ready for encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kind: C2cbKind,
        flags: u16,
        request_id: u64,
        service_id: u16,
        export_id: u16,
        credit: u16,
        deadline_ms: u32,
        payload: Vec<u8>,
    ) -> Result<Self, C2cbError> {
        if (flags & !C2CB_KNOWN_FLAGS) != 0 {
            return Err(C2cbError::UnknownFlags);
        }
        if payload.len() > C2CB_MAX_PAYLOAD_LEN {
            return Err(C2cbError::PayloadTooLarge);
        }
        Ok(Self {
            header: C2cbHeader {
                kind,
                flags,
                request_id,
                service_id,
                export_id,
                credit,
                payload_len: payload.len() as u16,
                deadline_ms,
            },
            payload,
        })
    }

    /// Encode this frame into its canonical 36-byte LE header + payload wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>, C2cbError> {
        if (self.header.flags & !C2CB_KNOWN_FLAGS) != 0 {
            return Err(C2cbError::UnknownFlags);
        }
        if self.payload.len() > C2CB_MAX_PAYLOAD_LEN
            || self.payload.len() != self.header.payload_len as usize
        {
            return Err(C2cbError::PayloadTooLarge);
        }
        let mut out = Vec::with_capacity(C2CB_HEADER_LEN + self.payload.len());
        out.extend_from_slice(&C2CB_MAGIC);
        out.push(C2CB_VERSION);
        out.push(self.header.kind as u8);
        out.extend_from_slice(&self.header.flags.to_le_bytes());
        out.extend_from_slice(&self.header.request_id.to_le_bytes());
        out.extend_from_slice(&self.header.service_id.to_le_bytes());
        out.extend_from_slice(&self.header.export_id.to_le_bytes());
        out.extend_from_slice(&self.header.credit.to_le_bytes());
        out.extend_from_slice(&(self.payload.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.header.deadline_ms.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved [28..32] == 0
        debug_assert_eq!(out.len(), 32);

        let mut crc = crc32_update(0, &out[..32]);
        crc = crc32_update(crc, &self.payload);
        out.extend_from_slice(&crc.to_le_bytes()); // crc32 [32..36]
        debug_assert_eq!(out.len(), C2CB_HEADER_LEN);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// Decode one `C2cbFrame` from the prefix of `buf`, returning `(frame, consumed_bytes)`.
    pub fn decode_prefix(buf: &[u8]) -> Result<(Self, usize), C2cbError> {
        if buf.len() < C2CB_HEADER_LEN {
            return Err(C2cbError::Truncated);
        }
        if buf[0..4] != C2CB_MAGIC {
            return Err(C2cbError::BadMagic);
        }
        if buf[4] != C2CB_VERSION {
            return Err(C2cbError::UnsupportedVersion);
        }
        let kind = C2cbKind::from_wire(buf[5]).ok_or(C2cbError::UnknownKind)?;
        let flags = u16::from_le_bytes([buf[6], buf[7]]);
        if (flags & !C2CB_KNOWN_FLAGS) != 0 {
            return Err(C2cbError::UnknownFlags);
        }
        let request_id = u64::from_le_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);
        let service_id = u16::from_le_bytes([buf[16], buf[17]]);
        let export_id = u16::from_le_bytes([buf[18], buf[19]]);
        let credit = u16::from_le_bytes([buf[20], buf[21]]);
        let payload_len = u16::from_le_bytes([buf[22], buf[23]]) as usize;
        if payload_len > C2CB_MAX_PAYLOAD_LEN {
            return Err(C2cbError::PayloadTooLarge);
        }
        let deadline_ms = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        let reserved = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
        if reserved != 0 {
            return Err(C2cbError::ReservedNonZero);
        }
        let expected_crc = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);

        let total_len = C2CB_HEADER_LEN + payload_len;
        if buf.len() < total_len {
            return Err(C2cbError::Truncated);
        }
        let payload_slice = &buf[C2CB_HEADER_LEN..total_len];
        let mut actual_crc = crc32_update(0, &buf[..32]);
        actual_crc = crc32_update(actual_crc, payload_slice);
        if actual_crc != expected_crc {
            return Err(C2cbError::CrcMismatch);
        }

        let frame = Self {
            header: C2cbHeader {
                kind,
                flags,
                request_id,
                service_id,
                export_id,
                credit,
                payload_len: payload_len as u16,
                deadline_ms,
            },
            payload: payload_slice.to_vec(),
        };
        Ok((frame, total_len))
    }
}

/// Bounded streaming `C2CB` frame decoder over `/dev/hvc*` or VirtIO console queues.
pub struct C2cbStreamDecoder {
    buf: Vec<u8>,
    max_buffered: usize,
}

impl Default for C2cbStreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl C2cbStreamDecoder {
    pub const DEFAULT_CAP: usize = C2CB_MAX_FRAME_LEN * 4;

    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            max_buffered: Self::DEFAULT_CAP,
        }
    }

    /// Discard any partial frame bytes (called on VirtIO device reset or framing error).
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Append raw transport bytes into the bounded staging buffer.
    pub fn push_bytes(&mut self, data: &[u8]) -> Result<(), C2cbError> {
        if self.buf.len().saturating_add(data.len()) > self.max_buffered {
            self.buf.clear();
            return Err(C2cbError::DecoderBufferFull);
        }
        self.buf.extend_from_slice(data);
        Ok(())
    }

    /// Pop the next complete validated `C2cbFrame` if all its bytes have arrived.
    ///
    /// On any non-`Truncated` validation error (bad magic, unknown flags, non-zero
    /// reserved, oversized length, or CRC32 mismatch), resynchronizes by advancing
    /// past byte 0 to the next `"C2CB"` magic occurrence (preserving up to 3 trailing
    /// bytes in case a split `"C2CB"` header straddles the buffer tail) instead of
    /// discarding valid subsequent frames (H-4).
    pub fn pop_frame(&mut self) -> Result<Option<C2cbFrame>, C2cbError> {
        if self.buf.len() < C2CB_HEADER_LEN {
            return Ok(None);
        }
        match C2cbFrame::decode_prefix(&self.buf) {
            Ok((frame, consumed)) => {
                self.buf.drain(..consumed);
                Ok(Some(frame))
            }
            Err(C2cbError::Truncated) => Ok(None),
            Err(fatal) => {
                self.resync_after_error();
                Err(fatal)
            }
        }
    }

    fn resync_after_error(&mut self) {
        if self.buf.len() <= 1 {
            self.buf.clear();
            return;
        }
        if let Some(rel) = self.buf[1..]
            .windows(C2CB_MAGIC.len())
            .position(|w| w == C2CB_MAGIC)
        {
            self.buf.drain(..1 + rel);
        } else {
            // Keep at most 3 trailing bytes in case `"C2C"` of the next frame sits at EOF.
            let keep = self.buf.len().min(C2CB_MAGIC.len() - 1);
            let drop_len = self.buf.len() - keep;
            if drop_len > 0 {
                self.buf.drain(..drop_len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c2cb_roundtrips_split_chunks_and_rejects_bad_crc_flags_or_reserved() {
        let f1 = C2cbFrame::new(
            C2cbKind::Call,
            0,
            42,
            0x01C2,
            2,
            0,
            5_000,
            b"hello-c2cb".to_vec(),
        )
        .unwrap();
        let f2 = C2cbFrame::new(
            C2cbKind::BulkChunk,
            C2CB_FLAG_UPGRADED | C2CB_FLAG_FIN_TX,
            99,
            0x01C2,
            5,
            4096,
            0,
            alloc::vec![0x00, 0x03, 0x0a, 0x0d, 0xff],
        )
        .unwrap();
        let mut wire = f1.encode().unwrap();
        assert_eq!(wire.len(), 36 + 10);
        wire.extend_from_slice(&f2.encode().unwrap());

        let mut dec = C2cbStreamDecoder::new();
        for chunk in wire.chunks(7) {
            dec.push_bytes(chunk).unwrap();
        }
        assert_eq!(dec.pop_frame().unwrap(), Some(f1));
        assert_eq!(dec.pop_frame().unwrap(), Some(f2));
        assert_eq!(dec.pop_frame().unwrap(), None);

        // Corrupt CRC followed immediately by a valid frame: H-4 resyncs on `"C2CB"` magic!
        let mut bad_crc =
            C2cbFrame::new(C2cbKind::BulkCredit, 0, 1, 0x01C2, 5, 8192, 0, Vec::new())
                .unwrap()
                .encode()
                .unwrap();
        bad_crc[35] ^= 0x80;
        let recovery_frame = C2cbFrame::new(
            C2cbKind::Call,
            0,
            777,
            0x01C2,
            1,
            0,
            1_000,
            b"recovered".to_vec(),
        )
        .unwrap();
        let mut stream_with_glitch = Vec::new();
        stream_with_glitch.extend_from_slice(b"\xFF\x00noise");
        stream_with_glitch.extend_from_slice(&bad_crc);
        stream_with_glitch.extend_from_slice(&recovery_frame.encode().unwrap());

        dec.push_bytes(&stream_with_glitch).unwrap();
        assert_eq!(dec.pop_frame(), Err(C2cbError::BadMagic));
        assert_eq!(dec.pop_frame(), Err(C2cbError::CrcMismatch));
        assert_eq!(dec.pop_frame().unwrap(), Some(recovery_frame));
        assert_eq!(dec.pop_frame().unwrap(), None);

        // Non-zero reserved [28..32]
        let mut bad_rsv = C2cbFrame::new(C2cbKind::BulkAbort, 0, 1, 0x01C2, 5, 0, 0, Vec::new())
            .unwrap()
            .encode()
            .unwrap();
        bad_rsv[28] = 1;
        assert_eq!(
            C2cbFrame::decode_prefix(&bad_rsv),
            Err(C2cbError::ReservedNonZero)
        );
    }
}
