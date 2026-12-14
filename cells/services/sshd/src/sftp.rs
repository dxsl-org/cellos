//! SFTP version 3 (draft-ietf-secsh-filexfer-02), the `sftp` subsystem behind the
//! dev feature `dev-sshd-sftp`: what OpenSSH `sftp` and `scp` (SFTP mode, the default
//! since OpenSSH 9) need to copy files in and out of Cellos.
//!
//! This module is pure protocol over an [`Fs`]; the reactor feeds it the channel's
//! bytes and drains its replies, `sftp_vfs` is the VFS backend.
//!
//! Scope and limits, all reported to the client as SFTP status codes:
//! - Paths are absolute after normalisation; relative ones start at [`HOME`] (`/`,
//!   the shell's default directory). The VFS policy decides what is readable or
//!   writable, as for any Cell.
//! - The server acts with sshd's identity, which the VFS admits to sshd's own store.
//!   [`protected`] refuses `/srv/sshd` (host key seed, `authorized_keys`) here, before
//!   the VFS is asked.
//! - A `WRITE` at the current end appends; one inside the file overwrites in place
//!   ([`Fs::write_at`]); one past the end fills the gap with zeros first, at most
//!   [`GAP_MAX`] bytes. A handle may be opened for reading and writing.
//! - `SETSTAT`/`FSETSTAT` apply a size: truncate (to a nonzero size through a copy
//!   of the prefix, see [`shrink`]), keep, or grow with zeros
//!   up to [`GAP_MAX`]. The modification time is kept (VFS `SetTimes`, seconds;
//!   where the backend keeps none it is ignored as before) and reported back;
//!   the permission bits are kept too (VFS `SetMode`, advisory: the VFS never checks
//!   them; ignored where the backend keeps none) and `stat` reports them, else
//!   `0644`/`0755`; the owner is accepted and not kept. Extended attributes are
//!   `OP_UNSUPPORTED`.
//! - `SYMLINK` stores a link (OpenSSH order: target, then link path) and `READLINK`
//!   returns its text; neither the VFS nor this server ever follows one, so `STAT`
//!   and `LSTAT` both describe the link itself (`0777` link mode) and opening one is
//!   refused. Only CellosFS mounts keep links (elsewhere `OP_UNSUPPORTED`). A target
//!   naming sshd's own store is refused. Extensions are `OP_UNSUPPORTED`.
//! - One message is at most [`MAX_MESSAGE`] bytes; a larger length, a message before
//!   `INIT` or a second `INIT` ends the subsystem ([`Fatal`]).

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Protocol version we speak.
pub const VERSION: u32 = 3;
/// Largest message accepted (OpenSSH sends 32 KiB data plus a header).
pub const MAX_MESSAGE: usize = 128 * 1024;
/// Undecoded input held; the reactor stops reading the socket above it.
pub const INBOX_LIMIT: usize = 256 * 1024;
/// Largest `READ` answered at once; a client asking for more gets a short read.
pub const READ_MAX: u32 = 32 * 1024;
/// Output room one request needs before it is processed.
pub const REPLY_MAX: usize = READ_MAX as usize + 1024;
/// Directory entries per `READDIR` reply stop once the reply passes this size.
const DIR_REPLY_BYTES: usize = 16 * 1024;
const MAX_HANDLES: usize = 16;
const MAX_PATH: usize = 1024;
/// Largest hole a `WRITE` past the end may open; the hole is written as zeros.
pub const GAP_MAX: u64 = 1024 * 1024;
/// Where relative paths start.
pub const HOME: &str = "/";

const FXP_INIT: u8 = 1;
const FXP_VERSION: u8 = 2;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_READ: u8 = 5;
const FXP_WRITE: u8 = 6;
const FXP_LSTAT: u8 = 7;
const FXP_FSTAT: u8 = 8;
const FXP_OPENDIR: u8 = 11;
const FXP_READDIR: u8 = 12;
const FXP_REMOVE: u8 = 13;
const FXP_MKDIR: u8 = 14;
const FXP_RMDIR: u8 = 15;
const FXP_SETSTAT: u8 = 9;
const FXP_FSETSTAT: u8 = 10;
const FXP_REALPATH: u8 = 16;
const FXP_STAT: u8 = 17;
const FXP_RENAME: u8 = 18;
const FXP_READLINK: u8 = 19;
const FXP_SYMLINK: u8 = 20;
const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;
const FXP_DATA: u8 = 103;
const FXP_NAME: u8 = 104;
const FXP_ATTRS: u8 = 105;

pub const FX_OK: u32 = 0;
pub const FX_EOF: u32 = 1;
pub const FX_NO_SUCH_FILE: u32 = 2;
pub const FX_PERMISSION_DENIED: u32 = 3;
pub const FX_FAILURE: u32 = 4;
pub const FX_BAD_MESSAGE: u32 = 5;
pub const FX_OP_UNSUPPORTED: u32 = 8;

pub const PF_READ: u32 = 0x01;
pub const PF_WRITE: u32 = 0x02;
pub const PF_APPEND: u32 = 0x04;
pub const PF_CREAT: u32 = 0x08;
pub const PF_TRUNC: u32 = 0x10;
pub const PF_EXCL: u32 = 0x20;

const ATTR_SIZE: u32 = 0x01;
const ATTR_UIDGID: u32 = 0x02;
const ATTR_PERMISSIONS: u32 = 0x04;
const ATTR_ACMODTIME: u32 = 0x08;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// What a file operation can fail with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    Denied,
    Unsupported,
    Failure,
}

/// Size, kind and modification time of a path. A link is never followed: `size` is
/// its target's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub dir: bool,
    pub link: bool,
    /// Seconds since the epoch; 0 when the backend keeps none.
    pub mtime: u32,
    /// The `0o777` bits `chmod` stored; `None` reports the kind's default.
    pub perm: Option<u16>,
}

impl Stat {
    pub const fn file(size: u64) -> Self {
        Self {
            size,
            dir: false,
            link: false,
            mtime: 0,
            perm: None,
        }
    }
    pub const fn dir() -> Self {
        Self {
            size: 0,
            dir: true,
            link: false,
            mtime: 0,
            perm: None,
        }
    }
    /// The `st_mode` SFTP reports: type bits and the stored or default permissions.
    pub fn mode(self) -> u32 {
        match (self.link, self.dir) {
            (true, _) => 0o120_777,
            (false, true) => 0o040_000 | u32::from(self.perm.unwrap_or(0o755)),
            (false, false) => 0o100_000 | u32::from(self.perm.unwrap_or(0o644)),
        }
    }
    pub const fn at(self, mtime: u32) -> Self {
        Self { mtime, ..self }
    }
}

/// The file system the server works on.
pub trait Fs {
    /// The path itself; a link is described, not followed.
    fn stat(&mut self, path: &str) -> Result<Stat, FsError>;
    /// Up to `buf.len()` bytes at `offset`; 0 at the end of the file.
    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    /// Create `path` empty, or truncate it.
    fn create(&mut self, path: &str) -> Result<(), FsError>;
    fn append(&mut self, path: &str, bytes: &[u8]) -> Result<(), FsError>;
    /// Overwrite `bytes` at `offset` of the existing file `path`, extending it when the
    /// range runs past the end; `offset` is never past the end.
    fn write_at(&mut self, path: &str, offset: u64, bytes: &[u8]) -> Result<(), FsError>;
    /// Set the length of the existing file `path`: cut, or grow with zeros.
    fn truncate(&mut self, path: &str, len: u64) -> Result<(), FsError>;
    /// Set the modification time (seconds) of the existing entry `path`;
    /// `Unsupported` where the backend keeps none.
    fn set_mtime(&mut self, path: &str, mtime: u32) -> Result<(), FsError>;
    /// Store the permission bits (`0o777`) of the existing entry `path`;
    /// `Unsupported` where the backend keeps none.
    fn set_perm(&mut self, path: &str, perm: u16) -> Result<(), FsError>;
    /// Entry names of a directory with their stat.
    fn list(&mut self, path: &str) -> Result<Vec<(String, Stat)>, FsError>;
    fn mkdir(&mut self, path: &str) -> Result<(), FsError>;
    fn remove(&mut self, path: &str) -> Result<(), FsError>;
    fn rmdir(&mut self, path: &str) -> Result<(), FsError>;
    /// Fails when `to` exists (SFTP v3 rename semantics).
    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError>;
    /// Create the link `path` storing `target` verbatim; fails when `path` exists.
    fn symlink(&mut self, path: &str, target: &str) -> Result<(), FsError>;
    /// The stored target of the link `path`.
    fn read_link(&mut self, path: &str) -> Result<String, FsError>;
    /// A read handle on `path` closed: any state kept for it may go.
    fn release(&mut self, path: &str);
}

/// The subsystem cannot go on; the channel ends with status 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fatal(pub &'static str);

/// `path` against [`HOME`], with `.`, `..` and repeated `/` resolved. `..` above the
/// root stays at the root.
pub fn normalize(path: &str) -> String {
    let base = if path.starts_with('/') { "" } else { HOME };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    let mut out = String::from("/");
    out.push_str(&parts.join("/"));
    out
}

/// sshd's own store (host key seed, `authorized_keys`). The VFS admits sshd there
/// because it owns it, and this server acts as sshd: it must never reach it for a
/// client. Compared without case, like the FAT-backed volumes.
pub fn protected(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/srv/sshd" || lower.starts_with("/srv/sshd/")
}

enum Handle {
    /// Read-only file.
    Reader { path: String },
    /// File opened for writing, and for reading too when `readable`; `size` is its
    /// length as this handle wrote it.
    Writer {
        path: String,
        size: u64,
        readable: bool,
    },
    Dir {
        entries: Vec<(String, Stat)>,
        next: usize,
    },
}

type Status = (u32, &'static str);

enum Reply {
    Status(Status),
    Handle(usize),
    Data(Vec<u8>),
    /// `(name, longname, attributes)`.
    Name(Vec<(String, String, Option<Stat>)>),
    Attrs(Stat),
}

const BAD: Status = (FX_BAD_MESSAGE, "malformed request");

fn fs_status(error: FsError) -> Status {
    match error {
        FsError::NotFound => (FX_NO_SUCH_FILE, "no such file"),
        FsError::Denied => (FX_PERMISSION_DENIED, "permission denied"),
        FsError::Unsupported => (FX_OP_UNSUPPORTED, "not supported here"),
        FsError::Failure => (FX_FAILURE, "failure"),
    }
}

/// Big-endian fields of one message body.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    /// An ATTRS block. The size, the permission bits, the modification time and
    /// whether extended pairs were sent are kept; owner and access time have nowhere
    /// to go.
    fn attrs(&mut self) -> Option<Attrs> {
        let flags = self.u32()?;
        let mut attrs = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            attrs.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            self.take(8)?;
        }
        if flags & ATTR_PERMISSIONS != 0 {
            attrs.perm = Some((self.u32()? & 0o777) as u16);
        }
        if flags & ATTR_ACMODTIME != 0 {
            self.u32()?; // atime
            attrs.mtime = Some(self.u32()?);
        }
        if flags & ATTR_EXTENDED != 0 {
            let pairs = self.u32()?;
            attrs.extended = pairs != 0;
            for _ in 0..pairs {
                self.string()?;
                self.string()?;
            }
        }
        Some(attrs)
    }
}

/// What `SETSTAT`/`FSETSTAT` can change here.
#[derive(Default)]
struct Attrs {
    size: Option<u64>,
    perm: Option<u16>,
    mtime: Option<u32>,
    extended: bool,
}

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn string(&mut self, s: &[u8]) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s);
    }
    fn attrs(&mut self, stat: Option<Stat>) {
        match stat {
            Some(stat) => {
                let times = if stat.mtime != 0 { ATTR_ACMODTIME } else { 0 };
                self.u32(ATTR_SIZE | ATTR_PERMISSIONS | times);
                self.u64(stat.size);
                self.u32(stat.mode());
                if stat.mtime != 0 {
                    // No access time is kept: report the modification time for both.
                    self.u32(stat.mtime);
                    self.u32(stat.mtime);
                }
            }
            None => self.u32(0),
        }
    }
}

/// `ls -l` style line OpenSSH `sftp` prints for `ls -l`.
fn long_name(name: &str, stat: Stat) -> String {
    let mode = mode_string(stat.mode());
    format!(
        "{mode}    1 cellos   cellos   {:>10} {} {name}",
        stat.size,
        long_date(stat.mtime)
    )
}

/// `-rwxr-xr-x` of an `st_mode`.
fn mode_string(mode: u32) -> String {
    let mut out = String::with_capacity(10);
    out.push(match mode & 0o170_000 {
        0o120_000 => 'l',
        0o040_000 => 'd',
        _ => '-',
    });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// `Mon DD  YYYY` (UTC) of `secs` since the epoch.
fn long_date(secs: u32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    // Days to a civil date (Howard Hinnant's algorithm; the epoch is past 0000-03-01).
    let z = i64::from(secs / 86_400) + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{} {day:>2} {year:>5}", MONTHS[(month - 1) as usize])
}

/// One SFTP server per subsystem channel.
pub struct Server {
    inbox: Vec<u8>,
    started: bool,
    handles: Vec<Option<Handle>>,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        Self {
            inbox: Vec::new(),
            started: false,
            handles: Vec::new(),
        }
    }

    /// Channel bytes from the client.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.inbox.extend_from_slice(bytes);
    }

    /// Whether the reactor may read more client data.
    pub fn accepts_input(&self) -> bool {
        self.inbox.len() < INBOX_LIMIT
    }

    /// No complete message is waiting.
    pub fn idle(&self) -> bool {
        match self.inbox.get(..4) {
            Some(len) => {
                let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
                self.inbox.len() < 4 + len
            }
            None => true,
        }
    }

    /// Answer the buffered requests while the replies fit in `room` output bytes.
    pub fn step<F: Fs>(&mut self, fs: &mut F, room: usize) -> Result<Vec<u8>, Fatal> {
        let mut out = Vec::new();
        let mut at = 0;
        let result = loop {
            if out.len() + REPLY_MAX > room {
                break Ok(());
            }
            let Some(len) = self.inbox.get(at..at + 4) else {
                break Ok(());
            };
            let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
            if len == 0 || len > MAX_MESSAGE {
                break Err(Fatal("sftp message length out of bounds"));
            }
            if self.inbox.len() < at + 4 + len {
                break Ok(());
            }
            let message = self.inbox[at + 4..at + 4 + len].to_vec();
            at += 4 + len;
            match self.message(fs, &message) {
                Ok(reply) => {
                    out.extend_from_slice(&(reply.len() as u32).to_be_bytes());
                    out.extend_from_slice(&reply);
                }
                Err(fatal) => break Err(fatal),
            }
        };
        self.inbox.drain(..at);
        result.map(|()| out)
    }

    /// The subsystem ends: give up every handle.
    pub fn close<F: Fs>(&mut self, fs: &mut F) {
        for handle in self.handles.drain(..).flatten() {
            if let Handle::Reader { path } | Handle::Writer { path, .. } = handle {
                fs.release(&path);
            }
        }
    }

    fn message<F: Fs>(&mut self, fs: &mut F, message: &[u8]) -> Result<Vec<u8>, Fatal> {
        let mut r = Cursor { rest: message };
        let kind = r.u8().ok_or(Fatal("empty sftp message"))?;
        if !self.started {
            if kind != FXP_INIT || r.u32().is_none() {
                return Err(Fatal("sftp session must start with INIT"));
            }
            self.started = true;
            let mut w = Out(Vec::new());
            w.u8(FXP_VERSION);
            w.u32(VERSION);
            return Ok(w.0);
        }
        if kind == FXP_INIT {
            return Err(Fatal("second sftp INIT"));
        }
        let id = r.u32().ok_or(Fatal("sftp request without id"))?;
        let reply = self.request(fs, kind, &mut r).unwrap_or_else(Reply::Status);
        Ok(encode(id, reply))
    }

    fn path(r: &mut Cursor) -> Result<String, Status> {
        let raw = r.string().ok_or(BAD)?;
        let text = core::str::from_utf8(raw).map_err(|_| (FX_NO_SUCH_FILE, "path is not UTF-8"))?;
        if text.len() > MAX_PATH || text.contains('\0') {
            return Err((FX_FAILURE, "path too long or invalid"));
        }
        let path = normalize(text);
        if protected(&path) {
            return Err((FX_PERMISSION_DENIED, "sshd's own store is not served"));
        }
        Ok(path)
    }

    fn slot(&self, r: &mut Cursor) -> Result<usize, Status> {
        const INVALID: Status = (FX_FAILURE, "invalid handle");
        let raw = r.string().ok_or(BAD)?;
        let index = u32::from_be_bytes(raw.try_into().map_err(|_| INVALID)?) as usize;
        match self.handles.get(index) {
            Some(Some(_)) => Ok(index),
            _ => Err(INVALID),
        }
    }

    fn insert(&mut self, handle: Handle) -> Result<Reply, Status> {
        let free = self.handles.iter().position(Option::is_none);
        let index = match free {
            Some(index) => index,
            None if self.handles.len() < MAX_HANDLES => {
                self.handles.push(None);
                self.handles.len() - 1
            }
            None => return Err((FX_FAILURE, "too many open handles")),
        };
        self.handles[index] = Some(handle);
        Ok(Reply::Handle(index))
    }

    fn request<F: Fs>(&mut self, fs: &mut F, kind: u8, r: &mut Cursor) -> Result<Reply, Status> {
        const OK: Reply = Reply::Status((FX_OK, "ok"));
        match kind {
            FXP_REALPATH => {
                let path = Self::path(r)?;
                Ok(Reply::Name(vec![(path.clone(), path, None)]))
            }
            FXP_STAT | FXP_LSTAT => {
                let path = Self::path(r)?;
                fs.stat(&path).map(Reply::Attrs).map_err(fs_status)
            }
            FXP_FSTAT => {
                let index = self.slot(r)?;
                match &self.handles[index] {
                    Some(Handle::Reader { path }) | Some(Handle::Writer { path, .. }) => {
                        fs.stat(path).map(Reply::Attrs).map_err(fs_status)
                    }
                    _ => Err((FX_FAILURE, "not a file handle")),
                }
            }
            FXP_OPEN => {
                let path = Self::path(r)?;
                let flags = r.u32().ok_or(BAD)?;
                r.attrs().ok_or(BAD)?;
                self.open(fs, path, flags)
            }
            FXP_CLOSE => {
                let index = self.slot(r)?;
                if let Some(Handle::Reader { path } | Handle::Writer { path, .. }) =
                    self.handles[index].take()
                {
                    fs.release(&path);
                }
                Ok(OK)
            }
            FXP_READ => {
                let index = self.slot(r)?;
                let offset = r.u64().ok_or(BAD)?;
                let len = r.u32().ok_or(BAD)?.min(READ_MAX) as usize;
                let path = match &self.handles[index] {
                    Some(Handle::Reader { path })
                    | Some(Handle::Writer {
                        path,
                        readable: true,
                        ..
                    }) => path,
                    _ => return Err((FX_FAILURE, "handle not open for reading")),
                };
                let mut buf = vec![0u8; len];
                match fs.read(path, offset, &mut buf).map_err(fs_status)? {
                    0 => Err((FX_EOF, "end of file")),
                    n => {
                        buf.truncate(n);
                        Ok(Reply::Data(buf))
                    }
                }
            }
            FXP_WRITE => {
                let index = self.slot(r)?;
                let offset = r.u64().ok_or(BAD)?;
                let data = r.string().ok_or(BAD)?;
                let Some(Handle::Writer { path, size, .. }) = &mut self.handles[index] else {
                    return Err((FX_FAILURE, "handle not open for writing"));
                };
                write(fs, path, size, offset, data)?;
                Ok(OK)
            }
            FXP_OPENDIR => {
                let path = Self::path(r)?;
                let mut entries = fs.list(&path).map_err(fs_status)?;
                // sshd's own store never shows up as something to open.
                if path == "/srv" {
                    entries.retain(|(name, _)| !name.eq_ignore_ascii_case("sshd"));
                }
                self.insert(Handle::Dir { entries, next: 0 })
            }
            FXP_READDIR => {
                let index = self.slot(r)?;
                let Some(Handle::Dir { entries, next }) = &mut self.handles[index] else {
                    return Err((FX_FAILURE, "not a directory handle"));
                };
                if *next >= entries.len() {
                    return Err((FX_EOF, "end of directory"));
                }
                let mut names = Vec::new();
                let mut bytes = 0;
                while *next < entries.len() && bytes < DIR_REPLY_BYTES {
                    let (name, stat) = &entries[*next];
                    let long = long_name(name, *stat);
                    bytes += name.len() + long.len() + 32;
                    names.push((name.clone(), long, Some(*stat)));
                    *next += 1;
                }
                Ok(Reply::Name(names))
            }
            FXP_REMOVE => {
                let path = Self::path(r)?;
                fs.remove(&path).map(|()| OK).map_err(fs_status)
            }
            FXP_MKDIR => {
                let path = Self::path(r)?;
                r.attrs().ok_or(BAD)?;
                fs.mkdir(&path).map(|()| OK).map_err(fs_status)
            }
            FXP_RMDIR => {
                let path = Self::path(r)?;
                fs.rmdir(&path).map(|()| OK).map_err(fs_status)
            }
            FXP_RENAME => {
                let from = Self::path(r)?;
                let to = Self::path(r)?;
                fs.rename(&from, &to).map(|()| OK).map_err(fs_status)
            }
            FXP_SETSTAT => {
                let path = Self::path(r)?;
                let attrs = r.attrs().ok_or(BAD)?;
                let stat = fs.stat(&path).map_err(fs_status)?;
                let size = set_size(fs, &path, stat, &attrs)?;
                set_time(fs, &path, &attrs)?;
                set_perm(fs, &path, &attrs)?;
                // A write handle on the same file continues from the new end.
                for handle in self.handles.iter_mut().flatten() {
                    if let Handle::Writer {
                        path: open,
                        size: at,
                        ..
                    } = handle
                    {
                        if *open == path {
                            *at = size;
                        }
                    }
                }
                Ok(OK)
            }
            FXP_FSETSTAT => {
                let index = self.slot(r)?;
                let attrs = r.attrs().ok_or(BAD)?;
                match &mut self.handles[index] {
                    Some(Handle::Writer { path, size, .. }) => {
                        let stat = Stat::file(*size);
                        *size = set_size(fs, path, stat, &attrs)?;
                        set_time(fs, path, &attrs)?;
                        set_perm(fs, path, &attrs)?;
                        Ok(OK)
                    }
                    // No size through a read or directory handle; a time is set
                    // through a read handle as SETSTAT would (the VFS decides).
                    _ if attrs.size.is_some() => {
                        Err((FX_PERMISSION_DENIED, "handle not open for writing"))
                    }
                    _ if attrs.extended => Err((FX_OP_UNSUPPORTED, "no extended attributes")),
                    Some(Handle::Reader { path }) => {
                        let path = path.clone();
                        set_time(fs, &path, &attrs)?;
                        set_perm(fs, &path, &attrs).map(|()| OK)
                    }
                    _ => Ok(OK),
                }
            }
            // OpenSSH sends the target first, then the new link's path (the reverse
            // of the v3 draft). The target is stored as given, never normalised.
            FXP_SYMLINK => {
                let raw = r.string().ok_or(BAD)?;
                let link = Self::path(r)?;
                let target =
                    core::str::from_utf8(raw).map_err(|_| (FX_FAILURE, "target is not UTF-8"))?;
                if target.is_empty() || target.len() > MAX_PATH || target.contains('\0') {
                    return Err((FX_FAILURE, "target too long or invalid"));
                }
                let resolved = if target.starts_with('/') {
                    normalize(target)
                } else {
                    let parent = link.rfind('/').map_or("/", |at| &link[..at.max(1)]);
                    normalize(&format!("{parent}/{target}"))
                };
                if protected(&resolved) {
                    return Err((FX_PERMISSION_DENIED, "sshd's own store is not served"));
                }
                fs.symlink(&link, target).map(|()| OK).map_err(fs_status)
            }
            FXP_READLINK => {
                let path = Self::path(r)?;
                let target = fs.read_link(&path).map_err(fs_status)?;
                Ok(Reply::Name(vec![(target.clone(), target, None)]))
            }
            // EXTENDED (none advertised) and anything else.
            _ => Err((FX_OP_UNSUPPORTED, "operation not supported")),
        }
    }

    fn open<F: Fs>(&mut self, fs: &mut F, path: String, flags: u32) -> Result<Reply, Status> {
        let writing = flags & (PF_WRITE | PF_APPEND | PF_CREAT | PF_TRUNC) != 0;
        if !writing {
            if flags & PF_READ == 0 {
                return Err(BAD);
            }
            let stat = fs.stat(&path).map_err(fs_status)?;
            if stat.dir {
                return Err((FX_FAILURE, "is a directory"));
            }
            if stat.link {
                return Err((FX_FAILURE, "is a symbolic link (links are not followed)"));
            }
            return self.insert(Handle::Reader { path });
        }
        if flags & (PF_WRITE | PF_APPEND) == 0 {
            return Err(BAD);
        }
        let existing = match fs.stat(&path) {
            Ok(stat) => Some(stat),
            Err(FsError::NotFound) => None,
            Err(error) => return Err(fs_status(error)),
        };
        if existing.is_some_and(|stat| stat.dir) {
            return Err((FX_FAILURE, "is a directory"));
        }
        if existing.is_some_and(|stat| stat.link) {
            return Err((FX_FAILURE, "is a symbolic link (links are not followed)"));
        }
        if existing.is_some() && flags & PF_EXCL != 0 {
            return Err((FX_FAILURE, "file exists"));
        }
        let size = match existing {
            Some(stat) if flags & PF_TRUNC == 0 => stat.size,
            None if flags & PF_CREAT == 0 => return Err((FX_NO_SUCH_FILE, "no such file")),
            _ => {
                fs.create(&path).map_err(fs_status)?;
                0
            }
        };
        self.insert(Handle::Writer {
            path,
            size,
            readable: flags & PF_READ != 0,
        })
    }
}

/// Apply `attrs` to `path`, which `stat` describes; the file's size afterwards.
/// Only the size is stored: one VFS `Truncate` cuts or grows with zeros.
fn set_size<F: Fs>(fs: &mut F, path: &str, stat: Stat, attrs: &Attrs) -> Result<u64, Status> {
    if attrs.extended {
        return Err((FX_OP_UNSUPPORTED, "no extended attributes"));
    }
    let Some(want) = attrs.size else {
        return Ok(stat.size);
    };
    if stat.dir {
        return Err((FX_FAILURE, "is a directory"));
    }
    if stat.link {
        return Err((FX_FAILURE, "is a symbolic link"));
    }
    if want == stat.size {
        return Ok(want);
    }
    fs.truncate(path, want).map_err(fs_status)?;
    Ok(want)
}

/// Apply the modification time of `attrs`, if any. A backend that keeps no times
/// (`Unsupported`) leaves it unset without failing the request, as before times
/// were kept: `scp -p` to such a volume still copies.
fn set_time<F: Fs>(fs: &mut F, path: &str, attrs: &Attrs) -> Result<(), Status> {
    let Some(mtime) = attrs.mtime else {
        return Ok(());
    };
    match fs.set_mtime(path, mtime) {
        Ok(()) | Err(FsError::Unsupported) => Ok(()),
        Err(error) => Err(fs_status(error)),
    }
}

/// Apply the permission bits of `attrs`, if any, as [`set_time`] does the time:
/// a backend that keeps none (`Unsupported`) leaves them unset, and a link (the
/// VFS refuses it) too, since SFTP v3 clients send the mode of every file they copy.
fn set_perm<F: Fs>(fs: &mut F, path: &str, attrs: &Attrs) -> Result<(), Status> {
    let Some(perm) = attrs.perm else {
        return Ok(());
    };
    if fs.stat(path).is_ok_and(|stat| stat.link) {
        return Ok(());
    }
    match fs.set_perm(path, perm) {
        Ok(()) | Err(FsError::Unsupported) => Ok(()),
        Err(error) => Err(fs_status(error)),
    }
}

/// One `WRITE` of `data` at `offset` through a handle whose file is `*size` long.
fn write<F: Fs>(
    fs: &mut F,
    path: &str,
    size: &mut u64,
    offset: u64,
    data: &[u8],
) -> Result<(), Status> {
    if data.is_empty() {
        return Ok(());
    }
    let end = offset
        .checked_add(data.len() as u64)
        .ok_or((FX_FAILURE, "write range overflows"))?;
    if offset > *size {
        let gap = offset - *size;
        if gap > GAP_MAX {
            return Err((FX_OP_UNSUPPORTED, "write leaves too large a hole"));
        }
        let zeros = vec![0u8; gap as usize];
        fs.append(path, &zeros).map_err(fs_status)?;
        *size = offset;
    }
    if offset == *size {
        fs.append(path, data).map_err(fs_status)?;
    } else {
        fs.write_at(path, offset, data).map_err(fs_status)?;
    }
    *size = (*size).max(end);
    Ok(())
}

fn encode(id: u32, reply: Reply) -> Vec<u8> {
    let mut w = Out(Vec::new());
    match reply {
        Reply::Status((code, message)) => {
            w.u8(FXP_STATUS);
            w.u32(id);
            w.u32(code);
            w.string(message.as_bytes());
            w.string(b"en");
        }
        Reply::Handle(index) => {
            w.u8(FXP_HANDLE);
            w.u32(id);
            w.string(&(index as u32).to_be_bytes());
        }
        Reply::Data(bytes) => {
            w.u8(FXP_DATA);
            w.u32(id);
            w.string(&bytes);
        }
        Reply::Name(names) => {
            w.u8(FXP_NAME);
            w.u32(id);
            w.u32(names.len() as u32);
            for (name, long, stat) in names {
                w.string(name.as_bytes());
                w.string(long.as_bytes());
                w.attrs(stat);
            }
        }
        Reply::Attrs(stat) => {
            w.u8(FXP_ATTRS);
            w.u32(id);
            w.attrs(Some(stat));
        }
    }
    w.0
}

#[cfg(test)]
mod tests;
