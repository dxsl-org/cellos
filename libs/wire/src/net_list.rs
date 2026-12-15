//! Socket listing for `netstat`/`ss`: one raw net-service request.
//!
//! The typed `NetRequest` discriminants end at 0x14 and raw TLS takes 0x15
//! and 0x30-0x32, L2 batches 0x40-0x41; this request is told apart by its
//! first byte, [`OP_LIST`] (ABI record 41).
//!
//! Request: `[OP_LIST][after u32 LE]` (5 B): the sockets whose id is above
//! `after`, in id order; 0 starts the listing.
//!
//! Reply: `NetResponse::Data(page)`, where a page is `[next u32 LE][count u8]`
//! followed by `count` [`Record`]s of [`RECORD_LEN`] bytes. `next` is the
//! `after` of the following page, 0 once the table is exhausted. A page holds
//! at most [`PAGE_RECORDS`] records. `NetResponse::Err` for a malformed
//! request.
//!
//! Visibility is the service's: a caller sees its own sockets and every
//! listener (an open port is visible from the network anyway); other Cells'
//! connections only in a service built with the `dev-netstat-all` feature.

/// Raw request opcode.
pub const OP_LIST: u8 = 0x42;
/// Bytes of a request.
pub const REQUEST_LEN: usize = 5;
/// Bytes of a page header.
pub const HEADER_LEN: usize = 5;
/// Bytes of one record.
pub const RECORD_LEN: usize = 28;
/// Records in one page (3589 bytes: inside one IPC message).
pub const PAGE_RECORDS: usize = 128;

/// [`Record::proto`]: a TCP socket.
pub const PROTO_TCP: u8 = 1;
/// [`Record::proto`]: a UDP socket.
pub const PROTO_UDP: u8 = 2;
/// [`Record::state`] of a UDP socket (it has no connection state).
pub const STATE_UDP: u8 = 0xFF;
/// [`Record::flags`]: the socket belongs to the caller's Cell incarnation.
pub const FLAG_OWN: u8 = 1 << 0;

/// One socket. `state` is the net service's TCP state byte (`0x00` Closed …
/// `0x0A` Listen) or [`STATE_UDP`]. An unknown address is `0.0.0.0`, an
/// unknown port 0. `owner_cell` is the owning Cell's id, 0 when unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub proto: u8,
    pub state: u8,
    pub flags: u8,
    pub local_addr: [u8; 4],
    pub local_port: u16,
    pub remote_addr: [u8; 4],
    pub remote_port: u16,
    pub recv_queue: u16,
    pub send_queue: u16,
    pub owner_cell: u64,
}

impl Record {
    /// The record's wire bytes.
    pub fn encode(&self) -> [u8; RECORD_LEN] {
        let mut out = [0u8; RECORD_LEN];
        out[0] = self.proto;
        out[1] = self.state;
        out[2] = self.flags;
        out[4..8].copy_from_slice(&self.local_addr);
        out[8..10].copy_from_slice(&self.local_port.to_le_bytes());
        out[10..14].copy_from_slice(&self.remote_addr);
        out[14..16].copy_from_slice(&self.remote_port.to_le_bytes());
        out[16..18].copy_from_slice(&self.recv_queue.to_le_bytes());
        out[18..20].copy_from_slice(&self.send_queue.to_le_bytes());
        out[20..28].copy_from_slice(&self.owner_cell.to_le_bytes());
        out
    }

    /// `None` for a short buffer.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b = bytes.get(..RECORD_LEN)?;
        let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        Some(Self {
            proto: b[0],
            state: b[1],
            flags: b[2],
            local_addr: [b[4], b[5], b[6], b[7]],
            local_port: u16_at(8),
            remote_addr: [b[10], b[11], b[12], b[13]],
            remote_port: u16_at(14),
            recv_queue: u16_at(16),
            send_queue: u16_at(18),
            owner_cell: u64::from_le_bytes([
                b[20], b[21], b[22], b[23], b[24], b[25], b[26], b[27],
            ]),
        })
    }
}

/// The request for the page after socket id `after`.
pub fn encode_request(after: u32) -> [u8; REQUEST_LEN] {
    let mut out = [0u8; REQUEST_LEN];
    out[0] = OP_LIST;
    out[1..].copy_from_slice(&after.to_le_bytes());
    out
}

/// Whether `request` is a listing request (whatever its length).
pub fn is_list(request: &[u8]) -> bool {
    request.first() == Some(&OP_LIST)
}

/// The `after` of a listing request; `None` for another opcode, a request
/// shorter than [`REQUEST_LEN`] or one with a nonzero byte past it. Raw IPC
/// carries no byte count, so a service sees the zero-padded receive window.
pub fn decode_request(request: &[u8]) -> Option<u32> {
    if request.len() < REQUEST_LEN
        || !is_list(request)
        || request[REQUEST_LEN..].iter().any(|&b| b != 0)
    {
        return None;
    }
    Some(u32::from_le_bytes([
        request[1], request[2], request[3], request[4],
    ]))
}

/// Append the page header; records follow with [`Record::encode`].
pub fn page_header(next: u32, count: u8) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[..4].copy_from_slice(&next.to_le_bytes());
    out[4] = count;
    out
}

/// `(next, records)` of a page; `None` when the header is short, `count`
/// exceeds [`PAGE_RECORDS`] or the records do not fill exactly `count` slots.
pub fn decode_page(page: &[u8]) -> Option<(u32, impl Iterator<Item = Record> + '_)> {
    let header = page.get(..HEADER_LEN)?;
    let next = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let count = header[4] as usize;
    let body = &page[HEADER_LEN..];
    if count > PAGE_RECORDS || body.len() != count * RECORD_LEN {
        return None;
    }
    Some((
        next,
        body.as_chunks::<RECORD_LEN>()
            .0
            .iter()
            .filter_map(|chunk| Record::decode(chunk)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_pages_round_trip() {
        let record = Record {
            proto: PROTO_TCP,
            state: 0x03,
            flags: FLAG_OWN,
            local_addr: [10, 0, 2, 15],
            local_port: 22,
            remote_addr: [10, 0, 2, 2],
            remote_port: 51000,
            recv_queue: 7,
            send_queue: 4096,
            owner_cell: 0x0102_0304_0506_0708,
        };
        assert_eq!(Record::decode(&record.encode()), Some(record));
        let mut page = page_header(9, 2).to_vec();
        page.extend_from_slice(&record.encode());
        page.extend_from_slice(&Record::default().encode());
        let (next, records) = decode_page(&page).expect("page");
        assert_eq!(next, 9);
        assert_eq!(
            records.collect::<alloc::vec::Vec<_>>(),
            [record, Record::default()]
        );
    }

    #[test]
    fn malformed_requests_and_pages_are_refused() {
        assert_eq!(decode_request(&encode_request(77)), Some(77));
        assert_eq!(decode_request(&[OP_LIST, 1, 0, 0]), None, "short");
        assert_eq!(
            decode_request(&[OP_LIST, 1, 0, 0, 0, 0, 0]),
            Some(1),
            "zero-padded window"
        );
        assert_eq!(
            decode_request(&[OP_LIST, 1, 0, 0, 0, 0, 9]),
            None,
            "trailing bytes"
        );
        assert_eq!(decode_request(&[0x41, 0, 0, 0, 0]), None);
        assert!(decode_page(&[0, 0, 0]).is_none(), "short header");
        let mut page = page_header(0, 1).to_vec();
        page.extend_from_slice(&[0; RECORD_LEN - 1]);
        assert!(decode_page(&page).is_none(), "short record");
        assert!(decode_page(&page_header(0, PAGE_RECORDS as u8 + 1)).is_none());
        assert!(PAGE_RECORDS * RECORD_LEN + HEADER_LEN + 16 < crate::ipc::IPC_BUF_SIZE);
    }

    #[test]
    fn the_opcode_stays_off_every_other_net_request_byte() {
        // Typed requests end at 0x14; raw TLS uses 0x15 and 0x30-0x32; L2 batches 0x40-0x41.
        for byte in (0..=0x15).chain(0x30..=0x32).chain(0x40..=0x41) {
            assert!(!is_list(&[byte]), "{byte:#x}");
        }
        assert!(!crate::l2_batch::is_batch(&[OP_LIST]));
    }
}
