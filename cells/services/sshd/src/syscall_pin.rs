//! The syscalls sshd may make, pinned per build. A change to `declare_syscalls!` in
//! `main.rs` fails this test until the lists below change with it, so a new syscall
//! is always a reviewed, two-place edit. The Grant syscalls exist only in the dev
//! `dev-sshd-sftp` build (SFTP writes inside a file, `VfsClient::write_handle`).

use abi::syscall::{ViSyscall, VFS_MUTATE_DECLARATION_MASK};

/// Every build: TCP/IPC, timing, entropy, its own store, CLI args, the shell host.
const BASE: [ViSyscall; 14] = [
    ViSyscall::Send,
    ViSyscall::SendGather,
    ViSyscall::Recv,
    ViSyscall::TryRecv,
    ViSyscall::RecvTimeout,
    ViSyscall::Log,
    ViSyscall::Yield,
    ViSyscall::Heartbeat,
    ViSyscall::LookupServiceBound,
    ViSyscall::GetTime,
    ViSyscall::SetTimer,
    ViSyscall::GetRandom,
    ViSyscall::StateRestore,
    ViSyscall::SpawnFromPath,
];

/// Dev SFTP only.
const GRANTS: [ViSyscall; 4] = [
    ViSyscall::GrantAlloc,
    ViSyscall::GrantShare,
    ViSyscall::GrantSlice,
    ViSyscall::GrantFree,
];

fn mask(list: &[ViSyscall]) -> u64 {
    list.iter()
        .filter_map(|syscall| syscall.allowlist_bit())
        .fold(VFS_MUTATE_DECLARATION_MASK, |mask, bit| mask | 1u64 << bit)
}

#[test]
fn the_syscall_list_is_pinned_and_grants_are_dev_sftp_only() {
    let base = mask(&BASE);
    let with_grants = base | mask(&GRANTS);
    assert_ne!(base, with_grants, "the Grant syscalls carry allowlist bits");
    let expected = if cfg!(feature = "dev-sshd-sftp") {
        with_grants
    } else {
        base
    };
    assert_eq!(crate::VICELL_SYSCALLS, expected);
}
