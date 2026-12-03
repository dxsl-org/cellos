//! `OP_RX_BATCH`: every frame the device has ready, in one request.
//!
//! One `OP_RX` per frame made the net service pay a full IPC round trip for
//! each received frame; under nested virtualization that round trip, not the
//! wire, bounded a guest's download. The batch stages the ready frames as
//! `wire::l2_batch` records and copies them into the net service's Grant in
//! one owner-checked copy.

extern crate alloc;

use crate::{NicDevice, FRAME_MAX};
use alloc::vec::Vec;
use wire::l2_batch;
use wire::proto::nic::{NicStatus, RX_BATCH_GRANT_BYTES, RX_BATCH_REPLY_LEN, RX_BATCH_REQUEST_LEN};

/// Serve `[OP_RX_BATCH][grant u64]` from the net service `owner`: reply
/// `[status][count u16][bytes u32]` in `out`, returning its length.
pub(crate) fn serve<D: NicDevice>(dev: &mut D, owner: usize, data: &[u8], out: &mut [u8]) -> usize {
    let Some(grant) = data
        .get(1..RX_BATCH_REQUEST_LEN)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_le_bytes)
    else {
        out[0] = NicStatus::Failed as u8;
        return 1;
    };
    let delivered = drain(dev, |records| {
        ostd::syscall::sys_grant_copy_from_slice_owned_by(grant as usize, owner, records)
    });
    let (status, (count, bytes)) = match delivered {
        Some(moved) => (NicStatus::Ok, moved),
        None => (NicStatus::Failed, (0, 0)),
    };
    out[0] = status as u8;
    out[1..3].copy_from_slice(&count.to_le_bytes());
    out[3..RX_BATCH_REPLY_LEN].copy_from_slice(&bytes.to_le_bytes());
    RX_BATCH_REPLY_LEN
}

/// One frame from the device into `frame`; its length, 0 when none is ready.
fn receive<D: NicDevice>(dev: &mut D, frame: &mut [u8; FRAME_MAX]) -> usize {
    dev.recv(&mut frame[..D::MAX_TX]).min(D::MAX_TX)
}

/// Receive every ready frame that fits a batch and hand the records to
/// `deliver`. `Some((count, bytes))` once delivered (`(0, 0)`: nothing was
/// ready, `deliver` not called); `None` when staging or `deliver` failed, and
/// the frames taken from the device are lost. A frame no record can carry is
/// dropped.
fn drain<D: NicDevice>(dev: &mut D, deliver: impl FnOnce(&[u8]) -> bool) -> Option<(u16, u32)> {
    let mut frame = [0u8; FRAME_MAX];
    let mut len = receive(dev, &mut frame);
    if len == 0 {
        return Some((0, 0));
    }
    // Staged only once a frame is ready: an idle poll costs no allocation.
    let mut staged = Vec::new();
    staged.try_reserve_exact(RX_BATCH_GRANT_BYTES).ok()?;
    staged.resize(RX_BATCH_GRANT_BYTES, 0);
    let mut used = 0usize;
    let mut count = 0u16;
    loop {
        count += u16::from(l2_batch::push(&mut staged, &mut used, &frame[..len]));
        // The next frame is taken from the device only when any frame fits.
        if RX_BATCH_GRANT_BYTES - used < l2_batch::record_len(D::MAX_TX) {
            break;
        }
        len = receive(dev, &mut frame);
        if len == 0 {
            break;
        }
    }
    (count == 0 || deliver(&staged[..used])).then_some((count, used as u32))
}

#[cfg(test)]
mod tests {
    use super::drain;
    use crate::{NicDevice, Probe};
    use std::collections::VecDeque;
    use types::ViResult;
    use wire::l2_batch::frames;

    /// A device with frames ready to receive.
    struct Ready(VecDeque<Vec<u8>>);

    impl NicDevice for Ready {
        const TAG: &'static str = "[ready]";
        const VENDOR: u16 = 0;
        const QUERY_IDS: &'static [u16] = &[];
        const ABSENT_LINE: Option<&'static str> = None;
        type Identity = ();
        type Error = ();

        fn classify(_: u16, _: u16) -> Option<()> {
            None
        }
        fn identity_name(_: &()) -> &'static str {
            "ready"
        }
        fn init(_: &Probe, _: ()) -> Result<Self, ()> {
            Err(())
        }
        fn bind_detail(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("ready")
        }
        fn mac(&self) -> [u8; 6] {
            [2, 0, 0, 0, 0, 1]
        }
        fn send(&mut self, _: &[u8]) -> ViResult<()> {
            Ok(())
        }
        fn recv(&mut self, out: &mut [u8]) -> usize {
            let Some(frame) = self.0.pop_front() else {
                return 0;
            };
            out[..frame.len()].copy_from_slice(&frame);
            frame.len()
        }
    }

    fn ready(frames: impl IntoIterator<Item = Vec<u8>>) -> Ready {
        Ready(frames.into_iter().collect())
    }

    #[test]
    fn a_batch_takes_every_ready_frame_and_an_idle_poll_delivers_nothing() {
        let mut dev = ready([vec![1; 60], vec![2; 1514], vec![3; 64]]);
        let mut delivered = Vec::new();
        let count = drain(&mut dev, |records| {
            delivered.extend(frames(records).map(<[u8]>::to_vec));
            true
        });
        let records = 60 + 1514 + 64 + 3 * 2;
        assert_eq!(count, Some((3, records)));
        assert_eq!(delivered, [vec![1; 60], vec![2; 1514], vec![3; 64]]);
        assert_eq!(
            drain(&mut dev, |_| panic!("nothing to deliver")),
            Some((0, 0))
        );
    }

    #[test]
    fn a_failed_delivery_is_reported() {
        let mut dev = ready([vec![1; 60]]);
        assert_eq!(drain(&mut dev, |_| false), None);
    }

    #[test]
    fn a_full_batch_leaves_the_rest_on_the_device() {
        let mut dev = ready((0..60).map(|i| vec![i as u8; 1514]));
        let (first, bytes) = drain(&mut dev, |_| true).unwrap();
        assert!(first > 0 && first < 60, "{first}");
        assert!(bytes as usize <= wire::proto::nic::RX_BATCH_GRANT_BYTES);
        let (second, _) = drain(&mut dev, |_| true).unwrap();
        assert_eq!(first + second, 60, "nothing taken and lost");
    }
}
