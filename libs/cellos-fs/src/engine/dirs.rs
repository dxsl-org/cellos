//! Directory storage: inline payload up to [`DirEntryRecord::INLINE_MAX`]
//! entries, whole blocks (`INODE_FLAG_DIR_BLOCKS`) beyond that.
//!
//! A directory is rewritten as a whole on every change. Block directories are
//! copy-on-write: entries go to freshly allocated blocks. Blocks of the version
//! the committed superblock reaches are released by [`CellosFs::sync`] only
//! after the next superblock is written (a cut leaks them, never reuses them);
//! blocks of an uncommitted intermediate version are released at once. Every
//! public mutator runs inside [`CellosFs::atomically`], so a refused request
//! leaves allocator and staged inodes as they were. A directory that shrinks
//! back to `INLINE_MAX` entries returns to inline, so `extent_count != 0` still
//! means "not empty" for every directory.
//!
//! Names longer than one slot ([`MAX_NAME_LEN`]) live only in block
//! directories flagged `INODE_FLAG_LONG_NAMES`, where `inline_size` counts
//! slots (see the flag). The flag is set exactly while such a name is present.

use super::extents::index_block_list;
use super::CellosFs;
use crate::disk::{BlockDevice, FsError};
use crate::format::{
    DirEntryRecord, Extent, InodeRecord, BLOCK_SIZE, INODES_PER_BLOCK, INODE_FLAG_DIR_BLOCKS,
    INODE_FLAG_INLINE, INODE_FLAG_LONG_NAMES,
};
use crate::inode::read_inode;
use alloc::vec::Vec;

/// Physical blocks of a block directory record (empty for anything else).
pub(super) fn dir_block_list(record: &InodeRecord) -> Vec<u64> {
    if !record.is_dir() || record.flags & INODE_FLAG_DIR_BLOCKS == 0 {
        return Vec::new();
    }
    record
        .payload
        .as_chunks::<{ Extent::SIZE }>()
        .0
        .iter()
        .take((record.extent_count as usize).min(Extent::PER_INODE))
        .flat_map(|raw| {
            let ext = Extent::from_bytes(raw);
            (0..ext.block_count as u64).map(move |b| ext.physical_block + b)
        })
        .collect()
}

/// Copy-on-write blocks of any record: directory blocks or extent index
/// blocks. `sync` releases the committed ones a staged record dropped.
pub(super) fn cow_block_list(record: &InodeRecord) -> Vec<u64> {
    let mut blocks = dir_block_list(record);
    blocks.extend(index_block_list(record));
    blocks
}

impl<D: BlockDevice> CellosFs<D> {
    /// Entries of directory `dir` (slots for a long-name directory); nonzero
    /// exactly when it is not empty.
    pub(super) fn dir_len(dir: &InodeRecord) -> usize {
        if dir.flags & INODE_FLAG_DIR_BLOCKS != 0 {
            dir.inline_size as usize
        } else {
            dir.extent_count as usize
        }
    }

    /// Header checks for a block directory, without disk I/O.
    pub(super) fn validate_dir_blocks_header(&self, dir: &InodeRecord) -> Result<(), FsError> {
        let count = dir.inline_size as usize;
        let shape_ok = if dir.flags == INODE_FLAG_DIR_BLOCKS {
            count > DirEntryRecord::INLINE_MAX && count <= DirEntryRecord::DIR_MAX
        } else {
            dir.flags == INODE_FLAG_DIR_BLOCKS | INODE_FLAG_LONG_NAMES
                && (2..=DirEntryRecord::SLOTS_MAX).contains(&count)
        };
        if !shape_ok
            || dir.size != (count.div_ceil(DirEntryRecord::PER_BLOCK) * BLOCK_SIZE) as u64
        {
            return Err(FsError::Corrupted);
        }
        self.check_extents(dir, &Self::payload_extents(dir)?, &[])
    }

    /// Every entry of directory `dir`, validated.
    pub(super) fn dir_entries(
        &mut self,
        dir: &InodeRecord,
    ) -> Result<Vec<DirEntryRecord>, FsError> {
        if !dir.is_dir() {
            return Err(FsError::NotADirectory);
        }
        let mut entries = Vec::new();
        if dir.flags & INODE_FLAG_DIR_BLOCKS == 0 {
            let count = dir.extent_count as usize;
            if count > DirEntryRecord::INLINE_MAX {
                return Err(FsError::Corrupted);
            }
            for raw in dir
                .payload
                .as_chunks::<{ DirEntryRecord::SIZE }>()
                .0
                .iter()
                .take(count)
            {
                entries.push(DirEntryRecord::from_bytes(raw).ok_or(FsError::Corrupted)?);
            }
        } else {
            self.validate_dir_blocks_header(dir)?;
            let count = dir.inline_size as usize;
            let mut slots: Vec<[u8; DirEntryRecord::SIZE]> = Vec::with_capacity(count);
            'blocks: for ext in self.read_extents(dir)? {
                for b in 0..ext.block_count as u64 {
                    let mut block = [0u8; BLOCK_SIZE];
                    self.disk.read_block(ext.physical_block + b, &mut block)?;
                    for raw in block.as_chunks::<{ DirEntryRecord::SIZE }>().0 {
                        if slots.len() == count {
                            break 'blocks;
                        }
                        slots.push(*raw);
                    }
                }
            }
            if slots.len() != count {
                return Err(FsError::Corrupted);
            }
            if dir.flags & INODE_FLAG_LONG_NAMES == 0 {
                for raw in &slots {
                    entries.push(DirEntryRecord::from_bytes(raw).ok_or(FsError::Corrupted)?);
                }
            } else {
                let mut at = 0;
                while at < slots.len() {
                    let (entry, used) =
                        DirEntryRecord::from_slots(&slots[at..]).ok_or(FsError::Corrupted)?;
                    entries.push(entry);
                    at += used;
                }
                // The flag marks exactly the directories that need it.
                if entries.len() > DirEntryRecord::DIR_MAX || entries.iter().all(|e| e.is_short())
                {
                    return Err(FsError::Corrupted);
                }
            }
        }
        self.check_entries(&entries)?;
        Ok(entries)
    }

    /// Entry fields and name uniqueness (same rules for inline and blocks).
    pub(super) fn check_entries(&self, entries: &[DirEntryRecord]) -> Result<(), FsError> {
        let mut names: Vec<&str> = Vec::with_capacity(entries.len());
        for entry in entries {
            if entry.inode_num == 0
                || entry.inode_num >= self.active_sb.next_inode_num
                || !matches!(entry.file_type, 1..=3)
                || entry.name_len == 0
                || core::str::from_utf8(&entry.name[..entry.name_len as usize]).is_err()
                || entry.name_as_str().contains('/')
            {
                return Err(FsError::Corrupted);
            }
            names.push(entry.name_as_str());
        }
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(FsError::Corrupted);
        }
        Ok(())
    }

    /// Find `name` in directory `dir`.
    pub(super) fn dir_find(
        &mut self,
        dir: &InodeRecord,
        name: &str,
    ) -> Result<Option<DirEntryRecord>, FsError> {
        Ok(self
            .dir_entries(dir)?
            .into_iter()
            .find(|e| e.name_as_str() == name))
    }

    /// Add `entry` to `dir` (staged in memory and in fresh blocks only).
    ///
    /// # Errors
    /// `AlreadyExists` for a taken name, `NoSpace` past [`DirEntryRecord::DIR_MAX`]
    /// entries or when no block is free.
    pub(super) fn dir_insert(
        &mut self,
        dir: &mut InodeRecord,
        entry: DirEntryRecord,
    ) -> Result<(), FsError> {
        let mut entries = self.dir_entries(dir)?;
        if entries
            .iter()
            .any(|e| e.name_as_str() == entry.name_as_str())
        {
            return Err(FsError::AlreadyExists);
        }
        entries.push(entry);
        self.store_dir(dir, &entries)
    }

    /// Remove `name` from `dir`, returning its inode number.
    pub(super) fn dir_remove(&mut self, dir: &mut InodeRecord, name: &str) -> Result<u64, FsError> {
        let mut entries = self.dir_entries(dir)?;
        let pos = entries
            .iter()
            .position(|e| e.name_as_str() == name)
            .ok_or(FsError::NotFound)?;
        let removed = entries.swap_remove(pos).inode_num;
        self.store_dir(dir, &entries)?;
        Ok(removed)
    }

    /// Rewrite `dir` to hold exactly `entries` (does not stage the inode).
    fn store_dir(
        &mut self,
        dir: &mut InodeRecord,
        entries: &[DirEntryRecord],
    ) -> Result<(), FsError> {
        if entries.len() > DirEntryRecord::DIR_MAX {
            return Err(FsError::NoSpace);
        }
        let old_blocks = if dir.flags & INODE_FLAG_DIR_BLOCKS != 0 {
            self.read_extents(dir)?;
            dir_block_list(dir)
        } else {
            Vec::new()
        };
        let committed = self.committed_cow_blocks(dir.inode_num)?;
        dir.payload.fill(0);
        let has_long = entries.iter().any(|e| !e.is_short());
        if entries.len() <= DirEntryRecord::INLINE_MAX && !has_long {
            for (slot, entry) in dir
                .payload
                .as_chunks_mut::<{ DirEntryRecord::SIZE }>()
                .0
                .iter_mut()
                .zip(entries)
            {
                *slot = entry.to_bytes();
            }
            dir.flags = INODE_FLAG_INLINE;
            dir.extent_count = entries.len() as u32;
            dir.inline_size = 0;
            dir.size = 0;
        } else {
            let mut slots: Vec<[u8; DirEntryRecord::SIZE]> = Vec::with_capacity(entries.len());
            for entry in entries {
                entry.push_slots(&mut slots);
            }
            let blocks = slots.len().div_ceil(DirEntryRecord::PER_BLOCK);
            let mut extents: Vec<Extent> = Vec::new();
            if let Err(error) = self.write_dir_blocks(&slots, &mut extents) {
                for ext in &extents {
                    for b in 0..ext.block_count as u64 {
                        self.allocator.free_block(ext.physical_block + b)?;
                    }
                }
                return Err(error);
            }
            for (slot, ext) in dir
                .payload
                .as_chunks_mut::<{ Extent::SIZE }>()
                .0
                .iter_mut()
                .zip(&extents)
            {
                *slot = ext.to_bytes();
            }
            dir.flags = if has_long {
                INODE_FLAG_DIR_BLOCKS | INODE_FLAG_LONG_NAMES
            } else {
                INODE_FLAG_DIR_BLOCKS
            };
            dir.extent_count = extents.len() as u32;
            dir.inline_size = slots.len() as u32;
            dir.size = (blocks * BLOCK_SIZE) as u64;
        }
        for block in old_blocks {
            // The committed version's blocks stay until `sync` has published.
            if !committed.contains(&block) {
                self.allocator.free_block(block)?;
            }
        }
        Ok(())
    }

    /// Copy-on-write blocks of inode `num` as the committed superblock reaches it.
    pub(super) fn committed_cow_blocks(&mut self, num: u64) -> Result<Vec<u64>, FsError> {
        let slot = ((num - 1) / INODES_PER_BLOCK as u64) as usize;
        let block = *self
            .active_sb
            .inode_blocks
            .get(slot)
            .ok_or(FsError::Corrupted)?;
        if block == 0 {
            return Ok(Vec::new());
        }
        let idx = ((num - 1) % INODES_PER_BLOCK as u64) as usize;
        match read_inode(&mut self.disk, block, idx) {
            Ok(record) if record.inode_num == num => Ok(cow_block_list(&record)),
            Ok(_) | Err(FsError::Corrupted) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// Committed copy-on-write blocks that the staged inodes no longer reach:
    /// `sync` frees them once the new superblock is written.
    pub(super) fn released_cow_blocks(&mut self) -> Result<Vec<u64>, FsError> {
        let staged: Vec<(u64, Vec<u64>)> = self
            .dirty_inodes
            .iter()
            .map(|(&num, record)| (num, cow_block_list(record)))
            .collect();
        let mut released = Vec::new();
        for (num, kept) in staged {
            for block in self.committed_cow_blocks(num)? {
                if !kept.contains(&block) {
                    released.push(block);
                }
            }
        }
        Ok(released)
    }

    /// Write directory `slots` into fresh blocks; `extents` holds every block
    /// taken so far, also on error (the caller frees them).
    fn write_dir_blocks(
        &mut self,
        slots: &[[u8; DirEntryRecord::SIZE]],
        extents: &mut Vec<Extent>,
    ) -> Result<(), FsError> {
        for (logical, chunk) in slots.chunks(DirEntryRecord::PER_BLOCK).enumerate() {
            let physical = match extents.last() {
                Some(last) => self
                    .allocator
                    .allocate_block_at_or_first(last.physical_block + last.block_count as u64)?,
                None => self.allocator.allocate_block()?,
            };
            let mut block = [0u8; BLOCK_SIZE];
            for (slot, entry) in block
                .as_chunks_mut::<{ DirEntryRecord::SIZE }>()
                .0
                .iter_mut()
                .zip(chunk)
            {
                *slot = *entry;
            }
            let extends = extents
                .last()
                .is_some_and(|last| last.physical_block + last.block_count as u64 == physical);
            if extends {
                if let Some(last) = extents.last_mut() {
                    last.block_count += 1;
                }
            } else if extents.len() == Extent::PER_INODE {
                self.allocator.free_block(physical)?;
                return Err(FsError::NoSpace);
            } else {
                extents.push(Extent {
                    logical_block: logical as u32,
                    block_count: 1,
                    physical_block: physical,
                });
            }
            self.disk.write_block(physical, &block)?;
        }
        Ok(())
    }
}
