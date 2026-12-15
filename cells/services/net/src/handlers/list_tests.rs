use super::*;
use smoltcp::iface::{Config, Interface, SocketHandle};
use smoltcp::phy::{Loopback, Medium};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr};

const A: SocketOwner = SocketOwner {
    cell_id: 10,
    generation: 1,
};
const B: SocketOwner = SocketOwner {
    cell_id: 20,
    generation: 1,
};

fn tcp_socket() -> tcp::Socket<'static> {
    tcp::Socket::new(
        tcp::SocketBuffer::new(alloc::vec![0u8; 128]),
        tcp::SocketBuffer::new(alloc::vec![0u8; 128]),
    )
}

fn iface() -> Interface {
    let mut device = Loopback::new(Medium::Ethernet);
    let mut iface = Interface::new(
        Config::new(HardwareAddress::Ethernet(EthernetAddress([
            0x02, 0, 0, 0, 0, 1,
        ]))),
        &mut device,
        Instant::from_millis(0),
    );
    iface.update_ip_addrs(|addresses| {
        addresses
            .push(IpCidr::new(IpAddress::v4(10, 0, 2, 15), 24))
            .expect("address");
    });
    iface
}

/// A's listener on 22, A's and B's outbound connections, B's UDP socket.
fn table(sockets: &mut SocketSet<'static>) -> (SocketTable, [u64; 5]) {
    let mut iface = iface();
    let mut table = SocketTable::new();
    let listener = sockets.add(tcp_socket());
    sockets
        .get_mut::<tcp::Socket>(listener)
        .listen(22)
        .expect("listen");
    let listener = table.insert(listener, A).expect("cap");
    table.set_listen_port(listener, 22);
    let mut connect = |sockets: &mut SocketSet<'static>, port: u16| -> SocketHandle {
        let handle = sockets.add(tcp_socket());
        sockets
            .get_mut::<tcp::Socket>(handle)
            .connect(
                iface.context(),
                IpEndpoint::new(IpAddress::v4(10, 0, 2, 2), 80),
                port,
            )
            .expect("connect");
        handle
    };
    let a_out = connect(sockets, 49152);
    let a_out = table.insert(a_out, A).expect("cap");
    let b_out = connect(sockets, 49153);
    let b_out = table.insert(b_out, B).expect("cap");
    let b_listener = sockets.add(tcp_socket());
    sockets
        .get_mut::<tcp::Socket>(b_listener)
        .listen(8080)
        .expect("listen");
    let b_listener = table.insert(b_listener, B).expect("cap");
    table.set_listen_port(b_listener, 8080);
    let udp = sockets.add(udp::Socket::new(
        udp::PacketBuffer::new(
            alloc::vec![udp::PacketMetadata::EMPTY; 1],
            alloc::vec![0u8; 64],
        ),
        udp::PacketBuffer::new(
            alloc::vec![udp::PacketMetadata::EMPTY; 1],
            alloc::vec![0u8; 64],
        ),
    ));
    sockets
        .get_mut::<udp::Socket>(udp)
        .bind(5353)
        .expect("bind");
    let udp = table.insert(udp, B).expect("cap");
    table.mark_udp(udp);
    (table, [listener, a_out, b_out, b_listener, udp])
}

fn listed(page: &[u8]) -> (u32, Vec<Record>) {
    let (next, records) = net_list::decode_page(page).expect("page");
    (next, records.collect())
}

#[test]
fn a_caller_sees_its_own_sockets_and_every_listener() {
    let mut sockets = SocketSet::new(Vec::new());
    let (table, _) = table(&mut sockets);
    let (next, records) = listed(&page(0, A, &sockets, &table, false));
    assert_eq!(next, 0, "one short page ends the listing");
    let shown: Vec<(u8, u16, u8, u64)> = records
        .iter()
        .map(|r| (r.state, r.local_port, r.flags, r.owner_cell))
        .collect();
    // Own listener and connection (flagged), B's listener; not B's connection or UDP.
    // Every row names its owning Cell, B's listener included.
    assert_eq!(
        shown,
        [
            (0x0A, 22, net_list::FLAG_OWN, A.cell_id),
            (0x01, 49152, net_list::FLAG_OWN, A.cell_id),
            (0x0A, 8080, 0, B.cell_id)
        ]
    );
    assert_eq!(records[1].remote_addr, [10, 0, 2, 2]);
    assert_eq!(records[1].remote_port, 80);
    assert_eq!(records[1].local_addr, [10, 0, 2, 15]);
}

#[test]
fn dev_builds_list_every_cells_sockets() {
    let mut sockets = SocketSet::new(Vec::new());
    let (table, _) = table(&mut sockets);
    let (_, records) = listed(&page(0, A, &sockets, &table, true));
    assert_eq!(records.len(), 5);
    let udp = records.last().expect("udp");
    assert_eq!(
        (
            udp.proto,
            udp.state,
            udp.local_port,
            udp.flags,
            udp.owner_cell
        ),
        (net_list::PROTO_UDP, net_list::STATE_UDP, 5353, 0, B.cell_id)
    );
    let (_, b_view) = listed(&page(0, B, &sockets, &table, false));
    assert_eq!(b_view.len(), 4, "B: A's listener and its own three");
}

#[test]
fn pages_resume_after_the_last_cap_listed() {
    let mut sockets = SocketSet::new(Vec::new());
    let (table, caps) = table(&mut sockets);
    let (_, rest) = listed(&page(caps[1] as u32, A, &sockets, &table, true));
    assert_eq!(rest.len(), 3, "only caps above the cursor");
    let (next, none) = listed(&page(caps[4] as u32, A, &sockets, &table, true));
    assert_eq!((next, none.len()), (0, 0));
}

#[test]
fn a_full_page_names_the_cursor_of_the_next() {
    let mut sockets = SocketSet::new(Vec::new());
    let mut table = SocketTable::new();
    let mut caps = Vec::new();
    for _ in 0..PAGE_RECORDS + 3 {
        let handle = sockets.add(tcp_socket());
        caps.push(table.insert(handle, A).expect("cap"));
    }
    let (next, first) = listed(&page(0, A, &sockets, &table, false));
    assert_eq!(first.len(), PAGE_RECORDS);
    assert_eq!(u64::from(next), caps[PAGE_RECORDS - 1]);
    let (next, second) = listed(&page(next, A, &sockets, &table, false));
    assert_eq!((next, second.len()), (0, 3));
}
