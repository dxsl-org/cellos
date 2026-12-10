//! Path `Rename` on `/data` (CellosFS, no namespace ledger): files and whole
//! directories move without replacing; `/srv` keeps moving files only.

use super::{call, manager, Disk, Reply, WRITER};
use alloc::boxed::Box;
use std::sync::{Arc, Mutex as HostMutex};

use cellos_fs::format::BLOCK_SIZE;
use wire::ipc::VfsRequest;
use wire::proto::vfs::VfsError;

use crate::manager::VfsManager;

fn with_data() -> VfsManager {
    let mut vfs = manager();
    let disk = Disk(Arc::new(HostMutex::new(alloc::vec![[0; BLOCK_SIZE]; 256])));
    let data = crate::backend_cellosfs::CellosFsBackend::formatted_for_test("/data", disk, 256);
    let index = vfs.mounts.add_backend(Box::new(data));
    vfs.mounts.mount("/data", index);
    vfs
}

fn ok(vfs: &mut VfsManager, req: VfsRequest<'_>) {
    assert_eq!(call(vfs, WRITER, &req), Reply::Ok, "{req:?}");
}

fn stat(vfs: &mut VfsManager, path: &str) -> Reply {
    call(vfs, WRITER, &VfsRequest::Stat(path))
}

fn rename(vfs: &mut VfsManager, old: &str, new: &str) -> Reply {
    call(vfs, WRITER, &VfsRequest::Rename { old, new })
}

#[test]
fn a_data_directory_moves_with_its_subtree_and_never_into_itself() {
    let mut vfs = with_data();
    ok(&mut vfs, VfsRequest::Mkdir("/data/a"));
    ok(&mut vfs, VfsRequest::Mkdir("/data/a/b"));
    let (path, content) = ("/data/a/b/f.txt", b"deep".as_slice());
    ok(&mut vfs, VfsRequest::Write { path, content });
    ok(&mut vfs, VfsRequest::Mkdir("/data/other"));

    assert_eq!(rename(&mut vfs, "/data/a", "/data/other/a2"), Reply::Ok);
    assert_eq!(stat(&mut vfs, "/data/a"), Reply::Err(VfsError::Io as u8));
    assert_eq!(
        stat(&mut vfs, "/data/other/a2/b"),
        Reply::Stat { is_dir: true }
    );
    assert_eq!(
        stat(&mut vfs, "/data/other/a2/b/f.txt"),
        Reply::Stat { is_dir: false }
    );

    // Into itself or below: refused, nothing moved.
    let refused = Reply::Err(VfsError::Io as u8);
    assert_eq!(rename(&mut vfs, "/data/other", "/data/other/x"), refused);
    assert_eq!(
        rename(&mut vfs, "/data/other", "/data/other/a2/b/x"),
        refused
    );
    // Onto an existing name: refused (no replace).
    assert_eq!(rename(&mut vfs, "/data/other/a2", "/data/other"), refused);
    // The mount root never moves.
    assert_eq!(
        rename(&mut vfs, "/data", "/data/x"),
        Reply::Err(VfsError::Denied as u8)
    );
    assert_eq!(
        stat(&mut vfs, "/data/other/a2/b/f.txt"),
        Reply::Stat { is_dir: false }
    );
    // Files rename too.
    assert_eq!(
        rename(&mut vfs, "/data/other/a2/b/f.txt", "/data/g.txt"),
        Reply::Ok
    );
    assert_eq!(stat(&mut vfs, "/data/g.txt"), Reply::Stat { is_dir: false });
}

#[test]
fn a_srv_directory_rename_stays_unsupported() {
    let mut vfs = with_data();
    ok(&mut vfs, VfsRequest::Mkdir("/srv/d"));
    assert_eq!(
        rename(&mut vfs, "/srv/d", "/srv/e"),
        Reply::Err(VfsError::Unsupported as u8)
    );
    assert_eq!(stat(&mut vfs, "/srv/d"), Reply::Stat { is_dir: true });
    // Across areas: refused before any backend.
    assert_eq!(
        rename(&mut vfs, "/data/x", "/srv/x"),
        Reply::Err(VfsError::Denied as u8)
    );
}
