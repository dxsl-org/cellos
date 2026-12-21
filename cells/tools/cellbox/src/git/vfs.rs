//! The shell adapter: [`Host`] over the VFS service.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{FileKind, Host, Stat};
use ostd::clients::VfsClient;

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
            if self.client.read_link(&super::join(path, &name)).is_ok() {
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
    if super::needs_network_worker(&mut host, &cwd, args) {
        return crate::executor::spawn_git_net_foreground(args);
    }
    super::run(&mut host, &cwd, args)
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
        super::super::run_with_net(&mut host, &cwd, args, session.as_mut())
    }
}

#[cfg(all(not(test), not(feature = "shell_test")))]
pub use net_child::run_net_child;
