//! CellosFS Native — Pure-Rust extent filesystem.
//!
//! Designed for the Cellos Single Address Space (SAS) microkernel.
//!
//! Features:
//! - Dual alternating superblocks with sequence numbers and CRC.
//! - Packed 512-byte Inodes with small-file inlining (< 428 bytes).
//! - Directories inline up to 7 entries, then in extent-mapped blocks
//!   (`INODE_FLAG_DIR_BLOCKS`, 73 entries per block) up to the inode table.
//!   Engines before that flag refuse such a volume as corrupted.
//! - Names up to 255 bytes. One 56-byte slot holds 46; a longer name moves its
//!   directory to blocks with continuation slots (`INODE_FLAG_LONG_NAMES`),
//!   which engines before that flag refuse as corrupted.
//! - 2048 inodes per volume (256 table slots, `INODE_TABLE_SLOTS`); slots past
//!   32 use formerly reserved superblock bytes, so an older engine refuses a
//!   volume that has grown past inode 256.
//! - File extents inline up to 26, then in index blocks
//!   (`INODE_FLAG_EXTENT_BLOCKS`, 256 extents per block, up to 53 blocks).
//!   Engines before that flag refuse such a file as corrupted.
//! - Symbolic links (`INODE_MODE_LINK`): the target text inline, never
//!   followed. Engines before that mode refuse such a volume as corrupted.
//! - Extent-based B-tree allocation for NVMe and SSD speed with low tree depth.
//! - Strict partition bounds enforcement (`BoundedDisk`).
//! - SAS Grant zero-copy compatibility.
//!
//! Not crash-consistent: there is no journal or mount recovery, the allocation bitmap
//! is overwritten before the superblock, and freed blocks can be reused before a
//! commit (Phase 09 S9-4a audit). [`CellosFs::sync_durable`] therefore always reports
//! [`DurabilityUnavailable`]; see `.agents/261025-cellosfs-crash-safety/plan.md`.

#![no_std]

extern crate alloc;

#[cfg(any(test, feature = "std"))]
extern crate std;

pub mod allocator;
#[cfg(all(feature = "g2-cow-experiment", not(target_os = "none")))]
mod cow_experiment;
pub mod crc32;
pub mod disk;
pub mod engine;
pub mod format;
pub mod inode;

pub use disk::{BlockDevice, BoundedDisk, FsError, MemDisk};
pub use engine::{CellosFs, DurabilityUnavailable, Expect};
pub use format::{
    DirEntryRecord, Extent, InodeRecord, Superblock, BLOCK_SIZE, FORMAT_VERSION,
    INODE_FLAG_DIR_BLOCKS, INODE_FLAG_EXTENT_BLOCKS, INODE_FLAG_INLINE, INODE_FLAG_LONG_NAMES,
    INODE_MODE_DIR, INODE_MODE_FILE, INODE_MODE_LINK, INODE_SIZE, INODE_TABLE_SLOTS, MAGIC,
    NAME_MAX, PERM_BITS, PERM_SET,
};
