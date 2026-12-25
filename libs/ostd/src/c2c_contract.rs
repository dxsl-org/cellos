// SPDX-License-Identifier: MPL-2.0
//! Declarative C2C contract bindings: [`DescribedCellMethod`], [`CallerOrigin`],
//! [`C2c`] endpoint adapter, and [`ContractServerDispatcher`].

#![forbid(unsafe_code)]

use abi::caller_identity::CallerIdentity;
use abi::hypervisor::HYPERVISOR_SERVICE_ID;
use abi::service_binding::ServiceBinding;
use core::marker::PhantomData;
use types::c2c::RetryClass;
use wire::c2c_schema::{
    encode_framed_request, C2cHeaderError, C2cMethodHeader, C2cMethodSpec, C2cWireReply, CallMode,
    ContractRejectReason, InterfaceDescriptor, MethodDescriptor, EXPORT_ID_BULK_ABORT,
    EXPORT_ID_BULK_PULL, EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
};
use wire::ipc::{decode as ipc_decode, encode as ipc_encode, IPC_BUF_SIZE};

use crate::call_outcome::{CallOutcome, Failure, Refusal, Uncertainty};
use crate::cluster_endpoint::{submit_raw_bound, CellMethod, LocalEndpoint, PendingRawCall};
use crate::ipc::{Incoming, PostError};
use crate::service::{Owner, Request};

/// Maximum concurrent in-flight `CallMode::Oneway` ack slots per client reaper
/// (preserves `PEER_QUEUE_HEADROOM = 8` on the 64-slot task operation table).
pub const MAX_ONEWAY_INFLIGHT: usize = 8;

static STREAM_PULL_METHOD: MethodDescriptor = MethodDescriptor {
    name: "__StreamPull",
    export_id: EXPORT_ID_STREAM_PULL,
    mode: CallMode::Unary,
    retry_class: RetryClass::Never,
    guest_exportable: true,
    inputs: &[],
    outputs: &[],
};

static STREAM_CANCEL_METHOD: MethodDescriptor = MethodDescriptor {
    name: "__StreamCancel",
    export_id: EXPORT_ID_STREAM_CANCEL,
    mode: CallMode::Unary,
    retry_class: RetryClass::Idempotent,
    guest_exportable: true,
    inputs: &[],
    outputs: &[],
};

static BULK_PULL_METHOD: MethodDescriptor = MethodDescriptor {
    name: "__BulkPull",
    export_id: EXPORT_ID_BULK_PULL,
    mode: CallMode::Unary,
    retry_class: RetryClass::Never,
    guest_exportable: true,
    inputs: &[],
    outputs: &[],
};

static BULK_ABORT_METHOD: MethodDescriptor = MethodDescriptor {
    name: "__BulkAbort",
    export_id: EXPORT_ID_BULK_ABORT,
    mode: CallMode::Unary,
    retry_class: RetryClass::Idempotent,
    guest_exportable: true,
    inputs: &[],
    outputs: &[],
};

/// Adapter bridging a `wire::c2c_schema::C2cMethodSpec` into [`CellMethod`]
/// and [`DescribedCellMethod`] without orphan/coherence collisions.
pub struct C2c<M: C2cMethodSpec>(PhantomData<fn() -> M>);

/// Extension of [`CellMethod`] carrying compile-time schema digest and reflection metadata.
pub trait DescribedCellMethod: CellMethod {
    type Spec: C2cMethodSpec;

    const INTERFACE: &'static InterfaceDescriptor;
    const SCHEMA_DIGEST: [u8; 32];
    const SCHEMA_DIGEST8: u64;
    const CALL_MODE: CallMode;
    const GUEST_EXPORTABLE: bool;
}

impl<M: C2cMethodSpec> CellMethod for C2c<M> {
    type Request = M::Request;
    type Response<'a> = C2cWireReply<M::Output, M::Error>;

    const SERVICE_ID: u16 = M::SERVICE_ID;
    const EXPORT_ID: u16 = M::EXPORT_ID;
    const RETRY_CLASS: RetryClass = M::RETRY_CLASS;
}

impl<M: C2cMethodSpec> DescribedCellMethod for C2c<M> {
    type Spec = M;

    const INTERFACE: &'static InterfaceDescriptor = M::INTERFACE;
    const SCHEMA_DIGEST: [u8; 32] = M::SCHEMA_DIGEST;
    const SCHEMA_DIGEST8: u64 = M::SCHEMA_DIGEST8;
    const CALL_MODE: CallMode = M::CALL_MODE;
    const GUEST_EXPORTABLE: bool = M::GUEST_EXPORTABLE;
}

/// Verified caller principal presented to a [`ContractServerDispatcher`] handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallerOrigin {
    /// Direct native Cell caller with kernel-attested identity and capability flags.
    NativeCell(CallerIdentity),
    /// Request proxied across the Tier-3 guest bridge by the live hypervisor
    /// provider. All hypervisor privilege flags (`VFS_MUTATE`, `NET_L2`, etc.)
    /// are stripped to zero so the target service never acts as a confused deputy.
    GuestBridge { proxy_tid: u32 },
}

impl CallerOrigin {
    /// Effective capability flags granted to this call (`0` for guest-proxied calls).
    pub const fn effective_flags(&self) -> u32 {
        match self {
            Self::NativeCell(id) => id.flags,
            Self::GuestBridge { .. } => 0,
        }
    }

    /// Whether this request crossed the Tier-3 guest bridge.
    pub const fn is_guest_bridge(&self) -> bool {
        matches!(self, Self::GuestBridge { .. })
    }
}

/// Ownership principal for stateful C2C resources (streams, bulk sessions).
///
/// Segregates native Cell callers from guest-bridged calls proxied by the hypervisor
/// (and separates distinct VM BSP threads via `proxy_tid`) so a guest-proxied call
/// can never pull or cancel a stream/bulk owned by the hypervisor itself or another VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallPrincipal {
    Native(Owner),
    GuestBridge { proxy: Owner, proxy_tid: u64 },
}

impl CallPrincipal {
    /// Underlying CellOS [`Owner`] whose death tears down resources held by this principal.
    pub const fn cell_owner(&self) -> Owner {
        match *self {
            Self::Native(owner) | Self::GuestBridge { proxy: owner, .. } => owner,
        }
    }

    /// Whether this principal has a valid non-zero Cell identity.
    pub const fn is_valid(&self) -> bool {
        let owner = self.cell_owner();
        owner.cell_id != 0 && owner.generation != 0
    }
}

impl From<&CallerIdentity> for CallPrincipal {
    fn from(caller: &CallerIdentity) -> Self {
        Self::Native(Owner::of(caller))
    }
}

/// Detailed client outcome preserving pre-handler [`ContractRejectReason`]
/// alongside transport [`Failure`] and typed application errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractCallError<E> {
    Transport(Failure),
    Contract(ContractRejectReason),
    Application(E),
}

/// Map a decoded [`C2cWireReply`] into Cellos [`CallOutcome<Result<T, E>>`].
///
/// Pre-handler [`C2cWireReply::ContractRejected`] guarantees the provider never
/// ran the method body, so it maps cleanly to [`CallOutcome::Refused`].
pub fn map_wire_reply<T, E>(reply: C2cWireReply<T, E>) -> CallOutcome<Result<T, E>> {
    match reply {
        C2cWireReply::Ok(val) => CallOutcome::Reply(Ok(val)),
        C2cWireReply::AppError(err) => CallOutcome::Reply(Err(err)),
        C2cWireReply::ContractRejected(ContractRejectReason::Busy) => {
            CallOutcome::Refused(Refusal::Busy)
        }
        C2cWireReply::ContractRejected(_) => CallOutcome::Refused(Refusal::Rejected),
    }
}

/// Non-blocking in-flight handle for a declarative C2C contract call.
pub struct PendingContractCall<M: C2cMethodSpec> {
    inner: PendingRawCall,
    marker: PhantomData<fn() -> M>,
}

impl<M: C2cMethodSpec> PendingContractCall<M> {
    /// Poll once without blocking (`0`-wait).
    pub fn try_take(
        &self,
        response_buffer: &mut [u8; IPC_BUF_SIZE],
    ) -> Option<CallOutcome<Result<M::Output, M::Error>>> {
        let raw_outcome = self.inner.try_take(response_buffer)?;
        Some(match raw_outcome {
            CallOutcome::Reply(bytes) => {
                match ipc_decode::<C2cWireReply<M::Output, M::Error>>(bytes) {
                    Ok(wire_rep) => map_wire_reply(wire_rep),
                    Err(_) => CallOutcome::Uncertain(Uncertainty::Malformed),
                }
            }
            CallOutcome::Refused(r) => CallOutcome::Refused(r),
            CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
        })
    }

    /// Cancel the in-flight operation.
    pub fn cancel(&self) -> Result<(), crate::ipc::IpcError> {
        self.inner.cancel()
    }
}

impl<M: C2cMethodSpec> LocalEndpoint<C2c<M>> {
    /// Frame `request` with the 16-byte `C2cMethodHeader` (`0xC2`), execute a
    /// bounded local exchange, and separate typed `Result<M::Output, M::Error>`
    /// from transport [`CallOutcome`].
    pub fn call_contract(
        &self,
        request: &M::Request,
        response_buffer: &mut [u8; IPC_BUF_SIZE],
    ) -> CallOutcome<Result<M::Output, M::Error>> {
        let mut send_buf = [0u8; IPC_BUF_SIZE];
        let len =
            match encode_framed_request(M::EXPORT_ID, M::SCHEMA_DIGEST8, 0, request, &mut send_buf)
            {
                Ok(len) => len,
                Err(C2cHeaderError::PayloadOutOfBounds | C2cHeaderError::EncodeFailed) => {
                    return CallOutcome::Refused(Refusal::TooLarge);
                }
                Err(_) => return CallOutcome::Refused(Refusal::Rejected),
            };
        match self.call_raw_bytes(&send_buf[..len], response_buffer) {
            CallOutcome::Reply(bytes) => {
                match ipc_decode::<C2cWireReply<M::Output, M::Error>>(bytes) {
                    Ok(wire_rep) => map_wire_reply(wire_rep),
                    Err(_) => CallOutcome::Uncertain(Uncertainty::Malformed),
                }
            }
            CallOutcome::Refused(r) => CallOutcome::Refused(r),
            CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
        }
    }

    /// Submit a non-blocking declarative contract call (`PendingCall::submit`).
    pub fn submit_contract(&self, request: &M::Request) -> Result<PendingContractCall<M>, Refusal> {
        let mut send_buf = [0u8; IPC_BUF_SIZE];
        let len = encode_framed_request(M::EXPORT_ID, M::SCHEMA_DIGEST8, 0, request, &mut send_buf)
            .map_err(|err| match err {
                C2cHeaderError::PayloadOutOfBounds | C2cHeaderError::EncodeFailed => {
                    Refusal::TooLarge
                }
                _ => Refusal::Rejected,
            })?;
        let inner = self.submit_raw_bytes(&send_buf[..len])?;
        Ok(PendingContractCall {
            inner,
            marker: PhantomData,
        })
    }
}

/// What [`ContractServerDispatcher`] did with an incoming frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// Method ran (or `Oneway` pre-acked and ran) and reply was delivered.
    Handled { export_id: u16, oneway: bool },
    /// Frame arrived without an operation token (`!Incoming::has_operation()`);
    /// dropped without sending any reply to prevent raw-mailbox poisoning.
    DroppedNoOperation,
    /// Pre-handler guard rejected the request and answered `ContractRejected`.
    Rejected(ContractRejectReason),
    /// Reply delivery failed (`ReplyRefused` / `Undeliverable`).
    ReplyFailed,
}

/// Validated invocation context passed to a server's method handler.
///
/// For `FLAG_GUEST_PROXIED` calls, `caller.flags` is unconditionally stripped to `0`
/// (boundary record §43) and [`Self::principal`] returns [`CallPrincipal::GuestBridge`]
/// distinct from native hypervisor calls.
pub struct VerifiedCall<'a> {
    pub header: C2cMethodHeader,
    pub method: &'static MethodDescriptor,
    pub caller: CallerIdentity,
    pub origin: CallerOrigin,
    pub body: &'a [u8],
}

impl VerifiedCall<'_> {
    /// Ownership principal for stateful stream/bulk tables.
    pub const fn principal(&self) -> CallPrincipal {
        let owner = Owner::of(&self.caller);
        match self.origin {
            CallerOrigin::NativeCell(_) => CallPrincipal::Native(owner),
            CallerOrigin::GuestBridge { .. } => CallPrincipal::GuestBridge {
                proxy: owner,
                proxy_tid: self.caller.sender_tid,
            },
        }
    }
}

/// Server-side contract dispatcher enforcing `C2cMethodHeader` (`0xC2`),
/// `SCHEMA_DIGEST8`, `Incoming::has_operation()`, `Oneway` pre-handler ack,
/// and `FLAG_GUEST_PROXIED` confused-deputy stripping.
#[derive(Clone, Copy)]
pub struct ContractServerDispatcher {
    interface: &'static InterfaceDescriptor,
    is_live_hypervisor: fn(usize) -> bool,
}

fn default_is_live_hypervisor(sender_tid: usize) -> bool {
    crate::service::sender_is_live_provider(HYPERVISOR_SERVICE_ID, sender_tid)
}

impl ContractServerDispatcher {
    /// Create a dispatcher for `interface` using the kernel registry to verify
    /// `service::HYPERVISOR` whenever `FLAG_GUEST_PROXIED` is present.
    pub const fn new(interface: &'static InterfaceDescriptor) -> Self {
        Self {
            interface,
            is_live_hypervisor: default_is_live_hypervisor,
        }
    }

    /// Override the live-hypervisor check for deterministic host unit tests.
    pub const fn with_hypervisor_check(
        interface: &'static InterfaceDescriptor,
        is_live_hypervisor: fn(usize) -> bool,
    ) -> Self {
        Self {
            interface,
            is_live_hypervisor,
        }
    }

    pub const fn interface(&self) -> &'static InterfaceDescriptor {
        self.interface
    }

    /// Dispatch an attested [`ostd::service::Request`] through [`Incoming::reply`].
    pub fn dispatch<F>(&self, request: Request<'_>, handler: F) -> DispatchOutcome
    where
        F: FnOnce(VerifiedCall<'_>, &mut [u8]) -> Result<usize, ContractRejectReason>,
    {
        let incoming: Incoming = request.incoming();
        let caller = *request.caller();
        let sender = request.sender();
        self.dispatch_with_reply(
            sender,
            caller,
            incoming.has_operation(),
            request.payload(),
            |bytes| incoming.reply(bytes),
            handler,
        )
    }

    /// Core pure-logic dispatch entry point (used both by [`Self::dispatch`] and host tests).
    pub fn dispatch_with_reply<R, F>(
        &self,
        sender_tid: usize,
        caller: CallerIdentity,
        has_operation: bool,
        payload_window: &[u8],
        mut send_reply: R,
        handler: F,
    ) -> DispatchOutcome
    where
        R: FnMut(&[u8]) -> Result<(), PostError>,
        F: FnOnce(VerifiedCall<'_>, &mut [u8]) -> Result<usize, ContractRejectReason>,
    {
        // Hard guard: never answer a raw `post`/`Send` without an operation token.
        if !has_operation {
            return DispatchOutcome::DroppedNoOperation;
        }

        let mut reply_buf = [0u8; IPC_BUF_SIZE];
        let (header, body) = match C2cMethodHeader::decode_from_window(payload_window) {
            Ok(pair) => pair,
            Err(_) => {
                return Self::send_rejection(
                    ContractRejectReason::MalformedHeader,
                    &mut reply_buf,
                    &mut send_reply,
                );
            }
        };

        if header.schema_digest8 != self.interface.schema_digest8 {
            return Self::send_rejection(
                ContractRejectReason::SchemaMismatch,
                &mut reply_buf,
                &mut send_reply,
            );
        }

        let Some(method) = self.resolve_export(header.export_id) else {
            return Self::send_rejection(
                ContractRejectReason::UnknownExport,
                &mut reply_buf,
                &mut send_reply,
            );
        };

        let (effective_caller, origin) = if header.is_guest_proxied() {
            let guest_allowed = method.guest_exportable && self.guest_export_permitted(method);
            if !(self.is_live_hypervisor)(sender_tid) || !guest_allowed {
                return Self::send_rejection(
                    ContractRejectReason::GuestProxyDenied,
                    &mut reply_buf,
                    &mut send_reply,
                );
            }
            // Boundary record §43: strip all hypervisor capability flags on `VerifiedCall.caller`
            // as well as `CallerOrigin::GuestBridge` so no downstream handler can act as a
            // confused deputy by inspecting `call.caller.flags`.
            let mut stripped_caller = caller;
            stripped_caller.flags = 0;
            (
                stripped_caller,
                CallerOrigin::GuestBridge {
                    proxy_tid: caller.sender_tid as u32,
                },
            )
        } else {
            (caller, CallerOrigin::NativeCell(caller))
        };

        let verified = VerifiedCall {
            header,
            method,
            caller: effective_caller,
            origin,
            body,
        };

        if method.mode == CallMode::Oneway {
            // Immediate pre-handler dispatch ack so the caller never blocks on business work,
            // while preserving kernel operation attestation & headroom accounting.
            let ack = C2cWireReply::<(), ()>::Ok(());
            let Ok(encoded) = ipc_encode(&ack, &mut reply_buf) else {
                return DispatchOutcome::ReplyFailed;
            };
            if send_reply(encoded).is_err() {
                return DispatchOutcome::ReplyFailed;
            }
            let _ = handler(verified, &mut reply_buf);
            return DispatchOutcome::Handled {
                export_id: header.export_id,
                oneway: true,
            };
        }

        match handler(verified, &mut reply_buf) {
            Ok(len) => {
                if send_reply(&reply_buf[..len]).is_err() {
                    DispatchOutcome::ReplyFailed
                } else {
                    DispatchOutcome::Handled {
                        export_id: header.export_id,
                        oneway: false,
                    }
                }
            }
            Err(reason) => Self::send_rejection(reason, &mut reply_buf, &mut send_reply),
        }
    }

    fn resolve_export(&self, export_id: u16) -> Option<&'static MethodDescriptor> {
        match export_id {
            EXPORT_ID_STREAM_PULL => Some(&STREAM_PULL_METHOD),
            EXPORT_ID_STREAM_CANCEL => Some(&STREAM_CANCEL_METHOD),
            EXPORT_ID_BULK_PULL => Some(&BULK_PULL_METHOD),
            EXPORT_ID_BULK_ABORT => Some(&BULK_ABORT_METHOD),
            _ => self.interface.find_method_by_export_id(export_id),
        }
    }

    fn guest_export_permitted(&self, method: &MethodDescriptor) -> bool {
        match method.export_id {
            EXPORT_ID_STREAM_PULL | EXPORT_ID_STREAM_CANCEL => self
                .interface
                .methods
                .iter()
                .any(|m| m.mode == CallMode::ServerStream && m.guest_exportable),
            EXPORT_ID_BULK_PULL | EXPORT_ID_BULK_ABORT => self
                .interface
                .methods
                .iter()
                .any(|m| m.mode == CallMode::BulkUpgrade && m.guest_exportable),
            _ => method.guest_exportable,
        }
    }

    fn send_rejection<R>(
        reason: ContractRejectReason,
        reply_buf: &mut [u8; IPC_BUF_SIZE],
        send_reply: &mut R,
    ) -> DispatchOutcome
    where
        R: FnMut(&[u8]) -> Result<(), PostError>,
    {
        let rej = C2cWireReply::<(), ()>::ContractRejected(reason);
        match ipc_encode(&rej, reply_buf) {
            Ok(bytes) => {
                let _ = send_reply(bytes);
                DispatchOutcome::Rejected(reason)
            }
            Err(_) => DispatchOutcome::ReplyFailed,
        }
    }
}

/// Helper to decode a typed unary method body, invoke `f`, and encode `C2cWireReply<M::Output, M::Error>`.
pub fn handle_unary<M, F>(
    call: &VerifiedCall<'_>,
    reply_buf: &mut [u8],
    f: F,
) -> Result<usize, ContractRejectReason>
where
    M: C2cMethodSpec,
    F: FnOnce(CallerOrigin, M::Request) -> Result<M::Output, M::Error>,
{
    let req: M::Request = ipc_decode(call.body).map_err(|_| ContractRejectReason::InvalidArgs)?;
    let wire_rep = match f(call.origin, req) {
        Ok(out) => C2cWireReply::Ok(out),
        Err(err) => C2cWireReply::AppError(err),
    };
    let encoded =
        ipc_encode(&wire_rep, reply_buf).map_err(|_| ContractRejectReason::InvalidArgs)?;
    Ok(encoded.len())
}

/// Trait abstracting an in-flight `Oneway` dispatch-ack slot so [`OnewayWindow`]
/// is deterministically unit-testable on the host.
pub trait OnewaySlot {
    /// Non-blocking poll (`0`-wait): `true` once the pre-handler ack (or terminal) settled.
    fn is_settled(&mut self) -> bool;
}

impl OnewaySlot for PendingRawCall {
    fn is_settled(&mut self) -> bool {
        let mut scratch = [0u8; IPC_BUF_SIZE];
        self.try_take(&mut scratch).is_some()
    }
}

/// Generic 8-slot bounded window backing [`OnewayReaper`].
pub struct OnewayWindow<S: OnewaySlot> {
    slots: [Option<S>; MAX_ONEWAY_INFLIGHT],
}

impl<S: OnewaySlot> Default for OnewayWindow<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: OnewaySlot> OnewayWindow<S> {
    pub const fn new() -> Self {
        Self {
            slots: [None, None, None, None, None, None, None, None],
        }
    }

    /// Reap every settled slot (`0`-wait) and return how many remain active.
    pub fn reap_settled(&mut self) -> usize {
        let mut active = 0;
        for slot in &mut self.slots {
            if let Some(handle) = slot {
                if handle.is_settled() {
                    *slot = None;
                } else {
                    active += 1;
                }
            }
        }
        active
    }

    /// Insert a newly submitted slot after reaping; returns `Err(Refusal::Busy)` when all 8 are full.
    pub fn admit_with<F>(&mut self, submit_fn: F) -> Result<(), Refusal>
    where
        F: FnOnce() -> Result<S, Refusal>,
    {
        self.reap_settled();
        let Some(free_idx) = self.slots.iter().position(Option::is_none) else {
            return Err(Refusal::Busy);
        };
        let handle = submit_fn()?;
        self.slots[free_idx] = Some(handle);
        Ok(())
    }

    /// Number of currently occupied slots (without polling).
    pub fn inflight_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// Bounded 8-slot client reaper for `CallMode::Oneway` over `PendingCall::submit`.
///
/// Avoids both `sys_try_send` (which drops whenever the provider is not parked in
/// `Recv`) and raw `ostd::ipc::post` (which loses `CallerIdentity` into
/// `on_unattributed` if a short-lived caller exits before dequeue).
#[derive(Default)]
pub struct OnewayReaper {
    window: OnewayWindow<PendingRawCall>,
}

impl OnewayReaper {
    pub const fn new() -> Self {
        Self {
            window: OnewayWindow::new(),
        }
    }

    /// Poll and reap settled pre-handler acks (`0`-wait), returning active count.
    pub fn reap_settled(&mut self) -> usize {
        self.window.reap_settled()
    }

    /// Submit one `CallMode::Oneway` call without blocking. Returns `Err(Refusal::Busy)`
    /// if all 8 slots remain unsettled after a non-blocking reap pass.
    pub fn submit<M: C2cMethodSpec>(
        &mut self,
        endpoint: &LocalEndpoint<C2c<M>>,
        request: &M::Request,
    ) -> Result<(), Refusal> {
        if M::CALL_MODE != CallMode::Oneway {
            return Err(Refusal::Rejected);
        }
        let mut send_buf = [0u8; IPC_BUF_SIZE];
        let len = encode_framed_request(M::EXPORT_ID, M::SCHEMA_DIGEST8, 0, request, &mut send_buf)
            .map_err(|err| match err {
                C2cHeaderError::PayloadOutOfBounds | C2cHeaderError::EncodeFailed => {
                    Refusal::TooLarge
                }
                _ => Refusal::Rejected,
            })?;
        self.window
            .admit_with(|| endpoint.submit_raw_bytes(&send_buf[..len]))
    }

    /// Submit a pre-framed `Oneway` message against `(service_id, binding)`.
    pub fn submit_framed(
        &mut self,
        service_id: u16,
        binding: ServiceBinding,
        framed_bytes: &[u8],
    ) -> Result<(), Refusal> {
        self.window
            .admit_with(|| submit_raw_bound(service_id, binding, framed_bytes))
    }

    /// Bounded drain for short-lived CLI processes (`cellbox` / `oneshot`) before exit,
    /// ensuring the provider dequeued and pre-acked every submitted `Oneway` operation.
    pub fn flush_bounded(&mut self, timeout_ticks: u64) -> usize {
        if self.window.reap_settled() == 0 {
            return 0;
        }
        let started = crate::syscall::sys_get_scheduler_ticks().unwrap_or(0);
        loop {
            let remaining_active = self.window.reap_settled();
            if remaining_active == 0 {
                return 0;
            }
            let now = crate::syscall::sys_get_scheduler_ticks().unwrap_or(started);
            let elapsed = now.wrapping_sub(started);
            if elapsed >= timeout_ticks {
                return remaining_active;
            }
            let _ = crate::ipc::wait(1);
        }
    }

    /// Submit one pre-framed `Oneway` call and wait boundedly for its pre-handler ack,
    /// returning the verified [`CallOutcome`] (`ContractRejected` -> `Refusal::Rejected`,
    /// malformed/expired -> `Uncertain`).
    pub fn submit_and_flush_checked(
        service_id: u16,
        binding: ServiceBinding,
        framed_bytes: &[u8],
        timeout_ticks: u64,
    ) -> CallOutcome<()> {
        let pending = match submit_raw_bound(service_id, binding, framed_bytes) {
            Ok(p) => p,
            Err(r) => return CallOutcome::Refused(r),
        };
        let started = crate::syscall::sys_get_scheduler_ticks().unwrap_or(0);
        let mut scratch = [0u8; IPC_BUF_SIZE];
        loop {
            if let Some(outcome) = pending.try_take(&mut scratch) {
                return match outcome {
                    CallOutcome::Reply(bytes) => {
                        match ipc_decode::<C2cWireReply<(), ()>>(bytes) {
                            Ok(C2cWireReply::Ok(())) => CallOutcome::Reply(()),
                            Ok(C2cWireReply::ContractRejected(ContractRejectReason::Busy)) => {
                                CallOutcome::Refused(Refusal::Busy)
                            }
                            Ok(C2cWireReply::ContractRejected(_)) => {
                                CallOutcome::Refused(Refusal::Rejected)
                            }
                            Ok(C2cWireReply::AppError(())) | Err(_) => {
                                CallOutcome::Uncertain(Uncertainty::Malformed)
                            }
                        }
                    }
                    CallOutcome::Refused(r) => CallOutcome::Refused(r),
                    CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
                };
            }
            let now = crate::syscall::sys_get_scheduler_ticks().unwrap_or(started);
            if now.wrapping_sub(started) >= timeout_ticks {
                let _ = pending.cancel();
                return CallOutcome::Uncertain(Uncertainty::Expired);
            }
            let _ = crate::ipc::wait(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::caller_identity::{CALLER_FLAG_NET_L2, CALLER_FLAG_VFS_MUTATE};
    use alloc::string::String;
    use alloc::vec::Vec;
    use wire::c2c_diag::{
        self, DiagError, Echo, EchoIn, EchoMeta, EchoOut, HostOnlyProbe, HostOnlyProbeIn,
        HostOnlyProbeOut, Ping, PingIn, PingOut,
    };
    use wire::c2c_schema::{C2C_ATTESTED_WINDOW_LEN, FLAG_GUEST_PROXIED};

    const VMM_TID: usize = 77;
    const OTHER_TID: usize = 88;

    fn sample_caller(tid: usize, flags: u32) -> CallerIdentity {
        CallerIdentity {
            flags,
            cell_id: 14,
            generation: 3,
            sender_tid: tid as u64,
        }
    }

    #[test]
    fn incoming_without_operation_is_dropped_without_replying() {
        let inc_none = Incoming::for_test(42, None);
        assert!(!inc_none.has_operation());
        let inc_some = Incoming::for_test(42, Some(9));
        assert!(inc_some.has_operation());

        let disp = ContractServerDispatcher::with_hypervisor_check(&c2c_diag::DESCRIPTOR, |tid| {
            tid == VMM_TID
        });
        let mut window = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &PingIn { nonce: 99 },
            &mut window,
        )
        .expect("encode ping");

        let mut replies: Vec<Vec<u8>> = Vec::new();
        let outcome = disp.dispatch_with_reply(
            OTHER_TID,
            sample_caller(OTHER_TID, 0),
            false, // !has_operation()
            &window,
            |bytes| {
                replies.push(bytes.to_vec());
                Ok(())
            },
            |_call, _out| panic!("handler must never run without operation"),
        );
        assert_eq!(outcome, DispatchOutcome::DroppedNoOperation);
        assert!(replies.is_empty(), "must never post into raw mailbox");
    }

    #[test]
    fn zero_padded_4064b_window_decodes_and_separates_app_error_from_call_outcome() {
        let disp = ContractServerDispatcher::with_hypervisor_check(&c2c_diag::DESCRIPTOR, |tid| {
            tid == VMM_TID
        });
        // Fill window with stale non-zero bytes past payload_len, then zero-pad tail
        let mut window = [0xAAu8; C2C_ATTESTED_WINDOW_LEN];
        let written = encode_framed_request(
            Echo::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &EchoIn {
                message: String::from("varlink"),
                repeat: 999,
            },
            &mut window,
        )
        .expect("encode echo");
        window[written..].fill(0);

        let mut reply_bytes = Vec::new();
        let outcome = disp.dispatch_with_reply(
            OTHER_TID,
            sample_caller(OTHER_TID, CALLER_FLAG_VFS_MUTATE),
            true,
            &window,
            |bytes| {
                reply_bytes = bytes.to_vec();
                Ok(())
            },
            |call, out| {
                handle_unary::<Echo, _>(&call, out, |origin, req| {
                    assert_eq!(origin.effective_flags(), CALLER_FLAG_VFS_MUTATE);
                    if req.repeat > 64 {
                        return Err(DiagError::LimitExceeded {
                            requested: req.repeat,
                            max_allowed: 64,
                        });
                    }
                    Ok(EchoOut {
                        echoed: req.message,
                        meta: EchoMeta {
                            repeats: req.repeat,
                            byte_len: 7,
                        },
                    })
                })
            },
        );
        assert_eq!(
            outcome,
            DispatchOutcome::Handled {
                export_id: Echo::EXPORT_ID,
                oneway: false
            }
        );

        let decoded: C2cWireReply<EchoOut, DiagError> =
            ipc_decode(&reply_bytes).expect("decode wire reply");
        let mapped = map_wire_reply(decoded);
        assert_eq!(
            mapped,
            CallOutcome::Reply(Err(DiagError::LimitExceeded {
                requested: 999,
                max_allowed: 64
            }))
        );
    }

    #[test]
    fn guest_proxied_flag_strips_vmm_privileges_and_rejects_spoof_or_non_exportable() {
        let disp = ContractServerDispatcher::with_hypervisor_check(&c2c_diag::DESCRIPTOR, |tid| {
            tid == VMM_TID
        });
        let vmm_caller = sample_caller(VMM_TID, CALLER_FLAG_VFS_MUTATE | CALLER_FLAG_NET_L2);

        // 1) Spoofed FLAG_GUEST_PROXIED from non-hypervisor TID is rejected before handler
        let mut window = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &PingIn { nonce: 7 },
            &mut window,
        )
        .expect("encode");

        let mut rep = Vec::new();
        let spoof_out = disp.dispatch_with_reply(
            OTHER_TID,
            sample_caller(OTHER_TID, 0),
            true,
            &window,
            |b| {
                rep = b.to_vec();
                Ok(())
            },
            |_c, _o| panic!("spoofed guest proxy must not execute handler"),
        );
        assert_eq!(
            spoof_out,
            DispatchOutcome::Rejected(ContractRejectReason::GuestProxyDenied)
        );
        let wire_rep: C2cWireReply<PingOut, DiagError> = ipc_decode(&rep).unwrap();
        assert_eq!(
            map_wire_reply(wire_rep),
            CallOutcome::Refused(Refusal::Rejected)
        );

        // 2) Live hypervisor calling guest_exportable == false is rejected before handler
        let mut host_only_win = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            HostOnlyProbe::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            FLAG_GUEST_PROXIED,
            &HostOnlyProbeIn { probe_tag: 1 },
            &mut host_only_win,
        )
        .expect("encode host-only");
        let denied_out = disp.dispatch_with_reply(
            VMM_TID,
            vmm_caller,
            true,
            &host_only_win,
            |_| Ok(()),
            |_c, _o| -> Result<usize, ContractRejectReason> {
                panic!("non-exportable method must not run for guest");
            },
        );
        assert_eq!(
            denied_out,
            DispatchOutcome::Rejected(ContractRejectReason::GuestProxyDenied)
        );

        // 3) Live hypervisor calling guest_exportable == true succeeds with stripped flags (0)
        let mut ok_rep = Vec::new();
        let ok_out = disp.dispatch_with_reply(
            VMM_TID,
            vmm_caller,
            true,
            &window,
            |b| {
                ok_rep = b.to_vec();
                Ok(())
            },
            |call, out| {
                assert_eq!(
                    call.caller.flags, 0,
                    "H-1: VerifiedCall.caller.flags MUST be stripped for FLAG_GUEST_PROXIED"
                );
                assert_ne!(
                    call.principal(),
                    CallPrincipal::Native(Owner::of(&vmm_caller)),
                    "H-1: guest principal MUST NOT alias native hypervisor Owner"
                );
                handle_unary::<Ping, _>(&call, out, |origin, req| {
                    assert_eq!(
                        origin,
                        CallerOrigin::GuestBridge {
                            proxy_tid: VMM_TID as u32
                        }
                    );
                    assert_eq!(
                        origin.effective_flags(),
                        0,
                        "all VMM privilege flags must be stripped"
                    );
                    let _ = HostOnlyProbeOut {
                        caller_cell_id: 0,
                        caller_flags: 0,
                    };
                    Ok(PingOut {
                        nonce: req.nonce,
                        service_id: c2c_diag::SERVICE_ID,
                        guest_proxied: origin.is_guest_bridge(),
                    })
                })
            },
        );
        assert_eq!(
            ok_out,
            DispatchOutcome::Handled {
                export_id: Ping::EXPORT_ID,
                oneway: false
            }
        );
        let ok_decoded: C2cWireReply<PingOut, DiagError> = ipc_decode(&ok_rep).unwrap();
        assert_eq!(
            map_wire_reply(ok_decoded),
            CallOutcome::Reply(Ok(PingOut {
                nonce: 7,
                service_id: 0x01C2,
                guest_proxied: true,
            }))
        );
    }

    #[test]
    fn mismatched_schema_digest8_is_rejected_before_handler() {
        let disp = ContractServerDispatcher::new(&c2c_diag::DESCRIPTOR);
        let mut window = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            Ping::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8 ^ 0xFFFF,
            0,
            &PingIn { nonce: 1 },
            &mut window,
        )
        .expect("encode");

        let outcome = disp.dispatch_with_reply(
            OTHER_TID,
            sample_caller(OTHER_TID, 0),
            true,
            &window,
            |_| Ok(()),
            |_c, _o| panic!("mismatched schema must not run handler"),
        );
        assert_eq!(
            outcome,
            DispatchOutcome::Rejected(ContractRejectReason::SchemaMismatch)
        );
    }

    struct MockOnewaySlot {
        settled: bool,
    }

    impl OnewaySlot for MockOnewaySlot {
        fn is_settled(&mut self) -> bool {
            self.settled
        }
    }

    #[test]
    fn oneway_window_enforces_8_slot_cap_and_dispatcher_acks_before_handler() {
        let mut win = OnewayWindow::<MockOnewaySlot>::new();
        for _ in 0..MAX_ONEWAY_INFLIGHT {
            assert_eq!(
                win.admit_with(|| Ok(MockOnewaySlot { settled: false })),
                Ok(())
            );
        }
        assert_eq!(win.inflight_count(), 8);
        // 9th unsettled submission fails loud with Refusal::Busy (never drops silently!)
        assert_eq!(
            win.admit_with(|| Ok(MockOnewaySlot { settled: false })),
            Err(Refusal::Busy)
        );
        // Once one slot settles its pre-handler ack, admission reopens
        win.slots[3].as_mut().unwrap().settled = true;
        assert_eq!(
            win.admit_with(|| Ok(MockOnewaySlot { settled: false })),
            Ok(())
        );

        // Verify ContractServerDispatcher sends the ack BEFORE running the handler body
        let disp = ContractServerDispatcher::new(&c2c_diag::DESCRIPTOR);
        let mut window = [0u8; C2C_ATTESTED_WINDOW_LEN];
        encode_framed_request(
            c2c_diag::Notify::EXPORT_ID,
            c2c_diag::SCHEMA_DIGEST8,
            0,
            &c2c_diag::NotifyIn {
                tag: String::from("boot"),
                code: 1,
            },
            &mut window,
        )
        .expect("encode notify");

        let mut events: Vec<&'static str> = Vec::new();
        let events_cell = core::cell::RefCell::new(&mut events);
        let out = disp.dispatch_with_reply(
            OTHER_TID,
            sample_caller(OTHER_TID, 0),
            true,
            &window,
            |_ack| {
                events_cell.borrow_mut().push("pre_handler_ack");
                Ok(())
            },
            |_call, _buf| {
                events_cell.borrow_mut().push("handler_ran");
                Ok(0)
            },
        );
        assert_eq!(
            out,
            DispatchOutcome::Handled {
                export_id: c2c_diag::Notify::EXPORT_ID,
                oneway: true
            }
        );
        drop(events_cell);
        assert_eq!(events, alloc::vec!["pre_handler_ack", "handler_ran"]);
    }
}
