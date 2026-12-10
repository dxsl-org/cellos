//! `StatFs` end to end through `dispatch::handle_request`.

use alloc::boxed::Box;
use alloc::vec::Vec;
use std::sync::{Arc, Mutex as HostMutex};

use abi::caller_identity::CALLER_FLAG_VFS_MUTATE;
use cellos_fs::disk::{BlockDevice, FsError};
use cellos_fs::format::BLOCK_SIZE;
use types::CellId;
use wire::ipc::{VfsRequest, VfsResponse, IPC_BUF_SIZE};
use wire::proto::vfs::VfsError;

use crate::caller::Caller;
use crate::manager::VfsManager;

const WRITER: Caller = Caller {
    flags: CALLER_FLAG_VFS_MUTATE,
    ..Caller::principal(CellId(81), 1)
};

#[derive(Clone)]
struct Disk(Arc<HostMutex<Vec<[u8; BLOCK_SIZE]>>>);

impl BlockDevice for Disk {
    fn total_blocks(&self) -> u64 {
        self.0.lock().unwrap().len() as u64
    }
    fn read_block(&mut self, block: u64, out: &mut [u8; BLOCK_SIZE]) -> Result<(), FsError> {
        out.copy_from_slice(&self.0.lock().unwrap()[block as usize]);
        Ok(())
    }
    fn write_block(&mut self, block: u64, data: &[u8; BLOCK_SIZE]) -> Result<(), FsError> {
        self.0.lock().unwrap()[block as usize] = *data;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), FsError> {
        Ok(())
    }
}

fn manager() -> VfsManager {
    let mut vfs = VfsManager::new();
    let disk = Disk(Arc::new(HostMutex::new(alloc::vec![[0; BLOCK_SIZE]; 256])));
    let srv = crate::backend_cellosfs::CellosFsBackend::formatted_for_test("/srv", disk, 256);
    let index = vfs.mounts.add_backend(Box::new(srv));
    vfs.mounts.mount("/srv", index);
    let _ = vfs.dirs.on_contact(WRITER);
    vfs.dirs.mark_attested(WRITER);
    vfs
}

/// `(block_size, total, free)` or the error byte.
fn statfs(vfs: &mut VfsManager, path: &str) -> Result<(u32, u64, u64), u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::StatFs(path), &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(WRITER), &mut resp_buf) {
        VfsResponse::FsStat {
            block_size,
            total_blocks,
            free_blocks,
        } => Ok((block_size, total_blocks, free_blocks)),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn cellosfs_reports_its_blocks_and_a_write_spends_them() {
    let mut vfs = manager();
    let (size, total, free) = statfs(&mut vfs, "/srv").expect("statfs /srv");
    assert_eq!((size, total), (BLOCK_SIZE as u32, 256));
    assert!(free > 0 && free < total, "free={free}");
    // Any path inside the mount answers for the whole volume.
    assert_eq!(
        statfs(&mut vfs, "/srv/none/deeper"),
        Ok((size, total, free))
    );

    assert!(vfs.write("/srv/f", &[7u8; 3 * BLOCK_SIZE]).is_ok());
    let (_, _, after) = statfs(&mut vfs, "/srv").expect("statfs after write");
    assert!(after + 3 <= free, "free {free} -> {after}");
}

#[test]
fn ramfs_counts_bytes_against_its_bound() {
    let mut vfs = manager();
    let (size, total, free) = statfs(&mut vfs, "/tmp").expect("statfs /tmp");
    assert_eq!(size, 1);
    assert!(free <= total);
    assert!(vfs.write("/tmp/x", &[1u8; 100]).is_ok());
    let (_, _, after) = statfs(&mut vfs, "/tmp").expect("statfs after write");
    assert!(after + 100 <= free, "free {free} -> {after}");
}

#[test]
fn a_sealed_cell_cannot_name_a_path_for_statfs() {
    let mut vfs = manager();
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::SealPaths, &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    assert!(matches!(
        crate::dispatch::handle_request(&mut vfs, &request, Some(WRITER), &mut resp_buf),
        VfsResponse::Ok
    ));
    assert_eq!(statfs(&mut vfs, "/srv"), Err(VfsError::Denied as u8));
}
