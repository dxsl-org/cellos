//! CellosFS On-Disk Binary Format Specifications.
//!
//! All on-disk integers are Little-Endian.
//! Standard block size is 4096 bytes (8 x 512-byte sectors).

use crate::crc32::crc32c;

/// Standard block size: 4 KiB.
pub const BLOCK_SIZE: usize = 4096;

/// Magic identifier: b"CELL_OSF" (0x46534F5F4C4C4543 in LE).
pub const MAGIC: [u8; 8] = *b"CELL_OSF";

/// Format Version 1.
pub const FORMAT_VERSION: u32 = 1;

/// Block index for Superblock A.
pub const SUPERBLOCK_A_BLOCK: u64 = 0;

/// Block index for Superblock B.
pub const SUPERBLOCK_B_BLOCK: u64 = 1;

/// First allocatable data/metadata block.
pub const FIRST_USABLE_BLOCK: u64 = 2;

/// Inode size: 512 bytes (8 inodes packed per 4 KiB block).
pub const INODE_SIZE: usize = 512;
pub const INODES_PER_BLOCK: usize = BLOCK_SIZE / INODE_SIZE;

/// Maximum payload size inside an Inode (for inline file data or extents).
pub const INODE_PAYLOAD_SIZE: usize = 428;

/// Inode Modes.
pub const INODE_MODE_UNUSED: u16 = 0;
pub const INODE_MODE_FILE: u16 = 1;
pub const INODE_MODE_DIR: u16 = 2;
/// Symbolic link: the target path is the inline payload (`size` =
/// `inline_size` bytes, 1..=`INODE_PAYLOAD_SIZE`, no extents). Never followed
/// by the engine. Engines before this mode refuse such a volume as `Corrupted`.
pub const INODE_MODE_LINK: u16 = 3;
/// [`InodeRecord::perm`] flag: the low 9 bits were stored by `chmod`.
pub const PERM_SET: u16 = 1 << 15;
/// The permission bits [`InodeRecord::perm`] keeps.
pub const PERM_BITS: u16 = 0o777;
// A directory entry's `file_type` equals its inode's mode (1, 2 or 3).

/// Inode Flags.
pub const INODE_FLAG_INLINE: u16 = 1 << 0;
/// Directory whose entries live in whole blocks mapped by extents (instead of
/// inline in the payload): `inline_size` is the entry count, `size` the mapped
/// bytes. Engines without this flag refuse such a volume as `Corrupted`.
pub const INODE_FLAG_DIR_BLOCKS: u16 = 1 << 1;
/// Regular file whose extent list lives in index blocks instead of the
/// payload: the payload holds the index block numbers (u64 LE, then zeros),
/// `extent_count` the extents, each index block `Extent::PER_BLOCK` of them
/// (tail zero). Used only past `Extent::PER_INODE` extents. Engines without
/// this flag refuse such a file as `Corrupted` (`extent_count` exceeds 26).
pub const INODE_FLAG_EXTENT_BLOCKS: u16 = 1 << 2;
/// Block directory (always with `INODE_FLAG_DIR_BLOCKS`) that holds at least
/// one name longer than [`MAX_NAME_LEN`]: `inline_size` counts 56-byte slots,
/// not entries. A long entry is its head slot (`name_len` > 46, first 46 name
/// bytes) followed by `ceil((name_len - 46) / 56)` continuation slots of raw
/// name bytes, zero-padded; slots run on across blocks (each block holds
/// [`DirEntryRecord::PER_BLOCK`], tail zero). Set only while a long name is
/// present, so a volume without one keeps the older layout. Engines without
/// this flag refuse such a directory as `Corrupted`.
pub const INODE_FLAG_LONG_NAMES: u16 = 1 << 3;

/// Name bytes in one 56-byte directory slot; longer names need
/// `INODE_FLAG_LONG_NAMES`.
pub const MAX_NAME_LEN: usize = 46;
/// Longest file name (POSIX `NAME_MAX`, the wire's `MAX_DIR_NAME_LEN`).
pub const NAME_MAX: usize = 255;

/// Inode-table block slots in the superblock (8 inodes each, 2048 inodes).
/// Slots 0..32 sit at bytes 88..344 (the original layout); slots 32..256 at
/// 344..2136, formerly reserved zeros. An engine that knows only 32 slots
/// refuses a volume past inode 256 (`next_inode_num` fails its geometry check).
pub const INODE_TABLE_SLOTS: usize = 256;
/// Slots stored in the original superblock layout.
pub const BASE_INODE_TABLE_SLOTS: usize = 32;
const SLOTS_END: usize = 88 + INODE_TABLE_SLOTS * 8;
const RESERVED_LEN: usize = 4092 - SLOTS_END;

/// Superblock structure (4096 bytes, stored at block 0 and block 1).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Superblock {
    pub magic: [u8; 8],
    pub version: u32,
    pub flags: u32,
    pub sequence: u64,
    pub block_size: u32,
    pub total_blocks: u64,
    pub root_inode_block: u64,
    pub free_bitmap_block: u64,
    pub free_bitmap_blocks: u32,
    pub free_block_count: u64,
    pub next_inode_num: u64,
    pub created_at: u64,
    pub mounted_at: u64,
    pub inode_blocks: [u64; 256],
    pub reserved: [u8; RESERVED_LEN],
    pub checksum: u32,
}

impl Superblock {
    pub fn new(total_blocks: u64, free_bitmap_blocks: u32) -> Self {
        let mut sb = Self {
            magic: MAGIC,
            version: FORMAT_VERSION,
            flags: 0,
            sequence: 1,
            block_size: BLOCK_SIZE as u32,
            total_blocks,
            root_inode_block: FIRST_USABLE_BLOCK + free_bitmap_blocks as u64,
            free_bitmap_block: FIRST_USABLE_BLOCK,
            free_bitmap_blocks,
            free_block_count: total_blocks
                .saturating_sub(FIRST_USABLE_BLOCK + free_bitmap_blocks as u64 + 1),
            next_inode_num: 2, // 1 is root inode
            created_at: 0,
            mounted_at: 0,
            inode_blocks: {
                let mut arr = [0u64; INODE_TABLE_SLOTS];
                arr[0] = FIRST_USABLE_BLOCK + free_bitmap_blocks as u64;
                arr
            },
            reserved: [0u8; RESERVED_LEN],
            checksum: 0,
        };
        sb.update_checksum();
        sb
    }

    pub fn to_bytes(&self) -> [u8; BLOCK_SIZE] {
        let mut buf = [0u8; BLOCK_SIZE];
        buf[0..8].copy_from_slice(&self.magic);
        buf[8..12].copy_from_slice(&self.version.to_le_bytes());
        buf[12..16].copy_from_slice(&self.flags.to_le_bytes());
        buf[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        buf[24..28].copy_from_slice(&self.block_size.to_le_bytes());
        buf[28..36].copy_from_slice(&self.total_blocks.to_le_bytes());
        buf[36..44].copy_from_slice(&self.root_inode_block.to_le_bytes());
        buf[44..52].copy_from_slice(&self.free_bitmap_block.to_le_bytes());
        buf[52..56].copy_from_slice(&self.free_bitmap_blocks.to_le_bytes());
        buf[56..64].copy_from_slice(&self.free_block_count.to_le_bytes());
        buf[64..72].copy_from_slice(&self.next_inode_num.to_le_bytes());
        buf[72..80].copy_from_slice(&self.created_at.to_le_bytes());
        buf[80..88].copy_from_slice(&self.mounted_at.to_le_bytes());
        for (i, &blk) in self.inode_blocks.iter().enumerate() {
            buf[88 + i * 8..88 + (i + 1) * 8].copy_from_slice(&blk.to_le_bytes());
        }
        buf[SLOTS_END..4092].copy_from_slice(&self.reserved);
        buf[4092..4096].copy_from_slice(&self.checksum.to_le_bytes());
        buf
    }

    pub fn from_bytes(buf: &[u8; BLOCK_SIZE]) -> Option<Self> {
        let magic: [u8; 8] = buf[0..8].try_into().ok()?;
        if magic != MAGIC {
            return None;
        }
        let stored_checksum = u32::from_le_bytes(buf[4092..4096].try_into().ok()?);
        let computed_checksum = crc32c(&buf[0..4092]);
        if stored_checksum != computed_checksum {
            return None;
        }

        let mut inode_blocks = [0u64; INODE_TABLE_SLOTS];
        for (i, chunk) in buf[88..SLOTS_END].as_chunks::<8>().0.iter().enumerate() {
            inode_blocks[i] = u64::from_le_bytes(*chunk);
        }
        let mut reserved = [0u8; RESERVED_LEN];
        reserved.copy_from_slice(&buf[SLOTS_END..4092]);

        Some(Self {
            magic,
            version: u32::from_le_bytes(buf[8..12].try_into().ok()?),
            flags: u32::from_le_bytes(buf[12..16].try_into().ok()?),
            sequence: u64::from_le_bytes(buf[16..24].try_into().ok()?),
            block_size: u32::from_le_bytes(buf[24..28].try_into().ok()?),
            total_blocks: u64::from_le_bytes(buf[28..36].try_into().ok()?),
            root_inode_block: u64::from_le_bytes(buf[36..44].try_into().ok()?),
            free_bitmap_block: u64::from_le_bytes(buf[44..52].try_into().ok()?),
            free_bitmap_blocks: u32::from_le_bytes(buf[52..56].try_into().ok()?),
            free_block_count: u64::from_le_bytes(buf[56..64].try_into().ok()?),
            next_inode_num: u64::from_le_bytes(buf[64..72].try_into().ok()?),
            created_at: u64::from_le_bytes(buf[72..80].try_into().ok()?),
            mounted_at: u64::from_le_bytes(buf[80..88].try_into().ok()?),
            inode_blocks,
            reserved,
            checksum: stored_checksum,
        })
    }

    /// Validate V1 geometry before using any on-disk address.
    pub fn validate_geometry(&self, device_blocks: u64) -> bool {
        let Some(bitmap_end) = self
            .free_bitmap_block
            .checked_add(self.free_bitmap_blocks as u64)
        else {
            return false;
        };
        // One bitmap bit per block; `format` writes exactly this many bitmap blocks,
        // so any other count is a forged or damaged superblock.
        let bitmap_blocks_needed = self.total_blocks.div_ceil(BLOCK_SIZE as u64 * 8);
        let inode_capacity = self.inode_blocks.len() as u64 * INODES_PER_BLOCK as u64;
        if self.version != FORMAT_VERSION
            || self.block_size != BLOCK_SIZE as u32
            || self.total_blocks != device_blocks
            || self.total_blocks < 16
            || self.free_bitmap_block < FIRST_USABLE_BLOCK
            || self.free_bitmap_blocks == 0
            || bitmap_end >= self.total_blocks
            || self.free_bitmap_blocks as u64 != bitmap_blocks_needed
            || usize::try_from(self.free_bitmap_blocks)
                .ok()
                .and_then(|n| n.checked_mul(BLOCK_SIZE))
                .is_none()
            || self.free_block_count > self.total_blocks - bitmap_end
            || self.next_inode_num < 2
            || self.next_inode_num > inode_capacity + 1
            || self.root_inode_block != self.inode_blocks[0]
            || self.root_inode_block < bitmap_end
            || self.root_inode_block >= self.total_blocks
        {
            return false;
        }
        for (i, &block) in self.inode_blocks.iter().enumerate() {
            if block != 0
                && (block < bitmap_end
                    || block >= self.total_blocks
                    || self.inode_blocks[..i].contains(&block)
                    // An extended slot is only ever written for an inode below the
                    // high-water mark; one past it would be invisible to a
                    // 32-slot engine and to the reachability scan.
                    || (i >= BASE_INODE_TABLE_SLOTS
                        && (i * INODES_PER_BLOCK) as u64 + 1 >= self.next_inode_num))
            {
                return false;
            }
        }
        true
    }

    pub fn update_checksum(&mut self) {
        let bytes = self.to_bytes();
        self.checksum = crc32c(&bytes[0..4092]);
    }
}

/// Extent mapping contiguous logical file blocks to contiguous physical disk blocks.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Extent {
    pub logical_block: u32,
    pub block_count: u32,
    pub physical_block: u64,
}

impl Extent {
    pub const SIZE: usize = 16;
    /// Extents held in an inode payload.
    pub const PER_INODE: usize = INODE_PAYLOAD_SIZE / Self::SIZE;
    /// Extents per index block (`INODE_FLAG_EXTENT_BLOCKS`).
    pub const PER_BLOCK: usize = BLOCK_SIZE / Self::SIZE;
    /// Index block numbers an inode payload holds.
    pub const INDEX_BLOCKS_MAX: usize = INODE_PAYLOAD_SIZE / 8;
    /// Extents of one file in index form.
    pub const INDEXED_MAX: usize = Self::INDEX_BLOCKS_MAX * Self::PER_BLOCK;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..4].copy_from_slice(&self.logical_block.to_le_bytes());
        b[4..8].copy_from_slice(&self.block_count.to_le_bytes());
        b[8..16].copy_from_slice(&self.physical_block.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        Self {
            logical_block: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            block_count: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            physical_block: u64::from_le_bytes(b[8..16].try_into().unwrap()),
        }
    }
}

/// 512-byte packed Inode structure.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InodeRecord {
    pub inode_num: u64,
    pub mode: u16,
    pub flags: u16,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub extent_count: u32,
    pub inline_size: u32,
    /// Mutation generation, bytes 492..500. Monotonic per inode number across
    /// reuse (a retired number's tombstone and its next inode continue the
    /// count), so `(inode_num, generation)` identifies one exact file state
    /// (no ABA). Volumes written before this field read as 0.
    pub generation: u64,
    /// Permission bits, bytes 500..502: [`PERM_SET`] plus the `0o777` bits
    /// `chmod` stored; 0 (every volume and inode before this field) means
    /// none stored, and readers show the kind's default. Advisory only: the
    /// engine and the VFS never check them (access is capability-based).
    pub perm: u16,
    pub payload: [u8; INODE_PAYLOAD_SIZE],
    pub checksum: u32,
}

impl InodeRecord {
    pub fn new(inode_num: u64, mode: u16) -> Self {
        let mut record = Self {
            inode_num,
            mode,
            flags: INODE_FLAG_INLINE,
            nlink: 1,
            uid: 0,
            gid: 0,
            size: 0,
            atime: 0,
            mtime: 0,
            ctime: 0,
            extent_count: 0,
            inline_size: 0,
            generation: 0,
            perm: 0,
            payload: [0u8; INODE_PAYLOAD_SIZE],
            checksum: 0,
        };
        record.update_checksum();
        record
    }

    pub fn to_bytes(&self) -> [u8; INODE_SIZE] {
        let mut buf = [0u8; INODE_SIZE];
        buf[0..8].copy_from_slice(&self.inode_num.to_le_bytes());
        buf[8..10].copy_from_slice(&self.mode.to_le_bytes());
        buf[10..12].copy_from_slice(&self.flags.to_le_bytes());
        buf[12..16].copy_from_slice(&self.nlink.to_le_bytes());
        buf[16..20].copy_from_slice(&self.uid.to_le_bytes());
        buf[20..24].copy_from_slice(&self.gid.to_le_bytes());
        buf[24..32].copy_from_slice(&self.size.to_le_bytes());
        buf[32..40].copy_from_slice(&self.atime.to_le_bytes());
        buf[40..48].copy_from_slice(&self.mtime.to_le_bytes());
        buf[48..56].copy_from_slice(&self.ctime.to_le_bytes());
        buf[56..60].copy_from_slice(&self.extent_count.to_le_bytes());
        buf[60..64].copy_from_slice(&self.inline_size.to_le_bytes());
        buf[64..64 + INODE_PAYLOAD_SIZE].copy_from_slice(&self.payload);
        buf[492..500].copy_from_slice(&self.generation.to_le_bytes());
        buf[500..502].copy_from_slice(&self.perm.to_le_bytes());
        buf[508..512].copy_from_slice(&self.checksum.to_le_bytes());
        buf
    }

    pub fn from_bytes(buf: &[u8; INODE_SIZE]) -> Option<Self> {
        let stored_checksum = u32::from_le_bytes(buf[508..512].try_into().ok()?);
        let computed_checksum = crc32c(&buf[0..508]);
        if stored_checksum != computed_checksum {
            return None;
        }

        let mut payload = [0u8; INODE_PAYLOAD_SIZE];
        payload.copy_from_slice(&buf[64..64 + INODE_PAYLOAD_SIZE]);

        Some(Self {
            inode_num: u64::from_le_bytes(buf[0..8].try_into().ok()?),
            mode: u16::from_le_bytes(buf[8..10].try_into().ok()?),
            flags: u16::from_le_bytes(buf[10..12].try_into().ok()?),
            nlink: u32::from_le_bytes(buf[12..16].try_into().ok()?),
            uid: u32::from_le_bytes(buf[16..20].try_into().ok()?),
            gid: u32::from_le_bytes(buf[20..24].try_into().ok()?),
            size: u64::from_le_bytes(buf[24..32].try_into().ok()?),
            atime: u64::from_le_bytes(buf[32..40].try_into().ok()?),
            mtime: u64::from_le_bytes(buf[40..48].try_into().ok()?),
            ctime: u64::from_le_bytes(buf[48..56].try_into().ok()?),
            extent_count: u32::from_le_bytes(buf[56..60].try_into().ok()?),
            inline_size: u32::from_le_bytes(buf[60..64].try_into().ok()?),
            generation: u64::from_le_bytes(buf[492..500].try_into().ok()?),
            perm: u16::from_le_bytes(buf[500..502].try_into().ok()?),
            payload,
            checksum: stored_checksum,
        })
    }

    pub fn update_checksum(&mut self) {
        let bytes = self.to_bytes();
        self.checksum = crc32c(&bytes[0..508]);
    }

    pub fn is_inline(&self) -> bool {
        self.flags & INODE_FLAG_INLINE != 0
    }

    pub fn is_file(&self) -> bool {
        self.mode == INODE_MODE_FILE
    }

    pub fn is_dir(&self) -> bool {
        self.mode == INODE_MODE_DIR
    }

    pub fn is_link(&self) -> bool {
        self.mode == INODE_MODE_LINK
    }
}

/// Directory entry for naming hierarchy.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DirEntryRecord {
    pub inode_num: u64,
    pub file_type: u8,
    pub name_len: u8,
    pub name: [u8; NAME_MAX],
}

impl DirEntryRecord {
    pub const SIZE: usize = 8 + 1 + 1 + MAX_NAME_LEN; // 56 bytes
    /// Entries kept inline in a directory inode's payload.
    pub const INLINE_MAX: usize = INODE_PAYLOAD_SIZE / Self::SIZE;
    /// Entries per directory block (`INODE_FLAG_DIR_BLOCKS`); the block tail is zero.
    pub const PER_BLOCK: usize = BLOCK_SIZE / Self::SIZE;
    /// Entries in one directory: every inode number except the root's.
    pub const DIR_MAX: usize = INODE_TABLE_SLOTS * INODES_PER_BLOCK - 1;
    /// Slots of the longest name: head plus continuations.
    pub const MAX_SLOTS_PER_ENTRY: usize = 1 + (NAME_MAX - MAX_NAME_LEN).div_ceil(Self::SIZE);
    /// Slots in one `INODE_FLAG_LONG_NAMES` directory.
    pub const SLOTS_MAX: usize = Self::DIR_MAX * Self::MAX_SLOTS_PER_ENTRY;

    /// A record for `name_str` (1..=[`NAME_MAX`] bytes).
    pub fn new(inode_num: u64, file_type: u8, name_str: &str) -> Option<Self> {
        let bytes = name_str.as_bytes();
        if bytes.is_empty() || bytes.len() > NAME_MAX {
            return None;
        }
        let mut name = [0u8; NAME_MAX];
        name[..bytes.len()].copy_from_slice(bytes);
        Some(Self {
            inode_num,
            file_type,
            name_len: bytes.len() as u8,
            name,
        })
    }

    pub fn name_as_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }

    /// The name fits one slot (inline payloads and older layouts).
    pub fn is_short(&self) -> bool {
        self.name_len as usize <= MAX_NAME_LEN
    }

    /// Slots this entry occupies in an `INODE_FLAG_LONG_NAMES` directory.
    pub fn slot_count(&self) -> usize {
        1 + (self.name_len as usize)
            .saturating_sub(MAX_NAME_LEN)
            .div_ceil(Self::SIZE)
    }

    /// The head slot: header and the first [`MAX_NAME_LEN`] name bytes (the
    /// whole record for a short name).
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..8].copy_from_slice(&self.inode_num.to_le_bytes());
        b[8] = self.file_type;
        b[9] = self.name_len;
        b[10..10 + MAX_NAME_LEN].copy_from_slice(&self.name[..MAX_NAME_LEN]);
        b
    }

    /// Append the head slot and, for a long name, its continuation slots.
    pub fn push_slots(&self, out: &mut alloc::vec::Vec<[u8; Self::SIZE]>) {
        out.push(self.to_bytes());
        let len = self.name_len as usize;
        let mut at = MAX_NAME_LEN;
        while at < len {
            let mut slot = [0u8; Self::SIZE];
            let end = (at + Self::SIZE).min(len);
            slot[..end - at].copy_from_slice(&self.name[at..end]);
            out.push(slot);
            at = end;
        }
    }

    /// A one-slot record; `None` for a head slot that announces a long name.
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Option<Self> {
        let name_len = b[9] as usize;
        if name_len > MAX_NAME_LEN {
            return None;
        }
        Self::head(b)
    }

    /// The entry starting at `slots[0]` and the slots it used. Names longer
    /// than one slot continue in the following slots; padding must be zero.
    pub fn from_slots(slots: &[[u8; Self::SIZE]]) -> Option<(Self, usize)> {
        let mut entry = Self::head(slots.first()?)?;
        let len = entry.name_len as usize;
        if len <= MAX_NAME_LEN {
            return Some((entry, 1));
        }
        let used = entry.slot_count();
        let mut at = MAX_NAME_LEN;
        for slot in slots.get(1..used)? {
            let end = (at + Self::SIZE).min(len);
            entry.name[at..end].copy_from_slice(&slot[..end - at]);
            if slot[end - at..].iter().any(|&b| b != 0) {
                return None;
            }
            at = end;
        }
        Some((entry, used))
    }

    fn head(b: &[u8; Self::SIZE]) -> Option<Self> {
        let mut name = [0u8; NAME_MAX];
        name[..MAX_NAME_LEN].copy_from_slice(&b[10..10 + MAX_NAME_LEN]);
        Some(Self {
            inode_num: u64::from_le_bytes(b[0..8].try_into().ok()?),
            file_type: b[8],
            name_len: b[9],
            name,
        })
    }
}
