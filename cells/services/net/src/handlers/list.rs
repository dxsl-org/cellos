//! Socket listing (`wire::net_list`) for `netstat`/`ss`.
//!
//! Visibility (owner decision 2026-12-15, choice A): a caller sees its own
//! sockets and every TCP listener, whose port is visible from the network
//! anyway. Another Cell's connections and UDP sockets are shown only by a
//! service built with `dev-netstat-all`, which only the dev sshd image enables.
//! Management sockets (DHCP, DNS) hold no cap and are never listed. A listed
//! socket carries its owner's Cell id (owner request 2026-12-15, `netstat`
//! Cell column), so a listener names the Cell serving the port.

extern crate alloc;

use alloc::vec::Vec;
use smoltcp::iface::SocketSet;
use smoltcp::socket::{tcp, udp};
use smoltcp::wire::{IpAddress, IpEndpoint};
use wire::ipc::NetResponse;
use wire::net_list::{self, Record, PAGE_RECORDS};
use wire::proto::net::NetError;

use super::{send_typed, tcp_state_byte};
use crate::socket_table::{SocketOwner, SocketTable};

/// Whether every Cell's sockets are listed (dev images only).
const SHOW_ALL: bool = cfg!(feature = "dev-netstat-all");

/// Serve `buf` when it is a listing request; `false` for anything else.
pub(super) fn handle_list(
    buf: &[u8],
    sender: usize,
    owner: SocketOwner,
    sockets: &SocketSet<'_>,
    table: &SocketTable,
) -> bool {
    if !net_list::is_list(buf) {
        return false;
    }
    match net_list::decode_request(buf) {
        Some(after) => {
            let page = page(after, owner, sockets, table, SHOW_ALL);
            send_typed(sender, NetResponse::Data(&page));
        }
        None => send_typed(sender, NetResponse::Err(NetError::Failure as u8)),
    }
    true
}

fn v4(addr: IpAddress) -> [u8; 4] {
    let IpAddress::Ipv4(addr) = addr;
    addr.0
}

fn endpoint(endpoint: Option<IpEndpoint>) -> ([u8; 4], u16) {
    endpoint.map_or(([0; 4], 0), |e| (v4(e.addr), e.port))
}

fn clamp(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// One page of the sockets above cap `after` that `caller` may see.
pub(crate) fn page(
    after: u32,
    caller: SocketOwner,
    sockets: &SocketSet<'_>,
    table: &SocketTable,
    show_all: bool,
) -> Vec<u8> {
    let mut records = Vec::new();
    let mut next = 0u32;
    for (cap, handle, owner, listen_port, is_udp) in table.entries_after(u64::from(after)) {
        let Ok(cap32) = u32::try_from(cap) else {
            break;
        };
        let own = owner == Some(caller);
        let record = if is_udp {
            if !own && !show_all {
                continue;
            }
            let socket = sockets.get::<udp::Socket>(handle);
            let bound = socket.endpoint();
            Record {
                proto: net_list::PROTO_UDP,
                state: net_list::STATE_UDP,
                local_addr: bound.addr.map_or([0; 4], v4),
                local_port: bound.port,
                ..Record::default()
            }
        } else {
            let socket = sockets.get::<tcp::Socket>(handle);
            let state = tcp_state_byte(socket.state());
            let listening = socket.state() == tcp::State::Listen;
            if !own && !listening && !show_all {
                continue;
            }
            let (local_addr, local_port) = match socket.local_endpoint() {
                Some(e) => (v4(e.addr), e.port),
                // A listener has no local endpoint until a peer arrives; the
                // table keeps the port it was bound to (any address).
                None => ([0; 4], listen_port.unwrap_or(0)),
            };
            let (remote_addr, remote_port) = endpoint(socket.remote_endpoint());
            Record {
                proto: net_list::PROTO_TCP,
                state,
                local_addr,
                local_port,
                remote_addr,
                remote_port,
                recv_queue: clamp(socket.recv_queue()),
                send_queue: clamp(socket.send_queue()),
                ..Record::default()
            }
        };
        if records.len() == PAGE_RECORDS {
            break;
        }
        records.push(Record {
            flags: if own { net_list::FLAG_OWN } else { 0 },
            // Only for a socket this caller may see; 0 for an ownerless one.
            owner_cell: owner.map_or(0, |o| o.cell_id),
            ..record
        });
        next = cap32;
    }
    // A full page may have more after it; a short one ended the table.
    let next = if records.len() == PAGE_RECORDS {
        next
    } else {
        0
    };
    let mut out = Vec::with_capacity(net_list::HEADER_LEN + records.len() * net_list::RECORD_LEN);
    out.extend_from_slice(&net_list::page_header(next, records.len() as u8));
    for record in &records {
        out.extend_from_slice(&record.encode());
    }
    out
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
