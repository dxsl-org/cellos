//! Symbolic links keep their target text and are never followed.

// The default-off host CoW experiment has no link mode.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{CellosFs, FsError, MemDisk, INODE_MODE_DIR, INODE_MODE_FILE, INODE_MODE_LINK};

#[test]
fn a_link_stores_its_target_and_survives_reopen() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_dir("/d").unwrap();
    fs.create_file("/d/f").unwrap();
    fs.write_file("/d/f", 0, b"data").unwrap();
    let free = fs.free_blocks();
    fs.create_symlink("/d/l", "f").unwrap();
    fs.create_symlink("/abs", "/d/f").unwrap();
    fs.create_symlink("/dangling", "../nowhere").unwrap();
    assert_eq!(fs.free_blocks(), free, "a link owns no blocks");
    fs.sync().unwrap();

    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen verifies the tree");
    assert_eq!(fs.read_link("/d/l").unwrap(), "f");
    assert_eq!(fs.read_link("/abs").unwrap(), "/d/f");
    assert_eq!(fs.read_link("/dangling").unwrap(), "../nowhere");
    let link = fs.lookup("/d/l").unwrap();
    assert!(link.is_link() && !link.is_file() && !link.is_dir());
    assert_eq!(link.size, 1);

    let mut entries = fs.list_entries("/d").unwrap();
    entries.sort();
    assert_eq!(
        entries,
        [
            ("f".into(), INODE_MODE_FILE, 4),
            ("l".into(), INODE_MODE_LINK, 1)
        ]
    );
    assert!(fs
        .list_entries("/")
        .unwrap()
        .contains(&("d".into(), INODE_MODE_DIR, 0)));
    // `list_dir` reports a link as a non-directory.
    assert!(fs
        .list_dir("/")
        .unwrap()
        .contains(&("abs".into(), false, 4)));
}

#[test]
fn a_link_is_never_followed() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_dir("/d").unwrap();
    fs.create_file("/d/f").unwrap();
    fs.create_symlink("/ld", "/d").unwrap();
    fs.create_symlink("/lf", "/d/f").unwrap();
    let mut buf = [0u8; 8];
    assert!(fs.read_file("/lf", 0, &mut buf).is_err());
    assert!(fs.write_file("/lf", 0, b"x").is_err());
    assert_eq!(fs.lookup("/ld/f").err(), Some(FsError::NotADirectory));
    assert_eq!(fs.list_dir("/ld").err(), Some(FsError::NotADirectory));
    assert_eq!(fs.read_link("/d/f").err(), Some(FsError::InvalidName));
    assert_eq!(fs.read_link("/d").err(), Some(FsError::InvalidName));
    assert_eq!(fs.read_link("/none").err(), Some(FsError::NotFound));
}

#[test]
fn links_unlink_rename_and_refuse_bad_targets() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_file("/f").unwrap();
    fs.create_symlink("/l", "f").unwrap();
    assert_eq!(
        fs.create_symlink("/l", "g").err(),
        Some(FsError::AlreadyExists)
    );
    assert_eq!(
        fs.create_symlink("/e", "").err(),
        Some(FsError::InvalidName)
    );
    assert_eq!(
        fs.create_symlink("/e", "a\0b").err(),
        Some(FsError::InvalidName)
    );
    let long = "x".repeat(cellos_fs::format::INODE_PAYLOAD_SIZE + 1);
    assert_eq!(
        fs.create_symlink("/e", &long).err(),
        Some(FsError::InvalidName)
    );
    let max = "y".repeat(cellos_fs::format::INODE_PAYLOAD_SIZE);
    fs.create_symlink("/max", &max).unwrap();
    assert!(fs.lookup("/e").is_err());

    // Rename keeps the kind; unlink removes the link, never the target.
    fs.create_dir("/d").unwrap();
    fs.rename("/l", "/d/l2").unwrap();
    fs.unlink("/max").unwrap();
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert_eq!(fs.read_link("/d/l2").unwrap(), "f");
    fs.unlink("/d/l2").unwrap();
    assert!(fs.lookup("/f").unwrap().is_file());
    assert_eq!(fs.lookup("/d/l2").err(), Some(FsError::NotFound));
    fs.rmdir("/d").unwrap();
    fs.sync().unwrap();
    CellosFs::open(fs.into_disk()).expect("reopen");
}
