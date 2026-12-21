//! Background & job-control external commands (`cmd &`, `Ctrl-Z`, `bg`, `fg`, `jobs`, `kill`).
//!
//! Unifies two job shapes under one table (`MAX_JOBS = 8`):
//! - [`BgJobKind::Pipeline`]: started with `&` or suspended via `Ctrl-Z` from a top-level
//!   external pipeline (`a | b`).
//! - [`BgJobKind::Foreground`]: started as an interactive bare external command
//!   (`TerminalSession::spawn_foreground_isolated`) and suspended via `Ctrl-Z`
//!   (`InputOp::SuspendForeground`, ABI §42). `bg %N` continues it without keyboard focus
//!   (auto-stopping with `STOP_TTIN` if it reads terminal input); `fg %N` restores keyboard
//!   focus, DECSET screen modes, and `RESIZE`.
//!
//! Lock order: `SERIAL_SESSION` -> `HELD` -> `JOBS` (never hold `JOBS` or `HELD` while
//! writing terminal output or locking `SERIAL_SESSION`).

// reason: the REPL that drives these jobs is not compiled into host unit tests.
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

use crate::executor::{terminal_stderr, terminal_stdout};
use crate::jobs::{JobState, Jobs, StopReason};
use crate::screen_reset::RelayScreen;
use abi::cell_session::{Status, STOP_REASON_TSTP, STOP_REASON_USER};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use terminal_sdk::pipe_child::{PipeChild, PipeSpec, Pipeline};
use terminal_sdk::session::ForegroundChild;
use terminal_sdk::stream::{Endpoint, OperationRef, OperationStopState};

/// Most active/suspended jobs one shell keeps at a time (matches `MAX_SUSPENDED_FOREGROUNDS`).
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

/// Parsed POSIX job specifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobSpec {
    Id(usize),
    Current,
    Previous,
}

/// Signal action parsed by `kill [-s SIG | -SIG]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KillAction {
    Cancel,
    Stop(u32),
    Continue,
}

/// Live OS handles owned by a background or suspended job.
enum BgJobKind {
    Pipeline {
        pipeline: Option<Pipeline>,
        children: Vec<Option<PipeChild>>,
        sink: Option<String>,
        sink_failed: bool,
        output: Option<Endpoint>,
        errors: Option<Endpoint>,
    },
    Foreground {
        child: Option<Box<ForegroundChild>>,
        screen: RelayScreen,
        with_completion: bool,
    },
}

/// One running, stopped, or just-finished (unreported) job.
struct BgJob {
    jid: usize,
    name: String,
    state: JobState,
    /// Whole-job status once reaped and announced; [`report`] moves it to `Jobs`.
    status: Option<i32>,
    killed: bool,
    /// `fg` waits for it: no background completion notice (the status is `fg`'s own).
    foreground: bool,
    kind: BgJobKind,
}

impl BgJob {
    fn root_tid(&self) -> usize {
        match &self.kind {
            BgJobKind::Pipeline { children, .. } => children
                .last()
                .and_then(Option::as_ref)
                .map_or(0, PipeChild::root_tid),
            BgJobKind::Foreground { child, .. } => {
                child.as_ref().map_or(0, |c| c.child().root_tid as usize)
            }
        }
    }

    fn stop_op(&self, reason: u32) -> Result<(), Status> {
        match &self.kind {
            BgJobKind::Pipeline { pipeline, .. } => pipeline
                .as_ref()
                .ok_or(Status::Stale)?
                .stop(reason)
                .map(|_| ()),
            BgJobKind::Foreground { child, .. } => child
                .as_ref()
                .ok_or(Status::Stale)?
                .stop(reason)
                .map(|_| ()),
        }
    }

    fn resume_op(&self) -> Result<(), Status> {
        match &self.kind {
            BgJobKind::Pipeline { pipeline, .. } => {
                pipeline.as_ref().ok_or(Status::Stale)?.resume().map(|_| ())
            }
            BgJobKind::Foreground { child, .. } => {
                child.as_ref().ok_or(Status::Stale)?.resume().map(|_| ())
            }
        }
    }

    fn cancel_op(&self, reason: u32) -> Result<(), Status> {
        match &self.kind {
            BgJobKind::Pipeline { pipeline, .. } => {
                pipeline.as_ref().ok_or(Status::Stale)?.cancel(reason)
            }
            BgJobKind::Foreground { child, .. } => {
                let c = child.as_ref().ok_or(Status::Stale)?;
                terminal_sdk::stream::Operation::from_ref(c.operation()).cancel(reason)
            }
        }
    }

    fn query_stop(&self) -> Result<OperationStopState, Status> {
        match &self.kind {
            BgJobKind::Pipeline { pipeline, .. } => {
                pipeline.as_ref().ok_or(Status::Stale)?.query_stop()
            }
            BgJobKind::Foreground { child, .. } => {
                child.as_ref().ok_or(Status::Stale)?.query_stop()
            }
        }
    }

    /// Release pipeline endpoints/handles directly; returns any `ForegroundChild` that
    /// must be finalized outside `JOBS.lock()` via `SERIAL_SESSION`.
    fn release(&mut self) -> Option<Box<ForegroundChild>> {
        match &mut self.kind {
            BgJobKind::Pipeline {
                pipeline,
                children,
                output,
                errors,
                ..
            } => {
                for reader in [output.take(), errors.take()].into_iter().flatten() {
                    let _ = reader.close();
                }
                children.clear();
                if let Some(pipeline) = pipeline.take() {
                    if let Err(status) = pipeline.close() {
                        let _ = ostd::syscall::sys_log(&alloc::format!(
                            "shell: background job operation close failed: {:?}\n",
                            status
                        ));
                    }
                }
                None
            }
            BgJobKind::Foreground { child, .. } => child.take(),
        }
    }
}

struct JobTableState {
    jobs: Vec<BgJob>,
    current: Option<usize>,
    previous: Option<usize>,
}

impl JobTableState {
    const fn new() -> Self {
        Self {
            jobs: Vec::new(),
            current: None,
            previous: None,
        }
    }

    fn alloc_jid(&self, preferred: Option<usize>) -> usize {
        if let Some(jid) = preferred {
            if jid > 0 && !self.jobs.iter().any(|j| j.jid == jid) {
                return jid;
            }
        }
        let mut next = 1usize;
        while self.jobs.iter().any(|j| j.jid == next) {
            next += 1;
        }
        next
    }

    fn touch_current(&mut self, jid: usize) {
        if self.current != Some(jid) {
            self.previous = self.current;
            self.current = Some(jid);
        }
        self.sync_markers();
    }

    /// Maintain POSIX `%+` (current) and `%-` (previous) invariants:
    /// stopped jobs take priority over running jobs when choosing a fallback.
    fn sync_markers(&mut self) {
        let live =
            |id: usize, jobs: &[BgJob]| jobs.iter().any(|j| j.jid == id && j.status.is_none());
        if self.current.is_some_and(|id| !live(id, &self.jobs)) {
            self.current = None;
        }
        if self.previous.is_some_and(|id| !live(id, &self.jobs)) || self.previous == self.current {
            self.previous = None;
        }
        if self.current.is_none() {
            if let Some(prev) = self.previous.take() {
                self.current = Some(prev);
            } else {
                self.current = self
                    .jobs
                    .iter()
                    .rev()
                    .find(|j| j.status.is_none() && matches!(j.state, JobState::Stopped(_)))
                    .or_else(|| self.jobs.iter().rev().find(|j| j.status.is_none()))
                    .map(|j| j.jid);
            }
        }
        if self.previous.is_none() {
            self.previous = self
                .jobs
                .iter()
                .rev()
                .find(|j| {
                    j.status.is_none()
                        && Some(j.jid) != self.current
                        && matches!(j.state, JobState::Stopped(_))
                })
                .or_else(|| {
                    self.jobs
                        .iter()
                        .rev()
                        .find(|j| j.status.is_none() && Some(j.jid) != self.current)
                })
                .map(|j| j.jid);
        }
    }

    fn resolve(&self, spec: Option<JobSpec>) -> Option<usize> {
        match spec.unwrap_or(JobSpec::Current) {
            JobSpec::Id(id) => self
                .jobs
                .iter()
                .any(|j| j.jid == id && j.status.is_none())
                .then_some(id),
            JobSpec::Current => self.current,
            JobSpec::Previous => self.previous,
        }
    }

    fn marker(&self, jid: usize) -> char {
        if self.current == Some(jid) {
            '+'
        } else if self.previous == Some(jid) {
            '-'
        } else {
            ' '
        }
    }
}

static JOBS: ostd::sync::Mutex<JobTableState> = ostd::sync::Mutex::new(JobTableState::new());

/// Monotonic time of the last foreground relay turn ([`relay_during_foreground`]).
static LAST_FOREGROUND_RELAY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// True while at least one background or suspended job is tracked.
pub fn active() -> bool {
    !JOBS.lock().jobs.is_empty()
}

/// True when there is room for another background or suspended job (`< MAX_JOBS`).
pub fn has_free_slot() -> bool {
    JOBS.lock()
        .jobs
        .iter()
        .filter(|j| j.status.is_none())
        .count()
        < MAX_JOBS
}

/// Deadline for the prompt's next event wait: forever without jobs, otherwise one relay
/// period from now (forever when the clock is unavailable).
pub fn prompt_deadline() -> u64 {
    if !active() {
        return u64::MAX;
    }
    ostd::session::monotonic_ns().map_or(u64::MAX, |now| now.saturating_add(RELAY_PERIOD_NS))
}

/// Park an interactive foreground child suspended via `Ctrl-Z` into the job table.
/// Returns `Ok(jid)` or `Err(child)` if the table is full.
pub fn park_suspended_foreground(
    name: String,
    child: Box<ForegroundChild>,
    screen: RelayScreen,
    with_completion: bool,
) -> Result<usize, Box<ForegroundChild>> {
    let mut table = JOBS.lock();
    if table.jobs.iter().filter(|j| j.status.is_none()).count() >= MAX_JOBS {
        return Err(child);
    }
    let jid = table.alloc_jid(None);
    table.jobs.push(BgJob {
        jid,
        name,
        state: JobState::Stopped(StopReason::Tstp),
        status: None,
        killed: false,
        foreground: false,
        kind: BgJobKind::Foreground {
            child: Some(child),
            screen,
            with_completion,
        },
    });
    table.touch_current(jid);
    Ok(jid)
}

/// Park a top-level external pipeline suspended via `Ctrl-Z` into the job table.
pub fn park_suspended_pipeline(
    name: String,
    pipeline: Pipeline,
    children: Vec<Option<PipeChild>>,
    output: Option<Endpoint>,
    errors: Option<Endpoint>,
    sink: Option<String>,
) -> Result<usize, ()> {
    let mut table = JOBS.lock();
    if table.jobs.iter().filter(|j| j.status.is_none()).count() >= MAX_JOBS {
        return Err(());
    }
    let jid = table.alloc_jid(None);
    table.jobs.push(BgJob {
        jid,
        name,
        state: JobState::Stopped(StopReason::Tstp),
        status: None,
        killed: false,
        foreground: false,
        kind: BgJobKind::Pipeline {
            pipeline: Some(pipeline),
            children,
            sink,
            sink_failed: false,
            output,
            errors,
        },
    });
    table.touch_current(jid);
    Ok(jid)
}

/// Start `stages` (external commands, already expanded and resolved) in the background
/// as job `jid` named `name`, with `cwd` as their working directory, `environment` as
/// every stage's environment (P2.6) and the last stage's
/// stdout appended to `sink` (`(path, append)`; `>` truncates it first) or relayed to the
/// terminal. Returns the root TID of the last stage.
pub fn start(
    jid: usize,
    name: String,
    stages: &[BgStage],
    cwd: &str,
    environment: &[(&str, &str)],
    session: OperationRef,
    sink: Option<(String, bool)>,
) -> Result<usize, i32> {
    if !has_free_slot() {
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
        // `/bin/sshd` accesses `/srv/sshd/**` and SFTP paths by name, so empty `cwd`
        // skips `ReserveCwd` and keeps it unsealed in VFS.
        let stage_cwd: &[u8] = if stage.path == "/bin/sshd" {
            b""
        } else {
            cwd.as_bytes()
        };
        let spec = PipeSpec {
            path: &stage.path,
            argv: &args,
            cwd: stage_cwd,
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
    let mut table = JOBS.lock();
    let jid = table.alloc_jid(Some(jid));
    table.jobs.push(BgJob {
        jid,
        name,
        state: JobState::Running,
        status: None,
        killed: false,
        foreground: false,
        kind: BgJobKind::Pipeline {
            pipeline: Some(pipeline),
            children,
            sink: sink.map(|(path, _)| path),
            sink_failed: false,
            output: Some(out_reader),
            errors: Some(err_reader),
        },
    });
    table.touch_current(jid);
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

/// Relay background output while a foreground command runs (both builtins/pipelines
/// and bare interactive foreground commands!). Throttled to one turn per relay period.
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
    Prompt,
    Foreground,
    Held,
}

/// Most bytes kept while a full-screen program runs. Past it the shell stops reading,
/// so the job waits on its full stream instead of losing output.
const HELD_MAX: usize = 64 * 1024;

/// Job output (and notices) kept while a full-screen program ran, in order: `(diagnostic, bytes)`.
static HELD: ostd::sync::Mutex<Vec<(bool, Vec<u8>)>> = ostd::sync::Mutex::new(Vec::new());

fn held_len(held: &[(bool, Vec<u8>)]) -> usize {
    held.iter().map(|(_, bytes)| bytes.len()).sum()
}

fn hold(held: &mut Vec<(bool, Vec<u8>)>, diagnostic: bool, bytes: &[u8]) {
    match held.last_mut() {
        Some((last, kept)) if *last == diagnostic => kept.extend_from_slice(bytes),
        _ => held.push((diagnostic, Vec::from(bytes))),
    }
}

pub fn screen_deadline(own: u64) -> u64 {
    own.min(prompt_deadline())
}

pub fn relay_while_screen() {
    if active() {
        let _ = relay_turn(Mode::Held, false);
    }
}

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

/// Finalize a reaped `ForegroundChild` outside `JOBS.lock()` (restoring its input
/// receipt without disturbing the controller's active session state and closing its
/// child operation).
fn finalize_reaped_foreground(mut child: Box<ForegroundChild>) {
    crate::executor::finalize_suspended_foreground(&mut child);
}

enum OutItem {
    Chunk(bool, Vec<u8>),
    Notice(String),
}

/// One relay turn over every active job. Strict lock order: `JOBS` (and `HELD`)
/// are dropped BEFORE any terminal I/O or `SERIAL_SESSION` lock is acquired!
fn relay_turn(mode: Mode, reap: bool) -> Result<bool, Status> {
    let at_prompt = mode == Mode::Prompt;
    let held_mode = mode == Mode::Held;
    let mut chunk = ostd::session::Scrub::<512>::new();
    let mut line = LineState::default();
    if !held_mode {
        flush_held(at_prompt, &mut line)?;
    }

    let mut out_items: Vec<OutItem> = Vec::new();
    let mut reaped_fg: Vec<Box<ForegroundChild>> = Vec::new();

    {
        let mut held = held_mode.then(|| HELD.lock());
        let mut room = held
            .as_deref()
            .map_or(usize::MAX, |h| HELD_MAX.saturating_sub(held_len(h)));
        let mut table = JOBS.lock();
        let mut stopped_jids: Vec<usize> = Vec::new();

        for job in table.jobs.iter_mut().filter(|job| job.status.is_none()) {
            match &mut job.kind {
                BgJobKind::Pipeline {
                    sink,
                    sink_failed,
                    output,
                    errors,
                    ..
                } => {
                    let mut pending: Vec<u8> = Vec::new();
                    for diagnostic in [false, true] {
                        let to_file = !diagnostic && sink.is_some();
                        let slot = if diagnostic {
                            &mut *errors
                        } else {
                            &mut *output
                        };
                        for _ in 0..CHUNKS_PER_TURN {
                            let Some(reader) = *slot else { break };
                            if held.is_some() && !to_file && room < chunk.len() {
                                break;
                            }
                            match reader.read(&mut chunk, 0) {
                                Ok(0) => break,
                                Ok(count) => {
                                    let bytes = &chunk[..count];
                                    if to_file {
                                        pending.extend_from_slice(bytes);
                                    } else if let Some(h) = held.as_deref_mut() {
                                        hold(h, diagnostic, bytes);
                                        room -= count;
                                    } else {
                                        out_items.push(OutItem::Chunk(diagnostic, bytes.to_vec()));
                                    }
                                }
                                Err(Status::WouldBlock | Status::TimedOut) => break,
                                Err(_) => {
                                    let _ = reader.close();
                                    *slot = None;
                                }
                            }
                        }
                    }
                    if let Some(path) = sink.as_deref() {
                        if !pending.is_empty()
                            && !crate::cmd_fs::vfs_write_chunked(path, &pending, true)
                        {
                            if let Some(reader) = output.take() {
                                let _ = reader.close();
                            }
                            *sink_failed = true;
                            let notice =
                                alloc::format!("shell: [{}] cannot write '{}'\n", job.jid, path);
                            if let Some(h) = held.as_deref_mut() {
                                hold(h, true, notice.as_bytes());
                            } else {
                                out_items.push(OutItem::Notice(notice));
                            }
                        }
                        ostd::session::zeroize_vec(&mut pending);
                    }
                }
                BgJobKind::Foreground { child, .. } => {
                    if let Some(fg) = child.as_ref() {
                        for diagnostic in [false, true] {
                            for _ in 0..CHUNKS_PER_TURN {
                                if held.is_some() && room < chunk.len() {
                                    break;
                                }
                                let res = if diagnostic {
                                    fg.drain_stderr(&mut chunk)
                                } else {
                                    fg.drain_stdout(&mut chunk)
                                };
                                match res {
                                    Ok(0) => break,
                                    Ok(count) => {
                                        let bytes = &chunk[..count];
                                        if let Some(h) = held.as_deref_mut() {
                                            hold(h, diagnostic, bytes);
                                            room -= count;
                                        } else {
                                            out_items
                                                .push(OutItem::Chunk(diagnostic, bytes.to_vec()));
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                }
            }

            // Detect STOP_TTIN (or external StopOperation) on running background jobs.
            if job.state == JobState::Running && !job.foreground {
                if let Ok(st) = job.query_stop() {
                    if st.stopped {
                        let reason = StopReason::from_abi(st.reason);
                        job.state = JobState::Stopped(reason);
                        stopped_jids.push(job.jid);
                        let notice =
                            alloc::format!("[{}]+  {}  {}\n", job.jid, reason.label(), job.name);
                        if let Some(h) = held.as_deref_mut() {
                            hold(h, true, notice.as_bytes());
                        } else {
                            out_items.push(OutItem::Notice(notice));
                        }
                    }
                }
            }

            if !reap {
                continue;
            }
            match job_record(job) {
                Ok(Some((exit_code, reason))) => {
                    let streams_open = match &job.kind {
                        BgJobKind::Pipeline { output, errors, .. } => {
                            output.is_some() || errors.is_some()
                        }
                        BgJobKind::Foreground { .. } => false,
                    };
                    if !streams_open || reason != 0 {
                        let sink_failed = matches!(
                            &job.kind,
                            BgJobKind::Pipeline {
                                sink_failed: true,
                                ..
                            }
                        );
                        let mut status =
                            crate::typed::reaped_status(Some(exit_code), reason, job.killed);
                        if sink_failed && status == 0 {
                            status = 1;
                        }
                        if let Some(fg) = job.release() {
                            reaped_fg.push(fg);
                        }
                        job.status = Some(status);
                        job.state = JobState::Done;
                        if !job.foreground {
                            let mut notice = done_line(job.jid, &job.name, status);
                            notice.push('\n');
                            out_items.push(OutItem::Notice(notice));
                        }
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
                    if let Some(fg) = job.release() {
                        reaped_fg.push(fg);
                    }
                    job.status = Some(status);
                    job.state = JobState::Done;
                    if !job.foreground {
                        let mut notice = done_line(job.jid, &job.name, status);
                        notice.push('\n');
                        out_items.push(OutItem::Notice(notice));
                    }
                }
                Err(None) => {
                    if let Some(fg) = job.release() {
                        reaped_fg.push(fg);
                    }
                    job.status = Some(125);
                    job.state = JobState::Done;
                    if !job.foreground {
                        let mut notice = done_line(job.jid, &job.name, 125);
                        notice.push('\n');
                        out_items.push(OutItem::Notice(notice));
                    }
                }
            }
        }
        for jid in stopped_jids {
            table.touch_current(jid);
        }
        table.sync_markers();
    }

    // Locks are now dropped: finalize reaped ForegroundChild handles and flush terminal output.
    for fg in reaped_fg {
        finalize_reaped_foreground(fg);
    }

    for item in out_items {
        match item {
            OutItem::Chunk(diagnostic, mut bytes) => {
                if at_prompt && !line.printed {
                    terminal_stdout(b"\r\x1b[2K")?;
                }
                let res = if diagnostic {
                    terminal_stderr(&bytes)
                } else {
                    terminal_stdout(&bytes)
                };
                line.feed(&bytes);
                ostd::session::zeroize_vec(&mut bytes);
                res?;
            }
            OutItem::Notice(notice) => {
                if at_prompt && !line.printed {
                    terminal_stdout(b"\r\x1b[2K")?;
                } else if line.printed && !line.at_line_start {
                    terminal_stdout(b"\n")?;
                }
                terminal_stderr(notice.as_bytes())?;
                line.feed(notice.as_bytes());
            }
        }
    }

    if line.printed && !line.at_line_start {
        terminal_stdout(b"\n")?;
    }
    Ok(line.printed)
}

fn job_record(job: &BgJob) -> Result<Option<(i32, u32)>, Option<Status>> {
    match &job.kind {
        BgJobKind::Pipeline { children, .. } => {
            let last = children.last().and_then(Option::as_ref).ok_or(None)?;
            for child in children.iter().flatten() {
                match child.query() {
                    Ok(record) if record.is_terminal() => {}
                    Ok(_) | Err(Status::WouldBlock | Status::TimedOut) => return Ok(None),
                    Err(status) => return Err(Some(status)),
                }
            }
            let record = last.query().map_err(Some)?;
            Ok(Some((record.exit_code, record.reason)))
        }
        BgJobKind::Foreground { child, .. } => {
            let fg = child.as_ref().ok_or(None)?;
            match fg.query() {
                Ok(record) if record.is_terminal() => Ok(Some((record.exit_code, record.reason))),
                Ok(_) | Err(Status::WouldBlock | Status::TimedOut) => Ok(None),
                Err(status) => Err(Some(status)),
            }
        }
    }
}

/// Move every finished (already announced) job into the shell's job table, so `jobs`
/// shows its status until the table drops completed entries after the line.
pub fn report(table: &mut Jobs) {
    let finished: Vec<(usize, String, i32)> = {
        let mut state = JOBS.lock();
        let mut finished: Vec<(usize, String, i32)> = Vec::new();
        state.jobs.retain(|job| match job.status {
            Some(status) => {
                finished.push((job.jid, job.name.clone(), status));
                false
            }
            None => true,
        });
        state.sync_markers();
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

/// Parse `%N`, `%+`, `%%`, or `%-`. Anything else (a TID, `%name`, `%0`) is `None`.
pub fn parse_job_spec(word: &str) -> Option<JobSpec> {
    let rest = word.strip_prefix('%')?;
    match rest {
        "+" | "%" => Some(JobSpec::Current),
        "-" => Some(JobSpec::Previous),
        digits if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            digits.parse().ok().filter(|jid| *jid > 0).map(JobSpec::Id)
        }
        _ => None,
    }
}

/// Operand parser shared by `fg` and `bg`: `Ok(None)` for default (`%+`),
/// `Ok(Some(spec))` for `%N`/`%+`/`%%`/`%-`/bare `N`, `Err` otherwise.
fn job_operand(cmd: &str, args: &[String]) -> Result<Option<JobSpec>, String> {
    match args {
        [] => Ok(None),
        [spec] => parse_job_spec(spec)
            .or_else(|| {
                if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit()) {
                    spec.parse().ok().filter(|n| *n > 0).map(JobSpec::Id)
                } else {
                    None
                }
            })
            .map(Some)
            .ok_or_else(|| alloc::format!("{cmd}: {spec}: no such job")),
        _ => Err(alloc::format!("{cmd}: usage: {cmd} [%JOB]")),
    }
}

/// `jobs [-l|-p]`: list live background/stopped jobs with `+`/`-` markers, plus
/// completed entries retained in `table` (used by `shell_test`).
pub fn list_jobs(args: &[String], table: &Jobs) -> i32 {
    let mut long = false;
    let mut pids_only = false;
    for arg in args {
        match arg.as_str() {
            "-l" => long = true,
            "-p" => pids_only = true,
            "--" => break,
            other if other.starts_with('-') => {
                crate::executor::shell_stderrln(&alloc::format!(
                    "jobs: invalid option: {other} (usage: jobs [-l|-p])"
                ));
                return 2;
            }
            _ => {
                crate::executor::shell_stderrln("jobs: usage: jobs [-l|-p]");
                return 2;
            }
        }
    }
    let live_rows: Vec<(usize, char, usize, JobState, String)> = {
        let mut state = JOBS.lock();
        state.sync_markers();
        state
            .jobs
            .iter()
            .filter(|j| j.status.is_none())
            .map(|j| {
                (
                    j.jid,
                    state.marker(j.jid),
                    j.root_tid(),
                    j.state,
                    j.name.clone(),
                )
            })
            .collect()
    };
    let live_ids: Vec<usize> = live_rows.iter().map(|(id, ..)| *id).collect();
    for (jid, marker, tid, st, name) in live_rows {
        if pids_only {
            crate::executor::shell_print(&alloc::format!("{tid}\n"));
            continue;
        }
        let state_label = match st {
            JobState::Running => "Running",
            JobState::Stopped(reason) => reason.label(),
            JobState::Done => "Done   ",
        };
        let line = if long {
            alloc::format!("[{jid}]{marker} {tid} {state_label}  {name}\n")
        } else {
            alloc::format!("[{jid}]{marker} {state_label}  {name}\n")
        };
        crate::executor::shell_print(&line);
    }
    if !pids_only {
        for job in table.list() {
            if live_ids.contains(&job.id) {
                continue;
            }
            let mut line = alloc::format!(
                "[{}] {}  {}",
                job.id,
                match job.state {
                    JobState::Running => "Running",
                    JobState::Stopped(reason) => reason.label(),
                    JobState::Done => "Done   ",
                },
                job.name
            );
            if let Some(status) = job.status {
                line.push_str(&alloc::format!("  status={}", status));
            }
            if job.members.len() > 1 {
                line.push_str("  members:");
                for (name, status) in job.members {
                    line.push_str(&alloc::format!(" {}={}", name, status));
                }
            }
            line.push('\n');
            crate::executor::shell_print(&line);
        }
    }
    0
}

/// `bg [%JOB]`: resume a stopped job in the background (`ContinueOperation`).
/// Foreground-born jobs keep input suspended (`STOP_TTIN` stops them if they read tty).
pub fn background(args: &[String]) -> i32 {
    let wanted = match job_operand("bg", args) {
        Ok(wanted) => wanted,
        Err(message) => {
            crate::executor::shell_stderrln(&message);
            return if args.len() > 1 { 2 } else { 1 };
        }
    };
    let outcome = {
        let mut table = JOBS.lock();
        table.sync_markers();
        let Some(jid) = table.resolve(wanted) else {
            return {
                drop(table);
                crate::executor::shell_stderrln(&format_missing("bg", wanted));
                1
            };
        };
        let Some(job) = table
            .jobs
            .iter_mut()
            .find(|j| j.jid == jid && j.status.is_none())
        else {
            drop(table);
            crate::executor::shell_stderrln(&format_missing("bg", wanted));
            return 1;
        };
        if !matches!(job.state, JobState::Stopped(_)) {
            let name = job.name.clone();
            drop(table);
            crate::executor::shell_stderrln(&alloc::format!(
                "bg: job {jid} ({name}) already in background"
            ));
            return 1;
        }
        match job.resume_op() {
            Ok(()) => {
                job.state = JobState::Running;
                let name = job.name.clone();
                table.touch_current(jid);
                let marker = table.marker(jid);
                Ok((jid, marker, name))
            }
            Err(err) => Err(alloc::format!("bg: %{jid}: {err:?}")),
        }
    };
    match outcome {
        Ok((jid, marker, name)) => {
            crate::executor::shell_stderrln(&alloc::format!("[{jid}]{marker} {name} &"));
            0
        }
        Err(msg) => {
            crate::executor::shell_stderrln(&msg);
            1
        }
    }
}

fn format_missing(cmd: &str, spec: Option<JobSpec>) -> String {
    match spec {
        Some(JobSpec::Id(id)) => alloc::format!("{cmd}: %{id}: no such job"),
        Some(JobSpec::Previous) => alloc::format!("{cmd}: %-: no previous job"),
        Some(JobSpec::Current) | None => alloc::format!("{cmd}: no current job"),
    }
}

/// `fg [%JOB]`: bring a background or stopped job to the foreground.
/// - For [`BgJobKind::Foreground`]: restores keyboard focus, terminal modes, DECSET,
///   and `RESIZE`, then re-enters the interactive foreground wait loop (`Ctrl-C` -> 130,
///   `Ctrl-Z` -> 148).
/// - For [`BgJobKind::Pipeline`]: continues if stopped and waits/relays (`Ctrl-C` -> 130,
///   `Ctrl-Z` -> 148).
pub fn foreground(args: &[String]) -> i32 {
    let wanted = match job_operand("fg", args) {
        Ok(wanted) => wanted,
        Err(message) => {
            crate::executor::shell_stderrln(&message);
            return if args.len() > 1 { 2 } else { 1 };
        }
    };

    enum Selected {
        Foreground {
            name: String,
            child: Box<ForegroundChild>,
            screen: RelayScreen,
            with_completion: bool,
        },
        Pipeline {
            jid: usize,
            name: String,
        },
    }

    let selected = {
        let mut table = JOBS.lock();
        table.sync_markers();
        let Some(jid) = table.resolve(wanted) else {
            drop(table);
            crate::executor::shell_stderrln(&format_missing("fg", wanted));
            return 1;
        };
        let Some(pos) = table
            .jobs
            .iter()
            .position(|j| j.jid == jid && j.status.is_none())
        else {
            drop(table);
            crate::executor::shell_stderrln(&format_missing("fg", wanted));
            return 1;
        };
        match &table.jobs[pos].kind {
            BgJobKind::Foreground { .. } => {
                let job = table.jobs.remove(pos);
                table.sync_markers();
                let BgJobKind::Foreground {
                    child,
                    screen,
                    with_completion,
                } = job.kind
                else {
                    unreachable!();
                };
                let Some(child) = child else {
                    drop(table);
                    crate::executor::shell_stderrln(&format_missing("fg", wanted));
                    return 1;
                };
                Selected::Foreground {
                    name: job.name,
                    child,
                    screen,
                    with_completion,
                }
            }
            BgJobKind::Pipeline { .. } => {
                let job = &mut table.jobs[pos];
                if matches!(job.state, JobState::Stopped(_)) {
                    if let Err(err) = job.resume_op() {
                        drop(table);
                        crate::executor::shell_stderrln(&alloc::format!("fg: %{jid}: {err:?}"));
                        return 1;
                    }
                    job.state = JobState::Running;
                }
                job.foreground = true;
                let name = job.name.clone();
                table.touch_current(jid);
                Selected::Pipeline { jid, name }
            }
        }
    };

    match selected {
        Selected::Foreground {
            name,
            child,
            screen,
            with_completion,
        } => {
            crate::executor::shell_stderrln(&name);
            crate::executor::resume_suspended_foreground(name, *child, screen, with_completion)
        }
        Selected::Pipeline { jid, name } => {
            crate::executor::shell_stderrln(&name);
            let mut cancelled = false;
            let mut poll_enabled = true;
            loop {
                if relay_turn(Mode::Foreground, true).is_err() {
                    if let Some(job) = JOBS.lock().jobs.iter_mut().find(|job| job.jid == jid) {
                        job.foreground = false;
                    }
                    return 1;
                }
                let status = JOBS
                    .lock()
                    .jobs
                    .iter()
                    .find(|job| job.jid == jid)
                    .and_then(|job| job.status);
                if let Some(status) = status {
                    return status;
                }
                match crate::executor::poll_session_signal(&mut poll_enabled, true) {
                    crate::executor::SessionSignal::Interrupt if !cancelled => {
                        cancelled = true;
                        let _ = kill_with_action(KillAction::Cancel, &[alloc::format!("%{jid}")]);
                    }
                    crate::executor::SessionSignal::Suspend => {
                        let parked = {
                            let mut table = JOBS.lock();
                            if let Some(job) = table
                                .jobs
                                .iter_mut()
                                .find(|j| j.jid == jid && j.status.is_none())
                            {
                                let ok = job.stop_op(STOP_REASON_TSTP).is_ok();
                                if ok {
                                    job.state = JobState::Stopped(StopReason::Tstp);
                                    job.foreground = false;
                                    let jname = job.name.clone();
                                    table.touch_current(jid);
                                    let marker = table.marker(jid);
                                    Some((marker, jname))
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        };
                        if let Some((marker, jname)) = parked {
                            crate::executor::shell_stderrln(&alloc::format!(
                                "^Z\n[{jid}]{marker}  Stopped  {jname}"
                            ));
                            return 148;
                        }
                    }
                    _ => {}
                }
                if !cancelled && crate::cmd_wrap::deadline_passed() {
                    cancelled = true;
                    let _ = kill_with_action(KillAction::Cancel, &[alloc::format!("%{jid}")]);
                }
                let _ = ostd::syscall::sys_set_timer(1);
            }
        }
    }
}

fn parse_signal_name(sig: &str) -> Option<KillAction> {
    let trimmed = sig.strip_prefix("SIG").unwrap_or(sig);
    match trimmed {
        "TERM" | "15" | "KILL" | "9" | "INT" | "2" => Some(KillAction::Cancel),
        "STOP" | "19" => Some(KillAction::Stop(STOP_REASON_USER)),
        "TSTP" | "20" => Some(KillAction::Stop(STOP_REASON_TSTP)),
        "CONT" | "18" => Some(KillAction::Continue),
        _ => None,
    }
}

fn parse_kill_args(args: &[String]) -> Option<(KillAction, &[String])> {
    match args {
        [] => None,
        [flag, sig, rest @ ..] if flag == "-s" && !rest.is_empty() => {
            parse_signal_name(sig).map(|act| (act, rest))
        }
        [first, rest @ ..] if first.starts_with('-') && first.len() > 1 && !rest.is_empty() => {
            parse_signal_name(&first[1..]).map(|act| (act, rest))
        }
        _ => Some((KillAction::Cancel, args)),
    }
}

/// The `kill` builtin: supports `kill [-s SIG | -SIG] %JOB...` (and active job TIDs).
/// Any non-job operand (such as `kill <init_tid>`) delegates to `crate::commands::cmd_kill()`
/// with ZERO syscalls or IPC (`s2-kill-builtin-refused-no-ipc` security gate).
pub fn cmd_kill(args: &[String]) -> i32 {
    let Some((action, targets)) = parse_kill_args(args) else {
        return crate::commands::cmd_kill();
    };
    let all_job_specs = !targets.is_empty()
        && targets.iter().all(|t| {
            if parse_job_spec(t).is_some() {
                return true;
            }
            // Match a numeric TID ONLY if it belongs to an active job in our own table.
            if let Ok(tid) = t.parse::<usize>() {
                if tid > 0 {
                    let table = JOBS.lock();
                    return table
                        .jobs
                        .iter()
                        .any(|j| j.status.is_none() && j.root_tid() == tid);
                }
            }
            false
        });
    if all_job_specs {
        kill_with_action(action, targets)
    } else {
        crate::commands::cmd_kill()
    }
}

/// Stop and reap every background/suspended job (the session is ending).
#[cfg(not(feature = "shell_test"))] // reason: only `executor::close_session` ends a session
pub fn shutdown() {
    let mut jobs = {
        let mut table = JOBS.lock();
        table.current = None;
        table.previous = None;
        core::mem::take(&mut table.jobs)
    };
    for job in jobs.iter_mut() {
        let _ = job.cancel_op(KILL_REASON);
        match &job.kind {
            BgJobKind::Pipeline { children, .. } => {
                for child in children.iter().flatten() {
                    let _ = child.wait_status();
                }
            }
            BgJobKind::Foreground { child, .. } => {
                if let Some(fg) = child.as_ref() {
                    let _ = fg.wait_status();
                }
            }
        }
        if let Some(fg) = job.release() {
            finalize_reaped_foreground(fg);
        }
    }
}

fn kill_with_action(action: KillAction, specs: &[String]) -> i32 {
    let mut status = 0;
    for spec in specs {
        let outcome = {
            let mut table = JOBS.lock();
            table.sync_markers();
            let jid = if let Some(parsed) = parse_job_spec(spec) {
                table.resolve(Some(parsed))
            } else if let Ok(tid) = spec.parse::<usize>() {
                table
                    .jobs
                    .iter()
                    .find(|j| j.status.is_none() && j.root_tid() == tid)
                    .map(|j| j.jid)
            } else {
                None
            };
            match jid.and_then(|id| {
                table
                    .jobs
                    .iter()
                    .position(|j| j.jid == id && j.status.is_none())
            }) {
                Some(pos) => {
                    let id = table.jobs[pos].jid;
                    match action {
                        KillAction::Cancel => match table.jobs[pos].cancel_op(KILL_REASON) {
                            Ok(()) => {
                                table.jobs[pos].killed = true;
                                Ok(())
                            }
                            Err(err) => Err(alloc::format!("kill: {spec}: {err:?}")),
                        },
                        KillAction::Stop(reason) => match table.jobs[pos].stop_op(reason) {
                            Ok(()) => {
                                table.jobs[pos].state =
                                    JobState::Stopped(StopReason::from_abi(reason));
                                table.touch_current(id);
                                Ok(())
                            }
                            Err(err) => Err(alloc::format!("kill: {spec}: {err:?}")),
                        },
                        KillAction::Continue => match table.jobs[pos].resume_op() {
                            Ok(()) => {
                                table.jobs[pos].state = JobState::Running;
                                table.touch_current(id);
                                Ok(())
                            }
                            Err(err) => Err(alloc::format!("kill: {spec}: {err:?}")),
                        },
                    }
                }
                None => Err(alloc::format!("kill: {spec}: no such job")),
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
    fn fg_and_bg_operands_accept_percent_current_previous_and_id() {
        let s = |w: &[&str]| w.iter().map(|w| String::from(*w)).collect::<Vec<_>>();
        for cmd in ["fg", "bg"] {
            assert_eq!(job_operand(cmd, &[]), Ok(None));
            assert_eq!(job_operand(cmd, &s(&["%2"])), Ok(Some(JobSpec::Id(2))));
            assert_eq!(job_operand(cmd, &s(&["3"])), Ok(Some(JobSpec::Id(3))));
            assert_eq!(job_operand(cmd, &s(&["%+"])), Ok(Some(JobSpec::Current)));
            assert_eq!(job_operand(cmd, &s(&["%%"])), Ok(Some(JobSpec::Current)));
            assert_eq!(job_operand(cmd, &s(&["%-"])), Ok(Some(JobSpec::Previous)));
            for bad in ["%0", "x", "-1", "%"] {
                assert!(job_operand(cmd, &s(&[bad])).is_err(), "{cmd} {bad:?}");
            }
            assert!(job_operand(cmd, &s(&["%1", "%2"])).is_err());
        }
    }

    #[test]
    fn job_specs_parse_id_current_and_previous() {
        assert_eq!(parse_job_spec("%1"), Some(JobSpec::Id(1)));
        assert_eq!(parse_job_spec("%12"), Some(JobSpec::Id(12)));
        assert_eq!(parse_job_spec("%+"), Some(JobSpec::Current));
        assert_eq!(parse_job_spec("%%"), Some(JobSpec::Current));
        assert_eq!(parse_job_spec("%-"), Some(JobSpec::Previous));
        for bad in ["1", "%", "%0", "%httpd", "%-1", "%1x", ""] {
            assert_eq!(parse_job_spec(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn kill_signal_parser_recognizes_stop_tstp_cont_and_cancel() {
        let s = |w: &[&str]| w.iter().map(|w| String::from(*w)).collect::<Vec<_>>();
        assert_eq!(
            parse_kill_args(&s(&["-STOP", "%1"])),
            Some((KillAction::Stop(STOP_REASON_USER), &s(&["%1"])[..]))
        );
        assert_eq!(
            parse_kill_args(&s(&["-s", "TSTP", "%+"])),
            Some((KillAction::Stop(STOP_REASON_TSTP), &s(&["%+"])[..]))
        );
        assert_eq!(
            parse_kill_args(&s(&["-CONT", "%-"])),
            Some((KillAction::Continue, &s(&["%-"])[..]))
        );
        assert_eq!(
            parse_kill_args(&s(&["-18", "%1"])),
            Some((KillAction::Continue, &s(&["%1"])[..]))
        );
        assert_eq!(
            parse_kill_args(&s(&["-9", "%1"])),
            Some((KillAction::Cancel, &s(&["%1"])[..]))
        );
        assert_eq!(parse_kill_args(&s(&["-USR1", "%1"])), None);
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
        assert!(!foreground_turn_due(0, RELAY_PERIOD_NS));
    }

    #[test]
    fn done_notices_carry_the_status_only_on_failure() {
        assert_eq!(done_line(1, "httpd", 0), "[1] Done  httpd");
        assert_eq!(done_line(2, "p03-filter", 130), "[2] Exit 130  p03-filter");
    }

    #[test]
    fn stop_reason_labels_distinguish_ttin() {
        assert_eq!(StopReason::from_abi(1).label(), "Stopped");
        assert_eq!(StopReason::from_abi(2).label(), "Stopped");
        assert_eq!(StopReason::from_abi(3).label(), "Stopped (tty input)");
    }
}
