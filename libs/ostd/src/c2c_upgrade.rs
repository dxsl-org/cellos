// SPDX-License-Identifier: MPL-2.0
//! Caller-allocated `LocalPipe` `upgrade` handoff ([`CallerPipeUpgrade`],
//! [`BoundedUpgradeTable`], and sentinel-verified [`read_bulk_pipe_verified`]).
//!
//! Memory quota (`Account::Memory`) is billed exclusively to the Caller via
//! `sys_pipe_create`; the Caller immediately closes its local duplicate of
//! `peer_end` after `sys_pipe_share`, and any raw `Ok(0)` EOF prior to the
//! 17-byte `[0u32, status, total_bytes, crc32]` sentinel classifies as
//! [`CallOutcome::Uncertain`] rather than silent truncation.

#![forbid(unsafe_code)]

use abi::caller_identity::CallerIdentity;
use abi::service_binding::{ServiceBinding, SERVICE_BINDING_LEN};
use alloc::vec::Vec;
use wire::c2c_upgrade::{
    BulkDecodeError, BulkDirection, BulkPipeDecoder, BulkTrailerSummary, BulkTransportKind,
    UpgradeError,
};

use crate::call_outcome::{CallOutcome, Refusal, Uncertainty};
use crate::service::{classify_call_failure, CallFailure, Owner};
use crate::syscall::{
    sys_get_scheduler_ticks, sys_lookup_service_bound, sys_pipe_close, sys_pipe_create,
    sys_pipe_read, sys_pipe_share, sys_pipe_write, PipeError, PipeHandle,
};

/// Maximum concurrent active upgraded pipes per caller `(cell_id, generation)`.
pub const MAX_UPGRADES_PER_CALLER: usize = 2;
/// Maximum concurrent active upgraded pipes across one provider service.
pub const MAX_UPGRADES_PER_SERVICE: usize = 8;
/// Default provider-side lease (`1_500` ticks = 15 s) so `Ctrl-Z` stopped callers never pin pipes.
pub const DEFAULT_UPGRADE_LEASE_TICKS: u64 = 1_500;
/// Bounded per-read slice (`5` ticks = 50 ms) distinguishing immediate EOF from empty wait.
const READ_SLICE_TICKS: u64 = 5;
/// Bounded per-pump write slice (`1` tick = 10 ms; `0` would be untimed blocking in kernel!).
const WRITE_PUMP_TICKS: u64 = 1;
/// Maximum number of full/stalled pipe probes allowed per pump turn so a turn never
/// blocks `N * 1 tick` across all 8 slots when multiple readers are stalled.
const MAX_STALL_PROBES_PER_TURN: usize = 1;
/// Bounded history of recently closed pipe IDs rejected against replay.
const MAX_CLOSED_PIPE_HISTORY: usize = 32;

/// RAII owner for one kernel [`PipeHandle`] (Law 8: guaranteed `sys_pipe_close` on `Drop`).
pub struct OwnedPipeEnd {
    handle: Option<PipeHandle>,
    close_fn: fn(PipeHandle),
}

fn kernel_pipe_close(handle: PipeHandle) {
    let _ = sys_pipe_close(handle);
}

impl OwnedPipeEnd {
    /// Wrap an owned kernel [`PipeHandle`].
    pub const fn new(handle: PipeHandle) -> Self {
        Self {
            handle: Some(handle),
            close_fn: kernel_pipe_close,
        }
    }

    #[cfg(test)]
    const fn with_closer(handle: PipeHandle, close_fn: fn(PipeHandle)) -> Self {
        Self {
            handle: Some(handle),
            close_fn,
        }
    }

    pub const fn raw(&self) -> Option<PipeHandle> {
        self.handle
    }
}

impl Drop for OwnedPipeEnd {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            (self.close_fn)(h);
        }
    }
}

/// Prepared caller-allocated `LocalPipe` ready for `UpgradeHandshake`.
pub struct CallerPipeUpgrade {
    pub local_end: OwnedPipeEnd,
    pub transport: BulkTransportKind,
}

impl CallerPipeUpgrade {
    /// Allocate a kernel pipe charged to the Caller, share `peer_end` into
    /// `provider_tid`, and **immediately close the Caller's copy of `peer_end`**
    /// so reference count on `peer_end` is `1` (held solely by the Provider).
    pub fn allocate_and_share(
        provider_tid: usize,
        capacity: usize,
        direction: BulkDirection,
    ) -> Result<Self, Refusal> {
        let (read_h, write_h) = sys_pipe_create(capacity).map_err(|_| Refusal::Busy)?;
        let read_guard = OwnedPipeEnd::new(read_h);
        let write_guard = OwnedPipeEnd::new(write_h);

        let (local_end, peer_guard) = match direction {
            BulkDirection::ProviderToCaller => (read_guard, write_guard),
            BulkDirection::CallerToProvider => (write_guard, read_guard),
        };
        let peer_h = peer_guard.raw().ok_or(Refusal::Rejected)?;
        sys_pipe_share(peer_h, provider_tid).map_err(|_| Refusal::Rejected)?;
        // Drop `peer_guard` right now -> calls `sys_pipe_close(peer_h)` locally!
        drop(peer_guard);

        Ok(Self {
            local_end,
            transport: BulkTransportKind::CallerLocalPipe {
                peer_end_raw: peer_h.0 as u64,
                direction,
            },
        })
    }
}

struct UpgradeSlot<S> {
    session_id: u64,
    owner: Owner,
    pipe_id: usize,
    peer_end: OwnedPipeEnd,
    direction: BulkDirection,
    lease_until_ticks: u64,
    state: S,
}

/// Provider-side table enforcing `MAX_UPGRADES_PER_CALLER = 2`,
/// `MAX_UPGRADES_PER_SERVICE = 8`, duplicate/protected/below-watermark `PipeHandle`
/// rejection, `PipeEnd` bit verification, and bounded-stall round-robin pumping.
pub struct BoundedUpgradeTable<S> {
    slots: [Option<UpgradeSlot<S>>; MAX_UPGRADES_PER_SERVICE],
    nonce: u32,
    pump_cursor: usize,
    min_pipe_id_watermark: usize,
    protected_pipe_ids: Vec<usize>,
    recent_pipe_ids: Vec<usize>,
    close_fn: fn(PipeHandle),
}

impl<S> Default for BoundedUpgradeTable<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> BoundedUpgradeTable<S> {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_UPGRADES_PER_SERVICE],
            nonce: 0xC2CB_0001,
            pump_cursor: 0,
            min_pipe_id_watermark: 0,
            protected_pipe_ids: Vec::new(),
            recent_pipe_ids: Vec::new(),
            close_fn: kernel_pipe_close,
        }
    }

    #[cfg(test)]
    const fn with_closer(close_fn: fn(PipeHandle)) -> Self {
        Self {
            slots: [const { None }; MAX_UPGRADES_PER_SERVICE],
            nonce: 0xC2CB_0001,
            pump_cursor: 0,
            min_pipe_id_watermark: 0,
            protected_pipe_ids: Vec::new(),
            recent_pipe_ids: Vec::new(),
            close_fn,
        }
    }

    /// Protect an ambient/internal pipe owned by the provider (e.g. stdio) so no caller
    /// can ever name, hijack, or cause `sys_pipe_close` on it.
    pub fn protect_pipe_handle(&mut self, handle: PipeHandle) {
        self.protect_pipe_id(handle.0 >> 1);
    }

    /// Protect a specific kernel pipe ID from ever being admitted or closed by callers.
    pub fn protect_pipe_id(&mut self, pipe_id: usize) {
        if pipe_id != 0 && !self.protected_pipe_ids.contains(&pipe_id) {
            self.protected_pipe_ids.push(pipe_id);
        }
    }

    /// Set a strict minimum pipe ID watermark (`pipe_id <= watermark` rejected).
    pub fn set_pipe_id_watermark(&mut self, watermark: usize) {
        self.min_pipe_id_watermark = self.min_pipe_id_watermark.max(watermark);
    }

    /// Allocate and immediately close a tiny probe pipe at service startup to watermark
    /// `NEXT_PIPE_ID`, guaranteeing no caller can ever guess or target pre-existing pipes
    /// created before the provider started (stdin/stdout/stderr/boot pipes).
    pub fn arm_pipe_watermark(&mut self) {
        #[cfg(any(target_os = "none", target_os = "cellos"))]
        if let Ok((read_h, write_h)) = sys_pipe_create(64) {
            let probe_id = read_h.0 >> 1;
            let _ = sys_pipe_close(read_h);
            let _ = sys_pipe_close(write_h);
            self.set_pipe_id_watermark(probe_id);
        }
    }

    fn record_recent_pipe_id(&mut self, pipe_id: usize) {
        if self.recent_pipe_ids.contains(&pipe_id) {
            return;
        }
        if self.recent_pipe_ids.len() >= MAX_CLOSED_PIPE_HISTORY {
            self.recent_pipe_ids.remove(0);
        }
        self.recent_pipe_ids.push(pipe_id);
    }

    /// Reclaim expired sessions (closing their `OwnedPipeEnd`s so readers wake).
    pub fn reap_expired(&mut self, now_ticks: u64) -> usize {
        let mut reaped = 0;
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|entry| now_ticks >= entry.lease_until_ticks)
            {
                *slot = None;
                reaped += 1;
            }
        }
        reaped
    }

    /// Reclaim sessions belonging to a dead/replaced caller incarnation.
    pub fn reap_owner(&mut self, owner: Owner) -> usize {
        let mut reaped = 0;
        for slot in &mut self.slots {
            if slot.as_ref().is_some_and(|entry| entry.owner == owner) {
                *slot = None;
                reaped += 1;
            }
        }
        reaped
    }

    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Explicitly close an active bulk session by `(caller, session_id)`.
    pub fn close_session(&mut self, caller: &CallerIdentity, session_id: u64) -> bool {
        let owner = Owner::of(caller);
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|e| e.session_id == session_id && e.owner == owner)
            {
                *slot = None;
                return true;
            }
        }
        false
    }

    /// Validate and admit a caller-shared `peer_end` into the table.
    ///
    /// Security invariant (H-2): ALL validations (watermark, protected handles, active
    /// duplicates, replay history, caller identity, direction bit, per-caller and
    /// per-service quota) complete **before** constructing [`OwnedPipeEnd`]. Rejected
    /// handshakes NEVER call `sys_pipe_close` on an unproven handle, preventing a
    /// malicious caller from closing unrelated provider or sibling-caller pipes.
    ///
    /// Residual trade-off (Law 1 freeze): without kernel `PipeShare` sender provenance,
    /// a legitimate caller whose already-shared `peer_end` is rejected before admission
    /// leaves that handle open in the provider's handle table until provider restart.
    /// Full closure requires a future Law-1 boundary record adding sender-attested pipe
    /// transfer; callers should validate arguments locally before allocating/sharing.
    pub fn admit_local_pipe(
        &mut self,
        caller: &CallerIdentity,
        peer_end_raw: u64,
        direction: BulkDirection,
        now_ticks: u64,
        lease_ticks: u64,
        state: S,
    ) -> Result<u64, UpgradeError> {
        let raw_usize =
            usize::try_from(peer_end_raw).map_err(|_| UpgradeError::InvalidPipeHandle)?;
        let pipe_id = raw_usize >> 1;
        if pipe_id == 0
            || pipe_id <= self.min_pipe_id_watermark
            || self.protected_pipe_ids.contains(&pipe_id)
        {
            return Err(UpgradeError::InvalidPipeHandle);
        }

        self.reap_expired(now_ticks);

        // Reject both currently-active pipe IDs and recently-closed pipe IDs (no replay).
        if self
            .slots
            .iter()
            .flatten()
            .any(|entry| entry.pipe_id == pipe_id)
            || self.recent_pipe_ids.contains(&pipe_id)
        {
            return Err(UpgradeError::DuplicatePipeHandle);
        }

        if caller.cell_id == 0 || caller.generation == 0 {
            return Err(UpgradeError::InvalidPipeHandle);
        }
        if (raw_usize & 1) != direction.expected_peer_end_bit() {
            return Err(UpgradeError::WrongPipeDirection);
        }

        let owner = Owner::of(caller);
        let caller_count = self
            .slots
            .iter()
            .flatten()
            .filter(|e| e.owner == owner)
            .count();
        if caller_count >= MAX_UPGRADES_PER_CALLER {
            return Err(UpgradeError::QuotaExceeded);
        }
        let Some(slot_idx) = self.slots.iter().position(Option::is_none) else {
            return Err(UpgradeError::QuotaExceeded);
        };

        // Construct RAII guard only after all admission invariants pass.
        let guard = OwnedPipeEnd {
            handle: Some(PipeHandle(raw_usize)),
            close_fn: self.close_fn,
        };
        self.record_recent_pipe_id(pipe_id);

        self.nonce = self.nonce.wrapping_add(0x9E37_79B9) | 1;
        let session_id = (((slot_idx as u64) + 1) << 32) | (self.nonce as u64);
        self.slots[slot_idx] = Some(UpgradeSlot {
            session_id,
            owner,
            pipe_id,
            peer_end: guard,
            direction,
            lease_until_ticks: now_ticks.saturating_add(lease_ticks.max(1)),
            state,
        });
        Ok(session_id)
    }

    /// Drive one round-robin pump pass across active `ProviderToCaller` sessions,
    /// capping stalled (`Ok(0)`) writes to at most `MAX_STALL_PROBES_PER_TURN = 1`
    /// so full pipes never block a service turn for `N * 1 tick`.
    pub fn pump_outgoing_turn<Peek, Adv>(&mut self, now_ticks: u64, peek_fn: Peek, advance_fn: Adv)
    where
        Peek: FnMut(&mut S) -> (&[u8], bool),
        Adv: FnMut(&mut S, usize) -> bool,
    {
        self.pump_outgoing_turn_with(now_ticks, peek_fn, advance_fn, |handle, bytes| {
            sys_pipe_write(handle, bytes, WRITE_PUMP_TICKS)
        });
    }

    /// Testable driver behind [`Self::pump_outgoing_turn`].
    pub fn pump_outgoing_turn_with<Peek, Adv, W>(
        &mut self,
        now_ticks: u64,
        mut peek_fn: Peek,
        mut advance_fn: Adv,
        mut write_fn: W,
    ) where
        Peek: FnMut(&mut S) -> (&[u8], bool),
        Adv: FnMut(&mut S, usize) -> bool,
        W: FnMut(PipeHandle, &[u8]) -> Result<usize, PipeError>,
    {
        self.reap_expired(now_ticks);
        let n = self.slots.len();
        let start = self.pump_cursor % n;
        let mut stalled_probes = 0usize;
        for step in 0..n {
            let idx = (start + step) % n;
            let mut finished_or_dead = false;
            let mut hit_stall = false;
            if let Some(entry) = self.slots[idx].as_mut() {
                if entry.direction != BulkDirection::ProviderToCaller {
                    continue;
                }
                let Some(handle) = entry.peer_end.raw() else {
                    self.slots[idx] = None;
                    continue;
                };
                let (pending_bytes, done_when_empty) = peek_fn(&mut entry.state);
                if pending_bytes.is_empty() {
                    finished_or_dead = done_when_empty;
                } else {
                    match write_fn(handle, pending_bytes) {
                        Ok(0) => {
                            hit_stall = true;
                        }
                        Ok(written) => {
                            finished_or_dead = advance_fn(&mut entry.state, written);
                        }
                        Err(PipeError::BrokenPipe | PipeError::NotOwned | PipeError::Other) => {
                            finished_or_dead = true;
                        }
                    }
                }
            }
            if finished_or_dead {
                self.slots[idx] = None;
            }
            if hit_stall {
                stalled_probes += 1;
                self.pump_cursor = (idx + 1) % n;
                if stalled_probes >= MAX_STALL_PROBES_PER_TURN {
                    break;
                }
            }
        }
    }

    /// Specialized round-robin pump for sessions holding an [`OutgoingWireBuffer`].
    pub fn pump_wire_buffers(&mut self, now_ticks: u64)
    where
        S: AsMut<OutgoingWireBuffer>,
    {
        self.pump_wire_buffers_with(now_ticks, |h, bytes| {
            sys_pipe_write(h, bytes, WRITE_PUMP_TICKS)
        });
    }

    /// Prime a single newly-admitted session (e.g. inside handshake) without touching
    /// other sessions whose pipes may currently be full.
    pub fn pump_single_session(&mut self, session_id: u64, now_ticks: u64)
    where
        S: AsMut<OutgoingWireBuffer>,
    {
        self.pump_single_session_with(session_id, now_ticks, |h, bytes| {
            sys_pipe_write(h, bytes, WRITE_PUMP_TICKS)
        });
    }

    pub fn pump_single_session_with<W>(&mut self, session_id: u64, now_ticks: u64, mut write_fn: W)
    where
        S: AsMut<OutgoingWireBuffer>,
        W: FnMut(PipeHandle, &[u8]) -> Result<usize, PipeError>,
    {
        self.reap_expired(now_ticks);
        for slot in &mut self.slots {
            let mut close_now = false;
            if let Some(entry) = slot.as_mut() {
                if entry.session_id != session_id {
                    continue;
                }
                if let Some(handle) = entry.peer_end.raw() {
                    let buf = entry.state.as_mut();
                    let rem = buf.remaining();
                    if rem.is_empty() {
                        close_now = true;
                    } else {
                        match write_fn(handle, rem) {
                            Ok(0) => {}
                            Ok(n) => {
                                buf.advance(n);
                                if buf.remaining().is_empty() {
                                    close_now = true;
                                }
                            }
                            Err(_) => close_now = true,
                        }
                    }
                } else {
                    close_now = true;
                }
                if close_now {
                    *slot = None;
                }
                return;
            }
        }
    }

    pub fn pump_wire_buffers_with<W>(&mut self, now_ticks: u64, mut write_fn: W)
    where
        S: AsMut<OutgoingWireBuffer>,
        W: FnMut(PipeHandle, &[u8]) -> Result<usize, PipeError>,
    {
        self.reap_expired(now_ticks);
        let n = self.slots.len();
        let start = self.pump_cursor % n;
        let mut stalled_probes = 0usize;
        for step in 0..n {
            let idx = (start + step) % n;
            let mut close_now = false;
            let mut hit_stall = false;
            if let Some(entry) = self.slots[idx].as_mut() {
                if let Some(handle) = entry.peer_end.raw() {
                    let buf = entry.state.as_mut();
                    let rem = buf.remaining();
                    if rem.is_empty() {
                        close_now = true;
                    } else {
                        match write_fn(handle, rem) {
                            Ok(0) => {
                                hit_stall = true;
                            }
                            Ok(n) => {
                                buf.advance(n);
                                if buf.remaining().is_empty() {
                                    close_now = true;
                                }
                            }
                            Err(_) => close_now = true,
                        }
                    }
                } else {
                    close_now = true;
                }
            }
            if close_now {
                self.slots[idx] = None;
            }
            if hit_stall {
                stalled_probes += 1;
                self.pump_cursor = (idx + 1) % n;
                if stalled_probes >= MAX_STALL_PROBES_PER_TURN {
                    break;
                }
            }
        }
    }
}

/// Owned cursor over pre-encoded `[len, bytes]* + [0u32, status, total_bytes, crc32]` bytes.
pub struct OutgoingWireBuffer {
    bytes: Vec<u8>,
    cursor: usize,
}

impl OutgoingWireBuffer {
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, cursor: 0 }
    }

    pub fn remaining(&self) -> &[u8] {
        &self.bytes[self.cursor..]
    }

    pub fn advance(&mut self, count: usize) {
        self.cursor = (self.cursor + count).min(self.bytes.len());
    }
}

impl AsMut<OutgoingWireBuffer> for OutgoingWireBuffer {
    fn as_mut(&mut self) -> &mut OutgoingWireBuffer {
        self
    }
}

/// Drain a `ProviderToCaller` `LocalPipe` up to `timeout_ticks` and verify the
/// 17-byte CRC32 sentinel trailer.
///
/// Any raw `Ok(0)` EOF before the sentinel or any CRC32/length mismatch classifies
/// as [`CallOutcome::Uncertain`] (`ProviderReplaced` if `binding` went stale, else
/// `ProviderFailed`), never as a clean truncated payload.
pub fn read_bulk_pipe_verified(
    service_id: u16,
    binding: ServiceBinding,
    read_end: &OwnedPipeEnd,
    max_bytes: u64,
    timeout_ticks: u64,
) -> CallOutcome<(Vec<u8>, BulkTrailerSummary)> {
    let Some(handle) = read_end.raw() else {
        return CallOutcome::Refused(Refusal::Rejected);
    };
    let started = sys_get_scheduler_ticks().unwrap_or(0);
    read_bulk_from_source(
        max_bytes,
        timeout_ticks,
        || sys_get_scheduler_ticks().unwrap_or(started),
        |dst, slice_ticks| sys_pipe_read(handle, dst, slice_ticks),
        || {
            let mut record = [0u8; SERVICE_BINDING_LEN];
            let live = sys_lookup_service_bound(service_id, &mut record);
            classify_call_failure(binding, live) == CallFailure::StaleBinding
        },
    )
}

/// Pure testable driver behind [`read_bulk_pipe_verified`].
pub fn read_bulk_from_source<Clock, ReadFn, StaleFn>(
    max_bytes: u64,
    timeout_ticks: u64,
    mut now_ticks: Clock,
    mut read_fn: ReadFn,
    mut is_binding_stale: StaleFn,
) -> CallOutcome<(Vec<u8>, BulkTrailerSummary)>
where
    Clock: FnMut() -> u64,
    ReadFn: FnMut(&mut [u8], u64) -> Result<usize, PipeError>,
    StaleFn: FnMut() -> bool,
{
    let start = now_ticks();
    let mut decoder = BulkPipeDecoder::new(max_bytes);
    let mut payload = Vec::new();
    let mut buf = [0u8; 512];

    loop {
        if decoder.is_complete() {
            return match decoder.finish_on_eof() {
                Ok(summary) => CallOutcome::Reply((payload, summary)),
                Err(_) => classify_bulk_uncertainty(is_binding_stale()),
            };
        }

        let before = now_ticks();
        let elapsed = before.wrapping_sub(start);
        if elapsed >= timeout_ticks {
            return CallOutcome::Uncertain(if is_binding_stale() {
                Uncertainty::ProviderReplaced
            } else {
                Uncertainty::Expired
            });
        }
        let budget = (timeout_ticks - elapsed).clamp(1, READ_SLICE_TICKS);

        match read_fn(&mut buf, budget) {
            Ok(0) => {
                let after = now_ticks();
                // If `sys_pipe_read` returned 0 before the slice budget elapsed,
                // the writer end closed (raw EOF) without writing the sentinel!
                if after.wrapping_sub(before) < budget {
                    return match decoder.finish_on_eof() {
                        Ok(summary) => CallOutcome::Reply((payload, summary)),
                        Err(BulkDecodeError::PrematureEofWithoutSentinel | _) => {
                            classify_bulk_uncertainty(is_binding_stale())
                        }
                    };
                }
            }
            Ok(n) => {
                if decoder.push_bytes(&buf[..n], &mut payload).is_err() {
                    return classify_bulk_uncertainty(is_binding_stale());
                }
            }
            Err(_) => return classify_bulk_uncertainty(is_binding_stale()),
        }
    }
}

const fn classify_bulk_uncertainty<T>(stale: bool) -> CallOutcome<T> {
    CallOutcome::Uncertain(if stale {
        Uncertainty::ProviderReplaced
    } else {
        Uncertainty::ProviderFailed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use wire::c2c_upgrade::{BulkPipeEncoder, BULK_STATUS_OK, BULK_TRAILER_LEN};

    static CLOSED_HANDLES: AtomicUsize = AtomicUsize::new(0);

    fn count_close(_h: PipeHandle) {
        CLOSED_HANDLES.fetch_add(1, Ordering::SeqCst);
    }

    fn sample_caller(cell_id: u64, gen_id: u64) -> CallerIdentity {
        CallerIdentity {
            flags: 0,
            cell_id,
            generation: gen_id,
            sender_tid: 30,
        }
    }

    #[test]
    fn upgrade_table_rejects_duplicate_pipe_wrong_direction_and_reaps_leases() {
        CLOSED_HANDLES.store(0, Ordering::SeqCst);
        let mut table = BoundedUpgradeTable::<OutgoingWireBuffer>::with_closer(count_close);
        table.set_pipe_id_watermark(3);
        table.protect_pipe_id(4);
        let c1 = sample_caller(9, 1);

        // Pipe ID <= watermark (e.g. provider's pre-existing stdio pipe) is rejected WITHOUT closing!
        let pre_existing_raw = ((2u64) << 1) | 1;
        assert_eq!(
            table.admit_local_pipe(
                &c1,
                pre_existing_raw,
                BulkDirection::ProviderToCaller,
                10,
                100,
                OutgoingWireBuffer::new(Vec::new()),
            ),
            Err(UpgradeError::InvalidPipeHandle)
        );
        // Protected ambient pipe is rejected WITHOUT closing!
        let protected_raw = ((4u64) << 1) | 1;
        assert_eq!(
            table.admit_local_pipe(
                &c1,
                protected_raw,
                BulkDirection::ProviderToCaller,
                10,
                100,
                OutgoingWireBuffer::new(Vec::new()),
            ),
            Err(UpgradeError::InvalidPipeHandle)
        );

        // Pipe ID 5, Write end => (5 << 1) | 1 = 11
        let write_raw = ((5u64) << 1) | 1;
        let read_raw = (6u64) << 1; // bit 0 == 0 (Read end)

        // H-2: Wrong direction bit for ProviderToCaller is rejected WITHOUT closing an unproven handle!
        assert_eq!(
            table.admit_local_pipe(
                &c1,
                read_raw,
                BulkDirection::ProviderToCaller,
                10,
                100,
                OutgoingWireBuffer::new(Vec::new()),
            ),
            Err(UpgradeError::WrongPipeDirection)
        );
        assert_eq!(CLOSED_HANDLES.load(Ordering::SeqCst), 0);

        // Valid write handle admitted
        let _sid = table
            .admit_local_pipe(
                &c1,
                write_raw,
                BulkDirection::ProviderToCaller,
                10,
                100,
                OutgoingWireBuffer::new(alloc::vec![1, 2, 3]),
            )
            .expect("admit valid write pipe");
        assert_eq!(table.active_count(), 1);

        // Duplicate pipe ID (even from another caller or opposite end) is rejected WITHOUT closing active slot!
        let c2 = sample_caller(10, 1);
        assert_eq!(
            table.admit_local_pipe(
                &c2,
                write_raw,
                BulkDirection::ProviderToCaller,
                12,
                100,
                OutgoingWireBuffer::new(Vec::new()),
            ),
            Err(UpgradeError::DuplicatePipeHandle)
        );
        assert_eq!(table.active_count(), 1);
        assert_eq!(CLOSED_HANDLES.load(Ordering::SeqCst), 0);

        // Lease expiry at tick 110 closes the active pipe handle cleanly
        assert_eq!(table.reap_expired(110), 1);
        assert_eq!(table.active_count(), 0);
        assert_eq!(CLOSED_HANDLES.load(Ordering::SeqCst), 1);

        // Replay of recently-closed pipe_id 5 is rejected!
        assert_eq!(
            table.admit_local_pipe(
                &c1,
                write_raw,
                BulkDirection::ProviderToCaller,
                115,
                100,
                OutgoingWireBuffer::new(Vec::new()),
            ),
            Err(UpgradeError::DuplicatePipeHandle)
        );

        // Round-robin stall cap: 2 stalled pipes must probe at most 1 stalled pipe per turn!
        let stall_a = ((10u64) << 1) | 1;
        let stall_b = ((11u64) << 1) | 1;
        table
            .admit_local_pipe(
                &c1,
                stall_a,
                BulkDirection::ProviderToCaller,
                116,
                100,
                OutgoingWireBuffer::new(alloc::vec![1, 2]),
            )
            .unwrap();
        table
            .admit_local_pipe(
                &c1,
                stall_b,
                BulkDirection::ProviderToCaller,
                116,
                100,
                OutgoingWireBuffer::new(alloc::vec![3, 4]),
            )
            .unwrap();
        let mut probed = Vec::new();
        table.pump_wire_buffers_with(117, |h, _| {
            probed.push(h.0);
            Ok(0) // stalled!
        });
        assert_eq!(
            probed.len(),
            1,
            "pump pass must cap stalled writes to 1 per turn"
        );
        table.pump_wire_buffers_with(118, |h, _| {
            probed.push(h.0);
            Ok(0)
        });
        assert_eq!(probed.len(), 2);
        assert_ne!(
            probed[0], probed[1],
            "round-robin cursor must rotate to next slot"
        );
        assert_eq!(table.reap_expired(300), 2);

        // Partial writes through `pump_outgoing_turn_with` advance caller cursor without re-sending!
        let write_raw2 = ((7u64) << 1) | 1;
        table
            .admit_local_pipe(
                &c1,
                write_raw2,
                BulkDirection::ProviderToCaller,
                310,
                100,
                OutgoingWireBuffer::new(alloc::vec![10, 20, 30, 40, 50]),
            )
            .unwrap();
        let mut sink = Vec::new();
        table.pump_outgoing_turn_with(
            311,
            |st| (st.remaining(), true),
            |st, n| {
                st.advance(n);
                st.remaining().is_empty()
            },
            |_h, slice| {
                let take = slice.len().min(2);
                sink.extend_from_slice(&slice[..take]);
                Ok(take)
            },
        );
        assert_eq!(sink, alloc::vec![10, 20]);
        assert_eq!(table.active_count(), 1);
        for _ in 0..2 {
            table.pump_outgoing_turn_with(
                312,
                |st| (st.remaining(), true),
                |st, n| {
                    st.advance(n);
                    st.remaining().is_empty()
                },
                |_h, slice| {
                    let take = slice.len().min(2);
                    sink.extend_from_slice(&slice[..take]);
                    Ok(take)
                },
            );
        }
        assert_eq!(sink, alloc::vec![10, 20, 30, 40, 50]);
        assert_eq!(table.active_count(), 0);
        let _ = OwnedPipeEnd::with_closer(PipeHandle(99), count_close);
    }

    #[test]
    fn bulk_reader_reports_uncertain_on_eof_before_sentinel_and_reply_with_valid_sentinel() {
        let mut enc = BulkPipeEncoder::new();
        let mut full_wire = Vec::new();
        enc.encode_chunk(b"varlink-inspired-upgrade-payload", &mut full_wire)
            .unwrap();
        full_wire.extend_from_slice(&enc.encode_trailer(BULK_STATUS_OK));

        // Case A: Provider crashes before writing sentinel 0u32 -> raw pipe returns Ok(0) immediately
        let cut_wire = &full_wire[..full_wire.len() - BULK_TRAILER_LEN];
        let mut off_a = 0usize;
        let tick_a = 100u64;
        let truncated_outcome = read_bulk_from_source(
            4096,
            200,
            || tick_a,
            |dst, _budget| {
                if off_a >= cut_wire.len() {
                    Ok(0) // immediate EOF without advancing clock!
                } else {
                    let n = (cut_wire.len() - off_a).min(dst.len()).min(7);
                    dst[..n].copy_from_slice(&cut_wire[off_a..off_a + n]);
                    off_a += n;
                    Ok(n)
                }
            },
            || false,
        );
        assert_eq!(
            truncated_outcome,
            CallOutcome::Uncertain(Uncertainty::ProviderFailed)
        );

        // Same cut when provider binding changed -> ProviderReplaced!
        let mut off_b = 0usize;
        let replaced_outcome = read_bulk_from_source(
            4096,
            200,
            || tick_a,
            |dst, _budget| {
                if off_b >= cut_wire.len() {
                    Ok(0)
                } else {
                    let n = (cut_wire.len() - off_b).min(dst.len());
                    dst[..n].copy_from_slice(&cut_wire[off_b..off_b + n]);
                    off_b += n;
                    Ok(n)
                }
            },
            || true,
        );
        assert_eq!(
            replaced_outcome,
            CallOutcome::Uncertain(Uncertainty::ProviderReplaced)
        );

        // Case B: Complete stream with valid CRC32 sentinel trailer -> CallOutcome::Reply!
        let mut off_c = 0usize;
        let ok_outcome = read_bulk_from_source(
            4096,
            200,
            || tick_a,
            |dst, _budget| {
                if off_c >= full_wire.len() {
                    Ok(0)
                } else {
                    let n = (full_wire.len() - off_c).min(dst.len()).min(11);
                    dst[..n].copy_from_slice(&full_wire[off_c..off_c + n]);
                    off_c += n;
                    Ok(n)
                }
            },
            || false,
        );
        let CallOutcome::Reply((bytes, summary)) = ok_outcome else {
            panic!("expected verified Reply");
        };
        assert_eq!(bytes, b"varlink-inspired-upgrade-payload");
        assert_eq!(summary.total_bytes, 32);
    }
}
