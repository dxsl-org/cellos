//! The shell a session channel hosts: a [`FrontendHost`] of the Ssh kind running the
//! real `/bin/cellbox sh` (or `sh -c LINE` for `exec`; `sh -s` with LINE as the first
//! bracketed paste when LINE is longer than the launch argv holds). The SSH client's
//! terminal bytes are decoded into the same logical keys and text the GUI Terminal
//! submits; the shell's two output rings are drained back into the channel by the reactor.
//!
//! Needs a kernel built with `dev-sshd-shell` (the `sshd -> /bin/cellbox` edge); without
//! it [`Remote::start`] fails and the channel reports exit status 127.

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use terminal_sdk::{ChildPoll, Decoder, FrontendHost, FrontendState, KeyAction, Status};

const SHELL: &str = "/bin/cellbox";
/// Time the shell has to create its session for this frontend.
const ATTACH_MS: u64 = 10_000;
/// Largest text batch one `SubmitEvents` carries.
const TEXT_BATCH: usize = 512;
/// Decoded input held while the shell's input queue is full; the reactor stops reading
/// the socket above it.
pub const INPUT_BACKLOG: usize = 256;

pub struct Remote {
    host: FrontendHost,
    decoder: Decoder,
    pending: VecDeque<KeyAction>,
    /// The client sent EOF; `end_input` follows the pending input.
    eof: bool,
    eof_sent: bool,
}

fn now_ns() -> u64 {
    ostd::session::monotonic_ns().unwrap_or(0)
}

impl Remote {
    /// Launch the shell and wait until it attached this frontend.
    pub fn start(command: Option<&str>, rows: u16, cols: u16) -> Result<Self, Status> {
        let mut host = FrontendHost::open_ssh(rows, cols)?;
        let mut pending = VecDeque::new();
        let launched = match command {
            Some(line) if line.len() <= crate::connection::ARGV_COMMAND => {
                host.launch(SHELL, &["sh", "-c", line], &[])
            }
            // Too long for argv: the line is the first input the shell reads, ahead of
            // anything the client sends on stdin.
            Some(line) => {
                pending.push_back(KeyAction::Paste(alloc::string::String::from(line)));
                host.launch(SHELL, &["sh", "-s"], &[])
            }
            None => host.launch(SHELL, &["sh"], &[]),
        };
        launched?;
        match host.wait_attached(ATTACH_MS) {
            Ok(()) => {}
            // A short `exec` can run and close its session between two polls: the shell
            // did start, its output is in the rings and `poll_exit` reports its status.
            Err(Status::Revoked) if host.state() == FrontendState::Closed => {}
            Err(status) => return Err(status),
        }
        Ok(Self {
            host,
            decoder: Decoder::new(),
            pending,
            eof: false,
            eof_sent: false,
        })
    }

    /// Whether the reactor may read more client input.
    pub fn accepts_input(&self) -> bool {
        self.pending.len() < INPUT_BACKLOG && !self.eof
    }

    /// Terminal bytes from the client. An undecodable sequence is dropped (the decoder
    /// resets), as a terminal would ignore it.
    pub fn input(&mut self, bytes: &[u8]) {
        let mut actions = Vec::new();
        let _ = self.decoder.feed(bytes, now_ns(), &mut actions);
        self.pending.extend(actions);
    }

    pub fn end_input(&mut self) {
        let mut actions = Vec::new();
        let _ = self.decoder.flush(&mut actions);
        self.pending.extend(actions);
        self.eof = true;
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let _ = self.host.resize(rows, cols);
    }

    /// Deliver held input until the shell's queue is full. Returns whether any moved.
    pub fn pump_input(&mut self) -> bool {
        let mut expired = Vec::new();
        if self
            .decoder
            .deadline_ns()
            .is_some_and(|deadline| now_ns() >= deadline)
        {
            let _ = self.decoder.expire(now_ns(), &mut expired);
            self.pending.extend(expired);
        }
        let mut moved = false;
        while let Some(mut action) = self.pending.pop_front() {
            if let KeyAction::Text(text) = &mut action {
                while let Some(KeyAction::Text(next)) = self.pending.front() {
                    if text.len() + next.len() > TEXT_BATCH {
                        break;
                    }
                    if let Some(KeyAction::Text(mut next)) = self.pending.pop_front() {
                        text.push_str(&next);
                        ostd::session::zeroize_string(&mut next);
                    }
                }
            }
            let result = match &action {
                KeyAction::Text(text) => self.host.submit_text(text),
                KeyAction::Paste(text) => self.host.submit_paste(text),
                KeyAction::Key { .. } => match action.key_fields() {
                    Ok((code, modifiers, pressed)) => {
                        self.host.submit_key(code, modifiers, pressed)
                    }
                    Err(_) => Ok(()),
                },
            };
            if result == Err(Status::WouldBlock) {
                self.pending.push_front(action);
                break;
            }
            // Delivered, or refused for good (a trust prompt, an unsupported key): either
            // way it is consumed, as a terminal's keystroke would be.
            action.scrub();
            moved = true;
        }
        if self.eof
            && !self.eof_sent
            && self.pending.is_empty()
            && self.host.end_input() != Err(Status::WouldBlock)
        {
            self.eof_sent = true;
            moved = true;
        }
        moved
    }

    /// Up to `out.len()` (≤ 512) bytes of the shell's stdout or stderr; 0 when none.
    pub fn drain(&mut self, stderr: bool, out: &mut [u8]) -> usize {
        let result = if stderr {
            self.host.drain_stderr(out)
        } else {
            self.host.drain_stdout(out)
        };
        result.unwrap_or(0)
    }

    /// `Some(code)` once the shell ended: its exit status, `None` inside when it was
    /// cancelled, faulted, or can no longer be observed.
    pub fn poll_exit(&mut self) -> Option<Option<i32>> {
        match self.host.poll_child() {
            Ok(ChildPoll::Running) => None,
            Ok(ChildPoll::Exited) => Some(self.host.exit_code()),
            Err(_) => Some(None),
        }
    }

    /// Cancel a live shell and release everything (bounded).
    pub fn close(mut self) {
        let _ = self.host.close();
        for action in self.pending.iter_mut() {
            action.scrub();
        }
    }
}
