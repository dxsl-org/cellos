// SPDX-License-Identifier: Apache-2.0
//! Multiplexed non-blocking Varlink (`/run/cellos/c2c.sock`) <-> `C2CB` v1 bridge.
//!
//! Preserves strict FIFO ordering on each individual client Unix socket while
//! multiplexing up to [`MAX_CLIENT_CONNS`] (`32`) concurrent clients out-of-order
//! across `request_id: u64`, credit-pacing `"more": true` streams, and driving
//! `"upgrade": true` bulk transfers with `BulkCredit (14)`, `FIN_TX` half-close,
//! and `BulkAbort (15)` on abrupt client disconnect.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};

use wire::c2c_guest_bridge::{
    C2cbFrame, C2cbKind, C2cbStreamDecoder, C2CB_FLAG_FIN_TX, C2CB_FLAG_UPGRADED,
};
use wire::c2c_schema::{
    InterfaceDescriptor, MethodDescriptor, EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
};
use wire::c2c_upgrade::MAX_FRAMED_BULK_CHUNK_BYTES;

use crate::sysfs_port::is_peer_fully_closed;
use crate::transcode::{decode_c2cb_stream_reply, decode_c2cb_unary_reply, prepare_c2cb_call};
use crate::varlink::{
    handle_org_varlink_service, parse_varlink_request, VarlinkReply, ERR_C2C_UNCERTAIN,
    ERR_INVALID_PARAM, MAX_VARLINK_MSG_BYTES, VARLINK_SERVICE_IFACE,
};

/// Hard ceiling on simultaneous Unix client connections (`/run/cellos/c2c.sock`).
pub const MAX_CLIENT_CONNS: usize = 32;
/// Maximum pipelined NUL-delimited Varlink calls buffered on a single client socket.
pub const MAX_PIPELINED_REQS: usize = 8;
/// Credit window (`1..=8` items) used for `"more": true` server streams.
pub const DEFAULT_STREAM_CREDIT: u16 = 4;
/// Initial host->guest byte window (`16 KiB`) granted on `BulkOpen`.
pub const INITIAL_BULK_CREDIT: u16 = 16_384;
/// Replenishment batch (`4 KiB`) for `C2cbKind::BulkCredit (14)`.
pub const BULK_CREDIT_BATCH: usize = 4_096;
/// Per-client buffered TX cap (`128 KiB`) across all modes.
pub const MAX_CLIENT_TX_BUF: usize = 128 * 1024;
/// Global outbound `C2CB` transport queue cap (`256 KiB`) for backpressure.
pub const MAX_TRANSPORT_TX_BUF: usize = 256 * 1024;
/// Maximum stalled flush steps for a `closing` client before forceful reap (H-3).
const MAX_CLOSING_STALL_STEPS: u16 = 500;
/// Default C2C call deadline forwarded to Host VMM (`5_000 ms`).
pub const DEFAULT_DEADLINE_MS: u32 = 5_000;

/// Non-blocking byte-stream abstraction over `/dev/hvcN` or a test `UnixStream`.
pub trait C2cbTransport {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize>;
}

impl C2cbTransport for File {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read(buf)
    }

    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write(buf)
    }
}

impl C2cbTransport for UnixStream {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read(buf)
    }

    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write(buf)
    }
}

enum ClientMode {
    Idle,
    AwaitingUnary {
        request_id: u64,
        iface: &'static InterfaceDescriptor,
        method: &'static MethodDescriptor,
    },
    Streaming {
        request_id: u64,
        iface: &'static InterfaceDescriptor,
        method: &'static MethodDescriptor,
        awaiting_pull_reply: bool,
        remote_continues: bool,
    },
    AwaitingBulkHandshake {
        request_id: u64,
        iface: &'static InterfaceDescriptor,
        method: &'static MethodDescriptor,
    },
    UpgradedBulk {
        request_id: u64,
        service_id: u16,
        export_id: u16,
        handshake_bytes_remaining: usize,
        pending_credit_to_grant: usize,
        host_credit_avail: usize,
        guest_fin_tx: bool,
        host_fin_tx: bool,
        host_shutdown_sent: bool,
    },
}

impl ClientMode {
    fn active_request_id(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::AwaitingUnary { request_id, .. }
            | Self::Streaming { request_id, .. }
            | Self::AwaitingBulkHandshake { request_id, .. }
            | Self::UpgradedBulk { request_id, .. } => Some(*request_id),
        }
    }

    fn is_bulk_or_awaiting_bulk(&self) -> bool {
        matches!(
            self,
            Self::AwaitingBulkHandshake { .. } | Self::UpgradedBulk { .. }
        )
    }
}

struct ClientConn {
    stream: UnixStream,
    rx_buf: Vec<u8>,
    tx_buf: Vec<u8>,
    tx_pos: usize,
    pending_reqs: VecDeque<Vec<u8>>,
    peer_eof: bool,
    /// Graceful close after draining queued error/final TX bytes (bounded by `closing_stall_steps`).
    closing: bool,
    closing_stall_steps: u16,
    /// Unconditional immediate drop (discard remaining TX and reap immediately).
    dead: bool,
    mode: ClientMode,
}

impl ClientConn {
    fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            rx_buf: Vec::with_capacity(512),
            tx_buf: Vec::with_capacity(512),
            tx_pos: 0,
            pending_reqs: VecDeque::new(),
            peer_eof: false,
            closing: false,
            closing_stall_steps: 0,
            dead: false,
            mode: ClientMode::Idle,
        })
    }

    fn tx_is_empty(&self) -> bool {
        self.tx_pos >= self.tx_buf.len()
    }

    fn tx_pending_len(&self) -> usize {
        self.tx_buf.len().saturating_sub(self.tx_pos)
    }

    fn queue_tx(&mut self, bytes: &[u8]) {
        if self.tx_is_empty() {
            self.tx_buf.clear();
            self.tx_pos = 0;
        }
        self.tx_buf.extend_from_slice(bytes);
    }

    fn queue_reply(&mut self, reply: &VarlinkReply) {
        let encoded = reply.encode_nul_terminated();
        self.queue_tx(&encoded);
    }
}

/// Event-loop multiplexer bridging `/run/cellos/c2c.sock` to one `C2CB` v1 transport.
pub struct GuestBridgeMux<T: C2cbTransport> {
    listener: UnixListener,
    transport: T,
    exported: Vec<&'static InterfaceDescriptor>,
    clients: Vec<ClientConn>,
    next_request_id: u64,
    active_tx_frame: Vec<u8>,
    active_tx_pos: usize,
    transport_tx_queue: VecDeque<Vec<u8>>,
    transport_tx_queued_bytes: usize,
    decoder: C2cbStreamDecoder,
}

impl<T: C2cbTransport> GuestBridgeMux<T> {
    pub fn new(
        listener: UnixListener,
        transport: T,
        exported: Vec<&'static InterfaceDescriptor>,
    ) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            transport,
            exported,
            clients: Vec::with_capacity(MAX_CLIENT_CONNS),
            next_request_id: 1,
            active_tx_frame: Vec::new(),
            active_tx_pos: 0,
            transport_tx_queue: VecDeque::new(),
            transport_tx_queued_bytes: 0,
            decoder: C2cbStreamDecoder::new(),
        })
    }

    #[cfg(test)]
    pub fn active_clients(&self) -> usize {
        self.clients.len()
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        id
    }

    fn transport_tx_pending_bytes(&self) -> usize {
        self.active_tx_frame
            .len()
            .saturating_sub(self.active_tx_pos)
            .saturating_add(self.transport_tx_queued_bytes)
    }

    fn transport_tx_backpressured(&self) -> bool {
        self.transport_tx_pending_bytes() >= MAX_TRANSPORT_TX_BUF
    }

    fn queue_c2cb_frame(&mut self, frame: &C2cbFrame) {
        if let Ok(bytes) = frame.encode() {
            let len = bytes.len();
            if self.active_tx_pos >= self.active_tx_frame.len()
                && self.transport_tx_queue.is_empty()
            {
                self.active_tx_frame = bytes;
                self.active_tx_pos = 0;
            } else {
                self.transport_tx_queued_bytes = self.transport_tx_queued_bytes.saturating_add(len);
                self.transport_tx_queue.push_back(bytes);
            }
        }
    }

    /// Execute one non-blocking multiplexer pass across listener, clients, and `C2CB` transport.
    /// Returns `true` if any I/O or state transition occurred.
    pub fn step(&mut self) -> bool {
        let mut did_work = false;
        did_work |= self.accept_new_clients();
        did_work |= self.read_from_transport();
        did_work |= self.pump_clients();
        did_work |= self.flush_transport_tx();
        self.reap_finished_clients();
        did_work
    }

    fn accept_new_clients(&mut self) -> bool {
        let mut accepted = false;
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    accepted = true;
                    if self.clients.len() >= MAX_CLIENT_CONNS {
                        // Fail-closed at 32 concurrent clients: drop excess socket immediately.
                        drop(stream);
                        continue;
                    }
                    if let Ok(conn) = ClientConn::new(stream) {
                        self.clients.push(conn);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        accepted
    }

    fn load_next_tx_frame(&mut self) -> bool {
        if self.active_tx_pos < self.active_tx_frame.len() {
            return true;
        }
        self.active_tx_frame.clear();
        self.active_tx_pos = 0;
        if let Some(next) = self.transport_tx_queue.pop_front() {
            self.transport_tx_queued_bytes =
                self.transport_tx_queued_bytes.saturating_sub(next.len());
            self.active_tx_frame = next;
            return true;
        }
        false
    }

    fn flush_transport_tx(&mut self) -> bool {
        let mut wrote_any = false;
        while self.load_next_tx_frame() {
            match self
                .transport
                .try_write(&self.active_tx_frame[self.active_tx_pos..])
            {
                Ok(0) => break,
                Ok(n) => {
                    self.active_tx_pos += n;
                    wrote_any = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.on_transport_reset_inner(true);
                    break;
                }
            }
        }
        if self.active_tx_pos >= self.active_tx_frame.len() {
            self.active_tx_frame.clear();
            self.active_tx_pos = 0;
        }
        wrote_any
    }

    fn read_from_transport(&mut self) -> bool {
        let mut scratch = [0u8; 4096];
        let mut did_work = false;
        loop {
            match self.transport.try_read(&mut scratch) {
                Ok(0) => {
                    // Underlying transport closed/reset: surface Uncertain to any active calls.
                    if self
                        .clients
                        .iter()
                        .any(|c| c.mode.active_request_id().is_some())
                    {
                        self.on_transport_reset_inner(true);
                        did_work = true;
                    }
                    break;
                }
                Ok(n) => {
                    did_work = true;
                    if self.decoder.push_bytes(&scratch[..n]).is_err() {
                        self.on_transport_reset_inner(false);
                        break;
                    }
                    let mut err_steps = 0usize;
                    loop {
                        match self.decoder.pop_frame() {
                            Ok(Some(frame)) => self.dispatch_host_frame(frame),
                            Ok(None) => break,
                            Err(_) => {
                                // H-4: `pop_frame()` already resynced to the next `"C2CB"` magic;
                                // keep decoding valid frames without resetting transport TX!
                                err_steps += 1;
                                if err_steps >= 16 {
                                    break;
                                }
                            }
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.on_transport_reset_inner(true);
                    break;
                }
            }
        }
        did_work
    }

    /// Clear partial `C2CB` state and answer all in-flight RPCs with `org.cellos.c2c.Uncertain`.
    #[allow(dead_code)]
    pub fn on_transport_reset(&mut self) {
        self.on_transport_reset_inner(false);
    }

    fn on_transport_reset_inner(&mut self, hard_disconnect: bool) {
        self.decoder.reset();
        self.transport_tx_queue.clear();
        self.transport_tx_queued_bytes = 0;
        // H-4: Never truncate an already partially-written outbound frame on a soft reset;
        // only drop `active_tx_frame` if it hasn't started writing yet or the transport closed.
        if hard_disconnect || self.active_tx_pos == 0 {
            self.active_tx_frame.clear();
            self.active_tx_pos = 0;
        }
        let uncertain = VarlinkReply::err(
            ERR_C2C_UNCERTAIN,
            vec![(
                "reason".to_string(),
                crate::varlink::JsonValue::String("VirtIO transport reset".to_string()),
            )],
        );
        for client in &mut self.clients {
            match client.mode {
                ClientMode::Idle => {}
                ClientMode::AwaitingUnary { .. }
                | ClientMode::Streaming { .. }
                | ClientMode::AwaitingBulkHandshake { .. } => {
                    client.queue_reply(&uncertain);
                    client.mode = ClientMode::Idle;
                }
                ClientMode::UpgradedBulk { .. } => {
                    // Upgraded byte stream cannot inject JSON mid-stream; drop connection so
                    // client observes abrupt close before complete payload rather than clean EOF.
                    client.dead = true;
                    client.mode = ClientMode::Idle;
                }
            }
        }
    }

    fn dispatch_host_frame(&mut self, frame: C2cbFrame) {
        let req_id = frame.header.request_id;
        let Some(client_idx) = self
            .clients
            .iter()
            .position(|c| c.mode.active_request_id() == Some(req_id))
        else {
            return;
        };

        let mut extra_frame: Option<C2cbFrame> = None;
        let mut to_queue_tx: Vec<u8> = Vec::new();
        {
            let client = &mut self.clients[client_idx];
            let current_tx_pending = client.tx_pending_len();
            match &mut client.mode {
                ClientMode::Idle => {}
                ClientMode::AwaitingUnary { iface, method, .. } => {
                    let reply = decode_c2cb_unary_reply(iface, method, &frame);
                    to_queue_tx.extend_from_slice(&reply.encode_nul_terminated());
                    client.mode = ClientMode::Idle;
                }
                ClientMode::Streaming {
                    iface,
                    method,
                    awaiting_pull_reply,
                    remote_continues,
                    ..
                } => {
                    *awaiting_pull_reply = false;
                    let (replies, continues) = decode_c2cb_stream_reply(iface, method, &frame);
                    for rep in &replies {
                        to_queue_tx.extend_from_slice(&rep.encode_nul_terminated());
                    }
                    *remote_continues = continues;
                    if !continues {
                        client.mode = ClientMode::Idle;
                    }
                }
                ClientMode::AwaitingBulkHandshake {
                    request_id,
                    iface,
                    method,
                } => {
                    let rid = *request_id;
                    let sid = iface.service_id;
                    let eid = method.export_id;
                    let reply = decode_c2cb_unary_reply(iface, method, &frame);
                    let is_ok_upgrade = reply.error.is_none()
                        && (frame.header.flags & C2CB_FLAG_UPGRADED) != 0
                        && frame.header.kind == C2cbKind::ReplyOk;
                    let encoded = reply.encode_nul_terminated();
                    let handshake_len = current_tx_pending + encoded.len();
                    to_queue_tx.extend_from_slice(&encoded);
                    if is_ok_upgrade {
                        let host_credit = frame.header.credit as usize;
                        client.mode = ClientMode::UpgradedBulk {
                            request_id: rid,
                            service_id: sid,
                            export_id: eid,
                            handshake_bytes_remaining: handshake_len,
                            pending_credit_to_grant: 0,
                            host_credit_avail: host_credit,
                            guest_fin_tx: false,
                            host_fin_tx: false,
                            host_shutdown_sent: false,
                        };
                    } else {
                        client.mode = ClientMode::Idle;
                    }
                }
                ClientMode::UpgradedBulk {
                    request_id,
                    service_id,
                    export_id,
                    host_credit_avail,
                    host_fin_tx,
                    ..
                } => match frame.header.kind {
                    C2cbKind::BulkChunk => {
                        if current_tx_pending.saturating_add(frame.payload.len())
                            > MAX_CLIENT_TX_BUF
                        {
                            client.dead = true;
                            extra_frame = C2cbFrame::new(
                                C2cbKind::BulkAbort,
                                C2CB_FLAG_UPGRADED,
                                *request_id,
                                *service_id,
                                *export_id,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok();
                        } else {
                            if !frame.payload.is_empty() {
                                to_queue_tx.extend_from_slice(&frame.payload);
                            }
                            if (frame.header.flags & C2CB_FLAG_FIN_TX) != 0 {
                                *host_fin_tx = true;
                            }
                        }
                    }
                    C2cbKind::BulkCredit => {
                        *host_credit_avail =
                            host_credit_avail.saturating_add(frame.header.credit as usize);
                    }
                    C2cbKind::BulkAbort | C2cbKind::ReplyRefused | C2cbKind::ReplyUncertain => {
                        client.dead = true;
                    }
                    _ => {}
                },
            }
            if !to_queue_tx.is_empty() {
                if current_tx_pending.saturating_add(to_queue_tx.len()) > MAX_CLIENT_TX_BUF {
                    if let ClientMode::Streaming {
                        request_id, iface, ..
                    } = client.mode
                    {
                        extra_frame = C2cbFrame::new(
                            C2cbKind::StreamCancel,
                            0,
                            request_id,
                            iface.service_id,
                            EXPORT_ID_STREAM_CANCEL,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok();
                    }
                    client.mode = ClientMode::Idle;
                    client.dead = true;
                } else {
                    client.queue_tx(&to_queue_tx);
                }
            }
        }
        if let Some(f) = extra_frame {
            self.queue_c2cb_frame(&f);
        }
    }

    fn pump_clients(&mut self) -> bool {
        let mut did_work = false;
        let mut outbound_frames: Vec<C2cbFrame> = Vec::new();

        for idx in 0..self.clients.len() {
            // 1. Flush pending TX bytes to this client's Unix socket.
            if !self.clients[idx].tx_is_empty() && !self.clients[idx].dead {
                let mut write_failed = false;
                let mut drained_total = 0usize;
                while self.clients[idx].tx_pos < self.clients[idx].tx_buf.len() {
                    let conn = &mut self.clients[idx];
                    let slice = &conn.tx_buf[conn.tx_pos..];
                    match conn.stream.write(slice) {
                        Ok(0) => break,
                        Ok(n) => {
                            conn.tx_pos += n;
                            drained_total += n;
                            did_work = true;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => {
                            write_failed = true;
                            break;
                        }
                    }
                }
                if self.clients[idx].tx_is_empty() {
                    self.clients[idx].tx_buf.clear();
                    self.clients[idx].tx_pos = 0;
                }

                if write_failed {
                    self.handle_abrupt_client_drop(idx, &mut outbound_frames);
                    continue;
                }

                // H-3: Bound graceful close drain so a stalled reader that sent an oversized
                // message cannot pin a connection slot forever.
                if self.clients[idx].closing && !self.clients[idx].tx_is_empty() {
                    if drained_total == 0 {
                        self.clients[idx].closing_stall_steps =
                            self.clients[idx].closing_stall_steps.saturating_add(1);
                        if self.clients[idx].closing_stall_steps >= MAX_CLOSING_STALL_STEPS {
                            self.clients[idx].dead = true;
                            continue;
                        }
                    } else {
                        self.clients[idx].closing_stall_steps = 0;
                    }
                }

                // Account drained bytes for `UpgradedBulk` window replenishment (`BulkCredit`).
                if drained_total > 0 {
                    if let ClientMode::UpgradedBulk {
                        request_id,
                        service_id,
                        export_id,
                        handshake_bytes_remaining,
                        pending_credit_to_grant,
                        host_fin_tx,
                        ..
                    } = &mut self.clients[idx].mode
                    {
                        let hs_take = (*handshake_bytes_remaining).min(drained_total);
                        *handshake_bytes_remaining -= hs_take;
                        let bulk_drained = drained_total - hs_take;
                        *pending_credit_to_grant += bulk_drained;

                        if !*host_fin_tx && *pending_credit_to_grant >= BULK_CREDIT_BATCH {
                            let grant = (*pending_credit_to_grant).min(u16::MAX as usize);
                            *pending_credit_to_grant -= grant;
                            if let Ok(cf) = C2cbFrame::new(
                                C2cbKind::BulkCredit,
                                C2CB_FLAG_UPGRADED,
                                *request_id,
                                *service_id,
                                *export_id,
                                grant as u16,
                                0,
                                Vec::new(),
                            ) {
                                outbound_frames.push(cf);
                            }
                        }
                    }
                }
            }

            // 2. If `UpgradedBulk` has drained all host->guest bytes after `host_fin_tx`,
            //    propagate half-close (`shutdown(SHUT_WR)`) to the guest Unix socket.
            if self.clients[idx].tx_is_empty() && !self.clients[idx].dead {
                if let ClientMode::UpgradedBulk {
                    host_fin_tx: true,
                    host_shutdown_sent,
                    ..
                } = &mut self.clients[idx].mode
                {
                    if !*host_shutdown_sent {
                        *host_shutdown_sent = true;
                        let _ = self.clients[idx].stream.shutdown(Shutdown::Write);
                        did_work = true;
                    }
                }
            }

            // 3. Read incoming bytes from the client's Unix socket.
            if !self.clients[idx].peer_eof
                && !self.clients[idx].dead
                && !self.clients[idx].closing
            {
                let is_bulk = self.clients[idx].mode.is_bulk_or_awaiting_bulk();
                let rx_cap = if is_bulk {
                    MAX_FRAMED_BULK_CHUNK_BYTES * 2
                } else {
                    MAX_VARLINK_MSG_BYTES + 2
                };
                if self.clients[idx].rx_buf.len() < rx_cap {
                    let mut scratch = [0u8; 4096];
                    let max_read = (rx_cap - self.clients[idx].rx_buf.len()).min(scratch.len());
                    match self.clients[idx].stream.read(&mut scratch[..max_read]) {
                        Ok(0) => {
                            self.clients[idx].peer_eof = true;
                            did_work = true;
                            self.on_client_read_eof(idx, &mut outbound_frames);
                        }
                        Ok(n) => {
                            self.clients[idx].rx_buf.extend_from_slice(&scratch[..n]);
                            did_work = true;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(_) => {
                            self.handle_abrupt_client_drop(idx, &mut outbound_frames);
                            continue;
                        }
                    }
                }
            }

            if self.clients[idx].dead || self.clients[idx].closing {
                continue;
            }

            // 4. Extract NUL-delimited JSON calls when NOT in bulk mode.
            if !self.clients[idx].mode.is_bulk_or_awaiting_bulk() {
                while self.clients[idx].pending_reqs.len() < MAX_PIPELINED_REQS {
                    if let Some(nul_pos) = self.clients[idx].rx_buf.iter().position(|&b| b == 0) {
                        if nul_pos > MAX_VARLINK_MSG_BYTES {
                            let err = VarlinkReply::err(
                                ERR_INVALID_PARAM,
                                vec![(
                                    "parameter".to_string(),
                                    crate::varlink::JsonValue::String("message_len".to_string()),
                                )],
                            );
                            self.clients[idx].queue_reply(&err);
                            self.clients[idx].rx_buf.clear();
                            self.clients[idx].closing = true;
                            break;
                        }
                        let msg = self.clients[idx].rx_buf[..nul_pos].to_vec();
                        self.clients[idx].rx_buf.drain(..=nul_pos);
                        // Parse structurally instead of raw substring matching so `"upgrade"`
                        // inside parameter strings or `"upgrade": false` never breaks pipelining.
                        let asks_upgrade =
                            matches!(parse_varlink_request(&msg), Ok(ref parsed) if parsed.upgrade);
                        self.clients[idx].pending_reqs.push_back(msg);
                        did_work = true;
                        if asks_upgrade {
                            break;
                        }
                    } else {
                        if self.clients[idx].rx_buf.len() > MAX_VARLINK_MSG_BYTES {
                            let err = VarlinkReply::err(
                                ERR_INVALID_PARAM,
                                vec![(
                                    "parameter".to_string(),
                                    crate::varlink::JsonValue::String("message_len".to_string()),
                                )],
                            );
                            self.clients[idx].queue_reply(&err);
                            self.clients[idx].rx_buf.clear();
                            self.clients[idx].closing = true;
                        }
                        break;
                    }
                }
            }

            // 5. Advance per-client state machine (Idle -> next FIFO call, Streaming -> StreamPull,
            //    UpgradedBulk -> BulkChunk / FIN_TX).
            did_work |= self.advance_client_state(idx, &mut outbound_frames);
        }

        for frame in outbound_frames {
            self.queue_c2cb_frame(&frame);
            did_work = true;
        }
        did_work
    }

    fn on_client_read_eof(&mut self, idx: usize, outbound_frames: &mut Vec<C2cbFrame>) {
        let fd = self.clients[idx].stream.as_raw_fd();
        let full_close = is_peer_fully_closed(fd);
        let has_unsent = !self.clients[idx].rx_buf.is_empty();
        match &mut self.clients[idx].mode {
            ClientMode::Streaming {
                request_id, iface, ..
            } => {
                // Only cancel on full socket disconnect (`POLLHUP`); preserve clean `shutdown(SHUT_WR)`
                // where the client still reads the remaining stream replies.
                if full_close {
                    if let Ok(cf) = C2cbFrame::new(
                        C2cbKind::StreamCancel,
                        0,
                        *request_id,
                        iface.service_id,
                        EXPORT_ID_STREAM_CANCEL,
                        0,
                        0,
                        Vec::new(),
                    ) {
                        outbound_frames.push(cf);
                    }
                    self.clients[idx].mode = ClientMode::Idle;
                    self.clients[idx].dead = true;
                }
            }
            ClientMode::UpgradedBulk {
                request_id,
                service_id,
                export_id,
                guest_fin_tx,
                host_fin_tx,
                ..
            } => {
                // Distinguish clean half-close `shutdown(SHUT_WR)` (peer still reading)
                // from full socket close / `SIGKILL` (`POLLHUP`). On full close, ALWAYS tear
                // down so buffered unsendable upload bytes can never leak the client slot!
                if full_close {
                    if !*host_fin_tx || has_unsent {
                        if let Ok(af) = C2cbFrame::new(
                            C2cbKind::BulkAbort,
                            C2CB_FLAG_UPGRADED,
                            *request_id,
                            *service_id,
                            *export_id,
                            0,
                            0,
                            Vec::new(),
                        ) {
                            outbound_frames.push(af);
                        }
                    } else if !*guest_fin_tx {
                        if let Ok(bf) = C2cbFrame::new(
                            C2cbKind::BulkChunk,
                            C2CB_FLAG_UPGRADED | C2CB_FLAG_FIN_TX,
                            *request_id,
                            *service_id,
                            *export_id,
                            0,
                            0,
                            Vec::new(),
                        ) {
                            outbound_frames.push(bf);
                        }
                    }
                    self.clients[idx].rx_buf.clear();
                    self.clients[idx].mode = ClientMode::Idle;
                    self.clients[idx].dead = true;
                }
            }
            _ => {}
        }
    }

    fn handle_abrupt_client_drop(&mut self, idx: usize, outbound_frames: &mut Vec<C2cbFrame>) {
        match self.clients[idx].mode {
            ClientMode::Streaming {
                request_id, iface, ..
            } => {
                if let Ok(cf) = C2cbFrame::new(
                    C2cbKind::StreamCancel,
                    0,
                    request_id,
                    iface.service_id,
                    EXPORT_ID_STREAM_CANCEL,
                    0,
                    0,
                    Vec::new(),
                ) {
                    outbound_frames.push(cf);
                }
            }
            ClientMode::UpgradedBulk {
                request_id,
                service_id,
                export_id,
                ..
            } => {
                if let Ok(af) = C2cbFrame::new(
                    C2cbKind::BulkAbort,
                    C2CB_FLAG_UPGRADED,
                    request_id,
                    service_id,
                    export_id,
                    0,
                    0,
                    Vec::new(),
                ) {
                    outbound_frames.push(af);
                }
            }
            _ => {}
        }
        self.clients[idx].mode = ClientMode::Idle;
        self.clients[idx].dead = true;
    }

    fn advance_client_state(&mut self, idx: usize, outbound_frames: &mut Vec<C2cbFrame>) -> bool {
        let mut progressed = false;

        // Backpressure: pause emitting new work while client TX or transport TX is saturated.
        let tx_saturated =
            self.transport_tx_backpressured() || self.clients[idx].tx_pending_len() >= MAX_CLIENT_TX_BUF / 2;

        // A) If `Idle`, dispatch the next FIFO request on this connection.
        while matches!(self.clients[idx].mode, ClientMode::Idle) && !tx_saturated {
            if self.transport_tx_backpressured()
                || self.clients[idx].tx_pending_len() >= MAX_CLIENT_TX_BUF / 2
            {
                break;
            }
            let Some(raw_msg) = self.clients[idx].pending_reqs.pop_front() else {
                break;
            };
            progressed = true;
            let req = match parse_varlink_request(&raw_msg) {
                Ok(r) => r,
                Err(reason) => {
                    let rep = VarlinkReply::err(
                        ERR_INVALID_PARAM,
                        vec![(
                            "parameter".to_string(),
                            crate::varlink::JsonValue::String(reason.to_string()),
                        )],
                    );
                    self.clients[idx].queue_reply(&rep);
                    continue;
                }
            };

            // Built-in `org.varlink.service` introspection is served locally.
            if let Some(short) = req
                .method
                .strip_prefix(VARLINK_SERVICE_IFACE)
                .and_then(|s| s.strip_prefix('.'))
            {
                if !req.oneway {
                    let rep = handle_org_varlink_service(short, &req.parameters, &self.exported);
                    self.clients[idx].queue_reply(&rep);
                }
                continue;
            }

            let req_id = self.alloc_request_id();
            match prepare_c2cb_call(
                &req,
                &self.exported,
                req_id,
                DEFAULT_STREAM_CREDIT,
                INITIAL_BULK_CREDIT,
                DEFAULT_DEADLINE_MS,
            ) {
                Ok(prepared) => {
                    outbound_frames.push(prepared.frame);
                    if req.oneway {
                        // Varlink `oneway`: fire-and-forget, zero reply written to client socket.
                    } else if req.more {
                        self.clients[idx].mode = ClientMode::Streaming {
                            request_id: req_id,
                            iface: prepared.iface,
                            method: prepared.method,
                            awaiting_pull_reply: true,
                            remote_continues: true,
                        };
                    } else if req.upgrade {
                        self.clients[idx].mode = ClientMode::AwaitingBulkHandshake {
                            request_id: req_id,
                            iface: prepared.iface,
                            method: prepared.method,
                        };
                    } else {
                        self.clients[idx].mode = ClientMode::AwaitingUnary {
                            request_id: req_id,
                            iface: prepared.iface,
                            method: prepared.method,
                        };
                    }
                }
                Err(err_reply) => {
                    if !req.oneway {
                        self.clients[idx].queue_reply(&err_reply);
                    }
                }
            }
        }

        // B) Credit-paced `StreamPull`: ONLY emit when previous batch has completely drained
        //    and outbound C2CB transport is not backpressured!
        if self.clients[idx].tx_is_empty() && !self.transport_tx_backpressured() {
            if let ClientMode::Streaming {
                request_id,
                iface,
                awaiting_pull_reply,
                remote_continues,
                ..
            } = &mut self.clients[idx].mode
            {
                if !*awaiting_pull_reply && *remote_continues {
                    *awaiting_pull_reply = true;
                    if let Ok(pf) = C2cbFrame::new(
                        C2cbKind::StreamPull,
                        0,
                        *request_id,
                        iface.service_id,
                        EXPORT_ID_STREAM_PULL,
                        DEFAULT_STREAM_CREDIT,
                        DEFAULT_DEADLINE_MS,
                        Vec::new(),
                    ) {
                        outbound_frames.push(pf);
                        progressed = true;
                    }
                }
            }
        }

        // C) `UpgradedBulk` guest->host pumping & half-close `FIN_TX` / completion.
        let mut bulk_completed = false;
        let tx_empty = self.clients[idx].tx_is_empty();
        let transport_bp = self.transport_tx_backpressured();
        {
            let ClientConn {
                rx_buf,
                peer_eof,
                mode,
                ..
            } = &mut self.clients[idx];
            if let ClientMode::UpgradedBulk {
                request_id,
                service_id,
                export_id,
                host_credit_avail,
                guest_fin_tx,
                host_fin_tx,
                ..
            } = mode
            {
                while !transport_bp && !rx_buf.is_empty() && *host_credit_avail > 0 {
                    let take = rx_buf
                        .len()
                        .min(MAX_FRAMED_BULK_CHUNK_BYTES)
                        .min(*host_credit_avail);
                    let chunk: Vec<u8> = rx_buf.drain(..take).collect();
                    *host_credit_avail -= take;
                    let fin_now = *peer_eof && rx_buf.is_empty();
                    let mut flags = C2CB_FLAG_UPGRADED;
                    if fin_now {
                        flags |= C2CB_FLAG_FIN_TX;
                        *guest_fin_tx = true;
                    }
                    if let Ok(bf) = C2cbFrame::new(
                        C2cbKind::BulkChunk,
                        flags,
                        *request_id,
                        *service_id,
                        *export_id,
                        0,
                        0,
                        chunk,
                    ) {
                        outbound_frames.push(bf);
                        progressed = true;
                    }
                }

                // If client wrote upload bytes on a credit=0 (`ProviderToCaller`) upgraded
                // stream and then half-closed or closed, abort cleanly rather than wedging
                // `rx_buf` and leaking the `ClientConn` slot forever!
                if *peer_eof && !rx_buf.is_empty() && *host_credit_avail == 0 {
                    if let Ok(af) = C2cbFrame::new(
                        C2cbKind::BulkAbort,
                        C2CB_FLAG_UPGRADED,
                        *request_id,
                        *service_id,
                        *export_id,
                        0,
                        0,
                        Vec::new(),
                    ) {
                        outbound_frames.push(af);
                    }
                    rx_buf.clear();
                    bulk_completed = true;
                }

                // Clean `shutdown(SHUT_WR)` with empty rx_buf -> send 0-byte `FIN_TX` frame once.
                if !bulk_completed && *peer_eof && rx_buf.is_empty() && !*guest_fin_tx {
                    *guest_fin_tx = true;
                    if let Ok(bf) = C2cbFrame::new(
                        C2cbKind::BulkChunk,
                        C2CB_FLAG_UPGRADED | C2CB_FLAG_FIN_TX,
                        *request_id,
                        *service_id,
                        *export_id,
                        0,
                        0,
                        Vec::new(),
                    ) {
                        outbound_frames.push(bf);
                        progressed = true;
                    }
                }

                if *guest_fin_tx && *host_fin_tx && tx_empty {
                    bulk_completed = true;
                }
            }
        }
        if bulk_completed {
            self.clients[idx].mode = ClientMode::Idle;
            self.clients[idx].dead = true;
            progressed = true;
        }

        progressed
    }

    fn reap_finished_clients(&mut self) {
        self.clients.retain(|c| {
            // H-3: `dead` clients are ALWAYS reaped immediately (never stuck waiting on unflushed TX).
            if c.dead {
                return false;
            }
            if c.closing && c.tx_is_empty() {
                return false;
            }
            if c.peer_eof
                && matches!(c.mode, ClientMode::Idle)
                && c.pending_reqs.is_empty()
                && c.tx_is_empty()
            {
                return false;
            }
            true
        });
    }
}
