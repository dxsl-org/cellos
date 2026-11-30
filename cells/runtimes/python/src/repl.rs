//! The interactive prompt: lines from the session's terminal, state kept
//! between them.
//!
//! Continuation follows CPython (and Monty's own runtime): open brackets and
//! triple quotes continue, a block header (`def f():`) collects lines until a
//! blank one. Ctrl-D exits 0, Ctrl-C exits 130, and each snippet has the
//! `--timeout` budget; time spent waiting for input does not count.

use std::time::Duration;

use monty::{detect_repl_continuation_mode, MontyRepl, ReplContinuationMode, ReplProgress};
use monty_types::{
    ExtFunctionResult, MontyObject, NameLookupResult, PrintWriter, ResourceLimits, ResourceTracker,
};
use terminal_sdk::line_reader::{LineEnd, LineReader};
use terminal_sdk::session::TerminalSession;

use crate::budget::Budget;
use crate::oscall::{monotonic_ns, Host};
use crate::output::Output;
use crate::run::{no_futures, os_policy};

/// Longest line (a paste included) the prompt accepts.
const LINE_MAX: usize = 64 * 1024;
const BANNER: &str =
    "Python (Monty) on CellOS. Ctrl-D exits. Files: the working directory and below.\n";

/// Run the prompt until Ctrl-D or Ctrl-C; returns the exit status.
pub fn interact(
    mut session: TerminalSession,
    host: &mut Host,
    out: &mut Output,
    limits: ResourceLimits,
) -> usize {
    let timeout = limits.max_feed_duration;
    let mut repl = MontyRepl::new(
        "<stdin>",
        ResourceTracker::new(limits),
        pycell::compile_options(),
    )
    .with_os_policy(os_policy());
    repl.set_cwd(host.files.policy.cwd());
    out.out(BANNER);
    let mut reader = LineReader::new(LINE_MAX);
    let mut pending = String::new();
    let mut mode = ReplContinuationMode::Complete;
    loop {
        let prompt = if mode == ReplContinuationMode::Complete {
            ">>> "
        } else {
            "... "
        };
        let line = match read_line(&mut session, &mut reader, out, prompt) {
            Ok(line) => line,
            Err(status) => return status,
        };
        let line = line.trim_end();
        if mode == ReplContinuationMode::Complete && line.is_empty() {
            continue;
        }
        pending.push_str(line);
        pending.push('\n');
        let run_now = if mode == ReplContinuationMode::IncompleteBlock {
            line.is_empty()
        } else {
            match detect_repl_continuation_mode(&pending) {
                ReplContinuationMode::Complete => true,
                detected => {
                    mode = detected;
                    false
                }
            }
        };
        if run_now {
            repl = feed(repl, &pending, host, out, timeout);
            pending.clear();
            mode = ReplContinuationMode::Complete;
        }
    }
}

/// Run one snippet; the session survives any error.
fn feed(
    mut repl: MontyRepl,
    code: &str,
    host: &mut Host,
    out: &mut Output,
    timeout: Option<Duration>,
) -> MontyRepl {
    if let Some(timeout) = timeout {
        repl.tracker_mut().set_max_feed_duration(timeout);
    }
    host.budget = Budget::start(
        monotonic_ns(),
        timeout,
        Some(pycell::limits::MAX_TOTAL_SLEEP),
    );
    let mut step = repl.feed_start(code, vec![], PrintWriter::Callback(out));
    loop {
        step = match step {
            Ok(ReplProgress::Complete { repl, value }) => {
                if value != MontyObject::none() {
                    out.out(&format!("{value}\n"));
                }
                return repl;
            }
            Ok(ReplProgress::OsCall(call)) => match host.refuse(&call.function_call) {
                Some(end) => call.abort(end, PrintWriter::Callback(out)),
                None => call.resume_with(PrintWriter::Callback(out), |c| host.answer(c)),
            },
            Ok(ReplProgress::NameLookup(lookup)) => {
                lookup.resume(NameLookupResult::Undefined, PrintWriter::Callback(out))
            }
            Ok(ReplProgress::FunctionCall(call)) => {
                let name = call.function_name.clone();
                call.resume(
                    ExtFunctionResult::NotFound(name),
                    PrintWriter::Callback(out),
                )
            }
            Ok(ReplProgress::ResolveFutures(blocked)) => {
                out.err(&format!("{}\n", no_futures()));
                return blocked.into_repl();
            }
            Err(failed) => {
                out.err(&format!("{}\n", failed.error));
                return failed.repl;
            }
        };
    }
}

/// Show `prompt` and edit one line. `Err` is the exit status Ctrl-D (0),
/// Ctrl-C (130) or a dead session (2) ends the prompt with.
fn read_line(
    session: &mut TerminalSession,
    reader: &mut LineReader,
    out: &mut Output,
    prompt: &str,
) -> Result<String, usize> {
    out.out(prompt);
    out.flush();
    let mut echo = Vec::new();
    loop {
        let event = session.next_event(u64::MAX).map_err(|_| 2usize)?;
        let end = reader.feed(&event.kind, &mut echo);
        if !echo.is_empty() {
            out.out(&String::from_utf8_lossy(&echo));
            out.flush();
            echo.clear();
        }
        match end {
            None => {}
            Some(LineEnd::Line(line)) => return Ok(line),
            Some(LineEnd::Eof) => {
                out.out("\n");
                return Err(0);
            }
            Some(LineEnd::Interrupt) => {
                out.out("^C\n");
                return Err(130);
            }
            Some(LineEnd::Overflow) => {
                out.err(&format!("line longer than {LINE_MAX} bytes; discarded\n"));
                out.out(prompt);
                out.flush();
            }
            // A frontend detach/re-attach or dropped input: the partial line
            // may be corrupt, so it is dropped and the prompt redrawn.
            Some(LineEnd::Lost(_)) => {
                out.err("\ninput lost; line discarded\n");
                out.out(prompt);
                out.flush();
            }
        }
    }
}
