//! Explicit opt-in gate and local CLI control for inbound `sshd`.
//!
//! Inbound `sshd` is **disabled by default**: daemon mode refuses to open TCP
//! port 22 until `/srv/sshd/enabled` exists as a non-empty regular file AND
//! `/srv/sshd/authorized_keys` holds at least one valid `ssh-ed25519` public key.
//! Because VFS `access::srv_owner` admits `/srv/sshd/**` only to the signed
//! `sshd` image, this module handles both the daemon preflight/accept check and
//! the local operator subcommands (`status`, `enable`, `disable`, `key …`).

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use crate::{authorized_keys, base64, host_key};

pub const SRV_ROOT: &str = "/srv";
pub const DIR: &str = "/srv/sshd";
pub const ENABLED_PATH: &str = "/srv/sshd/enabled";
pub const KEYS_PATH: &str = "/srv/sshd/authorized_keys";
pub const SEED_PATH: &str = "/srv/sshd/host_ed25519.seed";

const MAX_KEYS_FILE: usize = 16 * 1024;
const MAX_ENABLED_FILE: usize = 16;
const ENABLED_BYTES: &[u8] = b"1\n";

/// Error returned by [`Store`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    NotFound,
    #[allow(dead_code)] // returned by the bare-metal VfsStore
    Denied,
    Io,
}

/// Abstract VFS operations for `/srv/sshd/**` and key-file reads, so every
/// control rule runs as a deterministic host unit test.
pub trait Store {
    fn stat(&mut self, path: &str) -> Result<(u64, bool), StoreError>;
    fn read_file(&mut self, path: &str, max: usize) -> Result<Vec<u8>, StoreError>;
    fn mkdir(&mut self, path: &str) -> Result<(), StoreError>;
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), StoreError>;
    fn unlink(&mut self, path: &str) -> Result<(), StoreError>;
}

/// Source of public key material for `sshd enable` / `sshd key add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// Path to a file containing one or more plain `ssh-ed25519` lines.
    File(String),
    /// Inline `ssh-ed25519 <base64> [comment]` text passed via `--key`.
    Inline(String),
}

/// Parsed CLI command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Daemon,
    Status,
    Enable(Option<KeySource>),
    Disable,
    KeyList,
    KeyAdd(KeySource),
    KeyClear,
    Help,
    UsageError(&'static str),
}

/// Structured result of one CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: usize,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    fn ok(stdout: String) -> Self {
        Self {
            code: 0,
            stdout,
            stderr: String::new(),
        }
    }

    fn err(code: usize, msg: impl Into<String>) -> Self {
        Self {
            code,
            stdout: String::new(),
            stderr: msg.into(),
        }
    }
}

const USAGE: &str = "\
usage: sshd [command]
  (no args) | daemon                     start the SSH-2.0 daemon (requires enabled + key)
  status                                 show enabled state, keys, host key, and listener
  enable [<pubkey-file> | --key LINE]    add key (optional) and enable inbound sshd
  disable                                disable inbound sshd (refuses new logins at once)
  key list                               list authorized ssh-ed25519 keys
  key add <pubkey-file> | --key LINE     add ssh-ed25519 key(s) without changing enabled state
  key clear                              remove all authorized keys and disable sshd
  -h | --help                            show this help\n";

impl Command {
    /// Parse argv (without `argv[0]`, as returned by `ostd::args()`).
    pub fn parse(args: &[String]) -> Self {
        let strs: Vec<&str> = args.iter().map(String::as_str).collect();
        match strs.as_slice() {
            [] | ["daemon"] => Self::Daemon,
            ["status"] => Self::Status,
            ["enable"] => Self::Enable(None),
            ["enable", "--key", line] => Self::Enable(Some(KeySource::Inline(String::from(*line)))),
            ["enable", file] if !file.starts_with('-') => {
                Self::Enable(Some(KeySource::File(String::from(*file))))
            }
            ["enable", ..] => {
                Self::UsageError("usage: sshd enable [<pubkey-file> | --key \"ssh-ed25519 ...\"]\n")
            }
            ["disable"] => Self::Disable,
            ["key", "list"] => Self::KeyList,
            ["key", "add", "--key", line] => Self::KeyAdd(KeySource::Inline(String::from(*line))),
            ["key", "add", file] if !file.starts_with('-') => {
                Self::KeyAdd(KeySource::File(String::from(*file)))
            }
            ["key", "clear"] => Self::KeyClear,
            ["key", ..] => Self::UsageError(
                "usage: sshd key list | add (<pubkey-file> | --key \"ssh-ed25519 ...\") | clear\n",
            ),
            ["-h"] | ["--help"] | ["help"] => Self::Help,
            _ => Self::UsageError(USAGE),
        }
    }

    /// Whether this command needs the VFS service before running.
    pub fn needs_vfs(&self) -> bool {
        !matches!(self, Self::Help | Self::UsageError(_))
    }
}

/// One validated `ssh-ed25519` line from `authorized_keys`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEntry {
    pub key: [u8; 32],
    pub canonical_line: String,
    pub comment: String,
}

/// Parse every valid plain `ssh-ed25519 <base64> [comment]` line from `text`.
/// Blank lines and `#` comments are skipped; lines with OpenSSH options, other
/// key types, or malformed base64 are rejected (ignored).
pub fn parse_key_entries(text: &[u8]) -> Vec<KeyEntry> {
    let mut entries = Vec::new();
    for raw_line in text.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let trimmed = trim_ascii_start(line);
        if trimmed.is_empty() || trimmed[0] == b'#' {
            continue;
        }
        let Ok(s) = core::str::from_utf8(trimmed) else {
            continue;
        };
        let mut parts = s.split([' ', '\t']).filter(|p| !p.is_empty());
        let Some(kind) = parts.next() else { continue };
        if kind.as_bytes() != authorized_keys::KEY_TYPE {
            continue;
        }
        let Some(b64) = parts.next() else { continue };
        let Some(blob) = base64::decode(b64.as_bytes()) else {
            continue;
        };
        let Some(key) = authorized_keys::ed25519_from_blob(&blob) else {
            continue;
        };
        // Preserve any trailing comment (trimmed), collapsing internal leading whitespace.
        let comment = s.split_once(b64).map(|(_, rest)| rest.trim()).unwrap_or("");
        let canonical_line = if comment.is_empty() {
            format!("ssh-ed25519 {b64}")
        } else {
            format!("ssh-ed25519 {b64} {comment}")
        };
        entries.push(KeyEntry {
            key,
            canonical_line,
            comment: String::from(comment),
        });
    }
    entries
}

fn trim_ascii_start(mut b: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = b.split_first() {
        if first == b' ' || first == b'\t' {
            b = rest;
        } else {
            break;
        }
    }
    b
}

/// OpenSSH-style `SHA256:<unpadded-base64>` fingerprint of a raw 32-byte Ed25519 public key.
pub fn key_fingerprint(pk: &[u8; 32]) -> String {
    let mut blob = Vec::with_capacity(4 + 11 + 4 + 32);
    blob.extend_from_slice(&(11u32).to_be_bytes());
    blob.extend_from_slice(authorized_keys::KEY_TYPE);
    blob.extend_from_slice(&(32u32).to_be_bytes());
    blob.extend_from_slice(pk);
    let digest = Sha256::digest(&blob);
    let mut s = String::from("SHA256:");
    base64::encode_unpadded(&digest, &mut s);
    s
}

/// Resolve `raw` against `caller_cwd` (default `"/"`), collapsing `.`, `..`, and repeated `/`.
pub fn resolve_path(caller_cwd: Option<&str>, raw: &str) -> String {
    let base = if raw.starts_with('/') {
        ""
    } else {
        caller_cwd.filter(|c| c.starts_with('/')).unwrap_or("/")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(raw.split('/')) {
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

/// Case-insensitive guard against reading sshd's own store as a user key-file path.
pub fn is_protected_sshd_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/srv/sshd" || lower.starts_with("/srv/sshd/")
}

/// True only when `/srv/sshd/enabled` is a non-empty regular file (≤ 16 bytes).
pub fn is_enabled<S: Store>(store: &mut S) -> bool {
    matches!(store.stat(ENABLED_PATH), Ok((len, false)) if len > 0 && len <= MAX_ENABLED_FILE as u64)
}

/// Preflight gate for daemon startup: requires explicit enablement AND ≥ 1 valid key.
pub fn require_enabled<S: Store>(store: &mut S) -> Result<(), &'static str> {
    if !is_enabled(store) {
        return Err(
            "disabled by default: run 'sshd enable [<pubkey-file> | --key \"ssh-ed25519 ...\"]' from a local terminal first",
        );
    }
    let keys = read_keys(store);
    if keys.is_empty() {
        return Err("/srv/sshd/authorized_keys holds no valid ssh-ed25519 key");
    }
    Ok(())
}

fn read_keys<S: Store>(store: &mut S) -> Vec<KeyEntry> {
    match store.read_file(KEYS_PATH, MAX_KEYS_FILE) {
        Ok(bytes) => parse_key_entries(&bytes),
        Err(_) => Vec::new(),
    }
}

fn ensure_sshd_dir<S: Store>(store: &mut S) -> Result<(), &'static str> {
    if !matches!(store.stat(SRV_ROOT), Ok((_, true))) {
        return Err("/srv is not mounted (attach a provisioned CellosFS disk)");
    }
    match store.stat(DIR) {
        Ok((_, true)) => Ok(()),
        Ok((_, false)) => Err("/srv/sshd is a file"),
        Err(_) => store.mkdir(DIR).map_err(|_| "cannot create /srv/sshd"),
    }
}

fn read_key_source<S: Store>(
    store: &mut S,
    source: &KeySource,
    caller_cwd: Option<&str>,
) -> Result<Vec<KeyEntry>, String> {
    let raw_bytes = match source {
        KeySource::Inline(line) => line.as_bytes().to_vec(),
        KeySource::File(path) => {
            let resolved = resolve_path(caller_cwd, path);
            if is_protected_sshd_path(&resolved) {
                return Err(format!(
                    "sshd: refusing to read protected path {resolved}\n"
                ));
            }
            store
                .read_file(&resolved, MAX_KEYS_FILE)
                .map_err(|_| format!("sshd: cannot read public key file {resolved}\n"))?
        }
    };
    let parsed = parse_key_entries(&raw_bytes);
    if parsed.is_empty() {
        return Err(String::from(
            "sshd: no valid plain ssh-ed25519 key found (options and other key types are refused)\n",
        ));
    }
    Ok(parsed)
}

fn add_keys<S: Store>(store: &mut S, incoming: &[KeyEntry]) -> Result<(usize, usize), String> {
    ensure_sshd_dir(store).map_err(|e| format!("sshd: {e}\n"))?;
    let mut existing = read_keys(store);
    let mut added = 0usize;
    for entry in incoming {
        if !existing.iter().any(|k| k.key == entry.key) {
            existing.push(entry.clone());
            added += 1;
        }
    }
    let mut encoded = String::new();
    for entry in &existing {
        encoded.push_str(&entry.canonical_line);
        encoded.push('\n');
    }
    if encoded.len() > MAX_KEYS_FILE {
        return Err(format!(
            "sshd: authorized_keys would exceed {MAX_KEYS_FILE} bytes\n"
        ));
    }
    store
        .write_file(KEYS_PATH, encoded.as_bytes())
        .map_err(|_| String::from("sshd: cannot write /srv/sshd/authorized_keys\n"))?;
    let verified = store
        .read_file(KEYS_PATH, MAX_KEYS_FILE)
        .map_err(|_| String::from("sshd: cannot read back /srv/sshd/authorized_keys\n"))?;
    if verified != encoded.as_bytes() {
        return Err(String::from(
            "sshd: /srv/sshd/authorized_keys did not persist\n",
        ));
    }
    Ok((added, existing.len()))
}

/// Execute one non-daemon CLI command against `store`.
/// `listener` is `Some(owner_cell_id)` when TCP port 22 is currently listening.
pub fn execute<S: Store>(
    store: &mut S,
    cmd: Command,
    caller_cwd: Option<&str>,
    listener: Option<u64>,
) -> Outcome {
    match cmd {
        Command::Help => Outcome::ok(String::from(USAGE)),
        Command::UsageError(msg) => Outcome::err(2, msg),
        Command::Daemon => Outcome::err(1, "sshd: internal error: daemon dispatched to CLI\n"),
        Command::Status => {
            let enabled = is_enabled(store);
            let keys = read_keys(store);
            let host_fp = match store.stat(SEED_PATH) {
                Ok((32, false)) => store
                    .read_file(SEED_PATH, 32)
                    .ok()
                    .and_then(|b| host_key::from_seed_bytes(&b))
                    .map(|kp| host_key::fingerprint(&kp))
                    .unwrap_or_else(|| String::from("unreadable")),
                _ => String::from("not generated yet"),
            };
            let state_str = if enabled {
                "enabled"
            } else {
                "disabled (default)"
            };
            let listener_str = match listener {
                Some(cell) => format!("active on 0.0.0.0:22 (cell {cell})"),
                None => String::from("inactive"),
            };
            Outcome::ok(format!(
                "state: {state_str}\nauthorized_keys: {}\nhost_key: {host_fp}\nlistener: {listener_str}\n",
                keys.len()
            ))
        }
        Command::Enable(source) => {
            if let Err(e) = ensure_sshd_dir(store) {
                return Outcome::err(1, format!("sshd: {e}\n"));
            }
            if let Some(src) = source {
                let incoming = match read_key_source(store, &src, caller_cwd) {
                    Ok(v) => v,
                    Err(e) => return Outcome::err(1, e),
                };
                if let Err(e) = add_keys(store, &incoming) {
                    return Outcome::err(1, e);
                }
            }
            let keys = read_keys(store);
            if keys.is_empty() {
                return Outcome::err(
                    1,
                    "sshd: cannot enable without an authorized key; pass <pubkey-file> or --key \"ssh-ed25519 ...\"\n",
                );
            }
            if store.write_file(ENABLED_PATH, ENABLED_BYTES).is_err() {
                return Outcome::err(1, "sshd: cannot write /srv/sshd/enabled\n");
            }
            match store.read_file(ENABLED_PATH, MAX_ENABLED_FILE) {
                Ok(back) if back == ENABLED_BYTES => Outcome::ok(format!(
                    "sshd: enabled ({} authorized key(s)). Run 'sshd &' to start listening on port 22.\n",
                    keys.len()
                )),
                _ => Outcome::err(1, "sshd: /srv/sshd/enabled did not persist\n"),
            }
        }
        Command::Disable => {
            if is_enabled(store) {
                if store.unlink(ENABLED_PATH).is_err() {
                    return Outcome::err(1, "sshd: cannot remove /srv/sshd/enabled\n");
                }
                if is_enabled(store) {
                    return Outcome::err(1, "sshd: /srv/sshd/enabled still present after unlink\n");
                }
            }
            let note = match listener {
                Some(cell) => format!(
                    "sshd: disabled (new logins refused immediately; listener cell {cell} is still running)\n"
                ),
                None => String::from("sshd: disabled\n"),
            };
            Outcome::ok(note)
        }
        Command::KeyList => {
            let keys = read_keys(store);
            if keys.is_empty() {
                return Outcome::ok(String::from("0 authorized keys\n"));
            }
            let mut out = String::new();
            for (idx, entry) in keys.iter().enumerate() {
                let fp = key_fingerprint(&entry.key);
                if entry.comment.is_empty() {
                    out.push_str(&format!("{}: ssh-ed25519 {fp}\n", idx + 1));
                } else {
                    out.push_str(&format!(
                        "{}: ssh-ed25519 {fp} {}\n",
                        idx + 1,
                        entry.comment
                    ));
                }
            }
            Outcome::ok(out)
        }
        Command::KeyAdd(src) => {
            let incoming = match read_key_source(store, &src, caller_cwd) {
                Ok(v) => v,
                Err(e) => return Outcome::err(1, e),
            };
            match add_keys(store, &incoming) {
                Ok((added, total)) => Outcome::ok(format!(
                    "sshd: added {added} key(s) ({total} total in /srv/sshd/authorized_keys)\n"
                )),
                Err(e) => Outcome::err(1, e),
            }
        }
        Command::KeyClear => {
            if store.stat(KEYS_PATH).is_ok() && store.unlink(KEYS_PATH).is_err() {
                return Outcome::err(1, "sshd: cannot remove /srv/sshd/authorized_keys\n");
            }
            if is_enabled(store) && store.unlink(ENABLED_PATH).is_err() {
                return Outcome::err(1, "sshd: cannot remove /srv/sshd/enabled\n");
            }
            Outcome::ok(String::from(
                "sshd: cleared authorized keys and disabled sshd\n",
            ))
        }
    }
}

#[cfg(target_os = "none")]
mod runtime {
    use super::*;
    use abi::syscall::service;
    use ostd::child_context::ChildContext;
    use ostd::clients::vfs::VfsClient;
    use ostd::io::{OutputStream, ProcessOutput};
    use ostd::service::provider_tid;
    use ostd::ViError;
    use wire::ipc::{NetResponse, IPC_BUF_SIZE};
    use wire::net_list::{self, PROTO_TCP};

    const WRITE_CHUNK: usize = 3 * 1024;
    const WRITE_TIMEOUT_NS: u64 = 30_000_000_000;
    const NET_CALL_TICKS: u64 = 100;
    const TCP_STATE_LISTEN: u8 = 0x0A;

    fn map_err(e: ViError) -> StoreError {
        match e {
            ViError::PermissionDenied => StoreError::Denied,
            ViError::NotFound => StoreError::NotFound,
            _ => StoreError::Io,
        }
    }

    pub struct VfsStore {
        vfs: VfsClient,
    }

    impl VfsStore {
        pub fn new() -> Self {
            Self {
                vfs: VfsClient::new(),
            }
        }
    }

    impl Store for VfsStore {
        fn stat(&mut self, path: &str) -> Result<(u64, bool), StoreError> {
            self.vfs.stat(path).map_err(map_err)
        }

        fn read_file(&mut self, path: &str, max: usize) -> Result<Vec<u8>, StoreError> {
            self.vfs.read_file_bounded(path, max).map_err(map_err)
        }

        fn mkdir(&mut self, path: &str) -> Result<(), StoreError> {
            self.vfs.mkdir(path).map_err(map_err)
        }

        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), StoreError> {
            if data.len() <= WRITE_CHUNK {
                return self.vfs.write_file(path, data).map_err(map_err);
            }
            let (first, rest) = data.split_at(WRITE_CHUNK);
            self.vfs.write_file(path, first).map_err(map_err)?;
            for chunk in rest.chunks(WRITE_CHUNK) {
                self.vfs.append_file(path, chunk).map_err(map_err)?;
            }
            Ok(())
        }

        fn unlink(&mut self, path: &str) -> Result<(), StoreError> {
            self.vfs.unlink(path).map_err(map_err)
        }
    }

    /// Query `service::NET` via raw `0x42` (`wire::net_list`) for a TCP listener on port 22.
    pub fn query_port22_listener() -> Option<u64> {
        let net_tid = provider_tid(service::NET)?;
        let mut after = 0u32;
        for _ in 0..16 {
            let mut reply = [0u8; IPC_BUF_SIZE];
            let req = net_list::encode_request(after);
            let bytes = ostd::ipc::call_bytes(net_tid, &req, &mut reply, NET_CALL_TICKS).ok()?;
            let NetResponse::Data(page) = wire::ipc::decode::<NetResponse<'_>>(bytes).ok()? else {
                return None;
            };
            let (next, records) = net_list::decode_page(page)?;
            for rec in records {
                if rec.proto == PROTO_TCP && rec.state == TCP_STATE_LISTEN && rec.local_port == 22 {
                    return Some(rec.owner_cell);
                }
            }
            if next == 0 {
                break;
            }
            after = next;
        }
        None
    }

    fn write_stream(stream: &OutputStream, text: &str) {
        if text.is_empty() {
            return;
        }
        let deadline = ostd::session::monotonic_ns()
            .ok()
            .and_then(|now| now.checked_add(WRITE_TIMEOUT_NS))
            .filter(|&d| d != u64::MAX)
            .unwrap_or(0);
        let _ = stream.write_all(text.as_bytes(), deadline);
    }

    pub fn emit_output(stdout: &str, stderr: &str) {
        if let Ok(output) = ProcessOutput::read_own() {
            write_stream(output.stdout(), stdout);
            write_stream(output.stderr(), stderr);
            return;
        }
        for line in stdout.lines() {
            crate::log(line);
        }
        for line in stderr.lines() {
            crate::log(line);
        }
    }

    pub fn emit_daemon_error(why: &str) {
        let line = format!("[sshd] refusing to start: {why}\n");
        if let Ok(output) = ProcessOutput::read_own() {
            write_stream(output.stderr(), &line);
        }
        crate::log2("[sshd] refusing to start: ", why);
    }

    pub fn caller_pwd() -> Option<String> {
        let ctx = ChildContext::read_own().ok()?;
        ctx.environment()
            .find(|(k, _)| *k == "PWD")
            .map(|(_, v)| String::from(v))
    }

    pub fn is_enabled_vfs() -> bool {
        let mut store = VfsStore::new();
        super::is_enabled(&mut store)
    }

    pub fn require_enabled_vfs() -> Result<(), &'static str> {
        let mut store = VfsStore::new();
        super::require_enabled(&mut store)
    }

    pub fn run_cli(cmd: Command) -> usize {
        let pwd = caller_pwd();
        let listener = if matches!(cmd, Command::Status | Command::Disable) {
            query_port22_listener()
        } else {
            None
        };
        let mut store = VfsStore::new();
        let outcome = super::execute(&mut store, cmd, pwd.as_deref(), listener);
        emit_output(&outcome.stdout, &outcome.stderr);
        outcome.code
    }
}

#[cfg(target_os = "none")]
pub use runtime::{emit_daemon_error, is_enabled_vfs, require_enabled_vfs, run_cli};

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    const B64_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";
    const B64_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg";

    #[derive(Default)]
    struct FakeStore {
        dirs: Vec<String>,
        files: BTreeMap<String, Vec<u8>>,
    }

    impl FakeStore {
        fn with_srv() -> Self {
            Self {
                dirs: alloc::vec![String::from("/"), String::from("/srv")],
                files: BTreeMap::new(),
            }
        }
    }

    impl Store for FakeStore {
        fn stat(&mut self, path: &str) -> Result<(u64, bool), StoreError> {
            if self.dirs.iter().any(|d| d == path) {
                return Ok((0, true));
            }
            if let Some(bytes) = self.files.get(path) {
                return Ok((bytes.len() as u64, false));
            }
            Err(StoreError::NotFound)
        }

        fn read_file(&mut self, path: &str, max: usize) -> Result<Vec<u8>, StoreError> {
            let bytes = self.files.get(path).ok_or(StoreError::NotFound)?;
            if bytes.len() > max {
                return Err(StoreError::Io);
            }
            Ok(bytes.clone())
        }

        fn mkdir(&mut self, path: &str) -> Result<(), StoreError> {
            if !self.dirs.iter().any(|d| d == path) {
                self.dirs.push(String::from(path));
            }
            Ok(())
        }

        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), StoreError> {
            self.files.insert(String::from(path), data.to_vec());
            Ok(())
        }

        fn unlink(&mut self, path: &str) -> Result<(), StoreError> {
            self.files.remove(path).ok_or(StoreError::NotFound)?;
            Ok(())
        }
    }

    fn s(args: &[&str]) -> Vec<String> {
        args.iter().map(|&x| String::from(x)).collect()
    }

    #[test]
    fn cli_grammar_parses_all_subcommands_and_rejects_bad_forms() {
        assert_eq!(Command::parse(&s(&[])), Command::Daemon);
        assert_eq!(Command::parse(&s(&["daemon"])), Command::Daemon);
        assert_eq!(Command::parse(&s(&["status"])), Command::Status);
        assert_eq!(Command::parse(&s(&["enable"])), Command::Enable(None));
        assert_eq!(
            Command::parse(&s(&["enable", "/mnt/sd/id.pub"])),
            Command::Enable(Some(KeySource::File(String::from("/mnt/sd/id.pub"))))
        );
        assert_eq!(
            Command::parse(&s(&["enable", "--key", "ssh-ed25519 AAAA"])),
            Command::Enable(Some(KeySource::Inline(String::from("ssh-ed25519 AAAA"))))
        );
        assert_eq!(Command::parse(&s(&["disable"])), Command::Disable);
        assert_eq!(Command::parse(&s(&["key", "list"])), Command::KeyList);
        assert_eq!(Command::parse(&s(&["key", "clear"])), Command::KeyClear);
        assert_eq!(Command::parse(&s(&["--help"])), Command::Help);
        assert!(!Command::Help.needs_vfs());
        assert!(Command::Status.needs_vfs());
        assert!(Command::Daemon.needs_vfs());
        assert!(matches!(
            Command::parse(&s(&["enable", "--unknown"])),
            Command::UsageError(_)
        ));
        assert!(matches!(
            Command::parse(&s(&["bogus"])),
            Command::UsageError(_)
        ));
    }

    #[test]
    fn disabled_by_default_and_refuses_enable_without_valid_key() {
        let mut store = FakeStore::with_srv();
        assert!(!is_enabled(&mut store));
        assert!(require_enabled(&mut store).is_err());

        let status = execute(&mut store, Command::Status, None, None);
        assert_eq!(status.code, 0);
        assert!(status.stdout.contains("state: disabled (default)"));
        assert!(status.stdout.contains("authorized_keys: 0"));
        assert!(status.stdout.contains("listener: inactive"));

        // Enabling without a key must fail closed.
        let denied = execute(&mut store, Command::Enable(None), None, None);
        assert_eq!(denied.code, 1);
        assert!(denied
            .stderr
            .contains("cannot enable without an authorized key"));
        assert!(!is_enabled(&mut store));

        // OpenSSH key options or non-ed25519 keys are rejected without enabling.
        let bad = execute(
            &mut store,
            Command::Enable(Some(KeySource::Inline(format!(
                "from=\"10.0.0.1\" ssh-ed25519 {B64_A}"
            )))),
            None,
            None,
        );
        assert_eq!(bad.code, 1);
        assert!(!is_enabled(&mut store));
    }

    #[test]
    fn enable_deduplicates_keys_allows_daemon_and_disable_revokes() {
        let mut store = FakeStore::with_srv();
        let line_a = format!("ssh-ed25519 {B64_A} alice@host");
        let out = execute(
            &mut store,
            Command::Enable(Some(KeySource::Inline(line_a.clone()))),
            None,
            None,
        );
        assert_eq!(out.code, 0, "stderr: {}", out.stderr);
        assert!(is_enabled(&mut store));
        assert!(require_enabled(&mut store).is_ok());

        // Adding the same key again deduplicates; adding a second key increments to 2.
        let dup = execute(
            &mut store,
            Command::KeyAdd(KeySource::Inline(line_a)),
            None,
            None,
        );
        assert_eq!(dup.code, 0);
        assert!(dup.stdout.contains("added 0 key(s) (1 total"));

        store.files.insert(
            String::from("/data/bob.pub"),
            format!("# comment\nssh-ed25519 {B64_B} bob@host\n").into_bytes(),
        );
        let add_b = execute(
            &mut store,
            Command::KeyAdd(KeySource::File(String::from("bob.pub"))),
            Some("/data"),
            None,
        );
        assert_eq!(add_b.code, 0, "stderr: {}", add_b.stderr);
        assert!(add_b.stdout.contains("added 1 key(s) (2 total"));

        let listed = execute(&mut store, Command::KeyList, None, None);
        assert_eq!(listed.code, 0);
        assert!(listed.stdout.contains("alice@host"));
        assert!(listed.stdout.contains("bob@host"));

        let active = execute(&mut store, Command::Status, None, Some(14));
        assert!(active.stdout.contains("state: enabled"));
        assert!(active.stdout.contains("authorized_keys: 2"));
        assert!(active
            .stdout
            .contains("listener: active on 0.0.0.0:22 (cell 14)"));

        // Disable revokes daemon admission immediately.
        let dis = execute(&mut store, Command::Disable, None, Some(14));
        assert_eq!(dis.code, 0);
        assert!(dis.stdout.contains("new logins refused immediately"));
        assert!(!is_enabled(&mut store));
        assert!(require_enabled(&mut store).is_err());

        // Re-enabling without passing a key works because 2 keys remain stored.
        let re = execute(&mut store, Command::Enable(None), None, None);
        assert_eq!(re.code, 0);
        assert!(is_enabled(&mut store));

        // Clearing keys also disables sshd.
        let clr = execute(&mut store, Command::KeyClear, None, None);
        assert_eq!(clr.code, 0);
        assert!(!is_enabled(&mut store));
        assert!(read_keys(&mut store).is_empty());
    }

    #[test]
    fn key_file_refuses_sshd_own_store_and_missing_srv() {
        let mut no_srv = FakeStore::default();
        let res = execute(&mut no_srv, Command::Enable(None), None, None);
        assert_eq!(res.code, 1);
        assert!(res.stderr.contains("/srv is not mounted"));

        let mut store = FakeStore::with_srv();
        let bad_path = execute(
            &mut store,
            Command::KeyAdd(KeySource::File(String::from(
                "../srv/sshd/host_ed25519.seed",
            ))),
            Some("/data"),
            None,
        );
        assert_eq!(bad_path.code, 1);
        assert!(bad_path.stderr.contains("protected path"));
    }
}
