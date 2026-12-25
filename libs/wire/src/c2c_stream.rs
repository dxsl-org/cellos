// SPDX-License-Identifier: Apache-2.0
//! Credit-bounded 1-operation-1-reply server-streaming wire contract (`more`/`continues`).
//!
//! Each `StreamOpen` or `StreamPull` completes 1-to-1 via a single `IpcReply`
//! carrying [`StreamChunk<T, E>`] bounded to `3_712 B`. [`StreamTail<E>`]
//! preserves all valid items packed before a mid-batch error.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::c2c_schema::C2cWireReply;

/// Minimum per-pull item credit.
pub const MIN_STREAM_CREDIT: u16 = 1;
/// Maximum per-pull item credit (bounds per-reply work and memory).
pub const MAX_STREAM_CREDIT: u16 = 8;
/// Hard ceiling on a serialized `C2cWireReply::Ok(StreamChunk<T, E>)` frame (`3_712 B`),
/// leaving generous headroom below the `4_064 B` attested IPC payload window.
pub const MAX_STREAM_CHUNK_WIRE_BYTES: usize = 3_712;

/// Validate that `credit` lies within `1..=8`.
pub const fn is_valid_stream_credit(credit: u16) -> bool {
    credit >= MIN_STREAM_CREDIT && credit <= MAX_STREAM_CREDIT
}

/// Initial request frame for a `CallMode::ServerStream` export (`export_id = method.export_id`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOpen<Req> {
    pub initial_credit: u16,
    pub request: Req,
}

/// Subsequent pull frame (`export_id = EXPORT_ID_STREAM_PULL = 0xFFFE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamPull {
    pub stream_id: u64,
    pub credit: u16,
}

/// Explicit teardown frame (`export_id = EXPORT_ID_STREAM_CANCEL = 0xFFFF`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamCancel {
    pub stream_id: u64,
}

/// Protocol-level stream lifecycle errors distinct from application errors `E`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamError {
    InvalidCredit,
    UnknownOrExpiredStream,
    WrongOwner,
    QuotaExceeded,
    FramingOverflow,
}

/// Terminal or continuation trailer attached to a [`StreamChunk`].
///
/// Placing `AppErr(E)` and `StreamErr` in the tail rather than discarding the
/// chunk guarantees that valid items produced earlier in the same pull batch
/// are delivered intact before the error surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamTail<E> {
    /// More items remain; client should issue [`StreamPull`] when buffer drains.
    Continues,
    /// Stream completed cleanly after `items`; slot is closed on the server.
    Done,
    /// Application error occurred after `items`; slot is closed on the server.
    AppErr(E),
    /// Stream protocol/lease/quota error occurred; slot is closed on the server.
    StreamErr(StreamError),
}

impl<E> StreamTail<E> {
    /// Whether the server has already closed the stream slot after this chunk.
    pub const fn is_terminal(&self) -> bool {
        !matches!(self, Self::Continues)
    }
}

/// One credit-bounded batch reply for `StreamOpen` or `StreamPull`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamChunk<T, E> {
    pub stream_id: u64,
    pub seq: u32,
    pub items: Vec<T>,
    pub tail: StreamTail<E>,
}

/// Pack up to `credit` (`1..=8`) items into a [`StreamChunk`] guaranteed to fit
/// within [`MAX_STREAM_CHUNK_WIRE_BYTES`] when wrapped in `C2cWireReply::Ok`.
///
/// If an item fails with `Err(e)` mid-batch, all preceding `Ok` items are preserved
/// in `chunk.items` and `chunk.tail` becomes `StreamTail::AppErr(e)`.
/// `peek_slot` holds at most one item that cleanly overflowed the `3_712 B` frame
/// ceiling after ≥1 item was already packed, so the next pull delivers it first.
pub fn pack_stream_batch<T, E, Next>(
    stream_id: u64,
    start_seq: u32,
    credit: u16,
    peek_slot: &mut Option<Result<T, E>>,
    mut next_item: Next,
    encode_buf: &mut [u8],
) -> Result<(StreamChunk<T, E>, usize), StreamError>
where
    T: Clone + Serialize,
    E: Clone + Serialize,
    Next: FnMut() -> Option<Result<T, E>>,
{
    if !is_valid_stream_credit(credit) {
        return Err(StreamError::InvalidCredit);
    }
    let cap = encode_buf.len().min(MAX_STREAM_CHUNK_WIRE_BYTES);
    let mut chunk = StreamChunk::<T, E> {
        stream_id,
        seq: start_seq,
        items: Vec::with_capacity(credit as usize),
        tail: StreamTail::Continues,
    };

    for _ in 0..credit {
        let candidate = match peek_slot.take() {
            Some(buffered) => Some(buffered),
            None => next_item(),
        };
        match candidate {
            None => {
                chunk.tail = StreamTail::Done;
                break;
            }
            Some(Err(app_err)) => {
                chunk.tail = StreamTail::AppErr(app_err);
                // Verify the chunk with AppErr tail fits in the wire ceiling.
                let wrapped = C2cWireReply::<&StreamChunk<T, E>, ()>::Ok(&chunk);
                if postcard::to_slice(&wrapped, &mut encode_buf[..cap]).is_err() {
                    let StreamTail::AppErr(deferred_err) =
                        core::mem::replace(&mut chunk.tail, StreamTail::Continues)
                    else {
                        unreachable!();
                    };
                    if chunk.items.is_empty() {
                        return Err(StreamError::FramingOverflow);
                    }
                    // Preserve all valid items packed so far; deliver `AppErr` on next pull!
                    *peek_slot = Some(Err(deferred_err));
                    break;
                }
                break;
            }
            Some(Ok(item)) => {
                chunk.items.push(item);
                let wrapped = C2cWireReply::<&StreamChunk<T, E>, ()>::Ok(&chunk);
                if postcard::to_slice(&wrapped, &mut encode_buf[..cap]).is_err() {
                    let overflow_item = chunk.items.pop().expect("just pushed");
                    if chunk.items.is_empty() {
                        return Err(StreamError::FramingOverflow);
                    }
                    *peek_slot = Some(Ok(overflow_item));
                    chunk.tail = StreamTail::Continues;
                    break;
                }
            }
        }
    }

    let wrapped = C2cWireReply::<&StreamChunk<T, E>, ()>::Ok(&chunk);
    let encoded = postcard::to_slice(&wrapped, &mut encode_buf[..cap])
        .map_err(|_| StreamError::FramingOverflow)?;
    let len = encoded.len();
    Ok((chunk, len))
}

/// Replace `StreamChunk.stream_id` inside an encoded `C2cWireReply::Ok(StreamChunk<T, E>)`
/// with `virtual_stream_id` without re-encoding `items` or `tail`.
///
/// Used by `GuestBridgeGate` (`AC-24`) so the Tier-3 guest never observes raw `host_stream_id`s.
/// Returns `Ok(Some((host_stream_id, rewritten_bytes)))` for arm `0` (`Ok`),
/// or `Ok(None)` for `AppError` / `ContractRejected` arms that carry no `stream_id`.
pub fn virtualize_stream_reply_id(
    wire_bytes: &[u8],
    virtual_stream_id: u64,
) -> Result<Option<(u64, Vec<u8>)>, StreamError> {
    let Some((&arm, mut cursor)) = wire_bytes.split_first() else {
        return Err(StreamError::FramingOverflow);
    };
    if arm != 0 {
        return Ok(None);
    }
    let mut host_id = 0u64;
    let mut shift = 0u32;
    let mut found = false;
    for i in 0..10 {
        let Some((&b, rest)) = cursor.split_first() else {
            return Err(StreamError::FramingOverflow);
        };
        cursor = rest;
        let low = (b & 0x7F) as u64;
        if shift == 63 && low > 1 {
            return Err(StreamError::FramingOverflow);
        }
        host_id |= low << shift;
        if (b & 0x80) == 0 {
            found = true;
            break;
        }
        shift += 7;
        if i == 9 {
            return Err(StreamError::FramingOverflow);
        }
    }
    if !found {
        return Err(StreamError::FramingOverflow);
    }
    let mut out = Vec::with_capacity(1 + 10 + cursor.len());
    out.push(0x00);
    let mut v = virtual_stream_id;
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
    out.extend_from_slice(cursor);
    Ok(Some((host_id, out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    #[test]
    fn mid_batch_app_error_preserves_preceding_items_and_closes_stream() {
        let mut cursor = 0u32;
        let mut peek = None;
        let mut buf = [0u8; MAX_STREAM_CHUNK_WIRE_BYTES];
        let (chunk, wire_len) = pack_stream_batch::<u32, String, _>(
            0x1_0000_0001,
            0,
            4,
            &mut peek,
            || {
                let c = cursor;
                cursor += 1;
                if c < 2 {
                    Some(Ok(100 + c))
                } else {
                    Some(Err(String::from("fault_at_2")))
                }
            },
            &mut buf,
        )
        .expect("pack mid-batch error");

        assert!(wire_len > 0 && wire_len <= MAX_STREAM_CHUNK_WIRE_BYTES);
        assert_eq!(chunk.items, alloc::vec![100, 101]);
        assert_eq!(chunk.tail, StreamTail::AppErr(String::from("fault_at_2")));
        assert!(chunk.tail.is_terminal());
    }

    #[test]
    fn frame_ceiling_defers_overflow_item_to_peek_slot_without_dropping() {
        let mut emitted = 0usize;
        let mut peek: Option<Result<Vec<u8>, ()>> = None;
        let mut buf = [0u8; MAX_STREAM_CHUNK_WIRE_BYTES];
        let (chunk1, len1) = pack_stream_batch::<Vec<u8>, (), _>(
            7,
            0,
            8,
            &mut peek,
            || {
                if emitted >= 5 {
                    None
                } else {
                    emitted += 1;
                    Some(Ok(alloc::vec![0x42u8; 1_000]))
                }
            },
            &mut buf,
        )
        .expect("first batch");
        assert!(len1 <= MAX_STREAM_CHUNK_WIRE_BYTES);
        assert_eq!(chunk1.items.len(), 3); // 3 * 1000 fits <= 3712, 4th deferred
        assert_eq!(chunk1.tail, StreamTail::Continues);
        assert!(peek.is_some());

        let (chunk2, len2) = pack_stream_batch::<Vec<u8>, (), _>(
            7,
            3,
            8,
            &mut peek,
            || {
                if emitted >= 5 {
                    None
                } else {
                    emitted += 1;
                    Some(Ok(alloc::vec![0x42u8; 1_000]))
                }
            },
            &mut buf,
        )
        .expect("second batch");
        assert!(len2 <= MAX_STREAM_CHUNK_WIRE_BYTES);
        assert_eq!(chunk2.items.len(), 2);
        assert_eq!(chunk2.tail, StreamTail::Done);
        assert!(peek.is_none());
    }

    #[test]
    fn overflowing_app_err_tail_preserves_valid_items_and_delivers_error_next_pull() {
        let mut step = 0usize;
        let mut peek: Option<Result<Vec<u8>, Vec<u8>>> = None;
        let mut buf = [0u8; 256];
        let (chunk1, len1) = pack_stream_batch::<Vec<u8>, Vec<u8>, _>(
            9,
            0,
            4,
            &mut peek,
            || {
                step += 1;
                match step {
                    1 => Some(Ok(alloc::vec![0xAAu8; 100])),
                    2 => Some(Ok(alloc::vec![0xBBu8; 100])),
                    3 => Some(Err(alloc::vec![0xEEu8; 120])), // overflows 256B when added to 200B of items!
                    _ => None,
                }
            },
            &mut buf,
        )
        .expect("must preserve valid items instead of returning FramingOverflow");
        assert!(len1 <= 256);
        assert_eq!(chunk1.items.len(), 2);
        assert_eq!(chunk1.tail, StreamTail::Continues);
        assert!(peek.is_some());

        let (chunk2, len2) = pack_stream_batch::<Vec<u8>, Vec<u8>, _>(
            9,
            2,
            4,
            &mut peek,
            || None,
            &mut buf,
        )
        .expect("second pull delivers deferred AppErr");
        assert!(len2 <= 256);
        assert!(chunk2.items.is_empty());
        assert_eq!(chunk2.tail, StreamTail::AppErr(alloc::vec![0xEEu8; 120]));
        assert!(peek.is_none());
    }
}
