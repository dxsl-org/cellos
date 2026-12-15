//! Background external commands (`cmd &`, `a | b > FILE &`, B5).
//!
//! A background job is a [`Pipeline`] of external commands under the session Operation,
//! the same launch the foreground external pipelines use: stage 0 gets an empty stdin,
//! each stage feeds the next, and the last stage's stdout plus every stage's stderr are
//! streams the shell reads. No stage gets input authorization, so a job can never own the
//! terminal or read the keyboard. The shell relays what the job writes while it sits at
//! the prompt ([`relay`]) and while a foreground command polls for Ctrl-C
//! ([`relay_during_foreground`]): to the terminal, or appended to the job's `>`/`>>` file.
//! While a full-screen program (`less`, `edit`, `top`) owns the screen the output is
//! held, bounded, and printed at the next prompt ([`relay_while_screen`]).
//! It records the job's exit (the last stage's status) once the kernel holds the terminal
//! record of every stage. `kill %N` cancels the job's own Operation, which is authority
//! the shell already holds; it never reaches another Cell.

// reason: the REPL that drives these jobs is not compiled into host unit tests.
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

use crate::executor::{terminal_stderr, terminal_stdout};
use crate::jobs::Jobs;
use abi::cell_session::Status;
use alloc::string::String;
use alloc::vec::Vec;
use terminal_sdk::pipe_child::{PipeChild, PipeSpec, Pipeline};
use terminal_sdk::stream::{Endpoint, OperationRef};

/// Most background jobs one shell keeps at a time.
pub const MAX_JOBS: usize = 8;
/// How long the prompt waits for a key before it relays background output again.
const RELAY_PERIOD_NS: u64 = 50_000_000;
/// Chunks drained per stream per relay turn, so one chatty job cannot starve the prompt.
const CHUNKS_PER_TURN: usize = 8;
/// Cancellation reason for `kill %N` (the interrupt reason of the external pipelines).
const KILL_REASON: u32 = 2;

/// One stage of a background job: the resolved program, its whole argv and its
/// descriptor routing (`>&2`; `2>&1`/`&>`, already checked by admission).
pub struct BgStage {
    pub path: String,
    pub argv: Vec<String>,
    pub out_to_err: bool,
    pub err_to_out: bool,
}

/// One running (or just finished, not yet reported) background job.
struct BgJob {
    jid: usize,
    name: String,
    pipeline: Option<Pipeline>,
    /// One slot per stage; `None` for a stage that never started (its consumer had
    /// already exited when it was due).
    children: Vec<Option<PipeChild>>,
    /// `>`/`>>` target (resolved path, already truncated for `>`): output is appended here.
    sink: Option<String>,
    /// Writing the sink failed once; the job then ends with status 1 at the latest.
    sink_failed: bool,
    output: Option<Endpoint>,
    errors: Option<Endpoint>,
    /// Whole-job status once the child is reaped, the pipeline released and the
    /// completion notice printed; [`report`] then moves it into the shell's job table.
    status: Option<i32>,
    killed: bool,
    /// `fg` waits for it: no completion notice (the status is `fg`'s own).
    foreground: bool,
}

impl BgJob {
    /// Drop the child, then release the pipeline (in that order, see [`Pipeline::close`]).
    fn release(&mut self) {
        for reader in [self.output.take(), self.errors.take()]
            .into_iter()
            .flatten()
        {
            let _ = reader.close();
        }
        self.children.clear();
        if let Some(pipeline) = self.pipeline.take() {
            if let Err(status) = pipeline.close() {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: background job operation close failed: {:?}\n",
                    status
                ));
            }
        }
    }
}

static JOBS: ostd::sync::Mutex<Vec<BgJob>> = ostd::sync::Mutex::new(Vec::new());

/// Monotonic time of the last foreground relay turn ([`relay_during_foreground`]).
static LAST_FOREGROUND_RELAY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// True while at least one background job is running or unreported.
pub fn active() -> bool {
    !JOBS.lock().is_empty()
}

/// Deadline for the prompt's next event wait: forever without jobs, otherwise one relay
/// period from now (forever when the clock is unavailable).
pub fn prompt_deadline() -> u64 {
    if !active() {
        return u64::MAX;
    }
    ostd::session::monotonic_ns().map_or(u64::MAX, |now| now.saturating_add(RELAY_PERIOD_NS))
}

/// Start `stages` (external commands, already expanded and resolved) in the background
/// as job `jid` named `name`, with `cwd` as their working directory, `environment` as
/// every stage's environment (P2.6) and the last stage's
/// stdout appended to `sink` (`(path, append)`; `>` truncates it first) or relayed to the
/// terminal. Returns the root TID of the last stage. Failures print one diagnostic and
/// return the shell status (127 not found, 126 or 1 otherwise); nothing is left running.
pub fn start(
    jid: usize,
    name: String,
    stages: &[BgStage],
    cwd: &str,
    environment: &[(&str, &str)],
    session: OperationRef,
    sink: Option<(String, bool)>,
) -> Result<usize, i32> {
    if JOBS.lock().len() >= MAX_JOBS {
        crate::executor::shell_stderrln(&alloc::format!(
            "shell: at most {} background jobs; `{}` was not started",
            MAX_JOBS,
            name
        ));
        return Err(1);
    }
    let fail = |what: &str, status: Status| {
        crate::executor::shell_stderrln(&alloc::format!(
            "shell: cannot start {} in the background: {} {:?}",
            name,
            what,
            status
        ));
        1
    };
    if let Some((path, append)) = &sink {
        if !*append && !crate::cmd_fs::vfs_write_chunked(path, &[], false) {
            crate::executor::shell_stderrln(&alloc::format!("shell: cannot write '{}'", path));
            return Err(1);
        }
    }
    let count = stages.len();
    let mut pipeline = Pipeline::create(session).map_err(|s| fail("operation", s))?;
    let streams = pipeline.layout(count).and_then(|()| {
        let output = pipeline.stream()?;
        match pipeline.stream() {
            Ok(errors) => Ok((output, errors)),
            Err(status) => {
                let _ = output.0.close();
                let _ = output.1.close();
                Err(status)
            }
        }
    });
    let ((out_reader, out_writer), (err_reader, err_writer)) = match streams {
        Ok(pair) => pair,
        Err(status) => {
            let _ = pipeline.close();
            return Err(fail("streams", status));
        }
    };
    let mut children: Vec<Option<PipeChild>> = (0..count).map(|_| None).collect();
    // Stages are committed last to first, as for the foreground pipelines: an unknown
    // program is found before any upstream producer runs.
    let mut stdout_for_stage = out_writer;
    let mut failure = None;
    for index in (0..count).rev() {
        let (stdin_for_stage, upstream_writer) = if index == 0 {
            (None, None)
        } else {
            match pipeline.link(index - 1) {
                Ok((reader, writer)) => (Some(reader), Some(writer)),
                Err(status)
                    if crate::typed::spawn_cancel_means_consumer_finished(status, index, count) =>
                {
                    let _ = stdout_for_stage.close();
                    break;
                }
                Err(status) => {
                    let _ = stdout_for_stage.close();
                    failure = Some((index, status, false));
                    break;
                }
            }
        };
        let stage = &stages[index];
        let args: Vec<&str> = stage.argv[1..].iter().map(String::as_str).collect();
        let spec = PipeSpec {
            path: &stage.path,
            argv: &args,
            cwd: cwd.as_bytes(),
            environment,
            cwd_source: None,
            completion: false,
        };
        let stdout = if stage.out_to_err {
            err_writer
        } else {
            stdout_for_stage
        };
        let stderr = if stage.err_to_out { stdout } else { err_writer };
        let spawned = pipeline.spawn(index, &spec, stdin_for_stage, stdout, stderr);
        // The child holds its own delegated copies now (or nothing was published): end of
        // a stream is the stage closing it.
        let _ = stdout_for_stage.close();
        if let Some(reader) = stdin_for_stage {
            let _ = reader.close();
        }
        match spawned {
            Ok(child) => children[index] = Some(child),
            Err(status) => {
                if let Some(writer) = upstream_writer {
                    let _ = writer.close();
                }
                if !crate::typed::spawn_cancel_means_consumer_finished(status, index, count) {
                    failure = Some((index, status, true));
                }
                break;
            }
        }
        if let Some(writer) = upstream_writer {
            stdout_for_stage = writer;
        }
    }
    let _ = err_writer.close();
    if let Some((index, status, spawning)) = failure {
        let _ = out_reader.close();
        let _ = err_reader.close();
        let _ = pipeline.cancel(KILL_REASON);
        for child in children.iter().flatten() {
            let _ = child.wait_status();
        }
        drop(children);
        let _ = pipeline.close();
        let stage = &stages[index];
        if !spawning {
            return Err(fail("streams", status));
        }
        let word = stage.argv.first().map(String::as_str).unwrap_or("?");
        if crate::executor::launch_not_found(status, &stage.path) {
            crate::executor::shell_stderr("shell: command not found: ");
            crate::executor::shell_stderrln(word);
            return Err(127);
        }
        crate::executor::shell_stderrln(&alloc::format!(
            "shell: cannot start {}: {:?}",
            word,
            status
        ));
        return Err(126);
    }
    let tid = children
        .last()
        .and_then(Option::as_ref)
        .map_or(0, PipeChild::root_tid);
    JOBS.lock().push(BgJob {
        jid,
        name,
        pipeline: Some(pipeline),
        children,
        sink: sink.map(|(path, _)| path),
        sink_failed: false,
        output: Some(out_reader),
        errors: Some(err_reader),
        status: None,
        killed: false,
        foreground: false,
    });
    Ok(tid)
}

/// Whether the next relayed byte starts a fresh terminal line. Pure so it can be tested.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LineState {
    /// Something was printed this turn.
    pub printed: bool,
    /// The last printed byte was a newline.
    pub at_line_start: bool,
}

impl LineState {
    /// Account for `bytes` just printed.
    pub fn feed(&mut self, bytes: &[u8]) {
        if let Some(last) = bytes.last() {
            self.printed = true;
            self.at_line_start = *last == b'\n';
        }
    }
}

/// Whether a foreground relay turn is due: at most one per [`RELAY_PERIOD_NS`] (`now`
/// and `last` in monotonic ns). Pure so it can be tested.
fn foreground_turn_due(now: u64, last: u64) -> bool {
    now.saturating_sub(last) >= RELAY_PERIOD_NS
}

/// Relay background output while a foreground command runs, from the shell's Ctrl-C
/// poll ([`crate::executor::job_latch`]), so a job never stays blocked on a full stream
/// until the next prompt. Throttled to one turn per relay period; completion notices
/// wait for the prompt, as in other shells. Delivery failures are dropped: the poll has
/// no one to report them to, and the next prompt turn reports the job anyway.
pub fn relay_during_foreground() {
    use core::sync::atomic::Ordering;
    if !active() {
        return;
    }
    let Ok(now) = ostd::session::monotonic_ns() else {
        return;
    };
    if !foreground_turn_due(now, LAST_FOREGROUND_RELAY.load(Ordering::Relaxed)) {
        return;
    }
    LAST_FOREGROUND_RELAY.store(now, Ordering::Relaxed);
    let _ = relay_turn(Mode::Foreground, false);
}

/// Where a relay turn's terminal output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// At the prompt: clear the prompt line first, reap and announce finished jobs.
    Prompt,
    /// Under a foreground command's Ctrl-C poll: print, never reap.
    Foreground,
    /// A full-screen program (`less`, `edit`, `top`) owns the screen and the session
    /// lock: keep the output in [`HELD`] until the screen is restored, never reap.
    Held,
}

/// Most bytes kept while a full-screen program runs. Past it the shell stops reading,
/// so the job waits on its full stream instead of losing output.
const HELD_MAX: usize = 64 * 1024;

/// Job output (and `cannot write` notices) kept while a full-screen program ran, in
/// order: `(diagnostic, bytes)`.
static HELD: ostd::sync::Mutex<Vec<(bool, Vec<u8>)>> = ostd::sync::Mutex::new(Vec::new());

/// Bytes kept in `held`.
fn held_len(held: &[(bool, Vec<u8>)]) -> usize {
    held.iter().map(|(_, bytes)| bytes.len()).sum()
}

/// Append to `held`, merging with the previous segment of the same stream.
fn hold(held: &mut Vec<(bool, Vec<u8>)>, diagnostic: bool, bytes: &[u8]) {
    match held.last_mut() {
        Some((last, kept)) if *last == diagnostic => kept.extend_from_slice(bytes),
        _ => held.push((diagnostic, Vec::from(bytes))),
    }
}

/// The deadline a full-screen program waits for its next event with: `own` without
/// background jobs, else at most one relay period from now, so [`relay_while_screen`]
/// keeps the jobs' streams moving.
pub fn screen_deadline(own: u64) -> u64 {
    own.min(prompt_deadline())
}

/// Relay turn for a full-screen program's event loop (called while it holds the
/// terminal session): drains the jobs' streams into a bounded buffer and appends to their
/// `>` files; the screen is never written. The buffer is printed at the next prompt.
pub fn relay_while_screen() {
    if active() {
        let _ = relay_turn(Mode::Held, false);
    }
}

/// Write what was held while a full-screen program ran. `Ok(true)` when anything was.
fn flush_held(at_prompt: bool, line: &mut LineState) -> Result<bool, Status> {
    let held = core::mem::take(&mut *HELD.lock());
    let mut printed = false;
    for (diagnostic, mut bytes) in held {
        if at_prompt && !line.printed {
            terminal_stdout(b"\r\x1b[2K")?;
        }
        let written = if diagnostic {
            terminal_stderr(&bytes)
        } else {
            terminal_stdout(&bytes)
        };
        line.feed(&bytes);
        ostd::session::zeroize_vec(&mut bytes);
        written?;
        printed = true;
    }
    Ok(printed)
}

/// One relay turn over every job: drain what each wrote (bounded), and reap (and
/// announce) the ones whose child has a terminal record and whose streams have ended.
/// `at_prompt` clears the prompt line before the first relayed byte. Returns `Ok(true)`
/// when anything was printed, so the caller redraws its prompt; the output then always
/// ends a line.
pub fn relay(at_prompt: bool) -> Result<bool, Status> {
    relay_turn(
        if at_prompt {
            Mode::Prompt
        } else {
            Mode::Foreground
        },
        true,
    )
}

/// [`relay`], with reaping (and its notices) only when `reap`; [`Mode::Held`] never
/// writes the terminal.
fn relay_turn(mode: Mode, reap: bool) -> Result<bool, Status> {
    let at_prompt = mode == Mode::Prompt;
    let held_mode = mode == Mode::Held;
    let mut chunk = ostd::session::Scrub::<512>::new();
    let mut line = LineState::default();
    if !held_mode {
        flush_held(at_prompt, &mut line)?;
    }
    // Locked only when held: printing takes the session lock, never with HELD.
    let mut held = held_mode.then(|| HELD.lock());
    let mut room = held
        .as_deref()
        .map_or(usize::MAX, |held| HELD_MAX.saturating_sub(held_len(held)));
    let mut jobs = JOBS.lock();
    for job in jobs.iter_mut().filter(|job| job.status.is_none()) {
        // Output bound for the job's file this turn, written in one go below.
        let mut pending: Vec<u8> = Vec::new();
        for diagnostic in [false, true] {
            let to_file = !diagnostic && job.sink.is_some();
            let slot = if diagnostic {
                &mut job.errors
            } else {
                &mut job.output
            };
            for _ in 0..CHUNKS_PER_TURN {
                let Some(reader) = *slot else { break };
                // Held output stops at the buffer's bound; the job waits on its stream.
                if held.is_some() && !to_file && room < chunk.len() {
                    break;
                }
                match reader.read(&mut chunk, 0) {
                    Ok(0) => break,
                    Ok(count) => {
                        let bytes = &chunk[..count];
                        if to_file {
                            pending.extend_from_slice(bytes);
                            continue;
                        }
                        if let Some(held) = held.as_deref_mut() {
                            hold(held, diagnostic, bytes);
                            room -= count;
                            continue;
                        }
                        if at_prompt && !line.printed {
                            terminal_stdout(b"\r\x1b[2K")?;
                        }
                        if diagnostic {
                            terminal_stderr(bytes)?;
                        } else {
                            terminal_stdout(bytes)?;
                        }
                        line.feed(bytes);
                    }
                    Err(Status::WouldBlock | Status::TimedOut) => break,
                    // End of stream, or the job's Operation is gone (killed): retire it.
                    Err(_) => {
                        let _ = reader.close();
                        *slot = None;
                    }
                }
            }
        }
        if let Some(path) = job.sink.as_deref() {
            if !pending.is_empty() && !crate::cmd_fs::vfs_write_chunked(path, &pending, true) {
                // Stop reading: the last stage then sees its consumer gone and ends.
                if let Some(reader) = job.output.take() {
                    let _ = reader.close();
                }
                job.sink_failed = true;
                let notice = alloc::format!("shell: [{}] cannot write '{}'\n", job.jid, path);
                if let Some(held) = held.as_deref_mut() {
                    hold(held, true, notice.as_bytes());
                } else {
                    if at_prompt && !line.printed {
                        terminal_stdout(b"\r\x1b[2K")?;
                    } else if line.printed && !line.at_line_start {
                        terminal_stdout(b"\n")?;
                    }
                    terminal_stderr(notice.as_bytes())?;
                    line.feed(notice.as_bytes());
                }
            }
            ostd::session::zeroize_vec(&mut pending);
        }
        if !reap {
            continue;
        }
        match job_record(job) {
            Ok(Some((exit_code, reason))) => {
                let streams_open = job.output.is_some() || job.errors.is_some();
                // Kernel-stopped (killed) stages have no writer left either; a job that
                // exited normally is reaped once its last bytes were relayed.
                if !streams_open || reason != 0 {
                    let mut status =
                        crate::typed::reaped_status(Some(exit_code), reason, job.killed);
                    if job.sink_failed && status == 0 {
                        status = 1;
                    }
                    finish(job, status, at_prompt, &mut line)?;
                }
            }
            Ok(None) => {}
            Err(Some(status)) => {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: background job {} status unavailable: {:?}\n",
                    job.jid,
                    status
                ));
                let status = crate::typed::reaped_status(None, 0, job.killed);
                finish(job, status, at_prompt, &mut line)?;
            }
            Err(None) => finish(job, 125, at_prompt, &mut line)?,
        }
    }
    drop(jobs);
    drop(held);
    if line.printed && !line.at_line_start {
        terminal_stdout(b"\n")?;
    }
    Ok(line.printed)
}

/// `Ok(Some((exit, reason)))` of the last stage once every started stage has a terminal
/// record, `Ok(None)` while one still runs, `Err(Some(status))` when a record cannot be
/// read and `Err(None)` when the job has no last stage to report.
fn job_record(job: &BgJob) -> Result<Option<(i32, u32)>, Option<Status>> {
    let last = job.children.last().and_then(Option::as_ref).ok_or(None)?;
    for child in job.children.iter().flatten() {
        match child.query() {
            Ok(record) if record.is_terminal() => {}
            Ok(_) | Err(Status::WouldBlock | Status::TimedOut) => return Ok(None),
            Err(status) => return Err(Some(status)),
        }
    }
    let record = last.query().map_err(Some)?;
    Ok(Some((record.exit_code, record.reason)))
}

/// Release a reaped job and print its completion notice on a line of its own.
fn finish(
    job: &mut BgJob,
    status: i32,
    at_prompt: bool,
    line: &mut LineState,
) -> Result<(), Status> {
    job.release();
    job.status = Some(status);
    if job.foreground {
        return Ok(());
    }
    if at_prompt && !line.printed {
        terminal_stdout(b"\r\x1b[2K")?;
    } else if line.printed && !line.at_line_start {
        terminal_stdout(b"\n")?;
    }
    let mut notice = done_line(job.jid, &job.name, status);
    notice.push('\n');
    terminal_stderr(notice.as_bytes())?;
    line.feed(notice.as_bytes());
    Ok(())
}

/// Move every finished (already announced) job into the shell's job table, so `jobs`
/// shows its status until the table drops completed entries after the line.
pub fn report(table: &mut Jobs) {
    let finished: Vec<(usize, String, i32)> = {
        let mut jobs = JOBS.lock();
        let mut finished: Vec<(usize, String, i32)> = Vec::new();
        jobs.retain(|job| match job.status {
            Some(status) => {
                finished.push((job.jid, job.name.clone(), status));
                false
            }
            None => true,
        });
        finished
    };
    for (jid, name, status) in finished {
        table.complete(jid, status, alloc::vec![(name, status)]);
    }
}

/// The completion notice of one job.
pub fn done_line(jid: usize, name: &str, status: i32) -> String {
    if status == 0 {
        alloc::format!("[{}] Done  {}", jid, name)
    } else {
        alloc::format!("[{}] Exit {}  {}", jid, status, name)
    }
}

/// `%N` → job id `N`. Anything else (a TID, `%name`, `%+`) is `None`.
pub fn parse_job_spec(word: &str) -> Option<usize> {
    let digits = word.strip_prefix('%')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|jid| *jid > 0)
}

/// The job `fg`'s operands name: `Ok(None)` for none (the newest running job),
/// `Ok(Some(N))` for `%N` or `N`, `Err` for anything else. Pure so it can be tested.
fn fg_operand(args: &[String]) -> Result<Option<usize>, String> {
    match args {
        [] => Ok(None),
        [spec] => parse_job_spec(spec)
            .or_else(|| parse_job_spec(&alloc::format!("%{spec}")))
            .map(Some)
            .ok_or_else(|| alloc::format!("fg: {spec}: no such job")),
        _ => Err(String::from("fg: usage: fg [%N]")),
    }
}

/// `fg [%N]` (P8): wait in the foreground for background job N (default: the newest
/// running one), relaying its output, and return its status. Ctrl-C cancels it (130).
/// The job never gets the keyboard: its stages were started without input
/// authorization, which cannot be granted afterwards. Status 1 when there is no such job.
pub fn foreground(args: &[String]) -> i32 {
    let wanted = match fg_operand(args) {
        Ok(wanted) => wanted,
        Err(message) => {
            crate::executor::shell_stderrln(&message);
            return if args.len() > 1 { 2 } else { 1 };
        }
    };
    let found = {
        let mut jobs = JOBS.lock();
        let mut running = jobs.iter_mut().filter(|job| job.status.is_none());
        let job = match wanted {
            Some(jid) => running.find(|job| job.jid == jid),
            None => running.max_by_key(|job| job.jid),
        };
        job.map(|job| {
            job.foreground = true;
            (job.jid, job.name.clone())
        })
    };
    let Some((jid, name)) = found else {
        crate::executor::shell_stderrln(&match wanted {
            Some(jid) => alloc::format!("fg: %{jid}: no such job"),
            None => String::from("fg: no current job"),
        });
        return 1;
    };
    crate::executor::shell_stderrln(&name);
    let latch = crate::executor::job_latch();
    let mut cancelled = false;
    loop {
        if relay_turn(Mode::Foreground, true).is_err() {
            // The terminal is gone: leave the job to the prompt (or session end).
            if let Some(job) = JOBS.lock().iter_mut().find(|job| job.jid == jid) {
                job.foreground = false;
            }
            return 1;
        }
        let status = JOBS
            .lock()
            .iter()
            .find(|job| job.jid == jid)
            .and_then(|job| job.status);
        if let Some(status) = status {
            return status;
        }
        if !cancelled && latch.poll_now() {
            cancelled = true;
            let _ = kill(&[alloc::format!("%{jid}")]);
        }
        let _ = ostd::syscall::sys_set_timer(1);
    }
}

/// The `kill` builtin: background job ids (`kill %1 %2`) are cancelled here; any other
/// operand keeps the suite-shell refusal (no lifecycle authority over other Cells).
pub fn cmd_kill(args: &[String]) -> i32 {
    if !args.is_empty() && args.iter().all(|arg| parse_job_spec(arg).is_some()) {
        kill(args)
    } else {
        crate::commands::cmd_kill()
    }
}

/// Stop and reap every background job (the session is ending). Bounded: each child's
/// terminal record is awaited at most once after its Operation was cancelled.
#[cfg(not(feature = "shell_test"))] // reason: only `executor::close_session` ends a session
pub fn shutdown() {
    let mut jobs = core::mem::take(&mut *JOBS.lock());
    for job in jobs.iter_mut() {
        if let Some(pipeline) = job.pipeline.as_ref() {
            let _ = pipeline.cancel(KILL_REASON);
        }
        for child in job.children.iter().flatten() {
            let _ = child.wait_status();
        }
        job.release();
    }
}

/// `kill %N…`: cancel the Operation of each named background job. Status 0 when every
/// job was found and cancelled, 1 otherwise. The job is reported on its next relay.
pub fn kill(specs: &[String]) -> i32 {
    let mut status = 0;
    for spec in specs {
        let Some(jid) = parse_job_spec(spec) else {
            crate::executor::shell_stderrln(&alloc::format!(
                "kill: {}: only background job ids (%N) can be killed from the shell",
                spec
            ));
            status = 1;
            continue;
        };
        let outcome = {
            let mut jobs = JOBS.lock();
            match jobs
                .iter_mut()
                .find(|job| job.jid == jid && job.status.is_none())
            {
                Some(job) => match job.pipeline.as_ref().map(|p| p.cancel(KILL_REASON)) {
                    Some(Ok(())) => {
                        job.killed = true;
                        Ok(())
                    }
                    Some(Err(error)) => Err(alloc::format!("kill: %{}: {:?}", jid, error)),
                    None => Err(alloc::format!("kill: %{}: no such job", jid)),
                },
                None => Err(alloc::format!("kill: %{}: no such job", jid)),
            }
        };
        if let Err(message) = outcome {
            crate::executor::shell_stderrln(&message);
            status = 1;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_output_merges_by_stream_in_order() {
        let mut held = Vec::new();
        hold(&mut held, false, b"a");
        hold(&mut held, false, b"b");
        hold(&mut held, true, b"E");
        hold(&mut held, false, b"c");
        assert_eq!(
            held,
            alloc::vec![
                (false, b"ab".to_vec()),
                (true, b"E".to_vec()),
                (false, b"c".to_vec())
            ]
        );
        assert_eq!(held_len(&held), 4);
    }

    #[test]
    fn fg_names_one_job_or_the_newest() {
        let s = |w: &[&str]| w.iter().map(|w| String::from(*w)).collect::<Vec<_>>();
        assert_eq!(fg_operand(&[]), Ok(None));
        assert_eq!(fg_operand(&s(&["%2"])), Ok(Some(2)));
        assert_eq!(fg_operand(&s(&["3"])), Ok(Some(3)));
        for bad in ["%0", "x", "%+", "-1"] {
            assert!(fg_operand(&s(&[bad])).is_err(), "{bad:?}");
        }
        assert!(fg_operand(&s(&["%1", "%2"])).is_err());
    }

    #[test]
    fn job_specs_are_percent_and_a_positive_id() {
        assert_eq!(parse_job_spec("%1"), Some(1));
        assert_eq!(parse_job_spec("%12"), Some(12));
        for bad in ["1", "%", "%0", "%+", "%httpd", "%-1", "%1x", ""] {
            assert_eq!(parse_job_spec(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn relayed_output_always_ends_a_line() {
        let mut line = LineState::default();
        assert!(!line.printed);
        line.feed(b"");
        assert!(!line.printed, "an empty chunk prints nothing");
        line.feed(b"listening on 8080\n");
        assert_eq!(
            line,
            LineState {
                printed: true,
                at_line_start: true
            }
        );
        line.feed(b"partial");
        assert!(!line.at_line_start);
    }

    #[test]
    fn foreground_turns_are_one_relay_period_apart() {
        assert!(foreground_turn_due(RELAY_PERIOD_NS, 0));
        assert!(!foreground_turn_due(RELAY_PERIOD_NS, 1));
        assert!(foreground_turn_due(
            5 * RELAY_PERIOD_NS,
            2 * RELAY_PERIOD_NS
        ));
        // A clock that went backwards never relays early.
        assert!(!foreground_turn_due(0, RELAY_PERIOD_NS));
    }

    #[test]
    fn done_notices_carry_the_status_only_on_failure() {
        assert_eq!(done_line(1, "httpd", 0), "[1] Done  httpd");
        assert_eq!(done_line(2, "p03-filter", 130), "[2] Exit 130  p03-filter");
    }
}
