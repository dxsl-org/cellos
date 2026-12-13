//! Command wrappers of the P3 batch: `time`, `timeout`, `watch`, `command` and `type`.
//!
//! `time`, `timeout`, `watch` and `command` run another command line through the shell's
//! own dispatch (a builtin, a function or a Cell), so they are `Launch` rows: the
//! executor hands them a `run` callback. The decisions (argument parsing, durations,
//! the `type` wording) are pure functions, host-tested in `cmd_wrap/tests.rs`.
//!
//! `timeout` stops a command through the job's interrupt path: while a deadline is armed
//! every interrupt poll ([`crate::executor::job_latch`], the legacy console poll and the
//! foreground wait of an external) also reports "interrupted" once it has passed. So a
//! timed-out command stops exactly where Ctrl-C would stop it; `timeout` then reports
//! status 124 and the `^C` echo is suppressed.

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `timeout`'s status when the deadline stopped the command.
pub const TIMED_OUT_STATUS: i32 = 124;

/// Armed `timeout` deadline on the monotonic clock (ns); 0 = none.
static DEADLINE_NS: AtomicU64 = AtomicU64::new(0);
/// Latched when a poll found the deadline passed.
static TIMED_OUT: AtomicBool = AtomicBool::new(false);

/// Whether an armed `timeout` deadline has passed (latched until the deadline is
/// disarmed). Every interrupt poller ORs this in.
pub fn deadline_passed() -> bool {
    if TIMED_OUT.load(Ordering::Relaxed) {
        return true;
    }
    let deadline = DEADLINE_NS.load(Ordering::Relaxed);
    if deadline == 0 {
        return false;
    }
    let passed = ostd::session::monotonic_ns().is_ok_and(|now| now >= deadline);
    if passed {
        TIMED_OUT.store(true, Ordering::Relaxed);
    }
    passed
}

/// True while a timed-out command is being stopped: its `^C` echo is not shown.
pub fn timed_out() -> bool {
    TIMED_OUT.load(Ordering::Relaxed)
}

// ── durations ────────────────────────────────────────────────────────────────

/// A `timeout`/`watch` duration in ns: a non-negative decimal number with an optional
/// `s`, `m`, `h` or `d` suffix (`0.5`, `10s`, `2m`). Up to 9 fraction digits.
pub fn parse_duration_ns(text: &str) -> Option<u64> {
    let (number, unit) = match text.as_bytes().last()? {
        b's' => (&text[..text.len() - 1], 1u64),
        b'm' => (&text[..text.len() - 1], 60),
        b'h' => (&text[..text.len() - 1], 3600),
        b'd' => (&text[..text.len() - 1], 86_400),
        _ => (text, 1),
    };
    let (whole, frac) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && frac.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 9
    {
        return None;
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let mut frac_ns = 0u64;
    for (i, digit) in frac.bytes().enumerate() {
        frac_ns += u64::from(digit - b'0') * 10u64.pow(8 - i as u32);
    }
    whole
        .checked_mul(1_000_000_000)?
        .checked_add(frac_ns)?
        .checked_mul(unit)
}

/// `real\t0m1.234s`, as bash's `time`.
pub fn format_elapsed(ns: u64) -> String {
    let millis = ns / 1_000_000;
    let (mins, rest) = (millis / 60_000, millis % 60_000);
    format!("real\t{mins}m{}.{:03}s", rest / 1000, rest % 1000)
}

// ── argument parsing ─────────────────────────────────────────────────────────

/// `timeout [-s SIG] [-k D] DURATION CMD [ARG...]`: the duration and the command words.
/// `-s`/`-k` are accepted and ignored (there are no signals: the stop is a cancel).
pub fn parse_timeout(args: &[String]) -> Result<(u64, &[String]), &'static str> {
    let usage = "Usage: timeout [-s SIG] [-k DURATION] DURATION COMMAND [ARG...]";
    let mut rest = args;
    loop {
        match rest.first().map(String::as_str) {
            Some("-s" | "-k" | "--signal" | "--kill-after") => {
                rest = rest.get(2..).ok_or(usage)?;
            }
            Some("--preserve-status" | "--foreground" | "-v" | "--verbose") => rest = &rest[1..],
            Some("--") => {
                rest = &rest[1..];
                break;
            }
            Some(flag) if flag.starts_with('-') && flag.len() > 1 => return Err(usage),
            _ => break,
        }
    }
    let (duration, command) = rest.split_first().ok_or(usage)?;
    if command.is_empty() {
        return Err(usage);
    }
    let ns = parse_duration_ns(duration).ok_or("timeout: invalid time interval")?;
    Ok((ns, command))
}

/// `watch`'s title line: `Every 2.0s: CMD` and a blank line.
pub fn watch_header(interval_ns: u64, line: &str) -> String {
    let tenths = interval_ns / 100_000_000;
    format!("Every {}.{}s: {line}\n\n", tenths / 10, tenths % 10)
}

/// `watch [-n SECS] [-t] CMD...`: the interval, whether to draw the header, and the
/// command line (several words are joined like `watch` does).
pub fn parse_watch(args: &[String]) -> Result<(u64, bool, String), &'static str> {
    let usage = "Usage: watch [-n SECONDS] [-t] COMMAND";
    let mut interval = 2_000_000_000;
    let mut header = true;
    let mut rest = args;
    while let Some(flag) = rest.first() {
        match flag.as_str() {
            "-n" | "--interval" => {
                let value = rest.get(1).ok_or(usage)?;
                interval = parse_duration_ns(value).ok_or("watch: invalid interval")?;
                rest = &rest[2..];
            }
            "-t" | "--no-title" => {
                header = false;
                rest = &rest[1..];
            }
            "--" => {
                rest = &rest[1..];
                break;
            }
            f if f.starts_with("-n") && f.len() > 2 => {
                interval = parse_duration_ns(&f[2..]).ok_or("watch: invalid interval")?;
                rest = &rest[1..];
            }
            f if f.starts_with('-') && f.len() > 1 => return Err(usage),
            _ => break,
        }
    }
    if rest.is_empty() {
        return Err(usage);
    }
    // At least 0.1 s, as procps.
    Ok((interval.max(100_000_000), header, rest.join(" ")))
}

// ── type / command -v ────────────────────────────────────────────────────────

/// The shell's reserved words (`type` reports them first, as bash).
pub const KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "fi", "while", "until", "for", "in", "do", "done", "case",
    "esac", "{", "}", "!",
];

/// What a command name means to this shell, in its dispatch order: builtins win over
/// functions, then a program file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Keyword,
    Builtin,
    Function,
    File(String),
    Missing,
}

/// Classify `name`. `program` returns the file the shell would launch, when it exists.
pub fn find_command(
    name: &str,
    is_builtin: bool,
    is_function: bool,
    program: &mut dyn FnMut(&str) -> Option<String>,
) -> Found {
    if KEYWORDS.contains(&name) {
        Found::Keyword
    } else if is_builtin && !name.contains('/') {
        Found::Builtin
    } else if is_function {
        Found::Function
    } else {
        program(name).map_or(Found::Missing, Found::File)
    }
}

/// `type`'s line for `name` (`-t`: the one-word kind; `-p`: only a file's path).
pub fn type_line(name: &str, found: &Found, mode: Option<char>) -> Option<String> {
    Some(match (mode, found) {
        (_, Found::Missing) => return None,
        (Some('p'), Found::File(path)) => path.clone(),
        (Some('p'), _) => String::new(),
        (Some('t'), Found::Keyword) => String::from("keyword"),
        (Some('t'), Found::Builtin) => String::from("builtin"),
        (Some('t'), Found::Function) => String::from("function"),
        (Some('t'), Found::File(_)) => String::from("file"),
        (_, Found::Keyword) => format!("{name} is a shell keyword"),
        (_, Found::Builtin) => format!("{name} is a shell builtin"),
        (_, Found::Function) => format!("{name} is a function"),
        (_, Found::File(path)) => format!("{name} is {path}"),
    })
}

/// `command -v`'s line: the name for a keyword, builtin or function, else the path.
pub fn command_v_line(name: &str, found: &Found) -> Option<String> {
    match found {
        Found::Missing => None,
        Found::File(path) => Some(path.clone()),
        _ => Some(String::from(name)),
    }
}

/// Look `name` up in this shell.
fn lookup(name: &str) -> Found {
    let is_builtin = crate::oneshot::class_of(name).is_some();
    let is_function = crate::shell_state::has_function(name);
    find_command(name, is_builtin, is_function, &mut |name| {
        let path = crate::executor::external_path(name);
        matches!(crate::cmd_fs::stat_file_vfs(&path), Some((_, false))).then_some(path)
    })
}

pub fn cmd_type(args: &[String]) -> i32 {
    let mut mode = None;
    let mut names = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-t" => mode = Some('t'),
            "-p" | "-P" => mode = Some('p'),
            "-a" => {}
            a if a.starts_with('-') && a.len() > 1 => {
                return crate::cmd_text::fail("Usage: type [-t|-p] NAME...", 2);
            }
            _ => names.push(arg),
        }
    }
    if names.is_empty() {
        return crate::cmd_text::fail("Usage: type [-t|-p] NAME...", 2);
    }
    let mut status = 0;
    for name in names {
        match type_line(name, &lookup(name), mode) {
            Some(line) if line.is_empty() => {}
            Some(line) => crate::executor::shell_println(&line),
            None => {
                if mode.is_none() {
                    crate::executor::shell_stderrln(&format!("type: {name}: not found"));
                }
                status = 1;
            }
        }
    }
    status
}

/// `command [-v|-V] NAME [ARG...]`: `-v`/`-V` describe like `which`/`type`; otherwise run
/// NAME skipping shell functions. `run_program` runs a program file directly, `run`
/// dispatches normally (builtins already win over functions).
pub fn cmd_command(
    args: &[String],
    run: &mut dyn FnMut(&str, &[String]) -> i32,
    run_program: &mut dyn FnMut(&str, &[String]) -> i32,
) -> i32 {
    let mut rest = args;
    let mut describe = None;
    while let Some(flag) = rest.first() {
        match flag.as_str() {
            "-v" => describe = Some('v'),
            "-V" => describe = Some('V'),
            "-p" => {}
            "--" => {
                rest = &rest[1..];
                break;
            }
            f if f.starts_with('-') && f.len() > 1 => {
                return crate::cmd_text::fail("Usage: command [-v|-V] NAME [ARG...]", 2);
            }
            _ => break,
        }
        rest = &rest[1..];
    }
    let Some((name, tail)) = rest.split_first() else {
        return if describe.is_some() {
            crate::cmd_text::fail("Usage: command [-v|-V] NAME [ARG...]", 2)
        } else {
            0
        };
    };
    if let Some(kind) = describe {
        let mut status = 0;
        for name in rest {
            let found = lookup(name);
            let line = if kind == 'v' {
                command_v_line(name, &found)
            } else {
                type_line(name, &found, None)
            };
            match line {
                Some(line) => crate::executor::shell_println(&line),
                None => {
                    if kind == 'V' {
                        crate::executor::shell_stderrln(&format!("command: {name}: not found"));
                    }
                    status = 1;
                }
            }
        }
        return status;
    }
    if crate::oneshot::class_of(name).is_none() && crate::shell_state::has_function(name) {
        run_program(name, tail)
    } else {
        run(name, tail)
    }
}

// ── time / timeout / watch ───────────────────────────────────────────────────

/// `time CMD [ARG...]`: run the command, then report its wall time on stderr. Only
/// `real` is measured (Cellos keeps no per-task CPU accounting the shell can read).
/// Times one simple command; `time a | b` times `a` only.
pub fn cmd_time(args: &[String], run: &mut dyn FnMut(&str, &[String]) -> i32) -> i32 {
    let start = ostd::session::monotonic_ns().ok();
    let status = match args.split_first() {
        Some((prog, rest)) => run(prog, rest),
        None => 0,
    };
    let elapsed = match (start, ostd::session::monotonic_ns().ok()) {
        (Some(start), Some(end)) => end.saturating_sub(start),
        _ => 0,
    };
    crate::executor::shell_stderrln(&format!("\n{}", format_elapsed(elapsed)));
    status
}

/// `timeout DURATION CMD [ARG...]`: run CMD, stopping it (as Ctrl-C would) once
/// DURATION has passed: status 124 then, else CMD's status. A nested `timeout` keeps
/// the earlier of the two deadlines.
pub fn cmd_timeout(args: &[String], run: &mut dyn FnMut(&str, &[String]) -> i32) -> i32 {
    let (ns, command) = match parse_timeout(args) {
        Ok(parsed) => parsed,
        Err(usage) => return crate::cmd_text::fail(usage, 125),
    };
    let Ok(now) = ostd::session::monotonic_ns() else {
        return crate::cmd_text::fail("timeout: no monotonic clock", 125);
    };
    if ns == 0 {
        // GNU: a zero duration disables the timeout.
        return run(&command[0], &command[1..]);
    }
    let outer = DEADLINE_NS.load(Ordering::Relaxed);
    let deadline = now.saturating_add(ns);
    let ours = outer == 0 || deadline < outer;
    if ours {
        DEADLINE_NS.store(deadline, Ordering::Relaxed);
    }
    let status = run(&command[0], &command[1..]);
    if !ours {
        return status;
    }
    DEADLINE_NS.store(outer, Ordering::Relaxed);
    if TIMED_OUT.swap(false, Ordering::Relaxed) {
        return TIMED_OUT_STATUS;
    }
    status
}

/// `watch [-n SECS] [-t] CMD...`: clear the screen, show a header and CMD's output,
/// every SECS (2) seconds until Ctrl-C (status 130). Needs the interactive terminal:
/// each round's output is collected and drawn at once.
pub fn cmd_watch(args: &[String], run_line: &mut dyn FnMut(&str) -> i32) -> i32 {
    let (interval, header, line) = match parse_watch(args) {
        Ok(parsed) => parsed,
        Err(usage) => return crate::cmd_text::fail(usage, 2),
    };
    if !crate::executor::interactive_terminal() {
        return crate::cmd_text::fail("watch: needs an interactive terminal", 1);
    }
    let latch = crate::executor::job_latch();
    loop {
        let capture = crate::shell_state::CaptureGuard::new();
        run_line(&line);
        let bytes = capture.finish();
        let mut screen = String::from("\x1b[H\x1b[2J");
        if header {
            screen.push_str(&watch_header(interval, &line));
        }
        screen.push_str(&String::from_utf8_lossy(&bytes));
        crate::executor::shell_console(&screen);
        if crate::top::wait_until(interval, &mut || latch.poll_now())
            == crate::top::Waited::Interrupted
        {
            crate::executor::shell_console("^C\n");
            return crate::typed::INTERRUPTED_STATUS;
        }
    }
}

#[cfg(test)]
mod tests;
