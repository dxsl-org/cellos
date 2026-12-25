// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Single-owner, zero-thread cooperative IPC HTTP/1.1 + SSE reactor for OpenTick on Cellos.
//! Multiplexes the 500 ms market ticker, up to 64 HTTP clients, and up to 16 live SSE streams
//! inside one isolated Cell without `Mutex` locks or OS thread stacks.

use alloc::{format, string::String, vec::Vec};
use opentick_core::http::{
    format_error_json, format_http_header, format_sse_event, parse_http_request, ParseOutcome,
    MAX_HEADER_BYTES, SSE_STREAM_HEADER,
};
use opentick_core::state::{AppState, Config, HttpAction, MAX_CONNECTIONS, MAX_STREAMS};
use ostd::ipc::{self, IpcOpId, IpcSubmitError, IpcTakeResult, IpcTerminal};
use ostd::syscall::{sys_get_scheduler_ticks, sys_get_time};
use ostd::MTIME_TICKS_PER_MS;
use serde::Serialize;
use wire::ipc::{net_ready, NetRequest, NetResponse, IPC_BUF_SIZE};

const TERMINAL_HTML: &[u8] = include_bytes!("../assets/terminal.html");

/// One extra slot beyond `MAX_CONNECTIONS` accepts and immediately rejects excess clients with HTTP 503.
const MAX_SLOTS: usize = MAX_CONNECTIONS + 1;
/// Reserve kernel IPC queue headroom (64 total slots per Cell).
const MAX_OPERATIONS: usize = 48;
/// Scheduler ticks are 10 ms on Cellos: 1,000 ticks = 10 s header deadline (matching upstream).
const HEADER_TIMEOUT_TICKS: u64 = 1_000;
const SEND_TIMEOUT_TICKS: u64 = 1_500;
const CLOSE_TIMEOUT_TICKS: u64 = 500;
/// 50 scheduler ticks = 500 ms market tick & SSE broadcast cadence (twice per second).
const MARKET_TICK_INTERVAL: u64 = 50;
const IDLE_WAIT_TICKS: u64 = 2;
const TCP_CHUNK: usize = 2048;
/// Synthetic epoch base so generated candle timestamps look like realistic UTC Unix seconds on bare metal.
const EPOCH_BASE_MS: u64 = 1_797_900_000_000;

type Op = IpcOpId;

enum Payload {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}

impl Payload {
    fn as_slice(&self) -> &[u8] {
        match self {
            Payload::Static(b) => b,
            Payload::Owned(v) => v.as_slice(),
        }
    }
}

struct Outbound {
    header: Vec<u8>,
    body: Payload,
    sent_header: usize,
    sent_body: usize,
}

impl Outbound {
    fn http(status: &str, content_type: &str, body: Payload, head_only: bool) -> Self {
        let len = body.as_slice().len();
        let header = format_http_header(status, content_type, len).into_bytes();
        let actual_body = if head_only {
            Payload::Static(&[])
        } else {
            body
        };
        Self {
            header,
            body: actual_body,
            sent_header: 0,
            sent_body: 0,
        }
    }

    fn json(body: String, head_only: bool) -> Self {
        Self::http(
            "200 OK",
            "application/json",
            Payload::Owned(body.into_bytes()),
            head_only,
        )
    }

    fn error(status: &str, message: &str, head_only: bool) -> Self {
        let body = format_error_json(message).into_bytes();
        Self::http(status, "application/json", Payload::Owned(body), head_only)
    }

    fn sse_frame(header: &[u8], frame: String) -> Self {
        Self {
            header: header.to_vec(),
            body: Payload::Owned(frame.into_bytes()),
            sent_header: 0,
            sent_body: 0,
        }
    }

    fn next_chunk(&self) -> Option<&[u8]> {
        if self.sent_header < self.header.len() {
            let end = self.header.len().min(self.sent_header + TCP_CHUNK);
            Some(&self.header[self.sent_header..end])
        } else {
            let body = self.body.as_slice();
            if self.sent_body < body.len() {
                let end = body.len().min(self.sent_body + TCP_CHUNK);
                Some(&body[self.sent_body..end])
            } else {
                None
            }
        }
    }

    fn advance(&mut self, written: usize) -> bool {
        if self.sent_header < self.header.len() {
            self.sent_header = (self.sent_header + written).min(self.header.len());
        } else {
            let body_len = self.body.as_slice().len();
            self.sent_body = (self.sent_body + written).min(body_len);
        }
        self.sent_header == self.header.len() && self.sent_body == self.body.as_slice().len()
    }
}

#[derive(Clone, Copy)]
enum NetStep {
    Read,
    Write,
    Close,
}

enum Phase {
    Reading,
    Writing,
    Streaming { last_seq: u64 },
    Closing,
}

struct Connection {
    cap: u32,
    phase: Phase,
    pending: Option<(Op, NetStep)>,
    ready: u8,
    deadline: u64,
    request: Vec<u8>,
    outbound: Option<Outbound>,
    disconnected: bool,
    close_retries: u8,
}

impl Connection {
    fn new(cap: u32, now_ticks: u64) -> Self {
        Self {
            cap,
            phase: Phase::Reading,
            pending: None,
            ready: 0,
            deadline: now_ticks + HEADER_TIMEOUT_TICKS,
            request: Vec::with_capacity(512),
            outbound: None,
            disconnected: false,
            close_retries: 0,
        }
    }

    fn respond(&mut self, out: Outbound, now_ticks: u64) {
        if self.disconnected {
            self.phase = Phase::Closing;
            return;
        }
        self.request = Vec::new();
        self.outbound = Some(out);
        self.phase = Phase::Writing;
        self.ready |= net_ready::WRITE;
        self.deadline = now_ticks + SEND_TIMEOUT_TICKS;
    }

    fn start_sse(&mut self, initial_last_seq: u64, first_frame: String, now_ticks: u64) {
        if self.disconnected {
            self.phase = Phase::Closing;
            return;
        }
        self.request = Vec::new();
        self.outbound = Some(Outbound::sse_frame(
            SSE_STREAM_HEADER.as_bytes(),
            first_frame,
        ));
        self.phase = Phase::Streaming {
            last_seq: initial_last_seq,
        };
        self.ready |= net_ready::WRITE;
        self.deadline = now_ticks + SEND_TIMEOUT_TICKS;
    }

    fn interest(&self) -> u8 {
        if self.disconnected || matches!(self.phase, Phase::Closing) || self.pending.is_some() {
            return 0;
        }
        match self.phase {
            Phase::Reading => net_ready::READ,
            Phase::Writing => net_ready::WRITE,
            Phase::Streaming { .. } => {
                if self.outbound.is_some() {
                    net_ready::WRITE
                } else {
                    net_ready::EOF
                }
            }
            Phase::Closing => 0,
        }
    }

    fn on_disconnect(&mut self) {
        self.disconnected = true;
        self.ready = 0;
        self.outbound = None;
        self.phase = Phase::Closing;
    }
}

fn send_net<T: Serialize>(peer: usize, req: &T) -> Result<Op, IpcSubmitError> {
    let mut bytes = [0u8; IPC_BUF_SIZE];
    let encoded = wire::ipc::encode(req, &mut bytes).map_err(|_| IpcSubmitError::InvalidRequest)?;
    ipc::submit(peer, encoded)
}

fn take_op(op: Op, reply: &mut [u8; IPC_BUF_SIZE]) -> Option<Result<&[u8], IpcTerminal>> {
    match ipc::take(op, reply) {
        Ok(IpcTakeResult::Pending) => None,
        Ok(IpcTakeResult::Terminal {
            status: IpcTerminal::Reply,
            len,
        }) if len <= reply.len() => Some(Ok(&reply[..len])),
        Ok(IpcTakeResult::Terminal { status, .. }) => Some(Err(status)),
        Err(_) => Some(Err(IpcTerminal::Indeterminate)),
    }
}

fn decode_net(reply: &[u8]) -> Option<NetResponse<'_>> {
    wire::ipc::decode(reply).ok()
}

fn push_interest(out: &mut [u8; 256 * 5], used: &mut usize, cap: u32, mask: u8) {
    if *used + 5 > out.len() {
        return;
    }
    out[*used..*used + 4].copy_from_slice(&cap.to_le_bytes());
    out[*used + 4] = mask;
    *used += 5;
}

pub fn wall_ms() -> u64 {
    let mono_ms = sys_get_time() / MTIME_TICKS_PER_MS.max(1);
    EPOCH_BASE_MS.saturating_add(mono_ms)
}

pub fn listen(net: usize, port: u16) -> Option<u32> {
    let op = match send_net(net, &NetRequest::TcpListen { port }) {
        Ok(op) => op,
        Err(err) => {
            ostd::io::println(&format!("opentick: TcpListen submit refused: {err:?}"));
            return None;
        }
    };
    let mut buf = [0u8; IPC_BUF_SIZE];
    for _ in 0..500 {
        if let Some(res) = take_op(op, &mut buf) {
            return match res.ok().and_then(decode_net) {
                Some(NetResponse::CapId(cap)) => Some(cap),
                other => {
                    ostd::io::println(&format!("opentick: TcpListen failed: {other:?}"));
                    None
                }
            };
        }
        ipc::wait(10);
    }
    ostd::io::println("opentick: TcpListen timed out");
    None
}

pub struct Reactor {
    sockets: Vec<Option<Connection>>,
    listener: u32,
    net: usize,
    state: AppState,
    cfg: Config,
    accepting: Option<Op>,
    ready_op: Option<Op>,
    cursor: u16,
    outstanding: usize,
    next: usize,
    last_market_tick: u64,
}

impl Reactor {
    pub fn new(listener: u32, net: usize, state: AppState, cfg: Config) -> Self {
        let now_ticks = sys_get_scheduler_ticks().unwrap_or(0);
        Self {
            sockets: Vec::new(),
            listener,
            net,
            state,
            cfg,
            accepting: None,
            ready_op: None,
            cursor: 0,
            outstanding: 0,
            next: 0,
            last_market_tick: now_ticks,
        }
    }

    pub fn run(mut self) -> ! {
        loop {
            self.turn();
        }
    }

    fn active(&self) -> usize {
        self.sockets.iter().filter(|s| s.is_some()).count()
    }

    fn stream_count(&self) -> usize {
        self.sockets
            .iter()
            .flatten()
            .filter(|c| matches!(c.phase, Phase::Streaming { .. }) && !c.disconnected)
            .count()
    }

    fn submit_net(&mut self, req: &NetRequest<'_>) -> Result<Op, IpcSubmitError> {
        if self.outstanding >= MAX_OPERATIONS {
            return Err(IpcSubmitError::Busy);
        }
        let op = send_net(self.net, req)?;
        self.outstanding += 1;
        Ok(op)
    }

    fn turn(&mut self) {
        let now_ticks = sys_get_scheduler_ticks().unwrap_or(0);
        let mut work = false;
        let mut accept_ready = false;

        // 1. Periodic 500 ms market tick + non-blocking SSE broadcast queue.
        if now_ticks.wrapping_sub(self.last_market_tick) >= MARKET_TICK_INTERVAL {
            self.last_market_tick = now_ticks;
            let t_ms = wall_ms();
            self.state.tick(t_ms);
            for conn in self.sockets.iter_mut().flatten() {
                if conn.disconnected {
                    continue;
                }
                if let Phase::Streaming { last_seq } = &mut conn.phase {
                    // Backpressure-safe: only enqueue a fresh frame when the previous frame finished draining.
                    if conn.outbound.is_none() {
                        let payload = self.state.build_stream_payload(t_ms, last_seq);
                        conn.outbound = Some(Outbound::sse_frame(&[], format_sse_event(&payload)));
                        conn.ready |= net_ready::WRITE;
                        conn.deadline = now_ticks + SEND_TIMEOUT_TICKS;
                        work = true;
                    }
                }
            }
        }

        // 2. Harvest TcpReady notifications.
        if let Some(op) = self.ready_op {
            let mut buf = [0u8; IPC_BUF_SIZE];
            if let Some(result) = take_op(op, &mut buf) {
                self.ready_op = None;
                self.outstanding -= 1;
                if let Ok(raw) = result {
                    if let Some(NetResponse::TcpReady {
                        events,
                        next_cursor,
                    }) = decode_net(raw)
                    {
                        self.cursor = next_cursor;
                        if events.len() % 5 == 0 {
                            for event in events.as_chunks::<5>().0 {
                                let cap =
                                    u32::from_le_bytes([event[0], event[1], event[2], event[3]]);
                                let flags = event[4];
                                if cap == self.listener {
                                    accept_ready |= (flags & net_ready::ACCEPT) != 0;
                                } else if let Some(c) =
                                    self.sockets.iter_mut().flatten().find(|c| c.cap == cap)
                                {
                                    c.ready |= flags;
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Accept incoming connections (with 1 fast-reject overflow slot for HTTP 503).
        if accept_ready && self.accepting.is_none() && self.active() < MAX_SLOTS {
            if let Ok(op) = self.submit_net(&NetRequest::TcpAccept {
                cap_id: self.listener,
            }) {
                self.accepting = Some(op);
                work = true;
            }
        }
        if let Some(op) = self.accepting {
            let mut buf = [0u8; IPC_BUF_SIZE];
            if let Some(res) = take_op(op, &mut buf) {
                self.accepting = None;
                self.outstanding -= 1;
                work = true;
                if let Some(NetResponse::CapId(cap)) = res.ok().and_then(decode_net) {
                    let over_limit = self.active() >= MAX_CONNECTIONS;
                    let mut conn = Connection::new(cap, now_ticks);
                    if over_limit {
                        conn.respond(
                            Outbound::error(
                                "503 Service Unavailable",
                                "Too many connections; try again shortly",
                                false,
                            ),
                            now_ticks,
                        );
                    }
                    if let Some(slot) = self.sockets.iter_mut().find(|s| s.is_none()) {
                        *slot = Some(conn);
                    } else if self.sockets.len() < MAX_SLOTS {
                        self.sockets.push(Some(conn));
                    }
                }
            }
        }

        // 4. Advance all active connections fairly in round-robin order.
        let len = self.sockets.len();
        let start = self.next;
        for offset in 0..len {
            let i = (start + offset) % len;
            let Some(mut conn) = self.sockets[i].take() else {
                continue;
            };
            work |= self.advance_conn(&mut conn, now_ticks);
            if matches!(conn.phase, Phase::Closing) && conn.pending.is_none() && conn.cap == 0 {
                // Socket capability closed cleanly.
            } else {
                self.sockets[i] = Some(conn);
            }
        }
        if len > 0 {
            self.next = (start + 1) % len;
        }

        // 5. Re-arm readiness watch if state changed.
        if work && self.ready_op.is_some() {
            let op = self.ready_op.unwrap();
            let _ = ipc::cancel(op);
            let mut buf = [0u8; IPC_BUF_SIZE];
            if take_op(op, &mut buf).is_some() {
                self.ready_op = None;
                self.outstanding -= 1;
            }
        }

        if self.ready_op.is_none() && self.outstanding < MAX_OPERATIONS {
            let mut interests = [0u8; 256 * 5];
            let mut used = 0usize;
            if self.active() < MAX_SLOTS {
                push_interest(&mut interests, &mut used, self.listener, net_ready::ACCEPT);
            }
            for c in self.sockets.iter().flatten() {
                if c.interest() == net_ready::WRITE {
                    push_interest(&mut interests, &mut used, c.cap, net_ready::WRITE);
                }
            }
            for c in self.sockets.iter().flatten() {
                let intr = c.interest();
                if intr == net_ready::READ || intr == net_ready::EOF {
                    push_interest(&mut interests, &mut used, c.cap, intr);
                }
            }
            if used > 0 {
                // Never park indefinitely inside TcpReady: wake periodically so the 500 ms market ticker runs on time.
                if let Ok(op) = self.submit_net(&NetRequest::TcpReady {
                    interests: &interests[..used],
                    cursor: self.cursor,
                    wait: false,
                }) {
                    self.ready_op = Some(op);
                }
            }
        }

        if !work {
            ipc::wait(IDLE_WAIT_TICKS);
        }
    }

    fn advance_conn(&mut self, conn: &mut Connection, now_ticks: u64) -> bool {
        // Enforce read/write timeouts (idle SSE streams without pending outbound bytes do not time out).
        let timed_out = match conn.phase {
            Phase::Reading => now_ticks >= conn.deadline,
            Phase::Writing => now_ticks >= conn.deadline,
            Phase::Streaming { .. } => conn.outbound.is_some() && now_ticks >= conn.deadline,
            Phase::Closing => false,
        };
        if timed_out && !conn.disconnected {
            if matches!(conn.phase, Phase::Reading) && conn.pending.is_none() {
                conn.respond(
                    Outbound::error(
                        "408 Request Timeout",
                        "The request took too long to arrive",
                        false,
                    ),
                    now_ticks,
                );
            } else {
                conn.on_disconnect();
            }
            if let Some((op, _)) = conn.pending {
                let _ = ipc::cancel(op);
            }
        }

        if (conn.ready & (net_ready::EOF | net_ready::ERROR)) != 0
            && !conn.disconnected
            && !matches!(conn.phase, Phase::Closing)
        {
            conn.on_disconnect();
        }

        if let Some((op, step)) = conn.pending {
            let mut reply = [0u8; IPC_BUF_SIZE];
            let mut res = take_op(op, &mut reply);
            if res.is_none() && now_ticks >= conn.deadline && matches!(step, NetStep::Close) {
                let _ = ipc::cancel(op);
                res = take_op(op, &mut reply);
            }
            if let Some(res) = res {
                conn.pending = None;
                self.outstanding -= 1;
                self.complete_net(conn, step, res.ok().and_then(decode_net), now_ticks);
                return true;
            }
            return false;
        }

        match &mut conn.phase {
            Phase::Reading if (conn.ready & net_ready::READ) != 0 => {
                conn.ready &= !net_ready::READ;
                if let Ok(op) = self.submit_net(&NetRequest::TcpRecvReady {
                    cap_id: conn.cap,
                    buf_len: 1024,
                }) {
                    conn.pending = Some((op, NetStep::Read));
                    return true;
                }
            }
            Phase::Writing | Phase::Streaming { .. } if (conn.ready & net_ready::WRITE) != 0 => {
                let Some(out) = conn.outbound.as_ref() else {
                    if matches!(conn.phase, Phase::Writing) {
                        conn.phase = Phase::Closing;
                        return true;
                    }
                    conn.ready &= !net_ready::WRITE;
                    return false;
                };
                let Some(chunk) = out.next_chunk() else {
                    conn.outbound = None;
                    if matches!(conn.phase, Phase::Writing) {
                        conn.phase = Phase::Closing;
                    }
                    return true;
                };
                match self.submit_net(&NetRequest::TcpSendReady {
                    cap_id: conn.cap,
                    data: chunk,
                }) {
                    Ok(op) => {
                        conn.pending = Some((op, NetStep::Write));
                        conn.ready &= !net_ready::WRITE;
                        return true;
                    }
                    Err(IpcSubmitError::Busy) => {}
                    Err(_) => conn.on_disconnect(),
                }
            }
            Phase::Closing => {
                if conn.cap == 0 {
                    return false;
                }
                let req = if conn.disconnected || conn.close_retries != 0 {
                    NetRequest::TcpClose { cap_id: conn.cap }
                } else {
                    NetRequest::TcpCloseGraceful { cap_id: conn.cap }
                };
                match self.submit_net(&req) {
                    Ok(op) => {
                        conn.pending = Some((op, NetStep::Close));
                        conn.deadline = now_ticks + CLOSE_TIMEOUT_TICKS;
                        return true;
                    }
                    Err(IpcSubmitError::Busy) => {}
                    Err(_) => {
                        conn.cap = 0;
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    }

    fn complete_net(
        &mut self,
        conn: &mut Connection,
        step: NetStep,
        result: Option<NetResponse<'_>>,
        now_ticks: u64,
    ) {
        if conn.disconnected && !matches!(step, NetStep::Close) {
            conn.phase = Phase::Closing;
            return;
        }
        match step {
            NetStep::Read => match result {
                Some(NetResponse::Data(data)) if !data.is_empty() => {
                    if conn.request.len().saturating_add(data.len()) > MAX_HEADER_BYTES {
                        conn.respond(
                            Outbound::error(
                                "431 Request Header Fields Too Large",
                                "Request headers are too large",
                                false,
                            ),
                            now_ticks,
                        );
                        return;
                    }
                    conn.request.extend_from_slice(data);
                    match parse_http_request(&conn.request) {
                        ParseOutcome::Incomplete => {}
                        ParseOutcome::Reject(status, msg) => {
                            conn.respond(Outbound::error(status, msg, false), now_ticks);
                        }
                        ParseOutcome::Request { req, consumed } => {
                            // Upstream OpenTick forbids trailing request body bytes.
                            if consumed < conn.request.len() {
                                conn.respond(
                                    Outbound::error(
                                        "413 Payload Too Large",
                                        "Request bodies are not supported; send parameters in the query string",
                                        false,
                                    ),
                                    now_ticks,
                                );
                                return;
                            }
                            self.dispatch_http(conn, &req, now_ticks);
                        }
                    }
                }
                Some(NetResponse::NotReady) => {}
                _ => conn.on_disconnect(),
            },
            NetStep::Write => match result {
                Some(NetResponse::WriteProgress(n)) if n > 0 => {
                    let Some(out) = conn.outbound.as_mut() else {
                        conn.on_disconnect();
                        return;
                    };
                    let done = out.advance(n as usize);
                    conn.deadline = now_ticks + SEND_TIMEOUT_TICKS;
                    if done {
                        conn.outbound = None;
                        if matches!(conn.phase, Phase::Writing) {
                            conn.phase = Phase::Closing;
                        }
                    } else {
                        conn.ready |= net_ready::WRITE;
                    }
                }
                Some(NetResponse::NotReady) => {}
                _ => conn.on_disconnect(),
            },
            NetStep::Close => match result {
                Some(NetResponse::Ok) | Some(NetResponse::Err(_)) => conn.cap = 0,
                _ => {
                    conn.close_retries = conn.close_retries.saturating_add(1);
                    conn.disconnected = true;
                    conn.deadline = now_ticks + CLOSE_TIMEOUT_TICKS;
                }
            },
        }
    }

    fn dispatch_http(
        &mut self,
        conn: &mut Connection,
        req: &opentick_core::http::HttpRequest,
        now_ticks: u64,
    ) {
        let now_ms = wall_ms();
        match self.state.dispatch_http(req, &self.cfg, now_ms) {
            HttpAction::ServeHtml { head_only } => {
                conn.respond(
                    Outbound::http(
                        "200 OK",
                        "text/html; charset=utf-8",
                        Payload::Static(TERMINAL_HTML),
                        head_only,
                    ),
                    now_ticks,
                );
            }
            HttpAction::Json { body, head_only } => {
                conn.respond(Outbound::json(body, head_only), now_ticks);
            }
            HttpAction::Error {
                status,
                message,
                head_only,
            } => {
                conn.respond(Outbound::error(status, &message, head_only), now_ticks);
            }
            HttpAction::StartSseStream { initial_last_seq } => {
                if self.stream_count() >= MAX_STREAMS {
                    conn.respond(
                        Outbound::error(
                            "503 Service Unavailable",
                            "Too many live streams are open; close another tab and try again",
                            false,
                        ),
                        now_ticks,
                    );
                    return;
                }
                let mut seq = initial_last_seq;
                let payload = self.state.build_stream_payload(now_ms, &mut seq);
                conn.start_sse(seq, format_sse_event(&payload), now_ticks);
            }
        }
    }
}
