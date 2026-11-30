//! The Python exceptions file calls raise, and the file handle `open()` returns.

use monty_types::{
    normalize_virtual_path, ExcType, FileMode, MontyException, MontyFileHandle, MontyObject,
};

use crate::cwd_fs::FsError;
use crate::policy::{Policy, Refusal};

/// The handle `open()` returns: the normalized path, never a VFS handle, so
/// each later read or write is checked again.
pub fn handle(path: &str, mode: FileMode) -> MontyObject {
    MontyObject::file_handle(MontyFileHandle {
        path: normalize_virtual_path(path).into_owned(),
        mode,
        position: 0,
    })
}

pub fn error(kind: ExcType, path: &str, what: &str) -> MontyException {
    MontyException::new(kind, Some(format!("{what}: '{path}'")))
}

pub fn refusal(refusal: Refusal, policy: &Policy, path: &str) -> MontyException {
    match refusal {
        Refusal::Outside => error(
            ExcType::PermissionError,
            path,
            &format!(
                "Permission denied (outside the working directory {})",
                policy.cwd()
            ),
        ),
        Refusal::ReadOnlyRoot => error(
            ExcType::PermissionError,
            path,
            "Permission denied (the working directory is /, which is read-only; cd to a directory, or run python --write)",
        ),
        Refusal::TooDeep => error(ExcType::OSError, path, "Path too deep"),
    }
}

pub fn fs_error(error_kind: FsError, path: &str) -> MontyException {
    let (kind, what) = match error_kind {
        FsError::NotFound => (
            ExcType::FileNotFoundError,
            "[Errno 2] No such file or directory",
        ),
        FsError::IsDir => (ExcType::IsADirectoryError, "[Errno 21] Is a directory"),
        FsError::NotDir => (ExcType::NotADirectoryError, "[Errno 20] Not a directory"),
        FsError::Exists => (ExcType::FileExistsError, "[Errno 17] File exists"),
        FsError::Denied => (ExcType::PermissionError, "[Errno 13] Permission denied"),
        FsError::NoSpace => (ExcType::OSError, "[Errno 28] No space left on device"),
        FsError::TooLarge => (ExcType::MemoryError, "File too large to read"),
        FsError::WriteTooLarge => (
            ExcType::OSError,
            "[Errno 27] File too large (python writes files of up to about 4 KB)",
        ),
        FsError::Io => (ExcType::OSError, "[Errno 5] Input/output error"),
    };
    error(kind, path, what)
}
