//! Files past 26 extents keep their extent list in index blocks
//! (`INODE_FLAG_EXTENT_BLOCKS`): growth, cut, reopen, block accounting, and
//! refusal of malformed index headers and blocks at open.

// The default-off host CoW experiment keeps its own 26-extent mapping.
#![cfg(not(feature = "g2-cow-experiment"))]

use cellos_fs::{
    BlockDevice, CellosFs, Extent, FsError, InodeRecord, MemDisk, Superblock, BLOCK_SIZE,
    INODE_FLAG_EXTENT_BLOCKS,
};

const B: u64 = BLOCK_SIZE as u64;

fn block_of(n: u64) -> Vec<u8> {
    vec![(n % 251) as u8 ^ 0x3C; BLOCK_SIZE]
}

/// `/a` with `blocks` blocks, one extent each (`/b` interleaved between them).
fn fragmented(total: usize, blocks: u64) -> CellosFs<MemDisk> {
    let mut fs = CellosFs::format(MemDisk::new(total), total as u64).unwrap();
    fs.create_file("/a").unwrap();
    fs.create_file("/b").unwrap();
    for n in 0..blocks {
        fs.write_file("/a", n * B, &block_of(n)).unwrap();
        fs.write_file("/b", n * B, &[0xBB; BLOCK_SIZE]).unwrap();
    }
    fs
}

fn check_a(fs: &mut CellosFs<MemDisk>, blocks: u64) {
    assert_eq!(fs.lookup("/a").unwrap().size, blocks * B);
    let mut buf = vec![0; BLOCK_SIZE];
    for n in 0..blocks {
        assert_eq!(fs.read_file("/a", n * B, &mut buf).unwrap(), BLOCK_SIZE);
        assert_eq!(buf, block_of(n), "block {n}");
    }
}

fn is_indexed(inode: &InodeRecord) -> bool {
    inode.flags & INODE_FLAG_EXTENT_BLOCKS != 0
}

#[test]
fn growth_past_one_index_block_survives_reopen() {
    // 300 extents need two index blocks (256 extents each).
    let mut fs = fragmented(2048, 300);
    let a = fs.lookup("/a").unwrap();
    assert_eq!(a.extent_count, 300);
    assert!(is_indexed(&a));
    assert_eq!(&a.payload[16..], &[0u8; 412][..], "two index slots only");
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    check_a(&mut fs, 300);
    // Overwrite in place keeps the mapping (and the index blocks).
    let before = fs.lookup("/a").unwrap().payload;
    fs.write_file("/a", 7 * B, &block_of(7)).unwrap();
    assert_eq!(fs.lookup("/a").unwrap().payload, before);
}

#[test]
fn cut_returns_to_payload_and_every_block_comes_back() {
    let mut fs = CellosFs::format(MemDisk::new(2048), 2048).unwrap();
    fs.create_file("/a").unwrap();
    fs.create_file("/b").unwrap();
    fs.sync().unwrap();
    let baseline = fs.free_blocks();
    for n in 0..100 {
        fs.write_file("/a", n * B, &block_of(n)).unwrap();
        fs.write_file("/b", n * B, &[0xBB; BLOCK_SIZE]).unwrap();
        if n % 10 == 0 {
            fs.sync().unwrap();
        }
    }
    fs.sync().unwrap();
    assert!(is_indexed(&fs.lookup("/a").unwrap()));

    fs.set_len("/a", 40 * B).unwrap();
    fs.sync().unwrap();
    let a = fs.lookup("/a").unwrap();
    assert!(is_indexed(&a));
    assert_eq!(a.extent_count, 40);
    check_a(&mut fs, 40);

    fs.set_len("/a", 20 * B + 5).unwrap();
    fs.sync().unwrap();
    let a = fs.lookup("/a").unwrap();
    assert!(!is_indexed(&a), "21 extents fit the payload");
    assert_eq!(a.extent_count, 21);

    // Grow again through a whole-file replacement, then delete.
    let data: Vec<u8> = (0..60).flat_map(block_of).collect();
    fs.write_file("/b", 100 * B, &[0xBB; BLOCK_SIZE]).unwrap();
    fs.replace_file("/a", &data).unwrap();
    // Two syncs: `/b`'s replaced index block is released after the first
    // published, and the bitmap records that at the second (reopening in
    // between leaks it, like a cut; it is never reused).
    fs.sync().unwrap();
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    check_a(&mut fs, 60);
    fs.unlink("/a").unwrap();
    fs.unlink("/b").unwrap();
    fs.sync().unwrap();
    // Committed index blocks are released at the sync after the one that
    // stopped reaching them.
    fs.sync().unwrap();
    assert_eq!(fs.free_blocks(), baseline);
    let fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(fs.free_blocks(), baseline);
}

#[test]
fn many_syncs_while_indexed_do_not_leak() {
    let mut fs = fragmented(1024, 30);
    fs.sync().unwrap();
    fs.sync().unwrap();
    let free = fs.free_blocks();
    // Each change rewrites the index copy-on-write; nothing accumulates.
    for round in 0..20u64 {
        fs.set_len("/a", 29 * B).unwrap();
        fs.write_file("/a", 29 * B, &block_of(29 + round)).unwrap();
        fs.sync().unwrap();
    }
    fs.sync().unwrap();
    assert_eq!(fs.free_blocks(), free);
    let fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(fs.free_blocks(), free);
}

fn rewrite_inode(disk: &mut MemDisk, sb: &Superblock, inode: &mut InodeRecord) {
    let slot = ((inode.inode_num - 1) / 8) as usize;
    let index = ((inode.inode_num - 1) % 8) as usize;
    let mut bytes = [0; BLOCK_SIZE];
    disk.read_block(sb.inode_blocks[slot], &mut bytes).unwrap();
    inode.update_checksum();
    bytes[index * 512..(index + 1) * 512].copy_from_slice(&inode.to_bytes());
    disk.write_block(sb.inode_blocks[slot], &bytes).unwrap();
}

fn index_block(inode: &InodeRecord, slot: usize) -> u64 {
    u64::from_le_bytes(inode.payload[slot * 8..slot * 8 + 8].try_into().unwrap())
}

#[test]
fn malformed_index_is_refused_at_open_without_writes() {
    for case in 0..9 {
        let mut fs = fragmented(1024, 30);
        fs.sync().unwrap();
        let sb = *fs.superblock();
        let mut a = fs.lookup("/a").unwrap();
        let b = fs.lookup("/b").unwrap();
        let mut disk = fs.into_disk();
        let first = index_block(&a, 0);
        let mut index = [0u8; BLOCK_SIZE];
        disk.read_block(first, &mut index).unwrap();
        match case {
            // Header: a count the payload form holds, or past the index form.
            0 => a.extent_count = 26,
            1 => a.extent_count = (Extent::INDEXED_MAX + 1) as u32,
            // Header: slot points at the inode table, outside the volume, or
            // a nonzero byte after the last slot.
            2 => a.payload[..8].copy_from_slice(&sb.inode_blocks[0].to_le_bytes()),
            3 => a.payload[..8].copy_from_slice(&5000u64.to_le_bytes()),
            4 => a.payload[8] = 1,
            // Flag on a directory, or together with inline.
            5 => {
                let mut root = InodeRecord::from_bytes(&{
                    let mut t = [0u8; BLOCK_SIZE];
                    disk.read_block(sb.inode_blocks[0], &mut t).unwrap();
                    t[..512].try_into().unwrap()
                })
                .unwrap();
                root.flags |= INODE_FLAG_EXTENT_BLOCKS;
                rewrite_inode(&mut disk, &sb, &mut root);
            }
            6 => a.flags |= cellos_fs::INODE_FLAG_INLINE,
            // Index block: an extent overlapping `/b`'s data, or a nonzero tail.
            7 => {
                let e = Extent::from_bytes(index[16..32].try_into().unwrap());
                let b_first = Extent::from_bytes(b.payload[..16].try_into().unwrap());
                let aliased = Extent {
                    physical_block: b_first.physical_block,
                    ..e
                };
                index[16..32].copy_from_slice(&aliased.to_bytes());
                disk.write_block(first, &index).unwrap();
            }
            _ => {
                index[BLOCK_SIZE - 1] = 1;
                disk.write_block(first, &index).unwrap();
            }
        }
        if case != 5 {
            rewrite_inode(&mut disk, &sb, &mut a);
        }
        let writes = disk.write_count();
        assert_eq!(
            CellosFs::open(disk.clone()).err(),
            Some(FsError::Corrupted),
            "case {case}"
        );
        assert_eq!(disk.write_count(), writes, "case {case}");
    }
}

#[test]
fn index_block_shared_with_another_file_is_refused() {
    let mut fs = fragmented(2048, 30);
    fs.create_file("/c").unwrap();
    for n in 0..30 {
        fs.write_file("/c", n * B, &block_of(n)).unwrap();
        fs.write_file("/b", (30 + n) * B, &[0xBB; BLOCK_SIZE])
            .unwrap();
    }
    fs.sync().unwrap();
    let sb = *fs.superblock();
    let a = fs.lookup("/a").unwrap();
    let mut c = fs.lookup("/c").unwrap();
    assert!(is_indexed(&a) && is_indexed(&c));
    let mut disk = fs.into_disk();
    c.payload[..8].copy_from_slice(&index_block(&a, 0).to_le_bytes());
    rewrite_inode(&mut disk, &sb, &mut c);
    assert_eq!(CellosFs::open(disk).err(), Some(FsError::Corrupted));
}

#[test]
fn refusal_past_the_index_capacity_is_bounded() {
    assert_eq!(Extent::PER_INODE, 26);
    assert_eq!(Extent::PER_BLOCK, 256);
    assert_eq!(Extent::INDEX_BLOCKS_MAX, 53);
    assert_eq!(Extent::INDEXED_MAX, 13_568);
}
