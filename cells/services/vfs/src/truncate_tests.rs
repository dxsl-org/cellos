//! `Truncate` end to end through `dispatch::handle_request`.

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
    ..Caller::principal(CellId(82), 1)
};
const READER: Caller = Caller::principal(CellId(83), 1);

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

fn truncate(vfs: &mut VfsManager, caller: Caller, path: &str, len: u64) -> Result<(), u8> {
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(&VfsRequest::Truncate { path, len }, &mut request).expect("request fits");
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    match crate::dispatch::handle_request(vfs, &request, Some(caller), &mut resp_buf) {
        VfsResponse::Ok => Ok(()),
        VfsResponse::Err(code) => Err(code),
        other => panic!("unexpected reply {other:?}"),
    }
}

fn contents(vfs: &VfsManager, path: &str) -> Vec<u8> {
    vfs.read_to_vec(path).expect("readable")
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn cellosfs_cuts_keeps_the_prefix_and_frees_blocks() {
    let mut vfs = manager();
    let data = pattern(5 * BLOCK_SIZE + 100);
    assert!(vfs.write("/srv/f", &data).is_ok());
    let (_, _, free_before) = vfs.statfs("/srv").unwrap();

    // Block-boundary-crossing cut.
    assert_eq!(
        truncate(&mut vfs, WRITER, "/srv/f", 2 * BLOCK_SIZE as u64 + 7),
        Ok(())
    );
    assert_eq!(contents(&vfs, "/srv/f"), data[..2 * BLOCK_SIZE + 7]);
    let (_, _, free_after) = vfs.statfs("/srv").unwrap();
    assert!(
        free_after >= free_before + 3,
        "{free_before} -> {free_after}"
    );

    // Growing after a cut reads zeros, never the old tail.
    assert_eq!(
        truncate(&mut vfs, WRITER, "/srv/f", 3 * BLOCK_SIZE as u64),
        Ok(())
    );
    let grown = contents(&vfs, "/srv/f");
    assert_eq!(grown.len(), 3 * BLOCK_SIZE);
    assert_eq!(grown[..2 * BLOCK_SIZE + 7], data[..2 * BLOCK_SIZE + 7]);
    assert!(grown[2 * BLOCK_SIZE + 7..].iter().all(|b| *b == 0));

    // Down into the inline range, then to zero, then same size.
    assert_eq!(truncate(&mut vfs, WRITER, "/srv/f", 10), Ok(()));
    assert_eq!(contents(&vfs, "/srv/f"), data[..10]);
    assert_eq!(truncate(&mut vfs, WRITER, "/srv/f", 10), Ok(()));
    assert_eq!(truncate(&mut vfs, WRITER, "/srv/f", 0), Ok(()));
    assert!(contents(&vfs, "/srv/f").is_empty());
    let (_, _, free_empty) = vfs.statfs("/srv").unwrap();
    assert!(
        free_empty >= free_before + 5,
        "{free_before} -> {free_empty}"
    );
}

#[test]
fn inline_files_cut_and_grow_with_zeros() {
    let mut vfs = manager();
    assert!(vfs.write("/srv/s", b"hello world").is_ok());
    assert_eq!(truncate(&mut vfs, WRITER, "/srv/s", 5), Ok(()));
    assert_eq!(contents(&vfs, "/srv/s"), b"hello");
    assert_eq!(truncate(&mut vfs, WRITER, "/srv/s", 8), Ok(()));
    assert_eq!(contents(&vfs, "/srv/s"), b"hello\0\0\0");
    // Past the inline payload: becomes an extent file.
    assert_eq!(
        truncate(&mut vfs, WRITER, "/srv/s", 2 * BLOCK_SIZE as u64),
        Ok(())
    );
    let big = contents(&vfs, "/srv/s");
    assert_eq!(big.len(), 2 * BLOCK_SIZE);
    assert_eq!(&big[..5], b"hello");
    assert!(big[5..].iter().all(|b| *b == 0));
}

#[test]
fn ramfs_tmp_resizes() {
    let mut vfs = manager();
    assert!(vfs.write("/tmp/r", b"abcdef").is_ok());
    assert_eq!(truncate(&mut vfs, WRITER, "/tmp/r", 2), Ok(()));
    assert_eq!(contents(&vfs, "/tmp/r"), b"ab");
    assert_eq!(truncate(&mut vfs, WRITER, "/tmp/r", 4), Ok(()));
    assert_eq!(contents(&vfs, "/tmp/r"), b"ab\0\0");
}

#[test]
fn truncate_never_creates_and_refuses_directories() {
    let mut vfs = manager();
    assert_eq!(
        truncate(&mut vfs, WRITER, "/srv/none", 3),
        Err(VfsError::Io as u8)
    );
    assert!(vfs.stat("/srv/none").unwrap().is_none());
    assert!(vfs.mkdir("/srv/d").is_ok());
    assert_eq!(
        truncate(&mut vfs, WRITER, "/srv/d", 0),
        Err(VfsError::Io as u8)
    );
}

#[test]
fn truncate_needs_mutation_authority() {
    let mut vfs = manager();
    assert!(vfs.write("/srv/f", b"keep me").is_ok());
    assert_eq!(
        truncate(&mut vfs, READER, "/srv/f", 0),
        Err(VfsError::Denied as u8)
    );
    assert_eq!(contents(&vfs, "/srv/f"), b"keep me");
}

#[test]
fn growth_is_charged_and_a_cut_refunds() {
    let mut vfs = manager();
    assert_eq!(
        truncate(&mut vfs, WRITER, "/tmp/q", 0),
        Err(VfsError::Io as u8)
    );
    let mut request = [0u8; IPC_BUF_SIZE];
    wire::ipc::encode(
        &VfsRequest::Write {
            path: "/tmp/q",
            content: b"x",
        },
        &mut request,
    )
    .unwrap();
    let mut resp_buf = [0u8; IPC_BUF_SIZE];
    assert!(matches!(
        crate::dispatch::handle_request(&mut vfs, &request, Some(WRITER), &mut resp_buf),
        VfsResponse::Ok
    ));
    let base = vfs.quota.used(WRITER.cell);
    assert_eq!(truncate(&mut vfs, WRITER, "/tmp/q", 1001), Ok(()));
    assert_eq!(vfs.quota.used(WRITER.cell), base + 1000);
    assert_eq!(truncate(&mut vfs, WRITER, "/tmp/q", 1), Ok(()));
    assert_eq!(vfs.quota.used(WRITER.cell), base);
}
