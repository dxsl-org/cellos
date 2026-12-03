//! Batched guest L2 requests to the net service: many Ethernet frames per IPC
//! where `NetRequest::L2Send` / `L2Recv` move one.
//!
//! Raw requests, told from a `NetRequest` (discriminants up to 0x14) and from
//! raw TLS (`proto::tls`, 0x15 and 0x30-0x32) by their first byte:
//! - `[OP_SEND][records]`: queue every frame, as `L2Send` admits one; the
//!   reply does not wait for the NIC driver.
//! - `[OP_RECV][guest_mac 6][max_frames u16 LE][grant u64 LE]` (17 B): up to
//!   `max_frames` frames for the caller's port, written as records to the start
//!   of Grant `grant`, which the caller owns and shared with the service.
//!
//! Both reply `NetResponse::Frames { count, bytes }` (frames and record bytes
//! moved) or `NetResponse::Err`, and need the L2 right.
//!
//! Records: `[len u16 LE][len bytes]` back to back, `len` in
//! [`MIN_FRAME`]`..=`[`MAX_FRAME`]. A reader stops at the first record that is
//! out of range or runs past the buffer, so a short or hostile buffer yields
//! only the whole, well-formed frames before it.

/// Raw request opcode: frames to send, inline.
pub const OP_SEND: u8 = 0x40;
/// Raw request opcode: frames to receive, into a Grant.
pub const OP_RECV: u8 = 0x41;
/// Smallest frame carried: an Ethernet header.
pub const MIN_FRAME: usize = 14;
/// Largest frame carried: 1500 bytes of payload and the header.
pub const MAX_FRAME: usize = 1514;
/// Bytes of a record's length prefix.
pub const HEADER: usize = 2;
/// Size of the Grant an [`OP_RECV`] caller provides.
pub const RECV_GRANT_BYTES: usize = 64 * 1024;

/// An [`OP_RECV`] request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecvRequest {
    pub guest_mac: [u8; 6],
    pub max_frames: u16,
    pub grant: u64,
}

impl RecvRequest {
    pub const LEN: usize = 17;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0] = OP_RECV;
        out[1..7].copy_from_slice(&self.guest_mac);
        out[7..9].copy_from_slice(&self.max_frames.to_le_bytes());
        out[9..17].copy_from_slice(&self.grant.to_le_bytes());
        out
    }

    /// `None` for another opcode or a short frame.
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let frame = frame.get(..Self::LEN)?;
        if frame[0] != OP_RECV {
            return None;
        }
        Some(Self {
            guest_mac: frame[1..7].try_into().ok()?,
            max_frames: u16::from_le_bytes([frame[7], frame[8]]),
            grant: u64::from_le_bytes(frame[9..17].try_into().ok()?),
        })
    }
}

/// The records of an [`OP_SEND`] request; `None` for another opcode.
pub fn send_records(request: &[u8]) -> Option<&[u8]> {
    match request.split_first() {
        Some((&OP_SEND, records)) => Some(records),
        _ => None,
    }
}

/// Whether `request` is one of this module's raw requests.
pub fn is_batch(request: &[u8]) -> bool {
    matches!(request.first(), Some(&OP_SEND | &OP_RECV))
}

/// Append `frame` to `buf[*used..]` as one record. `false`, with nothing
/// written, when the frame is out of range or the record does not fit.
pub fn push(buf: &mut [u8], used: &mut usize, frame: &[u8]) -> bool {
    if !(MIN_FRAME..=MAX_FRAME).contains(&frame.len()) {
        return false;
    }
    let end = *used + HEADER + frame.len();
    let Some(record) = buf.get_mut(*used..end) else {
        return false;
    };
    record[..HEADER].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    record[HEADER..].copy_from_slice(frame);
    *used = end;
    true
}

/// Bytes `frame` takes as a record.
pub const fn record_len(frame: usize) -> usize {
    HEADER + frame
}

/// The whole, well-formed frames of `buf`, in order.
pub fn frames(buf: &[u8]) -> Frames<'_> {
    Frames { rest: buf }
}

/// Iterator returned by [`frames`].
pub struct Frames<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Frames<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let len = u16::from_le_bytes(self.rest.get(..HEADER)?.try_into().ok()?) as usize;
        if !(MIN_FRAME..=MAX_FRAME).contains(&len) {
            self.rest = &[];
            return None;
        }
        let Some(frame) = self.rest.get(HEADER..HEADER + len) else {
            self.rest = &[];
            return None;
        };
        self.rest = &self.rest[HEADER + len..];
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        frames, is_batch, push, record_len, send_records, RecvRequest, MAX_FRAME, OP_SEND,
    };

    #[test]
    fn records_round_trip_and_a_full_buffer_refuses_without_writing() {
        let mut buf = [0u8; 100];
        let mut used = 0;
        assert!(push(&mut buf, &mut used, &[1; 20]));
        assert!(push(&mut buf, &mut used, &[2; 60]));
        assert_eq!(used, record_len(20) + record_len(60));
        assert!(!push(&mut buf, &mut used, &[3; 20]), "does not fit");
        assert_eq!(used, 84, "nothing written");
        assert!(
            !push(&mut buf, &mut used, &[4; 10]),
            "shorter than a header"
        );
        let mut big = [0u8; 2000];
        let mut big_used = 0;
        assert!(!push(&mut big, &mut big_used, &[5; MAX_FRAME + 1]));

        let got: Vec<&[u8]> = frames(&buf[..used]).collect();
        assert_eq!(got, [&[1u8; 20][..], &[2u8; 60][..]]);
    }

    #[test]
    fn raw_requests_round_trip_and_stay_off_typed_and_tls_bytes() {
        let request = RecvRequest {
            guest_mac: [0x52, 0x54, 0, 0xAA, 0xBB, 0xCC],
            max_frames: 40,
            grant: 0x1234_5000,
        };
        let frame = request.encode();
        assert_eq!(RecvRequest::decode(&frame), Some(request));
        assert_eq!(RecvRequest::decode(&frame[..16]), None, "short");
        assert!(is_batch(&frame) && is_batch(&[OP_SEND]));
        assert_eq!(send_records(&[OP_SEND, 1, 2]), Some(&[1u8, 2][..]));
        assert_eq!(send_records(&frame), None);
        // Typed requests end at 0x14; raw TLS uses 0x15 and 0x30-0x32.
        for byte in (0..=0x15).chain(0x30..=0x32) {
            assert!(!is_batch(&[byte]), "{byte:#x}");
        }
    }

    #[test]
    fn a_reader_stops_at_the_first_malformed_record() {
        let mut buf = [0u8; 64];
        let mut used = 0;
        assert!(push(&mut buf, &mut used, &[7; 20]));
        // A length past the buffer, then a valid-looking record after it.
        buf[used..used + 2].copy_from_slice(&500u16.to_le_bytes());
        assert_eq!(frames(&buf[..used + 30]).count(), 1);
        // A length below the minimum.
        buf[used..used + 2].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(frames(&buf).count(), 1);
        assert_eq!(frames(&[]).count(), 0);
        assert_eq!(frames(&[20]).count(), 0, "half a header");
    }
}
