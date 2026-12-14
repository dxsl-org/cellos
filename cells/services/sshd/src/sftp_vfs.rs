//! [`sftp::Fs`] over the VFS service, with sshd's identity: the VFS path policy
//! decides every read and write (sshd holds `VfsMutate`), `sftp` itself keeps sshd's
//! own store out of reach.
//!
//! Reads go through one cached handle (the directory and file handles of the file
//! last read, closed when the client closes its handle or reads another file).
//! Writes are `Write` (create/truncate) then `Append` in IPC-sized pieces; a write
//! inside the file goes through the same cached handle with `WriteHandleGrant`
//! (the reason this build declares the Grant syscalls).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use abi::dir_handles::ViDirHandle;
use ostd::clients::vfs::{VfsClient, VFS_DIR_PAGE_MAX, VFS_READ_CHUNK_MAX};
use ostd::ViError;
use wire::ipc::vfs_dir_page::EntryKind;
use wire::vfs_file_handles::ViVfsFileHandle;

use crate::sftp::{Fs, FsError, Stat};

/// Largest `Append` payload: the request and path must fit the 4 KiB IPC buffer.
const APPEND_CHUNK: usize = 3 * 1024;
/// Entries one `OPENDIR` lists at most.
const MAX_ENTRIES: usize = 4096;

fn error(e: ViError) -> FsError {
    match e {
        ViError::PermissionDenied => FsError::Denied,
        ViError::NotSupported => FsError::Unsupported,
        ViError::NotFound | ViError::InvalidInput | ViError::InvalidArgument => FsError::NotFound,
        _ => FsError::Failure,
    }
}

/// SFTP v3 times are 32-bit seconds; later times saturate.
fn seconds(ns: u64) -> u32 {
    u32::try_from(ns / 1_000_000_000).unwrap_or(u32::MAX)
}

/// `/a/b/c` → (`/a/b`, `c`).
fn split(path: &str) -> Option<(&str, &str)> {
    let at = path.rfind('/')?;
    let name = &path[at + 1..];
    if name.is_empty() {
        return None;
    }
    Some((if at == 0 { "/" } else { &path[..at] }, name))
}

pub struct VfsFs {
    vfs: VfsClient,
    open: Option<(String, ViDirHandle, ViVfsFileHandle)>,
}

impl VfsFs {
    pub fn new() -> Self {
        Self {
            vfs: VfsClient::new(),
            open: None,
        }
    }

    fn drop_open(&mut self) {
        if let Some((_, dir, file)) = self.open.take() {
            let _ = self.vfs.close_file(file);
            let _ = self.vfs.close_dir(dir);
        }
    }

    fn file_for(&mut self, path: &str) -> Result<ViVfsFileHandle, FsError> {
        if let Some((open, _, file)) = &self.open {
            if open == path {
                return Ok(*file);
            }
        }
        self.drop_open();
        let (parent, name) = split(path).ok_or(FsError::NotFound)?;
        let dir = self.vfs.open_root_dir(parent).map_err(error)?;
        match self.vfs.open_file_at(dir, name) {
            Ok(file) => {
                self.open = Some((String::from(path), dir, file));
                Ok(file)
            }
            Err(e) => {
                let _ = self.vfs.close_dir(dir);
                Err(error(e))
            }
        }
    }
}

impl VfsFs {
    /// The bits `chmod` stored for `path`; `None` (the kind's default) when none
    /// were or the backend keeps none.
    fn perm(&mut self, path: &str) -> Option<u16> {
        self.vfs.get_mode(path).ok().flatten()
    }
}

impl Fs for VfsFs {
    fn stat(&mut self, path: &str) -> Result<Stat, FsError> {
        use wire::ipc::vfs_stat_kind::{DIR, SYMLINK};
        match self.vfs.stat_ex(path) {
            Ok((size, kind, mtime_ns)) => Ok(Stat {
                size,
                dir: kind == DIR,
                link: kind == SYMLINK,
                mtime: seconds(mtime_ns),
                perm: self.perm(path),
            }),
            // The VFS answers a missing path with `IO`.
            Err(ViError::IO) => Err(FsError::NotFound),
            Err(e) => Err(error(e)),
        }
    }

    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let file = self.file_for(path)?;
        let mut done = 0;
        while done < buf.len() {
            let want = (buf.len() - done).min(VFS_READ_CHUNK_MAX);
            let n = self
                .vfs
                .read_chunk(file, offset + done as u64, &mut buf[done..done + want])
                .map_err(error)?;
            done += n;
            // A short chunk is the end of the file.
            if n < want {
                break;
            }
        }
        Ok(done)
    }

    fn create(&mut self, path: &str) -> Result<(), FsError> {
        self.release(path);
        self.vfs.write_file(path, &[]).map_err(error)
    }

    fn append(&mut self, path: &str, bytes: &[u8]) -> Result<(), FsError> {
        self.release(path);
        for chunk in bytes.chunks(APPEND_CHUNK) {
            self.vfs.append_file(path, chunk).map_err(error)?;
        }
        Ok(())
    }

    fn write_at(&mut self, path: &str, offset: u64, bytes: &[u8]) -> Result<(), FsError> {
        let file = self.file_for(path)?;
        self.vfs.write_handle(file, offset, bytes).map_err(error)
    }

    fn truncate(&mut self, path: &str, len: u64) -> Result<(), FsError> {
        self.release(path);
        self.vfs.truncate(path, len).map_err(error)
    }

    fn set_mtime(&mut self, path: &str, mtime: u32) -> Result<(), FsError> {
        self.vfs
            .set_times(path, u64::from(mtime) * 1_000_000_000)
            .map_err(|e| match e {
                ViError::IO => FsError::NotFound,
                e => error(e),
            })
    }

    fn set_perm(&mut self, path: &str, perm: u16) -> Result<(), FsError> {
        self.vfs.set_mode(path, perm).map_err(|e| match e {
            ViError::IO => FsError::NotFound,
            e => error(e),
        })
    }

    fn list(&mut self, path: &str) -> Result<Vec<(String, Stat)>, FsError> {
        let dir = self.vfs.open_root_dir(path).map_err(error)?;
        let mut names: Vec<(String, EntryKind)> = Vec::new();
        let mut page_buf = alloc::vec![0u8; VFS_DIR_PAGE_MAX];
        let mut cursor = 0;
        let listed = loop {
            let page = match self.vfs.list_page(dir, cursor, &mut page_buf) {
                Ok(page) => page,
                Err(e) => break Err(error(e)),
            };
            for entry in page.entries() {
                if names.len() < MAX_ENTRIES {
                    names.push((String::from(entry.name), entry.kind));
                }
            }
            if page.complete || names.len() >= MAX_ENTRIES {
                break Ok(());
            }
            cursor = page.next;
        };
        let _ = self.vfs.close_dir(dir);
        listed?;
        let base = if path == "/" { "" } else { path };
        Ok(names
            .into_iter()
            .map(|(name, kind)| {
                let child = alloc::format!("{base}/{name}");
                let stat = match kind {
                    EntryKind::Dir | EntryKind::Mount => Stat {
                        perm: self.perm(&child),
                        ..Stat::dir().at(self
                            .vfs
                            .stat_ex(&child)
                            .map_or(0, |(_, _, mtime)| seconds(mtime)))
                    },
                    // CellosFS lists a link as `Other`; its size is the target's length.
                    EntryKind::Other => match self.vfs.read_link(&child) {
                        Ok(target) => Stat {
                            size: target.len() as u64,
                            dir: false,
                            link: true,
                            mtime: self
                                .vfs
                                .stat_ex(&child)
                                .map_or(0, |(_, _, mtime)| seconds(mtime)),
                            perm: None,
                        },
                        Err(_) => Stat::file(0),
                    },
                    EntryKind::File => {
                        self.vfs
                            .stat_ex(&child)
                            .map_or(Stat::file(0), |(size, _, mtime)| Stat {
                                perm: self.perm(&child),
                                ..Stat::file(size).at(seconds(mtime))
                            })
                    }
                };
                (name, stat)
            })
            .collect())
    }

    fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        self.vfs.mkdir(path).map_err(error)
    }

    fn remove(&mut self, path: &str) -> Result<(), FsError> {
        self.release(path);
        self.vfs.unlink(path).map_err(error)
    }

    fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        self.vfs.rmdir(path).map_err(error)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        // A cached read handle at or below `from` names a path that is going away.
        let below = |open: &str| {
            open.strip_prefix(from)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if self.open.as_ref().is_some_and(|(open, _, _)| below(open)) {
            self.drop_open();
        }
        self.vfs.rename(from, to).map_err(error)
    }

    fn symlink(&mut self, path: &str, target: &str) -> Result<(), FsError> {
        self.vfs.symlink(path, target).map_err(error)
    }

    fn read_link(&mut self, path: &str) -> Result<String, FsError> {
        match self.vfs.read_link(path) {
            Ok(target) => Ok(target),
            // A missing path and a path that is not a link both answer `IO`.
            Err(ViError::IO) => Err(FsError::NotFound),
            Err(e) => Err(error(e)),
        }
    }

    fn release(&mut self, path: &str) {
        if self.open.as_ref().is_some_and(|(open, _, _)| open == path) {
            self.drop_open();
        }
    }
}

impl Drop for VfsFs {
    fn drop(&mut self) {
        self.drop_open();
    }
}
