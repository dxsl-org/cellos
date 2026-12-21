//! The TCP side: listen on :22, serve up to [`MAX_CLIENTS`] connections at once, and
//! pump each one's hosted shell (`remote`) or, with `dev-sshd-sftp`, its SFTP server
//! between the socket and the session channel.

extern crate alloc;
use alloc::vec::Vec;

use abi::syscall::service;
use ed25519_compact::KeyPair;
use ostd::service::provider_tid;
use ostd::syscall::{sys_get_time_ms, sys_yield};
use wire::ipc::{NetRequest, NetResponse, IPC_BUF_SIZE};

use crate::connection::ShellAction;
use crate::remote::Remote;
use crate::session::{SessionPhase, SshSession};
use crate::{authorized_keys, kex, log, log2, LOGIN_GRACE_MS};

const SSH_PORT: u16 = 22;
const RECV_CHUNK: u32 = 2048;
/// Output drained from the shell per reactor turn and stream.
const DRAIN_TURN: usize = 4096;
/// Connections served at once. The dev flavour (`dev-sshd-sftp`, never in a canonical
/// or release image) takes 4, so a second terminal can follow a log or copy files
/// while the first one works; otherwise one. Each costs at most about 0.5 MiB of the
/// 6 MiB heap (SFTP inbox 256 KiB + reply 33 KiB, channel output 64 KiB, one packet
/// 64 KiB) and one shell (an input-service frontend: 8 per holder, so 4 fit).
pub const MAX_CLIENTS: usize = if cfg!(feature = "dev-sshd-sftp") {
    4
} else {
    1
};

struct Net {
    tid: usize,
    req: [u8; IPC_BUF_SIZE],
    resp: [u8; IPC_BUF_SIZE],
}

impl Net {
    fn call(&mut self, request: &NetRequest<'_>) -> Result<NetResponse<'_>, ()> {
        ostd::ipc::service_call_typed::<NetRequest<'_>, NetResponse<'_>>(
            self.tid,
            request,
            &mut self.req,
            &mut self.resp,
        )
        .map_err(|_| ())
    }

    fn send(&mut self, cap_id: u32, bytes: &[u8]) {
        for data in bytes.chunks(RECV_CHUNK as usize) {
            let _ = self.call(&NetRequest::TcpSend { cap_id, data });
        }
    }

    fn close(&mut self, cap_id: u32) {
        let _ = self.call(&NetRequest::TcpClose { cap_id });
    }
}

fn now_ms() -> u64 {
    sys_get_time_ms().unwrap_or(0)
}

/// The SFTP server of a `subsystem sftp` channel and the VFS it works on.
#[cfg(feature = "dev-sshd-sftp")]
struct Sftp {
    server: crate::sftp::Server,
    fs: crate::sftp_vfs::VfsFs,
}
#[cfg(not(feature = "dev-sshd-sftp"))]
type Sftp = core::convert::Infallible;

struct Client {
    cap: u32,
    session: SshSession,
    accepted_ms: u64,
    remote: Option<Remote>,
    sftp: Option<Sftp>,
}

impl Client {
    /// Carry out the channel's shell actions; returns the bytes to send.
    fn apply_actions(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        for action in self.session.take_actions() {
            match action {
                ShellAction::Start {
                    command,
                    rows,
                    cols,
                    pty,
                } => match Remote::start(command.as_deref(), rows, cols, pty) {
                    Ok(remote) => {
                        log(if command.is_some() {
                            "[sshd] exec: cellbox sh -c started"
                        } else {
                            "[sshd] shell: cellbox sh started"
                        });
                        self.remote = Some(remote);
                        out.extend(self.session.start_result(true));
                    }
                    Err(status) => {
                        log2("[sshd] cannot start /bin/cellbox: ", status_name(status));
                        out.extend(self.session.start_result(false));
                    }
                },
                ShellAction::StartSftp => {
                    #[cfg(feature = "dev-sshd-sftp")]
                    {
                        log("[sshd] subsystem: sftp started");
                        self.sftp = Some(Sftp {
                            server: crate::sftp::Server::new(),
                            fs: crate::sftp_vfs::VfsFs::new(),
                        });
                        out.extend(self.session.start_result(true));
                    }
                    #[cfg(not(feature = "dev-sshd-sftp"))]
                    out.extend(self.session.start_result(false));
                }
                ShellAction::Input(bytes) => {
                    if let Some(remote) = self.remote.as_mut() {
                        remote.input(&bytes);
                    }
                    #[cfg(feature = "dev-sshd-sftp")]
                    if let Some(sftp) = self.sftp.as_mut() {
                        sftp.server.feed(&bytes);
                    }
                }
                ShellAction::Resize { rows, cols } => {
                    if let Some(remote) = self.remote.as_mut() {
                        remote.resize(rows, cols);
                    }
                }
                ShellAction::EndInput => {
                    if let Some(remote) = self.remote.as_mut() {
                        remote.end_input();
                    }
                    // The sftp client is done once its input ends; answer what is
                    // buffered, then close the channel with status 0.
                    #[cfg(feature = "dev-sshd-sftp")]
                    if let Some(mut sftp) = self.sftp.take() {
                        let room = self.session.output_room();
                        if let Ok(reply) = sftp.server.step(&mut sftp.fs, room) {
                            out.extend(self.session.queue_output(false, &reply));
                        }
                        sftp.server.close(&mut sftp.fs);
                        out.extend(self.session.finish(Some(0)));
                    }
                }
                ShellAction::Close => {
                    if let Some(remote) = self.remote.take() {
                        remote.close();
                    }
                    self.close_sftp();
                }
            }
        }
        out
    }

    /// Answer the buffered SFTP requests the channel has room for; a protocol violation
    /// ends the channel with status 1.
    #[cfg(feature = "dev-sshd-sftp")]
    fn pump_sftp(&mut self) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        let Some(sftp) = self.sftp.as_mut() else {
            return (out, false);
        };
        if sftp.server.idle() {
            return (out, false);
        }
        match sftp.server.step(&mut sftp.fs, self.session.output_room()) {
            Ok(reply) if reply.is_empty() => return (out, false),
            Ok(reply) => out.extend(self.session.queue_output(false, &reply)),
            Err(crate::sftp::Fatal(why)) => {
                log2("[sshd] sftp: ", why);
                self.close_sftp();
                out.extend(self.session.finish(Some(1)));
            }
        }
        (out, true)
    }

    fn close_sftp(&mut self) {
        #[cfg(feature = "dev-sshd-sftp")]
        if let Some(mut sftp) = self.sftp.take() {
            sftp.server.close(&mut sftp.fs);
        }
        #[cfg(not(feature = "dev-sshd-sftp"))]
        self.sftp.take();
    }

    /// Move input into the shell and its output into the channel; report the exit.
    /// Returns the bytes to send and whether anything moved.
    fn pump_shell(&mut self) -> (Vec<u8>, bool) {
        #[cfg(feature = "dev-sshd-sftp")]
        if self.sftp.is_some() {
            return self.pump_sftp();
        }
        let mut out = Vec::new();
        let Some(remote) = self.remote.as_mut() else {
            return (out, false);
        };
        let mut moved = remote.pump_input();
        let mut buf = [0u8; terminal_sdk::host::DRAIN_MAX];
        for stderr in [false, true] {
            let mut turn = 0;
            while turn < DRAIN_TURN {
                let room = self.session.output_room().min(buf.len());
                if room == 0 {
                    break;
                }
                let n = remote.drain(stderr, &mut buf[..room]);
                if n == 0 {
                    break;
                }
                out.extend(self.session.queue_output(stderr, &buf[..n]));
                turn += n;
                moved = true;
            }
        }
        // Report the exit only after the rings were drained once more: output written
        // before the exit stays drainable.
        if !moved {
            if let Some(code) = remote.poll_exit() {
                let mut tail = [0u8; terminal_sdk::host::DRAIN_MAX];
                for stderr in [false, true] {
                    loop {
                        let n = remote.drain(stderr, &mut tail);
                        if n == 0 {
                            break;
                        }
                        out.extend(self.session.queue_output(stderr, &tail[..n]));
                    }
                }
                out.extend(self.session.finish(code));
                if let Some(remote) = self.remote.take() {
                    remote.close();
                }
                moved = true;
            }
        }
        (out, moved)
    }

    fn accepts_input(&self) -> bool {
        #[cfg(feature = "dev-sshd-sftp")]
        if let Some(sftp) = self.sftp.as_ref() {
            return sftp.server.accepts_input();
        }
        self.remote.as_ref().is_none_or(Remote::accepts_input)
    }

    fn shutdown(&mut self) {
        if let Some(remote) = self.remote.take() {
            remote.close();
        }
        self.close_sftp();
    }
}

fn status_name(status: terminal_sdk::Status) -> &'static str {
    use terminal_sdk::Status;
    match status {
        Status::Denied => {
            "denied (no sshd -> /bin/cellbox launch edge: kernel without dev-sshd-shell?)"
        }
        Status::Unsupported => "unsupported (input owner refuses Ssh frontends)",
        Status::NotFound => "not found",
        Status::TimedOut => "timed out waiting for the shell to attach",
        Status::Eof => "the shell ended before attaching",
        _ => "failed",
    }
}

pub fn run(host_key: KeyPair) -> ! {
    let tid = loop {
        if let Some(tid) = provider_tid(service::NET) {
            break tid;
        }
        sys_yield();
    };
    let mut net = Net {
        tid,
        req: [0; IPC_BUF_SIZE],
        resp: [0; IPC_BUF_SIZE],
    };
    let listen_cap = loop {
        match net.call(&NetRequest::TcpListen { port: SSH_PORT }) {
            Ok(NetResponse::CapId(cap)) => {
                log("[sshd] TCP listener active on 0.0.0.0:22");
                break cap;
            }
            Ok(NetResponse::Err(code)) if code == wire::proto::net::NetError::AddrInUse as u8 => {
                log("[sshd] port 22 already in use (another sshd is running)");
                ostd::syscall::sys_exit(1);
            }
            _ => sys_yield(),
        }
    };

    let mut clients: Vec<Client> = Vec::new();
    loop {
        let mut work_done = false;

        if clients.len() < MAX_CLIENTS {
            if let Ok(NetResponse::CapId(cap)) =
                net.call(&NetRequest::TcpAccept { cap_id: listen_cap })
            {
                if !crate::control::is_enabled_vfs() {
                    log("[sshd] connection refused: sshd is disabled");
                    net.close(cap);
                    work_done = true;
                } else {
                    log("[sshd] client connected");
                    // Re-read per connection so a key added or removed takes effect
                    // for the next login without a restart.
                    let session = SshSession::new(
                        host_key.clone(),
                        kex::kernel_entropy,
                        authorized_keys::load(),
                    );
                    net.send(cap, session.initial_outbound());
                    clients.push(Client {
                        cap,
                        session,
                        accepted_ms: now_ms(),
                        remote: None,
                        sftp: None,
                    });
                    work_done = true;
                }
            }
        }

        let mut i = 0;
        while i < clients.len() {
            let (moved, done) = serve(&mut net, &mut clients[i]);
            work_done |= moved;
            if done {
                let mut client = clients.swap_remove(i);
                client.shutdown();
                net.close(client.cap);
                work_done = true;
            } else {
                i += 1;
            }
        }
        if !work_done {
            sys_yield();
        }
    }
}

/// One reactor turn of one connection: read what the client sent, pump its shell or
/// SFTP server, enforce the login grace time. Returns whether anything moved and
/// whether the connection is over.
fn serve(net: &mut Net, client: &mut Client) -> (bool, bool) {
    let cap = client.cap;
    let mut work_done = false;
    let mut done = false;
    if client.accepts_input() {
        match net.call(&NetRequest::TcpRecv {
            cap_id: cap,
            buf_len: RECV_CHUNK,
        }) {
            Ok(NetResponse::Data(chunk)) if !chunk.is_empty() => {
                work_done = true;
                let mut outbound = client.session.process_incoming(chunk);
                outbound.extend(client.apply_actions());
                net.send(cap, &outbound);
            }
            Ok(NetResponse::Eof) | Ok(NetResponse::Err(_)) | Err(_) => {
                log("[sshd] client disconnected");
                done = true;
            }
            _ => {}
        }
    }
    if !done {
        let (outbound, moved) = client.pump_shell();
        if !outbound.is_empty() {
            net.send(cap, &outbound);
        }
        work_done |= moved;
        done = client.session.phase == SessionPhase::Closed;
    }
    if !done
        && !client.session.is_authenticated()
        && now_ms().saturating_sub(client.accepted_ms) > LOGIN_GRACE_MS
    {
        log("[sshd] login grace time expired");
        done = true;
    }
    (work_done, done)
}
