//! Single-owner, bounded HTTP reactor. No operation may park this owner except the
//! timed IPC wait when there is no runnable connection work.
use crate::{
    handlers::{self, Response},
    net_ipc::{self, Op, RequestReadError},
    router::{self, Route},
};
use abi::dir_handles::ViDirHandle;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use ostd::ipc::{self, IpcSubmitError};
use ostd::service::provider_tid;
use ostd::syscall::sys_get_scheduler_ticks;
use wire::ipc::{net_ready, NetRequest, NetResponse, VfsRequest, VfsResponse, IPC_BUF_SIZE};
use wire::proto::vfs::VfsError;
use wire::vfs_file_handles::ViVfsFileHandle;

const STATIC_FILE_MAX_BYTES: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 257; // 256 held clients and one fast probe.
const MAX_OPERATIONS: usize = 48; // 64 IPC slots, reserve capacity for cleanup/readiness.
const MAX_BACKENDS: usize = 8;
const READ_TIMEOUT: u64 = 3_000; // 30 seconds (scheduler ticks are 10ms).
const BACKEND_TIMEOUT: u64 = 6_000;
const SEND_TIMEOUT: u64 = 3_000;
const CLOSE_TIMEOUT: u64 = 1_000;
const IDLE_TICKS: u64 = 2;
const TCP_CHUNK: usize = 2048;

/// Every client-named path resolves under this directory; nothing outside it is reachable
/// from the network (the VFS root and `/mnt/sd` are world-readable to httpd itself).
const WEB_ROOT: &str = "/www";

/// Map a client path (`/` or `/a/b`) to its location under [`WEB_ROOT`]; `None` for anything
/// that is not a plain absolute path of valid components.
fn web_path(relative: &str) -> Option<String> {
    let full = if relative == "/" {
        WEB_ROOT.to_string()
    } else {
        format!("{WEB_ROOT}{relative}")
    };
    wire::dir_name::validate_dir_path(full.as_bytes()).ok()?;
    Some(full)
}

fn push_interest(out: &mut [u8; 256 * 5], used: &mut usize, cap: u32, mask: u8) {
    if *used == out.len() {
        return;
    }
    out[*used..*used + 4].copy_from_slice(&cap.to_le_bytes());
    out[*used + 4] = mask;
    *used += 5;
}

#[derive(Clone, Copy)]
enum NetStep {
    Read,
    Write,
    Close,
}
#[derive(Clone, Copy)]
enum PendingKind {
    Network(NetStep),
    Backend,
}
#[derive(Clone, Copy)]
struct Pending {
    op: Op,
    kind: PendingKind,
}

struct Connection {
    cap: u32,
    phase: Phase,
    pending: Option<Pending>,
    ready: u8,
    deadline: u64,
    // Buffered only while receiving. 512 bytes initially, at most 4096.
    request: Vec<u8>,
    response: Option<Response>,
    sent_header: usize,
    sent_body: usize,
    disconnected: bool,
    close_retries: u8,
}

enum Phase {
    Reading,
    File(FileSession),
    Listing(String),
    #[cfg(target_os = "none")]
    Infer(InferSession),
    Writing,
    Closing,
}

struct FileSession {
    path: String,
    components: Vec<String>,
    dir_index: usize,
    dirs: Vec<ViDirHandle>,
    /// The cwd grant `dirs` starts from, when httpd was launched with one. It
    /// belongs to the launch, not to this session, so it is never closed here.
    grant: Option<ViDirHandle>,
    file: Option<ViVfsFileHandle>,
    bytes: Vec<u8>,
    stage: FileStep,
    outcome: u16,
    /// `/api/files` under a cwd grant: every component is a directory and the
    /// last one is listed (`ListAt`) instead of a file being read.
    list: bool,
}
#[derive(Clone, Copy)]
enum FileStep {
    Preflight,
    Root,
    Dir,
    Open,
    List,
    Stat,
    Read,
    CloseFile,
    CloseDir,
    Done,
}

/// `path` relative to the directory `cwd` (no leading `/`), or `None` when it
/// lies outside it.
fn below<'a>(cwd: &str, path: &'a str) -> Option<&'a str> {
    let rest = path.strip_prefix(cwd.trim_end_matches('/'))?;
    rest.strip_prefix('/')
}

impl FileSession {
    /// A session reading the absolute `path`. With a cwd grant `(handle, cwd)`
    /// the VFS has sealed this cell against path strings, so the file is reached
    /// by `OpenDir` down from the grant and must lie below `cwd`; without one the
    /// path is named directly.
    fn new(path: &str, cwd: Option<(ViDirHandle, &str)>) -> Result<Self, ()> {
        wire::dir_name::validate_dir_path(path.as_bytes()).map_err(|_| ())?;
        if path.starts_with("/srv") || path.starts_with("/etc") || path.starts_with("/.cellos") {
            return Err(());
        }
        let relative = match cwd {
            Some((_, cwd)) => below(cwd, path).ok_or(())?,
            None => &path[1..],
        };
        let components = relative
            .split('/')
            .map(|part| {
                wire::dir_name::validate_dir_component(part.as_bytes()).map(|_| part.to_string())
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ())?;
        if components.is_empty() {
            return Err(());
        }
        let (dirs, grant, stage) = match cwd {
            Some((dir, _)) => (
                alloc::vec![dir],
                Some(dir),
                if components.len() > 1 {
                    FileStep::Dir
                } else {
                    FileStep::Open
                },
            ),
            None => (Vec::new(), None, FileStep::Preflight),
        };
        Ok(Self {
            path: path.to_string(),
            components,
            dir_index: 0,
            dirs,
            grant,
            file: None,
            bytes: Vec::new(),
            stage,
            outcome: 200,
            list: false,
        })
    }
    /// A listing of the absolute directory `path` for a sealed httpd: reached
    /// by `OpenDir` down from the cwd grant, then `ListAt`. `path` may be the
    /// grant's own directory. The path-string `ListDir` is refused once sealed.
    fn listing(path: &str, (grant, cwd): (ViDirHandle, &str)) -> Result<Self, ()> {
        wire::dir_name::validate_dir_path(path.as_bytes()).map_err(|_| ())?;
        let relative = if path.trim_end_matches('/') == cwd.trim_end_matches('/') {
            ""
        } else {
            below(cwd, path).ok_or(())?
        };
        let components = if relative.is_empty() {
            Vec::new()
        } else {
            relative
                .split('/')
                .map(|part| {
                    wire::dir_name::validate_dir_component(part.as_bytes())
                        .map(|_| part.to_string())
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| ())?
        };
        Ok(Self {
            path: path.to_string(),
            stage: if components.is_empty() {
                FileStep::List
            } else {
                FileStep::Dir
            },
            components,
            dir_index: 0,
            dirs: alloc::vec![grant],
            grant: Some(grant),
            file: None,
            bytes: Vec::new(),
            outcome: 200,
            list: true,
        })
    }
    /// Directory handles this session acquired and must close.
    fn owned_dirs(&self) -> usize {
        self.dirs.len() - usize::from(self.grant.is_some())
    }
    fn cleanup(&mut self, status: u16) {
        self.outcome = status;
        self.stage = if self.file.is_some() {
            FileStep::CloseFile
        } else {
            FileStep::CloseDir
        };
    }
    fn request(&self) -> Option<VfsRequest<'_>> {
        match self.stage {
            FileStep::Preflight => Some(VfsRequest::Stat(&self.path)),
            FileStep::Root => Some(VfsRequest::OpenRootDir { path: "/" }),
            FileStep::Dir => self.dirs.last().map(|&dir| VfsRequest::OpenDir {
                dir,
                name: &self.components[self.dir_index],
            }),
            FileStep::List => Some(VfsRequest::ListAt {
                dir: *self.dirs.last()?,
            }),
            FileStep::Open => Some(VfsRequest::OpenFileAt {
                dir: *self.dirs.last()?,
                name: self.components.last()?.as_str(),
            }),
            FileStep::Stat => Some(VfsRequest::StatAt {
                dir: *self.dirs.last()?,
                name: self.components.last()?.as_str(),
            }),
            FileStep::Read => self.file.map(|file| VfsRequest::ReadFileHandle {
                file,
                offset: self.bytes.len() as u64,
                max: STATIC_FILE_MAX_BYTES
                    .saturating_sub(self.bytes.len())
                    .clamp(1, 4000) as u32,
            }),
            FileStep::CloseFile => self.file.map(|file| VfsRequest::CloseFile { file }),
            FileStep::CloseDir => self
                .dirs
                .last()
                .copied()
                .map(|dir| VfsRequest::CloseDir { dir }),
            FileStep::Done => None,
        }
    }
    fn complete(&mut self, result: Option<VfsResponse<'_>>) {
        let missing = matches!(result, Some(VfsResponse::Err(code)) if code == VfsError::Io as u8);
        match self.stage {
            FileStep::Preflight => match result {
                Some(VfsResponse::Stat { is_dir: false, .. }) => self.stage = FileStep::Root,
                _ => self.cleanup(if missing { 404 } else { 500 }),
            },
            FileStep::Root | FileStep::Dir => match result {
                Some(VfsResponse::DirHandle(dir)) => {
                    self.dirs.push(dir);
                    if matches!(self.stage, FileStep::Dir) {
                        self.dir_index += 1;
                    }
                    // A file's last component is the file; a listing's is a directory.
                    let dirs = self.components.len() - usize::from(!self.list);
                    self.stage = if self.dir_index < dirs {
                        FileStep::Dir
                    } else if self.list {
                        FileStep::List
                    } else {
                        FileStep::Open
                    };
                }
                _ => self.cleanup(if missing { 404 } else { 500 }),
            },
            FileStep::List => match result {
                Some(VfsResponse::Data(data)) => {
                    self.bytes = data.to_vec();
                    self.cleanup(200);
                }
                _ => self.cleanup(if missing { 404 } else { 500 }),
            },
            FileStep::Open => match result {
                Some(VfsResponse::FileHandle(file)) => {
                    self.file = Some(file);
                    self.stage = FileStep::Stat;
                }
                _ => self.cleanup(if missing { 404 } else { 500 }),
            },
            FileStep::Stat => {
                self.stage = FileStep::Read;
            } // stat is advisory; reads are bounded regardless.
            FileStep::Read => match result {
                Some(VfsResponse::Data(data)) => {
                    let remaining = STATIC_FILE_MAX_BYTES.saturating_sub(self.bytes.len());
                    let requested = remaining.clamp(1, 4000);
                    if data.len() > remaining {
                        self.cleanup(500);
                    } else {
                        self.bytes.extend_from_slice(data);
                        if data.len() < requested {
                            self.cleanup(200);
                        }
                    }
                }
                _ => self.cleanup(if missing { 404 } else { 500 }),
            },
            FileStep::CloseFile => {
                if !matches!(result, Some(VfsResponse::Ok)) {
                    self.outcome = 500;
                }
                self.file = None;
                self.stage = FileStep::CloseDir;
            }
            FileStep::CloseDir => {
                if !matches!(result, Some(VfsResponse::Ok)) {
                    self.outcome = 500;
                }
                self.dirs.pop();
                if self.owned_dirs() == 0 {
                    self.stage = FileStep::Done;
                }
            }
            FileStep::Done => {}
        }
        if matches!(self.stage, FileStep::CloseDir) && self.owned_dirs() == 0 {
            self.stage = FileStep::Done;
        }
    }
}

#[cfg(target_os = "none")]
struct InferSession {
    prompt: String,
    max_tokens: u16,
    model: String,
    text: String,
    count: usize,
    polls: usize,
    id: Option<u32>,
    peer: Option<usize>,
    stage: InferStep,
    failure: Option<String>,
}
#[cfg(target_os = "none")]
#[derive(Clone, Copy)]
enum InferStep {
    Describe,
    Submit,
    Poll,
    Cancel,
    Done,
}
#[cfg(target_os = "none")]
impl InferSession {
    fn request(&self) -> ai_proto::AiRequest<'_> {
        use ai_proto::{AiRequest, DeviceTarget, InferSubmit};
        match self.stage {
            InferStep::Describe => AiRequest::Describe,
            InferStep::Submit => AiRequest::InferSubmit(InferSubmit {
                prompt: &self.prompt,
                max_tokens: self.max_tokens,
                temperature_milli: 0,
                top_k: 0,
                seed: 0,
                device: DeviceTarget::Auto,
            }),
            InferStep::Poll => AiRequest::InferStreamPoll {
                request_id: self.id.unwrap_or(0),
                max_tokens: 16,
            },
            InferStep::Cancel | InferStep::Done => AiRequest::InferCancel {
                request_id: self.id.unwrap_or(0),
            },
        }
    }
    fn complete(
        &mut self,
        result: Option<ai_proto::AiResponse<'_>>,
        disconnected: bool,
    ) -> Option<Response> {
        use ai_proto::AiResponse;
        match self.stage {
            InferStep::Describe => {
                if disconnected {
                    self.stage = InferStep::Done;
                } else {
                    if let Some(AiResponse::Description(info)) = result {
                        self.model = info.model.to_string();
                    }
                    self.stage = InferStep::Submit;
                }
            }
            InferStep::Submit => match result {
                Some(AiResponse::Accepted { request_id, .. }) => {
                    self.id = Some(request_id);
                    self.stage = if disconnected {
                        InferStep::Cancel
                    } else {
                        InferStep::Poll
                    };
                }
                Some(AiResponse::Failed { error, .. }) => {
                    return Some(handlers::infer_failed(&format!("{:?}", error)))
                }
                _ => return Some(handlers::infer_failed("Transport")),
            },
            InferStep::Poll => match result {
                Some(AiResponse::TokenChunk {
                    request_id,
                    text,
                    tokens,
                    done,
                    finish,
                    ..
                }) if self.id == Some(request_id) && tokens.len() % 4 == 0 => {
                    self.count += tokens.len() / 4;
                    self.text.push_str(text);
                    if done {
                        self.stage = InferStep::Done;
                        return Some(handlers::infer_success(
                            &self.model,
                            self.prompt.len(),
                            self.count,
                            finish,
                            &self.text,
                        ));
                    }
                    self.polls += 1;
                    if disconnected || self.polls >= 96 {
                        self.stage = InferStep::Cancel;
                    }
                }
                Some(AiResponse::Failed { error, .. }) => {
                    self.failure = Some(format!("{:?}", error));
                    self.stage = InferStep::Cancel;
                }
                _ => {
                    self.failure = Some("Transport".to_string());
                    self.stage = InferStep::Cancel;
                }
            },
            InferStep::Cancel | InferStep::Done => {
                self.stage = InferStep::Done;
                return Some(handlers::infer_failed(
                    self.failure.as_deref().unwrap_or("poll limit exceeded"),
                ));
            }
        }
        None
    }
}

impl Connection {
    fn new(cap: u32, now: u64) -> Self {
        Self {
            cap,
            phase: Phase::Reading,
            pending: None,
            ready: 0,
            deadline: now + READ_TIMEOUT,
            request: Vec::with_capacity(512),
            response: None,
            sent_header: 0,
            sent_body: 0,
            disconnected: false,
            close_retries: 0,
        }
    }
    fn respond(&mut self, response: Response, now: u64) {
        if self.disconnected {
            self.phase = Phase::Closing;
            return;
        }
        self.response = Some(response);
        self.request = Vec::new(); // release request allocation before outbound payload.
        self.sent_header = 0;
        self.sent_body = 0;
        self.phase = Phase::Writing;
        self.ready = net_ready::WRITE;
        self.deadline = now + SEND_TIMEOUT;
    }
    fn interest(&self) -> u8 {
        if self.disconnected || matches!(self.phase, Phase::Closing) {
            return 0;
        }
        match self.phase {
            Phase::Reading if self.pending.is_none() => net_ready::READ,
            Phase::Writing if self.pending.is_none() => net_ready::WRITE,
            Phase::File(_) | Phase::Listing(_) => net_ready::EOF,
            #[cfg(target_os = "none")]
            Phase::Infer(_) => net_ready::EOF,
            _ => 0,
        }
    }
    fn backend(&self) -> bool {
        matches!(self.phase, Phase::File(_) | Phase::Listing(_)) || {
            #[cfg(target_os = "none")]
            {
                matches!(self.phase, Phase::Infer(_))
            }
            #[cfg(not(target_os = "none"))]
            {
                false
            }
        }
    }
    fn on_disconnect(&mut self) {
        self.disconnected = true;
        self.ready = 0;
        match &mut self.phase {
            Phase::File(file) if self.pending.is_none() => file.cleanup(500),
            Phase::File(_) => {}
            #[cfg(target_os = "none")]
            Phase::Infer(infer) if self.pending.is_none() && infer.id.is_some() => {
                infer.stage = InferStep::Cancel
            }
            #[cfg(target_os = "none")]
            Phase::Infer(_) if self.pending.is_some() => {}
            _ => {
                self.phase = Phase::Closing;
            }
        }
    }
}

struct Reactor<'a> {
    sockets: Vec<Option<Connection>>,
    listener: u32,
    net: usize,
    vfs: usize,
    file: Option<&'a str>,
    /// The cwd grant a shell launch hands httpd, and the directory it names.
    /// The VFS then refuses path strings from this cell, so files are reached
    /// below this handle only.
    cwd: Option<(ViDirHandle, String)>,
    api_token: Option<&'a str>,
    accepting: Option<Op>,
    ready_op: Option<Op>,
    cursor: u16,
    outstanding: usize,
    next: usize,
    accepted_peak: usize,
    refused: usize,
}

pub(crate) fn listen(net: usize, port: u16) -> Option<u32> {
    let op = match net_ipc::send_net(net, &NetRequest::TcpListen { port }) {
        Ok(op) => op,
        Err(error) => {
            ostd::io::println(&alloc::format!(
                "httpd: TcpListen submit refused: {error:?}"
            ));
            return None;
        }
    };
    let mut buf = [0u8; IPC_BUF_SIZE];
    // Bounded: a listener that never completes must fail loudly, not park the
    // server with a silently dead port.
    for _ in 0..500 {
        if let Some(result) = net_ipc::take(op, &mut buf) {
            return match result {
                Ok(bytes) => match net_ipc::net(bytes) {
                    Some(NetResponse::CapId(cap)) => Some(cap),
                    Some(other) => {
                        ostd::io::println(&alloc::format!("httpd: TcpListen refused: {other:?}"));
                        None
                    }
                    None => {
                        ostd::io::println("httpd: TcpListen reply undecodable");
                        None
                    }
                },
                Err(status) => {
                    ostd::io::println(&alloc::format!("httpd: TcpListen terminal: {status:?}"));
                    None
                }
            };
        }
        ipc::wait(10);
    }
    ostd::io::println("httpd: TcpListen timed out");
    None
}

pub(crate) fn run(
    listener: u32,
    net: usize,
    vfs: usize,
    file: Option<&str>,
    api_token: Option<&str>,
) -> ! {
    let mut reactor = Reactor {
        sockets: Vec::new(),
        listener,
        net,
        vfs,
        file,
        cwd: ostd::child_context::ChildContext::read_own()
            .ok()
            .and_then(|context| {
                let grant = context.cwd_grant()?;
                let cwd = core::str::from_utf8(context.cwd()).ok()?;
                Some((ViDirHandle(grant.id), String::from(cwd)))
            }),
        api_token,
        accepting: None,
        ready_op: None,
        cursor: 0,
        outstanding: 0,
        next: 0,
        accepted_peak: 0,
        refused: 0,
    };
    loop {
        reactor.turn();
    }
}

impl Reactor<'_> {
    fn now() -> u64 {
        sys_get_scheduler_ticks().unwrap_or(0)
    }
    fn active(&self) -> usize {
        self.sockets.iter().filter(|c| c.is_some()).count()
    }
    fn submit_net(&mut self, request: &NetRequest<'_>) -> Result<Op, IpcSubmitError> {
        if self.outstanding >= MAX_OPERATIONS {
            return Err(IpcSubmitError::Busy);
        }
        let op = net_ipc::send_net(self.net, request)?;
        self.outstanding += 1;
        Ok(op)
    }
    fn submit_vfs(&mut self, request: &VfsRequest<'_>) -> Result<Op, IpcSubmitError> {
        if self.outstanding >= MAX_OPERATIONS {
            return Err(IpcSubmitError::Busy);
        }
        let op = net_ipc::send_vfs(self.vfs, request)?;
        self.outstanding += 1;
        Ok(op)
    }
    fn turn(&mut self) {
        let now = Self::now();
        let mut work = false;
        let mut accept_ready = false;
        if let Some(op) = self.ready_op {
            let mut buf = [0u8; IPC_BUF_SIZE];
            if let Some(result) = net_ipc::take(op, &mut buf) {
                self.ready_op = None;
                self.outstanding -= 1;
                if let Ok(raw) = result {
                    if let Some(NetResponse::TcpReady {
                        events,
                        next_cursor,
                    }) = net_ipc::net(raw)
                    {
                        self.cursor = next_cursor;
                        if events.len() % 5 == 0 {
                            for event in events.as_chunks::<5>().0 {
                                let cap =
                                    u32::from_le_bytes([event[0], event[1], event[2], event[3]]);
                                let flags = event[4];
                                if cap == self.listener {
                                    accept_ready |= flags & net_ready::ACCEPT != 0;
                                } else if let Some(conn) =
                                    self.sockets.iter_mut().flatten().find(|c| c.cap == cap)
                                {
                                    conn.ready |= flags;
                                }
                            }
                        }
                    }
                }
            }
        }
        if accept_ready && self.accepting.is_none() && self.active() < MAX_CONNECTIONS {
            if let Ok(op) = self.submit_net(&NetRequest::TcpAccept {
                cap_id: self.listener,
            }) {
                self.accepting = Some(op);
                work = true;
            }
        }
        if let Some(op) = self.accepting {
            let mut buf = [0u8; IPC_BUF_SIZE];
            if let Some(result) = net_ipc::take(op, &mut buf) {
                self.accepting = None;
                self.outstanding -= 1;
                work = true;
                if let Ok(raw) = result {
                    if let Some(NetResponse::CapId(cap)) = net_ipc::net(raw) {
                        let conn = Connection::new(cap, now);
                        if let Some(slot) = self.sockets.iter_mut().find(|s| s.is_none()) {
                            *slot = Some(conn);
                        } else if self.sockets.len() < MAX_CONNECTIONS {
                            self.sockets.push(Some(conn));
                        } else {
                            self.refused += 1;
                        }
                        self.accepted_peak = self.accepted_peak.max(self.active());
                    }
                }
            }
        }
        let len = self.sockets.len();
        let start = self.next;
        for offset in 0..len {
            let i = (start + offset) % len;
            let Some(mut conn) = self.sockets[i].take() else {
                continue;
            };
            work |= self.advance(&mut conn, now);
            if matches!(conn.phase, Phase::Closing) && conn.pending.is_none() && conn.cap == 0 {
                // Graceful close was acknowledged: net owns FIN draining and cap reaping.
            } else {
                self.sockets[i] = Some(conn);
            }
        }
        if len > 0 {
            self.next = (start + 1) % len;
        }
        if work && self.ready_op.is_some() {
            // Readiness waits capture an immutable interest snapshot. Drain the
            // cancelled token before registering a new snapshot after state changes.
            let op = self.ready_op.unwrap();
            let _ = ipc::cancel(op);
            let mut bytes = [0u8; IPC_BUF_SIZE];
            if net_ipc::take(op, &mut bytes).is_some() {
                self.ready_op = None;
                self.outstanding -= 1;
            }
        }
        // The net wire accepts at most 256 interests. Rotate omitted readers;
        // include the listener and pending writers first so neither can starve.
        if self.ready_op.is_none() && self.outstanding < MAX_OPERATIONS {
            let mut interests = [0u8; 256 * 5];
            let mut used = 0usize;
            // The listener is armed even while an accept is in flight: a
            // snapshot that omits it cannot report the next connection, and the
            // retained wait would then hide every later client until some other
            // connection happened to become ready.
            if self.active() < MAX_CONNECTIONS {
                push_interest(&mut interests, &mut used, self.listener, net_ready::ACCEPT);
            }
            for c in self.sockets.iter().flatten() {
                if c.interest() == net_ready::WRITE {
                    push_interest(&mut interests, &mut used, c.cap, net_ready::WRITE);
                }
            }
            let priority = used / 5;
            let mut readers = 0;
            let start = self.next;
            for offset in 0..self.sockets.len() {
                let idx = (start + offset) % self.sockets.len();
                if let Some(c) = &self.sockets[idx] {
                    let interest = c.interest();
                    if interest == net_ready::READ || interest == net_ready::EOF {
                        readers += 1;
                        push_interest(&mut interests, &mut used, c.cap, interest);
                    }
                }
            }
            if used != 0 {
                let truncated = readers + priority > 256;
                if let Ok(op) = self.submit_net(&NetRequest::TcpReady {
                    interests: &interests[..used],
                    cursor: self.cursor,
                    wait: !work && !truncated,
                }) {
                    self.ready_op = Some(op);
                }
            }
        }
        // No busy spin when all sockets are awaiting either the net cell or backends.
        if !work {
            ipc::wait(IDLE_TICKS);
        }
    }

    fn advance(&mut self, conn: &mut Connection, now: u64) -> bool {
        if now >= conn.deadline && !matches!(conn.phase, Phase::Closing) && !conn.disconnected {
            if conn.backend() {
                conn.on_disconnect();
            } else if matches!(conn.phase, Phase::Reading) && conn.pending.is_none() {
                conn.respond(
                    handlers::response(408, "text/plain", b"Request Timeout", false),
                    now,
                );
            } else {
                conn.on_disconnect();
            }
            if let Some(Pending {
                op,
                kind: PendingKind::Network(_),
            }) = conn.pending
            {
                let _ = ipc::cancel(op);
            }
        }
        if conn.ready & (net_ready::EOF | net_ready::ERROR) != 0
            && !conn.disconnected
            && !matches!(conn.phase, Phase::Closing)
        {
            conn.on_disconnect();
        }
        if let Some(pending) = conn.pending {
            let mut reply = [0u8; IPC_BUF_SIZE];
            let mut result = net_ipc::take(pending.op, &mut reply);
            if result.is_none()
                && now >= conn.deadline
                && matches!(pending.kind, PendingKind::Network(NetStep::Close))
            {
                let _ = ipc::cancel(pending.op);
                result = net_ipc::take(pending.op, &mut reply);
            }
            if let Some(result) = result {
                conn.pending = None;
                self.outstanding -= 1;
                match pending.kind {
                    PendingKind::Network(step) => {
                        self.net_completion(conn, step, result.ok().and_then(net_ipc::net), now)
                    }
                    PendingKind::Backend => self.backend_completion(conn, result.ok(), now),
                }
                return true;
            }
            return false;
        }
        match &mut conn.phase {
            Phase::Reading if conn.ready & net_ready::READ != 0 => {
                conn.ready &= !net_ready::READ;
                let cap = conn.cap;
                if let Ok(op) = self.submit_net(&NetRequest::TcpRecvReady {
                    cap_id: cap,
                    buf_len: 512,
                }) {
                    conn.pending = Some(Pending {
                        op,
                        kind: PendingKind::Network(NetStep::Read),
                    });
                    return true;
                }
            }
            Phase::Writing if conn.ready & net_ready::WRITE != 0 => {
                let Some(response) = conn.response.as_ref() else {
                    conn.phase = Phase::Closing;
                    return true;
                };
                let (bytes, offset) = if conn.sent_header < response.header.len() {
                    (&response.header[..], conn.sent_header)
                } else {
                    (&response.body[..], conn.sent_body)
                };
                if offset == bytes.len() {
                    conn.phase = Phase::Closing;
                    return true;
                }
                let end = bytes.len().min(offset + TCP_CHUNK);
                let cap = conn.cap;
                match self.submit_net(&NetRequest::TcpSendReady {
                    cap_id: cap,
                    data: &bytes[offset..end],
                }) {
                    Ok(op) => {
                        conn.pending = Some(Pending {
                            op,
                            kind: PendingKind::Network(NetStep::Write),
                        });
                        conn.ready &= !net_ready::WRITE;
                        return true;
                    }
                    Err(IpcSubmitError::Busy) => {}
                    Err(_) => conn.on_disconnect(),
                }
            }
            Phase::Listing(path) => {
                if self.backend_count() >= MAX_BACKENDS {
                    return false;
                }
                match self.submit_vfs(&VfsRequest::ListDir(path)) {
                    Ok(op) => {
                        conn.pending = Some(Pending {
                            op,
                            kind: PendingKind::Backend,
                        });
                        return true;
                    }
                    Err(IpcSubmitError::Busy) => {}
                    Err(_) => conn.respond(
                        handlers::response(500, "text/plain", b"500 Internal Server Error", false),
                        now,
                    ),
                }
            }
            Phase::File(file) => {
                let request = file.request();
                if let Some(request) = request {
                    match self.submit_vfs(&request) {
                        Ok(op) => {
                            conn.pending = Some(Pending {
                                op,
                                kind: PendingKind::Backend,
                            });
                            return true;
                        }
                        Err(IpcSubmitError::Busy) => {}
                        Err(IpcSubmitError::PeerGone) => {
                            conn.respond(
                                handlers::response(
                                    503,
                                    "text/plain",
                                    b"Service Unavailable",
                                    false,
                                ),
                                now,
                            );
                            return true;
                        }
                        Err(_) => {
                            if matches!(file.stage, FileStep::CloseFile | FileStep::CloseDir) {
                                conn.respond(
                                    handlers::response(
                                        500,
                                        "text/plain",
                                        b"500 Internal Server Error",
                                        false,
                                    ),
                                    now,
                                );
                                return true;
                            }
                            file.cleanup(500);
                        }
                    }
                } else if matches!(file.stage, FileStep::Done) {
                    let status = file.outcome;
                    let resp = if file.list {
                        // As the path-string listing: a failure lists nothing.
                        let entries = if status == 200 { &file.bytes[..] } else { &[] };
                        handlers::api_files(&file.path, entries)
                    } else if status == 200 {
                        handlers::response_owned(
                            200,
                            handlers::mime_from_ext(&file.path),
                            core::mem::take(&mut file.bytes),
                        )
                    } else if status == 404 {
                        handlers::not_found()
                    } else {
                        handlers::response(500, "text/plain", b"500 Internal Server Error", false)
                    };
                    conn.respond(resp, now);
                    return true;
                }
            }
            #[cfg(target_os = "none")]
            Phase::Infer(infer) => {
                if matches!(infer.stage, InferStep::Done) {
                    conn.phase = Phase::Closing;
                    return true;
                }
                if self.backend_count() >= MAX_BACKENDS {
                    return false;
                }
                if let Some(ai) = provider_tid(abi::syscall::service::AI) {
                    if infer.peer.is_some_and(|peer| peer != ai) {
                        conn.respond(handlers::infer_failed("ServiceNotFound"), now);
                        return true;
                    }
                    let mut bytes = [0u8; IPC_BUF_SIZE];
                    if let Ok(encoded) = wire::ipc::encode(&infer.request(), &mut bytes) {
                        if self.outstanding < MAX_OPERATIONS {
                            match ipc::submit(ai, encoded) {
                                Ok(op) => {
                                    infer.peer = Some(ai);
                                    self.outstanding += 1;
                                    conn.pending = Some(Pending {
                                        op,
                                        kind: PendingKind::Backend,
                                    });
                                    return true;
                                }
                                Err(IpcSubmitError::Busy) => {}
                                Err(_) => conn.respond(handlers::infer_failed("Transport"), now),
                            }
                        }
                    } else {
                        conn.respond(handlers::infer_failed("MessageTooLarge"), now);
                    }
                } else {
                    conn.respond(handlers::infer_failed("ServiceNotFound"), now);
                }
            }
            Phase::Closing => {
                if conn.cap == 0 {
                    return false;
                }
                let cap = conn.cap;
                let request = if conn.disconnected || conn.close_retries != 0 {
                    NetRequest::TcpClose { cap_id: cap }
                } else {
                    NetRequest::TcpCloseGraceful { cap_id: cap }
                };
                match self.submit_net(&request) {
                    Ok(op) => {
                        conn.pending = Some(Pending {
                            op,
                            kind: PendingKind::Network(NetStep::Close),
                        });
                        conn.deadline = now + CLOSE_TIMEOUT;
                        return true;
                    }
                    Err(IpcSubmitError::Busy) => {}
                    Err(_) => {
                        conn.cap = 0;
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    }

    fn net_completion(
        &mut self,
        conn: &mut Connection,
        step: NetStep,
        result: Option<NetResponse<'_>>,
        now: u64,
    ) {
        if conn.disconnected && !matches!(step, NetStep::Close) {
            conn.phase = Phase::Closing;
            return;
        }
        match step {
            NetStep::Read => match result {
                Some(NetResponse::Data(data)) if !data.is_empty() => {
                    let remain = net_ipc::MAX_HTTP_REQUEST_BYTES.saturating_sub(conn.request.len());
                    if data.len() > remain {
                        conn.respond(
                            handlers::response(413, "text/plain", b"Payload Too Large", false),
                            now,
                        );
                        return;
                    }
                    conn.request.extend_from_slice(data);
                    match net_ipc::request_complete_len(&conn.request) {
                        Ok(Some(expected)) if conn.request.len() >= expected => {
                            self.dispatch(conn, now)
                        }
                        Ok(_) => {}
                        Err(RequestReadError::TooLarge) => conn.respond(
                            handlers::response(413, "text/plain", b"Payload Too Large", false),
                            now,
                        ),
                        Err(_) => conn.respond(
                            handlers::response(400, "text/plain", b"Bad Request", false),
                            now,
                        ),
                    }
                }
                Some(NetResponse::NotReady) => {}
                Some(NetResponse::Eof) => conn.on_disconnect(),
                _ => conn.on_disconnect(),
            },
            NetStep::Write => match result {
                Some(NetResponse::WriteProgress(n)) if n > 0 => {
                    let response = conn.response.as_ref().unwrap();
                    let remaining = if conn.sent_header < response.header.len() {
                        response.header.len() - conn.sent_header
                    } else {
                        response.body.len() - conn.sent_body
                    };
                    if n as usize > remaining.min(TCP_CHUNK) {
                        conn.on_disconnect();
                        return;
                    }
                    if conn.sent_header < response.header.len() {
                        conn.sent_header += n as usize;
                    } else {
                        conn.sent_body += n as usize;
                    }
                    conn.deadline = now + SEND_TIMEOUT;
                    if conn.sent_header == response.header.len()
                        && conn.sent_body == response.body.len()
                    {
                        conn.response = None;
                        conn.phase = Phase::Closing;
                    } else {
                        conn.ready |= net_ready::WRITE;
                    }
                }
                Some(NetResponse::NotReady) => {}
                _ => conn.on_disconnect(),
            },
            NetStep::Close => match result {
                Some(NetResponse::Ok) | Some(NetResponse::Err(_)) => conn.cap = 0,
                _ => {
                    conn.close_retries = conn.close_retries.saturating_add(1);
                    conn.disconnected = true;
                    conn.deadline = now + CLOSE_TIMEOUT;
                }
            },
        }
    }

    fn dispatch(&mut self, conn: &mut Connection, now: u64) {
        let route = router::classify(&conn.request, self.file, self.api_token);
        let result = match route {
            Ok(Route::Index) => Some(handlers::index()),
            Ok(Route::Status) => Some(handlers::status_page()),
            Ok(Route::ApiStatus) => Some(handlers::api_status(
                self.active() + 1,
                self.accepted_peak,
                self.refused,
            )),
            Ok(Route::ApiCells) => Some(handlers::api_cells()),
            Ok(Route::ApiCluster) => Some(handlers::api_cluster()),
            Ok(Route::ApiGatewayStats) => Some(handlers::api_gateway_stats(
                self.active() + 1,
                self.accepted_peak,
                self.refused,
            )),
            Ok(Route::NotFound) => Some(handlers::not_found()),
            Ok(Route::Unauthorized) => Some(handlers::unauthorized()),
            Ok(Route::Files(relative)) => match web_path(relative) {
                None => Some(handlers::not_found()),
                Some(_) if self.backend_count() >= MAX_BACKENDS => {
                    self.refused += 1;
                    Some(handlers::response(
                        503,
                        "text/plain",
                        b"Service Unavailable",
                        false,
                    ))
                }
                Some(path) => {
                    let cwd = self.cwd.as_ref().map(|(dir, cwd)| (*dir, cwd.as_str()));
                    // Sealed by a shell launch: list by handle below the grant.
                    let phase = match cwd.map(|cwd| FileSession::listing(&path, cwd)) {
                        Some(Ok(session)) => Some(Phase::File(session)),
                        Some(Err(())) => None,
                        None => Some(Phase::Listing(path)),
                    };
                    match phase {
                        Some(phase) => {
                            conn.phase = phase;
                            conn.deadline = now + BACKEND_TIMEOUT;
                            None
                        }
                        None => Some(handlers::not_found()),
                    }
                }
            },
            Ok(Route::File(path)) => {
                self.start_file(&mut conn.phase, &mut conn.deadline, Some(path), now)
            }
            Ok(Route::WebFile(relative)) => self.start_file(
                &mut conn.phase,
                &mut conn.deadline,
                web_path(relative).as_deref(),
                now,
            ),
            #[cfg(not(target_os = "none"))]
            Ok(Route::Infer { .. }) => Some(handlers::not_found()),
            #[cfg(target_os = "none")]
            Ok(Route::Infer { body, max_tokens }) => {
                if self.backend_count() >= MAX_BACKENDS
                    || self.ai_count() >= ai_proto::MAX_SESSIONS as usize
                {
                    self.refused += 1;
                    Some(handlers::response(
                        503,
                        "text/plain",
                        b"Service Unavailable",
                        false,
                    ))
                } else {
                    match handlers::infer_prompt(body) {
                        Ok(prompt) => {
                            conn.phase = Phase::Infer(InferSession {
                                prompt: prompt.to_string(),
                                max_tokens,
                                model: String::new(),
                                text: String::new(),
                                count: 0,
                                polls: 0,
                                id: None,
                                peer: None,
                                stage: InferStep::Describe,
                                failure: None,
                            });
                            conn.deadline = now + BACKEND_TIMEOUT;
                            None
                        }
                        Err(response) => Some(response),
                    }
                }
            }
            Err(RequestReadError::TooLarge) => Some(handlers::response(
                413,
                "text/plain",
                b"Payload Too Large",
                false,
            )),
            _ => Some(handlers::response(400, "text/plain", b"Bad Request", false)),
        };
        if let Some(response) = result {
            conn.respond(response, now);
        } else {
            conn.request = Vec::new();
        }
    }

    /// `path: None` means the client named something outside the web root.
    fn start_file(
        &mut self,
        phase: &mut Phase,
        deadline: &mut u64,
        path: Option<&str>,
        now: u64,
    ) -> Option<Response> {
        let Some(path) = path else {
            return Some(handlers::not_found());
        };
        if self.backend_count() >= MAX_BACKENDS {
            self.refused += 1;
            return Some(handlers::response(
                503,
                "text/plain",
                b"Service Unavailable",
                false,
            ));
        }
        let cwd = self.cwd.as_ref().map(|(dir, path)| (*dir, path.as_str()));
        match FileSession::new(path, cwd) {
            Ok(session) => {
                *phase = Phase::File(session);
                *deadline = now + BACKEND_TIMEOUT;
                None
            }
            // A refused, malformed or out-of-reach path names nothing httpd serves.
            Err(_) => Some(handlers::not_found()),
        }
    }

    fn backend_count(&self) -> usize {
        self.sockets
            .iter()
            .flatten()
            .filter(|c| c.backend())
            .count()
    }
    #[cfg(target_os = "none")]
    fn ai_count(&self) -> usize {
        self.sockets
            .iter()
            .flatten()
            .filter(|c| matches!(c.phase, Phase::Infer(_)))
            .count()
    }

    fn backend_completion(&mut self, conn: &mut Connection, raw: Option<&[u8]>, now: u64) {
        match &mut conn.phase {
            Phase::Listing(path) => {
                let resp = match raw.and_then(net_ipc::vfs) {
                    Some(VfsResponse::Data(data)) => handlers::api_files(path, data),
                    _ => handlers::api_files(path, &[]), // historical listing failure response.
                };
                conn.respond(resp, now);
            }
            Phase::File(file) => {
                file.complete(raw.and_then(net_ipc::vfs));
                if conn.disconnected && !matches!(file.stage, FileStep::Done) {
                    file.cleanup(500);
                }
            }
            #[cfg(target_os = "none")]
            Phase::Infer(infer) => {
                let result =
                    raw.and_then(|bytes| wire::ipc::decode::<ai_proto::AiResponse<'_>>(bytes).ok());
                if let Some(resp) = infer.complete(result, conn.disconnected) {
                    conn.respond(resp, now);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod state_tests {
    use super::{web_path, Connection, FileSession, FileStep, Phase, READ_TIMEOUT, SEND_TIMEOUT};
    use crate::handlers;
    use abi::dir_handles::ViDirHandle;
    use wire::ipc::{VfsRequest, VfsResponse};
    use wire::proto::vfs::VfsError;
    use wire::vfs_file_handles::ViVfsFileHandle;

    #[test]
    fn read_deadline_is_elapsed_time_not_iteration_count() {
        let conn = Connection::new(7, 500);
        assert_eq!(conn.deadline, 500 + READ_TIMEOUT);
        assert!(matches!(conn.phase, Phase::Reading));
    }

    #[test]
    fn response_releases_request_and_restarts_send_deadline() {
        let mut conn = Connection::new(7, 500);
        conn.request.extend_from_slice(b"GET / HTTP/1.1\r\n\r\n");
        conn.respond(handlers::not_found(), 1000);
        assert!(matches!(conn.phase, Phase::Writing));
        assert!(conn.request.is_empty());
        assert_eq!(conn.deadline, 1000 + SEND_TIMEOUT);
        assert_eq!(conn.sent_header, 0);
        assert_eq!(conn.sent_body, 0);
    }
    #[test]
    fn existing_empty_file_is_not_a_missing_file() {
        let mut file = FileSession::new("/readme.txt", None).unwrap();
        file.stage = FileStep::Read;
        file.file = Some(ViVfsFileHandle(9));
        file.dirs.push(ViDirHandle(2));
        file.complete(Some(VfsResponse::Data(&[])));
        assert!(matches!(file.stage, FileStep::CloseFile));
        file.complete(Some(VfsResponse::Ok));
        assert!(matches!(file.stage, FileStep::CloseDir));
        file.complete(Some(VfsResponse::Ok));
        assert!(matches!(file.stage, FileStep::Done));
        assert!(file.bytes.is_empty());
        assert_eq!(file.outcome, 200);
    }

    #[test]
    fn missing_and_invalid_file_preflight_do_not_open_a_handle() {
        let mut missing = FileSession::new("/missing", None).unwrap();
        missing.complete(Some(VfsResponse::Err(VfsError::Io as u8)));
        assert!(matches!(missing.stage, FileStep::Done));
        assert_eq!(missing.outcome, 404);
        let mut invalid = FileSession::new("/directory", None).unwrap();
        invalid.complete(Some(VfsResponse::Stat {
            size: 0,
            is_dir: true,
        }));
        assert!(matches!(invalid.stage, FileStep::Done));
        assert_eq!(invalid.outcome, 500);
    }

    #[test]
    fn sensitive_paths_are_refused() {
        assert!(FileSession::new("/srv/secret", None).is_err());
        assert!(FileSession::new("/etc/passwd", None).is_err());
        assert!(FileSession::new("/.cellos-machine", None).is_err());
    }

    /// A shell launch seals httpd against path strings: the file is reached by
    /// handle below the cwd grant, a missing one is a 404, and the grant itself
    /// is never closed.
    #[test]
    fn sealed_session_walks_below_the_cwd_grant() {
        let grant = ViDirHandle(7);
        assert!(FileSession::new("/www/x", Some((grant, "/home"))).is_err());
        let mut file = FileSession::new("/www/readme.txt", Some((grant, "/"))).unwrap();
        assert!(matches!(
            file.request(),
            Some(VfsRequest::OpenDir {
                dir: ViDirHandle(7),
                name: "www"
            })
        ));
        file.complete(Some(VfsResponse::DirHandle(ViDirHandle(8))));
        assert!(matches!(
            file.request(),
            Some(VfsRequest::OpenFileAt {
                dir: ViDirHandle(8),
                name: "readme.txt"
            })
        ));
        file.complete(Some(VfsResponse::Err(VfsError::Io as u8)));
        assert!(matches!(
            file.request(),
            Some(VfsRequest::CloseDir {
                dir: ViDirHandle(8)
            })
        ));
        file.complete(Some(VfsResponse::Ok));
        assert!(matches!(file.stage, FileStep::Done));
        assert_eq!(file.outcome, 404);
        assert_eq!(file.dirs, alloc::vec![grant]);
    }

    /// `/api/files` under a cwd grant walks to the directory by handle and
    /// lists it with `ListAt`, closing only what it opened.
    #[test]
    fn sealed_listing_walks_below_the_cwd_grant_and_lists_by_handle() {
        let grant = ViDirHandle(7);
        assert!(FileSession::listing("/www", (grant, "/home")).is_err());
        assert!(FileSession::listing("/www-x", (grant, "/www")).is_err());
        let mut list = FileSession::listing("/www/docs", (grant, "/")).unwrap();
        for (name, opened) in [("www", 8), ("docs", 9)] {
            assert!(
                matches!(list.request(), Some(VfsRequest::OpenDir { name: n, .. }) if n == name)
            );
            list.complete(Some(VfsResponse::DirHandle(ViDirHandle(opened))));
        }
        assert!(matches!(
            list.request(),
            Some(VfsRequest::ListAt {
                dir: ViDirHandle(9)
            })
        ));
        list.complete(Some(VfsResponse::Data(b"a.txt\nsub\n")));
        for closed in [9, 8] {
            assert!(
                matches!(list.request(), Some(VfsRequest::CloseDir { dir }) if dir.0 == closed)
            );
            list.complete(Some(VfsResponse::Ok));
        }
        assert!(matches!(list.stage, FileStep::Done));
        assert_eq!((list.outcome, &list.bytes[..]), (200, &b"a.txt\nsub\n"[..]));
        assert_eq!(list.dirs, alloc::vec![grant]);

        // The grant's own directory is listed without opening anything.
        let mut here = FileSession::listing("/www", (grant, "/www")).unwrap();
        assert!(matches!(
            here.request(),
            Some(VfsRequest::ListAt {
                dir: ViDirHandle(7)
            })
        ));
        here.complete(Some(VfsResponse::Err(VfsError::Io as u8)));
        assert!(matches!(here.stage, FileStep::Done));
        assert_eq!(here.outcome, 404);
    }

    #[test]
    fn client_paths_cannot_leave_the_web_root() {
        assert_eq!(web_path("/").as_deref(), Some("/www"));
        assert_eq!(
            web_path("/mnt/sd/etc/cellos/cluster.key").as_deref(),
            Some("/www/mnt/sd/etc/cellos/cluster.key")
        );
        for escape in [
            "/../mnt/sd/etc/cellos/cluster.key",
            "/a/../../etc",
            "/./x",
            "//x",
            "/x/",
        ] {
            assert_eq!(web_path(escape), None, "{escape}");
        }
    }

    #[test]
    fn failed_file_read_closes_acquired_handles() {
        let mut file = FileSession::new("/readme.txt", None).unwrap();
        file.stage = FileStep::Read;
        file.file = Some(ViVfsFileHandle(9));
        file.dirs.push(ViDirHandle(2));
        file.complete(None);
        assert!(matches!(file.stage, FileStep::CloseFile));
        file.complete(Some(VfsResponse::Ok));
        file.complete(Some(VfsResponse::Ok));
        assert!(matches!(file.stage, FileStep::Done));
        assert_eq!(file.outcome, 500);
    }
}
