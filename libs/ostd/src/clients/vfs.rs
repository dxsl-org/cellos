// SPDX-License-Identifier: MPL-2.0

//! VFS service client — ergonomic file-system access.

extern crate alloc;

mod handle_ops;
mod read_file;
mod stream;

use crate::service::VfsRef;
use crate::{ViError, ViResult};
use abi::dir_handles::ViDirHandle;
use alloc::vec::Vec;
use read_file::wire::vfs_err_from_code;
pub use stream::{VfsDirPage, VfsFileState, VFS_DIR_PAGE_MAX, VFS_READ_CHUNK_MAX};
use wire::ipc::{
    Observation, SaveExpect, SaveOutcome, VfsRequest, VfsResponse, IPC_BUF_SIZE, VFS_SAVE_CHUNK,
};
use wire::vfs_file_handles::ViVfsFileHandle;

const DEFAULT_READ_FILE_MAX_BYTES: usize = 64 * 1024;

/// Ergonomic client for the VFS service.
///
/// Wraps [`VfsRef`] and hides request construction + postcard encoding.
/// Each method allocates a 4 KiB response buffer on the stack for the duration
/// of the call (freed on return).
///
pub struct VfsClient {
    svc: VfsRef,
}

impl VfsClient {
    /// Create a new unresolved client. Resolution is lazy (first call).
    pub fn new() -> Self {
        Self { svc: VfsRef::new() }
    }

    /// Read the contents of a file at `path`, capped at 64 KiB.
    ///
    /// Uses handle-addressed reads only: `OpenRootDir("/")`, validated `OpenDir`
    /// traversal, `OpenFileAt`, repeated `ReadFileHandle { max <= 4000 }`, and
    /// `CloseFile`/`CloseDir` cleanup on every path.
    ///
    /// This is a bounded multi-chunk read, not a snapshot read: each chunk is
    /// re-authorized independently by VFS, so concurrent same-size writers may
    /// produce mixed old/new content across chunk boundaries.
    pub fn read_file(&mut self, path: &str) -> ViResult<Vec<u8>> {
        self.read_file_bounded(path, DEFAULT_READ_FILE_MAX_BYTES)
    }

    /// Read the contents of a file at `path`, refusing payloads above `max_bytes`.
    ///
    /// Returns `ViError::OutOfMemory` when the file would exceed `max_bytes`.
    /// Like [`read_file`][Self::read_file], this is bounded and weakly
    /// consistent across chunks rather than a snapshot.
    pub fn read_file_bounded(&mut self, path: &str, max_bytes: usize) -> ViResult<Vec<u8>> {
        read_file::read_file(&mut self.svc, path, max_bytes)
    }

    /// Acquire a directory handle for the absolute `path` (`OpenRootDir`).
    pub fn open_root_dir(&mut self, path: &str) -> ViResult<ViDirHandle> {
        stream::open_root_dir(&mut self.svc, path)
    }

    /// One page of `dir`'s entries, copied into `out` (pass
    /// [`VFS_DIR_PAGE_MAX`] bytes). Start with `cursor` 0 and pass each page's
    /// `next` until a page is `complete`; a listing that stops earlier is
    /// partial. Holds no service state between pages.
    pub fn list_page<'b>(
        &mut self,
        dir: ViDirHandle,
        cursor: u32,
        out: &'b mut [u8],
    ) -> ViResult<VfsDirPage<'b>> {
        stream::list_page(&mut self.svc, dir, cursor, out)
    }

    /// Open the regular file `name` inside `dir` for ranged reads.
    pub fn open_file_at(&mut self, dir: ViDirHandle, name: &str) -> ViResult<ViVfsFileHandle> {
        stream::open_file_at(&mut self.svc, dir, name)
    }

    /// Fill `out` from `offset` of `name` in the absolute directory `dir`,
    /// short only at the end of the file. Opens and closes its own handles.
    pub fn read_range(
        &mut self,
        dir: &str,
        name: &str,
        offset: u64,
        out: &mut [u8],
    ) -> ViResult<usize> {
        stream::read_range(&mut self.svc, dir, name, offset, out)
    }

    /// Read at most `min(buf.len(), VFS_READ_CHUNK_MAX)` bytes at `offset`
    /// into `buf`; returns the count, 0 at end of file.
    pub fn read_chunk(
        &mut self,
        file: ViVfsFileHandle,
        offset: u64,
        buf: &mut [u8],
    ) -> ViResult<usize> {
        stream::read_chunk(&mut self.svc, file, offset, buf)
    }

    /// Current size of `file` and whether its path was mutated since it was
    /// opened.
    pub fn file_state(&mut self, file: ViVfsFileHandle) -> ViResult<VfsFileState> {
        stream::file_state(&mut self.svc, file)
    }

    /// Write `data` at `offset` of the open `file` through a Grant
    /// (`WriteHandleGrant`), at most [`wire::ipc::VFS_GRANT_CHUNK`] bytes per
    /// request. The VFS re-checks the handle's path policy and the caller's quota
    /// on every request. A failure can leave a prefix written.
    ///
    /// Needs the `GrantAlloc`, `GrantShare`, `GrantSlice` and `GrantFree`
    /// syscalls. The Grant lives only for this call and the VFS reads it only
    /// while serving the request this task is blocked on.
    ///
    /// # Errors
    /// `OutOfMemory` when no Grant can be allocated (or the quota refuses),
    /// `IO` when the VFS is unreachable or answers a short write, otherwise the
    /// VFS refusal.
    pub fn write_handle(
        &mut self,
        file: ViVfsFileHandle,
        offset: u64,
        data: &[u8],
    ) -> ViResult<()> {
        // Read-only for the VFS: it only reads what this task wrote.
        const GRANT_VFS_READS: u8 = 0;
        let tid = self.svc.resolve().ok_or(ViError::IO)?;
        let mut done = 0;
        while done < data.len() {
            let chunk = (data.len() - done).min(wire::ipc::VFS_GRANT_CHUNK);
            let piece = &data[done..done + chunk];
            let grant = crate::grant::GrantHandle::<u8>::alloc_copy_from_slice(piece)
                .ok_or(ViError::OutOfMemory)?;
            if !crate::syscall::sys_grant_share(grant.id(), tid, GRANT_VFS_READS) {
                return Err(ViError::IO);
            }
            let request = VfsRequest::WriteHandleGrant {
                file,
                offset: offset + done as u64,
                grant: grant.id(),
                bytes: chunk,
            };
            let mut resp_buf = [0u8; IPC_BUF_SIZE];
            match self
                .svc
                .call::<VfsRequest, VfsResponse>(&request, &mut resp_buf)
                .into_result()?
            {
                VfsResponse::GrantDone { bytes } if bytes == chunk => {}
                VfsResponse::Err(code) => return Err(vfs_err_from_code(code)),
                _ => return Err(ViError::IO),
            }
            done += chunk;
        }
        Ok(())
    }

    /// Give up `file`.
    pub fn close_file(&mut self, file: ViVfsFileHandle) -> ViResult<()> {
        stream::close_file(&mut self.svc, file)
    }

    /// Give up `dir` and every handle derived from it.
    pub fn close_dir(&mut self, dir: ViDirHandle) -> ViResult<()> {
        stream::close_dir(&mut self.svc, dir)
    }

    /// Write (create or overwrite) a file at `path` with `content`.
    ///
    /// Content is limited to ~3.9 KB per call by the IPC buffer.
    pub fn write_file(&mut self, path: &str, content: &[u8]) -> ViResult<()> {
        let req = VfsRequest::Write { path, content };
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Append `content` to a file at `path` (creates it if absent).
    pub fn append_file(&mut self, path: &str, content: &[u8]) -> ViResult<()> {
        let req = VfsRequest::Append { path, content };
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Stat a path. Returns `(size_bytes, is_dir)`.
    pub fn stat(&mut self, path: &str) -> ViResult<(u64, bool)> {
        let req = VfsRequest::Stat(path);
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Stat { size, is_dir } => Ok((size, is_dir)),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Size, kind ([`wire::ipc::vfs_stat_kind`]) and modification time (ns
    /// since the epoch, 0 when the backend keeps none) of `path`.
    pub fn stat_ex(&mut self, path: &str) -> ViResult<(u64, u8, u64)> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::StatEx(path), &mut resp_buf)
            .into_result()?
        {
            VfsResponse::StatEx {
                size,
                kind,
                mtime_ns,
            } => Ok((size, kind, mtime_ns)),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Set the modification time of the existing entry `path` (`touch`).
    pub fn set_times(&mut self, path: &str, mtime_ns: u64) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(
                &VfsRequest::SetTimes { path, mtime_ns },
                &mut resp_buf,
            )
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Store the permission bits `mode & 0o777` of the existing entry `path`
    /// (`chmod`). Advisory: nothing checks them.
    pub fn set_mode(&mut self, path: &str, mode: u16) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::SetMode { path, mode }, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// The permission bits stored for `path`; `None` when `chmod` never set
    /// any (show the kind's default).
    pub fn get_mode(&mut self, path: &str) -> ViResult<Option<u16>> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::GetMode(path), &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Mode(mode) => Ok(mode),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Capacity of the volume serving `path`: `(block_size, total_blocks,
    /// free_blocks)`. `NotSupported` for a mount without a fixed capacity.
    pub fn statfs(&mut self, path: &str) -> ViResult<(u32, u64, u64)> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::StatFs(path), &mut resp_buf)
            .into_result()?
        {
            VfsResponse::FsStat {
                block_size,
                total_blocks,
                free_blocks,
            } => Ok((block_size, total_blocks, free_blocks)),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Set the length of the existing file `path` (truncate or zero-grow).
    pub fn truncate(&mut self, path: &str, len: u64) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::Truncate { path, len }, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Create the symbolic link `path` storing `target` (never resolved).
    pub fn symlink(&mut self, path: &str, target: &str) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::Symlink { path, target }, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// The stored target of the symbolic link `path`.
    pub fn read_link(&mut self, path: &str) -> ViResult<alloc::string::String> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::ReadLink(path), &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Data(data) => core::str::from_utf8(data)
                .map(alloc::string::String::from)
                .map_err(|_| ViError::IO),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// List directory entries at `path`.
    ///
    /// Returns a newline-separated UTF-8 byte string of entry names.
    pub fn list_dir(&mut self, path: &str) -> ViResult<Vec<u8>> {
        let req = VfsRequest::ListDir(path);
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Data(data) => Ok(data.to_vec()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Create a directory at `path`.
    pub fn mkdir(&mut self, path: &str) -> ViResult<()> {
        let req = VfsRequest::Mkdir(path);
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Delete a file at `path`.
    pub fn unlink(&mut self, path: &str) -> ViResult<()> {
        let req = VfsRequest::Unlink(path);
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Remove an empty directory at `path`.
    pub fn rmdir(&mut self, path: &str) -> ViResult<()> {
        self.call_ok(&VfsRequest::Rmdir(path))
    }

    /// Remove the directory tree at `path` (VFS policy decides which trees qualify).
    pub fn rmdir_recursive(&mut self, path: &str) -> ViResult<()> {
        self.call_ok(&VfsRequest::RmdirRecursive(path))
    }

    /// Rename `old` to `new` (VFS accepts only a regular file on the same `/srv` mount
    /// and an absent destination).
    pub fn rename(&mut self, old: &str, new: &str) -> ViResult<()> {
        self.call_ok(&VfsRequest::Rename { old, new })
    }

    // ── D03 conditional save. `NotSupported` means the mount has none. ──

    /// Exact identity of `path` for a later conditional save.
    pub fn observe(&mut self, path: &str) -> ViResult<Observation> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::Observe { path }, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Observed(observation) => Ok(observation),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Stage `bytes` for `dst` and seal them; returns the transaction id. On any
    /// failure the transaction is aborted and nothing at `dst` changed.
    pub fn save_stage(&mut self, dst: &str, bytes: &[u8], sha256: [u8; 32]) -> ViResult<u32> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        let id = match self
            .svc
            .call::<VfsRequest, VfsResponse>(&VfsRequest::SaveBegin { dst }, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::SaveId(id) => id,
            VfsResponse::Err(code) => return Err(vfs_err_from_code(code)),
            _ => return Err(ViError::IO),
        };
        let staged = bytes
            .chunks(VFS_SAVE_CHUNK)
            .enumerate()
            .try_for_each(|(index, piece)| {
                let offset = (index * VFS_SAVE_CHUNK) as u64;
                self.call_ok(&VfsRequest::SaveChunk {
                    id,
                    offset,
                    bytes: piece,
                })
            })
            .and_then(|()| {
                self.call_ok(&VfsRequest::SaveSeal {
                    id,
                    len: bytes.len() as u64,
                    sha256,
                })
            });
        match staged {
            Ok(()) => Ok(id),
            Err(error) => {
                let _ = self.save_abort(id);
                Err(error)
            }
        }
    }

    /// Publish a sealed transaction if `dst` still matches `expect`. An IPC
    /// error here does not say whether publication happened: ask
    /// [`save_query`](Self::save_query), never commit again.
    pub fn save_commit(&mut self, id: u32, expect: SaveExpect) -> ViResult<SaveOutcome> {
        self.save_outcome(&VfsRequest::SaveCommit { id, expect })
    }

    /// The recorded outcome of this transaction's commit.
    pub fn save_query(&mut self, id: u32) -> ViResult<SaveOutcome> {
        self.save_outcome(&VfsRequest::SaveQuery { id })
    }

    pub fn save_abort(&mut self, id: u32) -> ViResult<()> {
        self.call_ok(&VfsRequest::SaveAbort { id })
    }

    fn save_outcome(&mut self, req: &VfsRequest<'_>) -> ViResult<SaveOutcome> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::SaveOutcome(outcome) => Ok(outcome),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    fn call_ok(&mut self, req: &VfsRequest<'_>) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self
            .svc
            .call::<VfsRequest, VfsResponse>(req, &mut resp_buf)
            .into_result()?
        {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Check whether a path exists (stat succeeds).
    pub fn exists(&mut self, path: &str) -> bool {
        self.stat(path).is_ok()
    }
}

impl Default for VfsClient {
    fn default() -> Self {
        Self::new()
    }
}
