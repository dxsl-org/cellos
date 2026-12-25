//! Multi-transport layer for `git` (`clone`/`fetch`/`pull`/`push`):
//! - Local paths & `file://` (`LocalTransport`, zero network)
//! - Smart HTTP / HTTPS (`http://` over TCP, `https://` over `service-net` TLS 1.3)
//! - Git daemon TCP (`git://` port 9418, read-only `git-upload-pack`)
//! - SSH (`ssh://[user@]host[:port]/path` and SCP-style `[user@]host:path` via `vissh` + KMS)
//!
//! Pure `no_std + alloc` HTTP/1.1 & `git://` framing runs over [`ByteStream`], so host
//! tests drive the exact same protocol state machine over `std::net::TcpStream` against
//! real Linux `git-http-backend`, `git-upload-pack`, and `git-receive-pack`.

#![cfg_attr(feature = "shell_test", allow(dead_code))]

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::object::Oid;
use super::pack::{self, PACK_WIRE_MAX};
use super::protocol::{
    self, advertisement_end, parse_advertisement, pkt_bytes, pkt_str, Pkt, PktSlice, RemoteAd,
    PKT_FLUSH, ZERO_OID,
};
use super::{absolute, Host, Repo};

/// Maximum HTTP response header block size.
const HTTP_HEADER_MAX: usize = 64 * 1024;
/// Maximum HTTP response body size (wire pack + framing/progress overhead).
const HTTP_BODY_MAX: usize = PACK_WIRE_MAX + 256 * 1024;
/// Maximum HTTP redirects followed per request.
const MAX_REDIRECTS: usize = 5;

/// Git wire service name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    UploadPack,
    ReceivePack,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::UploadPack => "git-upload-pack",
            Service::ReceivePack => "git-receive-pack",
        }
    }
}

/// Parsed remote location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteUrl {
    Local {
        path: String,
    },
    Http {
        tls: bool,
        host: String,
        port: u16,
        path: String,
        user: Option<String>,
        pass: Option<String>,
    },
    GitDaemon {
        host: String,
        port: u16,
        path: String,
    },
    Ssh {
        user: Option<String>,
        host: String,
        port: u16,
        path: String,
    },
}

impl RemoteUrl {
    /// Parse a Git remote URL or local path relative to `cwd`.
    pub fn parse(raw: &str, cwd: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(String::from("fatal: empty repository URL"));
        }
        if let Some(rest) = raw.strip_prefix("http://") {
            return parse_http(rest, false);
        }
        if let Some(rest) = raw.strip_prefix("https://") {
            return parse_http(rest, true);
        }
        if let Some(rest) = raw.strip_prefix("git://") {
            return parse_git_daemon(rest);
        }
        if let Some(rest) = raw.strip_prefix("ssh://") {
            return parse_ssh_url(rest);
        }
        if let Some(rest) = raw.strip_prefix("file://") {
            let path = if let Some(after_local) = rest.strip_prefix("localhost/") {
                format!("/{after_local}")
            } else {
                String::from(rest)
            };
            return Ok(RemoteUrl::Local {
                path: absolute(cwd, &path),
            });
        }
        if raw.contains("://") {
            let scheme = raw.split("://").next().unwrap_or(raw);
            return Err(format!("fatal: unsupported git transport '{scheme}://'"));
        }
        // SCP-style `[user@]host:path`: colon appears before any `/`, and prefix is not `.`/`..`.
        if let Some(colon) = raw.find(':') {
            let before = &raw[..colon];
            let after = &raw[colon + 1..];
            if !before.is_empty()
                && !before.contains('/')
                && before != "."
                && before != ".."
                && !after.is_empty()
            {
                let (user, host) = match before.split_once('@') {
                    Some((u, h)) if !u.is_empty() && !h.is_empty() => {
                        (Some(String::from(u)), String::from(h))
                    }
                    Some(_) => {
                        return Err(format!("fatal: invalid SSH remote '{raw}'"));
                    }
                    None => (None, String::from(before)),
                };
                return Ok(RemoteUrl::Ssh {
                    user,
                    host,
                    port: 22,
                    path: String::from(after),
                });
            }
        }
        Ok(RemoteUrl::Local {
            path: absolute(cwd, raw),
        })
    }

    pub fn needs_network(&self) -> bool {
        !matches!(self, RemoteUrl::Local { .. })
    }

    /// URL safe to print in diagnostics (omits any embedded password).
    pub fn display(&self) -> String {
        match self {
            RemoteUrl::Local { path } => path.clone(),
            RemoteUrl::Http {
                tls,
                host,
                port,
                path,
                user,
                ..
            } => {
                let scheme = if *tls { "https" } else { "http" };
                let default_port = if *tls { 443 } else { 80 };
                let user_part = match user {
                    Some(u) => format!("{u}@"),
                    None => String::new(),
                };
                if *port == default_port {
                    format!("{scheme}://{user_part}{host}{path}")
                } else {
                    format!("{scheme}://{user_part}{host}:{port}{path}")
                }
            }
            RemoteUrl::GitDaemon { host, port, path } => {
                if *port == 9418 {
                    format!("git://{host}{path}")
                } else {
                    format!("git://{host}:{port}{path}")
                }
            }
            RemoteUrl::Ssh {
                user,
                host,
                port,
                path,
            } => {
                let u = user.as_deref().unwrap_or("git");
                if *port == 22 {
                    format!("ssh://{u}@{host}/{p}", p = path.trim_start_matches('/'))
                } else {
                    format!(
                        "ssh://{u}@{host}:{port}/{p}",
                        p = path.trim_start_matches('/')
                    )
                }
            }
        }
    }

    /// Derive the default destination directory name for `git clone <url>`.
    pub fn default_clone_dir(raw: &str) -> Option<String> {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let tail = trimmed
            .rsplit(['/', ':'])
            .next()
            .unwrap_or("")
            .trim_end_matches(".git");
        if tail.is_empty() || tail == "." || tail == ".." {
            None
        } else {
            Some(String::from(tail))
        }
    }
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if authority.is_empty() {
        return Err(String::from("fatal: missing host in remote URL"));
    }
    if authority.starts_with('[') {
        return Err(String::from(
            "fatal: IPv6 literals are not supported by the network service",
        ));
    }
    match authority.rsplit_once(':') {
        Some((host, port_str)) if !host.is_empty() => {
            let port = port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| format!("fatal: invalid port '{port_str}' in remote URL"))?;
            Ok((String::from(host), port))
        }
        _ => Ok((String::from(authority), default_port)),
    }
}

fn parse_http(rest: &str, tls: bool) -> Result<RemoteUrl, String> {
    let default_port = if tls { 443 } else { 80 };
    let (auth_host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let (userinfo, hostport) = match auth_host.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, auth_host),
    };
    let (user, pass) = match userinfo {
        Some(u) => match u.split_once(':') {
            Some((usr, pwd)) => (Some(String::from(usr)), Some(String::from(pwd))),
            None => (Some(String::from(u)), None),
        },
        None => (None, None),
    };
    let (host, port) = split_host_port(hostport, default_port)?;
    Ok(RemoteUrl::Http {
        tls,
        host,
        port,
        path: String::from(path),
        user,
        pass,
    })
}

fn parse_git_daemon(rest: &str) -> Result<RemoteUrl, String> {
    let (hostport, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => {
            return Err(String::from("fatal: missing repository path in git:// URL"));
        }
    };
    let (host, port) = split_host_port(hostport, 9418)?;
    Ok(RemoteUrl::GitDaemon {
        host,
        port,
        path: String::from(path),
    })
}

fn parse_ssh_url(rest: &str) -> Result<RemoteUrl, String> {
    let (auth_host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => {
            return Err(String::from("fatal: missing repository path in ssh:// URL"));
        }
    };
    let (user, hostport) = match auth_host.rsplit_once('@') {
        Some((u, h)) if !u.is_empty() => (Some(String::from(u)), h),
        Some(_) => return Err(String::from("fatal: empty username in ssh:// URL")),
        None => (None, auth_host),
    };
    let (host, port) = split_host_port(hostport, 22)?;
    Ok(RemoteUrl::Ssh {
        user,
        host,
        port,
        path: String::from(path),
    })
}

/// Optional HTTP/SSH auth settings collected from the caller's repo config & environment.
#[derive(Clone, Debug, Default)]
pub struct AuthConfig {
    pub http_token: Option<String>,
    pub http_auth_basic: bool,
    pub http_user: Option<String>,
    pub http_password: Option<String>,
    pub http_extra_header: Option<String>,
    #[allow(dead_code)]
    pub ssh_user: Option<String>,
    #[allow(dead_code)]
    pub ssh_identity: Option<String>,
    #[allow(dead_code)]
    pub ssh_password_auth: bool,
}

impl AuthConfig {
    pub fn from_host(host: &mut dyn Host, repo: Option<&Repo>, remote_name: Option<&str>) -> Self {
        let cfg = |host: &mut dyn Host, key: &str| -> Option<String> {
            repo.and_then(|r| r.config(host, key).ok().flatten())
        };
        let remote_token = remote_name.and_then(|n| cfg(host, &format!("remote.{n}.token")));
        let http_token = host.var("GIT_HTTP_TOKEN").or(remote_token);
        let http_auth_basic = host
            .var("GIT_HTTP_AUTH")
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("basic"));
        let http_user = host.var("GIT_HTTP_USER");
        let http_password = host.var("GIT_HTTP_PASSWORD");
        let http_extra_header = cfg(host, "http.extraheader");
        let ssh_user = host.var("GIT_SSH_USER").or_else(|| cfg(host, "ssh.user"));
        let ssh_identity = host
            .var("GIT_SSH_IDENTITY")
            .or_else(|| cfg(host, "core.sshidentity"))
            .or_else(|| cfg(host, "ssh.identity"));
        let ssh_password_auth = host
            .var("GIT_SSH_AUTH")
            .or_else(|| cfg(host, "ssh.auth"))
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("password"));
        Self {
            http_token,
            http_auth_basic,
            http_user,
            http_password,
            http_extra_header,
            ssh_user,
            ssh_identity,
            ssh_password_auth,
        }
    }
}

/// Callback invoked once the remote ref advertisement is parsed; returns the
/// wire request bytes (`Some(req)`) or `None` when nothing needs to be transferred.
pub type RequestFn<'a> =
    dyn FnMut(&mut dyn Host, &RemoteAd) -> Result<Option<Vec<u8>>, String> + 'a;

/// Transport exchange interface shared by local, Smart HTTP/HTTPS, `git://`, and SSH.
pub trait GitTransport {
    fn exchange(
        &mut self,
        host: &mut dyn Host,
        service: Service,
        quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String>;
}

// ── local filesystem transport (`file://` / path) ───────────────────────────

/// Transport against another repository on the local filesystem (bare or non-bare).
pub struct LocalTransport {
    pub path: String,
}

impl LocalTransport {
    fn advertise(
        host: &mut dyn Host,
        repo: &mut Repo,
        service: Service,
    ) -> Result<RemoteAd, String> {
        let mut refs = Vec::new();
        let mut peeled = BTreeMap::new();
        let mut head_symref = None;

        if let Ok(head) = repo.head(host) {
            if let super::Head::Branch(ref target) = head {
                head_symref = Some(target.clone());
            }
            if let Some(oid) = repo.head_commit(host)? {
                refs.push((String::from("HEAD"), oid));
            }
        }
        for (name, oid) in repo.refs(host, "refs/heads/")? {
            refs.push((format!("refs/heads/{name}"), oid));
        }
        for (name, oid) in repo.refs(host, "refs/tags/")? {
            let full = format!("refs/tags/{name}");
            refs.push((full.clone(), oid));
            if let Ok(target) = repo.peel(host, &oid) {
                if target != oid {
                    peeled.insert(full, target);
                }
            }
        }
        let mut caps = vec![
            String::from("side-band-64k"),
            String::from("ofs-delta"),
            String::from("agent=git/2.43.0.cellos"),
        ];
        if service == Service::ReceivePack {
            caps.push(String::from("report-status"));
            caps.push(String::from("delete-refs"));
        }
        if let Some(ref sym) = head_symref {
            caps.push(format!("symref=HEAD:{sym}"));
        }
        Ok(RemoteAd {
            refs,
            peeled,
            caps,
            head_symref,
        })
    }

    fn handle_upload(host: &mut dyn Host, repo: &mut Repo, req: &[u8]) -> Result<Vec<u8>, String> {
        let mut reader = PktSlice::new(req);
        let mut wants = Vec::new();
        let mut haves = Vec::new();
        while let Some(pkt) = reader.next()? {
            if let Pkt::Data(line) = pkt {
                let text = String::from_utf8_lossy(line);
                let text = text.trim_end_matches(['\r', '\n']);
                if let Some(rest) = text.strip_prefix("want ") {
                    let hex = rest.split_whitespace().next().unwrap_or("");
                    if let Some(oid) = Oid::from_hex(hex) {
                        wants.push(oid);
                    }
                } else if let Some(rest) = text.strip_prefix("have ") {
                    let hex = rest.split_whitespace().next().unwrap_or("");
                    if let Some(oid) = Oid::from_hex(hex) {
                        haves.push(oid);
                    }
                }
            }
        }
        let missing = repo.store.reachable_missing(host, &wants, &haves)?;
        let pack = pack::build_pack(&mut repo.store, host, &missing)?;
        let mut resp = pkt_str("NAK\n");
        for chunk in pack.chunks(32 * 1024) {
            let mut framed = Vec::with_capacity(1 + chunk.len());
            framed.push(1);
            framed.extend_from_slice(chunk);
            resp.extend_from_slice(&pkt_bytes(&framed));
        }
        resp.extend_from_slice(PKT_FLUSH);
        Ok(resp)
    }

    fn handle_receive(
        host: &mut dyn Host,
        repo: &mut Repo,
        is_bare: bool,
        req: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut reader = PktSlice::new(req);
        let mut updates = Vec::new();
        while let Some(pkt) = reader.next()? {
            match pkt {
                Pkt::Flush => break,
                Pkt::Delim => {}
                Pkt::Data(line) => {
                    let head = match line.iter().position(|&b| b == 0) {
                        Some(nul) => &line[..nul],
                        None => line,
                    };
                    let text = String::from_utf8_lossy(head);
                    let text = text.trim_end_matches(['\r', '\n']);
                    let mut parts = text.splitn(3, ' ');
                    let old = parts
                        .next()
                        .and_then(Oid::from_hex)
                        .ok_or_else(|| String::from("fatal: corrupt receive-pack old oid"))?;
                    let new = parts
                        .next()
                        .and_then(Oid::from_hex)
                        .ok_or_else(|| String::from("fatal: corrupt receive-pack new oid"))?;
                    let refname = parts
                        .next()
                        .ok_or_else(|| String::from("fatal: corrupt receive-pack refname"))?;
                    updates.push((old, new, String::from(refname)));
                }
            }
        }
        let pack_bytes = reader.rest();
        let needs_pack = updates.iter().any(|(_, new, _)| *new != ZERO_OID);
        if needs_pack && !pack_bytes.is_empty() {
            pack::ingest_pack(&mut repo.store, host, pack_bytes)?;
        }

        let checked_out = if !is_bare {
            match repo.head(host).ok() {
                Some(super::Head::Branch(b)) => Some(b),
                _ => None,
            }
        } else {
            None
        };
        let deny_current = repo
            .config(host, "receive.denycurrentbranch")?
            .unwrap_or_else(|| String::from("refuse"));

        let mut inner = pkt_str("unpack ok\n");
        for (old, new, refname) in updates {
            let current = repo.resolve_ref(host, &refname)?.unwrap_or(ZERO_OID);
            if current != old {
                inner.extend_from_slice(&pkt_str(&format!("ng {refname} stale ref\n")));
                continue;
            }
            if checked_out.as_deref() == Some(refname.as_str())
                && !deny_current.eq_ignore_ascii_case("ignore")
            {
                inner.extend_from_slice(&pkt_str(&format!(
                    "ng {refname} branch is currently checked out\n"
                )));
                continue;
            }
            if new == ZERO_OID {
                repo.delete_ref(host, &refname)?;
            } else {
                repo.write_ref(host, &refname, &new)?;
            }
            inner.extend_from_slice(&pkt_str(&format!("ok {refname}\n")));
        }
        inner.extend_from_slice(PKT_FLUSH);

        let mut resp = Vec::new();
        for chunk in inner.chunks(32 * 1024) {
            let mut framed = Vec::with_capacity(1 + chunk.len());
            framed.push(1);
            framed.extend_from_slice(chunk);
            resp.extend_from_slice(&pkt_bytes(&framed));
        }
        resp.extend_from_slice(PKT_FLUSH);
        Ok(resp)
    }
}

impl GitTransport for LocalTransport {
    fn exchange(
        &mut self,
        host: &mut dyn Host,
        service: Service,
        _quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        let (mut remote_repo, is_bare) = Repo::open_any(host, &self.path)?;
        let ad = Self::advertise(host, &mut remote_repo, service)?;
        let Some(req) = build_request(host, &ad)? else {
            return Ok(None);
        };
        let resp = match service {
            Service::UploadPack => Self::handle_upload(host, &mut remote_repo, &req)?,
            Service::ReceivePack => Self::handle_receive(host, &mut remote_repo, is_bare, &req)?,
        };
        Ok(Some(resp))
    }
}

// ── shared pure HTTP/1.1 & `git://` framing over `ByteStream` ───────────────

/// Blocking byte stream used by Smart HTTP/HTTPS and `git://` transports.
pub trait ByteStream {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String>;
    /// Returns `0` on clean EOF.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String>;
}

fn read_exact_stream<S: ByteStream>(stream: &mut S, mut dst: &mut [u8]) -> Result<(), String> {
    while !dst.is_empty() {
        let n = stream.read(dst)?;
        if n == 0 {
            return Err(String::from("fatal: unexpected EOF from remote"));
        }
        dst = &mut dst[n..];
    }
    Ok(())
}

/// Standard RFC 4648 base64 encoder (for HTTP Basic auth).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 0x3F) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((n >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(n & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn build_auth_header(
    url_user: Option<&str>,
    url_pass: Option<&str>,
    auth: &AuthConfig,
) -> Option<String> {
    if let Some(u) = url_user {
        let cred = format!("{u}:{}", url_pass.unwrap_or(""));
        return Some(format!(
            "Authorization: Basic {}",
            base64_encode(cred.as_bytes())
        ));
    }
    if let Some(tok) = &auth.http_token {
        if auth.http_auth_basic {
            let cred = format!("x-access-token:{tok}");
            return Some(format!(
                "Authorization: Basic {}",
                base64_encode(cred.as_bytes())
            ));
        }
        return Some(format!("Authorization: Bearer {tok}"));
    }
    if let Some(u) = &auth.http_user {
        let cred = format!("{u}:{}", auth.http_password.as_deref().unwrap_or(""));
        return Some(format!(
            "Authorization: Basic {}",
            base64_encode(cred.as_bytes())
        ));
    }
    auth.http_extra_header
        .as_ref()
        .filter(|h| h.contains(':') && !h.contains('\r') && !h.contains('\n'))
        .cloned()
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn decode_chunked(mut rest: &[u8], stream: &mut dyn ByteStream) -> Result<Vec<u8>, String> {
    let mut raw = Vec::from(rest);
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut pos = 0usize;

    loop {
        // Ensure we have the chunk size line ending in CRLF.
        let line_end = loop {
            if let Some(rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(String::from("fatal: truncated chunked HTTP response"));
            }
            raw.extend_from_slice(&tmp[..n]);
            if raw.len() - pos > 4096 {
                return Err(String::from("fatal: malformed HTTP chunk header"));
            }
        };
        let size_line = core::str::from_utf8(&raw[pos..line_end])
            .map_err(|_| String::from("fatal: invalid HTTP chunk size"))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("fatal: invalid HTTP chunk size '{size_hex}'"))?;
        pos = line_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > HTTP_BODY_MAX {
            return Err(format!(
                "fatal: HTTP response body exceeds limit ({HTTP_BODY_MAX} bytes)"
            ));
        }
        let need = chunk_len + 2; // payload + trailing CRLF
        while raw.len() - pos < need {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(String::from("fatal: truncated HTTP chunk payload"));
            }
            raw.extend_from_slice(&tmp[..n]);
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += need;
        // Compact consumed prefix so peak memory stays bounded.
        if pos > 16 * 1024 {
            raw.drain(..pos);
            pos = 0;
        }
        let _ = &mut rest;
    }
}

fn http_roundtrip<S: ByteStream>(
    stream: &mut S,
    method: &str,
    host_header: &str,
    target: &str,
    extra_headers: &[(&str, &str)],
    auth_header: Option<&str>,
    body: Option<&[u8]>,
) -> Result<HttpResponse, String> {
    let mut req = Vec::with_capacity(512 + body.map_or(0, <[u8]>::len));
    req.extend_from_slice(format!("{method} {target} HTTP/1.1\r\n").as_bytes());
    req.extend_from_slice(format!("Host: {host_header}\r\n").as_bytes());
    req.extend_from_slice(b"User-Agent: git/2.43.0.cellos\r\n");
    req.extend_from_slice(b"Connection: close\r\n");
    for (k, v) in extra_headers {
        req.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    if let Some(auth) = auth_header {
        req.extend_from_slice(auth.as_bytes());
        req.extend_from_slice(b"\r\n");
    }
    if let Some(b) = body {
        req.extend_from_slice(format!("Content-Length: {}\r\n", b.len()).as_bytes());
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    if let Some(b) = body {
        stream.write_all(b)?;
    }

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(end) = find_header_end(&buf) {
            break end;
        }
        if buf.len() >= HTTP_HEADER_MAX {
            return Err(String::from("fatal: HTTP response headers too large"));
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Err(String::from(
                "fatal: remote closed connection before HTTP headers completed",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let header_text = core::str::from_utf8(&buf[..header_end - 4])
        .map_err(|_| String::from("fatal: invalid UTF-8 in HTTP response headers"))?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| String::from("fatal: empty HTTP response"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("fatal: invalid HTTP status line '{status_line}'"))?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((String::from(k.trim()), String::from(v.trim())));
        }
    }
    let initial_body = &buf[header_end..];
    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok());

    let resp_body = if is_chunked {
        decode_chunked(initial_body, stream)?
    } else if let Some(expected) = content_length {
        if expected > HTTP_BODY_MAX {
            return Err(format!(
                "fatal: HTTP response ({expected} bytes) exceeds limit ({HTTP_BODY_MAX} bytes)"
            ));
        }
        let mut out = Vec::with_capacity(expected);
        out.extend_from_slice(&initial_body[..initial_body.len().min(expected)]);
        while out.len() < expected {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(String::from("fatal: truncated HTTP response body"));
            }
            let take = n.min(expected - out.len());
            out.extend_from_slice(&tmp[..take]);
        }
        out
    } else {
        let mut out = Vec::from(initial_body);
        loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > HTTP_BODY_MAX {
                return Err(format!(
                    "fatal: HTTP response body exceeds limit ({HTTP_BODY_MAX} bytes)"
                ));
            }
            out.extend_from_slice(&tmp[..n]);
        }
        out
    };

    Ok(HttpResponse {
        status,
        headers,
        body: resp_body,
    })
}

/// Smart HTTP/HTTPS transport parameterized by a connection factory `open(tls, host, port)`.
pub struct SmartHttpTransport<F> {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub user: Option<String>,
    pub pass: Option<String>,
    pub auth: AuthConfig,
    pub open: F,
}

impl<S, F> SmartHttpTransport<F>
where
    S: ByteStream,
    F: FnMut(bool, &str, u16) -> Result<S, String>,
{
    fn host_header(tls: bool, host: &str, port: u16) -> String {
        let default_port = if tls { 443 } else { 80 };
        if port == default_port {
            String::from(host)
        } else {
            format!("{host}:{port}")
        }
    }

    fn base_path(path: &str) -> &str {
        let p = path.trim_end_matches('/');
        if p.is_empty() {
            ""
        } else {
            p
        }
    }

    fn display_url(&self) -> String {
        RemoteUrl::Http {
            tls: self.tls,
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            user: self.user.clone(),
            pass: None,
        }
        .display()
    }
}

impl<S, F> GitTransport for SmartHttpTransport<F>
where
    S: ByteStream,
    F: FnMut(bool, &str, u16) -> Result<S, String>,
{
    fn exchange(
        &mut self,
        host: &mut dyn Host,
        service: Service,
        _quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        let svc = service.name();
        let auth_hdr = build_auth_header(self.user.as_deref(), self.pass.as_deref(), &self.auth);

        // Step 1: GET /info/refs?service=git-upload-pack|git-receive-pack (follow redirects).
        let mut tls = self.tls;
        let mut cur_host = self.host.clone();
        let mut cur_port = self.port;
        let mut cur_path = self.path.clone();

        let ad_resp = {
            let mut redirects = 0usize;
            loop {
                let target = format!("{}/info/refs?service={svc}", Self::base_path(&cur_path));
                let host_hdr = Self::host_header(tls, &cur_host, cur_port);
                let mut stream = (self.open)(tls, &cur_host, cur_port)?;
                let resp = http_roundtrip(
                    &mut stream,
                    "GET",
                    &host_hdr,
                    &target,
                    &[("Accept", "*/*")],
                    auth_hdr.as_deref(),
                    None,
                )?;
                if matches!(resp.status, 301 | 302 | 307 | 308) {
                    redirects += 1;
                    if redirects > MAX_REDIRECTS {
                        return Err(String::from("fatal: too many HTTP redirects"));
                    }
                    let loc = resp
                        .header("location")
                        .ok_or_else(|| String::from("fatal: HTTP redirect without Location"))?;
                    if let Ok(RemoteUrl::Http {
                        tls: new_tls,
                        host: new_host,
                        port: new_port,
                        path: new_path,
                        ..
                    }) = RemoteUrl::parse(loc, "/")
                    {
                        if tls && !new_tls {
                            return Err(String::from(
                                "fatal: refusing HTTPS to HTTP redirect downgrade",
                            ));
                        }
                        tls = new_tls;
                        cur_host = new_host;
                        cur_port = new_port;
                        cur_path = new_path
                            .split('?')
                            .next()
                            .unwrap_or(&new_path)
                            .trim_end_matches("/info/refs")
                            .to_string();
                        continue;
                    }
                    return Err(format!("fatal: unsupported HTTP redirect target '{loc}'"));
                }
                break resp;
            }
        };

        match ad_resp.status {
            200 => {}
            401 | 403 => {
                return Err(format!(
                    "fatal: Authentication failed for '{}'",
                    self.display_url()
                ));
            }
            404 => {
                return Err(format!(
                    "fatal: repository '{}' not found",
                    self.display_url()
                ));
            }
            code => {
                return Err(format!(
                    "fatal: unable to access '{}': server returned HTTP {code}",
                    self.display_url()
                ));
            }
        }
        let expected_ct = format!("application/x-{svc}-advertisement");
        if let Some(ct) = ad_resp.header("content-type") {
            let ct_base = ct.split(';').next().unwrap_or("").trim();
            if !ct_base.eq_ignore_ascii_case(&expected_ct) {
                return Err(format!(
                    "fatal: '{}' does not support Smart HTTP (got Content-Type '{ct_base}')",
                    self.display_url()
                ));
            }
        }

        let ad = parse_advertisement(&ad_resp.body)?;
        let Some(req_body) = build_request(host, &ad)? else {
            return Ok(None);
        };

        // Step 2: POST /git-upload-pack or /git-receive-pack.
        let target = format!("{}/{svc}", Self::base_path(&cur_path));
        let host_hdr = Self::host_header(tls, &cur_host, cur_port);
        let req_ct = format!("application/x-{svc}-request");
        let accept = format!("application/x-{svc}-result");
        let mut stream = (self.open)(tls, &cur_host, cur_port)?;
        let post_resp = http_roundtrip(
            &mut stream,
            "POST",
            &host_hdr,
            &target,
            &[("Content-Type", &req_ct), ("Accept", &accept)],
            auth_hdr.as_deref(),
            Some(&req_body),
        )?;
        match post_resp.status {
            200 => Ok(Some(post_resp.body)),
            401 | 403 => Err(format!(
                "fatal: Authentication failed for '{}'",
                self.display_url()
            )),
            code => Err(format!(
                "fatal: RPC failed; HTTP {code} from '{}'",
                self.display_url()
            )),
        }
    }
}

/// Git daemon (`git://` TCP port 9418, read-only `git-upload-pack`) over [`ByteStream`].
pub struct GitDaemonTransport<F> {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub open: F,
}

impl<S, F> GitTransport for GitDaemonTransport<F>
where
    S: ByteStream,
    F: FnMut(&str, u16) -> Result<S, String>,
{
    fn exchange(
        &mut self,
        host: &mut dyn Host,
        service: Service,
        _quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        if service == Service::ReceivePack {
            return Err(String::from(
                "fatal: git:// protocol is read-only; use ssh:// or http(s):// to push",
            ));
        }
        let mut stream = (self.open)(&self.host, self.port)?;
        let host_hdr = if self.port == 9418 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let init = pkt_str(&format!("git-upload-pack {}\0host={host_hdr}\0", self.path));
        stream.write_all(&init)?;

        // Read ref advertisement pkt-lines until 0000.
        let mut ad_buf = Vec::new();
        loop {
            let mut hdr = [0u8; 4];
            read_exact_stream(&mut stream, &mut hdr)?;
            ad_buf.extend_from_slice(&hdr);
            let len = protocol::parse_pkt_len(&hdr)?;
            if len == 0 {
                break;
            }
            if len > 4 {
                let mut payload = vec![0u8; len - 4];
                read_exact_stream(&mut stream, &mut payload)?;
                ad_buf.extend_from_slice(&payload);
            }
        }
        let ad = parse_advertisement(&ad_buf)?;
        let Some(req) = build_request(host, &ad)? else {
            let _ = stream.write_all(PKT_FLUSH);
            return Ok(None);
        };
        stream.write_all(&req)?;

        let mut resp = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            if resp.len().saturating_add(n) > HTTP_BODY_MAX {
                return Err(format!(
                    "fatal: incoming git:// stream exceeds limit ({HTTP_BODY_MAX} bytes)"
                ));
            }
            resp.extend_from_slice(&tmp[..n]);
        }
        Ok(Some(resp))
    }
}

/// Shell-quote a remote repository path for `ssh` `git-upload-pack '<path>'`.
pub fn shell_quote_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Stateful duplex stream driver for SSH `exec` (`git-upload-pack` / `git-receive-pack`)
/// and host subprocess interop tests.
pub struct StatefulDriver<'a, 'b> {
    ad_buf: Vec<u8>,
    resp_buf: Vec<u8>,
    ad_done: bool,
    skipped_request: bool,
    build_request: &'a mut RequestFn<'b>,
}

impl<'a, 'b> StatefulDriver<'a, 'b> {
    pub fn new(build_request: &'a mut RequestFn<'b>) -> Self {
        Self {
            ad_buf: Vec::new(),
            resp_buf: Vec::new(),
            ad_done: false,
            skipped_request: false,
            build_request,
        }
    }

    /// Feed newly received server stdout bytes and append any bytes to send on server stdin.
    /// Returns `Ok(true)` once stdin should be closed (EOF sent).
    pub fn on_stdout(
        &mut self,
        host: &mut dyn Host,
        data: &[u8],
        stdin_out: &mut Vec<u8>,
    ) -> Result<bool, String> {
        if !self.ad_done {
            self.ad_buf.extend_from_slice(data);
            if let Some(end) = advertisement_end(&self.ad_buf)? {
                self.ad_done = true;
                let ad = parse_advertisement(&self.ad_buf[..end])?;
                let trailing = self.ad_buf[end..].to_vec();
                self.ad_buf.clear();
                if !trailing.is_empty() {
                    self.resp_buf.extend_from_slice(&trailing);
                }
                match (self.build_request)(host, &ad)? {
                    Some(req) => {
                        stdin_out.extend_from_slice(&req);
                    }
                    None => {
                        self.skipped_request = true;
                        stdin_out.extend_from_slice(PKT_FLUSH);
                    }
                }
                return Ok(true);
            }
            return Ok(false);
        }
        if self.resp_buf.len().saturating_add(data.len()) > HTTP_BODY_MAX {
            return Err(format!(
                "fatal: incoming git stream exceeds limit ({HTTP_BODY_MAX} bytes)"
            ));
        }
        self.resp_buf.extend_from_slice(data);
        Ok(false)
    }

    pub fn finish(self) -> Result<Option<Vec<u8>>, String> {
        if !self.ad_done {
            return Err(String::from(
                "fatal: remote closed connection before sending ref advertisement",
            ));
        }
        if self.skipped_request {
            Ok(None)
        } else {
            Ok(Some(self.resp_buf))
        }
    }
}

// ── bare-metal Cellos network streams (`service-net` TCP/TLS & `vissh` SSH) ─

#[cfg(all(not(test), not(feature = "shell_test")))]
mod cellos_net {
    use super::*;
    use ostd::clients::net::{NetClient, SocketId};
    use ostd::service::{provider_tid, service};
    use ostd::tls::{tls_close, tls_connect, tls_read, tls_write};
    use ostd::ViError;
    use terminal_sdk::session::TerminalSession;
    use wire::proto::tls::{CONNECT_FAILED, MAX_SEND};

    const IO_TIMEOUT_MS: u64 = 60_000;

    fn now_ms() -> u64 {
        ostd::syscall::sys_get_time_ms().unwrap_or(0)
    }

    fn resolve_v4(net: &mut NetClient, host: &str) -> Result<[u8; 4], String> {
        let mut octets = [0u8; 4];
        let mut parts = host.split('.');
        let mut is_v4 = true;
        for slot in &mut octets {
            match parts.next().and_then(|p| p.parse::<u8>().ok()) {
                Some(v) => *slot = v,
                None => {
                    is_v4 = false;
                    break;
                }
            }
        }
        if is_v4 && parts.next().is_none() {
            return Ok(octets);
        }
        net.dns_lookup(host).map_err(|e| match e {
            ViError::PermissionDenied => {
                String::from("fatal: DNS resolution denied (no network right)")
            }
            _ => format!("fatal: could not resolve host '{host}': {e:?}"),
        })
    }

    pub struct TcpByteStream {
        net: NetClient,
        socket: SocketId,
    }

    impl TcpByteStream {
        pub fn connect(host: &str, port: u16) -> Result<Self, String> {
            let mut net = NetClient::new();
            let addr = resolve_v4(&mut net, host)?;
            let socket = net.tcp_connect(addr, port).map_err(|e| match e {
                ViError::PermissionDenied => {
                    String::from("fatal: network connection denied (no network right)")
                }
                _ => format!("fatal: unable to connect to {host}:{port}: {e:?}"),
            })?;
            Ok(Self { net, socket })
        }
    }

    impl Drop for TcpByteStream {
        fn drop(&mut self) {
            let _ = self.net.tcp_close_graceful(self.socket);
        }
    }

    impl ByteStream for TcpByteStream {
        fn write_all(&mut self, mut data: &[u8]) -> Result<(), String> {
            let deadline = now_ms().saturating_add(IO_TIMEOUT_MS);
            while !data.is_empty() {
                let chunk = &data[..data.len().min(wire::ipc::NET_TCP_INLINE_DATA_MAX)];
                match self.net.tcp_send_some(self.socket, chunk) {
                    Ok(n) if n > 0 => data = &data[n..],
                    Ok(_) => {
                        if now_ms() >= deadline {
                            return Err(String::from("fatal: TCP send timed out"));
                        }
                        ostd::syscall::sys_yield();
                    }
                    Err(e) => return Err(format!("fatal: TCP send failed: {e:?}")),
                }
            }
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            let deadline = now_ms().saturating_add(IO_TIMEOUT_MS);
            let want = buf.len().min(4096) as u32;
            loop {
                match self.net.tcp_recv(self.socket, want) {
                    Ok(data) if !data.is_empty() => {
                        buf[..data.len()].copy_from_slice(&data);
                        return Ok(data.len());
                    }
                    Ok(_) => {
                        // Do NOT treat CloseWait (0x06) or other closing states as immediate
                        // EOF here: the peer's response payload + FIN (`Connection: close`)
                        // can arrive right after `tcp_recv` returned empty, leaving buffered
                        // bytes in `smoltcp`'s rx_buffer that the next `tcp_recv` must drain.
                        // Only `0x00` (Closed / missing socket) cannot yield further data;
                        // once `!can_recv() && !may_recv()`, `tcp_recv` itself returns
                        // `Err(TCP_RECV_EOF)`.
                        if matches!(self.net.tcp_state(self.socket), Ok(0x00)) {
                            return Ok(0);
                        }
                        if now_ms() >= deadline {
                            return Err(String::from("fatal: TCP read timed out"));
                        }
                        ostd::syscall::sys_yield();
                    }
                    Err(ViError::PermissionDenied) => {
                        return Err(String::from("fatal: TCP read denied"));
                    }
                    Err(_) => match self.net.tcp_state(self.socket) {
                        Ok(0x01..=0x03) => {
                            if now_ms() >= deadline {
                                return Err(String::from("fatal: TCP read timed out"));
                            }
                            ostd::syscall::sys_yield();
                        }
                        _ => return Ok(0),
                    },
                }
            }
        }
    }

    pub struct TlsByteStream {
        net_tid: usize,
        cap_id: u64,
    }

    impl TlsByteStream {
        pub fn connect(host: &str, port: u16) -> Result<Self, String> {
            let mut net = NetClient::new();
            let addr = resolve_v4(&mut net, host)?;
            let net_tid = provider_tid(service::NET)
                .ok_or_else(|| String::from("fatal: network service is unavailable"))?;
            let cap_id = tls_connect(net_tid, addr, port, host);
            if cap_id == CONNECT_FAILED {
                return Err(format!(
                    "fatal: TLS connection to {host}:{port} refused by service-net (authenticated time / WebPKI unavailable on this image; use ssh:// or http://)"
                ));
            }
            Ok(Self { net_tid, cap_id })
        }
    }

    impl Drop for TlsByteStream {
        fn drop(&mut self) {
            tls_close(self.net_tid, self.cap_id);
        }
    }

    impl ByteStream for TlsByteStream {
        fn write_all(&mut self, mut data: &[u8]) -> Result<(), String> {
            let deadline = now_ms().saturating_add(IO_TIMEOUT_MS);
            while !data.is_empty() {
                let chunk = &data[..data.len().min(MAX_SEND)];
                let n = tls_write(self.net_tid, self.cap_id, chunk);
                if n > 0 {
                    data = &data[n..];
                } else {
                    if now_ms() >= deadline {
                        return Err(String::from("fatal: TLS send timed out"));
                    }
                    ostd::syscall::sys_yield();
                }
            }
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            tls_read(self.net_tid, self.cap_id, buf)
                .map_err(|e| format!("fatal: TLS read failed: {e:?}"))
        }
    }

    pub enum NetStream {
        Tcp(TcpByteStream),
        Tls(TlsByteStream),
    }

    impl ByteStream for NetStream {
        fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
            match self {
                NetStream::Tcp(s) => s.write_all(data),
                NetStream::Tls(s) => s.write_all(data),
            }
        }

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            match self {
                NetStream::Tcp(s) => s.read(buf),
                NetStream::Tls(s) => s.read(buf),
            }
        }
    }

    pub struct SshTransport<'s> {
        pub user: String,
        pub host: String,
        pub port: u16,
        pub path: String,
        pub auth: AuthConfig,
        pub session: Option<&'s mut TerminalSession>,
    }

    impl GitTransport for SshTransport<'_> {
        fn exchange(
            &mut self,
            host: &mut dyn Host,
            service: Service,
            quiet: bool,
            build_request: &mut RequestFn<'_>,
        ) -> Result<Option<Vec<u8>>, String> {
            let cmd = format!("{} {}", service.name(), shell_quote_path(&self.path));
            let key_id = self
                .auth
                .ssh_identity
                .clone()
                .unwrap_or_else(|| String::from("default"));
            let auth_mode = if self.auth.ssh_password_auth {
                crate::ssh::GitSshAuth::Password
            } else {
                crate::ssh::GitSshAuth::PublicKey(&key_id)
            };
            let mut driver = StatefulDriver::new(build_request);
            let mut stderr_lines: Vec<String> = Vec::new();
            let mut on_stderr = |chunk: &[u8]| {
                if !quiet {
                    let text = String::from_utf8_lossy(chunk);
                    for line in text.lines() {
                        let line = line.trim_end_matches('\r');
                        if !line.is_empty() {
                            stderr_lines.push(String::from(line));
                        }
                    }
                }
            };
            let mut step =
                |data: &[u8], stdin_out: &mut Vec<u8>| driver.on_stdout(host, data, stdin_out);
            let ssh_res = crate::ssh::exec_git_ssh(
                self.session.as_deref_mut(),
                &self.user,
                &self.host,
                self.port,
                &cmd,
                auth_mode,
                &mut on_stderr,
                &mut step,
            );
            for line in stderr_lines {
                host.err(&line);
            }
            ssh_res?;
            driver.finish()
        }
    }

    pub fn exchange_network(
        url: &RemoteUrl,
        auth: AuthConfig,
        session: Option<&mut TerminalSession>,
        host: &mut dyn Host,
        service: Service,
        quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        match url {
            RemoteUrl::Local { path } => {
                let mut t = LocalTransport { path: path.clone() };
                t.exchange(host, service, quiet, build_request)
            }
            RemoteUrl::Http {
                tls,
                host: h,
                port,
                path,
                user,
                pass,
            } => {
                let mut t = SmartHttpTransport {
                    tls: *tls,
                    host: h.clone(),
                    port: *port,
                    path: path.clone(),
                    user: user.clone(),
                    pass: pass.clone(),
                    auth,
                    open: |use_tls: bool, h: &str, p: u16| {
                        if use_tls {
                            TlsByteStream::connect(h, p).map(NetStream::Tls)
                        } else {
                            TcpByteStream::connect(h, p).map(NetStream::Tcp)
                        }
                    },
                };
                t.exchange(host, service, quiet, build_request)
            }
            RemoteUrl::GitDaemon {
                host: h,
                port,
                path,
            } => {
                let mut t = GitDaemonTransport {
                    host: h.clone(),
                    port: *port,
                    path: path.clone(),
                    open: |h: &str, p: u16| TcpByteStream::connect(h, p),
                };
                t.exchange(host, service, quiet, build_request)
            }
            RemoteUrl::Ssh {
                user,
                host: h,
                port,
                path,
            } => {
                let user = user
                    .clone()
                    .or_else(|| auth.ssh_user.clone())
                    .unwrap_or_else(|| String::from("git"));
                let mut t = SshTransport {
                    user,
                    host: h.clone(),
                    port: *port,
                    path: path.clone(),
                    auth,
                    session,
                };
                t.exchange(host, service, quiet, build_request)
            }
        }
    }
}

#[cfg(all(not(test), not(feature = "shell_test")))]
pub use cellos_net::exchange_network;

// ── host-test TCP transport adapter (`#[cfg(test)]`) ────────────────────────

#[cfg(test)]
pub mod test_net {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    pub struct StdTcp(pub TcpStream);

    impl ByteStream for StdTcp {
        fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
            self.0
                .write_all(data)
                .map_err(|e| format!("fatal: write failed: {e}"))
        }

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            self.0
                .read(buf)
                .map_err(|e| format!("fatal: read failed: {e}"))
        }
    }

    pub fn exchange_host_tcp(
        url: &RemoteUrl,
        auth: AuthConfig,
        host: &mut dyn Host,
        service: Service,
        quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        match url {
            RemoteUrl::Local { path } => {
                let mut t = LocalTransport { path: path.clone() };
                t.exchange(host, service, quiet, build_request)
            }
            RemoteUrl::Http {
                tls: false,
                host: h,
                port,
                path,
                user,
                pass,
            } => {
                let mut t = SmartHttpTransport {
                    tls: false,
                    host: h.clone(),
                    port: *port,
                    path: path.clone(),
                    user: user.clone(),
                    pass: pass.clone(),
                    auth,
                    open: |_tls: bool, h: &str, p: u16| {
                        TcpStream::connect((h, p))
                            .map(StdTcp)
                            .map_err(|e| format!("fatal: unable to connect to {h}:{p}: {e}"))
                    },
                };
                t.exchange(host, service, quiet, build_request)
            }
            RemoteUrl::GitDaemon {
                host: h,
                port,
                path,
            } => {
                let mut t = GitDaemonTransport {
                    host: h.clone(),
                    port: *port,
                    path: path.clone(),
                    open: |h: &str, p: u16| {
                        TcpStream::connect((h, p))
                            .map(StdTcp)
                            .map_err(|e| format!("fatal: unable to connect to {h}:{p}: {e}"))
                    },
                };
                t.exchange(host, service, quiet, build_request)
            }
            other => Err(format!(
                "fatal: host test runner has no network transport for '{}'",
                other.display()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_remote_url_forms() {
        assert_eq!(
            RemoteUrl::parse("https://github.com/dxsl-org/cellos.git", "/data").unwrap(),
            RemoteUrl::Http {
                tls: true,
                host: String::from("github.com"),
                port: 443,
                path: String::from("/dxsl-org/cellos.git"),
                user: None,
                pass: None,
            }
        );
        assert_eq!(
            RemoteUrl::parse("http://user:tok@10.0.2.2:8080/repo.git", "/data").unwrap(),
            RemoteUrl::Http {
                tls: false,
                host: String::from("10.0.2.2"),
                port: 8080,
                path: String::from("/repo.git"),
                user: Some(String::from("user")),
                pass: Some(String::from("tok")),
            }
        );
        assert_eq!(
            RemoteUrl::parse("git@github.com:dxsl-org/cellos.git", "/data").unwrap(),
            RemoteUrl::Ssh {
                user: Some(String::from("git")),
                host: String::from("github.com"),
                port: 22,
                path: String::from("dxsl-org/cellos.git"),
            }
        );
        assert_eq!(
            RemoteUrl::parse("ssh://dev@10.0.2.2:2222/srv/repo.git", "/data").unwrap(),
            RemoteUrl::Ssh {
                user: Some(String::from("dev")),
                host: String::from("10.0.2.2"),
                port: 2222,
                path: String::from("/srv/repo.git"),
            }
        );
        assert_eq!(
            RemoteUrl::parse("git://10.0.2.2/repo.git", "/data").unwrap(),
            RemoteUrl::GitDaemon {
                host: String::from("10.0.2.2"),
                port: 9418,
                path: String::from("/repo.git"),
            }
        );
        assert_eq!(
            RemoteUrl::parse("file:///data/bare.git", "/tmp").unwrap(),
            RemoteUrl::Local {
                path: String::from("/data/bare.git"),
            }
        );
        assert_eq!(
            RemoteUrl::parse("../bare.git", "/data/work").unwrap(),
            RemoteUrl::Local {
                path: String::from("/data/bare.git"),
            }
        );
        assert_eq!(
            RemoteUrl::default_clone_dir("git@github.com:dxsl-org/cellos.git").as_deref(),
            Some("cellos")
        );
        assert_eq!(
            RemoteUrl::default_clone_dir("http://10.0.2.2:8080/net-upstream.git/").as_deref(),
            Some("net-upstream")
        );
    }

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}
