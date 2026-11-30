//! `python`: Monty (a Python subset) as a shell command.
//!
//! An `UNTRUSTED` Tier 2 rust-std cell. It runs a script, `-c CODE` or an
//! interactive prompt in the caller's terminal session, reads and writes files
//! only at or below the shell's working directory (by VFS handle; the cell is
//! sealed), and exits with a status: 0 ok, 1 uncaught exception, 2 usage or
//! environment, 130 Ctrl-C, 137 hard memory limit, 141 output stream stalled.
#![cfg_attr(not(test), no_main)]
#![deny(unsafe_code)]

extern crate ostd;

mod args;
mod budget;
mod clock;
mod cwd_fs;
mod fs_calls;
mod fs_errors;
mod oscall;
mod output;
mod policy;
mod repl;
mod run;
#[cfg(test)]
mod syscall_pin;
mod vfs_walk;

use std::sync::OnceLock;

use abi::dir_handles::ViDirHandle;
use monty_types::{ExtFunctionResult, MontyPath, OsFunctionCall};
use ostd::child_context::ChildContext;
use ostd::io::ProcessOutput;
use pycell::{counting_alloc, entropy, limits};

use crate::args::Mode;
use crate::output::Output;

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: counting_alloc::Counting = counting_alloc::Counting;

abi::declare_manifest!(
    block_io = false,
    network = false,
    spawn = false,
    tier = abi::manifest::PROTECTION_CLASS_UNTRUSTED
);

// Pinned by `syscall_pin`: growing this list is a reviewed change.
abi::declare_syscalls![
    Log,
    Yield,
    GetTime,
    GetRandom,
    SetTlsBase,
    FutexWait,
    FutexWake,
    GetCpuCount,
    StateRestore,
    CellSessionV1,
    LookupServiceBound,
    IpcSubmit,
    IpcTake,
    IpcWait,
    IpcCancel,
    VfsMutate
];

ostd::cell_main!(extern "C" cell_main);

/// The session's stderr for the hard-limit reason, which is written from inside
/// the allocator and so cannot go through `Output`.
static STDERR: OnceLock<ProcessOutput> = OnceLock::new();

fn cell_main() {
    limits::arm();
    ostd::syscall::sys_exit(status());
}

fn status() -> usize {
    let argv = ostd::args();
    let context = ChildContext::read_own().ok();
    let Some(mut out) = Output::open(context.is_some()) else {
        ostd::io::println("python: no terminal session; run it from a shell");
        return 2;
    };
    if let Ok(streams) = ProcessOutput::read_own() {
        if STDERR.set(streams).is_ok() {
            counting_alloc::set_reporter(report_hard_limit);
        }
    }
    let invocation = match args::parse(&argv) {
        Ok(invocation) => invocation,
        Err(message) => {
            out.err(&format!("{message}\n{}", args::USAGE));
            return 2;
        }
    };
    if invocation.mode == Mode::Help {
        out.out(args::USAGE);
        return 0;
    }
    if entropy::fill(&mut [0u8; 16], ostd::syscall::sys_get_random).is_err() {
        out.err("python: no entropy source (needs RDRAND or virtio-rng)\n");
        return 2;
    }
    let context = context.expect("checked by Output::open");
    let (Some(grant), Ok(cwd)) = (context.cwd_grant(), core::str::from_utf8(context.cwd())) else {
        out.err("python: the shell granted no working directory\n");
        return 2;
    };
    let mut host = oscall::Host {
        files: fs_calls::Files {
            policy: policy::Policy::new(cwd, invocation.write),
            fs: cwd_fs::CwdFs::new(ViDirHandle(grant.id)),
        },
        clock: clock::Clock::new(ostd::syscall::sys_get_wall_time(), oscall::monotonic_ns()),
        budget: budget::Budget::unlimited(),
    };
    let limits = limits::defaults(invocation.timeout);
    let (name, source) = match invocation.mode {
        Mode::Command(code) => ("<string>".to_owned(), code),
        Mode::Script(path) => match read_script(&mut host, cwd, &path) {
            Ok(source) => (path, source),
            Err(why) => {
                out.err(&format!("python: can't open file '{path}': {why}\n"));
                return 2;
            }
        },
        Mode::Repl => {
            return match terminal_sdk::session::TerminalSession::from_own_context(&context) {
                Ok(session) => repl::interact(session, &mut host, &mut out, limits),
                Err(_) => {
                    out.err("python: the interactive prompt needs a terminal\n");
                    2
                }
            };
        }
        Mode::Help => unreachable!("answered above"),
    };
    match run::run_program(&name, source, &mut host, &mut out, limits) {
        Ok(()) => 0,
        Err(exception) => {
            out.err(&format!("{exception}\n"));
            1
        }
    }
}

/// The script's text, read under the same policy as `open()`.
fn read_script(host: &mut oscall::Host, cwd: &str, path: &str) -> Result<String, String> {
    let absolute = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{}/{path}", cwd.trim_end_matches('/'))
    };
    match host.answer(OsFunctionCall::ReadText(MontyPath::new(absolute))) {
        ExtFunctionResult::Return(text) => text
            .as_ref()
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "not a text file".to_owned()),
        ExtFunctionResult::Error(exception) => Err(exception.summary()),
        _ => Err("unreadable".to_owned()),
    }
}

/// Runs inside the allocator with the heap exhausted: no allocation.
fn report_hard_limit(reason: &str) {
    let Some(streams) = STDERR.get() else { return };
    if let Some(deadline) = ostd::session::monotonic_ns()
        .ok()
        .and_then(|now| now.checked_add(1_000_000_000))
    {
        let _ = streams.stderr().write_all(reason.as_bytes(), deadline);
    }
}
