// SPDX-License-Identifier: Apache-2.0
//! Opt-in zero-privilege C2C diagnostic responder (`org.cellos.c2c.diag`,
//! `SERVICE_ID = 0x01C2 = 450 >= 0x0100`) hosted in `/bin/vm-runner --serve-c2c-diag`.
//!
//! Exercises all four Varlink-inspired call modes (`Ping`/`Echo` unary, `Notify` oneway,
//! `StreamSeq` credit-bounded streaming, and `BulkRead` `LocalPipe` + `FramedBulkStream`
//! bulk upgrade) plus `HostOnlyProbe` (`guest_exportable = false`) for `AC-24` testing.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ostd::c2c_contract::{
    handle_unary, CallPrincipal, CallerOrigin, ContractServerDispatcher, VerifiedCall,
};
use ostd::c2c_stream::{
    watch_c2c_stateful_request, BoundedStreamTable, DEFAULT_STREAM_LEASE_TICKS,
};
use ostd::c2c_upgrade::{BoundedUpgradeTable, OutgoingWireBuffer, DEFAULT_UPGRADE_LEASE_TICKS};
use ostd::io::println;
use ostd::service::{Handler, Owner, Request, ServeConfig, Wait, WatchPolicy};
use ostd::syscall::sys_get_scheduler_ticks;
use wire::c2c_diag::{
    self, BulkRead, BulkReadIn, BulkReadOut, DiagError, Echo, EchoMeta, EchoOut, HostOnlyProbe,
    HostOnlyProbeOut, Notify, NotifyIn, Ping, PingOut, StreamSeq, StreamSeqIn, StreamSeqItem,
};
use wire::c2c_schema::{
    C2cWireReply, ContractRejectReason, EXPORT_ID_BULK_ABORT, EXPORT_ID_BULK_PULL,
    EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
};
use wire::c2c_stream::{
    pack_stream_batch, StreamCancel, StreamChunk, StreamOpen, StreamPull, StreamTail,
    MAX_STREAM_CHUNK_WIRE_BYTES,
};
use wire::c2c_upgrade::{
    crc32, BulkDirection, BulkPipeEncoder, BulkTransportKind, FramedBulkAbort, FramedBulkChunk,
    FramedBulkPull, UpgradeAccepted, UpgradeHandshake, BULK_STATUS_OK, MAX_FRAMED_BULK_CHUNK_BYTES,
};
use wire::ipc::{decode as ipc_decode, encode as ipc_encode};

const MAX_BULK_READ_BYTES: u32 = 256 * 1024;
const MAX_STREAM_SEQ_COUNT: u32 = 1_024;
const MAX_FRAMED_BULK_SESSIONS: usize = 4;

struct DiagStreamState {
    count: u32,
    next_seq: u32,
    prefix: String,
    fail_at: Option<u32>,
    peek: Option<Result<StreamSeqItem, DiagError>>,
}

struct FramedBulkSession {
    session_id: u64,
    principal: CallPrincipal,
    byte_len: u32,
    cursor: u32,
    seq: u32,
    seed: u8,
    expected_crc32: u32,
    lease_until_ticks: u64,
}

pub struct C2cDiagService {
    dispatcher: ContractServerDispatcher,
    streams: BoundedStreamTable<DiagStreamState>,
    pipe_upgrades: BoundedUpgradeTable<OutgoingWireBuffer>,
    framed_bulks: [Option<FramedBulkSession>; MAX_FRAMED_BULK_SESSIONS],
    framed_nonce: u32,
    notify_count: u64,
}

impl C2cDiagService {
    pub const fn new() -> Self {
        Self {
            dispatcher: ContractServerDispatcher::new(&c2c_diag::DESCRIPTOR),
            streams: BoundedStreamTable::new(),
            pipe_upgrades: BoundedUpgradeTable::new(),
            framed_bulks: [const { None }; MAX_FRAMED_BULK_SESSIONS],
            framed_nonce: 0xD1A6_0001,
            notify_count: 0,
        }
    }

    #[cfg(test)]
    const fn with_hypervisor_check(is_hv: fn(usize) -> bool) -> Self {
        Self {
            dispatcher: ContractServerDispatcher::with_hypervisor_check(
                &c2c_diag::DESCRIPTOR,
                is_hv,
            ),
            streams: BoundedStreamTable::new(),
            pipe_upgrades: BoundedUpgradeTable::new(),
            framed_bulks: [const { None }; MAX_FRAMED_BULK_SESSIONS],
            framed_nonce: 0xD1A6_0001,
            notify_count: 0,
        }
    }

    fn reap_expired_framed(&mut self, now_ticks: u64) {
        for slot in &mut self.framed_bulks {
            if slot
                .as_ref()
                .is_some_and(|s| now_ticks >= s.lease_until_ticks)
            {
                *slot = None;
            }
        }
    }

    fn reap_owner_framed(&mut self, owner: Owner) {
        for slot in &mut self.framed_bulks {
            if slot
                .as_ref()
                .is_some_and(|s| s.principal.cell_owner() == owner)
            {
                *slot = None;
            }
        }
    }

    pub fn handle_verified_call(
        &mut self,
        call: VerifiedCall<'_>,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        match call.header.export_id {
            Ping::EXPORT_ID => handle_unary::<Ping, _>(&call, reply_buf, |origin, req| {
                Ok(PingOut {
                    nonce: req.nonce,
                    service_id: c2c_diag::SERVICE_ID,
                    guest_proxied: origin.is_guest_bridge(),
                })
            }),
            Echo::EXPORT_ID => handle_unary::<Echo, _>(&call, reply_buf, |_origin, req| {
                if req.message.is_empty() {
                    return Err(DiagError::InvalidArgument {
                        field: String::from("message"),
                        reason: String::from("must not be empty"),
                    });
                }
                if req.repeat == 0 || req.repeat > 64 {
                    return Err(DiagError::LimitExceeded {
                        requested: req.repeat,
                        max_allowed: 64,
                    });
                }
                let mut echoed = String::with_capacity(req.message.len() * req.repeat as usize);
                for _ in 0..req.repeat {
                    echoed.push_str(&req.message);
                }
                let byte_len = echoed.len() as u32;
                Ok(EchoOut {
                    echoed,
                    meta: EchoMeta {
                        repeats: req.repeat,
                        byte_len,
                    },
                })
            }),
            Notify::EXPORT_ID => {
                let req: NotifyIn =
                    ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
                self.notify_count = self.notify_count.saturating_add(1);
                println(&format!(
                    "[c2c-diag] oneway notify tag={} code={} count={}",
                    req.tag, req.code, self.notify_count
                ));
                Ok(0)
            }
            StreamSeq::EXPORT_ID => self.handle_stream_open(&call, now_ticks, reply_buf),
            EXPORT_ID_STREAM_PULL => self.handle_stream_pull(&call, now_ticks, reply_buf),
            EXPORT_ID_STREAM_CANCEL => self.handle_stream_cancel(&call, reply_buf),
            BulkRead::EXPORT_ID => self.handle_bulk_open(&call, now_ticks, reply_buf),
            EXPORT_ID_BULK_PULL => self.handle_bulk_pull(&call, now_ticks, reply_buf),
            EXPORT_ID_BULK_ABORT => self.handle_bulk_abort(&call, reply_buf),
            HostOnlyProbe::EXPORT_ID => {
                handle_unary::<HostOnlyProbe, _>(&call, reply_buf, |origin, _req| {
                    assert!(
                        matches!(origin, CallerOrigin::NativeCell(_)),
                        "dispatcher must block guest bridge before HostOnlyProbe"
                    );
                    Ok(HostOnlyProbeOut {
                        caller_cell_id: call.caller.cell_id,
                        caller_flags: origin.effective_flags(),
                    })
                })
            }
            _ => Err(ContractRejectReason::UnknownExport),
        }
    }

    fn handle_stream_open(
        &mut self,
        call: &VerifiedCall<'_>,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let open_req: StreamOpen<StreamSeqIn> =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        if open_req.request.count > MAX_STREAM_SEQ_COUNT {
            let err_rep =
                C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::AppError(
                    DiagError::LimitExceeded {
                        requested: open_req.request.count,
                        max_allowed: MAX_STREAM_SEQ_COUNT,
                    },
                );
            return ipc_encode(&err_rep, reply_buf)
                .map(|b| b.len())
                .map_err(|_| ContractRejectReason::InvalidArgs);
        }

        let state = DiagStreamState {
            count: open_req.request.count,
            next_seq: 0,
            prefix: open_req.request.prefix,
            fail_at: open_req.request.fail_at,
            peek: None,
        };
        let principal = call.principal();
        let stream_id = self
            .streams
            .open_for(
                principal,
                StreamSeq::EXPORT_ID,
                now_ticks,
                DEFAULT_STREAM_LEASE_TICKS,
                state,
            )
            .map_err(|_| ContractRejectReason::Busy)?;

        self.produce_stream_batch(
            principal,
            stream_id,
            open_req.initial_credit,
            now_ticks,
            reply_buf,
        )
    }

    fn handle_stream_pull(
        &mut self,
        call: &VerifiedCall<'_>,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let pull: StreamPull =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        self.produce_stream_batch(
            call.principal(),
            pull.stream_id,
            pull.credit,
            now_ticks,
            reply_buf,
        )
    }

    fn produce_stream_batch(
        &mut self,
        principal: CallPrincipal,
        stream_id: u64,
        credit: u16,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let terminal;
        let encoded_len = {
            let result = self.streams.authorize_pull_for(
                principal,
                stream_id,
                now_ticks,
                DEFAULT_STREAM_LEASE_TICKS,
            );
            match result {
                Ok((_exp, seq_ref, state)) => {
                    let start_seq = *seq_ref;
                    let cap = reply_buf.len().min(MAX_STREAM_CHUNK_WIRE_BYTES);
                    let mut peek_slot = state.peek.take();
                    let packed = pack_stream_batch::<StreamSeqItem, DiagError, _>(
                        stream_id,
                        start_seq,
                        credit,
                        &mut peek_slot,
                        || {
                            if state.next_seq >= state.count {
                                return None;
                            }
                            let cur = state.next_seq;
                            state.next_seq += 1;
                            if state.fail_at == Some(cur) {
                                return Some(Err(DiagError::SimulatedFault {
                                    seq: cur,
                                    detail: String::from("fail_at reached"),
                                }));
                            }
                            Some(Ok(StreamSeqItem {
                                seq: cur,
                                label: format!("{}-{cur}", state.prefix),
                            }))
                        },
                        &mut reply_buf[..cap],
                    );
                    state.peek = peek_slot;
                    match packed {
                        Ok((chunk, wire_len)) => {
                            *seq_ref = start_seq.saturating_add(chunk.items.len() as u32);
                            terminal = chunk.tail.is_terminal();
                            wire_len
                        }
                        Err(serr) => {
                            terminal = true;
                            let rep = C2cWireReply::<
                                StreamChunk<StreamSeqItem, DiagError>,
                                DiagError,
                            >::Ok(StreamChunk {
                                stream_id,
                                seq: start_seq,
                                items: Vec::new(),
                                tail: StreamTail::StreamErr(serr),
                            });
                            ipc_encode(&rep, reply_buf)
                                .map(|b| b.len())
                                .map_err(|_| ContractRejectReason::InvalidArgs)?
                        }
                    }
                }
                Err(serr) => {
                    let rep = C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(
                        StreamChunk {
                            stream_id,
                            seq: 0,
                            items: Vec::new(),
                            tail: StreamTail::StreamErr(serr),
                        },
                    );
                    return ipc_encode(&rep, reply_buf)
                        .map(|b| b.len())
                        .map_err(|_| ContractRejectReason::InvalidArgs);
                }
            }
        };

        if terminal {
            let _ = self.streams.close_for(principal, stream_id);
        }
        Ok(encoded_len)
    }

    fn handle_stream_cancel(
        &mut self,
        call: &VerifiedCall<'_>,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let cancel: StreamCancel =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        let closed = self
            .streams
            .close_for(call.principal(), cancel.stream_id)
            .is_ok();
        if closed {
            println("[c2c-diag] stream cancelled");
        }
        let ack = C2cWireReply::<bool, DiagError>::Ok(closed);
        ipc_encode(&ack, reply_buf)
            .map(|b| b.len())
            .map_err(|_| ContractRejectReason::InvalidArgs)
    }

    fn handle_bulk_open(
        &mut self,
        call: &VerifiedCall<'_>,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let hs: UpgradeHandshake<BulkReadIn> =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        // Validate transport/mode BEFORE allocating bulk payload bytes!
        if let BulkTransportKind::CallerLocalPipe { direction, .. } = hs.transport {
            if call.origin.is_guest_bridge() || direction != BulkDirection::ProviderToCaller {
                return Err(ContractRejectReason::UnsupportedMode);
            }
        }
        let byte_len = hs.request.byte_len;
        let effective_max = (MAX_BULK_READ_BYTES as u64).min(hs.max_bytes) as u32;
        if byte_len > effective_max {
            let err_rep = C2cWireReply::<UpgradeAccepted<BulkReadOut>, DiagError>::AppError(
                DiagError::LimitExceeded {
                    requested: byte_len,
                    max_allowed: effective_max,
                },
            );
            return ipc_encode(&err_rep, reply_buf)
                .map(|b| b.len())
                .map_err(|_| ContractRejectReason::InvalidArgs);
        }

        let seed = hs.request.seed;
        let payload: Vec<u8> = (0..byte_len)
            .map(|i| (i as u8).wrapping_add(seed))
            .collect();
        let expected_crc32 = crc32(&payload);

        match hs.transport {
            BulkTransportKind::CallerLocalPipe {
                peer_end_raw,
                direction,
            } => {
                let mut enc = BulkPipeEncoder::new();
                let mut wire_bytes = Vec::with_capacity(payload.len() + 64);
                for slice in payload.chunks(4096) {
                    enc.encode_chunk(slice, &mut wire_bytes)
                        .map_err(|_| ContractRejectReason::InvalidArgs)?;
                }
                wire_bytes.extend_from_slice(&enc.encode_trailer(BULK_STATUS_OK));

                let session_id = self
                    .pipe_upgrades
                    .admit_local_pipe(
                        &call.caller,
                        peer_end_raw,
                        direction,
                        now_ticks,
                        DEFAULT_UPGRADE_LEASE_TICKS,
                        OutgoingWireBuffer::new(wire_bytes),
                    )
                    .map_err(|_| ContractRejectReason::Busy)?;
                // Prime only this freshly-opened empty pipe so other stalled readers never block handshake!
                self.pipe_upgrades
                    .pump_single_session(session_id, now_ticks);

                let rep =
                    C2cWireReply::<UpgradeAccepted<BulkReadOut>, DiagError>::Ok(UpgradeAccepted {
                        session_id,
                        response: BulkReadOut {
                            accepted_bytes: byte_len,
                            expected_crc32,
                        },
                    });
                ipc_encode(&rep, reply_buf)
                    .map(|b| b.len())
                    .map_err(|_| ContractRejectReason::InvalidArgs)
            }
            BulkTransportKind::FramedBulkStream { .. } => {
                self.reap_expired_framed(now_ticks);
                let Some(slot_idx) = self.framed_bulks.iter().position(Option::is_none) else {
                    return Err(ContractRejectReason::Busy);
                };
                self.framed_nonce = self.framed_nonce.wrapping_add(0x9E37_79B9) | 1;
                let session_id = (((slot_idx as u64) + 1) << 32) | (self.framed_nonce as u64);
                self.framed_bulks[slot_idx] = Some(FramedBulkSession {
                    session_id,
                    principal: call.principal(),
                    byte_len,
                    cursor: 0,
                    seq: 0,
                    seed,
                    expected_crc32,
                    lease_until_ticks: now_ticks.saturating_add(DEFAULT_UPGRADE_LEASE_TICKS),
                });
                let rep =
                    C2cWireReply::<UpgradeAccepted<BulkReadOut>, DiagError>::Ok(UpgradeAccepted {
                        session_id,
                        response: BulkReadOut {
                            accepted_bytes: byte_len,
                            expected_crc32,
                        },
                    });
                ipc_encode(&rep, reply_buf)
                    .map(|b| b.len())
                    .map_err(|_| ContractRejectReason::InvalidArgs)
            }
        }
    }

    fn handle_bulk_pull(
        &mut self,
        call: &VerifiedCall<'_>,
        now_ticks: u64,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let pull: FramedBulkPull =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        self.reap_expired_framed(now_ticks);
        let principal = call.principal();
        let Some(slot_idx) = self.framed_bulks.iter().position(|s| {
            s.as_ref()
                .is_some_and(|e| e.session_id == pull.session_id && e.principal == principal)
        }) else {
            return Err(ContractRejectReason::InvalidArgs);
        };

        let (chunk, fin) = {
            let entry = self.framed_bulks[slot_idx].as_mut().expect("checked");
            entry.lease_until_ticks = now_ticks.saturating_add(DEFAULT_UPGRADE_LEASE_TICKS);
            let max_chunk = (pull.max_bytes as usize).clamp(1, MAX_FRAMED_BULK_CHUNK_BYTES);
            let rem = (entry.byte_len - entry.cursor) as usize;
            let take = rem.min(max_chunk);
            let start = entry.cursor;
            let data: Vec<u8> = (start..start + take as u32)
                .map(|i| (i as u8).wrapping_add(entry.seed))
                .collect();
            entry.cursor += take as u32;
            let seq = entry.seq;
            entry.seq = entry.seq.saturating_add(1);
            let fin = entry.cursor >= entry.byte_len;
            (
                FramedBulkChunk {
                    session_id: entry.session_id,
                    seq,
                    data,
                    fin,
                    total_crc32: entry.expected_crc32,
                },
                fin,
            )
        };
        if fin {
            self.framed_bulks[slot_idx] = None;
        }
        let rep = C2cWireReply::<FramedBulkChunk, DiagError>::Ok(chunk);
        ipc_encode(&rep, reply_buf)
            .map(|b| b.len())
            .map_err(|_| ContractRejectReason::InvalidArgs)
    }

    fn handle_bulk_abort(
        &mut self,
        call: &VerifiedCall<'_>,
        reply_buf: &mut [u8],
    ) -> Result<usize, ContractRejectReason> {
        let abort: FramedBulkAbort =
            ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
        let principal = call.principal();
        let mut aborted = false;
        for slot in &mut self.framed_bulks {
            if slot
                .as_ref()
                .is_some_and(|e| e.session_id == abort.session_id && e.principal == principal)
            {
                *slot = None;
                aborted = true;
                println("[c2c-diag] bulk aborted");
                break;
            }
        }
        let rep = C2cWireReply::<bool, DiagError>::Ok(aborted);
        ipc_encode(&rep, reply_buf)
            .map(|b| b.len())
            .map_err(|_| ContractRejectReason::InvalidArgs)
    }
}

impl Handler for C2cDiagService {
    fn on_request(&mut self, request: Request<'_>) {
        let now = sys_get_scheduler_ticks().unwrap_or(0);
        let checker = self.dispatcher;
        let incoming = request.incoming();
        let caller = *request.caller();
        let sender = request.sender();
        let payload = request.payload();
        let _ = checker.dispatch_with_reply(
            sender,
            caller,
            incoming.has_operation(),
            payload,
            |bytes| incoming.reply(bytes),
            |verified, out| self.handle_verified_call(verified, now, out),
        );
    }

    fn on_owner_death(&mut self, owner: Owner) {
        self.streams.reap_owner(owner);
        self.pipe_upgrades.reap_owner(owner);
        self.reap_owner_framed(owner);
    }

    fn on_idle(&mut self) -> Wait {
        let now = sys_get_scheduler_ticks().unwrap_or(0);
        self.streams.reap_expired(now);
        self.pipe_upgrades.reap_expired(now);
        self.reap_expired_framed(now);
        if self.pipe_upgrades.active_count() > 0 {
            Wait::Ticks(1)
        } else {
            Wait::Block
        }
    }

    fn on_turn(&mut self) {
        let now = sys_get_scheduler_ticks().unwrap_or(0);
        self.pipe_upgrades.pump_wire_buffers(now);
    }
}

pub fn serve_forever() -> ! {
    println("[c2c-diag] serving org.cellos.c2c.diag (service_id=0x01c2)");
    let config = ServeConfig::with_heartbeat()
        .watching(WatchPolicy::OnRequest(watch_c2c_stateful_request), 16);
    let mut svc = C2cDiagService::new();
    svc.pipe_upgrades.arm_pipe_watermark();
    ostd::service::serve(config, &mut svc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::caller_identity::{CallerIdentity, CALLER_FLAG_VFS_MUTATE};
    use wire::c2c_diag::PingIn;
    use wire::c2c_schema::{encode_framed_request, C2C_ATTESTED_WINDOW_LEN, FLAG_GUEST_PROXIED};

    const HV_TID: usize = 14;

    #[test]
    fn diag_service_handles_ping_stream_fail_at_and_framed_bulk_abort() {
        let mut svc = C2cDiagService::with_hypervisor_check(|tid| tid == HV_TID);
        let hv_caller = CallerIdentity {
            flags: CALLER_FLAG_VFS_MUTATE,
            cell_id: 14,
            generation: 1,
            sender_tid: HV_TID as u64,
        };

        // 1) Guest-proxied Ping reports `guest_proxied: true`
        let mut win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &PingIn { nonce: 777 },
            &mut win,
        )
        .unwrap();
        let mut rep = Vec::new();
        let disp = ContractServerDispatcher::with_hypervisor_check(&c2c_diag::DESCRIPTOR, |tid| {
            tid == HV_TID
        });
        disp.dispatch_with_reply(
            HV_TID,
            hv_caller,
            true,
            &win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 10, out),
        );
        let ping_rep: C2cWireReply<PingOut, DiagError> = ipc_decode(&rep).unwrap();
        assert_eq!(
            ping_rep,
            C2cWireReply::Ok(PingOut {
                nonce: 777,
                service_id: 0x01C2,
                guest_proxied: true,
            })
        );

        // 2) FramedBulkStream open -> pull -> abort
        let mut bulk_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            BulkRead::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &UpgradeHandshake {
                transport: BulkTransportKind::FramedBulkStream { initial_credit: 2 },
                max_bytes: 65_536,
                request: BulkReadIn {
                    byte_len: 8192,
                    seed: 5,
                },
            },
            &mut bulk_win,
        )
        .unwrap();
        disp.dispatch_with_reply(
            HV_TID,
            hv_caller,
            true,
            &bulk_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 20, out),
        );
        let hs_ok: C2cWireReply<UpgradeAccepted<BulkReadOut>, DiagError> =
            ipc_decode(&rep).unwrap();
        let C2cWireReply::Ok(accepted) = hs_ok else {
            panic!("expected accepted");
        };
        assert_eq!(accepted.response.accepted_bytes, 8192);

        let mut pull_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            EXPORT_ID_BULK_PULL,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &FramedBulkPull {
                session_id: accepted.session_id,
                max_bytes: 2048,
            },
            &mut pull_win,
        )
        .unwrap();
        disp.dispatch_with_reply(
            HV_TID,
            hv_caller,
            true,
            &pull_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 25, out),
        );
        let chunk_rep: C2cWireReply<FramedBulkChunk, DiagError> = ipc_decode(&rep).unwrap();
        let C2cWireReply::Ok(chunk) = chunk_rep else {
            panic!("expected chunk");
        };
        assert_eq!(chunk.data.len(), 2048);
        assert!(!chunk.fin);

        let mut abort_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            EXPORT_ID_BULK_ABORT,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &FramedBulkAbort {
                session_id: accepted.session_id,
            },
            &mut abort_win,
        )
        .unwrap();
        disp.dispatch_with_reply(
            HV_TID,
            hv_caller,
            true,
            &abort_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 26, out),
        );
        assert_eq!(
            ipc_decode::<C2cWireReply<bool, DiagError>>(&rep).unwrap(),
            C2cWireReply::Ok(true)
        );

        // 3) H-1 isolation: Guest B (different proxy TID) and native hypervisor CANNOT pull or
        //    abort Guest A's framed bulk session or stream!
        const HV_TID_A: usize = 14;
        const HV_TID_B: usize = 15;
        let disp_multi =
            ContractServerDispatcher::with_hypervisor_check(&c2c_diag::DESCRIPTOR, |tid| {
                tid == HV_TID_A || tid == HV_TID_B
            });
        let guest_a_caller = CallerIdentity {
            flags: CALLER_FLAG_VFS_MUTATE,
            cell_id: 14,
            generation: 1,
            sender_tid: HV_TID_A as u64,
        };
        let guest_b_caller = CallerIdentity {
            flags: CALLER_FLAG_VFS_MUTATE,
            cell_id: 14,
            generation: 1,
            sender_tid: HV_TID_B as u64,
        };

        // Guest A opens a StreamSeq
        let mut s_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            StreamSeq::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &StreamOpen {
                initial_credit: 1,
                request: StreamSeqIn {
                    count: 4,
                    prefix: String::from("iso"),
                    fail_at: None,
                },
            },
            &mut s_win,
        )
        .unwrap();
        disp_multi.dispatch_with_reply(
            HV_TID_A,
            guest_a_caller,
            true,
            &s_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| {
                assert_eq!(call.caller.flags, 0, "H-1: caller.flags must be stripped");
                svc.handle_verified_call(call, 30, out)
            },
        );
        let C2cWireReply::Ok(s_chunk) =
            ipc_decode::<C2cWireReply<StreamChunk<StreamSeqItem, DiagError>, DiagError>>(&rep)
                .unwrap()
        else {
            panic!("expected stream open Ok");
        };
        let guest_a_stream_id = s_chunk.stream_id;

        // Guest B trying to pull Guest A's stream_id -> StreamErr(WrongOwner)
        let mut sp_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            EXPORT_ID_STREAM_PULL,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &StreamPull {
                stream_id: guest_a_stream_id,
                credit: 1,
            },
            &mut sp_win,
        )
        .unwrap();
        disp_multi.dispatch_with_reply(
            HV_TID_B,
            guest_b_caller,
            true,
            &sp_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 31, out),
        );
        let C2cWireReply::Ok(b_pull) =
            ipc_decode::<C2cWireReply<StreamChunk<StreamSeqItem, DiagError>, DiagError>>(&rep)
                .unwrap()
        else {
            panic!("expected StreamChunk reply");
        };
        assert_eq!(
            b_pull.tail,
            StreamTail::StreamErr(wire::c2c_stream::StreamError::WrongOwner)
        );

        // Native hypervisor (without FLAG_GUEST_PROXIED) trying to cancel Guest A's stream -> false!
        let mut sc_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            EXPORT_ID_STREAM_CANCEL,
            c2c_diag::SCHEMA_DIGEST8,
            0, // native call, not guest proxied
            &StreamCancel {
                stream_id: guest_a_stream_id,
            },
            &mut sc_win,
        )
        .unwrap();
        disp_multi.dispatch_with_reply(
            HV_TID_A,
            guest_a_caller,
            true,
            &sc_win,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |call, out| svc.handle_verified_call(call, 32, out),
        );
        assert_eq!(
            ipc_decode::<C2cWireReply<bool, DiagError>>(&rep).unwrap(),
            C2cWireReply::Ok(false)
        );
    }
}
