// SPDX-License-Identifier: Apache-2.0
//! Deterministic in-process mock `local:diag` responder for host unit tests and
//! `shell_test` builds where kernel `LookupServiceBound` has no live registry.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use wire::c2c_diag::{
    self, BulkReadIn, BulkReadOut, DiagError, EchoIn, EchoMeta, EchoOut, HostOnlyProbeIn,
    HostOnlyProbeOut, NotifyIn, NotifyOut, PingIn, PingOut, StreamSeqIn, StreamSeqItem,
};
use wire::c2c_schema::{
    C2cMethodHeader, C2cWireReply, ContractRejectReason, EXPORT_ID_STREAM_CANCEL,
    EXPORT_ID_STREAM_PULL,
};
use wire::c2c_stream::{
    pack_stream_batch, StreamCancel, StreamError, StreamOpen, StreamPull,
    MAX_STREAM_CHUNK_WIRE_BYTES,
};
use wire::c2c_upgrade::{crc32, UpgradeAccepted, UpgradeHandshake};
use wire::ipc::{decode as ipc_decode, encode as ipc_encode};

/// Fault-injection mode selectable in host unit tests (`0 = normal`, `75 = Refused`, `78 = Uncertain`).
static MOCK_FAULT_MODE: AtomicU32 = AtomicU32::new(0);
static MOCK_STREAM_CANCELS: AtomicUsize = AtomicUsize::new(0);
static MOCK_ONEWAY_COUNT: AtomicUsize = AtomicUsize::new(0);

struct MockStreamState {
    active: bool,
    stream_id: u64,
    next_seq: u32,
    count: u32,
    prefix: String,
    fail_at: Option<u32>,
    peek: Option<Result<StreamSeqItem, DiagError>>,
}

static MOCK_STREAM: ostd::sync::Mutex<Option<MockStreamState>> = ostd::sync::Mutex::new(None);

#[cfg(test)]
pub fn set_mock_fault_mode(code: u32) {
    MOCK_FAULT_MODE.store(code, Ordering::SeqCst);
}

#[cfg(test)]
pub fn take_mock_stream_cancels() -> usize {
    MOCK_STREAM_CANCELS.swap(0, Ordering::SeqCst)
}

#[cfg(test)]
pub fn mock_oneway_dispatched() -> usize {
    MOCK_ONEWAY_COUNT.load(Ordering::SeqCst)
}

pub enum MockTransportOutcome {
    Reply(Vec<u8>),
    Refused,
    Uncertain,
}

pub fn handle_mock_diag_frame(frame: &[u8]) -> MockTransportOutcome {
    match MOCK_FAULT_MODE.load(Ordering::SeqCst) {
        75 => return MockTransportOutcome::Refused,
        78 => return MockTransportOutcome::Uncertain,
        _ => {}
    }

    let mut out = [0u8; 4096];
    let Ok((hdr, body)) = C2cMethodHeader::decode_from_window(frame) else {
        let rep = C2cWireReply::<(), ()>::ContractRejected(ContractRejectReason::MalformedHeader);
        let bytes = ipc_encode(&rep, &mut out).unwrap().to_vec();
        return MockTransportOutcome::Reply(bytes);
    };
    if hdr.schema_digest8 != c2c_diag::SCHEMA_DIGEST8 {
        let rep = C2cWireReply::<(), ()>::ContractRejected(ContractRejectReason::SchemaMismatch);
        let bytes = ipc_encode(&rep, &mut out).unwrap().to_vec();
        return MockTransportOutcome::Reply(bytes);
    }

    match hdr.export_id {
        1 => {
            let Ok(req) = ipc_decode::<PingIn>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let rep = C2cWireReply::<PingOut, DiagError>::Ok(PingOut {
                nonce: req.nonce,
                service_id: c2c_diag::SERVICE_ID,
                guest_proxied: hdr.is_guest_proxied(),
            });
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        2 => {
            let Ok(req) = ipc_decode::<EchoIn>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let rep: C2cWireReply<EchoOut, DiagError> = if req.repeat > 64 {
                C2cWireReply::AppError(DiagError::LimitExceeded {
                    requested: req.repeat,
                    max_allowed: 64,
                })
            } else {
                let mut echoed = String::new();
                for _ in 0..req.repeat {
                    echoed.push_str(&req.message);
                }
                let blen = echoed.len() as u32;
                C2cWireReply::Ok(EchoOut {
                    echoed,
                    meta: EchoMeta {
                        repeats: req.repeat,
                        byte_len: blen,
                    },
                })
            };
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        3 => {
            let Ok(_req) = ipc_decode::<NotifyIn>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            MOCK_ONEWAY_COUNT.fetch_add(1, Ordering::SeqCst);
            let rep = C2cWireReply::<NotifyOut, DiagError>::Ok(NotifyOut {});
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        4 => {
            let Ok(open) = ipc_decode::<StreamOpen<StreamSeqIn>>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let sid = 0x1_0000_0042u64;
            let mut st = MockStreamState {
                active: true,
                stream_id: sid,
                next_seq: 0,
                count: open.request.count,
                prefix: open.request.prefix,
                fail_at: open.request.fail_at,
                peek: None,
            };
            let mut chunk_buf = [0u8; MAX_STREAM_CHUNK_WIRE_BYTES];
            let res = step_mock_stream(&mut st, open.initial_credit, &mut chunk_buf);
            match res {
                Ok((terminal, len)) => {
                    *MOCK_STREAM.lock() = if terminal { None } else { Some(st) };
                    MockTransportOutcome::Reply(chunk_buf[..len].to_vec())
                }
                Err(_) => reject(ContractRejectReason::InvalidArgs),
            }
        }
        EXPORT_ID_STREAM_PULL => {
            let Ok(pull) = ipc_decode::<StreamPull>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let mut guard = MOCK_STREAM.lock();
            let Some(st) = guard.as_mut() else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            if !st.active || st.stream_id != pull.stream_id {
                return reject(ContractRejectReason::InvalidArgs);
            }
            let mut chunk_buf = [0u8; MAX_STREAM_CHUNK_WIRE_BYTES];
            match step_mock_stream(st, pull.credit, &mut chunk_buf) {
                Ok((terminal, len)) => {
                    if terminal {
                        *guard = None;
                    }
                    MockTransportOutcome::Reply(chunk_buf[..len].to_vec())
                }
                Err(_) => reject(ContractRejectReason::InvalidArgs),
            }
        }
        EXPORT_ID_STREAM_CANCEL => {
            let Ok(cancel) = ipc_decode::<StreamCancel>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let mut guard = MOCK_STREAM.lock();
            if guard
                .as_ref()
                .is_some_and(|s| s.stream_id == cancel.stream_id)
            {
                *guard = None;
                MOCK_STREAM_CANCELS.fetch_add(1, Ordering::SeqCst);
            }
            let rep = C2cWireReply::<(), DiagError>::Ok(());
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        5 => {
            let Ok(hs) = ipc_decode::<UpgradeHandshake<BulkReadIn>>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let mut data = Vec::with_capacity(hs.request.byte_len as usize);
            for i in 0..hs.request.byte_len {
                data.push(hs.request.seed.wrapping_add(i as u8));
            }
            let rep =
                C2cWireReply::<UpgradeAccepted<BulkReadOut>, DiagError>::Ok(UpgradeAccepted {
                    session_id: 1,
                    response: BulkReadOut {
                        accepted_bytes: hs.request.byte_len,
                        expected_crc32: crc32(&data),
                    },
                });
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        6 => {
            let Ok(_req) = ipc_decode::<HostOnlyProbeIn>(body) else {
                return reject(ContractRejectReason::InvalidArgs);
            };
            let rep = C2cWireReply::<HostOnlyProbeOut, DiagError>::Ok(HostOnlyProbeOut {
                caller_cell_id: 1,
                caller_flags: 0,
            });
            MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
        }
        _ => reject(ContractRejectReason::UnknownExport),
    }
}

fn step_mock_stream(
    st: &mut MockStreamState,
    credit: u16,
    chunk_buf: &mut [u8; MAX_STREAM_CHUNK_WIRE_BYTES],
) -> Result<(bool, usize), StreamError> {
    let start_seq = st.next_seq;
    let count = st.count;
    let fail_at = st.fail_at;
    let prefix = st.prefix.clone();
    let mut seq_cursor = st.next_seq;
    let (chunk, len) = pack_stream_batch::<StreamSeqItem, DiagError, _>(
        st.stream_id,
        start_seq,
        credit,
        &mut st.peek,
        || {
            if seq_cursor >= count {
                return None;
            }
            if fail_at == Some(seq_cursor) {
                let s = seq_cursor;
                seq_cursor += 1;
                return Some(Err(DiagError::SimulatedFault {
                    seq: s,
                    detail: String::from("simulated stream fault"),
                }));
            }
            let s = seq_cursor;
            seq_cursor += 1;
            Some(Ok(StreamSeqItem {
                seq: s,
                label: format!("{prefix}_{s}"),
            }))
        },
        chunk_buf,
    )?;
    st.next_seq = seq_cursor;
    Ok((chunk.tail.is_terminal(), len))
}

fn reject(reason: ContractRejectReason) -> MockTransportOutcome {
    let mut out = [0u8; 64];
    let rep = C2cWireReply::<(), ()>::ContractRejected(reason);
    MockTransportOutcome::Reply(ipc_encode(&rep, &mut out).unwrap().to_vec())
}
