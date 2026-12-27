//! The shell adapter: [`Host`] over the VFS service.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use ostd::clients::VfsClient;
pub use vigit::{absolute, join, needs_network_worker, run, FileKind, Host, Stat};

struct VfsHost {
    client: VfsClient,
}

fn why(error: ostd::ViError) -> &'static str {
    match error {
        ostd::ViError::PermissionDenied => "Permission denied",
        ostd::ViError::OutOfMemory => "quota exceeded",
        ostd::ViError::NotSupported => "not supported on this mount",
        _ => "Input/output error",
    }
}

impl Host for VfsHost {
    fn stat(&mut self, path: &str) -> Option<Stat> {
        use wire::ipc::vfs_stat_kind::{DIR, SYMLINK};
        let (size, kind, mtime_ns) = crate::cmd_fs::stat_ex_vfs(path)?;
        let kind = match kind {
            DIR => FileKind::Dir,
            SYMLINK => FileKind::Link,
            _ => FileKind::File,
        };
        Some(Stat {
            size,
            kind,
            mtime_ns,
        })
    }

    fn read(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        let Some(stat) = self.stat(path) else {
            return Ok(None);
        };
        if stat.kind == FileKind::Dir {
            return Err(format!("fatal: {path}: Is a directory"));
        }
        if stat.size > max as u64 {
            return Err(format!("fatal: {path}: larger than {max} bytes"));
        }
        if stat.size == 0 {
            return Ok(Some(Vec::new()));
        }
        crate::cmd_fs::read_file_vfs_owned(path, max)
            .map(Some)
            .map_err(|e| format!("fatal: {path}: {}", why(e)))
    }

    fn read_at(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let fail = |e: ostd::ViError| format!("fatal: {path}: {}", why(e));
        let (dir, name) = path.rsplit_once('/').unwrap_or(("/", path));
        let dir = if dir.is_empty() { "/" } else { dir };
        let mut out = vec![0u8; len];
        let filled = self
            .client
            .read_range(dir, name, offset, &mut out)
            .map_err(fail)?;
        out.truncate(filled);
        Ok(out)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        if crate::cmd_fs::vfs_write_chunked(path, data, false) {
            Ok(())
        } else {
            Err(format!("fatal: unable to write {path}"))
        }
    }

    fn mkdir(&mut self, path: &str) -> bool {
        self.client.mkdir(path).is_ok()
    }

    fn remove(&mut self, path: &str) -> bool {
        self.client.unlink(path).is_ok()
    }

    fn rmdir(&mut self, path: &str) -> bool {
        self.client.rmdir(path).is_ok()
    }

    fn list(&mut self, path: &str) -> Option<Vec<(String, FileKind)>> {
        use wire::ipc::vfs_dir_page::EntryKind;
        let Ok(dir) = self.client.open_root_dir(path) else {
            return crate::cmd_fs::vfs_list_dir_details(path).map(|entries| {
                entries
                    .into_iter()
                    .map(|(name, dir)| (name, if dir { FileKind::Dir } else { FileKind::File }))
                    .collect()
            });
        };
        let mut page = vec![0u8; ostd::clients::vfs::VFS_DIR_PAGE_MAX];
        let mut cursor = 0;
        let mut entries = Vec::new();
        let mut other = Vec::new();
        let complete = loop {
            match self.client.list_page(dir, cursor, &mut page) {
                Ok(listing) => {
                    for entry in listing.entries() {
                        let kind = match entry.kind {
                            EntryKind::Dir | EntryKind::Mount => FileKind::Dir,
                            EntryKind::File => FileKind::File,
                            EntryKind::Other => {
                                other.push(String::from(entry.name));
                                continue;
                            }
                        };
                        entries.push((String::from(entry.name), kind));
                    }
                    if listing.complete {
                        break true;
                    }
                    cursor = listing.next;
                }
                Err(_) => break false,
            }
        };
        let _ = self.client.close_dir(dir);
        if !complete {
            return None;
        }
        // CellosFS lists a symbolic link as "other"; ReadLink tells it apart.
        for name in other {
            if self.client.read_link(&join(path, &name)).is_ok() {
                entries.push((name, FileKind::Link));
            }
        }
        Some(entries)
    }

    fn read_link(&mut self, path: &str) -> Option<String> {
        self.client.read_link(path).ok()
    }

    fn symlink(&mut self, path: &str, target: &str) -> bool {
        self.client.symlink(path, target).is_ok()
    }

    fn rename(&mut self, old: &str, new: &str) -> bool {
        self.client.rename(old, new).is_ok()
    }

    fn now_ns(&mut self) -> u64 {
        crate::mtime::now_ns()
    }

    fn var(&mut self, name: &str) -> Option<String> {
        crate::shell_state::get_var(name)
    }

    fn out(&mut self, bytes: &[u8]) {
        crate::cmd_text::out(bytes);
    }

    fn err(&mut self, line: &str) {
        crate::executor::shell_stderrln(line);
    }
}

/// `git ARGS` in the shell's current directory.
pub fn cmd_git(args: &[String]) -> i32 {
    let mut host = VfsHost {
        client: VfsClient::new(),
    };
    let cwd = crate::cmd_fs::resolve_shell_path(".");
    #[cfg(all(not(test), not(feature = "shell_test")))]
    if needs_network_worker(&mut host, &cwd, args) {
        return crate::executor::spawn_git_net_foreground(args);
    }
    run(&mut host, &cwd, args)
}

#[cfg(all(not(test), not(feature = "shell_test")))]
mod net_child {
    use super::*;
    use ostd::child_context::ChildContext;
    use ostd::io::{OutputStream, ProcessOutput};
    use terminal_sdk::session::TerminalSession;

    const WRITE_TIMEOUT_NS: u64 = 30_000_000_000;

    struct NetChildHost {
        inner: VfsHost,
        env: Vec<(String, String)>,
        output: Option<ProcessOutput>,
    }

    fn write_stream(stream: &OutputStream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let deadline = ostd::session::monotonic_ns()
            .ok()
            .and_then(|now| now.checked_add(WRITE_TIMEOUT_NS))
            .filter(|&d| d != u64::MAX)
            .unwrap_or(0);
        let _ = stream.write_all(bytes, deadline);
    }

    impl Host for NetChildHost {
        fn stat(&mut self, path: &str) -> Option<Stat> {
            self.inner.stat(path)
        }
        fn read(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
            self.inner.read(path, max)
        }
        fn read_at(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
            self.inner.read_at(path, offset, len)
        }
        fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            self.inner.write(path, data)
        }
        fn mkdir(&mut self, path: &str) -> bool {
            self.inner.mkdir(path)
        }
        fn remove(&mut self, path: &str) -> bool {
            self.inner.remove(path)
        }
        fn rmdir(&mut self, path: &str) -> bool {
            self.inner.rmdir(path)
        }
        fn list(&mut self, path: &str) -> Option<Vec<(String, FileKind)>> {
            self.inner.list(path)
        }
        fn read_link(&mut self, path: &str) -> Option<String> {
            self.inner.read_link(path)
        }
        fn symlink(&mut self, path: &str, target: &str) -> bool {
            self.inner.symlink(path, target)
        }
        fn rename(&mut self, old: &str, new: &str) -> bool {
            self.inner.rename(old, new)
        }
        fn now_ns(&mut self) -> u64 {
            self.inner.now_ns()
        }
        fn var(&mut self, name: &str) -> Option<String> {
            self.env
                .iter()
                .rev()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
        fn out(&mut self, bytes: &[u8]) {
            if let Some(output) = self.output.as_ref() {
                write_stream(output.stdout(), bytes);
            }
        }
        fn err(&mut self, line: &str) {
            if let Some(output) = self.output.as_ref() {
                let mut msg = String::from(line);
                msg.push('\n');
                write_stream(output.stderr(), msg.as_bytes());
            }
        }
    }

    /// Child entry of `/bin/cellbox-ssh` when launched with `CELLBOX_GIT_NET=1` and `argv = ["git", ...]`.
    pub fn run_net_child(context: &ChildContext, args: &[String]) -> i32 {
        let env: Vec<(String, String)> = context
            .environment()
            .map(|(k, v)| (String::from(k), String::from(v)))
            .collect();
        let cwd = env
            .iter()
            .rev()
            .find(|(k, _)| k == "PWD")
            .map(|(_, v)| v.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| String::from("/data"));
        let output = ProcessOutput::read_own().ok();
        let mut session = TerminalSession::from_own_context(context).ok();
        let mut host = NetChildHost {
            inner: VfsHost {
                client: VfsClient::new(),
            },
            env,
            output,
        };
        let mut connector = super::cellos_net::CellosNetConnector(session.as_mut());
        vigit::run_with_connector(&mut host, &cwd, args, &mut connector)
    }
}

#[cfg(all(not(test), not(feature = "shell_test")))]
pub use net_child::run_net_child;

// ── bare-metal Cellos network streams (`service-net` TCP/TLS & `vissh` SSH) ─

#[cfg(all(not(test), not(feature = "shell_test")))]
mod cellos_net {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use ostd::clients::net::{NetClient, SocketId};
    use ostd::service::{provider_tid, service};
    use ostd::tls::{tls_close, tls_connect, tls_read, tls_write};
    use ostd::ViError;
    use terminal_sdk::session::TerminalSession;
    use vigit::transport::{
        shell_quote_path, AuthConfig, ByteStream, GitDaemonTransport, GitTransport, LocalTransport,
        NetworkConnector, RemoteUrl, RequestFn, Service, SmartHttpTransport, StatefulDriver,
    };
    use vigit::Host;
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

    pub struct CellosNetConnector<'s>(pub Option<&'s mut TerminalSession>);

    impl NetworkConnector for CellosNetConnector<'_> {
        fn exchange(
            &mut self,
            url: &RemoteUrl,
            auth: AuthConfig,
            host: &mut dyn Host,
            service: Service,
            quiet: bool,
            build_request: &mut RequestFn<'_>,
        ) -> Result<Option<Vec<u8>>, String> {
            exchange_network(
                url,
                auth,
                self.0.as_deref_mut(),
                host,
                service,
                quiet,
                build_request,
            )
        }
    }
}
