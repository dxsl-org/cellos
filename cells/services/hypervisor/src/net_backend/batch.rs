//! Many guest frames per net service request (`wire::l2_batch`).
//!
//! Under nested virtualization a hypervisor→net round trip costs far more than
//! moving a frame, so one per frame bounded the guest at about 2 MiB/s. Sends
//! gather a virtqueue notify's frames inline in one request; receives take up
//! to a 64 KiB Grant of frames per request.

extern crate alloc;

use alloc::vec::Vec;
use ostd::ipc::IpcError;
use wire::ipc::{NetResponse, IPC_BUF_SIZE};
use wire::l2_batch::{self, OP_SEND};
#[cfg(target_arch = "x86_64")]
use wire::l2_batch::{RecvRequest, RECV_GRANT_BYTES};

use super::{poisons, Connection, BACKEND_TIMEOUT_TICKS};

/// Record bytes one send request carries: the IPC buffer less the opcode and
/// the identity trailer the kernel reserves at the end of the receiver's buffer.
const SEND_BYTES: usize = IPC_BUF_SIZE - abi::caller_identity::CALLER_IDENTITY_LEN - 1;
/// `GrantShare` permission: the net service only writes the Grant.
#[cfg(target_arch = "x86_64")]
const WRITE_ONLY: u8 = 1;

/// The Grant batched receives land in and the net service tid it is shared with.
#[cfg(target_arch = "x86_64")]
pub struct RxGrant {
    id: usize,
    shared_with: usize,
}

/// Guest frames gathered into one send request.
pub struct SendBatch {
    /// `[OP_SEND][records]`.
    request: Vec<u8>,
}

impl SendBatch {
    pub fn new() -> Self {
        let mut request = Vec::with_capacity(1 + SEND_BYTES);
        request.push(OP_SEND);
        Self { request }
    }

    /// Add `frame`, sending the frames gathered so far first when it would not
    /// fit. `false` when the frame cannot be carried (out of range) or a flush
    /// it needed failed.
    pub fn push(&mut self, connection: &mut Connection, frame: &[u8]) -> bool {
        let record = l2_batch::record_len(frame.len());
        if self.request.len() - 1 + record > SEND_BYTES && !self.flush(connection) {
            return false;
        }
        let mut used = self.request.len() - 1;
        self.request.resize(1 + used + record, 0);
        if !l2_batch::push(&mut self.request[1..], &mut used, frame) {
            self.request.truncate(1 + used);
            return false;
        }
        true
    }

    /// Send the gathered frames; `true` when every one was queued (or none
    /// was gathered). The batch is empty afterwards either way.
    pub fn flush(&mut self, connection: &mut Connection) -> bool {
        if self.request.len() == 1 {
            return true;
        }
        let gathered = l2_batch::frames(&self.request[1..]).count();
        let queued = send(connection, &self.request);
        self.request.truncate(1);
        queued == Some(gathered)
    }
}

/// One send request; the frames the service queued, `None` on failure. As
/// with `transmit`, only an accepted send ends a pending recovery.
fn send(connection: &mut Connection, request: &[u8]) -> Option<usize> {
    if connection.force_unavailable_once {
        connection.force_unavailable_once = false;
        return None;
    }
    let active_tid = connection.active_tid()?;
    let mut reply = [0u8; IPC_BUF_SIZE];
    let result = exchange(active_tid, request, &mut reply);
    match result {
        Ok(NetResponse::Frames { count, .. }) => {
            // Once: "did the guest's frames leave the guest" is asked on an
            // interactive image too (`[net-bridge] first guest RX` answers the
            // other direction).
            static FIRST: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !FIRST.swap(true, core::sync::atomic::Ordering::Relaxed) {
                ostd::io::println(&alloc::format!(
                    "[hv-net-tx] first batch: {count} frame(s) queued by tid={active_tid}"
                ));
            }
            if connection.recovery_pending {
                #[cfg(feature = "hostile-backend-recovery")]
                ostd::io::println(&alloc::format!(
                    "[hv-backend-fault-host] recovered service=net new_tid={active_tid}"
                ));
                connection.recovery_pending = false;
            }
            Some(usize::from(count))
        }
        other => {
            report_once("send", &other);
            fail(connection, active_tid, &other);
            None
        }
    }
}

/// Up to `max_frames` frames for the guest as `wire::l2_batch` records, or
/// `None` when nothing is queued or the request failed.
#[cfg(target_arch = "x86_64")]
pub fn receive(connection: &mut Connection, max_frames: u16) -> Option<Vec<u8>> {
    let active_tid = connection.active_tid()?;
    let grant = rx_grant(connection, active_tid)?;
    let request = RecvRequest {
        guest_mac: connection.guest_mac,
        max_frames,
        grant: grant as u64,
    };
    let mut reply = [0u8; IPC_BUF_SIZE];
    match exchange(active_tid, &request.encode(), &mut reply) {
        Ok(NetResponse::Frames { count: 0, .. }) => None,
        Ok(NetResponse::Frames { bytes, .. }) => {
            let bytes = usize::try_from(bytes)
                .ok()
                .filter(|&b| b <= RECV_GRANT_BYTES)?;
            let mut records = alloc::vec![0u8; bytes];
            (ostd::syscall::sys_grant_copy_to_slice(grant, &mut records) == Some(bytes))
                .then_some(records)
        }
        other => {
            report_once("receive", &other);
            if matches!(other, Err(IpcError::Indeterminate)) {
                // The service took the request and may still write the Grant
                // after this returns: never reuse it. It stays allocated, so
                // no late write reaches memory handed to anyone else.
                connection.rx_grant = None;
            }
            fail(connection, active_tid, &other);
            None
        }
    }
}

/// The receive Grant, allocated on first use and shared with `active_tid`
/// whenever the service changed since it was last shared.
#[cfg(target_arch = "x86_64")]
fn rx_grant(connection: &mut Connection, active_tid: usize) -> Option<usize> {
    if connection.rx_grant.is_none() {
        let id = ostd::syscall::sys_grant_alloc(RECV_GRANT_BYTES)?;
        connection.rx_grant = Some(RxGrant { id, shared_with: 0 });
    }
    let grant = connection.rx_grant.as_mut()?;
    if grant.shared_with != active_tid {
        if !ostd::syscall::sys_grant_share(grant.id, active_tid, WRITE_ONLY) {
            return None;
        }
        grant.shared_with = active_tid;
    }
    Some(grant.id)
}

fn exchange<'r>(
    tid: usize,
    request: &[u8],
    reply: &'r mut [u8],
) -> Result<NetResponse<'r>, IpcError> {
    let bytes = ostd::ipc::call_bytes(tid, request, reply, BACKEND_TIMEOUT_TICKS)?;
    wire::ipc::decode(bytes).map_err(|_| IpcError::Decode)
}

fn fail(connection: &mut Connection, tid: usize, result: &Result<NetResponse<'_>, IpcError>) {
    let poison = matches!(result, Err(error) if poisons(error));
    connection.mark_unavailable(tid, poison);
}

/// Once per direction: why the guest's batched traffic failed, as the
/// single-frame path reports its first `L2Send` failure.
fn report_once(direction: &str, result: &Result<NetResponse<'_>, IpcError>) {
    use core::sync::atomic::{AtomicBool, Ordering};
    static SEND: AtomicBool = AtomicBool::new(false);
    static RECEIVE: AtomicBool = AtomicBool::new(false);
    let flag = if direction == "send" { &SEND } else { &RECEIVE };
    if !flag.swap(true, Ordering::Relaxed) {
        ostd::io::println(&alloc::format!(
            "[hv-net] first batched {direction} failure: {}",
            super::l2_status(result)
        ));
    }
}
