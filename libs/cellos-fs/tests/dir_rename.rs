//! Renaming a directory moves its whole subtree (`CellosFs::rename`).

// The default-off host CoW experiment keeps its file-only rename.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{CellosFs, FsError, MemDisk};

fn read(fs: &mut CellosFs<MemDisk>, path: &str) -> Vec<u8> {
    let mut buf = vec![0u8; 64];
    let n = fs.read_file(path, 0, &mut buf).unwrap();
    buf.truncate(n);
    buf
}

#[test]
fn a_directory_moves_with_its_subtree_and_survives_reopen() {
    let mut fs = CellosFs::format(MemDisk::new(512), 512).unwrap();
    fs.create_dir("/a").unwrap();
    fs.create_dir("/a/b").unwrap();
    fs.create_file("/a/b/f").unwrap();
    fs.write_file("/a/b/f", 0, b"payload").unwrap();
    // Past the inline payload so the moved directory has its own blocks.
    for i in 0..12 {
        fs.create_file(&format!("/a/n{i}")).unwrap();
    }
    fs.create_dir("/dst").unwrap();
    fs.sync().unwrap();
    let free = fs.free_blocks();

    // Same parent, then across parents.
    fs.rename("/a", "/a2").unwrap();
    fs.rename("/a2", "/dst/moved").unwrap();
    fs.sync().unwrap();
    assert_eq!(fs.free_blocks(), free, "a rename allocates nothing");
    assert_eq!(fs.lookup("/a").err(), Some(FsError::NotFound));
    assert_eq!(fs.lookup("/a2").err(), Some(FsError::NotFound));

    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert!(fs.lookup("/dst/moved").unwrap().is_dir());
    assert!(fs.lookup("/dst/moved/b").unwrap().is_dir());
    assert_eq!(read(&mut fs, "/dst/moved/b/f"), b"payload");
    assert_eq!(fs.list_dir("/dst/moved").unwrap().len(), 13);
    assert!(fs
        .list_dir("/dst")
        .unwrap()
        .iter()
        .any(|(name, dir, _)| name == "moved" && *dir));
    // Emptied by moves, the directory can go.
    fs.rename("/dst/moved/b/f", "/f").unwrap();
    fs.rmdir("/dst/moved/b").unwrap();
    fs.sync().unwrap();
    assert_eq!(read(&mut fs, "/f"), b"payload");
}

#[test]
fn a_directory_never_moves_into_itself_or_onto_a_name() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_dir("/a").unwrap();
    fs.create_dir("/a/b").unwrap();
    fs.create_file("/x").unwrap();
    fs.sync().unwrap();
    assert_eq!(fs.rename("/a", "/a/c"), Err(FsError::InvalidName));
    assert_eq!(fs.rename("/a", "/a/b/c"), Err(FsError::InvalidName));
    assert_eq!(fs.rename("/a", "//a//b/"), Err(FsError::InvalidName));
    assert_eq!(fs.rename("/a", "/x"), Err(FsError::AlreadyExists));
    assert_eq!(fs.rename("/a/b", "/a"), Err(FsError::AlreadyExists));
    assert_eq!(fs.rename("/", "/r"), Err(FsError::InvalidName));
    // A sibling that only shares a prefix is not below it.
    fs.rename("/a", "/ab").unwrap();
    // Same name, any spelling: nothing changes.
    fs.rename("/ab", "//ab/").unwrap();
    fs.sync().unwrap();
    assert!(fs.lookup("/ab/b").unwrap().is_dir());
    let fs = CellosFs::open(fs.into_disk()).expect("reopen");
    drop(fs);
}
