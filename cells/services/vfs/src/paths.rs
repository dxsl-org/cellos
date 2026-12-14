//! Operations still addressed by an absolute path.
//!
//! Write and delete live here rather than in either dispatch module because both
//! addressing models reach them: a `Write { path }` and a `WriteAt { dir, name }`
//! that resolved to the same path must charge the same cell the same bytes. Two
//! copies of a net-delta calculation are two chances to get that wrong.

use wire::proto::vfs::VfsError;

use crate::caller::Caller;
use crate::manager::VfsManager;

/// Whether a mutation of `mutated` may have reached the handle path `held`.
///
/// ASCII case is ignored because FAT resolves names that way (fatfs is built
/// without its `unicode` feature), so `/mnt/sd/A.TXT` and `/mnt/sd/a.txt` are
/// one file. On a case-sensitive backend this can only add a mark, never miss
/// one.
pub(crate) fn may_alias(held: &str, mutated: &str) -> bool {
    held.eq_ignore_ascii_case(mutated)
}

/// [`may_alias`] for `held` at or below the removed tree `root`.
pub(crate) fn may_alias_within(held: &str, root: &str) -> bool {
    if root == "/" {
        return held.starts_with('/');
    }
    let held = held.as_bytes();
    held.get(..root.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(root.as_bytes()))
        && matches!(held.get(root.len()), None | Some(b'/'))
}

/// The directory containing `path`; `None` for `/` and relative paths.
pub(crate) fn parent_of(path: &str) -> Option<&str> {
    let slash = path.rfind('/')?;
    match slash {
        0 if path.len() > 1 => Some("/"),
        0 => None,
        _ => Some(&path[..slash]),
    }
}

/// Authorize, charge and perform a write to an absolute path.
///
/// Shared by the path-string and handle-addressed write operations so the quota
/// accounting cannot drift between them: two copies of a net-delta calculation
/// is two chances to charge the wrong cell.
///
/// Overwriting charges the delta, not the full new size — otherwise repeated
/// overwrites inflate usage. The delta is only a delta for the cell that was
/// charged for the old contents: if another cell wrote them, this caller gets
/// nothing back and must afford the whole new size.
pub(crate) fn write_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
    content: &[u8],
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path) || !vfs.access.can_write(caller, path) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _lease = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(l) = vfs.ledger.acquire_transient(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(l)
    } else {
        None
    };
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    // Absent (or unreadable) is 0: quota never refunds bytes it cannot see.
    let old_size = vfs.file_size(path).unwrap_or(0);
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    let new_size = content.len() as u64;
    // An empty file still costs the entry charge, so creating files is never free.
    if !vfs.quota.can_replace(caller.cell, path, old_size, new_size) {
        return wire::ipc::VfsResponse::Err(VfsError::Quota as u8);
    }
    if vfs.write(path, content).is_ok() {
        // Release the old contents to whoever was charged for them, then charge
        // the new contents to this caller.
        vfs.quota
            .commit_replace(caller.cell, path, old_size, new_size);
        wire::ipc::VfsResponse::Ok
    } else {
        wire::ipc::VfsResponse::Err(VfsError::Io as u8)
    }
}

/// Authorize, charge and perform a resize of an existing file. Accounted like
/// a whole-file replacement by `len` bytes ([`write_file`]): the cell charged
/// for the old contents gets them back, the caller pays the new length.
pub(crate) fn truncate_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
    len: u64,
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path) || !vfs.access.can_write(caller, path) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _lease = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(l) = vfs.ledger.acquire_transient(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(l)
    } else {
        None
    };
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    // Only an existing regular file is resized; truncate never creates.
    let old_size = match vfs.stat(path) {
        Ok(Some((size, false))) => size,
        _ => return wire::ipc::VfsResponse::Err(VfsError::Io as u8),
    };
    if !vfs.quota.can_replace(caller.cell, path, old_size, len) {
        return wire::ipc::VfsResponse::Err(VfsError::Quota as u8);
    }
    match vfs.truncate(path, len) {
        Ok(()) => {
            vfs.quota.commit_replace(caller.cell, path, old_size, len);
            wire::ipc::VfsResponse::Ok
        }
        Err(error) => wire::ipc::VfsResponse::Err(error.wire()),
    }
}

/// Authorize, charge and create a symbolic link. Charged like a new file of
/// `target.len()` bytes; `unlink_file` refunds it through the link's stat size.
/// Never replaces: an existing name is `Io`.
pub(crate) fn symlink_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
    target: &str,
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path) || !vfs.access.can_write(caller, path) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _lease = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(l) = vfs.ledger.acquire_transient(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(l)
    } else {
        None
    };
    if !vfs.healthy(path) || !matches!(vfs.stat(path), Ok(None)) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    let size = target.len() as u64;
    if !vfs.quota.can_replace(caller.cell, path, 0, size) {
        return wire::ipc::VfsResponse::Err(VfsError::Quota as u8);
    }
    match vfs.symlink(path, target) {
        Ok(()) => {
            vfs.quota.commit_replace(caller.cell, path, 0, size);
            wire::ipc::VfsResponse::Ok
        }
        Err(error) => wire::ipc::VfsResponse::Err(error.wire()),
    }
}

/// Authorize and set the modification time of an existing entry. Changes no
/// bytes, so nothing is charged; the same write authority as a content change
/// is needed, since a time is what `make`-style tools trust.
pub(crate) fn set_times_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
    mtime_ns: u64,
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path) || !vfs.access.can_write(caller, path) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _lease = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(l) = vfs.ledger.acquire_transient(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(l)
    } else {
        None
    };
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    match vfs.set_times(path, mtime_ns) {
        Ok(()) => wire::ipc::VfsResponse::Ok,
        Err(error) => wire::ipc::VfsResponse::Err(error.wire()),
    }
}

/// Authorize and store the permission bits of an existing entry (`chmod`).
/// Advisory metadata the VFS never consults, so the bar is the one for
/// `SetTimes`: a caller that may write the path may label it. No bytes change,
/// nothing is charged.
pub(crate) fn set_mode_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
    mode: u16,
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path) || !vfs.access.can_write(caller, path) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _lease = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(l) = vfs.ledger.acquire_transient(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(l)
    } else {
        None
    };
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    match vfs.set_mode(path, mode) {
        Ok(()) => wire::ipc::VfsResponse::Ok,
        Err(error) => wire::ipc::VfsResponse::Err(error.wire()),
    }
}

/// Authorize and perform a delete of an absolute path, refunding its bytes.
///
/// Authorizes BEFORE `file_size`: an unauthorized caller must learn nothing, not
/// even whether the file exists or how large it is. Credit goes to the cell that
/// was charged, never the cell that asked — otherwise deleting another cell's
/// file mints quota for the deleter and leaves the writer charged for bytes that
/// are gone.
pub(crate) fn unlink_file<'a>(
    vfs: &mut VfsManager,
    caller: Caller,
    path: &str,
) -> wire::ipc::VfsResponse<'a> {
    if crate::access::is_guest_disk_path(path)
        || !vfs.access.can_write(caller, path)
        || path == "/"
        || vfs.is_mount_point(path)
        || vfs.is_mount_ancestor(path)
    {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    let _res = if path == "/srv" || path.starts_with("/srv/") {
        let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        let Ok(r) = vfs.ledger.reserve_one(&k) else {
            return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
        };
        Some(r)
    } else {
        None
    };
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    let file_size = vfs.file_size(path).unwrap_or(0);
    if !vfs.healthy(path) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }
    if vfs.unlink(path).is_ok() {
        vfs.quota.release_path(path, file_size);
        wire::ipc::VfsResponse::Ok
    } else {
        wire::ipc::VfsResponse::Err(VfsError::Io as u8)
    }
}
