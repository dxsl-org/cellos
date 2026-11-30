// SPDX-License-Identifier: MPL-2.0

//! Handle-addressed directory and file mutation: what a sealed cell (every
//! shell-launched foreground child) can still send. Each names one entry inside
//! a directory handle the caller holds, so the service authorizes the resolved
//! path without the caller ever naming one.

use super::read_file::wire::vfs_err_from_code;
use super::VfsClient;
use crate::{ViError, ViResult};
use abi::dir_handles::ViDirHandle;
use wire::ipc::{VfsRequest, VfsResponse, IPC_BUF_SIZE};

impl VfsClient {
    /// Derive a handle to the directory `name` inside `dir`. Closing `dir`
    /// (or any handle it was derived from) revokes it.
    pub fn open_dir(&mut self, dir: ViDirHandle, name: &str) -> ViResult<ViDirHandle> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self.call(&VfsRequest::OpenDir { dir, name }, &mut resp_buf)? {
            VfsResponse::DirHandle(sub) => Ok(sub),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Size and kind (`true` = directory) of `name` inside `dir`. A missing
    /// entry is `ViError::IO`, the service's code for it.
    pub fn stat_at(&mut self, dir: ViDirHandle, name: &str) -> ViResult<(u64, bool)> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self.call(&VfsRequest::StatAt { dir, name }, &mut resp_buf)? {
            VfsResponse::Stat { size, is_dir } => Ok((size, is_dir)),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    /// Create or replace `name` inside `dir` with `content`, which must fit
    /// one request (about 3.9 KB, the IPC buffer).
    pub fn write_at(&mut self, dir: ViDirHandle, name: &str, content: &[u8]) -> ViResult<()> {
        self.expect_ok(&VfsRequest::WriteAt { dir, name, content })
    }

    pub fn unlink_at(&mut self, dir: ViDirHandle, name: &str) -> ViResult<()> {
        self.expect_ok(&VfsRequest::UnlinkAt { dir, name })
    }

    pub fn mkdir_at(&mut self, dir: ViDirHandle, name: &str) -> ViResult<()> {
        self.expect_ok(&VfsRequest::MkdirAt { dir, name })
    }

    /// Remove the empty directory `name` inside `dir`.
    pub fn rmdir_at(&mut self, dir: ViDirHandle, name: &str) -> ViResult<()> {
        self.expect_ok(&VfsRequest::RmdirAt { dir, name })
    }

    /// Atomically rename `old` inside `old_dir` to `new` inside `new_dir`.
    pub fn rename_at(
        &mut self,
        old_dir: ViDirHandle,
        old: &str,
        new_dir: ViDirHandle,
        new: &str,
    ) -> ViResult<()> {
        self.expect_ok(&VfsRequest::RenameAt {
            old_dir,
            old,
            new_dir,
            new,
        })
    }

    fn expect_ok(&mut self, req: &VfsRequest<'_>) -> ViResult<()> {
        let mut resp_buf = [0u8; IPC_BUF_SIZE];
        match self.call(req, &mut resp_buf)? {
            VfsResponse::Ok => Ok(()),
            VfsResponse::Err(code) => Err(vfs_err_from_code(code)),
            _ => Err(ViError::IO),
        }
    }

    fn call<'b>(
        &mut self,
        req: &VfsRequest<'_>,
        resp_buf: &'b mut [u8; IPC_BUF_SIZE],
    ) -> ViResult<VfsResponse<'b>> {
        self.svc
            .call::<VfsRequest, VfsResponse>(req, resp_buf)
            .into_result()
    }
}
