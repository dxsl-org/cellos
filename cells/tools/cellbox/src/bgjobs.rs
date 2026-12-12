//! Background external commands (`cmd &`, B5).
//!
//! A background job is a one-stage [`Pipeline`] under the session Operation, the same
//! launch the external pipelines use: the child gets delegated stdout/stderr streams
//! that the shell reads, an empty stdin and no input authorization, so it can never own
//! the terminal or read the keyboard. The shell relays what the job writes while it sits
//! at the prompt ([`relay`]) and records its exit once the kernel holds the terminal
//! record of the child. `kill %N` cancels the job's own Operation, which is authority the
//! shell already holds; it never reaches another Cell.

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

/// One running (or just finished, not yet reported) background job.
struct BgJob {
    jid: usize,
    name: String,
    pipeline: Option<Pipeline>,
    child: Option<PipeChild>,
    output: Option<Endpoint>,
    errors: Option<Endpoint>,
    /// Whole-job status once the child is reaped, the pipeline released and the
    /// completion notice printed; [`report`] then moves it into the shell's job table.
    status: Option<i32>,
    killed: bool,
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
        self.child = None;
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

/// Start `argv` (an external command, already expanded) in the background with `cwd` as
/// its working directory, register it as job `jid` and return the child's root TID.
/// Failures print one diagnostic and return the shell status (127 not found, 126 or 1
/// otherwise); nothing is left running.
pub fn start(
    jid: usize,
    path: &str,
    argv: &[String],
    cwd: &str,
    session: OperationRef,
) -> Result<usize, i32> {
    let name = argv.first().cloned().unwrap_or_default();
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
    let mut pipeline = Pipeline::create(session).map_err(|s| fail("operation", s))?;
    let streams = pipeline.layout(1).and_then(|()| {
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
    let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
    let spec = PipeSpec {
        path,
        argv: &args,
        cwd: cwd.as_bytes(),
        environment: &[],
        cwd_source: None,
        completion: false,
    };
    let spawned = pipeline.spawn(0, &spec, None, out_writer, err_writer);
    // The child holds its own delegated copies now (or nothing was published): end of
    // either stream is the child closing it.
    let _ = out_writer.close();
    let _ = err_writer.close();
    let child = match spawned {
        Ok(child) => child,
        Err(status) => {
            let _ = out_reader.close();
            let _ = err_reader.close();
            let _ = pipeline.cancel(KILL_REASON);
            let _ = pipeline.close();
            if crate::executor::launch_not_found(status, path) {
                crate::executor::shell_stderr("shell: command not found: ");
                crate::executor::shell_stderrln(&name);
                return Err(127);
            }
            crate::executor::shell_stderrln(&alloc::format!(
                "shell: cannot start {}: {:?}",
                name,
                status
            ));
            return Err(126);
        }
    };
    let tid = child.root_tid();
    JOBS.lock().push(BgJob {
        jid,
        name,
        pipeline: Some(pipeline),
        child: Some(child),
        output: Some(out_reader),
        errors: Some(err_reader),
        status: None,
        killed: false,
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

/// One relay turn over every job: drain what each wrote (bounded), and reap (and
/// announce) the ones whose child has a terminal record and whose streams have ended.
/// `at_prompt` clears the prompt line before the first relayed byte. Returns `Ok(true)`
/// when anything was printed, so the caller redraws its prompt; the output then always
/// ends a line. Output of a job is only relayed here: while a foreground command runs,
/// a chatty job blocks on its full stream until the next prompt.
pub fn relay(at_prompt: bool) -> Result<bool, Status> {
    let mut chunk = ostd::session::Scrub::<512>::new();
    let mut line = LineState::default();
    let mut jobs = JOBS.lock();
    for job in jobs.iter_mut().filter(|job| job.status.is_none()) {
        for diagnostic in [false, true] {
            let slot = if diagnostic {
                &mut job.errors
            } else {
                &mut job.output
            };
            for _ in 0..CHUNKS_PER_TURN {
                let Some(reader) = *slot else { break };
                match reader.read(&mut chunk, 0) {
                    Ok(0) => break,
                    Ok(count) => {
                        if at_prompt && !line.printed {
                            terminal_stdout(b"\r\x1b[2K")?;
                        }
                        let bytes = &chunk[..count];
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
        let record = job.child.as_ref().map(PipeChild::query);
        match record {
            Some(Ok(record)) if record.is_terminal() => {
                let streams_open = job.output.is_some() || job.errors.is_some();
                // Kernel-stopped (killed) children have no writer left either; a child
                // that exited normally is reaped once its last bytes were relayed.
                if !streams_open || record.reason != 0 {
                    let status = crate::typed::reaped_status(
                        Some(record.exit_code),
                        record.reason,
                        job.killed,
                    );
                    finish(job, status, at_prompt, &mut line)?;
                }
            }
            Some(Ok(_)) | Some(Err(Status::WouldBlock | Status::TimedOut)) => {}
            Some(Err(status)) => {
                let _ = ostd::syscall::sys_log(&alloc::format!(
                    "shell: background job {} status unavailable: {:?}\n",
                    job.jid,
                    status
                ));
                let status = crate::typed::reaped_status(None, 0, job.killed);
                finish(job, status, at_prompt, &mut line)?;
            }
            None => finish(job, 125, at_prompt, &mut line)?,
        }
    }
    drop(jobs);
    if line.printed && !line.at_line_start {
        terminal_stdout(b"\n")?;
    }
    Ok(line.printed)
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
pub fn shutdown() {
    let mut jobs = core::mem::take(&mut *JOBS.lock());
    for job in jobs.iter_mut() {
        if let Some(pipeline) = job.pipeline.as_ref() {
            let _ = pipeline.cancel(KILL_REASON);
        }
        if let Some(child) = job.child.as_ref() {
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
    fn done_notices_carry_the_status_only_on_failure() {
        assert_eq!(done_line(1, "httpd", 0), "[1] Done  httpd");
        assert_eq!(done_line(2, "p03-filter", 130), "[2] Exit 130  p03-filter");
    }
}
