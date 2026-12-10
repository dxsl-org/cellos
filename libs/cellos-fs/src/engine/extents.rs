//! File extent lists: up to [`Extent::PER_INODE`] in the inode payload, beyond
//! that in index blocks (`INODE_FLAG_EXTENT_BLOCKS`).
//!
//! Index blocks are copy-on-write like directory blocks (`dirs.rs`): every
//! store writes the whole list to fresh blocks taken from the end of the
//! volume (with the inode table, away from data). Blocks the committed
//! superblock reaches are released by [`CellosFs::sync`] after it published;
//! blocks of an uncommitted version are released at once. Data blocks keep
//! their in-place policy.
//!
//! `validate_inode` checks only the payload header of an indexed file; the
//! index blocks are read and checked by [`CellosFs::read_extents`] on every
//! use, and for every reachable file at open.

use super::CellosFs;
use crate::disk::{BlockDevice, FsError};
use crate::format::{Extent, InodeRecord, BLOCK_SIZE, INODE_FLAG_EXTENT_BLOCKS};
use alloc::vec::Vec;

/// Index blocks a list of `count` extents occupies.
fn index_slots(count: usize) -> usize {
    count.div_ceil(Extent::PER_BLOCK)
}

/// Index block numbers recorded in an indexed file's payload (empty for
/// anything else). Header only: bounded by the payload, zero entries skipped.
pub(super) fn index_block_list(record: &InodeRecord) -> Vec<u64> {
    if !record.is_file() || record.flags & INODE_FLAG_EXTENT_BLOCKS == 0 {
        return Vec::new();
    }
    let slots = index_slots(record.extent_count as usize).min(Extent::INDEX_BLOCKS_MAX);
    record
        .payload
        .as_chunks::<8>()
        .0
        .iter()
        .take(slots)
        .map(|raw| u64::from_le_bytes(*raw))
        .filter(|&block| block != 0)
        .collect()
}

impl<D: BlockDevice> CellosFs<D> {
    /// Payload checks for an indexed file, without disk I/O: exact flags, an
    /// extent count only the index form holds, one distinct data block per
    /// index slot and zeros after the last slot.
    pub(super) fn validate_extent_index_header(&self, inode: &InodeRecord) -> Result<(), FsError> {
        let count = inode.extent_count as usize;
        if inode.flags != INODE_FLAG_EXTENT_BLOCKS
            || inode.inline_size != 0
            || count <= Extent::PER_INODE
            || count > Extent::INDEXED_MAX
        {
            return Err(FsError::Corrupted);
        }
        let slots = index_slots(count);
        if inode.payload[slots * 8..].iter().any(|&b| b != 0) {
            return Err(FsError::Corrupted);
        }
        let mut blocks = index_block_list(inode);
        if blocks.len() != slots || blocks.iter().any(|&b| !self.is_data_block(b)) {
            return Err(FsError::Corrupted);
        }
        blocks.sort_unstable();
        if blocks.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(FsError::Corrupted);
        }
        Ok(())
    }

    /// `block` lies in the data area and is not an inode-table block.
    fn is_data_block(&self, block: u64) -> bool {
        let sb = &self.active_sb;
        block >= sb.free_bitmap_block + sb.free_bitmap_blocks as u64
            && block < sb.total_blocks
            && !sb.inode_blocks.contains(&block)
    }

    /// Extents stored in the payload (no validation beyond the count).
    pub(super) fn payload_extents(inode: &InodeRecord) -> Result<Vec<Extent>, FsError> {
        let count = inode.extent_count as usize;
        if count > Extent::PER_INODE {
            return Err(FsError::Corrupted);
        }
        Ok(inode.payload.as_chunks::<{ Extent::SIZE }>().0[..count]
            .iter()
            .map(Extent::from_bytes)
            .collect())
    }

    /// Every extent of the non-inline `inode`, validated; reads the index
    /// blocks of an indexed file.
    pub(super) fn read_extents(&mut self, inode: &InodeRecord) -> Result<Vec<Extent>, FsError> {
        if inode.flags & INODE_FLAG_EXTENT_BLOCKS == 0 {
            let extents = Self::payload_extents(inode)?;
            self.check_extents(inode, &extents, &[])?;
            return Ok(extents);
        }
        if !inode.is_file() {
            return Err(FsError::Corrupted);
        }
        self.validate_extent_index_header(inode)?;
        let index = index_block_list(inode);
        let count = inode.extent_count as usize;
        let mut extents = Vec::with_capacity(count);
        for &block in &index {
            let mut buf = [0u8; BLOCK_SIZE];
            self.disk.read_block(block, &mut buf)?;
            for raw in buf.as_chunks::<{ Extent::SIZE }>().0 {
                if extents.len() < count {
                    extents.push(Extent::from_bytes(raw));
                } else if raw.iter().any(|&b| b != 0) {
                    // The tail of the last index block is zero.
                    return Err(FsError::Corrupted);
                }
            }
        }
        self.check_extents(inode, &extents, &index)?;
        Ok(extents)
    }

    /// Mapping rules for `extents` of `inode` (and its `index` blocks): logical
    /// blocks contiguous from 0 and covering `size`, physical ranges in the
    /// data area, disjoint from each other, from the index blocks and from
    /// the inode table. O(n log n), so a 13 568-extent file stays cheap.
    pub(super) fn check_extents(
        &self,
        inode: &InodeRecord,
        extents: &[Extent],
        index: &[u64],
    ) -> Result<(), FsError> {
        let sb = &self.active_sb;
        let data_start = sb.free_bitmap_block + sb.free_bitmap_blocks as u64;
        let mut logical_end = 0u32;
        let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(extents.len() + index.len());
        for ext in extents {
            let end = ext
                .physical_block
                .checked_add(ext.block_count as u64)
                .ok_or(FsError::Corrupted)?;
            if ext.block_count == 0
                || ext.logical_block != logical_end
                || ext.physical_block < data_start
                || end > sb.total_blocks
            {
                return Err(FsError::Corrupted);
            }
            ranges.push((ext.physical_block, end));
            logical_end = logical_end
                .checked_add(ext.block_count)
                .ok_or(FsError::Corrupted)?;
        }
        ranges.extend(index.iter().map(|&b| (b, b.saturating_add(1))));
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err(FsError::Corrupted);
        }
        for &table in sb.inode_blocks.iter().filter(|&&b| b != 0) {
            let i = ranges.partition_point(|range| range.1 <= table);
            if ranges.get(i).is_some_and(|range| range.0 <= table) {
                return Err(FsError::Corrupted);
            }
        }
        if inode.size.div_ceil(BLOCK_SIZE as u64) != logical_end as u64 {
            return Err(FsError::Corrupted);
        }
        Ok(())
    }

    /// Fresh index blocks for a list of `count` extents (none when it fits
    /// the payload). Taken before any data write, so a refusal leaves the
    /// disk untouched; on error the blocks taken so far are returned.
    ///
    /// # Errors
    /// `NoSpace` past [`Extent::INDEXED_MAX`] extents or when no block is free.
    pub(super) fn allocate_index(&mut self, count: usize) -> Result<Vec<u64>, FsError> {
        if count <= Extent::PER_INODE {
            return Ok(Vec::new());
        }
        if count > Extent::INDEXED_MAX {
            return Err(FsError::NoSpace);
        }
        let mut blocks = Vec::with_capacity(index_slots(count));
        for _ in 0..index_slots(count) {
            match self.allocator.allocate_block_from_end() {
                Ok(block) => blocks.push(block),
                Err(error) => {
                    for block in blocks {
                        self.allocator.free_block(block)?;
                    }
                    return Err(error);
                }
            }
        }
        Ok(blocks)
    }

    /// Record `extents` in `inode` (not staged): in the payload, or in the
    /// fresh `index` blocks from [`Self::allocate_index`]. Sets or clears
    /// `INODE_FLAG_EXTENT_BLOCKS` and releases the previous index blocks.
    pub(super) fn store_extents(
        &mut self,
        inode: &mut InodeRecord,
        extents: &[Extent],
        index: Vec<u64>,
    ) -> Result<(), FsError> {
        let expected = if extents.len() <= Extent::PER_INODE {
            0
        } else {
            index_slots(extents.len())
        };
        if index.len() != expected || extents.len() > Extent::INDEXED_MAX {
            return Err(FsError::Corrupted);
        }
        let old = index_block_list(inode);
        inode.payload.fill(0);
        inode.extent_count = extents.len() as u32;
        if index.is_empty() {
            for (slot, ext) in inode
                .payload
                .as_chunks_mut::<{ Extent::SIZE }>()
                .0
                .iter_mut()
                .zip(extents)
            {
                *slot = ext.to_bytes();
            }
            inode.flags &= !INODE_FLAG_EXTENT_BLOCKS;
        } else {
            for (&block, chunk) in index.iter().zip(extents.chunks(Extent::PER_BLOCK)) {
                let mut buf = [0u8; BLOCK_SIZE];
                for (slot, ext) in buf
                    .as_chunks_mut::<{ Extent::SIZE }>()
                    .0
                    .iter_mut()
                    .zip(chunk)
                {
                    *slot = ext.to_bytes();
                }
                self.disk.write_block(block, &buf)?;
            }
            for (slot, block) in inode.payload.as_chunks_mut::<8>().0.iter_mut().zip(&index) {
                *slot = block.to_le_bytes();
            }
            inode.flags |= INODE_FLAG_EXTENT_BLOCKS;
        }
        self.release_cow_blocks(inode.inode_num, &old)
    }

    /// Free those of `old` (copy-on-write blocks inode `num` no longer uses)
    /// that the committed superblock does not reach; `sync` releases the
    /// others once the next superblock is written.
    pub(super) fn release_cow_blocks(&mut self, num: u64, old: &[u64]) -> Result<(), FsError> {
        if old.is_empty() {
            return Ok(());
        }
        let committed = self.committed_cow_blocks(num)?;
        for &block in old {
            if !committed.contains(&block) {
                self.allocator.free_block(block)?;
            }
        }
        Ok(())
    }
}
