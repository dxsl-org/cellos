//! `StatEx`/`SetTimes` and `SetMode`/`GetMode` end to end through
//! `dispatch::handle_request`.

use alloc::boxed::Box;
use alloc::vec::Vec;
use std::sync::{Arc, Mutex as HostMutex};

use abi::caller_identity::CALLER_FLAG_VFS_MUTATE;
use cellos_fs::disk::{BlockDevice, FsError};
use cellos_fs::format::BLOCK_SIZE;
use types::CellId;
use wire::ipc::vfs_stat_kind::{DIR, FILE, SYMLINK};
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

fn stat_ex(vfs: &mut VfsManager, caller: Caller, path: &str) -> Result<(u64, u8, u64), u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::StatEx(path), &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(caller), &mut resp_buf) {
        VfsResponse::StatEx {
            size,
            kind,
            mtime_ns,
        } => Ok((size, kind, mtime_ns)),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

fn set_times(vfs: &mut VfsManager, caller: Caller, path: &str, mtime_ns: u64) -> Result<(), u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::SetTimes { path, mtime_ns }, &mut request)
        .expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(caller), &mut resp_buf) {
        VfsResponse::Ok => Ok(()),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn cellosfs_reports_kind_and_the_write_time() {
    let mut vfs = manager();
    crate::clock::set_host_now(1_700_000_000_000_000_000);
    assert!(vfs.write("/srv/f", b"hello").is_ok());
    assert!(vfs.mkdir("/srv/d").is_ok());
    assert!(vfs.symlink("/srv/l", "f").is_ok());
    assert_eq!(
        stat_ex(&mut vfs, READER, "/srv/f"),
        Ok((5, FILE, 1_700_000_000_000_000_000))
    );
    assert_eq!(stat_ex(&mut vfs, READER, "/srv/d").map(|s| s.1), Ok(DIR));
    assert_eq!(
        stat_ex(&mut vfs, READER, "/srv/l").map(|s| s.1),
        Ok(SYMLINK)
    );
    // A later write moves the time forward.
    crate::clock::set_host_now(1_700_000_100_000_000_000);
    assert!(vfs.append("/srv/f", b"!").is_ok());
    assert_eq!(
        stat_ex(&mut vfs, READER, "/srv/f"),
        Ok((6, FILE, 1_700_000_100_000_000_000))
    );
    assert_eq!(
        stat_ex(&mut vfs, READER, "/srv/none"),
        Err(VfsError::Io as u8)
    );
    // Mount-table directories exist without a time.
    assert_eq!(stat_ex(&mut vfs, READER, "/"), Ok((0, DIR, 0)));
}

#[test]
fn set_times_overrides_and_needs_mutation_authority() {
    let mut vfs = manager();
    crate::clock::set_host_now(9_000_000_000);
    assert!(vfs.write("/srv/f", b"x").is_ok());
    assert_eq!(
        set_times(&mut vfs, READER, "/srv/f", 1),
        Err(VfsError::Denied as u8)
    );
    assert_eq!(
        stat_ex(&mut vfs, READER, "/srv/f"),
        Ok((1, FILE, 9_000_000_000))
    );
    assert_eq!(set_times(&mut vfs, WRITER, "/srv/f", 1_234), Ok(()));
    assert_eq!(stat_ex(&mut vfs, READER, "/srv/f"), Ok((1, FILE, 1_234)));
    // Never creates.
    assert_eq!(
        set_times(&mut vfs, WRITER, "/srv/none", 1),
        Err(VfsError::Io as u8)
    );
    assert!(vfs.stat("/srv/none").unwrap().is_none());
    // RamFS `/tmp` keeps times too.
    assert!(vfs.write("/tmp/t", b"y").is_ok());
    assert_eq!(set_times(&mut vfs, WRITER, "/tmp/t", 55), Ok(()));
    assert_eq!(stat_ex(&mut vfs, READER, "/tmp/t"), Ok((1, FILE, 55)));
}

fn set_mode(vfs: &mut VfsManager, caller: Caller, path: &str, mode: u16) -> Result<(), u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::SetMode { path, mode }, &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(caller), &mut resp_buf) {
        VfsResponse::Ok => Ok(()),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

fn get_mode(vfs: &mut VfsManager, caller: Caller, path: &str) -> Result<Option<u16>, u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::GetMode(path), &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(caller), &mut resp_buf) {
        VfsResponse::Mode(mode) => Ok(mode),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn set_mode_stores_advisory_bits_and_needs_mutation_authority() {
    let mut vfs = manager();
    assert!(vfs.write("/srv/f", b"x").is_ok());
    assert!(vfs.symlink("/srv/l", "f").is_ok());
    assert_eq!(get_mode(&mut vfs, READER, "/srv/f"), Ok(None));
    assert_eq!(
        set_mode(&mut vfs, READER, "/srv/f", 0o755),
        Err(VfsError::Denied as u8)
    );
    assert_eq!(get_mode(&mut vfs, READER, "/srv/f"), Ok(None));
    assert_eq!(set_mode(&mut vfs, WRITER, "/srv/f", 0o755), Ok(()));
    assert_eq!(get_mode(&mut vfs, READER, "/srv/f"), Ok(Some(0o755)));
    // Advisory: a 000 file is still readable and writable by the capability holder.
    assert_eq!(set_mode(&mut vfs, WRITER, "/srv/f", 0), Ok(()));
    assert_eq!(get_mode(&mut vfs, READER, "/srv/f"), Ok(Some(0)));
    assert!(vfs.append("/srv/f", b"y").is_ok());
    assert_eq!(stat_ex(&mut vfs, READER, "/srv/f").map(|s| s.0), Ok(2));
    // A link keeps none; never creates.
    assert!(set_mode(&mut vfs, WRITER, "/srv/l", 0o600).is_err());
    assert!(set_mode(&mut vfs, WRITER, "/srv/none", 0o600).is_err());
    assert!(vfs.stat("/srv/none").unwrap().is_none());
    assert!(get_mode(&mut vfs, READER, "/srv/none").is_err());
    // RamFS `/tmp`; mount-table directories have none.
    assert!(vfs.write("/tmp/m", b"z").is_ok());
    assert_eq!(set_mode(&mut vfs, WRITER, "/tmp/m", 0o640), Ok(()));
    assert_eq!(get_mode(&mut vfs, READER, "/tmp/m"), Ok(Some(0o640)));
    assert_eq!(get_mode(&mut vfs, READER, "/"), Ok(None));
}
