//! Connection protocol (RFC 4254), reachable only in `ActiveSession`: one `session`
//! channel that hosts a real `cellbox sh` (`shell`), one command line (`exec`) or, in a
//! build with the dev feature `dev-sshd-sftp`, the `sftp` subsystem.
//!
//! This module is pure protocol: it never talks to the shell. Requests that need the
//! shell become [`ShellAction`]s the reactor drains with [`SshSession::take_actions`];
//! the reactor answers a launch with [`SshSession::start_result`], feeds the shell's
//! output back through [`SshSession::queue_output`] and ends the channel with
//! [`SshSession::finish`]. Channel messages before `CHANNEL_OPEN`, or for another
//! channel number, are protocol errors.
//!
//! Flow control: inbound data is acknowledged with `WINDOW_ADJUST` once half the
//! advertised window is used; outbound data never exceeds the client's window or
//! maximum packet, and is held (bounded by [`OUTPUT_LIMIT`]) until the client opens it.

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::session::{SessionPhase, SshSession};
use crate::ssh_packet::{
    PacketReader, PacketWriter, SSH_MSG_CHANNEL_CLOSE, SSH_MSG_CHANNEL_DATA, SSH_MSG_CHANNEL_EOF,
    SSH_MSG_CHANNEL_EXTENDED_DATA, SSH_MSG_CHANNEL_FAILURE, SSH_MSG_CHANNEL_OPEN,
    SSH_MSG_CHANNEL_OPEN_CONFIRMATION, SSH_MSG_CHANNEL_OPEN_FAILURE, SSH_MSG_CHANNEL_REQUEST,
    SSH_MSG_CHANNEL_SUCCESS, SSH_MSG_CHANNEL_WINDOW_ADJUST, SSH_MSG_GLOBAL_REQUEST,
    SSH_MSG_REQUEST_FAILURE,
};

/// Our number for the single channel.
const SERVER_CHANNEL: u32 = 0;
/// Receive window we advertise and top up.
pub const WINDOW: u32 = 2_000_000;
const MAX_PACKET: u32 = 32768;
/// Largest `CHANNEL_DATA` string sent, below the 32 KiB every client accepts.
const DATA_CHUNK: usize = 16 * 1024;
/// Shell output held for the client's window; the reactor stops draining the shell
/// while it is full.
pub const OUTPUT_LIMIT: usize = 64 * 1024;
/// Longest `exec` command line passed as the shell's launch argv (`sh`, `-c`, LINE),
/// which the launch context bounds at 512 bytes. A longer one starts `sh -s` and reaches
/// the shell as the first bracketed paste of its input (`remote`).
pub const ARGV_COMMAND: usize = 480;
/// Longest `exec` command line: the dev flavour (`dev-sshd-sftp`) takes up to 32 KiB
/// through `sh -s` (below the 64 KiB paste bound and the 35000-byte packet); otherwise
/// only what fits argv.
pub const MAX_COMMAND: usize = if cfg!(feature = "dev-sshd-sftp") {
    32 * 1024
} else {
    ARGV_COMMAND
};
/// Terminal size of an `exec` without `pty-req`.
pub const DEFAULT_ROWS: u16 = 24;
pub const DEFAULT_COLS: u16 = 80;
/// RFC 4254 §5.1 `SSH_OPEN_*` reasons.
const OPEN_ADMINISTRATIVELY_PROHIBITED: u32 = 1;
const OPEN_UNKNOWN_CHANNEL_TYPE: u32 = 3;
/// RFC 4254 §5.2 `SSH_EXTENDED_DATA_STDERR`.
const EXTENDED_STDERR: u32 = 1;

const MALFORMED: &str = "malformed connection message";

/// What the reactor must do to the hosted shell, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellAction {
    /// Launch `cellbox sh` (`command: None`) or `cellbox sh -c COMMAND`, then answer
    /// with [`SshSession::start_result`].
    Start {
        command: Option<String>,
        rows: u16,
        cols: u16,
        /// The client sent `pty-req`: input is keystrokes. Without it an `exec`'s input
        /// is its command's stdin.
        pty: bool,
    },
    /// Start the `sftp` subsystem, then answer with [`SshSession::start_result`]. The
    /// channel carries raw protocol bytes both ways, never translated.
    StartSftp,
    /// Terminal bytes typed by the client (subsystem bytes for `sftp`).
    Input(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
    },
    /// The client sent `CHANNEL_EOF`: end the shell's input.
    EndInput,
    /// The channel is gone: stop the shell.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Open, no `shell`/`exec` yet.
    Idle,
    /// `Start` emitted; `want_reply` of the request awaiting [`SshSession::start_result`].
    Starting {
        want_reply: bool,
    },
    Running,
    /// The shell ended; the trailer follows once the held output is sent.
    Finishing {
        code: Option<i32>,
    },
    /// `CHANNEL_CLOSE` sent.
    Closed,
}

pub struct Channel {
    client_id: u32,
    pub(crate) open: bool,
    stage: Stage,
    /// Size from `pty-req`; `None` for a channel without a terminal.
    pty: Option<(u16, u16)>,
    client_window: u64,
    client_max_packet: usize,
    /// Inbound data bytes since the last `WINDOW_ADJUST`.
    received: u32,
    /// Held output: `(stderr, bytes)`.
    pending: VecDeque<(bool, Vec<u8>)>,
    pending_len: usize,
    /// Per stream: the last byte sent was `\r` (pty newline translation).
    last_cr: [bool; 2],
    actions: Vec<ShellAction>,
}

impl Channel {
    pub fn new() -> Self {
        Self {
            client_id: 0,
            open: false,
            stage: Stage::Idle,
            pty: None,
            client_window: 0,
            client_max_packet: 0,
            received: 0,
            pending: VecDeque::new(),
            pending_len: 0,
            last_cr: [false; 2],
            actions: Vec::new(),
        }
    }
}

/// A terminal size the input owner accepts: zero means the default, larger values
/// are clamped to its bounds (rows ≤ 256, cols ≤ 512, cells ≤ 131072).
pub fn fit_size(rows: u32, cols: u32) -> (u16, u16) {
    let rows = if rows == 0 {
        DEFAULT_ROWS as u32
    } else {
        rows.min(256)
    };
    let mut cols = if cols == 0 {
        DEFAULT_COLS as u32
    } else {
        cols.min(512)
    };
    if rows * cols > 131_072 {
        cols = 131_072 / rows;
    }
    (rows as u16, cols as u16)
}

/// A pty's output newline translation (`onlcr`): a `\n` not preceded by `\r` becomes
/// `\r\n`. `last_cr` carries the state across chunks.
pub fn onlcr(bytes: &[u8], last_cr: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8);
    for &b in bytes {
        if b == b'\n' && !*last_cr {
            out.push(b'\r');
        }
        out.push(b);
        *last_cr = b == b'\r';
    }
    out
}

impl SshSession {
    pub(crate) fn connection_message(
        &mut self,
        msg: u8,
        body: &[u8],
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut r = PacketReader::new(body);
        match msg {
            SSH_MSG_GLOBAL_REQUEST => {
                r.read_string().ok_or(MALFORMED)?;
                let want_reply = r.read_bool().ok_or(MALFORMED)?;
                Ok(if want_reply {
                    vec![vec![SSH_MSG_REQUEST_FAILURE]]
                } else {
                    Vec::new()
                })
            }
            SSH_MSG_CHANNEL_OPEN => self.channel_open(&mut r),
            SSH_MSG_CHANNEL_WINDOW_ADJUST
            | SSH_MSG_CHANNEL_DATA
            | SSH_MSG_CHANNEL_EXTENDED_DATA
            | SSH_MSG_CHANNEL_EOF
            | SSH_MSG_CHANNEL_CLOSE
            | SSH_MSG_CHANNEL_REQUEST => {
                if !self.channel.open {
                    return Err("no open channel");
                }
                if r.read_u32().ok_or(MALFORMED)? != SERVER_CHANNEL {
                    return Err("unknown channel");
                }
                self.channel_message(msg, &mut r)
            }
            _ => Err("message not allowed in this phase"),
        }
    }

    fn channel_open(&mut self, r: &mut PacketReader) -> Result<Vec<Vec<u8>>, &'static str> {
        let kind = r.read_string().ok_or(MALFORMED)?;
        let sender = r.read_u32().ok_or(MALFORMED)?;
        let window = r.read_u32().ok_or(MALFORMED)?;
        let max_packet = r.read_u32().ok_or(MALFORMED)?;
        let mut w = PacketWriter::new();
        if kind != b"session" || self.channel.open {
            let reason = if kind != b"session" {
                OPEN_UNKNOWN_CHANNEL_TYPE
            } else {
                OPEN_ADMINISTRATIVELY_PROHIBITED
            };
            w.write_byte(SSH_MSG_CHANNEL_OPEN_FAILURE);
            w.write_u32(sender);
            w.write_u32(reason);
            w.write_string(b"one session channel only");
            w.write_string(b"");
            return Ok(vec![w.as_slice().to_vec()]);
        }
        let channel = &mut self.channel;
        channel.client_id = sender;
        channel.open = true;
        channel.client_window = u64::from(window);
        // Room for the CHANNEL_DATA header (1 + 4 + 4 bytes) inside the client's packet.
        channel.client_max_packet = (max_packet as usize)
            .saturating_sub(64)
            .clamp(1, DATA_CHUNK);
        w.write_byte(SSH_MSG_CHANNEL_OPEN_CONFIRMATION);
        w.write_u32(sender);
        w.write_u32(SERVER_CHANNEL);
        w.write_u32(WINDOW);
        w.write_u32(MAX_PACKET);
        Ok(vec![w.as_slice().to_vec()])
    }

    fn channel_message(
        &mut self,
        msg: u8,
        r: &mut PacketReader,
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut out = Vec::new();
        match msg {
            SSH_MSG_CHANNEL_REQUEST => self.channel_request(r, &mut out)?,
            SSH_MSG_CHANNEL_DATA | SSH_MSG_CHANNEL_EXTENDED_DATA => {
                if msg == SSH_MSG_CHANNEL_EXTENDED_DATA {
                    r.read_u32().ok_or(MALFORMED)?;
                }
                let data = r.read_string().ok_or(MALFORMED)?;
                self.window_used(data.len(), &mut out);
                // Client stderr is not a terminal stream; only typed data reaches the shell.
                let live = matches!(self.channel.stage, Stage::Starting { .. } | Stage::Running);
                if msg == SSH_MSG_CHANNEL_DATA && live && !data.is_empty() {
                    self.channel.actions.push(ShellAction::Input(data.to_vec()));
                }
            }
            SSH_MSG_CHANNEL_WINDOW_ADJUST => {
                let add = r.read_u32().ok_or(MALFORMED)?;
                // RFC 4254 §5.2: the window never exceeds 2^32 - 1.
                self.channel.client_window =
                    (self.channel.client_window + u64::from(add)).min(u64::from(u32::MAX));
                self.flush(&mut out);
            }
            SSH_MSG_CHANNEL_EOF => {
                if matches!(self.channel.stage, Stage::Starting { .. } | Stage::Running) {
                    self.channel.actions.push(ShellAction::EndInput);
                }
            }
            SSH_MSG_CHANNEL_CLOSE => {
                if self.channel.stage != Stage::Closed {
                    out.push(self.with_channel(SSH_MSG_CHANNEL_CLOSE));
                }
                if !matches!(self.channel.stage, Stage::Idle | Stage::Closed) {
                    self.channel.actions.push(ShellAction::Close);
                }
                self.channel.stage = Stage::Closed;
                self.phase = SessionPhase::Closed;
            }
            _ => {}
        }
        Ok(out)
    }

    fn channel_request(
        &mut self,
        r: &mut PacketReader,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        let request = r.read_string().ok_or(MALFORMED)?;
        let want_reply = r.read_bool().ok_or(MALFORMED)?;
        let idle = self.channel.stage == Stage::Idle;
        let accepted = match request {
            b"pty-req" if idle => {
                r.read_string().ok_or(MALFORMED)?; // TERM
                let cols = r.read_u32().ok_or(MALFORMED)?;
                let rows = r.read_u32().ok_or(MALFORMED)?;
                r.read_u32().ok_or(MALFORMED)?; // width px
                r.read_u32().ok_or(MALFORMED)?; // height px
                r.read_string().ok_or(MALFORMED)?; // modes
                self.channel.pty = Some(fit_size(rows, cols));
                true
            }
            b"window-change" => {
                let cols = r.read_u32().ok_or(MALFORMED)?;
                let rows = r.read_u32().ok_or(MALFORMED)?;
                let (rows, cols) = fit_size(rows, cols);
                if self.channel.pty.is_some() {
                    self.channel.pty = Some((rows, cols));
                }
                if matches!(self.channel.stage, Stage::Starting { .. } | Stage::Running) {
                    self.channel
                        .actions
                        .push(ShellAction::Resize { rows, cols });
                }
                // RFC 4254 §6.7: no reply.
                return Ok(());
            }
            b"shell" if idle => {
                self.start(None, want_reply);
                return Ok(());
            }
            b"exec" if idle => {
                let command = r.read_utf8_string().ok_or(MALFORMED)?.trim();
                // A line past argv travels as a paste: refuse what a paste cannot carry
                // (control bytes other than tab and line ends) now, not in the shell.
                let pasteable = command.len() <= ARGV_COMMAND
                    || wire::session::validate_paste(command.as_bytes()).is_ok();
                if command.is_empty() || command.len() > MAX_COMMAND || !pasteable {
                    false
                } else {
                    self.start(Some(String::from(command)), want_reply);
                    return Ok(());
                }
            }
            b"subsystem" if idle && cfg!(feature = "dev-sshd-sftp") => {
                if r.read_string().ok_or(MALFORMED)? == b"sftp" {
                    // Binary protocol: no pty translation even after a `pty-req`.
                    self.channel.pty = None;
                    self.channel.stage = Stage::Starting { want_reply };
                    self.channel.actions.push(ShellAction::StartSftp);
                    return Ok(());
                }
                false
            }
            // env, x11-req, other subsystems (sftp without the dev feature), signal,
            // auth-agent-req…: refused.
            _ => false,
        };
        if want_reply {
            out.push(self.with_channel(if accepted {
                SSH_MSG_CHANNEL_SUCCESS
            } else {
                SSH_MSG_CHANNEL_FAILURE
            }));
        }
        Ok(())
    }

    fn start(&mut self, command: Option<String>, want_reply: bool) {
        let (rows, cols) = self.channel.pty.unwrap_or((DEFAULT_ROWS, DEFAULT_COLS));
        self.channel.stage = Stage::Starting { want_reply };
        self.channel.actions.push(ShellAction::Start {
            command,
            rows,
            cols,
            pty: self.channel.pty.is_some(),
        });
    }

    /// Top the receive window up once half of it was used.
    fn window_used(&mut self, n: usize, out: &mut Vec<Vec<u8>>) {
        self.channel.received = self.channel.received.saturating_add(n as u32);
        if self.channel.received >= WINDOW / 2 {
            let mut w = PacketWriter::new();
            w.write_byte(SSH_MSG_CHANNEL_WINDOW_ADJUST);
            w.write_u32(self.channel.client_id);
            w.write_u32(self.channel.received);
            out.push(w.as_slice().to_vec());
            self.channel.received = 0;
        }
    }

    /// The shell actions the last inbound bytes asked for, in order.
    pub fn take_actions(&mut self) -> Vec<ShellAction> {
        core::mem::take(&mut self.channel.actions)
    }

    /// Answer the pending `shell`/`exec`: the launch succeeded (`Running`) or it did not
    /// (`CHANNEL_FAILURE` when a reply was wanted, then the channel closes with status 127).
    pub fn start_result(&mut self, ok: bool) -> Vec<u8> {
        let Stage::Starting { want_reply } = self.channel.stage else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if want_reply {
            out.push(self.with_channel(if ok {
                SSH_MSG_CHANNEL_SUCCESS
            } else {
                SSH_MSG_CHANNEL_FAILURE
            }));
        }
        if ok {
            self.channel.stage = Stage::Running;
        } else {
            let message: &[u8] =
                b"sshd: cannot start /bin/cellbox (dev-sshd-shell kernel needed)\r\n";
            self.channel.stage = Stage::Running;
            self.hold(true, message.to_vec());
            self.channel.stage = Stage::Finishing { code: Some(127) };
            self.flush(&mut out);
        }
        self.seal(&out)
    }

    /// Output bytes the shell may still deliver now (0 when no shell runs or the held
    /// output is full).
    pub fn output_room(&self) -> usize {
        match self.channel.stage {
            Stage::Running => OUTPUT_LIMIT.saturating_sub(self.channel.pending_len),
            _ => 0,
        }
    }

    /// Queue shell output (`stderr`: the diagnostic stream) and send what the client's
    /// window admits.
    pub fn queue_output(&mut self, stderr: bool, bytes: &[u8]) -> Vec<u8> {
        if self.channel.stage != Stage::Running || bytes.is_empty() {
            return Vec::new();
        }
        let bytes = match self.channel.pty {
            Some(_) => onlcr(bytes, &mut self.channel.last_cr[stderr as usize]),
            None => bytes.to_vec(),
        };
        self.hold(stderr, bytes);
        let mut out = Vec::new();
        self.flush(&mut out);
        self.seal(&out)
    }

    /// The shell ended (`code`: its exit status, `None` when cancelled or faulted).
    /// The trailer (`exit-status`/`exit-signal`, EOF, CLOSE) follows the held output.
    pub fn finish(&mut self, code: Option<i32>) -> Vec<u8> {
        if !matches!(self.channel.stage, Stage::Running | Stage::Starting { .. }) {
            return Vec::new();
        }
        self.channel.stage = Stage::Finishing { code };
        let mut out = Vec::new();
        self.flush(&mut out);
        self.seal(&out)
    }

    fn hold(&mut self, stderr: bool, bytes: Vec<u8>) {
        self.channel.pending_len += bytes.len();
        self.channel.pending.push_back((stderr, bytes));
    }

    /// Send held output within the client's window; after the last byte of a finished
    /// shell, the trailer.
    fn flush(&mut self, out: &mut Vec<Vec<u8>>) {
        let chunk_max = self.channel.client_max_packet.max(1);
        while let Some((stderr, bytes)) = self.channel.pending.front_mut() {
            let allowed = (self.channel.client_window as usize).min(chunk_max);
            if allowed == 0 {
                return;
            }
            let n = bytes.len().min(allowed);
            let mut w = PacketWriter::new();
            if *stderr {
                w.write_byte(SSH_MSG_CHANNEL_EXTENDED_DATA);
                w.write_u32(self.channel.client_id);
                w.write_u32(EXTENDED_STDERR);
            } else {
                w.write_byte(SSH_MSG_CHANNEL_DATA);
                w.write_u32(self.channel.client_id);
            }
            w.write_string(&bytes[..n]);
            out.push(w.as_slice().to_vec());
            bytes.drain(..n);
            if bytes.is_empty() {
                self.channel.pending.pop_front();
            }
            self.channel.pending_len -= n;
            self.channel.client_window -= n as u64;
        }
        if let Stage::Finishing { code } = self.channel.stage {
            out.push(self.exit_request(code));
            out.push(self.with_channel(SSH_MSG_CHANNEL_EOF));
            out.push(self.with_channel(SSH_MSG_CHANNEL_CLOSE));
            self.channel.stage = Stage::Closed;
            self.phase = SessionPhase::Closed;
        }
    }

    /// RFC 4254 §6.10: `exit-status` for a shell that ended by itself, else
    /// `exit-signal KILL`.
    fn exit_request(&self, code: Option<i32>) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.write_byte(SSH_MSG_CHANNEL_REQUEST);
        w.write_u32(self.channel.client_id);
        match code {
            Some(code) => {
                w.write_string(b"exit-status");
                w.write_bool(false);
                w.write_u32(code as u32);
            }
            None => {
                w.write_string(b"exit-signal");
                w.write_bool(false);
                w.write_string(b"KILL");
                w.write_bool(false);
                w.write_string(b"shell cancelled");
                w.write_string(b"");
            }
        }
        w.as_slice().to_vec()
    }

    fn with_channel(&self, msg: u8) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.write_byte(msg);
        w.write_u32(self.channel.client_id);
        w.as_slice().to_vec()
    }

    /// Encrypt outbound payloads for the wire.
    fn seal(&mut self, payloads: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for payload in payloads {
            out.extend_from_slice(&self.cipher.pack_outbound(payload));
        }
        out
    }
}

#[cfg(test)]
mod tests;
