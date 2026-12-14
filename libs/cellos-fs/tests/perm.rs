//! Permission bits: stored by `set_perm` in inode bytes 500..502, advisory,
//! 0 (none stored) on every inode written before them.

// The default-off host CoW experiment keeps no permission bits.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{CellosFs, FsError, InodeRecord, MemDisk, INODE_MODE_FILE, PERM_SET};

#[test]
fn set_perm_stores_the_low_nine_bits_and_survives_reopen() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_file("/f").unwrap();
    fs.create_dir("/d").unwrap();
    assert_eq!(fs.lookup("/f").unwrap().perm, 0, "no bits until chmod");

    let before = fs.lookup("/f").unwrap().generation;
    fs.set_now(9_000);
    fs.set_perm("/f", 0o7755).unwrap();
    let f = fs.lookup("/f").unwrap();
    assert_eq!(f.perm, PERM_SET | 0o755, "setuid/sticky bits are not kept");
    assert!(f.generation > before);
    assert_eq!(f.ctime, 9_000);
    fs.set_perm("/d", 0o700).unwrap();
    fs.write_file("/f", 0, b"x").unwrap();
    assert_eq!(
        fs.lookup("/f").unwrap().perm,
        PERM_SET | 0o755,
        "a write keeps them"
    );

    fs.create_symlink("/l", "f").unwrap();
    assert_eq!(fs.set_perm("/l", 0o777).err(), Some(FsError::InvalidName));
    assert_eq!(fs.set_perm("/none", 0o644).err(), Some(FsError::NotFound));
    fs.sync().unwrap();

    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert_eq!(fs.lookup("/f").unwrap().perm, PERM_SET | 0o755);
    assert_eq!(fs.lookup("/d").unwrap().perm, PERM_SET | 0o700);
    fs.rename("/f", "/d/g").unwrap();
    assert_eq!(
        fs.lookup("/d/g").unwrap().perm,
        PERM_SET | 0o755,
        "rename keeps them"
    );
}

#[test]
fn a_refused_set_perm_inside_atomically_leaves_nothing_staged() {
    let mut fs = CellosFs::format(MemDisk::new(256), 256).unwrap();
    fs.create_file("/f").unwrap();
    let result = fs.atomically(|fs| {
        fs.set_perm("/f", 0o600)?;
        fs.lookup("/missing").map(|_| ())
    });
    assert_eq!(result.err(), Some(FsError::NotFound));
    assert_eq!(fs.lookup("/f").unwrap().perm, 0);
}

#[test]
fn an_inode_written_before_the_field_reads_as_no_bits() {
    // Bytes 500..508 were zero before the field existed; the checksum covers them.
    let old = InodeRecord::new(5, INODE_MODE_FILE).to_bytes();
    assert_eq!(&old[500..502], &[0, 0]);
    let read = InodeRecord::from_bytes(&old).expect("old inode decodes");
    assert_eq!(read.perm, 0);
}
