//! Modification times: stamped from the host-supplied clock on every staged
//! change, overridable by `set_mtime`, persisted in the existing inode field.

// The default-off host CoW experiment keeps no times.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{CellosFs, FsError, MemDisk};

#[test]
fn writes_and_entry_changes_stamp_the_clock_and_survive_reopen() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    // No clock: nothing is stamped.
    fs.create_file("/f").unwrap();
    assert_eq!(fs.lookup("/f").unwrap().mtime, 0);

    fs.set_now(1_000);
    fs.create_dir("/d").unwrap();
    assert_eq!(fs.lookup("/d").unwrap().mtime, 1_000);
    assert_eq!(
        fs.lookup("/").unwrap().mtime,
        1_000,
        "parent gained an entry"
    );

    fs.set_now(2_000);
    fs.write_file("/f", 0, b"hello").unwrap();
    assert_eq!(fs.lookup("/f").unwrap().mtime, 2_000);
    fs.set_now(3_000);
    fs.set_len("/f", 2).unwrap();
    assert_eq!(fs.lookup("/f").unwrap().mtime, 3_000);

    // A rename changes the directories, not the moved file's content time.
    fs.set_now(4_000);
    fs.rename("/f", "/d/f").unwrap();
    assert_eq!(fs.lookup("/d/f").unwrap().mtime, 3_000);
    assert_eq!(fs.lookup("/d").unwrap().mtime, 4_000);

    // `set_mtime` wins over the clock and changes the generation.
    let before = fs.lookup("/d/f").unwrap().generation;
    fs.set_mtime("/d/f", 77).unwrap();
    let after = fs.lookup("/d/f").unwrap();
    assert_eq!(after.mtime, 77);
    assert_eq!(after.ctime, 4_000);
    assert!(after.generation > before);
    assert_eq!(fs.set_mtime("/none", 1).err(), Some(FsError::NotFound));
    fs.sync().unwrap();

    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert_eq!(fs.lookup("/d/f").unwrap().mtime, 77);
    assert_eq!(fs.lookup("/d").unwrap().mtime, 4_000);
}

#[test]
fn a_refused_set_mtime_inside_atomically_leaves_nothing_staged() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_file("/f").unwrap();
    fs.set_mtime("/f", 5).unwrap();
    let result = fs.atomically(|fs| {
        fs.set_mtime("/f", 9)?;
        fs.lookup("/missing").map(|_| ())
    });
    assert_eq!(result.err(), Some(FsError::NotFound));
    assert_eq!(fs.lookup("/f").unwrap().mtime, 5);
}
