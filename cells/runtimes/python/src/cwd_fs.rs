//! Files at and below the shell's working directory, by VFS handle only.
//!
//! The cell is sealed (path-string requests are refused), so every operation
//! walks `OpenDir` down from the cwd grant and acts on one name inside the last
//! directory. Each walk closes the first handle it derived on every exit path:
//! closing it revokes every handle derived after it, so a failed or finished
//! operation leaves the cell's handle count where it was. Callers pass
//! components already checked by `policy`.

use std::borrow::Cow;

use abi::dir_handles::ViDirHandle;
use ostd::clients::vfs::{VfsClient, VFS_DIR_PAGE_MAX, VFS_READ_CHUNK_MAX};
use wire::ipc::vfs_dir_page::EntryKind;
use wire::ipc::{encode, VfsRequest, IPC_BUF_SIZE};

pub use crate::vfs_walk::FsError;
use crate::vfs_walk::{release, walk};

/// A file too large to read back for a rewrite is too large to write.
fn too_big(error: FsError) -> FsError {
    match error {
        FsError::TooLarge => FsError::WriteTooLarge,
        other => other,
    }
}

/// Bytes one file may hold to be written: the whole content travels in one
/// `WriteAt` request (one IPC buffer). A Tier 2 cell cannot share a grant
/// with the VFS (`GrantShare` needs a private root), so no larger or
/// positional write exists for it. The exact limit is the encoded request.
pub const WRITE_MAX: usize = IPC_BUF_SIZE;

pub enum Write {
    /// Create or truncate.
    Replace,
    Append,
    /// Overwrite at an offset of an existing file.
    At(u64),
}

pub struct CwdFs {
    vfs: VfsClient,
    root: ViDirHandle,
}

type Result<T, E = FsError> = core::result::Result<T, E>;

impl CwdFs {
    /// `root` is the cwd grant the shell passed in the child context.
    pub fn new(root: ViDirHandle) -> Self {
        Self {
            vfs: VfsClient::new(),
            root,
        }
    }

    /// Size and kind (`true` = directory); `None` when nothing is there.
    pub fn stat(&mut self, path: &[String]) -> Result<Option<(u64, bool)>> {
        let Some((name, parent)) = path.split_last() else {
            return Ok(Some((0, true)));
        };
        match self.in_dir(parent, |vfs, dir| Ok(vfs.stat_at(dir, name)?)) {
            Ok(found) => Ok(Some(found)),
            Err(FsError::Io | FsError::NotFound) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// The whole file, refused above `max` bytes.
    pub fn read(&mut self, path: &[String], max: usize) -> Result<Vec<u8>> {
        let ((size, is_dir), name, parent) = self.existing(path)?;
        if is_dir {
            return Err(FsError::IsDir);
        }
        if size > max as u64 {
            return Err(FsError::TooLarge);
        }
        self.in_dir(parent, |vfs, dir| {
            let file = vfs.open_file_at(dir, name)?;
            let mut out = Vec::with_capacity(size as usize);
            let mut chunk = vec![0u8; VFS_READ_CHUNK_MAX];
            let result = loop {
                match vfs.read_chunk(file, out.len() as u64, &mut chunk) {
                    Ok(0) => break Ok(()),
                    Ok(n) if out.len() + n <= max => out.extend_from_slice(&chunk[..n]),
                    Ok(_) => break Err(FsError::TooLarge),
                    Err(e) => break Err(e.into()),
                }
            };
            let _ = vfs.close_file(file);
            result.map(|()| out)
        })
    }

    /// Replace, append to or patch the file at `path`. Append and positional
    /// writes read the file and write it back whole, so the result must also
    /// fit one request; not atomic against another writer in between.
    pub fn write(&mut self, path: &[String], data: &[u8], how: Write) -> Result<()> {
        let found = self.stat(path)?;
        if matches!(found, Some((_, true))) {
            return Err(FsError::IsDir);
        }
        let (name, parent) = path.split_last().ok_or(FsError::IsDir)?;
        let content = match (how, found) {
            (Write::Replace, _) | (Write::Append, None) => Cow::Borrowed(data),
            (Write::Append, Some(_)) => {
                let mut old = self.read(path, WRITE_MAX).map_err(too_big)?;
                old.extend_from_slice(data);
                Cow::Owned(old)
            }
            (Write::At(offset), Some(_)) => {
                let mut old = self.read(path, WRITE_MAX).map_err(too_big)?;
                let start = usize::try_from(offset).map_err(|_| FsError::WriteTooLarge)?;
                let end = start
                    .checked_add(data.len())
                    .ok_or(FsError::WriteTooLarge)?;
                if end > WRITE_MAX {
                    return Err(FsError::WriteTooLarge);
                }
                if end > old.len() {
                    old.resize(end, 0);
                }
                old[start..end].copy_from_slice(data);
                Cow::Owned(old)
            }
            (Write::At(_), None) => return Err(FsError::NotFound),
        };
        self.in_dir(parent, |vfs, dir| {
            let request = VfsRequest::WriteAt {
                dir,
                name,
                content: &content,
            };
            if encode(&request, &mut [0u8; IPC_BUF_SIZE]).is_err() {
                return Err(FsError::WriteTooLarge);
            }
            Ok(vfs.write_at(dir, name, &content)?)
        })
    }

    /// `(name, is_dir)` of every entry of the directory `path`.
    pub fn list(&mut self, path: &[String]) -> Result<Vec<(String, bool)>> {
        if let Some((_, false)) = self.stat(path)? {
            return Err(FsError::NotDir);
        }
        self.in_dir(path, |vfs, dir| {
            let mut entries = Vec::new();
            let mut page_buf = vec![0u8; VFS_DIR_PAGE_MAX];
            let mut cursor = 0;
            loop {
                let page = vfs.list_page(dir, cursor, &mut page_buf)?;
                entries.extend(
                    page.entries()
                        .map(|e| (e.name.to_owned(), e.kind == EntryKind::Dir)),
                );
                if page.complete {
                    return Ok(entries);
                }
                cursor = page.next;
            }
        })
    }

    pub fn mkdir(&mut self, path: &[String], parents: bool, exist_ok: bool) -> Result<()> {
        let start = if parents { 1 } else { path.len() };
        for depth in start..=path.len() {
            let prefix = &path[..depth];
            match self.stat(prefix)? {
                Some((_, true)) if depth < path.len() || exist_ok => continue,
                Some(_) => return Err(FsError::Exists),
                None => {
                    let (name, parent) = prefix.split_last().ok_or(FsError::Exists)?;
                    self.in_dir(parent, |vfs, dir| Ok(vfs.mkdir_at(dir, name)?))?;
                }
            }
        }
        Ok(())
    }

    pub fn unlink(&mut self, path: &[String]) -> Result<()> {
        let (found, name, parent) = self.existing(path)?;
        if found.1 {
            return Err(FsError::IsDir);
        }
        self.in_dir(parent, |vfs, dir| Ok(vfs.unlink_at(dir, name)?))
    }

    pub fn rmdir(&mut self, path: &[String]) -> Result<()> {
        let (found, name, parent) = self.existing(path)?;
        if !found.1 {
            return Err(FsError::NotDir);
        }
        self.in_dir(parent, |vfs, dir| Ok(vfs.rmdir_at(dir, name)?))
    }

    pub fn rename(&mut self, src: &[String], dst: &[String]) -> Result<()> {
        let (_, old, old_parent) = self.existing(src)?;
        let (new, new_parent) = dst.split_last().ok_or(FsError::Exists)?;
        let root = self.root;
        self.in_dir(old_parent, |vfs, old_dir| {
            let (new_dir, first) = walk(vfs, root, new_parent)?;
            let result = vfs.rename_at(old_dir, old, new_dir, new);
            release(vfs, first);
            Ok(result?)
        })
    }

    /// The entry at a non-empty `path`, with its name and parent components.
    fn existing<'p>(
        &mut self,
        path: &'p [String],
    ) -> Result<((u64, bool), &'p String, &'p [String])> {
        let found = self.stat(path)?.ok_or(FsError::NotFound)?;
        let (name, parent) = path.split_last().ok_or(FsError::Denied)?;
        Ok((found, name, parent))
    }

    /// Run `op` on the directory `path` below the cwd, then release the walk.
    fn in_dir<T>(
        &mut self,
        path: &[String],
        op: impl FnOnce(&mut VfsClient, ViDirHandle) -> Result<T>,
    ) -> Result<T> {
        let (dir, first) = walk(&mut self.vfs, self.root, path)?;
        let result = op(&mut self.vfs, dir);
        release(&mut self.vfs, first);
        result
    }
}
