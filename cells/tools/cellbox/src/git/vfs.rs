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
        let handle = self.client.open_root_dir(dir).map_err(fail)?;
        let opened = self.client.open_file_at(handle, name);
        let _ = self.client.close_dir(handle);
        let file = opened.map_err(fail)?;
        let mut out = vec![0u8; len];
        let mut filled = 0;
        let result = loop {
            if filled == len {
                break Ok(());
            }
            match self
                .client
                .read_chunk(file, offset + filled as u64, &mut out[filled..])
            {
                Ok(0) => break Ok(()),
                Ok(n) => filled += n,
                Err(e) => break Err(fail(e)),
            }
        };
        let _ = self.client.close_file(file);
        result?;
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
    super::run(&mut host, &cwd, args)
}
