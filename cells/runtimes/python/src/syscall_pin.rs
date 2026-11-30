//! The syscalls `python` may make, pinned. A change to `declare_syscalls!` in
//! `main.rs` fails this test until the list below is changed to match, so a
//! new syscall for an `UNTRUSTED` cell is always a reviewed, two-place edit.

use abi::syscall::{ViSyscall, VFS_MUTATE_DECLARATION_MASK};

/// PAL (TLS, futex, time, yield, entropy), argv, session streams and context,
/// VFS service calls. No grants: a Tier 2 cell cannot share one with the VFS.
const PINNED: [ViSyscall; 15] = [
    ViSyscall::Log,
    ViSyscall::Yield,
    ViSyscall::GetTime,
    ViSyscall::GetRandom,
    ViSyscall::SetTlsBase,
    ViSyscall::FutexWait,
    ViSyscall::FutexWake,
    ViSyscall::GetCpuCount,
    ViSyscall::StateRestore,
    ViSyscall::CellSessionV1,
    ViSyscall::LookupServiceBound,
    ViSyscall::IpcSubmit,
    ViSyscall::IpcTake,
    ViSyscall::IpcWait,
    ViSyscall::IpcCancel,
];

#[test]
fn the_syscall_list_is_pinned() {
    let pinned = PINNED
        .iter()
        .filter_map(|syscall| syscall.allowlist_bit())
        .fold(VFS_MUTATE_DECLARATION_MASK, |mask, bit| mask | 1u64 << bit);
    assert_eq!(crate::VICELL_SYSCALLS, pinned);
}
