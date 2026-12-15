//! CapId-keyed socket handle table for the net service cell.
//!
//! Maps kernel-issued `CapId`s (u64) to smoltcp `SocketHandle`s so that
//! any consumer cell can reference an open socket across IPC calls without
//! exposing smoltcp-internal handles.

extern crate alloc;

use crate::socket_state::SocketState;
use alloc::collections::{BTreeMap, BTreeSet};
use core::ops::Bound;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use types::ViError;

/// 256 slow HTTP connections, one simultaneous fast probe and the listener;
/// leave 32 slots for unrelated TCP/UDP/TLS consumers.
pub const HTTP_OWNER_BUDGET: usize = 258;
pub const OTHER_OWNER_RESERVE: usize = 32;
pub const MAX_SOCKETS: usize = HTTP_OWNER_BUDGET + OTHER_OWNER_RESERVE;

/// Management sockets (DHCP, DNS and the optional QEMU host clock) are driven
/// directly without consumer capabilities and cannot consume client quota.
pub const SOCKET_SET_STORAGE: usize = MAX_SOCKETS + 2 + cfg!(feature = "qemu-dev-https") as usize;

/// Attested owner of a socket capability: bound to CellId and cell generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SocketOwner {
    pub cell_id: u64,
    pub generation: u64,
}

/// Maps a `CapId` to a smoltcp `SocketHandle` and connection state.
#[derive(Default)]
pub struct SocketTable {
    entries: BTreeMap<u64, SocketHandle>,
    states: BTreeMap<u64, SocketState>,
    owners: BTreeMap<u64, SocketOwner>,
    /// Bound listen port per cap — needed so ACCEPT can renew the listener on
    /// the same port after the original socket transitions to Established.
    listen_ports: BTreeMap<u64, u16>,
    /// Tracks which caps hold UDP sockets so TCP-only opcodes can reject them
    /// before calling `sockets.get_mut::<tcp::Socket>()`, which panics on a
    /// wrong-type handle.
    udp_caps: BTreeSet<u64>,
    graceful_closes: BTreeMap<u64, u64>,
    /// Caps whose socket was aborted on owner death and whose RST has not left
    /// yet, with the tick after which the socket is dropped silently anyway.
    aborts: BTreeMap<u64, u64>,
    next_cap: u64,
}

impl SocketTable {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            states: BTreeMap::new(),
            owners: BTreeMap::new(),
            listen_ports: BTreeMap::new(),
            udp_caps: BTreeSet::new(),
            graceful_closes: BTreeMap::new(),
            aborts: BTreeMap::new(),
            next_cap: 1,
        }
    }

    /// One owner cannot consume the capacity reserved for other services.
    /// A refused insertion never allocates a cap or mutates the socket table.
    pub fn can_insert(&self, owner: SocketOwner) -> bool {
        self.entries.len() < MAX_SOCKETS
            && self.next_cap <= u32::MAX as u64
            && self
                .owners
                .values()
                .filter(|candidate| **candidate == owner)
                .count()
                < HTTP_OWNER_BUDGET
    }

    /// Allocate a new `CapId` and associate it with `handle` and attested `owner`.
    ///
    /// # Errors
    /// Returns `ViError::OutOfMemory` if `MAX_SOCKETS` is already reached.
    pub fn insert(&mut self, handle: SocketHandle, owner: SocketOwner) -> Result<u64, ViError> {
        if !self.can_insert(owner) {
            return Err(ViError::OutOfMemory);
        }
        let cap = self.next_cap;
        self.next_cap += 1;
        self.entries.insert(cap, handle);
        self.states.insert(cap, SocketState::Created);
        self.owners.insert(cap, owner);
        Ok(cap)
    }

    /// Allocate a new `CapId` for `handle` with an explicit initial state and attested owner.
    ///
    /// Unlike `insert` (which defaults to `Created`), this sets `state` directly.
    /// Only call from ACCEPT — the handle is already Established and must be
    /// surfaced as `Connected` to the consumer.
    ///
    /// # Errors
    /// Returns `ViError::OutOfMemory` if `MAX_SOCKETS` is already reached.
    pub fn insert_with_state(
        &mut self,
        handle: SocketHandle,
        state: SocketState,
        owner: SocketOwner,
    ) -> Result<u64, ViError> {
        if !self.can_insert(owner) {
            return Err(ViError::OutOfMemory);
        }
        let cap = self.next_cap;
        self.next_cap += 1;
        self.entries.insert(cap, handle);
        self.states.insert(cap, state);
        self.owners.insert(cap, owner);
        Ok(cap)
    }

    /// Check whether `caller` is the recorded owner of `cap`.
    pub fn is_owner(&self, cap: u64, caller: SocketOwner) -> bool {
        self.owners.get(&cap).copied() == Some(caller)
    }

    /// Look up the smoltcp `SocketHandle` for a given `CapId`, checking caller ownership.
    pub fn get(&self, cap: u64, caller: SocketOwner) -> Option<SocketHandle> {
        if self.is_owner(cap, caller) {
            self.entries.get(&cap).copied()
        } else {
            None
        }
    }

    /// Internal lifecycle inspection for a cap already in the close ledger.
    pub fn get_unchecked(&self, cap: u64) -> Option<SocketHandle> {
        self.entries.get(&cap).copied()
    }

    /// Read the connection state for `cap`, checking caller ownership.
    pub fn get_state(&self, cap: u64, caller: SocketOwner) -> Option<SocketState> {
        if self.is_owner(cap, caller) {
            self.states.get(&cap).copied()
        } else {
            None
        }
    }

    /// Update the connection state for `cap`.
    pub fn set_state(&mut self, cap: u64, state: SocketState) {
        if self.entries.contains_key(&cap) {
            self.states.insert(cap, state);
        }
    }

    /// Record the port a listening socket is bound to, so ACCEPT can renew it.
    pub fn set_listen_port(&mut self, cap: u64, port: u16) {
        if self.entries.contains_key(&cap) {
            self.listen_ports.insert(cap, port);
        }
    }

    /// Read the bound listen port for `cap`, checking caller ownership.
    pub fn get_listen_port(&self, cap: u64, caller: SocketOwner) -> Option<u16> {
        if self.is_owner(cap, caller) {
            self.listen_ports.get(&cap).copied()
        } else {
            None
        }
    }

    /// Whether a TCP listener on `port` belongs to an owner other than `caller`.
    /// smoltcp hands an inbound SYN to the first listener on the port, so a second
    /// owner's listener would take the first owner's connections (07 S-8).
    pub fn tcp_port_held_by_other(&self, port: u16, caller: SocketOwner) -> bool {
        self.listen_ports
            .iter()
            .any(|(cap, &bound)| bound == port && self.owners.get(cap) != Some(&caller))
    }

    /// Whether a UDP socket bound to `port` is anything but one of `caller`'s caps.
    /// Sockets outside the table (DHCP, DNS) count as foreign: binding their port
    /// would divert their datagrams.
    pub fn udp_port_held_by_other(
        &self,
        sockets: &smoltcp::iface::SocketSet<'_>,
        port: u16,
        caller: SocketOwner,
    ) -> bool {
        sockets.iter().any(|(handle, socket)| {
            matches!(socket, smoltcp::socket::Socket::Udp(s) if s.endpoint().port == port)
                && !self.entries.iter().any(|(cap, &owned)| {
                    owned == handle
                        && self.udp_caps.contains(cap)
                        && self.owners.get(cap) == Some(&caller)
                })
        })
    }

    /// Repoint an existing cap at a new smoltcp handle.
    ///
    /// Used by ACCEPT to swap the exhausted listening handle for a fresh one
    /// without changing the cap the consumer holds.
    pub fn update_handle(&mut self, cap: u64, new_handle: SocketHandle) {
        if self.entries.contains_key(&cap) {
            self.entries.insert(cap, new_handle);
        }
    }

    /// Mark a cap as holding a UDP socket.
    ///
    /// TCP-only opcodes (CONNECT, SEND, RECV, etc.) check this to avoid calling
    /// `sockets.get_mut::<tcp::Socket>()`, which panics on a wrong-type handle.
    pub fn mark_udp(&mut self, cap: u64) {
        self.udp_caps.insert(cap);
    }

    /// Returns `true` if `cap` holds a UDP socket owned by `caller`.
    pub fn is_udp(&self, cap: u64, caller: SocketOwner) -> bool {
        self.is_owner(cap, caller) && self.udp_caps.contains(&cap)
    }

    /// Whether `cap` holds a UDP socket, whoever owns it (internal lifecycle code).
    pub fn is_udp_cap(&self, cap: u64) -> bool {
        self.udp_caps.contains(&cap)
    }

    /// Queue FIN once and retain the first drain deadline. A cap whose RST is already
    /// owed stays out of this ledger (a cap is in at most one).
    pub fn begin_graceful_close(&mut self, cap: u64, deadline_ticks: u64) {
        if !self.aborts.contains_key(&cap) {
            self.graceful_closes.entry(cap).or_insert(deadline_ticks);
        }
    }

    /// The graceful deadline passed and the socket was aborted: its RST is owed. Moves
    /// the cap from the graceful ledger to the abort ledger (first abort deadline wins).
    pub fn graceful_to_abort(&mut self, cap: u64, deadline_ticks: u64) {
        self.graceful_closes.remove(&cap);
        self.begin_abort(cap, deadline_ticks);
    }

    pub fn is_graceful_closing(&self, cap: u64) -> bool {
        self.graceful_closes.contains_key(&cap)
    }

    pub fn graceful_closes(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.graceful_closes
            .iter()
            .map(|(&cap, &deadline)| (cap, deadline))
    }

    /// First cap of `owner` (test inspection: owner reclaim no longer restarts a search).
    #[cfg(test)]
    pub fn owned_cap(&self, owner: SocketOwner) -> Option<u64> {
        self.owners
            .iter()
            .find_map(|(&cap, &candidate)| (candidate == owner).then_some(cap))
    }

    /// Owner death: abort every TCP socket of the exact owner generation and
    /// free everything that has nothing to tell the peer.
    ///
    /// * TCP with a connection tuple: `abort()` (one RST on the next poll); the
    ///   cap stays in the abort ledger until [`Self::aborting`] shows it satisfied
    ///   or `deadline_ticks` passes.
    /// * TCP listener / never connected, UDP: removed now (nothing goes on the wire).
    /// * A cap already in the graceful-close ledger keeps its own FIN-and-reap path
    ///   (the owner asked for a flush before it died); a cap already in the abort
    ///   ledger is not aborted twice.
    ///
    /// Returns `(aborted_tcp, released_other)`: RSTs owed, and caps freed now.
    /// A second call for the same owner returns `(0, 0)`.
    pub fn abort_owner(
        &mut self,
        owner: SocketOwner,
        sockets: &mut smoltcp::iface::SocketSet<'_>,
        deadline_ticks: u64,
    ) -> (usize, usize) {
        let (mut aborted, mut released) = (0, 0);
        // Cursor scan: skipped caps stay in the table, so a restart-from-the-top
        // search would never finish. Each step only looks past the previous cap.
        let mut after = Bound::Unbounded;
        while let Some(cap) = self
            .owners
            .range((after, Bound::Unbounded))
            .find_map(|(&cap, &candidate)| (candidate == owner).then_some(cap))
        {
            after = Bound::Excluded(cap);
            if self.is_graceful_closing(cap) || self.is_aborting(cap) {
                continue;
            }
            let Some(handle) = self.entries.get(&cap).copied() else {
                continue;
            };
            // A UDP handle must never reach `get_mut::<tcp::Socket>()` (it panics).
            if !self.is_udp_cap(cap) {
                let socket = sockets.get_mut::<tcp::Socket>(handle);
                socket.abort();
                if socket.remote_endpoint().is_some() {
                    self.begin_abort(cap, deadline_ticks);
                    aborted += 1;
                    continue;
                }
            }
            self.remove_internal(cap);
            sockets.remove(handle);
            released += 1;
        }
        (aborted, released)
    }

    /// Record that `cap`'s RST is owed; the first deadline wins.
    pub fn begin_abort(&mut self, cap: u64, deadline_ticks: u64) {
        self.aborts.entry(cap).or_insert(deadline_ticks);
    }

    pub fn is_aborting(&self, cap: u64) -> bool {
        self.aborts.contains_key(&cap)
    }

    pub fn aborting(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.aborts.iter().map(|(&cap, &deadline)| (cap, deadline))
    }

    /// Remove a socket from the table if requested by its registered owner.
    pub fn remove(&mut self, cap: u64, caller: SocketOwner) -> Option<SocketHandle> {
        if !self.is_owner(cap, caller) {
            return None;
        }
        self.remove_internal(cap)
    }

    /// Remove a socket unconditionally (for internal error cleanup within the net cell).
    pub fn remove_internal(&mut self, cap: u64) -> Option<SocketHandle> {
        self.owners.remove(&cap);
        self.states.remove(&cap);
        self.listen_ports.remove(&cap);
        self.udp_caps.remove(&cap);
        self.graceful_closes.remove(&cap);
        self.aborts.remove(&cap);
        self.entries.remove(&cap)
    }

    #[cfg(test)]
    pub(crate) fn next_cap_for_test(&self) -> u64 {
        self.next_cap
    }

    /// Caps above `after`, in cap order, with what a socket listing shows:
    /// `(cap, handle, owner, listen port, is UDP)`.
    pub fn entries_after(
        &self,
        after: u64,
    ) -> impl Iterator<Item = (u64, SocketHandle, Option<SocketOwner>, Option<u16>, bool)> + '_
    {
        self.entries
            .range((Bound::Excluded(after), Bound::Unbounded))
            .map(|(&cap, &handle)| {
                (
                    cap,
                    handle,
                    self.owners.get(&cap).copied(),
                    self.listen_ports.get(&cap).copied(),
                    self.udp_caps.contains(&cap),
                )
            })
    }
}

#[cfg(test)]
mod tests;
