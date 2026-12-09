//! Directories past the inline payload (`INODE_FLAG_DIR_BLOCKS`).

// The default-off host CoW experiment keeps its own inline-only directories.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{BlockDevice, CellosFs, FsError, MemDisk, Superblock, BLOCK_SIZE};

fn volume() -> CellosFs<MemDisk> {
    CellosFs::format(MemDisk::new(1024), 1024).expect("format")
}

#[test]
fn a_directory_grows_past_seven_entries_and_survives_reopen() {
    let mut fs = volume();
    fs.create_dir("/data").unwrap();
    for i in 0..200 {
        fs.create_file(&format!("/data/file-{i:03}")).unwrap();
        if i % 50 == 0 {
            fs.sync().unwrap();
        }
    }
    fs.create_dir("/data/sub").unwrap();
    fs.create_file("/data/sub/x").unwrap();
    fs.write_file("/data/sub/x", 0, b"deep").unwrap();
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    let listing = fs.list_dir("/data").unwrap();
    assert_eq!(listing.len(), 201);
    assert!(listing.iter().any(|(name, dir, _)| name == "sub" && *dir));
    let mut buf = [0u8; 4];
    assert_eq!(fs.read_file("/data/sub/x", 0, &mut buf).unwrap(), 4);
    assert_eq!(&buf, b"deep");
    assert_eq!(
        fs.create_file("/data/file-007").err(),
        Some(FsError::AlreadyExists)
    );
}

/// Fill `/d` past the inline payload, rename and unlink inside it, remove it.
fn churn(fs: &mut CellosFs<MemDisk>) {
    fs.create_dir("/d").unwrap();
    for i in 0..150 {
        fs.create_file(&format!("/d/{i}")).unwrap();
        fs.sync().unwrap();
    }
    fs.rename("/d/3", "/d/renamed").unwrap();
    fs.rename("/d/4", "/moved").unwrap();
    fs.sync().unwrap();
    assert_eq!(fs.lookup("/d/3").err(), Some(FsError::NotFound));
    assert!(fs.lookup("/d/renamed").unwrap().is_file());
    assert!(fs.lookup("/moved").unwrap().is_file());
    assert_eq!(fs.rmdir("/d").err(), Some(FsError::AlreadyExists));
    for i in (0..150).filter(|i| ![3, 4].contains(i)) {
        fs.unlink(&format!("/d/{i}")).unwrap();
        fs.sync().unwrap();
    }
    fs.unlink("/d/renamed").unwrap();
    fs.unlink("/moved").unwrap();
    fs.rmdir("/d").unwrap();
    fs.sync().unwrap();
    // Released committed blocks reach the bitmap at the following sync.
    fs.sync().unwrap();
}

/// The first round also grows the inode table (tombstones keep their slots),
/// so the second round must end exactly where the first did.
#[test]
fn rename_and_unlink_in_a_block_directory_return_every_block() {
    let mut fs = volume();
    churn(&mut fs);
    let settled = fs.free_blocks();
    churn(&mut fs);
    assert_eq!(fs.free_blocks(), settled);
    let fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert_eq!(fs.free_blocks(), settled);
}

#[test]
fn a_shrunk_directory_returns_to_inline() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    for i in 0..80 {
        fs.create_file(&format!("/d/{i}")).unwrap();
    }
    fs.sync().unwrap();
    assert!(fs.lookup("/d").unwrap().size >= BLOCK_SIZE as u64);
    for i in 3..80 {
        fs.unlink(&format!("/d/{i}")).unwrap();
    }
    fs.sync().unwrap();
    let dir = fs.lookup("/d").unwrap();
    assert!(dir.is_inline());
    assert_eq!(dir.extent_count, 3);
    assert_eq!(fs.list_dir("/d").unwrap().len(), 3);
}

#[test]
fn a_refused_request_leaves_a_block_directory_and_its_blocks_untouched() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    for i in 0..100 {
        fs.create_file(&format!("/d/{i}")).unwrap();
    }
    fs.sync().unwrap();
    let free = fs.free_blocks();
    let refused = fs.atomically(|fs| {
        fs.create_file("/d/new")?;
        fs.unlink("/d/7")?;
        fs.create_file("/d/0").map(|_| ())
    });
    assert_eq!(refused, Err(FsError::AlreadyExists));
    assert_eq!(fs.free_blocks(), free);
    assert_eq!(fs.lookup("/d/new").err(), Some(FsError::NotFound));
    assert!(fs.lookup("/d/7").is_ok());
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).expect("reopen");
    assert_eq!(fs.list_dir("/d").unwrap().len(), 100);
}

#[test]
fn the_committed_directory_survives_unsynced_changes() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    for i in 0..90 {
        fs.create_file(&format!("/d/{i}")).unwrap();
    }
    fs.sync().unwrap();
    let committed = fs.into_disk();
    let mut fs = CellosFs::open(committed.clone()).unwrap();
    // Many rewrites without a sync: the committed blocks must not be reused.
    for i in 90..140 {
        fs.create_file(&format!("/d/{i}")).unwrap();
        fs.write_file(&format!("/d/{i}"), 0, &[0xEE; 2 * BLOCK_SIZE])
            .unwrap();
    }
    drop(fs);
    let mut before = CellosFs::open(committed).expect("committed state still opens");
    assert_eq!(before.list_dir("/d").unwrap().len(), 90);
}

#[test]
fn the_directory_cap_is_the_inode_table() {
    let mut fs = CellosFs::format(MemDisk::new(2048), 2048).expect("format");
    for i in 0..2047 {
        fs.create_file(&format!("/{i}")).unwrap();
        if i % 500 == 0 {
            fs.sync().unwrap();
        }
    }
    assert_eq!(fs.create_file("/one-more").err(), Some(FsError::NoSpace));
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(fs.list_dir("/").unwrap().len(), 2047);
    // Numbers in the extended table slots are reused after an unlink.
    fs.unlink("/2000").unwrap();
    fs.create_file("/again").unwrap();
    assert_eq!(fs.lookup("/again").unwrap().inode_num, 2002);
}

#[test]
fn extended_table_slots_persist_in_formerly_reserved_superblock_bytes() {
    let mut fs = volume();
    fs.create_dir("/d").unwrap();
    for i in 0..300 {
        fs.create_file(&format!("/d/{i}")).unwrap();
    }
    fs.write_file("/d/299", 0, b"slot 37").unwrap();
    fs.sync().unwrap();
    let sb = *fs.superblock();
    assert_eq!(sb.next_inode_num, 303);
    // Inode 302 lives in slot 37, past the original 32.
    assert_ne!(sb.inode_blocks[37], 0);
    assert!(sb.inode_blocks[38..].iter().all(|&b| b == 0));
    let mut raw = [0u8; BLOCK_SIZE];
    let mut disk = fs.into_disk();
    let active = if Superblock::from_bytes(&{
        disk.read_block(0, &mut raw).unwrap();
        raw
    })
    .is_some_and(|a| a.sequence == sb.sequence)
    {
        0
    } else {
        1
    };
    disk.read_block(active, &mut raw).unwrap();
    assert_eq!(
        u64::from_le_bytes(raw[88 + 37 * 8..88 + 38 * 8].try_into().unwrap()),
        sb.inode_blocks[37]
    );
    let mut fs = CellosFs::open(disk).unwrap();
    let mut buf = [0u8; 7];
    assert_eq!(fs.read_file("/d/299", 0, &mut buf).unwrap(), 7);
    assert_eq!(&buf, b"slot 37");
}

#[test]
fn an_extended_slot_past_the_high_water_mark_is_refused() {
    let mut fs = volume();
    fs.create_file("/a").unwrap();
    fs.sync().unwrap();
    let mut sb = *fs.superblock();
    let mut disk = fs.into_disk();
    // A table block for numbers 257..264 while only 1..2 exist: invisible to a
    // 32-slot engine and to the reachability scan, so it is a forged layout.
    sb.inode_blocks[32] = sb.total_blocks - 1;
    sb.sequence += 1;
    sb.update_checksum();
    disk.write_block(0, &sb.to_bytes()).unwrap();
    disk.write_block(1, &sb.to_bytes()).unwrap();
    assert_eq!(CellosFs::open(disk).err(), Some(FsError::Corrupted));
}
