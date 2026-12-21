//! SSH-2.0 server daemon for Cellos.
//!
//! Listens on TCP port 22 and serves one connection at a time:
//! curve25519-sha256 key exchange with a fresh per-connection scalar, the
//! persisted Ed25519 host key (`host_key`), chacha20-poly1305, and `publickey`
//! (`ssh-ed25519`) login against `/srv/sshd/authorized_keys` (`auth`).
//! A connection that has not logged in within [`LOGIN_GRACE_MS`] is dropped so
//! one idle peer cannot hold the single slot.
//!
//! A logged-in session channel hosts the real shell (`remote`): `/bin/cellbox sh` for
//! `shell`, `sh -c LINE` for `exec`, attached as an Ssh-kind terminal frontend. The
//! launch edge exists only in a kernel built with `dev-sshd-shell`.
//!
//! With the dev feature `dev-sshd-sftp` (never in a canonical or release image) the
//! channel can instead run the `sftp` subsystem (`sftp`), so OpenSSH `sftp`/`scp` copy
//! files in and out through the VFS with sshd's identity; sshd's own store is never
//! served.

#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![forbid(unsafe_code)]

extern crate alloc;

mod auth;
mod authorized_keys;
mod base64;
mod cipher;
mod connection;
mod control;
mod handshake;
mod host_key;
mod kex;
mod session;
// The SFTP v3 server: host-tested always, linked only with the dev feature.
#[cfg(any(test, feature = "dev-sshd-sftp"))]
mod sftp;
mod ssh_packet;

// GetRandom: per-connection KEX secrets and the first host key.
// VfsMutate: creating /srv/sshd and the host key seed on first start.
// The rest is what `terminal_sdk::FrontendHost` needs to host the shell (frontend
// register/bind/query/submit/drain, governed launch through SpawnFromPath, timing).
#[cfg(not(feature = "dev-sshd-sftp"))]
abi::declare_syscalls![
    Send,
    SendGather,
    Recv,
    TryRecv,
    RecvTimeout,
    Log,
    Yield,
    Heartbeat,
    LookupServiceBound,
    GetTime,
    SetTimer,
    GetRandom,
    VfsMutate,
    StateRestore,
    CellSessionV1,
    SpawnFromPath
];
// Dev only: SFTP writes inside a file (`WriteHandleGrant`) move the bytes through a
// Grant shared read-only with the VFS for one request (`VfsClient::write_handle`).
#[cfg(feature = "dev-sshd-sftp")]
abi::declare_syscalls![
    Send,
    SendGather,
    Recv,
    TryRecv,
    RecvTimeout,
    Log,
    Yield,
    Heartbeat,
    LookupServiceBound,
    GetTime,
    SetTimer,
    GetRandom,
    VfsMutate,
    StateRestore,
    CellSessionV1,
    SpawnFromPath,
    GrantAlloc,
    GrantShare,
    GrantSlice,
    GrantFree
];

#[cfg(target_os = "none")]
ostd::declare_custom_heap!(6 * 1024 * 1024);

/// Time from accept to `USERAUTH_SUCCESS` before the connection is dropped.
pub const LOGIN_GRACE_MS: u64 = 60_000;

/// Serial log line. Host unit tests have no kernel to log to.
pub fn log(msg: &str) {
    #[cfg(target_os = "none")]
    ostd::io::println(msg);
    #[cfg(not(target_os = "none"))]
    let _ = msg;
}

pub fn log2(prefix: &str, msg: &str) {
    #[cfg(target_os = "none")]
    {
        ostd::io::print(prefix);
        ostd::io::println(msg);
    }
    #[cfg(not(target_os = "none"))]
    let _ = (prefix, msg);
}

#[cfg(target_os = "none")]
ostd::cell_main!(cell_main);

#[cfg(target_os = "none")]
fn cell_main() {
    init_custom_heap();
    let args = ostd::args();
    let cmd = control::Command::parse(&args);
    if cmd != control::Command::Daemon {
        if cmd.needs_vfs() {
            for _ in 0..500 {
                if ostd::service::provider_tid(abi::syscall::service::VFS).is_some() {
                    break;
                }
                ostd::syscall::sys_yield();
            }
        }
        let code = control::run_cli(cmd);
        ostd::syscall::sys_exit(code);
    }

    log("[sshd] Cellos SSH-2.0 daemon starting...");

    while ostd::service::provider_tid(abi::syscall::service::VFS).is_none() {
        ostd::syscall::sys_yield();
    }
    if let Err(why) = control::require_enabled_vfs() {
        control::emit_daemon_error(why);
        ostd::syscall::sys_exit(1);
    }
    let host_key = match host_key::load_or_create(kex::kernel_entropy) {
        Ok(keypair) => keypair,
        Err(why) => {
            control::emit_daemon_error(why);
            ostd::syscall::sys_exit(1);
        }
    };
    log2(
        "[sshd] host key ssh-ed25519 ",
        &host_key::fingerprint(&host_key),
    );
    reactor::run(host_key);
}

#[cfg(target_os = "none")]
mod reactor;
#[cfg(target_os = "none")]
mod remote;
#[cfg(all(target_os = "none", feature = "dev-sshd-sftp"))]
mod sftp_vfs;

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(test)]
mod syscall_pin;
