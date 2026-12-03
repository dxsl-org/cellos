#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

//! Net Service Cell.
//!
//! Drives a smoltcp TCP/IPv4 stack backed by the registered NIC Driver Cell.
//! Provides BSD-style socket IPC for consumer cells via typed postcard messages
//! (`wire::ipc::NetRequest`/`NetResponse`).  Legacy TLS raw opcodes (0x30–0x32)
//! from `ostd::tls` are handled by the raw fallback in `handlers`.

#[cfg(all(
    feature = "verified-tls",
    any(
        feature = "tls-insecure",
        feature = "raw-relay",
        feature = "k1-fallback"
    )
))]
compile_error!("service-net: verified TLS excludes insecure, raw relay, and K1 fallback paths");

#[cfg(all(
    feature = "verified-tls",
    not(any(feature = "tls-roots-embedded", feature = "qemu-dev-https"))
))]
compile_error!("service-net: verified TLS requires a verifying TLS flavor");

#[cfg(all(feature = "qemu-dev-https", not(target_arch = "x86_64")))]
compile_error!("QEMU DEV HTTPS is qualified only for the x86_64 test image");

extern crate alloc;

// 290 capped sockets, each with 4 KiB RX and 4 KiB TX, need >2.3 MiB
// before TLS, network frames and bookkeeping. Keep a fixed, bounded arena.
#[cfg(target_os = "none")]
ostd::declare_custom_heap!(8 * 1024 * 1024);

// Declares network capability; the kernel grants NetworkCap at spawn.
abi::declare_manifest!(block_io = false, network = true, spawn = false);

// Narrow syscall allowlist -- kernel enforces this at dispatch (Phase 27).
abi::declare_syscalls![
    Send,
    SendGather,
    Recv,
    TryRecv,
    RecvTimeout,
    Log,
    Heartbeat,
    LookupServiceBound,
    GetTime,
    StateStash,
    StateRestore,
    GetRandom,
    WaitCompletion,
    WatchCellOwner,
    CancelCellOwnerWatch,
    // Batched L2 traffic: guest receives are written into the hypervisor's
    // Grant (the kernel resolves only a Grant shared to this Cell), and the
    // NIC driver's `OP_RX_BATCH` fills a Grant this Cell owns and shares.
    GrantSlice,
    GrantAlloc,
    GrantShare,
];

mod arp;
#[path = "bridge-ports.rs"]
mod bridge_ports;
mod dhcp;
mod dns;
mod handlers;
#[cfg(feature = "ipc-wake-oracle")]
#[path = "idle-ipc-wake-oracle.rs"]
mod idle_ipc_wake_oracle;
mod interface;
mod link_local;
mod rights;
#[path = "service-runtime.rs"]
mod service_runtime;
mod socket_state;
mod socket_table;
#[path = "stack-entropy.rs"]
mod stack_entropy;
mod tls;
mod tls_handler;
mod tls_wire;
#[cfg(target_os = "none")]
#[no_mangle]
pub fn main() {
    init_custom_heap();
    service_runtime::run();
}
