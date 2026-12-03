//! Batched guest L2 requests (`wire::l2_batch`): many frames per IPC.
//!
//! A guest's frames cost one hypervisor→net round trip each with `L2Send` and
//! `L2Recv`; under nested virtualization that round trip, not the wire, bounds
//! the guest's throughput. The batches move a virtqueue notify's worth of TX
//! frames inline, and up to a 64 KiB client Grant of RX frames per call.

extern crate alloc;

use alloc::vec::Vec;
use wire::ipc::NetResponse;
use wire::l2_batch::{self, RecvRequest, RECV_GRANT_BYTES};
use wire::proto::net::NetError;

use super::{port_error_code, report_port_refusal, send_typed};
use super::{L2_RECV_REQUESTS, L2_SEND_REQUESTS};
use crate::bridge_ports::PortError;
use crate::interface::VirtioNetDevice;
use crate::socket_table::SocketOwner;

/// Serve `buf` when it is a raw L2 batch request (already admitted with the
/// L2 right); `false` for anything else.
pub(super) fn handle_batch(
    buf: &[u8],
    sender: usize,
    owner: SocketOwner,
    device: &mut VirtioNetDevice,
) -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if let Some(records) = l2_batch::send_records(buf) {
        L2_SEND_REQUESTS.fetch_add(1, Relaxed);
        match send_batch(device, owner, records) {
            Ok(response) => send_typed(sender, response),
            Err(error) => {
                report_port_refusal("L2 batch source", error);
                send_typed(sender, NetResponse::Err(port_error_code(error)));
            }
        }
        return true;
    }
    if !l2_batch::is_batch(buf) {
        return false;
    }
    L2_RECV_REQUESTS.fetch_add(1, Relaxed);
    let Some(request) = RecvRequest::decode(buf) else {
        send_typed(sender, NetResponse::Err(NetError::Failure as u8));
        return true;
    };
    if let Err(error) = device.open_port(owner, request.guest_mac) {
        report_port_refusal("L2 batch port", error);
        send_typed(sender, NetResponse::Err(port_error_code(error)));
        return true;
    }
    let response = recv_batch(device, owner, sender, request.grant, request.max_frames);
    send_typed(sender, response);
    true
}

/// Admit and queue the leading frames of `records`. A refused source ends the
/// batch with its error when it is the first frame; otherwise the reply counts
/// the frames queued before it.
fn send_batch(
    device: &mut VirtioNetDevice,
    owner: SocketOwner,
    records: &[u8],
) -> Result<NetResponse<'static>, PortError> {
    let mut count = 0u16;
    let mut bytes = 0u32;
    for frame in l2_batch::frames(records) {
        if let Err(error) = device.admit_port_tx(owner, frame) {
            if count == 0 {
                return Err(error);
            }
            break;
        }
        if !device.queue_guest_tx(frame) {
            break;
        }
        count += 1;
        bytes += l2_batch::record_len(frame.len()) as u32;
    }
    Ok(NetResponse::Frames { count, bytes })
}

/// Up to `max_frames` frames of `owner`'s port as records, staged and copied
/// to the start of the caller's Grant `grant` in one owner-checked copy.
///
/// The port is not refilled from the driver here: a driver command is IPC of
/// its own and would end this request's caller context, after which the
/// kernel no longer resolves the requester's Grant. The turn's pump drains the
/// driver before every receive, so this request sees what had arrived by then.
fn recv_batch(
    device: &mut VirtioNetDevice,
    owner: SocketOwner,
    sender: usize,
    grant: u64,
    max_frames: u16,
) -> NetResponse<'static> {
    const EMPTY: NetResponse<'static> = NetResponse::Frames { count: 0, bytes: 0 };
    let largest = RECV_GRANT_BYTES - l2_batch::HEADER;
    if max_frames == 0 {
        return EMPTY;
    }
    let Some(first) = device.pop_port_rx_within(owner, largest) else {
        return EMPTY;
    };
    let mut staged = Vec::new();
    if staged.try_reserve_exact(RECV_GRANT_BYTES).is_err() {
        return NetResponse::Err(NetError::Busy as u8);
    }
    staged.resize(RECV_GRANT_BYTES, 0);
    let mut used = 0usize;
    // An out-of-range frame could never be delivered: it is skipped, not
    // put back.
    let mut count = u16::from(l2_batch::push(&mut staged, &mut used, &first));
    while count < max_frames {
        let room = (RECV_GRANT_BYTES - used).saturating_sub(l2_batch::HEADER);
        let Some(frame) = device.pop_port_rx_within(owner, room) else {
            break;
        };
        count += u16::from(l2_batch::push(&mut staged, &mut used, &frame));
    }
    if count > 0
        && !ostd::syscall::sys_grant_copy_from_slice_owned_by(
            grant as usize,
            sender,
            &staged[..used],
        )
    {
        return NetResponse::Err(NetError::Failure as u8);
    }
    NetResponse::Frames {
        count,
        bytes: used as u32,
    }
}
