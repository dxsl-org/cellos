// SPDX-License-Identifier: MPL-2.0
//! Typed local and remote Cell endpoint descriptors.
//!
//! A local endpoint is always bound to a live provider incarnation, and its calls
//! return a [`CallOutcome`]. Remote endpoints carry only authenticated route
//! metadata; Phase 04 deliberately exposes no transmit method while remote
//! dispatch remains disabled.

use abi::service_binding::{ServiceBinding, SERVICE_BINDING_LEN};
use core::marker::PhantomData;
use serde::{Deserialize, Serialize};
use types::c2c::{RelativeDeadline, RetryClass, ServerEpoch};
use wire::cluster::{CellNetId, ClusterId};
use wire::ipc::IPC_BUF_SIZE;

use crate::call_outcome::{self, CallOutcome, Refusal, Uncertainty};
use crate::ipc::{self, Completion, IpcError, IpcOpId, IpcSubmitError, IpcTerminal, PendingCall};

/// Typed request/response contract shared by local and remote endpoints.
pub trait CellMethod {
    /// Serialized request type for this method.
    type Request: Serialize;
    /// Response type, optionally borrowing from the caller's receive buffer.
    type Response<'a>: Deserialize<'a>;

    /// Stable remote service identifier.
    const SERVICE_ID: u16;
    /// Stable exported-method identifier within the service.
    const EXPORT_ID: u16;
    /// Retry safety applied to transport loss or indeterminate completion.
    const RETRY_CLASS: RetryClass;
}

/// Invalid endpoint metadata that cannot identify a routable target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointError {
    InvalidRemoteIdentity,
    /// No live provider binding exists for the method's service.
    NoLiveBinding,
}

/// Observable remote-call outcomes; never collapse these into local IPC errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteCallError {
    NoService,
    Unreachable,
    Timeout,
    Busy,
    Indeterminate,
    AuthFailed,
    ProtocolError,
    NotSupported,
}

/// Direct local endpoint, bound to one provider incarnation. Calls never resolve
/// or contact the net-broker.
pub struct LocalEndpoint<M: CellMethod> {
    binding: ServiceBinding,
    marker: PhantomData<fn() -> M>,
}

impl<M: CellMethod> LocalEndpoint<M> {
    /// Resolve the method's service to its live provider binding and bind to it.
    ///
    /// This asks the kernel which provider incarnation is live for `M::SERVICE_ID`
    /// and refuses when there is none: no binding means the call is refused, never
    /// sent to a tid that may belong to a dead incarnation. The endpoint carries
    /// that identity, so a later exchange against a provider that has since been
    /// replaced is reported as `ProviderReplaced` or `NoBinding`, not as a provider
    /// failure.
    ///
    /// # Errors
    /// - `EndpointError::NoLiveBinding` — nothing is registered for `M::SERVICE_ID`, or
    ///   the provider is paused behind a hot-swap: absent bindings are refusals, not
    ///   retries.
    pub fn bind() -> Result<Self, EndpointError> {
        let mut record = [0u8; SERVICE_BINDING_LEN];
        match crate::syscall::sys_lookup_service_bound(M::SERVICE_ID, &mut record) {
            Some(binding) => Ok(Self {
                binding,
                marker: PhantomData,
            }),
            None => Err(EndpointError::NoLiveBinding),
        }
    }

    /// Return the direct local service TID.
    pub const fn tid(&self) -> usize {
        self.binding.tid as usize
    }

    /// The provider binding this endpoint resolved.
    pub const fn binding(&self) -> ServiceBinding {
        self.binding
    }

    /// Execute one typed request/reply exchange directly with the bound provider.
    ///
    /// The returned reply may borrow from `response_buffer`. Lifecycle failures are
    /// classified against the registry: when the bound provider is no longer the
    /// live one, the outcome is `ProviderReplaced` (the request may have run) or
    /// `NoBinding` (it never ran).
    pub fn call<'a>(
        &self,
        request: &M::Request,
        response_buffer: &'a mut [u8; IPC_BUF_SIZE],
    ) -> CallOutcome<M::Response<'a>> {
        let mut send_buffer = [0u8; IPC_BUF_SIZE];
        match ipc::service_call_typed(self.tid(), request, &mut send_buffer, response_buffer) {
            Ok(response) => CallOutcome::Reply(response),
            Err(error) => classify_against_binding(M::SERVICE_ID, self.binding, error).into(),
        }
    }

    /// Submit one typed non-blocking request (`PendingCall::submit`) without parking.
    ///
    /// Any error returned here occurred before acceptance, so it is always a [`Refusal`].
    pub fn submit(&self, request: &M::Request) -> Result<PendingEndpointCall<M>, Refusal> {
        let mut send_buffer = [0u8; IPC_BUF_SIZE];
        let encoded =
            wire::ipc::encode(request, &mut send_buffer).map_err(|_| Refusal::TooLarge)?;
        let raw = submit_raw_bound(M::SERVICE_ID, self.binding, encoded)?;
        Ok(PendingEndpointCall {
            raw,
            marker: PhantomData,
        })
    }

    /// Execute one pre-framed byte exchange with the bound provider (default 500 ticks = 5 s).
    pub fn call_raw_bytes<'a>(
        &self,
        request_bytes: &[u8],
        response_buffer: &'a mut [u8; IPC_BUF_SIZE],
    ) -> CallOutcome<&'a [u8]> {
        self.call_raw_bytes_bounded(request_bytes, response_buffer, 500)
    }

    /// Execute one pre-framed byte exchange with an explicit tick budget.
    pub fn call_raw_bytes_bounded<'a>(
        &self,
        request_bytes: &[u8],
        response_buffer: &'a mut [u8; IPC_BUF_SIZE],
        timeout_ticks: u64,
    ) -> CallOutcome<&'a [u8]> {
        match ipc::call_bytes(self.tid(), request_bytes, response_buffer, timeout_ticks) {
            Ok(bytes) => CallOutcome::Reply(bytes),
            Err(error) => classify_against_binding(M::SERVICE_ID, self.binding, error).into(),
        }
    }

    /// Submit one pre-framed byte request without blocking.
    pub fn submit_raw_bytes(&self, request_bytes: &[u8]) -> Result<PendingRawCall, Refusal> {
        submit_raw_bound(M::SERVICE_ID, self.binding, request_bytes)
    }
}

/// Classify a failed exchange against the live registry binding for `service_id`.
pub fn classify_against_binding(
    service_id: u16,
    held: ServiceBinding,
    error: IpcError,
) -> call_outcome::Failure {
    if call_outcome::needs_binding_check(error) {
        let mut record = [0u8; SERVICE_BINDING_LEN];
        let live = crate::syscall::sys_lookup_service_bound(service_id, &mut record);
        let stale = crate::service::classify_call_failure(held, live)
            == crate::service::CallFailure::StaleBinding;
        call_outcome::classify(error, stale)
    } else {
        call_outcome::classify(error, false)
    }
}

/// Map a pre-acceptance `PendingCall::submit` failure to a [`Refusal`].
pub fn classify_submit_refusal(
    service_id: u16,
    held: ServiceBinding,
    err: IpcSubmitError,
) -> Refusal {
    match err {
        IpcSubmitError::Busy => Refusal::Busy,
        IpcSubmitError::InvalidRequest => Refusal::Rejected,
        IpcSubmitError::PeerGone => {
            let mut record = [0u8; SERVICE_BINDING_LEN];
            let live = crate::syscall::sys_lookup_service_bound(service_id, &mut record);
            if crate::service::classify_call_failure(held, live)
                == crate::service::CallFailure::StaleBinding
            {
                Refusal::NoBinding
            } else {
                Refusal::Rejected
            }
        }
    }
}

/// Submit a pre-framed non-blocking call against an explicit `(service_id, binding)`.
pub fn submit_raw_bound(
    service_id: u16,
    binding: ServiceBinding,
    request_bytes: &[u8],
) -> Result<PendingRawCall, Refusal> {
    let pending = PendingCall::submit(binding.tid as usize, request_bytes)
        .map_err(|err| classify_submit_refusal(service_id, binding, err))?;
    Ok(PendingRawCall {
        service_id,
        binding,
        pending,
    })
}

/// Non-blocking raw operation bound to a resolved [`ServiceBinding`].
pub struct PendingRawCall {
    service_id: u16,
    binding: ServiceBinding,
    pending: PendingCall,
}

impl PendingRawCall {
    /// Exact kernel operation token.
    pub const fn operation(&self) -> IpcOpId {
        self.pending.operation()
    }

    /// Service ID of the bound provider.
    pub const fn service_id(&self) -> u16 {
        self.service_id
    }

    /// Resolved provider binding used at submission.
    pub const fn binding(&self) -> ServiceBinding {
        self.binding
    }

    /// Poll once without blocking (`0`-wait). Returns `None` while still in flight.
    pub fn try_take<'a>(
        &self,
        response_buffer: &'a mut [u8; IPC_BUF_SIZE],
    ) -> Option<CallOutcome<&'a [u8]>> {
        match self.pending.try_take(response_buffer) {
            Ok(None) => None,
            Ok(Some(Completion {
                terminal: IpcTerminal::Reply,
                len,
            })) => Some(CallOutcome::Reply(&response_buffer[..len])),
            Ok(Some(Completion { terminal, .. })) => {
                let err = match terminal {
                    IpcTerminal::Reply => unreachable!(),
                    IpcTerminal::PeerGone => IpcError::PeerGone,
                    IpcTerminal::PreDispatchTimeout => IpcError::PreDispatchTimeout,
                    IpcTerminal::Indeterminate => IpcError::Indeterminate,
                    IpcTerminal::Cancelled => IpcError::Cancelled,
                };
                Some(classify_against_binding(self.service_id, self.binding, err).into())
            }
            Err(error) => {
                Some(classify_against_binding(self.service_id, self.binding, error).into())
            }
        }
    }

    /// Abandon the operation (`IpcCancel`).
    pub fn cancel(&self) -> Result<(), IpcError> {
        self.pending.cancel()
    }
}

/// Non-blocking typed [`CellMethod`] operation handle returned by [`LocalEndpoint::submit`].
pub struct PendingEndpointCall<M: CellMethod> {
    raw: PendingRawCall,
    marker: PhantomData<fn() -> M>,
}

impl<M: CellMethod> PendingEndpointCall<M> {
    /// Exact kernel operation token.
    pub const fn operation(&self) -> IpcOpId {
        self.raw.operation()
    }

    /// Poll once without blocking (`0`-wait).
    pub fn try_take<'a>(
        &self,
        response_buffer: &'a mut [u8; IPC_BUF_SIZE],
    ) -> Option<CallOutcome<M::Response<'a>>> {
        let outcome = self.raw.try_take(response_buffer)?;
        Some(match outcome {
            CallOutcome::Reply(bytes) => match wire::ipc::decode::<M::Response<'a>>(bytes) {
                Ok(resp) => CallOutcome::Reply(resp),
                Err(_) => CallOutcome::Uncertain(Uncertainty::Malformed),
            },
            CallOutcome::Refused(r) => CallOutcome::Refused(r),
            CallOutcome::Uncertain(u) => CallOutcome::Uncertain(u),
        })
    }

    /// Abandon the operation (`IpcCancel`).
    pub fn cancel(&self) -> Result<(), IpcError> {
        self.raw.cancel()
    }
}

/// Authenticated metadata for one remote exported-server incarnation.
pub struct RemoteEndpoint<M: CellMethod> {
    destination: CellNetId,
    cluster: ClusterId,
    server_epoch: ServerEpoch,
    marker: PhantomData<fn() -> M>,
}

impl<M: CellMethod> RemoteEndpoint<M> {
    /// Construct a remote descriptor learned from authenticated discovery.
    ///
    /// # Errors
    /// Rejects zero node, cluster, service, or export identities.
    pub const fn new(
        destination: CellNetId,
        cluster: ClusterId,
        server_epoch: ServerEpoch,
    ) -> Result<Self, EndpointError> {
        if all_zero(&destination.0) || cluster.0 == 0 || M::SERVICE_ID == 0 || M::EXPORT_ID == 0 {
            return Err(EndpointError::InvalidRemoteIdentity);
        }
        Ok(Self {
            destination,
            cluster,
            server_epoch,
            marker: PhantomData,
        })
    }

    /// Refuse remote transmission while the protected-provider and dispatch
    /// gates remain closed.
    ///
    /// The validated relative deadline is mandatory, but no argument is encoded
    /// or sent. This boundary preserves the final typed return shape without
    /// contacting the net-broker.
    ///
    /// # Errors
    /// Always returns `RemoteCallError::NotSupported` in Phase 04.
    pub fn call<'a>(
        &self,
        _request: &M::Request,
        _relative_deadline: RelativeDeadline,
        _response_buffer: &'a mut [u8; IPC_BUF_SIZE],
    ) -> Result<M::Response<'a>, RemoteCallError> {
        Err(RemoteCallError::NotSupported)
    }

    /// Return the authenticated destination node.
    pub const fn destination(&self) -> CellNetId {
        self.destination
    }

    /// Return the destination cluster used for routing.
    pub const fn cluster(&self) -> ClusterId {
        self.cluster
    }

    /// Return the observed live server incarnation.
    pub const fn server_epoch(&self) -> ServerEpoch {
        self.server_epoch
    }

    /// Return the method's stable service identifier.
    pub const fn service_id(&self) -> u16 {
        M::SERVICE_ID
    }

    /// Return the method's stable export identifier.
    pub const fn export_id(&self) -> u16 {
        M::EXPORT_ID
    }

    /// Return the method's declared retry safety.
    pub const fn retry_class(&self) -> RetryClass {
        M::RETRY_CLASS
    }
}

/// Deliberate locality union. Callers must match before invoking local IPC or
/// constructing a future remote envelope.
pub enum CellEndpoint<M: CellMethod> {
    Local(LocalEndpoint<M>),
    Remote(RemoteEndpoint<M>),
}

const fn all_zero(bytes: &[u8; 32]) -> bool {
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != 0 {
            return false;
        }
        index += 1;
    }
    true
}
