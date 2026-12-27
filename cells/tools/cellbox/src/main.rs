#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
// Not `forbid`: the host-only heap counter in `rg/tests.rs` must re-allow
// `unsafe_code` to implement the unsafe `GlobalAlloc` trait (allowlisted as
// test-harness in scripts/unsafe-allowlist.toml). `deny` keeps all Cell code
// unsafe-free and is checked by rustc.
#![deny(unsafe_code)]

extern crate alloc;
extern crate ostd;

// `cellbox sh` holds SpawnCap at `/bin/cellbox` (kernel catalog row, 2026-12-12) so
// Ctrl-C can stop what it runs; the manifest does not declare it because the same ELF
// also runs from sandbox paths, where a privileged manifest is refused. Exact reviewed
// launch edges are still enforced in-kernel (`loader::launch_profile`) per
// `(caller= cellbox, route, target path)`.
abi::declare_manifest!(
    block_io = false,
    network = false,
    spawn = false,
    gpio = false,
    uart = false,
    hypervisor = false
);

// Narrow syscall allowlist — kernel enforces this at dispatch (Phase 27).
// ForceExit is always-permitted at the allowlist layer; the kernel gates it on
// SpawnCap (held at `/bin/cellbox`) or a root the caller launched itself
// (`NotifyOnExit`/`ForceExit` for Ctrl-C, see `executor::wait_foreground`).
// This list is the retired `/bin/shell` ceiling plus `GetRandom` (Phase 09 D79-9 as
// revised): the one cellbox ELF is also installed at `/bin/cellbox-ssh`, whose ssh
// client needs kernel entropy for KEX. Entropy grants no authority; the network
// rights stay on that path's launch edge only. Nothing else may be added for one
// command.
abi::declare_syscalls![
    Send,
    SendGather,
    Recv,
    TryRecv,
    RecvTimeout,
    Log,
    MemInfo,
    Heartbeat,
    LookupServiceBound,
    SpawnFromPath,
    SpawnFromElf,
    Wait,
    GetTime,
    GetProcs,
    GetProcs2,
    SetTimer,
    WaitCompletion,
    OpenCap,
    ReadCap,
    CloseCap,
    GrantAlloc,
    GrantShare,
    GrantSlice,
    GrantFree,
    // Structured argv is staged in the shell's private state-stash slot and
    // transferred by the successful spawn syscall to that exact child.
    StateStash,
    // Read = stdin readline; Open/Close (+Read) = `cat` over the kernel FS;
    // ReadDir = the `ls` built-in. Omitting Read silently bricked the shell's
    // serial input once dispatch-level allowlist enforcement landed
    // (Phase 31b check_allowlist denies without logging).
    Read,
    Write,
    Open,
    Close,
    ReadDir,
    Chdir,
    Getcwd,
    VfsMutate,
    GetRandom,
];

/// Cellbox heap arena (D76-3 M2). `rg` compiles ignore-file globs with
/// `regex-automata`, whose construction peak (≈20 KiB per glob rule) does not fit
/// ostd's 1 MiB default next to the shell; see `rg::tests::HEAP_TARGET`.
pub const HEAP_ARENA_BYTES: usize = 6 * 1024 * 1024;
#[cfg(target_os = "none")]
ostd::declare_custom_heap!(HEAP_ARENA_BYTES);

mod arith;
mod bgjobs;
mod cmd_c2c;
mod cmd_cwd;
mod cmd_disk;
mod cmd_files;
mod cmd_filter;
mod cmd_find;
mod cmd_fs;
mod cmd_machine;
mod cmd_sys;
mod cmd_text;
mod cmd_tools;
mod cmd_util;
mod cmd_verify;
mod cmd_wrap;
mod commands;
mod context_session;
pub use vigit::deflate;
mod edit;
mod executor;
mod git;
mod glob;
mod jobs;
mod man;
mod mtime;
mod pager;
// Command disposition ledger: plain data, consumed only by host tests (S2-lite).
#[allow(dead_code)]
// reason: production code never reads the ledger; host tests diff it against the registries
mod ledger;
mod native_rows;
mod oneshot;
mod parser;
mod pkg;
mod rg;
mod screen_reset;
mod shell_state;
mod ssh;
mod text_engine;
mod text_tools;
mod top;
mod typed;
mod xargs;
// Interactive REPL only: the shell_test harness drives `executor::capture_line`
// directly, so the line editor, alias table, history and config client have no
// caller there. Gating them keeps that build warning-free instead of carrying a
// blanket #[allow(dead_code)].
#[cfg(not(feature = "shell_test"))]
mod aliases;
#[cfg(not(feature = "shell_test"))]
mod async_utils;
#[cfg(not(feature = "shell_test"))]
mod config_client;
pub mod history;
mod line_edit;
#[cfg(not(feature = "shell_test"))]
mod shell;

#[cfg(feature = "shell_test")]
mod shell_test;

#[cfg(not(feature = "shell_test"))]
use shell::ViShell;

// The macro's expansion carries the loader's `#[no_mangle]`, so this crate's
// own code stays inside `deny(unsafe_code)`.
#[cfg(not(test))]
ostd::cell_main!(cellbox_main);

/// Entry: the launch context is read once and classified (`oneshot::classify`, S10-0):
/// the ssh client child, the Cellos shell session (`cellbox sh`) or one catalog command
/// (`/bin/cellbox <command>`).
#[cfg(not(test))]
fn cellbox_main() {
    #[cfg(target_os = "none")]
    init_custom_heap();
    #[cfg(feature = "shell_test")]
    shell_test::run();

    #[cfg(not(feature = "shell_test"))]
    match ostd::child_context::ChildContext::read_own() {
        Ok(context) => {
            if context_session::is_remote_ssh(context.environment()) {
                context_session::mark_remote_ssh();
            }
            let argv: alloc::vec::Vec<alloc::string::String> =
                context.argv().map(alloc::string::String::from).collect();
            if context_session::is_git_net(context.environment())
                && argv.first().map(alloc::string::String::as_str) == Some("git")
            {
                ostd::syscall::sys_exit(git::run_net_child(&context, &argv[1..]) as u32 as usize);
            }
            if context_session::is_verify_net(context.environment())
                && argv.first().map(alloc::string::String::as_str) == Some("verify")
            {
                ostd::syscall::sys_exit(
                    cmd_verify::run_net_child(&context, &argv[1..]) as u32 as usize
                );
            }
            match oneshot::classify(context.frontend_grant().is_some(), &argv) {
                // The ssh client Cell, which the shell itself starts from
                // `/bin/cellbox-ssh` with argv `["ssh", ...]`.
                oneshot::Launch::Ssh => {
                    ostd::syscall::sys_exit(ssh::run_child(&context) as u32 as usize)
                }
                oneshot::Launch::Shell => run_frontend_shell(&context, FrontendRun::Prompt),
                // `sh -c LINE` under a frontend (an SSH `exec` request).
                oneshot::Launch::ShellCommand => {
                    let line = argv[2].clone();
                    run_frontend_shell(&context, FrontendRun::Line(line))
                }
                // `sh -s`: an `exec` line too long for argv arrives as a paste.
                oneshot::Launch::ShellStdin => run_frontend_shell(&context, FrontendRun::Paste),
                launch => {
                    let status = oneshot::run(&context, launch, &argv);
                    ostd::syscall::sys_exit(status as u32 as usize)
                }
            }
        }
        Err(status) => match context_session::classify_read_failure(status) {
            context_session::Launch::Legacy => run_legacy_shell(),
            context_session::Launch::Refused(status) => {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: launch context refused: {:?}\n",
                    status
                ));
                ostd::syscall::sys_exit(125);
            }
        },
    }
}

/// What a frontend shell runs.
#[cfg(all(not(test), not(feature = "shell_test")))]
enum FrontendRun {
    /// The prompt loop.
    Prompt,
    /// One command line from argv (`sh -c LINE`).
    Line(alloc::string::String),
    /// One command line from the first bracketed paste of the input (`sh -s`).
    Paste,
}

/// A context carrying an input frontend (a GUI Terminal or another `FrontendHost`
/// launched this shell with `sh`) makes the shell create and control its own session for
/// that frontend and run the serial controller path, relaying output to the holder's
/// writers: it never calls `create_serial`, never touches the physical UART and never
/// reads legacy fd 0. A context that cannot be bound is refused, not downgraded to the
/// serial path. With a command line ([`FrontendRun::Line`], [`FrontendRun::Paste`]) the
/// shell runs that one line instead of the prompt loop and exits with its status (`$?`,
/// or the `exit` code it asked for).
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_frontend_shell(context: &ostd::child_context::ChildContext, run: FrontendRun) {
    let _ = ostd::syscall::sys_log("shell: starting\n");
    match context_session::open(context) {
        Ok(launch) => {
            executor::start_frontend_session(launch.session, launch.output, launch.merged);
            if let Err(status) = context_session::ensure_default_cwd() {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: default cwd unavailable: {:?}\n",
                    status
                ));
            }
            // An SSH `exec` without a pty: the input after the command line is its stdin.
            let stdin_stream = context_session::stdin_stream(context.environment());
            let result = match run {
                FrontendRun::Line(line) => {
                    // One command line (an SSH `exec`): nobody reads a pager screen.
                    pager::set_passthrough();
                    match stdin_stream.then(executor::enable_session_stdin) {
                        Some(Err(status)) => Err(status),
                        _ => run_command_line(line),
                    }
                }
                FrontendRun::Paste => {
                    pager::set_passthrough();
                    match executor::terminal_read_paste(wire::session::PASTE_MAX) {
                        Ok(Some(line)) => match stdin_stream.then(executor::enable_session_stdin) {
                            Some(Err(status)) => Err(status),
                            _ => run_command_line(line),
                        },
                        Ok(None) => {
                            let _ = executor::close_session();
                            ostd::syscall::sys_exit(130)
                        }
                        Err(status) => Err(status),
                    }
                }
                FrontendRun::Prompt => run_session_loop(),
            };
            if let Err(status) = result {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: frontend session failed: {:?}\n",
                    status
                ));
                ostd::syscall::sys_exit(125);
            }
        }
        Err(status) => {
            let _ = ostd::syscall::sys_log(&alloc::format!(
                "shell: launch context refused: {:?}\n",
                status
            ));
            ostd::syscall::sys_exit(125);
        }
    }
}

/// Without any committed context (the init launch): serial session unless the
/// compositor is present.
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_legacy_shell() {
    let _ = ostd::syscall::sys_log("shell: starting\n");
    // The graphical frontend has not been admitted to SessionV1. Preserve
    // its existing path; a serial session never falls back to public fd 0.
    if ostd::service::provider_tid(abi::syscall::service::COMPOSITOR).is_some() {
        let mut shell = ViShell::new();
        ostd::executor::block_on(shell.run());
    } else if let Err(status) = run_serial_session() {
        let _ = ostd::syscall::sys_log(&alloc::format!(
            "shell: authenticated serial session failed: {:?}\n",
            status
        ));
        ostd::syscall::sys_exit(125);
    }
}

/// Serial is an actual owner-backed terminal consumer, not a public-stdin
/// adapter. The existing dispatcher retains aliases, configuration and grammar.
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_serial_session() -> Result<(), abi::cell_session::Status> {
    executor::start_serial_session()?;
    run_session_loop()
}

/// One command line through the same dispatcher as the prompt loop, then close the
/// session and exit with the line's status.
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_command_line(mut line: alloc::string::String) -> Result<(), abi::cell_session::Status> {
    let mut shell = ViShell::new();
    let capture = shell_state::CaptureGuard::new();
    let dispatched = ostd::executor::block_on(shell.dispatch(&line));
    let mut output = capture.finish();
    let written = executor::terminal_stdout(&output);
    ostd::session::zeroize_string(&mut line);
    ostd::session::zeroize_vec(&mut output);
    written?;
    let mut code = shell_state::get_var("?")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    if dispatched.is_err() {
        executor::terminal_stderr(b"shell: command failed\n")?;
        code = code.max(1);
    }
    if let Some(exit) = executor::take_exit_request() {
        code = exit;
    }
    executor::close_session()?;
    ostd::syscall::sys_exit(code as u32 as usize)
}

/// The line editor and dispatcher over the installed terminal session (serial or
/// frontend). Returns when the session reports end of input. The rc file runs first, then
/// the history file is loaded (the rc may set `HISTFILE`).
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_session_loop() -> Result<(), abi::cell_session::Status> {
    let mut shell = ViShell::new();
    executor::terminal_stdout(
        "\n=== Cellos shell ready — type 'help' for commands ===\n".as_bytes(),
    )?;
    run_rc_file(&mut shell)?;
    history::load();
    loop {
        // Background output and completion notices come before the prompt they precede.
        bgjobs::relay(false)?;
        let prompt = line_edit::prompt_text();
        let recall = history::snapshot();
        let read = executor::terminal_read_line(&prompt, &recall);
        for mut entry in recall {
            ostd::session::zeroize_string(&mut entry);
        }
        let Some(mut line) = read? else {
            return executor::close_session();
        };
        let skip = {
            let trimmed = line.trim();
            trimmed.is_empty() || trimmed.starts_with('#')
        };
        if skip {
            ostd::session::zeroize_string(&mut line);
            continue;
        }
        crate::history::record_history(&line);
        // A heredoc (`cat <<EOF`) reads its body from the next lines, and an unclosed
        // construct (`if …`, `for …`, a trailing `|` or `\`) its continuation, at a `> `
        // prompt. End of input there runs what was typed (the parser reports it).
        let mut latest = line.clone();
        loop {
            for (delimiter, strip) in parser::heredoc_delimiters(&latest) {
                while let Some(mut body) = executor::terminal_read_line("> ", &[])? {
                    line.push('\n');
                    line.push_str(&body);
                    let closed = parser::closes_heredoc(&body, &delimiter, strip);
                    ostd::session::zeroize_string(&mut body);
                    if closed {
                        break;
                    }
                }
            }
            ostd::session::zeroize_string(&mut latest);
            if !parser::needs_more(&line) {
                break;
            }
            let Some(next) = executor::terminal_read_line("> ", &[])? else {
                break;
            };
            line.push('\n');
            line.push_str(&next);
            latest = next;
        }
        run_line(&mut shell, &mut line)?;
        if let Some(code) = executor::take_exit_request() {
            executor::close_session()?;
            ostd::syscall::sys_exit(code as usize);
        }
    }
}

/// Dispatch one line and write what it printed; the line and its output are wiped.
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_line(
    shell: &mut ViShell<'_>,
    line: &mut alloc::string::String,
) -> Result<(), abi::cell_session::Status> {
    let capture = shell_state::CaptureGuard::new();
    let dispatched = ostd::executor::block_on(shell.dispatch(line));
    let mut output = capture.finish();
    let written = executor::terminal_stdout(&output);
    // The typed line and captured output may carry secrets (`echo $SECRET`): wipe both. History
    // keeps its own copy only because the user asked for command history.
    ostd::session::zeroize_string(line);
    ostd::session::zeroize_vec(&mut output);
    written?;
    if dispatched.is_err() {
        executor::terminal_stderr(b"shell: command failed\n")?;
    }
    Ok(())
}

/// Run `$HOME/.cellboxrc` (default `/data/.cellboxrc`, D6) line by line through the
/// prompt's dispatcher, so `alias`, `PS1=`, `PATH=` and functions set there hold for the
/// session. A missing file is not an error; an unreadable one is reported once.
#[cfg(all(not(test), not(feature = "shell_test")))]
fn run_rc_file(shell: &mut ViShell<'_>) -> Result<(), abi::cell_session::Status> {
    let path = alloc::format!("{}/{}", cmd_cwd::home().trim_end_matches('/'), RC_FILE);
    if cmd_fs::stat_file_vfs(&path).is_none() {
        return Ok(());
    }
    let bytes = match cmd_fs::read_file_vfs_owned(&path, RC_MAX) {
        Ok(bytes) => bytes,
        Err(_) => {
            let message = alloc::format!("shell: cannot read {path}; skipped\n");
            return executor::terminal_stderr(message.as_bytes());
        }
    };
    for mut line in parser::group_lines(&alloc::string::String::from_utf8_lossy(&bytes)) {
        run_line(shell, &mut line)?;
        if let Some(code) = executor::take_exit_request() {
            executor::close_session()?;
            ostd::syscall::sys_exit(code as usize);
        }
    }
    Ok(())
}

/// The rc file's name under the home directory.
#[cfg(all(not(test), not(feature = "shell_test")))]
const RC_FILE: &str = ".cellboxrc";
/// Largest rc file read.
#[cfg(all(not(test), not(feature = "shell_test")))]
const RC_MAX: usize = 64 * 1024;
