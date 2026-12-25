// SPDX-License-Identifier: Apache-2.0
//! `GuestBridgeGate` (`Spec 25 AC-24` dev preview), `GuestStreamTable` ID
//! virtualization, and non-blocking 16-slot `GuestBridgeRuntime` running
//! strictly **outside `Mutex<Machine>`** on the BSP thread.
//!
//! Security invariants:
//! 1. Fail-closed unless `/etc/cellos/guest-c2c-bridge.cfg` (`version = 1`) loads cleanly.
//! 2. **Unconditional code-level hard-deny on `service_id <= 31`** (and `< 0x0100`),
//!    even if a misconfigured policy file lists one.
//! 3. Exact `(service_id, export_id, schema_digest8, mode, max_credit, max_deadline_ms)`
//!    allowlist enforcement and unconditional `FLAG_GUEST_PROXIED` stamping.
//! 4. Virtualized `GuestStreamTable` (`MAX_GUEST_STREAMS = 4`, `MAX_GUEST_BULK = 2`)
//!    so the guest never sees or forges raw `host_stream_id` / `host_session_id` values.
//! 5. Zero synchronous `LocalEndpoint::call`: uses only `submit_raw_bound` + `0`-wait
//!    `PendingRawCall::try_take` after reserving a static RX slot in [`C2cBridgeDevice`].

#![forbid(unsafe_code)]

extern crate alloc;

use abi::service_binding::ServiceBinding;
use alloc::vec::Vec;
use ostd::call_outcome::{CallOutcome, Refusal, Uncertainty};
use ostd::cluster_endpoint::{submit_raw_bound, PendingRawCall};
use ostd::io::println;
use wire::c2c_guest_bridge::{
    C2cbFrame, C2cbKind, C2CB_FLAG_CONTINUES, C2CB_FLAG_FIN_TX, C2CB_FLAG_UPGRADED,
};
use wire::c2c_schema::{
    builtin_interfaces, decode_stream_wire_reply, encode_framed_request, C2cMethodHeader,
    C2cWireReply, CallMode, DynamicStreamReply, DynamicStreamTail, C2C_HEADER_LEN,
    EXPORT_ID_BULK_ABORT, EXPORT_ID_BULK_PULL, EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
    FLAG_GUEST_PROXIED, RESERVED_EXPORT_ID_BASE,
};
use wire::c2c_stream::{
    is_valid_stream_credit, virtualize_stream_reply_id, StreamCancel, StreamPull,
};
use wire::c2c_upgrade::{
    unwrap_upgrade_accepted_wire_reply, BulkTransportKind, FramedBulkAbort, FramedBulkChunk,
    FramedBulkPull, MAX_FRAMED_BULK_CHUNK_BYTES,
};
use wire::ipc::{decode as ipc_decode, encode as ipc_encode, IPC_BUF_SIZE};

use crate::c2c_bridge_port::{C2cBridgeDevice, MAX_BRIDGE_RX_SLOTS};

/// Canonical policy path (Class `S` boundary record §43).
pub const BRIDGE_POLICY_PATH: &str = "/etc/cellos/guest-c2c-bridge.cfg";
/// Maximum policy file size (`4 KiB`).
pub const MAX_POLICY_BYTES: usize = 4096;
/// Maximum allowlisted exports in a single policy file.
pub const MAX_ALLOW_ROWS: usize = 32;
/// Hard-denied core/driver service ID ceiling (`VFS=1 .. AUDIO=22` + headroom `..=31`).
pub const SYSTEM_SERVICE_ID_CEILING: u16 = 31;
/// Minimum user/application C2C `service_id` eligible for Tier-3 guest export.
pub const MIN_GUEST_EXPORT_SERVICE_ID: u16 = 0x0100;

/// Maximum concurrent active guest streams (`more`/`continues`).
pub const MAX_GUEST_STREAMS: usize = 4;
/// Maximum concurrent active guest upgraded bulk sessions (`upgrade`).
pub const MAX_GUEST_BULK: usize = 2;
/// Maximum concurrent non-blocking `PendingCall` slots held for Slot 7.
pub const MAX_BRIDGE_INFLIGHT: usize = MAX_BRIDGE_RX_SLOTS;

pub const MODE_UNARY: u8 = 1 << 0;
pub const MODE_ONEWAY: u8 = 1 << 1;
pub const MODE_STREAM: u8 = 1 << 2;
pub const MODE_BULK: u8 = 1 << 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyParseError {
    EmptyOrOversized,
    InvalidUtf8,
    MissingOrUnsupportedVersion,
    MalformedLine,
    ForbiddenServiceId,
    InvalidExportId,
    DuplicateRule,
    TooManyRules,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllowRule {
    pub service_id: u16,
    pub export_id: u16,
    pub schema_digest8: u64,
    pub allowed_modes: u8,
    pub max_credit: u16,
    pub max_deadline_ms: u32,
}

/// Fail-closed policy parsed from `/etc/cellos/guest-c2c-bridge.cfg`.
#[derive(Clone, Debug, Default)]
pub struct BridgePolicy {
    rules: Vec<AllowRule>,
}

impl BridgePolicy {
    /// Fail-closed empty policy (denies every guest C2C request).
    pub const fn deny_all() -> Self {
        Self { rules: Vec::new() }
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn find_rule(&self, service_id: u16, export_id: u16) -> Option<&AllowRule> {
        self.rules
            .iter()
            .find(|r| r.service_id == service_id && r.export_id == export_id)
    }

    /// Parse and validate a `version = 1` Class `S` guest C2C bridge policy.
    ///
    /// Any syntax error, unknown key, duplicate `(service_id, export_id)`, or
    /// `service_id < 0x0100` rejects the entire document fail-closed!
    pub fn parse(raw: &[u8]) -> Result<Self, PolicyParseError> {
        if raw.is_empty() || raw.len() > MAX_POLICY_BYTES {
            return Err(PolicyParseError::EmptyOrOversized);
        }
        let text = core::str::from_utf8(raw).map_err(|_| PolicyParseError::InvalidUtf8)?;
        let mut saw_version = false;
        let mut rules: Vec<AllowRule> = Vec::new();

        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                return Err(PolicyParseError::MalformedLine);
            };
            let key = lhs.trim();
            let val = rhs.trim();
            match key {
                "version" => {
                    if saw_version || val != "1" {
                        return Err(PolicyParseError::MissingOrUnsupportedVersion);
                    }
                    saw_version = true;
                }
                "allow" => {
                    if rules.len() >= MAX_ALLOW_ROWS {
                        return Err(PolicyParseError::TooManyRules);
                    }
                    let rule = parse_allow_tuple(val)?;
                    if rules
                        .iter()
                        .any(|r| r.service_id == rule.service_id && r.export_id == rule.export_id)
                    {
                        return Err(PolicyParseError::DuplicateRule);
                    }
                    rules.push(rule);
                }
                _ => return Err(PolicyParseError::MalformedLine),
            }
        }

        if !saw_version {
            return Err(PolicyParseError::MissingOrUnsupportedVersion);
        }
        Ok(Self { rules })
    }
}

fn parse_u64_num(s: &str) -> Option<u64> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

fn parse_allow_tuple(spec: &str) -> Result<AllowRule, PolicyParseError> {
    let mut parts = spec.split(':');
    let sid_u = parts
        .next()
        .and_then(parse_u64_num)
        .ok_or(PolicyParseError::MalformedLine)?;
    let eid_u = parts
        .next()
        .and_then(parse_u64_num)
        .ok_or(PolicyParseError::MalformedLine)?;
    let digest8 = parts
        .next()
        .and_then(parse_u64_num)
        .ok_or(PolicyParseError::MalformedLine)?;
    let mode_str = parts.next().ok_or(PolicyParseError::MalformedLine)?;
    let max_credit_u = parts
        .next()
        .and_then(parse_u64_num)
        .ok_or(PolicyParseError::MalformedLine)?;
    let max_deadline_u = parts
        .next()
        .and_then(parse_u64_num)
        .ok_or(PolicyParseError::MalformedLine)?;
    if parts.next().is_some() {
        return Err(PolicyParseError::MalformedLine);
    }

    let service_id = u16::try_from(sid_u).map_err(|_| PolicyParseError::ForbiddenServiceId)?;
    if service_id <= SYSTEM_SERVICE_ID_CEILING || service_id < MIN_GUEST_EXPORT_SERVICE_ID {
        return Err(PolicyParseError::ForbiddenServiceId);
    }
    let export_id = u16::try_from(eid_u).map_err(|_| PolicyParseError::InvalidExportId)?;
    if export_id == 0 || export_id >= RESERVED_EXPORT_ID_BASE {
        return Err(PolicyParseError::InvalidExportId);
    }
    let allowed_modes = match mode_str {
        "unary" => MODE_UNARY,
        "oneway" => MODE_ONEWAY,
        "stream" => MODE_STREAM,
        "bulk" => MODE_BULK,
        _ => return Err(PolicyParseError::MalformedLine),
    };
    let max_credit = u16::try_from(max_credit_u).map_err(|_| PolicyParseError::MalformedLine)?;
    let max_deadline_ms =
        u32::try_from(max_deadline_u).map_err(|_| PolicyParseError::MalformedLine)?;
    if max_credit == 0 || max_deadline_ms == 0 || max_deadline_ms > 30_000 {
        return Err(PolicyParseError::MalformedLine);
    }

    Ok(AllowRule {
        service_id,
        export_id,
        schema_digest8: digest8,
        allowed_modes,
        max_credit,
        max_deadline_ms,
    })
}

/// Load `/etc/cellos/guest-c2c-bridge.cfg` via handle-addressed VFS traversal
/// (`OpenRootDir("/") -> OpenDir("etc") -> OpenDir("cellos") -> OpenFileAt`),
/// falling back to VIFS1 `sys_open_cap`; fails closed (`deny_all`) on any error.
pub fn load_policy_from_host() -> BridgePolicy {
    if let Some(raw) = try_read_policy_via_vfs() {
        return finish_policy_load("VFS", &raw);
    }
    if let Some(raw) = try_read_policy_via_vifs() {
        return finish_policy_load("VIFS1", &raw);
    }
    println("[hv-c2c] no /etc/cellos/guest-c2c-bridge.cfg found — Slot 7 fail-closed");
    BridgePolicy::deny_all()
}

fn finish_policy_load(source: &str, raw: &[u8]) -> BridgePolicy {
    match BridgePolicy::parse(raw) {
        Ok(policy) => {
            println(&alloc::format!(
                "[hv-c2c] loaded AC-24 policy from {source} ({} export rules)",
                policy.rule_count()
            ));
            policy
        }
        Err(err) => {
            println(&alloc::format!(
                "[hv-c2c] rejected malformed {BRIDGE_POLICY_PATH} ({err:?}) — fail-closed"
            ));
            BridgePolicy::deny_all()
        }
    }
}

fn try_read_policy_via_vfs() -> Option<Vec<u8>> {
    let vfs_tid = ostd::service::provider_tid(abi::syscall::service::VFS)?;
    let mut sbuf = [0u8; IPC_BUF_SIZE];
    let mut rbuf = [0u8; IPC_BUF_SIZE];
    let close_dir = |tid: usize, dir: abi::dir_handles::ViDirHandle| {
        let mut sb = [0u8; 128];
        let mut rb = [0u8; 128];
        let _ = ostd::ipc::service_call_typed_bounded::<_, wire::ipc::VfsResponse<'_>>(
            tid,
            &wire::ipc::VfsRequest::CloseDir { dir },
            &mut sb,
            &mut rb,
            100,
        );
    };

    let wire::ipc::VfsResponse::DirHandle(root) = ostd::ipc::service_call_typed_bounded(
        vfs_tid,
        &wire::ipc::VfsRequest::OpenRootDir { path: "/" },
        &mut sbuf,
        &mut rbuf,
        300,
    )
    .ok()?
    else {
        return None;
    };

    let etc = match ostd::ipc::service_call_typed_bounded(
        vfs_tid,
        &wire::ipc::VfsRequest::OpenDir {
            dir: root,
            name: "etc",
        },
        &mut sbuf,
        &mut rbuf,
        300,
    ) {
        Ok(wire::ipc::VfsResponse::DirHandle(etc)) => etc,
        _ => {
            close_dir(vfs_tid, root);
            return None;
        }
    };

    let cellos = match ostd::ipc::service_call_typed_bounded(
        vfs_tid,
        &wire::ipc::VfsRequest::OpenDir {
            dir: etc,
            name: "cellos",
        },
        &mut sbuf,
        &mut rbuf,
        300,
    ) {
        Ok(wire::ipc::VfsResponse::DirHandle(cellos)) => cellos,
        _ => {
            close_dir(vfs_tid, etc);
            close_dir(vfs_tid, root);
            return None;
        }
    };

    let data = match ostd::ipc::service_call_typed_bounded(
        vfs_tid,
        &wire::ipc::VfsRequest::ReadAt {
            dir: cellos,
            name: "guest-c2c-bridge.cfg",
        },
        &mut sbuf,
        &mut rbuf,
        300,
    ) {
        Ok(wire::ipc::VfsResponse::Data(bytes))
            if !bytes.is_empty() && bytes.len() <= MAX_POLICY_BYTES =>
        {
            Some(bytes.to_vec())
        }
        _ => None,
    };

    close_dir(vfs_tid, cellos);
    close_dir(vfs_tid, etc);
    close_dir(vfs_tid, root);
    data
}

fn try_read_policy_via_vifs() -> Option<Vec<u8>> {
    let cap = ostd::syscall::sys_open_cap(BRIDGE_POLICY_PATH).ok()?;
    let mut buf = [0u8; MAX_POLICY_BYTES + 1];
    let res = ostd::syscall::sys_read_cap(cap, &mut buf);
    ostd::syscall::sys_close_cap(cap);
    let len = res.ok()?;
    (len > 0 && len <= MAX_POLICY_BYTES).then(|| buf[..len].to_vec())
}

/// Default bounded deadline for host-initiated cleanup teardowns (`StreamCancel` / `BulkAbort`).
const TEARDOWN_DEADLINE_MS: u32 = 500;
/// Scheduler tick duration in milliseconds (`10 ms` per tick; matches `STREAM_CANCEL_DROP_TICKS`).
const SCHEDULER_TICK_MS: u64 = 10;

/// Convert a relative millisecond deadline into scheduler ticks (at least 1 tick when non-zero).
pub const fn deadline_ms_to_ticks(deadline_ms: u32) -> u64 {
    if deadline_ms == 0 {
        0
    } else {
        (deadline_ms as u64).div_ceil(SCHEDULER_TICK_MS)
    }
}

#[derive(Clone, Copy)]
struct GuestStreamEntry {
    guest_request_id: u64,
    slot_generation: u64,
    service_id: u16,
    method_export_id: u16,
    schema_digest8: u64,
    max_credit: u16,
    max_deadline_ms: u32,
    binding: Option<ServiceBinding>,
    host_stream_id: Option<u64>,
    open_or_pull_inflight: bool,
    cancel_requested: bool,
}

#[derive(Clone, Copy)]
struct GuestBulkEntry {
    guest_request_id: u64,
    slot_generation: u64,
    service_id: u16,
    method_export_id: u16,
    schema_digest8: u64,
    max_deadline_ms: u32,
    binding: Option<ServiceBinding>,
    host_session_id: Option<u64>,
    guest_credit_bytes: u32,
    pull_inflight: bool,
    guest_fin_tx: bool,
    host_fin_tx: bool,
    cancel_requested: bool,
}

/// Virtualized stream & bulk table ensuring the guest never sees or forges
/// `host_stream_id` or `host_session_id` values.
#[derive(Default)]
pub struct GuestStreamTable {
    streams: [Option<GuestStreamEntry>; MAX_GUEST_STREAMS],
    bulks: [Option<GuestBulkEntry>; MAX_GUEST_BULK],
}

/// Approved IPC submission produced by [`GuestBridgeGate::authorize_inbound`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedSubmission {
    pub kind: SubmissionKind,
    pub guest_request_id: u64,
    /// Monotonic generation tying stream/bulk replies and teardowns to one specific slot incarnation,
    /// preventing stale completions from aliasing a reused `guest_request_id`.
    pub slot_generation: u64,
    /// Relative guest deadline in milliseconds, enforced by [`GuestBridgeRuntime`].
    pub deadline_ms: u32,
    pub service_id: u16,
    pub export_id: u16,
    pub pinned_binding: Option<ServiceBinding>,
    pub framed_ipc: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionKind {
    Unary,
    Oneway,
    StreamOpen,
    StreamPull,
    StreamCancel,
    BulkOpen,
    BulkPull,
    BulkAbort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateDecision {
    /// Submit `ApprovedSubmission` over non-blocking `PendingCall`.
    Submit(ApprovedSubmission),
    /// Handled purely inside `GuestStreamTable` (e.g. `BulkCredit`, guest `FIN_TX`,
    /// or pre-handshake `cancel_requested` arming).
    ConsumedNoIpc,
    /// Denied by `AC-24` gate: send immediate `ReplyRefused` to guest (or drop if `Oneway`).
    Refuse { send_reply: bool },
    /// Aborted active bulk stream (e.g. non-empty guest upload chunk on `ProviderToCaller`):
    /// send `BulkAbort` to guest and enqueue optional host `FramedBulkAbort`.
    AbortBulk,
}

/// Pure `AC-24` policy gate and ID virtualization state machine.
pub struct GuestBridgeGate {
    policy: BridgePolicy,
    table: GuestStreamTable,
    next_generation: u64,
    deferred_teardowns: Vec<ApprovedSubmission>,
}

impl GuestBridgeGate {
    pub const fn new(policy: BridgePolicy) -> Self {
        Self {
            policy,
            table: GuestStreamTable {
                streams: [None; MAX_GUEST_STREAMS],
                bulks: [None; MAX_GUEST_BULK],
            },
            next_generation: 1,
            deferred_teardowns: Vec::new(),
        }
    }

    fn alloc_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        g
    }

    /// Take deferred `StreamCancel` / `FramedBulkAbort` submissions generated by
    /// late-settling pre-cancelled handshakes or protocol-violation aborts.
    pub fn take_deferred_teardowns(&mut self) -> Vec<ApprovedSubmission> {
        core::mem::take(&mut self.deferred_teardowns)
    }

    /// Clear all virtualized stream/bulk slots and return cleanup IPC submissions
    /// (`StreamCancel` / `FramedBulkAbort`) to keep alive in `inflight` until settled.
    pub fn drain_for_teardown(&mut self) -> Vec<ApprovedSubmission> {
        let mut cleanups = core::mem::take(&mut self.deferred_teardowns);
        for slot in &mut self.table.streams {
            if let Some(entry) = slot.take() {
                if let (Some(binding), Some(host_id)) = (entry.binding, entry.host_stream_id) {
                    let mut buf = [0u8; 64];
                    if let Ok(len) = encode_framed_request(
                        EXPORT_ID_STREAM_CANCEL,
                        entry.schema_digest8,
                        FLAG_GUEST_PROXIED,
                        &StreamCancel { stream_id: host_id },
                        &mut buf,
                    ) {
                        cleanups.push(ApprovedSubmission {
                            kind: SubmissionKind::StreamCancel,
                            guest_request_id: entry.guest_request_id,
                            slot_generation: entry.slot_generation,
                            deadline_ms: TEARDOWN_DEADLINE_MS,
                            service_id: entry.service_id,
                            export_id: EXPORT_ID_STREAM_CANCEL,
                            pinned_binding: Some(binding),
                            framed_ipc: buf[..len].to_vec(),
                        });
                    }
                }
            }
        }
        for slot in &mut self.table.bulks {
            if let Some(entry) = slot.take() {
                if let (Some(binding), Some(host_sid)) = (entry.binding, entry.host_session_id) {
                    let mut buf = [0u8; 64];
                    if let Ok(len) = encode_framed_request(
                        EXPORT_ID_BULK_ABORT,
                        entry.schema_digest8,
                        FLAG_GUEST_PROXIED,
                        &FramedBulkAbort {
                            session_id: host_sid,
                        },
                        &mut buf,
                    ) {
                        cleanups.push(ApprovedSubmission {
                            kind: SubmissionKind::BulkAbort,
                            guest_request_id: entry.guest_request_id,
                            slot_generation: entry.slot_generation,
                            deadline_ms: TEARDOWN_DEADLINE_MS,
                            service_id: entry.service_id,
                            export_id: EXPORT_ID_BULK_ABORT,
                            pinned_binding: Some(binding),
                            framed_ipc: buf[..len].to_vec(),
                        });
                    }
                }
            }
        }
        cleanups
    }

    /// Validate an inbound guest `C2cbFrame` against `AC-24` rules before any IPC lookup/submit.
    pub fn authorize_inbound(&mut self, frame: &C2cbFrame) -> GateDecision {
        let sid = frame.header.service_id;
        let eid = frame.header.export_id;
        let req_id = frame.header.request_id;
        let is_oneway = frame.header.kind == C2cbKind::Oneway;

        // Layer 1 (Unconditional Code Invariant): NEVER touch any system/driver service!
        if sid <= SYSTEM_SERVICE_ID_CEILING || sid < MIN_GUEST_EXPORT_SERVICE_ID || req_id == 0 {
            return GateDecision::Refuse {
                send_reply: !is_oneway,
            };
        }

        match frame.header.kind {
            C2cbKind::Call | C2cbKind::Oneway | C2cbKind::StreamOpen | C2cbKind::BulkOpen => {
                let required_mode = match frame.header.kind {
                    C2cbKind::Call => MODE_UNARY,
                    C2cbKind::Oneway => MODE_ONEWAY,
                    C2cbKind::StreamOpen => MODE_STREAM,
                    C2cbKind::BulkOpen => MODE_BULK,
                    _ => unreachable!(),
                };
                let Some(rule) = self.policy.find_rule(sid, eid).copied() else {
                    return GateDecision::Refuse {
                        send_reply: !is_oneway,
                    };
                };
                if (rule.allowed_modes & required_mode) == 0 {
                    return GateDecision::Refuse {
                        send_reply: !is_oneway,
                    };
                }
                if frame.header.deadline_ms > rule.max_deadline_ms {
                    return GateDecision::Refuse {
                        send_reply: !is_oneway,
                    };
                }

                let Ok((hdr, body)) = C2cMethodHeader::decode_from_window(&frame.payload) else {
                    return GateDecision::Refuse {
                        send_reply: !is_oneway,
                    };
                };
                if hdr.export_id != eid || hdr.schema_digest8 != rule.schema_digest8 {
                    return GateDecision::Refuse {
                        send_reply: !is_oneway,
                    };
                }

                let effective_deadline_ms = if frame.header.deadline_ms == 0 {
                    rule.max_deadline_ms
                } else {
                    frame.header.deadline_ms
                };

                match frame.header.kind {
                    C2cbKind::Call | C2cbKind::Oneway => {
                        let Ok(stamped_hdr) = C2cMethodHeader::with_flags(
                            eid,
                            body.len() as u16,
                            rule.schema_digest8,
                            FLAG_GUEST_PROXIED,
                        ) else {
                            return GateDecision::Refuse {
                                send_reply: !is_oneway,
                            };
                        };
                        let mut ipc_bytes = Vec::with_capacity(C2C_HEADER_LEN + body.len());
                        ipc_bytes.extend_from_slice(&stamped_hdr.encode());
                        ipc_bytes.extend_from_slice(body);
                        GateDecision::Submit(ApprovedSubmission {
                            kind: if is_oneway {
                                SubmissionKind::Oneway
                            } else {
                                SubmissionKind::Unary
                            },
                            guest_request_id: req_id,
                            slot_generation: 0,
                            deadline_ms: effective_deadline_ms,
                            service_id: sid,
                            export_id: eid,
                            pinned_binding: None,
                            framed_ipc: ipc_bytes,
                        })
                    }
                    C2cbKind::StreamOpen => {
                        // Fail-closed: only allow ServerStream opens whose schema is known so
                        // `inspect_stream_continues` can accurately track continuation/teardown
                        // and never leak a host stream slot.
                        if !has_known_stream_schema(sid, eid) {
                            return GateDecision::Refuse { send_reply: true };
                        }
                        let credit = frame.header.credit;
                        if !is_valid_stream_credit(credit)
                            || credit > rule.max_credit
                            || body.first().copied() != Some(credit as u8)
                        {
                            return GateDecision::Refuse { send_reply: true };
                        }
                        if self.has_active_guest_id(req_id) {
                            return GateDecision::Refuse { send_reply: true };
                        }
                        let Some(free_slot) = self.table.streams.iter().position(Option::is_none)
                        else {
                            return GateDecision::Refuse { send_reply: true };
                        };
                        let Ok(stamped_hdr) = C2cMethodHeader::with_flags(
                            eid,
                            body.len() as u16,
                            rule.schema_digest8,
                            FLAG_GUEST_PROXIED,
                        ) else {
                            return GateDecision::Refuse { send_reply: true };
                        };
                        let gen = self.alloc_generation();
                        self.table.streams[free_slot] = Some(GuestStreamEntry {
                            guest_request_id: req_id,
                            slot_generation: gen,
                            service_id: sid,
                            method_export_id: eid,
                            schema_digest8: rule.schema_digest8,
                            max_credit: rule.max_credit,
                            max_deadline_ms: rule.max_deadline_ms,
                            binding: None,
                            host_stream_id: None,
                            open_or_pull_inflight: true,
                            cancel_requested: false,
                        });
                        let mut ipc_bytes = Vec::with_capacity(C2C_HEADER_LEN + body.len());
                        ipc_bytes.extend_from_slice(&stamped_hdr.encode());
                        ipc_bytes.extend_from_slice(body);
                        GateDecision::Submit(ApprovedSubmission {
                            kind: SubmissionKind::StreamOpen,
                            guest_request_id: req_id,
                            slot_generation: gen,
                            deadline_ms: effective_deadline_ms,
                            service_id: sid,
                            export_id: eid,
                            pinned_binding: None,
                            framed_ipc: ipc_bytes,
                        })
                    }
                    C2cbKind::BulkOpen => {
                        if self.has_active_guest_id(req_id) {
                            return GateDecision::Refuse { send_reply: true };
                        }
                        let Some(free_slot) = self.table.bulks.iter().position(Option::is_none)
                        else {
                            return GateDecision::Refuse { send_reply: true };
                        };
                        // Wrap `body` (raw method args) in `UpgradeHandshake { FramedBulkStream, max_bytes }`.
                        let mut hs_prefix_buf = [0u8; 32];
                        let Ok(hs_prefix) = ipc_encode(
                            &(
                                BulkTransportKind::FramedBulkStream {
                                    initial_credit: rule.max_credit.min(8),
                                },
                                262_144u64,
                            ),
                            &mut hs_prefix_buf,
                        ) else {
                            return GateDecision::Refuse { send_reply: true };
                        };
                        let total_body_len = hs_prefix.len() + body.len();
                        let Ok(stamped_hdr) = C2cMethodHeader::with_flags(
                            eid,
                            total_body_len as u16,
                            rule.schema_digest8,
                            FLAG_GUEST_PROXIED,
                        ) else {
                            return GateDecision::Refuse { send_reply: true };
                        };
                        let init_credit = (frame.header.credit as u32).clamp(1024, 32_768);
                        let gen = self.alloc_generation();
                        self.table.bulks[free_slot] = Some(GuestBulkEntry {
                            guest_request_id: req_id,
                            slot_generation: gen,
                            service_id: sid,
                            method_export_id: eid,
                            schema_digest8: rule.schema_digest8,
                            max_deadline_ms: rule.max_deadline_ms,
                            binding: None,
                            host_session_id: None,
                            guest_credit_bytes: init_credit,
                            pull_inflight: false,
                            guest_fin_tx: false,
                            host_fin_tx: false,
                            cancel_requested: false,
                        });
                        let mut ipc_bytes = Vec::with_capacity(C2C_HEADER_LEN + total_body_len);
                        ipc_bytes.extend_from_slice(&stamped_hdr.encode());
                        ipc_bytes.extend_from_slice(hs_prefix);
                        ipc_bytes.extend_from_slice(body);
                        GateDecision::Submit(ApprovedSubmission {
                            kind: SubmissionKind::BulkOpen,
                            guest_request_id: req_id,
                            slot_generation: gen,
                            deadline_ms: effective_deadline_ms,
                            service_id: sid,
                            export_id: eid,
                            pinned_binding: None,
                            framed_ipc: ipc_bytes,
                        })
                    }
                    _ => unreachable!(),
                }
            }
            C2cbKind::StreamPull => {
                let Some(entry) = self
                    .table
                    .streams
                    .iter_mut()
                    .flatten()
                    .find(|e| e.guest_request_id == req_id && e.service_id == sid)
                else {
                    // Forged or unknown `StreamPull` ID is refused before touching IPC!
                    return GateDecision::Refuse { send_reply: true };
                };
                let (Some(binding), Some(host_stream_id)) = (entry.binding, entry.host_stream_id)
                else {
                    return GateDecision::Refuse { send_reply: true };
                };
                let credit = frame.header.credit;
                if entry.open_or_pull_inflight
                    || !is_valid_stream_credit(credit)
                    || credit > entry.max_credit
                    || frame.header.deadline_ms > entry.max_deadline_ms
                {
                    return GateDecision::Refuse { send_reply: true };
                }
                let effective_deadline_ms = if frame.header.deadline_ms == 0 {
                    entry.max_deadline_ms
                } else {
                    frame.header.deadline_ms
                };
                let mut buf = [0u8; 64];
                let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_PULL,
                    entry.schema_digest8,
                    FLAG_GUEST_PROXIED,
                    &StreamPull {
                        stream_id: host_stream_id,
                        credit,
                    },
                    &mut buf,
                ) else {
                    return GateDecision::Refuse { send_reply: true };
                };
                entry.open_or_pull_inflight = true;
                GateDecision::Submit(ApprovedSubmission {
                    kind: SubmissionKind::StreamPull,
                    guest_request_id: req_id,
                    slot_generation: entry.slot_generation,
                    deadline_ms: effective_deadline_ms,
                    service_id: sid,
                    export_id: entry.method_export_id,
                    pinned_binding: Some(binding),
                    framed_ipc: buf[..len].to_vec(),
                })
            }
            C2cbKind::StreamCancel => {
                let Some(slot_idx) = self.table.streams.iter().position(|s| {
                    s.as_ref()
                        .is_some_and(|e| e.guest_request_id == req_id && e.service_id == sid)
                }) else {
                    return GateDecision::ConsumedNoIpc;
                };
                // If `StreamOpen` is still in flight (`host_stream_id == None`), keep the slot
                // occupied to prevent `guest_request_id` aliasing and mark `cancel_requested`
                // so the late-arriving `StreamOpen` reply cancels `host_stream_id` cleanly!
                if self.table.streams[slot_idx]
                    .as_ref()
                    .is_some_and(|e| e.host_stream_id.is_none())
                {
                    if let Some(entry) = self.table.streams[slot_idx].as_mut() {
                        entry.cancel_requested = true;
                    }
                    return GateDecision::ConsumedNoIpc;
                }
                let entry = self.table.streams[slot_idx].take().expect("checked");
                let (Some(binding), Some(host_stream_id)) = (entry.binding, entry.host_stream_id)
                else {
                    return GateDecision::ConsumedNoIpc;
                };
                let mut buf = [0u8; 64];
                let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_CANCEL,
                    entry.schema_digest8,
                    FLAG_GUEST_PROXIED,
                    &StreamCancel {
                        stream_id: host_stream_id,
                    },
                    &mut buf,
                ) else {
                    return GateDecision::ConsumedNoIpc;
                };
                GateDecision::Submit(ApprovedSubmission {
                    kind: SubmissionKind::StreamCancel,
                    guest_request_id: req_id,
                    slot_generation: entry.slot_generation,
                    deadline_ms: TEARDOWN_DEADLINE_MS,
                    service_id: sid,
                    export_id: EXPORT_ID_STREAM_CANCEL,
                    pinned_binding: Some(binding),
                    framed_ipc: buf[..len].to_vec(),
                })
            }
            C2cbKind::BulkCredit => {
                if let Some(entry) = self.table.bulks.iter_mut().flatten().find(|e| {
                    e.guest_request_id == req_id && e.service_id == sid && !e.cancel_requested
                }) {
                    entry.guest_credit_bytes = entry
                        .guest_credit_bytes
                        .saturating_add(frame.header.credit as u32)
                        .min(65_536);
                    GateDecision::ConsumedNoIpc
                } else {
                    GateDecision::Refuse { send_reply: false }
                }
            }
            C2cbKind::BulkChunk => {
                let Some(slot_idx) = self.table.bulks.iter().position(|s| {
                    s.as_ref()
                        .is_some_and(|e| e.guest_request_id == req_id && e.service_id == sid)
                }) else {
                    return GateDecision::Refuse { send_reply: false };
                };
                // `FramedBulkStream` v1 supports `ProviderToCaller` only: reject non-empty
                // guest upload chunks explicitly rather than silently dropping bytes.
                if !frame.payload.is_empty() {
                    if let Some(entry) = self.table.bulks[slot_idx].take() {
                        if let (Some(binding), Some(host_sid)) =
                            (entry.binding, entry.host_session_id)
                        {
                            let mut buf = [0u8; 64];
                            if let Ok(len) = encode_framed_request(
                                EXPORT_ID_BULK_ABORT,
                                entry.schema_digest8,
                                FLAG_GUEST_PROXIED,
                                &FramedBulkAbort {
                                    session_id: host_sid,
                                },
                                &mut buf,
                            ) {
                                self.deferred_teardowns.push(ApprovedSubmission {
                                    kind: SubmissionKind::BulkAbort,
                                    guest_request_id: req_id,
                                    slot_generation: entry.slot_generation,
                                    deadline_ms: TEARDOWN_DEADLINE_MS,
                                    service_id: sid,
                                    export_id: EXPORT_ID_BULK_ABORT,
                                    pinned_binding: Some(binding),
                                    framed_ipc: buf[..len].to_vec(),
                                });
                            }
                        }
                    }
                    return GateDecision::AbortBulk;
                }
                let mut should_free = false;
                if let Some(entry) = self.table.bulks[slot_idx].as_mut() {
                    if (frame.header.flags & C2CB_FLAG_FIN_TX) != 0 {
                        entry.guest_fin_tx = true;
                    }
                    should_free = entry.guest_fin_tx && entry.host_fin_tx;
                }
                if should_free {
                    self.table.bulks[slot_idx] = None;
                }
                GateDecision::ConsumedNoIpc
            }
            C2cbKind::BulkAbort => {
                let Some(slot_idx) = self.table.bulks.iter().position(|s| {
                    s.as_ref()
                        .is_some_and(|e| e.guest_request_id == req_id && e.service_id == sid)
                }) else {
                    return GateDecision::ConsumedNoIpc;
                };
                if self.table.bulks[slot_idx]
                    .as_ref()
                    .is_some_and(|e| e.host_session_id.is_none())
                {
                    if let Some(entry) = self.table.bulks[slot_idx].as_mut() {
                        entry.cancel_requested = true;
                    }
                    return GateDecision::ConsumedNoIpc;
                }
                let entry = self.table.bulks[slot_idx].take().expect("checked");
                let (Some(binding), Some(host_sid)) = (entry.binding, entry.host_session_id) else {
                    return GateDecision::ConsumedNoIpc;
                };
                let mut buf = [0u8; 64];
                let Ok(len) = encode_framed_request(
                    EXPORT_ID_BULK_ABORT,
                    entry.schema_digest8,
                    FLAG_GUEST_PROXIED,
                    &FramedBulkAbort {
                        session_id: host_sid,
                    },
                    &mut buf,
                ) else {
                    return GateDecision::ConsumedNoIpc;
                };
                GateDecision::Submit(ApprovedSubmission {
                    kind: SubmissionKind::BulkAbort,
                    guest_request_id: req_id,
                    slot_generation: entry.slot_generation,
                    deadline_ms: TEARDOWN_DEADLINE_MS,
                    service_id: sid,
                    export_id: EXPORT_ID_BULK_ABORT,
                    pinned_binding: Some(binding),
                    framed_ipc: buf[..len].to_vec(),
                })
            }
            _ => GateDecision::Refuse {
                send_reply: !is_oneway,
            },
        }
    }

    fn has_active_guest_id(&self, req_id: u64) -> bool {
        self.table
            .streams
            .iter()
            .flatten()
            .any(|s| s.guest_request_id == req_id)
            || self
                .table
                .bulks
                .iter()
                .flatten()
                .any(|b| b.guest_request_id == req_id)
    }

    /// Roll back a stream/bulk slot reservation when `submit_raw_bound` fails immediately.
    pub fn rollback_failed_submit(&mut self, sub: &ApprovedSubmission) {
        match sub.kind {
            SubmissionKind::StreamOpen => {
                self.remove_stream(sub.guest_request_id, sub.slot_generation);
            }
            SubmissionKind::StreamPull => {
                for entry in self.table.streams.iter_mut().flatten() {
                    if entry.guest_request_id == sub.guest_request_id
                        && entry.slot_generation == sub.slot_generation
                    {
                        entry.open_or_pull_inflight = false;
                    }
                }
            }
            SubmissionKind::BulkOpen => {
                self.remove_bulk(sub.guest_request_id, sub.slot_generation);
            }
            SubmissionKind::BulkPull => {
                for entry in self.table.bulks.iter_mut().flatten() {
                    if entry.guest_request_id == sub.guest_request_id
                        && entry.slot_generation == sub.slot_generation
                    {
                        entry.pull_inflight = false;
                    }
                }
            }
            _ => {}
        }
    }

    /// Record the resolved provider `ServiceBinding` once an open submission succeeds.
    pub fn bind_submitted_provider(&mut self, sub: &ApprovedSubmission, binding: ServiceBinding) {
        match sub.kind {
            SubmissionKind::StreamOpen => {
                for entry in self.table.streams.iter_mut().flatten() {
                    if entry.guest_request_id == sub.guest_request_id
                        && entry.slot_generation == sub.slot_generation
                    {
                        entry.binding = Some(binding);
                    }
                }
            }
            SubmissionKind::BulkOpen => {
                for entry in self.table.bulks.iter_mut().flatten() {
                    if entry.guest_request_id == sub.guest_request_id
                        && entry.slot_generation == sub.slot_generation
                    {
                        entry.binding = Some(binding);
                    }
                }
            }
            _ => {}
        }
    }

    /// Build next credit-paced `FramedBulkPull` submissions for active bulk streams.
    pub fn next_bulk_pulls(&mut self) -> Vec<ApprovedSubmission> {
        let mut pulls = Vec::new();
        for entry in self.table.bulks.iter_mut().flatten() {
            if entry.cancel_requested
                || entry.pull_inflight
                || entry.host_fin_tx
                || entry.guest_credit_bytes == 0
            {
                continue;
            }
            let (Some(binding), Some(host_sid)) = (entry.binding, entry.host_session_id) else {
                continue;
            };
            let max_bytes = entry
                .guest_credit_bytes
                .min(MAX_FRAMED_BULK_CHUNK_BYTES as u32) as u16;
            let mut buf = [0u8; 64];
            if let Ok(len) = encode_framed_request(
                EXPORT_ID_BULK_PULL,
                entry.schema_digest8,
                FLAG_GUEST_PROXIED,
                &FramedBulkPull {
                    session_id: host_sid,
                    max_bytes,
                },
                &mut buf,
            ) {
                entry.pull_inflight = true;
                pulls.push(ApprovedSubmission {
                    kind: SubmissionKind::BulkPull,
                    guest_request_id: entry.guest_request_id,
                    slot_generation: entry.slot_generation,
                    deadline_ms: entry.max_deadline_ms,
                    service_id: entry.service_id,
                    export_id: entry.method_export_id,
                    pinned_binding: Some(binding),
                    framed_ipc: buf[..len].to_vec(),
                });
            }
        }
        pulls
    }

    /// Translate a completed host IPC outcome into an outbound `C2cbFrame` (if any),
    /// virtualizing `host_stream_id` / `host_session_id` before bytes cross Slot 7.
    pub fn complete_submission(
        &mut self,
        sub: &ApprovedSubmission,
        outcome: CallOutcome<&[u8]>,
    ) -> Option<C2cbFrame> {
        let req_id = sub.guest_request_id;
        let sid = sub.service_id;
        let eid = sub.export_id;

        match sub.kind {
            SubmissionKind::Oneway | SubmissionKind::StreamCancel | SubmissionKind::BulkAbort => {
                None
            }
            SubmissionKind::Unary => Some(match outcome {
                CallOutcome::Reply(bytes) => {
                    let kind = match bytes.first().copied() {
                        Some(0) => C2cbKind::ReplyOk,
                        Some(1) => C2cbKind::ReplyAppErr,
                        Some(2) => {
                            return C2cbFrame::new(
                                C2cbKind::ReplyRefused,
                                0,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok()
                        }
                        _ => {
                            return C2cbFrame::new(
                                C2cbKind::ReplyUncertain,
                                0,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok()
                        }
                    };
                    C2cbFrame::new(kind, 0, req_id, sid, eid, 0, 0, bytes.to_vec()).ok()?
                }
                CallOutcome::Refused(_) => C2cbFrame::new(
                    C2cbKind::ReplyRefused,
                    0,
                    req_id,
                    sid,
                    eid,
                    0,
                    0,
                    Vec::new(),
                )
                .ok()?,
                CallOutcome::Uncertain(_) => C2cbFrame::new(
                    C2cbKind::ReplyUncertain,
                    0,
                    req_id,
                    sid,
                    eid,
                    0,
                    0,
                    Vec::new(),
                )
                .ok()?,
            }),
            SubmissionKind::StreamOpen | SubmissionKind::StreamPull => {
                let gen = sub.slot_generation;
                match outcome {
                    CallOutcome::Reply(bytes) => {
                        if bytes.first().copied() == Some(2) {
                            self.remove_stream(req_id, gen);
                            return C2cbFrame::new(
                                C2cbKind::ReplyRefused,
                                0,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok();
                        }
                        let (virtualized_bytes, continues) =
                            match virtualize_stream_reply_id(bytes, req_id) {
                                Ok(Some((host_id, rewritten))) => {
                                    let entry_meta = self
                                        .table
                                        .streams
                                        .iter()
                                        .flatten()
                                        .find(|e| {
                                            e.guest_request_id == req_id && e.slot_generation == gen
                                        })
                                        .map(|e| (e.cancel_requested, e.binding, e.schema_digest8));
                                    let Some(cont) = inspect_stream_continues(sid, eid, &rewritten)
                                    else {
                                        // Unknown schema or malformed stream reply: tear down host
                                        // stream defensively so the provider never leaks a slot.
                                        self.remove_stream(req_id, gen);
                                        if let Some((_, Some(binding), digest8)) = entry_meta {
                                            self.push_deferred_stream_cancel(
                                                req_id, gen, sid, binding, digest8, host_id,
                                            );
                                        }
                                        return C2cbFrame::new(
                                            C2cbKind::ReplyUncertain,
                                            0,
                                            req_id,
                                            sid,
                                            eid,
                                            0,
                                            0,
                                            Vec::new(),
                                        )
                                        .ok();
                                    };
                                    if let Some((true, binding_opt, digest8)) = entry_meta {
                                        self.remove_stream(req_id, gen);
                                        if cont {
                                            if let Some(binding) = binding_opt {
                                                self.push_deferred_stream_cancel(
                                                    req_id, gen, sid, binding, digest8, host_id,
                                                );
                                            }
                                        }
                                        return None;
                                    }
                                    if cont {
                                        for entry in self.table.streams.iter_mut().flatten() {
                                            if entry.guest_request_id == req_id
                                                && entry.slot_generation == gen
                                            {
                                                entry.host_stream_id = Some(host_id);
                                                entry.open_or_pull_inflight = false;
                                            }
                                        }
                                    } else {
                                        self.remove_stream(req_id, gen);
                                    }
                                    (rewritten, cont)
                                }
                                Ok(None) => {
                                    // `AppError` arm (`1`) — stream never opened / terminated.
                                    self.remove_stream(req_id, gen);
                                    (bytes.to_vec(), false)
                                }
                                Err(_) => {
                                    self.teardown_and_remove_stream(req_id, gen);
                                    return C2cbFrame::new(
                                        C2cbKind::ReplyUncertain,
                                        0,
                                        req_id,
                                        sid,
                                        eid,
                                        0,
                                        0,
                                        Vec::new(),
                                    )
                                    .ok();
                                }
                            };
                        let flags = if continues { C2CB_FLAG_CONTINUES } else { 0 };
                        C2cbFrame::new(
                            C2cbKind::ReplyOk,
                            flags,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            virtualized_bytes,
                        )
                        .ok()
                    }
                    CallOutcome::Refused(_) => {
                        self.teardown_and_remove_stream(req_id, gen);
                        C2cbFrame::new(
                            C2cbKind::ReplyRefused,
                            0,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok()
                    }
                    CallOutcome::Uncertain(_) => {
                        self.teardown_and_remove_stream(req_id, gen);
                        C2cbFrame::new(
                            C2cbKind::ReplyUncertain,
                            0,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok()
                    }
                }
            }
            SubmissionKind::BulkOpen => {
                let gen = sub.slot_generation;
                match outcome {
                    CallOutcome::Reply(bytes) => {
                        if bytes.first().copied() == Some(2) {
                            self.remove_bulk(req_id, gen);
                            return C2cbFrame::new(
                                C2cbKind::ReplyRefused,
                                0,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok();
                        }
                        match unwrap_upgrade_accepted_wire_reply(bytes) {
                            Ok(Some((host_session_id, stripped_ok_reply))) => {
                                let pre_cancelled = self
                                    .table
                                    .bulks
                                    .iter()
                                    .flatten()
                                    .find(|e| {
                                        e.guest_request_id == req_id && e.slot_generation == gen
                                    })
                                    .map(|e| (e.cancel_requested, e.binding, e.schema_digest8));
                                if let Some((true, binding_opt, digest8)) = pre_cancelled {
                                    self.remove_bulk(req_id, gen);
                                    if let Some(binding) = binding_opt {
                                        self.push_deferred_bulk_abort(
                                            req_id,
                                            gen,
                                            sid,
                                            binding,
                                            digest8,
                                            host_session_id,
                                        );
                                    }
                                    return None;
                                }
                                for entry in self.table.bulks.iter_mut().flatten() {
                                    if entry.guest_request_id == req_id
                                        && entry.slot_generation == gen
                                    {
                                        entry.host_session_id = Some(host_session_id);
                                    }
                                }
                                // `credit = 0` for guest->host upload direction (`ProviderToCaller` only).
                                C2cbFrame::new(
                                    C2cbKind::ReplyOk,
                                    C2CB_FLAG_UPGRADED,
                                    req_id,
                                    sid,
                                    eid,
                                    0,
                                    0,
                                    stripped_ok_reply,
                                )
                                .ok()
                            }
                            Ok(None) => {
                                // `AppError` arm (`1`) on handshake
                                self.remove_bulk(req_id, gen);
                                C2cbFrame::new(
                                    C2cbKind::ReplyAppErr,
                                    0,
                                    req_id,
                                    sid,
                                    eid,
                                    0,
                                    0,
                                    bytes.to_vec(),
                                )
                                .ok()
                            }
                            Err(_) => {
                                self.remove_bulk(req_id, gen);
                                C2cbFrame::new(
                                    C2cbKind::ReplyUncertain,
                                    0,
                                    req_id,
                                    sid,
                                    eid,
                                    0,
                                    0,
                                    Vec::new(),
                                )
                                .ok()
                            }
                        }
                    }
                    CallOutcome::Refused(_) => {
                        self.remove_bulk(req_id, gen);
                        C2cbFrame::new(
                            C2cbKind::ReplyRefused,
                            0,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok()
                    }
                    CallOutcome::Uncertain(_) => {
                        self.remove_bulk(req_id, gen);
                        C2cbFrame::new(
                            C2cbKind::ReplyUncertain,
                            0,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok()
                    }
                }
            }
            SubmissionKind::BulkPull => {
                let gen = sub.slot_generation;
                match outcome {
                    CallOutcome::Reply(bytes) => {
                        let Ok(C2cWireReply::Ok(chunk)) =
                            ipc_decode::<C2cWireReply<FramedBulkChunk, ()>>(bytes).or_else(|_| {
                                // Decode `FramedBulkChunk` even if error type `E` is non-unit by checking arm `0`.
                                decode_framed_bulk_ok_arm(bytes).map(C2cWireReply::Ok)
                            })
                        else {
                            self.teardown_and_remove_bulk(req_id, gen);
                            return C2cbFrame::new(
                                C2cbKind::BulkAbort,
                                C2CB_FLAG_UPGRADED,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok();
                        };

                        let mut free_now = false;
                        for slot in &mut self.table.bulks {
                            if let Some(entry) = slot.as_mut() {
                                if entry.guest_request_id == req_id && entry.slot_generation == gen
                                {
                                    entry.pull_inflight = false;
                                    entry.guest_credit_bytes = entry
                                        .guest_credit_bytes
                                        .saturating_sub(chunk.data.len() as u32);
                                    if chunk.fin {
                                        entry.host_fin_tx = true;
                                    }
                                    free_now = entry.guest_fin_tx && entry.host_fin_tx;
                                }
                            }
                            if free_now {
                                *slot = None;
                                free_now = false;
                            }
                        }

                        if chunk.data.len() > wire::c2c_guest_bridge::C2CB_MAX_PAYLOAD_LEN {
                            self.teardown_and_remove_bulk(req_id, gen);
                            return C2cbFrame::new(
                                C2cbKind::BulkAbort,
                                C2CB_FLAG_UPGRADED,
                                req_id,
                                sid,
                                eid,
                                0,
                                0,
                                Vec::new(),
                            )
                            .ok();
                        }

                        let mut flags = C2CB_FLAG_UPGRADED;
                        if chunk.fin {
                            flags |= C2CB_FLAG_FIN_TX;
                        }
                        C2cbFrame::new(
                            C2cbKind::BulkChunk,
                            flags,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            chunk.data,
                        )
                        .ok()
                    }
                    CallOutcome::Refused(_) | CallOutcome::Uncertain(_) => {
                        self.teardown_and_remove_bulk(req_id, gen);
                        C2cbFrame::new(
                            C2cbKind::BulkAbort,
                            C2CB_FLAG_UPGRADED,
                            req_id,
                            sid,
                            eid,
                            0,
                            0,
                            Vec::new(),
                        )
                        .ok()
                    }
                }
            }
        }
    }

    fn push_deferred_stream_cancel(
        &mut self,
        req_id: u64,
        gen: u64,
        sid: u16,
        binding: ServiceBinding,
        digest8: u64,
        host_id: u64,
    ) {
        let mut buf = [0u8; 64];
        if let Ok(len) = encode_framed_request(
            EXPORT_ID_STREAM_CANCEL,
            digest8,
            FLAG_GUEST_PROXIED,
            &StreamCancel { stream_id: host_id },
            &mut buf,
        ) {
            self.deferred_teardowns.push(ApprovedSubmission {
                kind: SubmissionKind::StreamCancel,
                guest_request_id: req_id,
                slot_generation: gen,
                deadline_ms: TEARDOWN_DEADLINE_MS,
                service_id: sid,
                export_id: EXPORT_ID_STREAM_CANCEL,
                pinned_binding: Some(binding),
                framed_ipc: buf[..len].to_vec(),
            });
        }
    }

    fn push_deferred_bulk_abort(
        &mut self,
        req_id: u64,
        gen: u64,
        sid: u16,
        binding: ServiceBinding,
        digest8: u64,
        host_sid: u64,
    ) {
        let mut buf = [0u8; 64];
        if let Ok(len) = encode_framed_request(
            EXPORT_ID_BULK_ABORT,
            digest8,
            FLAG_GUEST_PROXIED,
            &FramedBulkAbort {
                session_id: host_sid,
            },
            &mut buf,
        ) {
            self.deferred_teardowns.push(ApprovedSubmission {
                kind: SubmissionKind::BulkAbort,
                guest_request_id: req_id,
                slot_generation: gen,
                deadline_ms: TEARDOWN_DEADLINE_MS,
                service_id: sid,
                export_id: EXPORT_ID_BULK_ABORT,
                pinned_binding: Some(binding),
                framed_ipc: buf[..len].to_vec(),
            });
        }
    }

    fn teardown_and_remove_stream(&mut self, req_id: u64, gen: u64) {
        let mut cancel_info = None;
        for slot in &mut self.table.streams {
            if slot
                .as_ref()
                .is_some_and(|e| e.guest_request_id == req_id && e.slot_generation == gen)
            {
                if let Some(entry) = slot.take() {
                    if let (Some(binding), Some(host_id)) = (entry.binding, entry.host_stream_id) {
                        cancel_info =
                            Some((entry.service_id, binding, entry.schema_digest8, host_id));
                    }
                }
            }
        }
        if let Some((sid, binding, digest8, host_id)) = cancel_info {
            self.push_deferred_stream_cancel(req_id, gen, sid, binding, digest8, host_id);
        }
    }

    fn teardown_and_remove_bulk(&mut self, req_id: u64, gen: u64) {
        let mut abort_info = None;
        for slot in &mut self.table.bulks {
            if slot
                .as_ref()
                .is_some_and(|e| e.guest_request_id == req_id && e.slot_generation == gen)
            {
                if let Some(entry) = slot.take() {
                    if let (Some(binding), Some(host_sid)) = (entry.binding, entry.host_session_id)
                    {
                        abort_info =
                            Some((entry.service_id, binding, entry.schema_digest8, host_sid));
                    }
                }
            }
        }
        if let Some((sid, binding, digest8, host_sid)) = abort_info {
            self.push_deferred_bulk_abort(req_id, gen, sid, binding, digest8, host_sid);
        }
    }

    fn remove_stream(&mut self, req_id: u64, gen: u64) {
        for slot in &mut self.table.streams {
            if slot
                .as_ref()
                .is_some_and(|e| e.guest_request_id == req_id && e.slot_generation == gen)
            {
                *slot = None;
            }
        }
    }

    fn remove_bulk(&mut self, req_id: u64, gen: u64) {
        for slot in &mut self.table.bulks {
            if slot
                .as_ref()
                .is_some_and(|e| e.guest_request_id == req_id && e.slot_generation == gen)
            {
                *slot = None;
            }
        }
    }
}

fn decode_framed_bulk_ok_arm(bytes: &[u8]) -> Result<FramedBulkChunk, ()> {
    let Some((&0, rest)) = bytes.split_first() else {
        return Err(());
    };
    ipc_decode::<FramedBulkChunk>(rest).map_err(|_| ())
}

fn has_known_stream_schema(service_id: u16, export_id: u16) -> bool {
    let Some(iface) = builtin_interfaces()
        .iter()
        .copied()
        .find(|d| d.service_id == service_id)
    else {
        return false;
    };
    iface
        .find_method_by_export_id(export_id)
        .is_some_and(|m| m.mode == CallMode::ServerStream)
}

fn inspect_stream_continues(service_id: u16, export_id: u16, bytes: &[u8]) -> Option<bool> {
    let iface = builtin_interfaces()
        .iter()
        .copied()
        .find(|d| d.service_id == service_id)?;
    let method = iface.find_method_by_export_id(export_id)?;
    let decoded = decode_stream_wire_reply(iface, method.outputs, bytes).ok()?;
    Some(matches!(
        decoded,
        DynamicStreamReply::Chunk {
            tail: DynamicStreamTail::Continues,
            ..
        }
    ))
}

struct InflightSlot {
    submission: ApprovedSubmission,
    rx_token: Option<u64>,
    pending: PendingRawCall,
    submitted_at_ticks: u64,
    /// Set on device reset for an in-flight `StreamOpen`/`BulkOpen` whose host handle
    /// was not yet received: if the provider settles it with a new handle, tear it down
    /// immediately without touching `GuestStreamTable` or replying to the guest.
    teardown_after_open: bool,
    teardown_binding: Option<ServiceBinding>,
    teardown_digest8: u64,
}

/// Pure helper: whether an inflight operation started at `submitted_at_ticks` with
/// `deadline_ms` has expired by `now_ticks`.
pub const fn is_slot_expired(submitted_at_ticks: u64, deadline_ms: u32, now_ticks: u64) -> bool {
    if deadline_ms == 0 {
        return false;
    }
    now_ticks.wrapping_sub(submitted_at_ticks) >= deadline_ms_to_ticks(deadline_ms)
}

/// Maximum host console log lines emitted for Layer-1 `gate-deny` refusals
/// (prevents a hostile guest from flooding host logs under `Mutex<Machine>`).
const MAX_GATE_DENY_LOGS: u16 = 32;

/// BSP-owned non-blocking runtime held **outside `Mutex<Machine>`**.
pub struct GuestBridgeRuntime {
    gate: GuestBridgeGate,
    inflight: [Option<InflightSlot>; MAX_BRIDGE_INFLIGHT],
    gate_deny_logs: u16,
}

impl GuestBridgeRuntime {
    pub fn from_host_policy() -> Self {
        Self::new(load_policy_from_host())
    }

    pub const fn new(policy: BridgePolicy) -> Self {
        Self {
            gate: GuestBridgeGate::new(policy),
            inflight: [const { None }; MAX_BRIDGE_INFLIGHT],
            gate_deny_logs: 0,
        }
    }

    pub fn has_inflight(&self) -> bool {
        self.inflight.iter().any(Option::is_some) || !self.gate.deferred_teardowns.is_empty()
    }

    /// Handle VirtIO Slot-7 reset (`Status = 0`): cancel all in-flight guest requests,
    /// arm post-reset teardown for any in-flight `StreamOpen`/`BulkOpen` that might
    /// still return a fresh host handle, and enqueue `StreamCancel` / `FramedBulkAbort`
    /// operations into `self.inflight` (`rx_token: None`) so they remain alive until
    /// the provider dequeues and settles them!
    pub fn on_device_reset(&mut self) {
        let now_ticks = ostd::syscall::sys_get_scheduler_ticks().unwrap_or(0);
        for slot in &mut self.inflight {
            if let Some(mut active) = slot.take() {
                if matches!(
                    active.submission.kind,
                    SubmissionKind::StreamOpen | SubmissionKind::BulkOpen
                ) && !active.teardown_after_open
                {
                    let (binding, digest8) = match active.submission.kind {
                        SubmissionKind::StreamOpen => self
                            .gate
                            .table
                            .streams
                            .iter()
                            .flatten()
                            .find(|e| {
                                e.guest_request_id == active.submission.guest_request_id
                                    && e.slot_generation == active.submission.slot_generation
                            })
                            .map(|e| (e.binding, e.schema_digest8))
                            .unwrap_or((active.submission.pinned_binding, 0)),
                        SubmissionKind::BulkOpen => self
                            .gate
                            .table
                            .bulks
                            .iter()
                            .flatten()
                            .find(|e| {
                                e.guest_request_id == active.submission.guest_request_id
                                    && e.slot_generation == active.submission.slot_generation
                            })
                            .map(|e| (e.binding, e.schema_digest8))
                            .unwrap_or((active.submission.pinned_binding, 0)),
                        _ => (None, 0),
                    };
                    if binding.is_some() {
                        active.rx_token = None;
                        active.teardown_after_open = true;
                        active.teardown_binding = binding;
                        active.teardown_digest8 = digest8;
                        active.submission.deadline_ms = TEARDOWN_DEADLINE_MS;
                        active.submitted_at_ticks = now_ticks;
                        *slot = Some(active);
                        continue;
                    }
                }
                let _ = active.pending.cancel();
            }
        }
        let cleanups = self.gate.drain_for_teardown();
        for sub in cleanups {
            let Some(binding) = sub.pinned_binding else {
                continue;
            };
            if let Ok(pending) = submit_raw_bound(sub.service_id, binding, &sub.framed_ipc) {
                if let Some(free_slot) = self.inflight.iter_mut().find(|s| s.is_none()) {
                    *free_slot = Some(InflightSlot {
                        submission: sub,
                        rx_token: None,
                        pending,
                        submitted_at_ticks: now_ticks,
                        teardown_after_open: false,
                        teardown_binding: None,
                        teardown_digest8: 0,
                    });
                }
            }
        }
    }

    /// Final VM teardown on loop exit: enqueue all `StreamCancel` / `FramedBulkAbort`
    /// operations and wait boundedly (`<= 5` scheduler ticks = `50 ms`) so providers
    /// dequeue them before `PendingRawCall::drop` runs.
    pub fn teardown_on_vm_exit(&mut self) {
        self.on_device_reset();
        if !self.has_inflight() {
            return;
        }
        let started = ostd::syscall::sys_get_scheduler_ticks().unwrap_or(0);
        let mut scratch = [0u8; IPC_BUF_SIZE];
        loop {
            for slot in &mut self.inflight {
                let settled = slot
                    .as_ref()
                    .is_some_and(|a| a.pending.try_take(&mut scratch).is_some());
                if settled {
                    *slot = None;
                }
            }
            if !self.has_inflight() {
                break;
            }
            let now = ostd::syscall::sys_get_scheduler_ticks().unwrap_or(started);
            if now.wrapping_sub(started) >= ostd::c2c_stream::STREAM_CANCEL_DROP_TICKS {
                break;
            }
            let _ = ostd::ipc::wait(1);
        }
    }

    /// Step 1 (under short `Mutex<Machine>` lock): extract device reset flag, inbound frames,
    /// and pre-reserve RX tokens for new submissions.
    pub fn collect_from_port(
        &mut self,
        port: &mut C2cBridgeDevice,
    ) -> (bool, Vec<(ApprovedSubmission, Option<u64>)>) {
        let was_reset = port.take_reset_triggered();
        if was_reset {
            return (true, Vec::new());
        }

        let frames = port.drain_inbound(16);
        let mut to_submit: Vec<(ApprovedSubmission, Option<u64>)> = Vec::new();
        let mut free_inflight = self
            .inflight
            .iter()
            .filter(|s| s.is_none())
            .count()
            .saturating_sub(self.gate.deferred_teardowns.len());

        for frame in frames {
            match self.gate.authorize_inbound(&frame) {
                GateDecision::ConsumedNoIpc => {}
                GateDecision::AbortBulk => {
                    free_inflight = free_inflight.saturating_sub(1);
                    if let Ok(abort_f) = C2cbFrame::new(
                        C2cbKind::BulkAbort,
                        C2CB_FLAG_UPGRADED,
                        frame.header.request_id,
                        frame.header.service_id,
                        frame.header.export_id,
                        0,
                        0,
                        Vec::new(),
                    ) {
                        port.queue_immediate_header(&abort_f);
                    }
                }
                GateDecision::Refuse { send_reply } => {
                    if self.gate_deny_logs < MAX_GATE_DENY_LOGS {
                        self.gate_deny_logs = self.gate_deny_logs.saturating_add(1);
                        ostd::io::print_fmt(format_args!(
                            "[hv-c2c] gate-deny sid={} eid={}\n",
                            frame.header.service_id, frame.header.export_id
                        ));
                    }
                    if send_reply {
                        if let Ok(refused) = C2cbFrame::new(
                            C2cbKind::ReplyRefused,
                            0,
                            frame.header.request_id,
                            frame.header.service_id,
                            frame.header.export_id,
                            0,
                            0,
                            Vec::new(),
                        ) {
                            port.queue_immediate_header(&refused);
                        }
                    }
                }
                GateDecision::Submit(sub) => {
                    let needs_rx = !matches!(
                        sub.kind,
                        SubmissionKind::Oneway
                            | SubmissionKind::StreamCancel
                            | SubmissionKind::BulkAbort
                    );
                    if free_inflight == 0 {
                        self.gate.rollback_failed_submit(&sub);
                        if needs_rx {
                            if let Ok(busy) = C2cbFrame::new(
                                C2cbKind::ReplyRefused,
                                0,
                                sub.guest_request_id,
                                sub.service_id,
                                sub.export_id,
                                0,
                                0,
                                Vec::new(),
                            ) {
                                port.queue_immediate_header(&busy);
                            }
                        }
                        continue;
                    }
                    let rx_tok = if needs_rx {
                        let Some(tok) = port.try_reserve_rx() else {
                            self.gate.rollback_failed_submit(&sub);
                            if let Ok(busy) = C2cbFrame::new(
                                C2cbKind::ReplyRefused,
                                0,
                                sub.guest_request_id,
                                sub.service_id,
                                sub.export_id,
                                0,
                                0,
                                Vec::new(),
                            ) {
                                port.queue_immediate_header(&busy);
                            }
                            continue;
                        };
                        Some(tok)
                    } else {
                        None
                    };
                    free_inflight -= 1;
                    to_submit.push((sub, rx_tok));
                }
            }
        }

        // Also schedule credit-paced `FramedBulkPull`s when inflight & RX headroom allow.
        if free_inflight > 0 {
            for pull_sub in self.gate.next_bulk_pulls() {
                if free_inflight == 0 {
                    self.gate.rollback_failed_submit(&pull_sub);
                    continue;
                }
                let Some(tok) = port.try_reserve_rx() else {
                    self.gate.rollback_failed_submit(&pull_sub);
                    continue;
                };
                free_inflight -= 1;
                to_submit.push((pull_sub, Some(tok)));
            }
        }

        (false, to_submit)
    }

    /// Step 2 (**OUTSIDE `Mutex<Machine>`**): submit new `PendingRawCall`s and poll
    /// existing ones (`0`-wait `try_take`), returning `(rx_token_to_cancel, completed_replies)`.
    pub fn drive_ipc_unlocked(
        &mut self,
        was_reset: bool,
        to_submit: Vec<(ApprovedSubmission, Option<u64>)>,
    ) -> (Vec<u64>, Vec<(u64, C2cbFrame)>, Vec<C2cbFrame>) {
        if was_reset {
            self.on_device_reset();
            return (Vec::new(), Vec::new(), Vec::new());
        }

        let mut cancelled_tokens: Vec<u64> = Vec::new();
        let mut committed_replies: Vec<(u64, C2cbFrame)> = Vec::new();
        let mut immediate_refusals: Vec<C2cbFrame> = Vec::new();
        let now_ticks = ostd::syscall::sys_get_scheduler_ticks().unwrap_or(0);

        // A) Poll already-inflight `PendingRawCall`s (`0`-wait) and enforce guest deadlines (`H-6`).
        let mut recv_buf = [0u8; IPC_BUF_SIZE];
        for slot in &mut self.inflight {
            let Some(active) = slot.as_ref() else {
                continue;
            };
            if let Some(outcome) = active.pending.try_take(&mut recv_buf) {
                let active = slot.take().expect("checked");
                if active.teardown_after_open {
                    if let (CallOutcome::Reply(bytes), Some(binding)) =
                        (outcome, active.teardown_binding)
                    {
                        match active.submission.kind {
                            SubmissionKind::StreamOpen => {
                                if let Ok(Some((host_id, rewritten))) = virtualize_stream_reply_id(
                                    bytes,
                                    active.submission.guest_request_id,
                                ) {
                                    if inspect_stream_continues(
                                        active.submission.service_id,
                                        active.submission.export_id,
                                        &rewritten,
                                    ) != Some(false)
                                    {
                                        self.gate.push_deferred_stream_cancel(
                                            active.submission.guest_request_id,
                                            active.submission.slot_generation,
                                            active.submission.service_id,
                                            binding,
                                            active.teardown_digest8,
                                            host_id,
                                        );
                                    }
                                }
                            }
                            SubmissionKind::BulkOpen => {
                                if let Ok(Some((host_sid, _))) =
                                    unwrap_upgrade_accepted_wire_reply(bytes)
                                {
                                    self.gate.push_deferred_bulk_abort(
                                        active.submission.guest_request_id,
                                        active.submission.slot_generation,
                                        active.submission.service_id,
                                        binding,
                                        active.teardown_digest8,
                                        host_sid,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                let reply_opt = self.gate.complete_submission(&active.submission, outcome);
                match (active.rx_token, reply_opt) {
                    (Some(tok), Some(rep)) => committed_replies.push((tok, rep)),
                    (Some(tok), None) => cancelled_tokens.push(tok),
                    (None, _) => {}
                }
            } else if is_slot_expired(
                active.submitted_at_ticks,
                active.submission.deadline_ms,
                now_ticks,
            ) {
                let active = slot.take().expect("checked");
                let _ = active.pending.cancel();
                if !active.teardown_after_open {
                    let reply_opt = self.gate.complete_submission(
                        &active.submission,
                        CallOutcome::Uncertain(Uncertainty::Expired),
                    );
                    match (active.rx_token, reply_opt) {
                        (Some(tok), Some(rep)) => committed_replies.push((tok, rep)),
                        (Some(tok), None) => cancelled_tokens.push(tok),
                        (None, _) => {}
                    }
                }
            }
        }

        // B) Submit any deferred teardowns (e.g. pre-cancelled `StreamOpen` / `BulkOpen`)
        //    followed by newly approved guest calls without blocking.
        let mut all_submissions: Vec<(ApprovedSubmission, Option<u64>)> = self
            .gate
            .take_deferred_teardowns()
            .into_iter()
            .map(|sub| (sub, None))
            .collect();
        all_submissions.extend(to_submit);

        for (sub, rx_tok) in all_submissions {
            // Reserve a free inflight slot BEFORE invoking `submit_raw_bound` so we never
            // submit live kernel IPC and then drop `PendingRawCall` or leak stream/bulk slots!
            let Some(free_idx) = self.inflight.iter().position(Option::is_none) else {
                if rx_tok.is_none()
                    && matches!(
                        sub.kind,
                        SubmissionKind::StreamCancel | SubmissionKind::BulkAbort
                    )
                {
                    // Re-queue deferred teardown for the next poll once an inflight slot frees.
                    self.gate.deferred_teardowns.push(sub);
                } else {
                    let rep = self
                        .gate
                        .complete_submission(&sub, CallOutcome::Refused(Refusal::Busy));
                    match (rx_tok, rep) {
                        (Some(tok), Some(r)) => committed_replies.push((tok, r)),
                        (Some(tok), None) => cancelled_tokens.push(tok),
                        (None, Some(r)) => immediate_refusals.push(r),
                        (None, None) => {}
                    }
                }
                continue;
            };

            let resolved = match sub.pinned_binding {
                Some(b) => Some(b),
                None => ostd::service::lookup(sub.service_id),
            };
            let Some(binding) = resolved else {
                let rep = self
                    .gate
                    .complete_submission(&sub, CallOutcome::Refused(Refusal::NoBinding));
                match (rx_tok, rep) {
                    (Some(tok), Some(r)) => committed_replies.push((tok, r)),
                    (Some(tok), None) => cancelled_tokens.push(tok),
                    (None, Some(r)) => immediate_refusals.push(r),
                    (None, None) => {}
                }
                continue;
            };

            match submit_raw_bound(sub.service_id, binding, &sub.framed_ipc) {
                Ok(pending) => {
                    self.gate.bind_submitted_provider(&sub, binding);
                    self.inflight[free_idx] = Some(InflightSlot {
                        submission: sub,
                        rx_token: rx_tok,
                        pending,
                        submitted_at_ticks: now_ticks,
                        teardown_after_open: false,
                        teardown_binding: None,
                        teardown_digest8: 0,
                    });
                }
                Err(refusal) => {
                    let rep = self
                        .gate
                        .complete_submission(&sub, CallOutcome::Refused(refusal));
                    match (rx_tok, rep) {
                        (Some(tok), Some(r)) => committed_replies.push((tok, r)),
                        (Some(tok), None) => cancelled_tokens.push(tok),
                        (None, Some(r)) => immediate_refusals.push(r),
                        (None, None) => {}
                    }
                }
            }
        }

        (cancelled_tokens, committed_replies, immediate_refusals)
    }

    /// Step 3 (under short `Mutex<Machine>` lock): deposit completed replies into `port`.
    pub fn apply_to_port(
        &self,
        port: &mut C2cBridgeDevice,
        cancelled_tokens: Vec<u64>,
        committed_replies: Vec<(u64, C2cbFrame)>,
        immediate_refusals: Vec<C2cbFrame>,
    ) {
        for tok in cancelled_tokens {
            port.cancel_reservation(tok);
        }
        for (tok, frame) in committed_replies {
            if let Ok(bytes) = frame.encode() {
                let _ = port.commit_reserved_rx(tok, bytes);
            } else {
                port.cancel_reservation(tok);
            }
        }
        for frame in immediate_refusals {
            port.queue_immediate_header(&frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use wire::c2c_diag::{self, DiagError, Ping, PingIn, StreamSeq, StreamSeqIn, StreamSeqItem};
    use wire::c2c_stream::{StreamChunk, StreamOpen, StreamTail};

    fn sample_diag_policy() -> BridgePolicy {
        let d8 = c2c_diag::SCHEMA_DIGEST8;
        let cfg = format!(
            "# AC-24 test policy\n\
             version = 1\n\
             allow = 0x01c2:1:0x{d8:016x}:unary:1:5000\n\
             allow = 0x01c2:2:0x{d8:016x}:unary:1:5000\n\
             allow = 0x01c2:3:0x{d8:016x}:oneway:1:5000\n\
             allow = 0x01c2:4:0x{d8:016x}:stream:8:5000\n\
             allow = 0x01c2:5:0x{d8:016x}:bulk:8:5000\n"
        );
        BridgePolicy::parse(cfg.as_bytes()).expect("valid diag policy")
    }

    #[test]
    fn ac24_hard_denies_system_services_even_in_policy_and_enforces_allowlist() {
        // 1) Policy attempting to allow VFS (1) or KMS (13) or HYPERVISOR (14) fails closed!
        for forbidden_sid in [1u16, 2, 13, 14, 21, 31, 0x00FF] {
            let bad_cfg = format!("version = 1\nallow = {forbidden_sid}:1:0x1234:unary:1:5000\n");
            assert_eq!(
                BridgePolicy::parse(bad_cfg.as_bytes()).unwrap_err(),
                PolicyParseError::ForbiddenServiceId
            );
        }

        let mut gate = GuestBridgeGate::new(sample_diag_policy());

        // 2) Even if a hostile root guest sends Call to VFS=1 or KMS=13, hard-denied before lookup
        let mut ping_buf = [0u8; 64];
        let plen = encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &PingIn { nonce: 1 },
            &mut ping_buf,
        )
        .unwrap();
        for sys_sid in [1u16, 13, 14, 31] {
            let sys_frame = C2cbFrame::new(
                C2cbKind::Call,
                0,
                10,
                sys_sid,
                1,
                0,
                1000,
                ping_buf[..plen].to_vec(),
            )
            .unwrap();
            assert_eq!(
                gate.authorize_inbound(&sys_frame),
                GateDecision::Refuse { send_reply: true }
            );
        }

        // 3) Unlisted export (`HostOnlyProbe` = export_id 6) on `0x01C2` is refused
        let mut probe_buf = [0u8; 64];
        let probe_len =
            encode_framed_request(6, c2c_diag::SCHEMA_DIGEST8, 0, &1u32, &mut probe_buf).unwrap();
        let unlisted = C2cbFrame::new(
            C2cbKind::Call,
            0,
            11,
            0x01C2,
            6,
            0,
            1000,
            probe_buf[..probe_len].to_vec(),
        )
        .unwrap();
        assert_eq!(
            gate.authorize_inbound(&unlisted),
            GateDecision::Refuse { send_reply: true }
        );

        // 4) Mismatched `schema_digest8` is refused
        let mut bad_dig_buf = [0u8; 64];
        let bd_len = encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8 ^ 1,
            0,
            &PingIn { nonce: 2 },
            &mut bad_dig_buf,
        )
        .unwrap();
        let bad_dig = C2cbFrame::new(
            C2cbKind::Call,
            0,
            12,
            0x01C2,
            1,
            0,
            1000,
            bad_dig_buf[..bd_len].to_vec(),
        )
        .unwrap();
        assert_eq!(
            gate.authorize_inbound(&bad_dig),
            GateDecision::Refuse { send_reply: true }
        );

        // 5) Forged `StreamPull` ID is refused before touching IPC
        let forged_pull = C2cbFrame::new(
            C2cbKind::StreamPull,
            0,
            0xDEAD_BEEF,
            0x01C2,
            EXPORT_ID_STREAM_PULL,
            4,
            1000,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            gate.authorize_inbound(&forged_pull),
            GateDecision::Refuse { send_reply: true }
        );

        // 6) Valid `Ping` is admitted AND stamps `FLAG_GUEST_PROXIED` unconditionally!
        let valid_ping = C2cbFrame::new(
            C2cbKind::Call,
            0,
            13,
            0x01C2,
            1,
            0,
            1000,
            ping_buf[..plen].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(sub) = gate.authorize_inbound(&valid_ping) else {
            panic!("expected valid Ping submission");
        };
        let (stamped_hdr, _) = C2cMethodHeader::decode_from_window(&sub.framed_ipc).unwrap();
        assert!(
            stamped_hdr.is_guest_proxied(),
            "GuestBridgeGate MUST stamp FLAG_GUEST_PROXIED"
        );
    }

    #[test]
    fn stream_id_virtualization_hides_host_stream_id_and_rx_saturation_refuses_17th_frame() {
        let mut gate = GuestBridgeGate::new(sample_diag_policy());
        let mut sbuf = [0u8; 128];
        let slen = encode_framed_request(
            StreamSeq::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &StreamOpen {
                initial_credit: 4,
                request: StreamSeqIn {
                    count: 8,
                    prefix: String::from("g"),
                    fail_at: None,
                },
            },
            &mut sbuf,
        )
        .unwrap();
        let guest_req_id = 77;
        let open_frame = C2cbFrame::new(
            C2cbKind::StreamOpen,
            0,
            guest_req_id,
            0x01C2,
            StreamSeq::EXPORT_ID,
            4,
            2000,
            sbuf[..slen].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(open_sub) = gate.authorize_inbound(&open_frame) else {
            panic!("expected StreamOpen submit");
        };
        gate.bind_submitted_provider(
            &open_sub,
            ServiceBinding {
                tid: 55,
                cell_id: 20,
                generation: 1,
            },
        );

        // Responder returns secret `host_stream_id = 0x3_9999_AAAA`
        let secret_host_id = 0x3_9999_AAAAu64;
        let host_chunk =
            C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(StreamChunk {
                stream_id: secret_host_id,
                seq: 0,
                items: alloc::vec![StreamSeqItem {
                    seq: 0,
                    label: String::from("g-0"),
                }],
                tail: StreamTail::Continues,
            });
        let mut rbuf = [0u8; 256];
        let raw_rep = ipc_encode(&host_chunk, &mut rbuf).unwrap();
        let guest_reply = gate
            .complete_submission(&open_sub, CallOutcome::Reply(raw_rep))
            .expect("virtualized reply");
        assert_ne!(guest_reply.header.flags & C2CB_FLAG_CONTINUES, 0);

        let decoded_on_guest: C2cWireReply<StreamChunk<StreamSeqItem, DiagError>, DiagError> =
            ipc_decode(&guest_reply.payload).unwrap();
        let C2cWireReply::Ok(guest_chunk) = decoded_on_guest else {
            panic!("expected Ok chunk");
        };
        assert_eq!(
            guest_chunk.stream_id, guest_req_id,
            "guest MUST see virtualized request_id, NEVER host_stream_id"
        );

        // Subsequent `StreamPull` from guest using `guest_req_id` translates back to `secret_host_id`!
        let pull_frame = C2cbFrame::new(
            C2cbKind::StreamPull,
            0,
            guest_req_id,
            0x01C2,
            EXPORT_ID_STREAM_PULL,
            4,
            2000,
            Vec::new(),
        )
        .unwrap();
        let GateDecision::Submit(pull_sub) = gate.authorize_inbound(&pull_frame) else {
            panic!("expected StreamPull submit");
        };
        let (_phdr, pbody) = C2cMethodHeader::decode_from_window(&pull_sub.framed_ipc).unwrap();
        let host_pull: StreamPull = ipc_decode(pbody).unwrap();
        assert_eq!(host_pull.stream_id, secret_host_id);

        // Verify 16-slot RX reservation saturation (`receiveq` flood negative control #6):
        // When guest does not drain `receiveq` and floods 20 unary calls, only 16 reserve RX
        // and calls 17..=20 get immediate `ReplyRefused` without submitting a 17th operation!
        let mut runtime = GuestBridgeRuntime::new(sample_diag_policy());
        let mut port = C2cBridgeDevice::new();
        let mut pbuf = [0u8; 64];
        let plen = encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &PingIn { nonce: 9 },
            &mut pbuf,
        )
        .unwrap();
        for rid in 1..=20u64 {
            let f = C2cbFrame::new(
                C2cbKind::Call,
                0,
                rid,
                0x01C2,
                Ping::EXPORT_ID,
                0,
                1000,
                pbuf[..plen].to_vec(),
            )
            .unwrap();
            port.ingest_tx_bytes(&f.encode().unwrap());
        }
        let (_rst, batch1) = runtime.collect_from_port(&mut port);
        assert_eq!(batch1.len(), 16, "at most 16 calls may reserve RX slots");
        let (_rst2, batch2) = runtime.collect_from_port(&mut port);
        assert_eq!(
            batch2.len(),
            0,
            "calls 17..=20 must be refused pre-submit when receiveq is saturated"
        );

        // Pre-handshake `StreamCancel` race (`I-02`):
        // Opening stream `req_id = 900`, immediately sending `StreamCancel(900)` before reply:
        // 1) Blocks duplicate `StreamOpen(900)` while first `StreamOpen` is still in flight;
        // 2) Suppresses `ReplyOk` to guest when `StreamOpen(900)` settles and emits
        //    `StreamCancel(secret_host_id2)` in `take_deferred_teardowns()`!
        let mut race_gate = GuestBridgeGate::new(sample_diag_policy());
        let race_open = C2cbFrame::new(
            C2cbKind::StreamOpen,
            0,
            900,
            0x01C2,
            StreamSeq::EXPORT_ID,
            4,
            2000,
            sbuf[..slen].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(race_sub) = race_gate.authorize_inbound(&race_open) else {
            panic!("expected race StreamOpen submit");
        };
        race_gate.bind_submitted_provider(
            &race_sub,
            ServiceBinding {
                tid: 55,
                cell_id: 20,
                generation: 1,
            },
        );
        let early_cancel = C2cbFrame::new(
            C2cbKind::StreamCancel,
            0,
            900,
            0x01C2,
            EXPORT_ID_STREAM_CANCEL,
            0,
            0,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            race_gate.authorize_inbound(&early_cancel),
            GateDecision::ConsumedNoIpc
        );
        // Duplicate `StreamOpen(900)` before completion MUST be refused (no aliasing!)
        assert_eq!(
            race_gate.authorize_inbound(&race_open),
            GateDecision::Refuse { send_reply: true }
        );
        // Late `StreamOpen(900)` reply suppresses guest `ReplyOk` and queues `StreamCancel(secret_host_id)`!
        assert_eq!(
            race_gate.complete_submission(&race_sub, CallOutcome::Reply(raw_rep)),
            None
        );
        let deferred = race_gate.take_deferred_teardowns();
        assert_eq!(deferred.len(), 1);
        assert_eq!(deferred[0].kind, SubmissionKind::StreamCancel);
        let (_chdr, cbody) = C2cMethodHeader::decode_from_window(&deferred[0].framed_ipc).unwrap();
        let host_cancel: StreamCancel = ipc_decode(cbody).unwrap();
        assert_eq!(host_cancel.stream_id, secret_host_id);
    }

    #[test]
    fn h6_deadlines_generations_non_builtin_stream_and_reset_wakeup() {
        use crate::virtio_mmio::VirtioDevice;

        // 1) Deadline propagation & expiry tick arithmetic (H-6)
        let mut gate = GuestBridgeGate::new(sample_diag_policy());
        let mut pbuf = [0u8; 64];
        let plen = encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &PingIn { nonce: 42 },
            &mut pbuf,
        )
        .unwrap();
        // Explicit 250 ms deadline preserved
        let f_explicit = C2cbFrame::new(
            C2cbKind::Call,
            0,
            101,
            0x01C2,
            Ping::EXPORT_ID,
            0,
            250,
            pbuf[..plen].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(sub_exp) = gate.authorize_inbound(&f_explicit) else {
            panic!("expected submit");
        };
        assert_eq!(sub_exp.deadline_ms, 250);
        assert!(!is_slot_expired(100, sub_exp.deadline_ms, 124));
        assert!(is_slot_expired(100, sub_exp.deadline_ms, 125));

        // Zero deadline defaults to rule.max_deadline_ms (5000 ms) so hung provider cannot wedge slot forever
        let f_zero = C2cbFrame::new(
            C2cbKind::Call,
            0,
            102,
            0x01C2,
            Ping::EXPORT_ID,
            0,
            0,
            pbuf[..plen].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(sub_def) = gate.authorize_inbound(&f_zero) else {
            panic!("expected submit");
        };
        assert_eq!(sub_def.deadline_ms, 5000);
        assert!(!is_slot_expired(10, sub_def.deadline_ms, 509));
        assert!(is_slot_expired(10, sub_def.deadline_ms, 510));

        // 2) Non-builtin stream schema MUST be refused fail-closed before submit (no host stream leak)
        let custom_cfg = "version = 1\nallow = 0x0222:1:0x1122334455667788:stream:4:5000\n";
        let mut custom_gate =
            GuestBridgeGate::new(BridgePolicy::parse(custom_cfg.as_bytes()).unwrap());
        let mut sbuf = [0u8; 64];
        let slen = encode_framed_request(
            1,
            0x1122_3344_5566_7788,
            0,
            &StreamOpen {
                initial_credit: 2,
                request: 7u32,
            },
            &mut sbuf,
        )
        .unwrap();
        let custom_open = C2cbFrame::new(
            C2cbKind::StreamOpen,
            0,
            200,
            0x0222,
            1,
            2,
            1000,
            sbuf[..slen].to_vec(),
        )
        .unwrap();
        assert_eq!(
            custom_gate.authorize_inbound(&custom_open),
            GateDecision::Refuse { send_reply: true }
        );

        // 3) Generation isolation on request_id reuse + timeout tearing down host stream
        let mut s2buf = [0u8; 128];
        let s2len = encode_framed_request(
            StreamSeq::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &StreamOpen {
                initial_credit: 2,
                request: StreamSeqIn {
                    count: 4,
                    prefix: String::from("gen"),
                    fail_at: None,
                },
            },
            &mut s2buf,
        )
        .unwrap();
        let open_g1 = C2cbFrame::new(
            C2cbKind::StreamOpen,
            0,
            303,
            0x01C2,
            StreamSeq::EXPORT_ID,
            2,
            1000,
            s2buf[..s2len].to_vec(),
        )
        .unwrap();
        let GateDecision::Submit(sub_g1) = gate.authorize_inbound(&open_g1) else {
            panic!("expected StreamOpen g1");
        };
        let binding = ServiceBinding {
            tid: 55,
            cell_id: 20,
            generation: 1,
        };
        gate.bind_submitted_provider(&sub_g1, binding);
        let chunk_g1 =
            C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(StreamChunk {
                stream_id: 0x1111,
                seq: 0,
                items: alloc::vec![StreamSeqItem {
                    seq: 0,
                    label: String::from("gen-0"),
                }],
                tail: StreamTail::Continues,
            });
        let mut rbuf = [0u8; 256];
        let raw_g1 = ipc_encode(&chunk_g1, &mut rbuf).unwrap();
        let _ = gate.complete_submission(&sub_g1, CallOutcome::Reply(raw_g1));

        // Timeout on a StreamPull must emit deferred StreamCancel(0x1111) and free slot!
        let pull_g1 = C2cbFrame::new(
            C2cbKind::StreamPull,
            0,
            303,
            0x01C2,
            EXPORT_ID_STREAM_PULL,
            2,
            500,
            Vec::new(),
        )
        .unwrap();
        let GateDecision::Submit(pull_sub_g1) = gate.authorize_inbound(&pull_g1) else {
            panic!("expected StreamPull g1");
        };
        assert_eq!(pull_sub_g1.deadline_ms, 500);
        let timed_out = gate
            .complete_submission(&pull_sub_g1, CallOutcome::Uncertain(Uncertainty::Expired))
            .expect("ReplyUncertain");
        assert_eq!(timed_out.header.kind, C2cbKind::ReplyUncertain);
        let td = gate.take_deferred_teardowns();
        assert_eq!(td.len(), 1);
        assert_eq!(td[0].kind, SubmissionKind::StreamCancel);

        // Now guest reuses request_id 303 for a brand-new StreamOpen (generation 2)
        let GateDecision::Submit(sub_g2) = gate.authorize_inbound(&open_g1) else {
            panic!("expected StreamOpen g2");
        };
        assert_ne!(sub_g1.slot_generation, sub_g2.slot_generation);
        gate.bind_submitted_provider(&sub_g2, binding);
        // A stale failure from generation 1 MUST NOT remove generation 2!
        let _ = gate.complete_submission(&sub_g1, CallOutcome::Uncertain(Uncertainty::Expired));
        let chunk_g2 =
            C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(StreamChunk {
                stream_id: 0x2222,
                seq: 0,
                items: alloc::vec![StreamSeqItem {
                    seq: 0,
                    label: String::from("gen-0"),
                }],
                tail: StreamTail::Continues,
            });
        let raw_g2 = ipc_encode(&chunk_g2, &mut rbuf).unwrap();
        let _ = gate.complete_submission(&sub_g2, CallOutcome::Reply(raw_g2));
        // Reset teardown must still emit StreamCancel for 0x2222 (generation 2 survived)!
        let reset_cleanups = gate.drain_for_teardown();
        assert_eq!(reset_cleanups.len(), 1);
        let (_, body) = C2cMethodHeader::decode_from_window(&reset_cleanups[0].framed_ipc).unwrap();
        let sc: StreamCancel = ipc_decode(body).unwrap();
        assert_eq!(sc.stream_id, 0x2222);

        // 4) C2cBridgeDevice::reset() must mark has_pending_work() = true so run_loop wakes immediately
        let mut port = C2cBridgeDevice::new();
        assert!(!port.has_pending_work());
        port.reset();
        assert!(
            port.has_pending_work(),
            "reset must wake BSP C2C bridge pump"
        );
        assert!(port.take_reset_triggered());
        assert!(!port.has_pending_work());
    }
}
