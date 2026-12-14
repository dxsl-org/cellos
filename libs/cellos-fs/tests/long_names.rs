//! Names past one 56-byte slot (`INODE_FLAG_LONG_NAMES`): up to 255 bytes in
//! block directories with continuation slots.

// The default-off host CoW experiment keeps its own inline-only directories.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{
    BlockDevice, CellosFs, FsError, MemDisk, BLOCK_SIZE, INODE_FLAG_DIR_BLOCKS,
    INODE_FLAG_LONG_NAMES, NAME_MAX,
};

fn volume() -> CellosFs<MemDisk> {
    CellosFs::format(MemDisk::new(1024), 1024).expect("format")
}

const PACK: &str = "pack-b13701e5c9473596799b39756760169cb65adfbe.idx";

#[test]
fn a_git_pack_name_and_a_255_byte_name_round_trip() {
    let mut fs = volume();
    fs.create_dir("/pack").unwrap();
    fs.create_file("/pack/short").unwrap();
    fs.create_file(&format!("/pack/{PACK}")).unwrap();
    fs.write_file(&format!("/pack/{PACK}"), 0, b"idx").unwrap();
    let longest = "n".repeat(NAME_MAX);
    fs.create_dir(&format!("/pack/{longest}")).unwrap();
    fs.create_file(&format!("/pack/{longest}/inner")).unwrap();
    fs.sync().unwrap();

    let dir = fs.lookup("/pack").unwrap();
    assert_eq!(dir.flags, INODE_FLAG_DIR_BLOCKS | INODE_FLAG_LONG_NAMES);
    // short 1 + pack 2 + longest 1 + ceil(209 / 56) = 4 -> 3 + 5 slots.
    assert_eq!(dir.inline_size, 1 + 2 + 5);

    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    let mut names: Vec<String> = fs
        .list_dir("/pack")
        .unwrap()
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    names.sort();
    assert_eq!(
        names,
        [longest.clone(), PACK.to_string(), "short".to_string()]
    );
    let mut buf = [0u8; 3];
    assert_eq!(
        fs.read_file(&format!("/pack/{PACK}"), 0, &mut buf).unwrap(),
        3
    );
    assert_eq!(&buf, b"idx");
    assert!(fs.lookup(&format!("/pack/{longest}/inner")).is_ok());
    assert_eq!(
        fs.create_file(&format!("/pack/{}", "n".repeat(NAME_MAX + 1)))
            .err(),
        Some(FsError::InvalidName)
    );
    assert_eq!(
        fs.create_file(&format!("/pack/{PACK}")).err(),
        Some(FsError::AlreadyExists)
    );
}

#[test]
fn names_that_differ_only_after_46_bytes_stay_distinct() {
    let mut fs = volume();
    let stem = "x".repeat(46);
    for tail in ["a", "b", "ab"] {
        fs.create_file(&format!("/{stem}{tail}")).unwrap();
    }
    fs.create_file(&format!("/{stem}")).unwrap();
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(fs.list_dir("/").unwrap().len(), 4);
    fs.unlink(&format!("/{stem}b")).unwrap();
    assert!(fs.lookup(&format!("/{stem}a")).is_ok());
    assert!(fs.lookup(&format!("/{stem}ab")).is_ok());
    assert_eq!(
        fs.lookup(&format!("/{stem}b")).err(),
        Some(FsError::NotFound)
    );
}

#[test]
fn rename_to_and_from_a_long_name_sets_and_clears_the_flag() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    fs.create_file("/d/a").unwrap();
    fs.write_file("/d/a", 0, b"data").unwrap();
    fs.rename("/d/a", &format!("/d/{PACK}")).unwrap();
    fs.sync().unwrap();
    assert_ne!(fs.lookup("/d").unwrap().flags & INODE_FLAG_LONG_NAMES, 0);
    fs.rename(&format!("/d/{PACK}"), "/d/b").unwrap();
    fs.sync().unwrap();
    // Back to the older layout: an inline directory with one entry.
    let dir = fs.lookup("/d").unwrap();
    assert!(dir.is_inline());
    assert_eq!(dir.extent_count, 1);
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    let mut buf = [0u8; 4];
    assert_eq!(fs.read_file("/d/b", 0, &mut buf).unwrap(), 4);
}

#[test]
fn long_and_short_entries_cross_block_boundaries() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    for i in 0..120 {
        let name = if i % 3 == 0 {
            format!("{i:03}-{}", "L".repeat(100 + i))
        } else {
            format!("s{i}")
        };
        fs.create_file(&format!("/d/{name}")).unwrap();
        if i % 40 == 0 {
            fs.sync().unwrap();
        }
    }
    fs.sync().unwrap();
    let dir = fs.lookup("/d").unwrap();
    assert!(dir.size > 2 * BLOCK_SIZE as u64);
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(fs.list_dir("/d").unwrap().len(), 120);
    for i in (0..120).step_by(3) {
        fs.unlink(&format!("/d/{i:03}-{}", "L".repeat(100 + i)))
            .unwrap();
    }
    fs.sync().unwrap();
    let dir = fs.lookup("/d").unwrap();
    assert_eq!(dir.flags, INODE_FLAG_DIR_BLOCKS);
    assert_eq!(dir.inline_size, 80);
    let fs = CellosFs::open(fs.into_disk()).unwrap();
    drop(fs);
}

/// Locate the first directory block of `/d` and hand it to `damage`.
fn damaged(damage: impl Fn(&mut [u8; BLOCK_SIZE])) -> Result<(), FsError> {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    fs.create_file(&format!("/d/{PACK}")).unwrap();
    fs.sync().unwrap();
    let dir = fs.lookup("/d").unwrap();
    let block = u64::from_le_bytes(dir.payload[8..16].try_into().unwrap());
    let mut disk = fs.into_disk();
    let mut raw = [0u8; BLOCK_SIZE];
    disk.read_block(block, &mut raw).unwrap();
    damage(&mut raw);
    disk.write_block(block, &raw).unwrap();
    let mut fs = CellosFs::open(disk)?;
    fs.list_dir("/d").map(|_| ())
}

#[test]
fn damaged_continuation_slots_are_refused() {
    assert!(damaged(|_| {}).is_ok());
    // Nonzero padding after the name's last byte.
    assert_eq!(damaged(|b| b[56 + 10] = b'!'), Err(FsError::Corrupted));
    // A head that claims more continuation slots than the directory holds.
    assert_eq!(damaged(|b| b[9] = 200), Err(FsError::Corrupted));
    // A long head shrunk to a short one leaves an unparseable slot behind.
    assert_eq!(damaged(|b| b[9] = 40), Err(FsError::Corrupted));
}
