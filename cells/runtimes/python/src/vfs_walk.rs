//! The one way `cwd_fs` reaches a directory: `OpenDir` down from the cwd grant,
//! and the release that undoes it.

use abi::dir_handles::ViDirHandle;
use ostd::clients::vfs::VfsClient;
use ostd::ViError;

#[derive(Debug, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    IsDir,
    NotDir,
    Exists,
    Denied,
    NoSpace,
    /// Larger than the cell's memory limit allows reading.
    TooLarge,
    /// Larger than one `WriteAt` request can carry.
    WriteTooLarge,
    Io,
}

impl From<ViError> for FsError {
    fn from(error: ViError) -> Self {
        match error {
            ViError::PermissionDenied => Self::Denied,
            ViError::OutOfMemory => Self::NoSpace,
            _ => Self::Io,
        }
    }
}

/// `OpenDir` down `path` from `root`: the last directory and the first handle
/// derived (`None` when `path` is empty). On error nothing stays open.
pub fn walk(
    vfs: &mut VfsClient,
    root: ViDirHandle,
    path: &[String],
) -> Result<(ViDirHandle, Option<ViDirHandle>), FsError> {
    let mut dir = root;
    let mut first = None;
    for name in path {
        match vfs.open_dir(dir, name) {
            Ok(sub) => {
                first.get_or_insert(sub);
                dir = sub;
            }
            Err(error) => {
                release(vfs, first);
                return Err(match error {
                    ViError::PermissionDenied => FsError::Denied,
                    _ => FsError::NotFound,
                });
            }
        }
    }
    Ok((dir, first))
}

/// Close the first handle a walk derived, revoking every handle after it.
pub fn release(vfs: &mut VfsClient, first: Option<ViDirHandle>) {
    if let Some(dir) = first {
        let _ = vfs.close_dir(dir);
    }
}
