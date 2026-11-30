//! Python's stdout and stderr: the caller's session streams, never the UART.
//!
//! `print()` reaches the callback one fragment at a time; fragments are
//! buffered and sent at each newline (and at [`FLUSH_AT`] bytes, and before
//! input is read), so a line costs one stream write. A write that cannot finish
//! within [`WRITE_TIMEOUT_NS`] (a stalled terminal) ends the cell with
//! [`STREAM_TIMEOUT_EXIT`]: an error after a partial write cannot be retried.

use std::borrow::Cow;

use monty_types::{MontyException, PrintWriterCallback};
use ostd::io::{OutputStream, ProcessOutput};

/// Exit status when a stream write times out (128 + SIGPIPE).
pub const STREAM_TIMEOUT_EXIT: usize = 141;
/// Budget of one stream write.
const WRITE_TIMEOUT_NS: u64 = 30_000_000_000;
/// Buffered bytes that force a write before the next newline.
const FLUSH_AT: usize = 4096;

pub struct Output {
    streams: ProcessOutput,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    /// The session's streams. `None` when the cell has no session (launched
    /// without a child context): there is nowhere to write.
    pub fn open(has_session: bool) -> Option<Self> {
        if !has_session {
            return None;
        }
        Some(Self {
            streams: ProcessOutput::read_own().ok()?,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }

    pub fn out(&mut self, text: &str) {
        self.stdout.extend_from_slice(text.as_bytes());
        if text.contains('\n') || self.stdout.len() >= FLUSH_AT {
            self.flush_stdout();
        }
    }

    pub fn err(&mut self, text: &str) {
        self.stderr.extend_from_slice(text.as_bytes());
        if text.contains('\n') || self.stderr.len() >= FLUSH_AT {
            self.flush_stderr();
        }
    }

    pub fn flush(&mut self) {
        self.flush_stdout();
        self.flush_stderr();
    }

    fn flush_stdout(&mut self) {
        send(self.streams.stdout(), &self.stdout);
        self.stdout.clear();
    }

    fn flush_stderr(&mut self) {
        send(self.streams.stderr(), &self.stderr);
        self.stderr.clear();
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.flush();
    }
}

fn send(stream: &OutputStream, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let deadline = ostd::session::monotonic_ns()
        .ok()
        .and_then(|now| now.checked_add(WRITE_TIMEOUT_NS))
        .filter(|deadline| *deadline != u64::MAX);
    match deadline {
        Some(deadline) if stream.write_all(bytes, deadline).is_ok() => {}
        _ => {
            ostd::io::println("[python] output stream write failed or timed out; exiting 141");
            ostd::syscall::sys_exit(STREAM_TIMEOUT_EXIT);
        }
    }
}

impl PrintWriterCallback for Output {
    fn stdout_write(&mut self, output: Cow<'_, str>) -> Result<(), MontyException> {
        self.out(&output);
        Ok(())
    }

    fn stdout_push(&mut self, end: char) -> Result<(), MontyException> {
        self.out(end.encode_utf8(&mut [0u8; 4]));
        Ok(())
    }

    fn stderr_write(&mut self, output: Cow<'_, str>) -> Result<(), MontyException> {
        self.err(&output);
        Ok(())
    }

    fn stderr_push(&mut self, end: char) -> Result<(), MontyException> {
        self.err(end.encode_utf8(&mut [0u8; 4]));
        Ok(())
    }
}
