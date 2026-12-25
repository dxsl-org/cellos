// SPDX-License-Identifier: MPL-2.0
//! Server-side [`BoundedStreamTable`] (`WatchPolicy::OnRequest` + `lease_ticks` +
//! `(cell_id, generation)` attestation) and client-side [`C2cStreamReader`]
//! with 50 ms bounded cancel-on-drop.

#![forbid(unsafe_code)]

use abi::caller_identity::CallerIdentity;
use abi::service_binding::ServiceBinding;
use core::marker::PhantomData;
use wire::c2c_schema::{
    encode_framed_request, C2cHeaderError, C2cMethodHeader, C2cMethodSpec, C2cWireReply,
    EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
};
use wire::c2c_stream::{
    is_valid_stream_credit, StreamCancel, StreamChunk, StreamError, StreamOpen, StreamPull,
    StreamTail,
};
use wire::ipc::{decode as ipc_decode, IPC_BUF_SIZE};

use crate::c2c_contract::{map_wire_reply, C2c, CallPrincipal};
use crate::call_outcome::{CallOutcome, Refusal, Uncertainty};
use crate::cluster_endpoint::{classify_against_binding, LocalEndpoint};
use crate::service::Owner;

/// Maximum concurrent streams across one provider Cell.
pub const MAX_STREAMS_PER_SERVICE: usize = 16;
/// Maximum concurrent streams owned by any single caller `(cell_id, generation)`.
pub const MAX_STREAMS_PER_CALLER: usize = 4;
/// Default renewable lease in scheduler ticks (`1_000` ticks = 10 s).
pub const DEFAULT_STREAM_LEASE_TICKS: u64 = 1_000;
/// Maximum duration (`5` ticks = 50 ms) spent sending `StreamCancel` on [`Drop`].
pub const STREAM_CANCEL_DROP_TICKS: u64 = 5;

/// Opportunistic predicate for [`crate::service::WatchPolicy::OnRequest`].
///
/// Ordinary services lack kernel `OWNER_WATCH` (`ostd::service::namespace_flags`),
/// so **never** pass [`crate::service::WatchPolicy::Every`] on non-core services:
/// `WatchPolicy::OnRequest(watch_c2c_stateful_request)` uses owner-death notifications
/// when granted and falls back transparently to [`BoundedStreamTable`]'s `lease_ticks`.
pub fn watch_c2c_stateful_request(payload: &[u8]) -> bool {
    match C2cMethodHeader::decode_from_window(payload) {
        Ok((hdr, _)) => hdr.export_id < wire::c2c_schema::RESERVED_EXPORT_ID_BASE,
        Err(_) => false,
    }
}

struct StreamSlot<S> {
    stream_id: u64,
    principal: CallPrincipal,
    export_id: u16,
    seq: u32,
    lease_until_ticks: u64,
    state: S,
}

/// Fixed-capacity 16-slot server stream table safe for ordinary services without `OWNER_WATCH`.
pub struct BoundedStreamTable<S> {
    slots: [Option<StreamSlot<S>>; MAX_STREAMS_PER_SERVICE],
    nonce: u32,
}

impl<S> Default for BoundedStreamTable<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> BoundedStreamTable<S> {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_STREAMS_PER_SERVICE],
            nonce: 0x517C_C1B7,
        }
    }

    /// Reclaim all streams whose `lease_until_ticks <= now_ticks`.
    pub fn reap_expired(&mut self, now_ticks: u64) -> usize {
        let mut reaped = 0;
        for slot in &mut self.slots {
            if let Some(entry) = slot {
                if now_ticks >= entry.lease_until_ticks {
                    *slot = None;
                    reaped += 1;
                }
            }
        }
        reaped
    }

    /// Fast-path reclamation when `Handler::on_owner_death` fires (if `OWNER_WATCH` was granted).
    pub fn reap_owner(&mut self, owner: Owner) -> usize {
        let mut reaped = 0;
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|e| e.principal.cell_owner() == owner)
            {
                *slot = None;
                reaped += 1;
            }
        }
        reaped
    }

    /// Count active streams currently held in the table.
    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Open a new stream bound to a native `(caller.cell_id, caller.generation)`.
    pub fn open(
        &mut self,
        caller: &CallerIdentity,
        export_id: u16,
        now_ticks: u64,
        lease_ticks: u64,
        state: S,
    ) -> Result<u64, StreamError> {
        self.open_for(
            CallPrincipal::from(caller),
            export_id,
            now_ticks,
            lease_ticks,
            state,
        )
    }

    /// Open a new stream bound to a verified [`CallPrincipal`] (segregating native
    /// callers from `FLAG_GUEST_PROXIED` sessions and distinct guest proxy TIDs).
    pub fn open_for(
        &mut self,
        principal: CallPrincipal,
        export_id: u16,
        now_ticks: u64,
        lease_ticks: u64,
        state: S,
    ) -> Result<u64, StreamError> {
        if !principal.is_valid() {
            return Err(StreamError::WrongOwner);
        }
        self.reap_expired(now_ticks);
        let caller_active = self
            .slots
            .iter()
            .flatten()
            .filter(|e| e.principal == principal)
            .count();
        if caller_active >= MAX_STREAMS_PER_CALLER {
            return Err(StreamError::QuotaExceeded);
        }
        let Some(slot_idx) = self.slots.iter().position(Option::is_none) else {
            return Err(StreamError::QuotaExceeded);
        };
        self.nonce = self.nonce.wrapping_add(0x9E37_79B9) | 1;
        let stream_id = (((slot_idx as u64) + 1) << 32) | (self.nonce as u64);
        self.slots[slot_idx] = Some(StreamSlot {
            stream_id,
            principal,
            export_id,
            seq: 0,
            lease_until_ticks: now_ticks.saturating_add(lease_ticks.max(1)),
            state,
        });
        Ok(stream_id)
    }

    /// Authorize a `StreamPull` against a native caller `(cell_id, generation)` + `stream_id`.
    pub fn authorize_pull(
        &mut self,
        caller: &CallerIdentity,
        stream_id: u64,
        now_ticks: u64,
        lease_ticks: u64,
    ) -> Result<(u16, &mut u32, &mut S), StreamError> {
        self.authorize_pull_for(
            CallPrincipal::from(caller),
            stream_id,
            now_ticks,
            lease_ticks,
        )
    }

    /// Authorize a `StreamPull` against a verified [`CallPrincipal`] + `stream_id`,
    /// renewing the lease and returning `(export_id, &mut seq, &mut state)`.
    pub fn authorize_pull_for(
        &mut self,
        principal: CallPrincipal,
        stream_id: u64,
        now_ticks: u64,
        lease_ticks: u64,
    ) -> Result<(u16, &mut u32, &mut S), StreamError> {
        self.reap_expired(now_ticks);
        let slot_idx = Self::slot_index(stream_id).ok_or(StreamError::UnknownOrExpiredStream)?;
        let Some(entry) = self.slots[slot_idx].as_mut() else {
            return Err(StreamError::UnknownOrExpiredStream);
        };
        if entry.stream_id != stream_id {
            return Err(StreamError::UnknownOrExpiredStream);
        }
        if entry.principal != principal {
            return Err(StreamError::WrongOwner);
        }
        entry.lease_until_ticks = now_ticks.saturating_add(lease_ticks.max(1));
        Ok((entry.export_id, &mut entry.seq, &mut entry.state))
    }

    /// Remove and drop an active stream for a native caller.
    pub fn close(&mut self, caller: &CallerIdentity, stream_id: u64) -> Result<S, StreamError> {
        self.close_for(CallPrincipal::from(caller), stream_id)
    }

    /// Remove and drop an active stream after a terminal chunk (`Done` / `AppErr`)
    /// or a verified `StreamCancel` from its attested [`CallPrincipal`].
    pub fn close_for(
        &mut self,
        principal: CallPrincipal,
        stream_id: u64,
    ) -> Result<S, StreamError> {
        let slot_idx = Self::slot_index(stream_id).ok_or(StreamError::UnknownOrExpiredStream)?;
        let Some(entry) = self.slots[slot_idx].as_ref() else {
            return Err(StreamError::UnknownOrExpiredStream);
        };
        if entry.stream_id != stream_id {
            return Err(StreamError::UnknownOrExpiredStream);
        }
        if entry.principal != principal {
            return Err(StreamError::WrongOwner);
        }
        Ok(self.slots[slot_idx].take().expect("checked present").state)
    }

    const fn slot_index(stream_id: u64) -> Option<usize> {
        let raw = (stream_id >> 32) as usize;
        if raw == 0 || raw > MAX_STREAMS_PER_SERVICE {
            None
        } else {
            Some(raw - 1)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderLifecycle {
    Active { stream_id: u64 },
    Closed,
}

type CancelHook = fn(usize, &[u8], u64);

fn default_cancel_hook(service_tid: usize, framed_cancel: &[u8], timeout_ticks: u64) {
    let mut scratch = [0u8; IPC_BUF_SIZE];
    let _ = crate::ipc::call_bytes(service_tid, framed_cancel, &mut scratch, timeout_ticks);
}

/// Client-side RAII stream reader (`more`/`continues`) with 50 ms bounded cancel-on-drop.
pub struct C2cStreamReader<M: C2cMethodSpec> {
    service_id: u16,
    binding: ServiceBinding,
    schema_digest8: u64,
    credit: u16,
    lifecycle: ReaderLifecycle,
    cancel_hook: CancelHook,
    marker: PhantomData<fn() -> M>,
}

/// Outcome of [`C2cStreamReader::open`]: `(reader, initial_chunk)` wrapped in [`CallOutcome`].
pub type StreamOpenOutcome<M> = CallOutcome<(
    C2cStreamReader<M>,
    StreamChunk<<M as C2cMethodSpec>::Output, <M as C2cMethodSpec>::Error>,
)>;

impl<M: C2cMethodSpec> C2cStreamReader<M> {
    /// Open a credit-bounded server stream and return `(reader, first_chunk)`.
    ///
    /// If the first chunk is already terminal (`Done`, `AppErr`, `StreamErr`),
    /// the returned reader starts in `Closed` state so `Drop` issues zero syscalls.
    pub fn open(
        endpoint: &LocalEndpoint<C2c<M>>,
        request: M::Request,
        initial_credit: u16,
        timeout_ticks: u64,
    ) -> StreamOpenOutcome<M> {
        Self::open_with(
            endpoint.binding(),
            request,
            initial_credit,
            default_cancel_hook,
            |framed, recv_buf| match endpoint.call_raw_bytes_bounded(
                framed,
                recv_buf,
                timeout_ticks,
            ) {
                CallOutcome::Reply(slice) => CallOutcome::Reply(slice.len()),
                CallOutcome::Refused(r) => CallOutcome::Refused(r),
                CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
            },
        )
    }

    /// Pure transport-injectable driver behind [`Self::open`] (used by tests and custom transports).
    pub fn open_with<CallFn>(
        binding: ServiceBinding,
        request: M::Request,
        initial_credit: u16,
        cancel_hook: CancelHook,
        mut call_fn: CallFn,
    ) -> StreamOpenOutcome<M>
    where
        CallFn: FnMut(&[u8], &mut [u8; IPC_BUF_SIZE]) -> CallOutcome<usize>,
    {
        if !is_valid_stream_credit(initial_credit) {
            return CallOutcome::Refused(Refusal::Rejected);
        }
        let open_frame = StreamOpen {
            initial_credit,
            request,
        };
        let mut send_buf = [0u8; IPC_BUF_SIZE];
        let len = match encode_framed_request(
            M::EXPORT_ID,
            M::SCHEMA_DIGEST8,
            0,
            &open_frame,
            &mut send_buf,
        ) {
            Ok(len) => len,
            Err(C2cHeaderError::PayloadOutOfBounds | C2cHeaderError::EncodeFailed) => {
                return CallOutcome::Refused(Refusal::TooLarge);
            }
            Err(_) => return CallOutcome::Refused(Refusal::Rejected),
        };

        let mut recv_buf = [0u8; IPC_BUF_SIZE];
        match call_fn(&send_buf[..len], &mut recv_buf) {
            CallOutcome::Reply(n) => {
                let bytes = &recv_buf[..n.min(IPC_BUF_SIZE)];
                let Ok(wire_rep) =
                    ipc_decode::<C2cWireReply<StreamChunk<M::Output, M::Error>, M::Error>>(bytes)
                else {
                    return CallOutcome::Uncertain(Uncertainty::Malformed);
                };
                match map_wire_reply(wire_rep) {
                    CallOutcome::Reply(Ok(chunk)) => {
                        let lifecycle = if chunk.tail.is_terminal() {
                            ReaderLifecycle::Closed
                        } else {
                            ReaderLifecycle::Active {
                                stream_id: chunk.stream_id,
                            }
                        };
                        let reader = Self {
                            service_id: M::SERVICE_ID,
                            binding,
                            schema_digest8: M::SCHEMA_DIGEST8,
                            credit: initial_credit,
                            lifecycle,
                            cancel_hook,
                            marker: PhantomData,
                        };
                        CallOutcome::Reply((reader, chunk))
                    }
                    CallOutcome::Reply(Err(app_err)) => {
                        let chunk = StreamChunk {
                            stream_id: 0,
                            seq: 0,
                            items: alloc::vec::Vec::new(),
                            tail: StreamTail::AppErr(app_err),
                        };
                        let reader = Self {
                            service_id: M::SERVICE_ID,
                            binding,
                            schema_digest8: M::SCHEMA_DIGEST8,
                            credit: initial_credit,
                            lifecycle: ReaderLifecycle::Closed,
                            cancel_hook,
                            marker: PhantomData,
                        };
                        CallOutcome::Reply((reader, chunk))
                    }
                    CallOutcome::Refused(r) => CallOutcome::Refused(r),
                    CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
                }
            }
            CallOutcome::Refused(r) => CallOutcome::Refused(r),
            CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
        }
    }

    pub const fn is_active(&self) -> bool {
        matches!(self.lifecycle, ReaderLifecycle::Active { .. })
    }

    /// Pull the next batch of up to `self.credit` items (1-operation-1-reply).
    pub fn pull_next(
        &mut self,
        timeout_ticks: u64,
    ) -> Option<CallOutcome<StreamChunk<M::Output, M::Error>>> {
        let service_id = self.service_id;
        let binding = self.binding;
        self.pull_next_with(|framed, recv_buf| {
            match crate::ipc::call_bytes(binding.tid as usize, framed, recv_buf, timeout_ticks) {
                Ok(bytes) => CallOutcome::Reply(bytes.len()),
                Err(err) => classify_against_binding(service_id, binding, err).into(),
            }
        })
    }

    /// Pure transport-injectable driver behind [`Self::pull_next`].
    pub fn pull_next_with<CallFn>(
        &mut self,
        mut call_fn: CallFn,
    ) -> Option<CallOutcome<StreamChunk<M::Output, M::Error>>>
    where
        CallFn: FnMut(&[u8], &mut [u8; IPC_BUF_SIZE]) -> CallOutcome<usize>,
    {
        let ReaderLifecycle::Active { stream_id } = self.lifecycle else {
            return None;
        };
        let pull = StreamPull {
            stream_id,
            credit: self.credit,
        };
        let mut send_buf = [0u8; 64];
        let Ok(len) = encode_framed_request(
            EXPORT_ID_STREAM_PULL,
            self.schema_digest8,
            0,
            &pull,
            &mut send_buf,
        ) else {
            self.lifecycle = ReaderLifecycle::Closed;
            return Some(CallOutcome::Refused(Refusal::Rejected));
        };
        let mut recv_buf = [0u8; IPC_BUF_SIZE];
        match call_fn(&send_buf[..len], &mut recv_buf) {
            CallOutcome::Reply(n) => {
                let bytes = &recv_buf[..n.min(IPC_BUF_SIZE)];
                let Ok(wire_rep) =
                    ipc_decode::<C2cWireReply<StreamChunk<M::Output, M::Error>, M::Error>>(bytes)
                else {
                    self.lifecycle = ReaderLifecycle::Closed;
                    return Some(CallOutcome::Uncertain(Uncertainty::Malformed));
                };
                match map_wire_reply(wire_rep) {
                    CallOutcome::Reply(Ok(chunk)) => {
                        if chunk.tail.is_terminal() {
                            self.lifecycle = ReaderLifecycle::Closed;
                        }
                        Some(CallOutcome::Reply(chunk))
                    }
                    CallOutcome::Reply(Err(app_err)) => {
                        self.lifecycle = ReaderLifecycle::Closed;
                        Some(CallOutcome::Reply(StreamChunk {
                            stream_id,
                            seq: 0,
                            items: alloc::vec::Vec::new(),
                            tail: StreamTail::AppErr(app_err),
                        }))
                    }
                    CallOutcome::Refused(r) => {
                        self.lifecycle = ReaderLifecycle::Closed;
                        Some(CallOutcome::Refused(r))
                    }
                    CallOutcome::Uncertain(u) => {
                        self.lifecycle = ReaderLifecycle::Closed;
                        Some(CallOutcome::Uncertain(u))
                    }
                }
            }
            CallOutcome::Refused(r) => {
                self.lifecycle = ReaderLifecycle::Closed;
                Some(CallOutcome::Refused(r))
            }
            CallOutcome::Uncertain(u) => {
                self.lifecycle = ReaderLifecycle::Closed;
                Some(CallOutcome::Uncertain(u))
            }
        }
    }
}

impl<M: C2cMethodSpec> Drop for C2cStreamReader<M> {
    fn drop(&mut self) {
        if let ReaderLifecycle::Active { stream_id } = self.lifecycle {
            self.lifecycle = ReaderLifecycle::Closed;
            let cancel = StreamCancel { stream_id };
            let mut send_buf = [0u8; 64];
            if let Ok(len) = encode_framed_request(
                EXPORT_ID_STREAM_CANCEL,
                self.schema_digest8,
                0,
                &cancel,
                &mut send_buf,
            ) {
                (self.cancel_hook)(
                    self.binding.tid as usize,
                    &send_buf[..len],
                    STREAM_CANCEL_DROP_TICKS,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use wire::c2c_diag;

    fn caller(cell_id: u64, generation: u64) -> CallerIdentity {
        CallerIdentity {
            flags: 0,
            cell_id,
            generation,
            sender_tid: cell_id * 10,
        }
    }

    #[test]
    fn stream_table_enforces_per_caller_quota_generation_check_and_lease_reclaim() {
        let mut table = BoundedStreamTable::<u32>::new();
        let c1 = caller(5, 1);

        let mut ids = [0u64; MAX_STREAMS_PER_CALLER];
        for (i, slot) in ids.iter_mut().enumerate() {
            *slot = table
                .open(&c1, 4, 100, 50, i as u32)
                .expect("open within quota");
        }
        assert_eq!(table.active_count(), 4);
        // 5th stream from same caller is refused
        assert_eq!(
            table.open(&c1, 4, 100, 50, 99),
            Err(StreamError::QuotaExceeded)
        );

        // Recycled cell_id with newer generation CANNOT hijack or cancel old stream!
        let c1_next_gen = caller(5, 2);
        assert_eq!(
            table.authorize_pull(&c1_next_gen, ids[0], 110, 50),
            Err(StreamError::WrongOwner)
        );
        assert_eq!(
            table.close(&c1_next_gen, ids[0]),
            Err(StreamError::WrongOwner)
        );

        // Pull from rightful owner renews lease to 120 + 50 = 170
        {
            let (_exp, seq, state) = table.authorize_pull(&c1, ids[0], 120, 50).unwrap();
            *seq += 2;
            *state += 10;
        }

        // At tick 155, un-renewed streams [1..3] (lease 150) expire automatically
        // WITHOUT requiring kernel OWNER_WATCH, while renewed ids[0] (lease 170) survives!
        assert_eq!(table.reap_expired(155), 3);
        assert_eq!(table.active_count(), 1);
        assert!(table.authorize_pull(&c1, ids[0], 160, 50).is_ok());

        // Stale stream_id after slot reuse is rejected by 32-bit nonce
        let stale_id = ids[1];
        let fresh_id = table.open(&c1, 4, 160, 50, 77).unwrap();
        assert_ne!(stale_id, fresh_id);
        assert_eq!(
            table.authorize_pull(&c1, stale_id, 161, 50),
            Err(StreamError::UnknownOrExpiredStream)
        );
    }

    static CANCEL_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CANCEL_BUDGET_SEEN: AtomicU64 = AtomicU64::new(0);

    fn record_cancel(_tid: usize, frame: &[u8], ticks: u64) {
        let (hdr, body) = C2cMethodHeader::decode_from_window(frame).expect("valid cancel header");
        assert_eq!(hdr.export_id, EXPORT_ID_STREAM_CANCEL);
        let cancel: StreamCancel = ipc_decode(body).expect("valid StreamCancel");
        assert_eq!(cancel.stream_id, 0x2_0000_1234);
        CANCEL_CALLS.fetch_add(1, Ordering::SeqCst);
        CANCEL_BUDGET_SEEN.store(ticks, Ordering::SeqCst);
    }

    #[test]
    fn reader_drop_sends_5_tick_bounded_cancel_only_when_active() {
        CANCEL_CALLS.store(0, Ordering::SeqCst);
        let fake_binding = ServiceBinding {
            tid: 99,
            cell_id: 12,
            generation: 1,
        };

        // Closed reader issues 0 cancel calls on Drop
        {
            let closed = C2cStreamReader::<c2c_diag::StreamSeq> {
                service_id: c2c_diag::SERVICE_ID,
                binding: fake_binding,
                schema_digest8: c2c_diag::SCHEMA_DIGEST8,
                credit: 4,
                lifecycle: ReaderLifecycle::Closed,
                cancel_hook: record_cancel,
                marker: PhantomData,
            };
            assert!(!closed.is_active());
        }
        assert_eq!(CANCEL_CALLS.load(Ordering::SeqCst), 0);

        // Active reader (early drop via `| take N` or Ctrl-C) sends bounded 5-tick StreamCancel
        {
            let active = C2cStreamReader::<c2c_diag::StreamSeq> {
                service_id: c2c_diag::SERVICE_ID,
                binding: fake_binding,
                schema_digest8: c2c_diag::SCHEMA_DIGEST8,
                credit: 4,
                lifecycle: ReaderLifecycle::Active {
                    stream_id: 0x2_0000_1234,
                },
                cancel_hook: record_cancel,
                marker: PhantomData,
            };
            assert!(active.is_active());
        }
        assert_eq!(CANCEL_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(
            CANCEL_BUDGET_SEEN.load(Ordering::SeqCst),
            STREAM_CANCEL_DROP_TICKS
        );
    }

    #[test]
    fn stream_reader_open_and_pull_next_round_trip_and_guest_principal_isolation() {
        use alloc::string::String;
        use wire::c2c_diag::{DiagError, StreamSeq, StreamSeqIn, StreamSeqItem};
        use wire::ipc::encode as ipc_encode;

        // 1) H-1 isolation: native hypervisor and two guest proxy TIDs cannot pull/cancel each other
        let mut table = BoundedStreamTable::<u32>::new();
        let hv_owner = Owner {
            cell_id: 14,
            generation: 1,
        };
        let p_native = CallPrincipal::Native(hv_owner);
        let p_guest_a = CallPrincipal::GuestBridge {
            proxy: hv_owner,
            proxy_tid: 100,
        };
        let p_guest_b = CallPrincipal::GuestBridge {
            proxy: hv_owner,
            proxy_tid: 200,
        };
        let sid_a = table.open_for(p_guest_a, 4, 10, 50, 1).unwrap();
        let sid_nat = table.open_for(p_native, 4, 10, 50, 2).unwrap();
        assert_eq!(
            table.authorize_pull_for(p_guest_b, sid_a, 12, 50),
            Err(StreamError::WrongOwner)
        );
        assert_eq!(
            table.close_for(p_guest_b, sid_a),
            Err(StreamError::WrongOwner)
        );
        assert_eq!(
            table.authorize_pull_for(p_guest_a, sid_nat, 12, 50),
            Err(StreamError::WrongOwner)
        );
        assert_eq!(table.reap_owner(hv_owner), 2);

        // 2) Full C2cStreamReader open_with -> pull_next_with -> Done lifecycle (zero cancel on drop)
        static ROUND_TRIP_CANCEL_CALLS: AtomicUsize = AtomicUsize::new(0);
        fn record_round_trip_cancel(_tid: usize, _frame: &[u8], _ticks: u64) {
            ROUND_TRIP_CANCEL_CALLS.fetch_add(1, Ordering::SeqCst);
        }
        ROUND_TRIP_CANCEL_CALLS.store(0, Ordering::SeqCst);
        let fake_binding = ServiceBinding {
            tid: 99,
            cell_id: 12,
            generation: 1,
        };
        let CallOutcome::Reply((mut reader, first)) = C2cStreamReader::<StreamSeq>::open_with(
            fake_binding,
            StreamSeqIn {
                count: 2,
                prefix: String::from("r"),
                fail_at: None,
            },
            1,
            record_round_trip_cancel,
            |framed, recv_buf| {
                let (hdr, _) = C2cMethodHeader::decode_from_window(framed).unwrap();
                assert_eq!(hdr.export_id, StreamSeq::EXPORT_ID);
                let chunk = C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(
                    StreamChunk {
                        stream_id: 0x2_0000_1234,
                        seq: 0,
                        items: alloc::vec![StreamSeqItem {
                            seq: 0,
                            label: String::from("r-0"),
                        }],
                        tail: StreamTail::Continues,
                    },
                );
                let enc = ipc_encode(&chunk, recv_buf).unwrap();
                CallOutcome::Reply(enc.len())
            },
        ) else {
            panic!("expected Reply");
        };
        assert!(reader.is_active());
        assert_eq!(first.items.len(), 1);

        let CallOutcome::Reply(second) = reader
            .pull_next_with(|framed, recv_buf| {
                let (hdr, _) = C2cMethodHeader::decode_from_window(framed).unwrap();
                assert_eq!(hdr.export_id, EXPORT_ID_STREAM_PULL);
                let chunk = C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(
                    StreamChunk {
                        stream_id: 0x2_0000_1234,
                        seq: 1,
                        items: alloc::vec![StreamSeqItem {
                            seq: 1,
                            label: String::from("r-1"),
                        }],
                        tail: StreamTail::Done,
                    },
                );
                let enc = ipc_encode(&chunk, recv_buf).unwrap();
                CallOutcome::Reply(enc.len())
            })
            .expect("second chunk")
        else {
            panic!("expected Reply");
        };
        assert_eq!(second.items.len(), 1);
        assert_eq!(second.tail, StreamTail::Done);
        assert!(!reader.is_active());
        assert!(reader.pull_next_with(|_, _| unreachable!()).is_none());
        drop(reader);
        assert_eq!(ROUND_TRIP_CANCEL_CALLS.load(Ordering::SeqCst), 0);
    }
}
