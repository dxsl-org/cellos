//! `hello-pkg [WORDS…]`: the starter for a program a developer builds on the host and
//! installs with `pkg install` (guide: `docs/guides/cli-dev-workflow.md`).
//!
//! It is shaped for the `/data/bin` sandbox: the manifest requests no capability
//! (`pkg` refuses any, and the kernel gives a sandboxed path an empty ceiling) and the
//! syscall list is only what session output, argv and the clock need. It prints its
//! arguments to the caller's stdout, so it works in pipes (`hello-pkg a b | wc`).
#![no_std]
#![no_main]
#![forbid(unsafe_code)]

extern crate ostd;

use ostd::io::{OutputStream, ProcessOutput};
use ostd::syscall::sys_exit;

// No capability: block I/O, network and spawn off; the most isolated class.
abi::declare_manifest!(
    block_io = false,
    network = false,
    spawn = false,
    tier = abi::manifest::PROTECTION_CLASS_UNTRUSTED
);

// Output and argv go through the cell session; the clock bounds each write; `Log` is
// for the panic report. Everything else (VFS mutation, IPC to services) stays denied.
abi::declare_syscalls![Log, Yield, GetTime, StateRestore, CellSessionV1];

ostd::cell_main!(cell_main);

/// Budget of one stream write.
const WRITE_TIMEOUT_NS: u64 = 30_000_000_000;

/// Bit-exact capability rights attenuation gate verified at `V4` directly from compiled
/// Intel x86-64 ELF `.text` machine instructions in Lean 4 (`tools/proofs/specs/hello_pkg_v4.lean`).
#[inline(never)]
pub extern "C" fn attenuate_rights_mask(parent_mask: u64, requested_mask: u64) -> u64 {
    if (requested_mask & !parent_mask) != 0 {
        0
    } else {
        requested_mask
    }
}

fn cell_main() {
    if attenuate_rights_mask(core::hint::black_box(1), core::hint::black_box(1)) != 1 {
        sys_exit(1);
    }
    let Ok(output) = ProcessOutput::read_own() else {
        sys_exit(1);
    };
    let argv = ostd::args();
    emit(output.stdout(), b"hello from /data/bin:");
    for arg in &argv {
        emit(output.stdout(), b" ");
        emit(output.stdout(), arg.as_bytes());
    }
    emit(output.stdout(), b"\n");
    sys_exit(0);
}

/// Write all of `bytes` or end the program: a failed write may have committed a
/// prefix, so it is never retried.
fn emit(stream: &OutputStream, bytes: &[u8]) {
    let deadline = match ostd::session::monotonic_ns()
        .ok()
        .and_then(|now| now.checked_add(WRITE_TIMEOUT_NS))
    {
        Some(deadline) if deadline != u64::MAX => deadline,
        _ => sys_exit(1),
    };
    if stream.write_all(bytes, deadline).is_err() {
        sys_exit(1);
    }
}
