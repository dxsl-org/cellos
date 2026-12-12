//! `Symlink`/`ReadLink` end to end through `dispatch::handle_request`.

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
    ..Caller::principal(CellId(84), 1)
};
const READER: Caller = Caller::principal(CellId(85), 1);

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
    for caller in [WRITER, READER] {
        let _ = vfs.dirs.on_contact(caller);
        vfs.dirs.mark_attested(caller);
    }
    vfs
}

fn call(vfs: &mut VfsManager, caller: Caller, request: &VfsRequest) -> Result<Vec<u8>, u8> {
    let mut buf = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(request, &mut buf).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &buf, Some(caller), &mut resp_buf) {
        VfsResponse::Ok => Ok(Vec::new()),
        VfsResponse::Data(data) => Ok(data.to_vec()),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

fn symlink(vfs: &mut VfsManager, caller: Caller, path: &str, target: &str) -> Result<(), u8> {
    call(vfs, caller, &VfsRequest::Symlink { path, target }).map(drop)
}

fn read_link(vfs: &mut VfsManager, caller: Caller, path: &str) -> Result<Vec<u8>, u8> {
    call(vfs, caller, &VfsRequest::ReadLink(path))
}

#[test]
fn a_link_is_stored_read_back_and_never_followed() {
    let mut vfs = manager();
    assert!(vfs.write("/srv/f", b"target bytes").is_ok());
    assert_eq!(symlink(&mut vfs, WRITER, "/srv/l", "f"), Ok(()));
    assert_eq!(read_link(&mut vfs, WRITER, "/srv/l"), Ok(b"f".to_vec()));
    // A reader may read the link text but not create one.
    assert_eq!(read_link(&mut vfs, READER, "/srv/l"), Ok(b"f".to_vec()));
    assert_eq!(
        symlink(&mut vfs, READER, "/srv/r", "f"),
        Err(VfsError::Denied as u8)
    );
    assert!(vfs.stat("/srv/r").unwrap().is_none());
    // The link is described, never followed: its size is the target text.
    assert_eq!(vfs.stat("/srv/l").unwrap(), Some((1, false)));
    assert!(vfs.read_to_vec("/srv/l").is_err());
    // An existing name, a path that is not a link, a missing path.
    assert_eq!(
        symlink(&mut vfs, WRITER, "/srv/l", "g"),
        Err(VfsError::Io as u8)
    );
    assert!(read_link(&mut vfs, WRITER, "/srv/f").is_err());
    assert!(read_link(&mut vfs, WRITER, "/srv/none").is_err());
    // Unlink takes the link, never its target.
    assert!(vfs.unlink("/srv/l").is_ok());
    assert!(vfs.stat("/srv/l").unwrap().is_none());
    assert_eq!(vfs.read_to_vec("/srv/f").unwrap(), b"target bytes");
}

#[test]
fn a_backend_without_links_says_unsupported() {
    let mut vfs = manager();
    assert_eq!(
        symlink(&mut vfs, WRITER, "/tmp/l", "x"),
        Err(VfsError::Unsupported as u8)
    );
    assert!(vfs.stat("/tmp/l").unwrap().is_none());
    assert!(vfs.write("/tmp/f", b"x").is_ok());
    assert_eq!(
        read_link(&mut vfs, WRITER, "/tmp/f"),
        Err(VfsError::Unsupported as u8)
    );
}
