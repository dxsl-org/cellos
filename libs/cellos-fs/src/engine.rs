//! Core CellosFS Engine — Unified Filesystem Manager.

#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use crate::allocator::BitmapAllocator;
use crate::disk::{BlockDevice, FsError};
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use crate::format::{
    DirEntryRecord, Extent, InodeRecord, Superblock, BLOCK_SIZE, FIRST_USABLE_BLOCK,
    INODES_PER_BLOCK, INODE_FLAG_DIR_BLOCKS, INODE_FLAG_EXTENT_BLOCKS, INODE_FLAG_INLINE,
    INODE_MODE_DIR, INODE_MODE_FILE, INODE_MODE_LINK, INODE_PAYLOAD_SIZE, INODE_SIZE,
    SUPERBLOCK_A_BLOCK, SUPERBLOCK_B_BLOCK,
};
#[cfg(all(feature = "g2-cow-experiment", not(target_os = "none")))]
use crate::format::{InodeRecord, Superblock, BLOCK_SIZE, INODE_MODE_DIR, INODE_MODE_FILE};
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use crate::inode::{read_inode, write_inode};
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use alloc::collections::BTreeMap;
#[cfg(all(feature = "g2-cow-experiment", not(target_os = "none")))]
use alloc::string::String;
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
mod dirs;
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
mod extents;
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
mod inodes;
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
use extents::index_block_list;

#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
pub struct CellosFs<D: BlockDevice> {
    disk: D,
    active_sb: Superblock,
    active_slot: u8, // 0 for A, 1 for B
    allocator: BitmapAllocator,
    dirty_inodes: BTreeMap<u64, InodeRecord>,
    /// Retired inode numbers below `next_inode_num` → generation of their
    /// last record. Reuse continues from that generation (see `inodes.rs`).
    free_inodes: BTreeMap<u64, u64>,
    /// Wall clock (ns since the Unix epoch) stamped as `mtime`/`ctime` on
    /// every staged inode; 0 (the default, and a machine without a clock)
    /// leaves the recorded times as they were.
    now_ns: u64,
}
#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
impl<D: BlockDevice> CellosFs<D> {
    /// Set the clock the next mutations stamp (see the `now_ns` field). The
    /// engine has no clock of its own; its host decides what "now" is.
    pub fn set_now(&mut self, now_ns: u64) {
        self.now_ns = now_ns;
    }

    /// Set the modification time of the entry at `path` (`touch`, sftp
    /// SETSTAT). Staged like any mutation; the clock does not override it.
    pub fn set_mtime(&mut self, path: &str, mtime_ns: u64) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let mut inode = self.lookup(path)?;
        inode.mtime = mtime_ns;
        inode.generation = inode.generation.saturating_add(1);
        if self.now_ns != 0 {
            inode.ctime = self.now_ns;
        }
        self.dirty_inodes.insert(inode.inode_num, inode);
        Ok(())
    }

    /// Store the permission bits `perm & 0o777` of the entry at `path`
    /// (`chmod`, sftp SETSTAT). Advisory: nothing in the engine checks them.
    /// A symbolic link keeps none (`InvalidName`, as POSIX `chmod` follows or
    /// refuses links).
    pub fn set_perm(&mut self, path: &str, perm: u16) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let mut inode = self.lookup(path)?;
        if inode.is_link() {
            return Err(FsError::InvalidName);
        }
        inode.perm = crate::format::PERM_SET | (perm & crate::format::PERM_BITS);
        inode.generation = inode.generation.saturating_add(1);
        if self.now_ns != 0 {
            inode.ctime = self.now_ns;
        }
        self.dirty_inodes.insert(inode.inode_num, inode);
        Ok(())
    }

    /// Format a device with CellosFS.
    pub fn format(mut disk: D, total_blocks: u64) -> Result<Self, FsError> {
        if total_blocks != disk.total_blocks() {
            return Err(FsError::PartitionOverflow);
        }
        if total_blocks < 16 {
            return Err(FsError::NoSpace);
        }

        // Calculate bitmap blocks: 1 block covers 32,768 blocks (128 MiB)
        let bitmap_blocks =
            u32::try_from(total_blocks.div_ceil(32_768)).map_err(|_| FsError::NoSpace)?;
        let mut allocator = BitmapAllocator::new(FIRST_USABLE_BLOCK, bitmap_blocks, total_blocks)?;

        // Allocate root inode block (FIRST_USABLE_BLOCK + bitmap_blocks)
        let root_inode_block = allocator.allocate_block()?;

        // Write root inode (inode 1)
        let mut root_inode = InodeRecord::new(1, INODE_MODE_DIR);
        write_inode(&mut disk, root_inode_block, 0, &mut root_inode)?;

        // Write empty Superblock B (slot 1)
        let empty_block = [0u8; BLOCK_SIZE];
        disk.write_block(SUPERBLOCK_B_BLOCK, &empty_block)?;

        // Create and write Superblock A (slot 0) with sequence 1
        let mut sb = Superblock::new(total_blocks, bitmap_blocks);
        sb.root_inode_block = root_inode_block;
        sb.sequence = 1;
        sb.update_checksum();
        disk.write_block(SUPERBLOCK_A_BLOCK, &sb.to_bytes())?;

        // Save allocator
        allocator.save_to_disk(&mut disk)?;
        disk.flush()?;

        Ok(Self {
            disk,
            active_sb: sb,
            active_slot: 0,
            allocator,
            dirty_inodes: BTreeMap::new(),
            free_inodes: BTreeMap::new(),
            now_ns: 0,
        })
    }

    /// Open an existing CellosFS volume.
    /// Evaluates both Superblock A and B, selecting the valid one with highest sequence.
    pub fn open(mut disk: D) -> Result<Self, FsError> {
        let mut buf_a = [0u8; BLOCK_SIZE];
        let mut buf_b = [0u8; BLOCK_SIZE];

        disk.read_block(SUPERBLOCK_A_BLOCK, &mut buf_a)?;
        disk.read_block(SUPERBLOCK_B_BLOCK, &mut buf_b)?;
        let sb_a = Superblock::from_bytes(&buf_a);
        let sb_b = Superblock::from_bytes(&buf_b);
        for sb in [sb_a, sb_b].into_iter().flatten() {
            if !sb.validate_geometry(disk.total_blocks()) {
                return Err(FsError::Corrupted);
            }
        }

        let (active_sb, active_slot) = match (sb_a, sb_b) {
            (Some(a), Some(b)) => {
                if a.sequence >= b.sequence {
                    (a, 0)
                } else {
                    (b, 1)
                }
            }
            (Some(a), None) => (a, 0),
            (None, Some(b)) => (b, 1),
            (None, None) => return Err(FsError::Corrupted),
        };

        let allocator = BitmapAllocator::load_from_disk(
            &mut disk,
            active_sb.free_bitmap_block,
            active_sb.free_bitmap_blocks,
            active_sb.total_blocks,
        )?;
        // A selected metadata pointer cannot be simultaneously available for allocation.
        // This checks existing bits only; it does not reconstruct allocation or repair cuts.
        for &block in &active_sb.inode_blocks {
            if block != 0 && !allocator.is_allocated(block)? {
                return Err(FsError::Corrupted);
            }
        }

        let mut fs = Self {
            disk,
            active_sb,
            active_slot,
            allocator,
            dirty_inodes: BTreeMap::new(),
            free_inodes: BTreeMap::new(),
            now_ns: 0,
        };
        if !fs.root_inode()?.is_dir() {
            return Err(FsError::Corrupted);
        }
        fs.verify_reachable_tree()?;
        fs.free_inodes = fs.scan_free_inodes();
        Ok(fs)
    }

    /// Refuse a volume whose reachable namespace is not a tree, or whose file
    /// blocks are not each allocated and owned by one extent: an aliased inode
    /// or block lets a write through one name corrupt another, and an unset bit
    /// lets a later allocation overwrite live data. Bounded by the inode table
    /// (`next_inode_num` <= 2049, each visited once) and by the volume size
    /// (claimed ranges are disjoint and inside `total_blocks`).
    fn verify_reachable_tree(&mut self) -> Result<(), FsError> {
        let limit =
            usize::try_from(self.active_sb.next_inode_num).map_err(|_| FsError::Corrupted)?;
        let mut referenced = alloc::vec![false; limit];
        referenced[1] = true;
        let mut pending = alloc::vec![(1u64, INODE_MODE_DIR)];
        let mut claimed: Vec<(u64, u64)> = Vec::new();
        while let Some((num, expect_mode)) = pending.pop() {
            let inode = self.get_inode(num)?;
            if inode.mode != expect_mode {
                return Err(FsError::Corrupted);
            }
            if inode.is_dir() {
                for entry in self.dir_entries(&inode)? {
                    let child = referenced
                        .get_mut(usize::try_from(entry.inode_num).map_err(|_| FsError::Corrupted)?)
                        .ok_or(FsError::Corrupted)?;
                    if *child {
                        return Err(FsError::Corrupted);
                    }
                    *child = true;
                    pending.push((entry.inode_num, u16::from(entry.file_type)));
                }
            }
            if !inode.is_inline() {
                for ext in self.read_extents(&inode)? {
                    claimed.push((
                        ext.physical_block,
                        ext.physical_block + ext.block_count as u64,
                    ));
                }
                for block in index_block_list(&inode) {
                    claimed.push((block, block + 1));
                }
            }
        }
        claimed.sort_unstable();
        if claimed.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err(FsError::Corrupted);
        }
        for &(start, end) in &claimed {
            for block in start..end {
                if !self.allocator.is_allocated(block)? {
                    return Err(FsError::Corrupted);
                }
            }
        }
        Ok(())
    }

    /// Return reference to the active Superblock.
    pub fn superblock(&self) -> &Superblock {
        &self.active_sb
    }

    /// Return current number of free blocks in the allocator.
    pub fn free_blocks(&self) -> u64 {
        self.allocator.free_block_count()
    }

    /// Extract the underlying block device.
    pub fn into_disk(self) -> D {
        self.disk
    }
    fn get_inode(&mut self, inode_num: u64) -> Result<InodeRecord, FsError> {
        if inode_num == 0 || inode_num >= self.active_sb.next_inode_num {
            return Err(FsError::Corrupted);
        }
        let record = if let Some(record) = self.dirty_inodes.get(&inode_num) {
            *record
        } else {
            let slot = ((inode_num - 1) / INODES_PER_BLOCK as u64) as usize;
            let block = *self
                .active_sb
                .inode_blocks
                .get(slot)
                .ok_or(FsError::Corrupted)?;
            if block == 0 {
                return Err(FsError::Corrupted);
            }
            let idx = ((inode_num - 1) % INODES_PER_BLOCK as u64) as usize;
            read_inode(&mut self.disk, block, idx)?
        };
        if record.inode_num != inode_num {
            return Err(FsError::Corrupted);
        }
        self.validate_inode(&record)?;
        Ok(record)
    }

    fn ensure_mutable(&self) -> Result<(), FsError> {
        self.active_sb
            .sequence
            .checked_add(1)
            .ok_or(FsError::NoSpace)?;
        Ok(())
    }

    fn validate_inode(&self, inode: &InodeRecord) -> Result<(), FsError> {
        if inode.is_dir() {
            if inode.flags & INODE_FLAG_DIR_BLOCKS != 0 {
                // Entries are read and checked by `dir_entries` on use.
                return self.validate_dir_blocks_header(inode);
            }
            if inode.flags != INODE_FLAG_INLINE
                || inode.extent_count as usize > DirEntryRecord::INLINE_MAX
            {
                return Err(FsError::Corrupted);
            }
            let mut entries = Vec::with_capacity(inode.extent_count as usize);
            for raw in inode
                .payload
                .as_chunks::<{ DirEntryRecord::SIZE }>()
                .0
                .iter()
                .take(inode.extent_count as usize)
            {
                entries.push(DirEntryRecord::from_bytes(raw).ok_or(FsError::Corrupted)?);
            }
            self.check_entries(&entries)?;
        } else if inode.is_file() {
            if inode.flags & INODE_FLAG_DIR_BLOCKS != 0 {
                return Err(FsError::Corrupted);
            }
            if inode.is_inline() {
                if inode.flags != INODE_FLAG_INLINE
                    || inode.size > INODE_PAYLOAD_SIZE as u64
                    || inode.inline_size as u64 != inode.size
                    || inode.extent_count != 0
                {
                    return Err(FsError::Corrupted);
                }
            } else if inode.flags & INODE_FLAG_EXTENT_BLOCKS != 0 {
                // Index blocks are read and checked by `read_extents` on use.
                self.validate_extent_index_header(inode)?;
            } else {
                if inode.flags != 0 {
                    return Err(FsError::Corrupted);
                }
                self.check_extents(inode, &Self::payload_extents(inode)?, &[])?;
            }
        } else if inode.is_link() {
            // The target lives in the payload; a link owns no blocks.
            let len = inode.size as usize;
            if inode.flags != INODE_FLAG_INLINE
                || inode.size == 0
                || inode.size > INODE_PAYLOAD_SIZE as u64
                || inode.inline_size as u64 != inode.size
                || inode.extent_count != 0
                || core::str::from_utf8(&inode.payload[..len]).is_err()
                || inode.payload[..len].contains(&0)
            {
                return Err(FsError::Corrupted);
            }
        } else {
            return Err(FsError::Corrupted);
        }
        Ok(())
    }

    /// Stage a mutated inode. Every staged mutation advances its generation, so
    /// an observation `(inode_num, generation)` is invalidated by any change.
    fn put_inode(&mut self, mut record: InodeRecord) {
        record.generation = record.generation.saturating_add(1);
        if self.now_ns != 0 {
            record.mtime = self.now_ns;
            record.ctime = self.now_ns;
        }
        self.dirty_inodes.insert(record.inode_num, record);
    }

    /// Read the root directory inode.
    fn root_inode(&mut self) -> Result<InodeRecord, FsError> {
        self.get_inode(1)
    }

    /// Lookup an Inode by absolute path (e.g. "/foo.txt" or "/dir/bar.txt").
    pub fn lookup(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        let trimmed = path.trim_matches('/');
        if trimmed.is_empty() {
            return self.root_inode();
        }

        let mut current_inode = self.root_inode()?;

        for component in trimmed.split('/') {
            if component.is_empty() {
                continue;
            }
            if !current_inode.is_dir() {
                return Err(FsError::NotADirectory);
            }

            let entry = self
                .dir_find(&current_inode, component)?
                .ok_or(FsError::NotFound)?;
            current_inode = self.get_inode(entry.inode_num)?;
            if u16::from(entry.file_type) != current_inode.mode {
                return Err(FsError::Corrupted);
            }
        }

        Ok(current_inode)
    }

    /// Create a regular file at `path`.
    pub fn create_file(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        self.create_entry(path, INODE_MODE_FILE)
    }

    /// Create a directory at `path`.
    pub fn create_dir(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        self.create_entry(path, INODE_MODE_DIR)
    }

    /// Create a symbolic link at `path` whose stored target is `target`
    /// (1..=`INODE_PAYLOAD_SIZE` bytes, no NUL). Only the text is kept: the
    /// engine never resolves a link, and `lookup` through one as a directory
    /// is `NotADirectory`.
    pub fn create_symlink(&mut self, path: &str, target: &str) -> Result<InodeRecord, FsError> {
        if target.is_empty() || target.len() > INODE_PAYLOAD_SIZE || target.contains('\0') {
            return Err(FsError::InvalidName);
        }
        let mut link = self.create_entry(path, INODE_MODE_LINK)?;
        link.payload[..target.len()].copy_from_slice(target.as_bytes());
        link.size = target.len() as u64;
        link.inline_size = target.len() as u32;
        self.put_inode(link);
        self.get_inode(link.inode_num)
    }

    /// The stored target of the symbolic link at `path`; `InvalidName` when
    /// `path` is not a link.
    pub fn read_link(&mut self, path: &str) -> Result<String, FsError> {
        let inode = self.lookup(path)?;
        if !inode.is_link() {
            return Err(FsError::InvalidName);
        }
        let target = &inode.payload[..inode.size as usize];
        core::str::from_utf8(target)
            .map(String::from)
            .map_err(|_| FsError::Corrupted)
    }

    fn create_entry(&mut self, path: &str, mode: u16) -> Result<InodeRecord, FsError> {
        self.ensure_mutable()?;
        let trimmed = path.trim_matches('/');
        if trimmed.is_empty() {
            return Err(FsError::AlreadyExists);
        }

        let (parent_path, leaf_name) = match trimmed.rfind('/') {
            Some(pos) => (&trimmed[..pos], &trimmed[pos + 1..]),
            None => ("", trimmed),
        };

        let mut parent_inode = self.lookup(parent_path)?;
        if !parent_inode.is_dir() {
            return Err(FsError::NotADirectory);
        }

        if self.dir_find(&parent_inode, leaf_name)?.is_some() {
            return Err(FsError::AlreadyExists);
        }

        let (new_inode_num, generation, next_inode_num) = match self.free_inodes.first_key_value() {
            Some((&num, &generation)) => (num, generation, self.active_sb.next_inode_num),
            None => {
                let num = self.active_sb.next_inode_num;
                let next = num.checked_add(1).ok_or(FsError::NoSpace)?;
                if num == 0
                    || num > self.active_sb.inode_blocks.len() as u64 * INODES_PER_BLOCK as u64
                {
                    return Err(FsError::NoSpace);
                }
                (num, 0, next)
            }
        };
        let file_type = mode as u8;
        let dir_entry =
            DirEntryRecord::new(new_inode_num, file_type, leaf_name).ok_or(FsError::InvalidName)?;

        self.dir_insert(&mut parent_inode, dir_entry)?;
        self.active_sb.next_inode_num = next_inode_num;
        self.free_inodes.remove(&new_inode_num);

        let mut new_inode = InodeRecord::new(new_inode_num, mode);
        new_inode.generation = generation;
        self.put_inode(new_inode);
        self.put_inode(parent_inode);
        Ok(new_inode)
    }

    /// Read file content, returning the complete requested in-file range or an error.
    pub fn read_file(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let inode = self.lookup(path)?;
        if !inode.is_file() {
            return Err(FsError::IsADirectory);
        }
        if offset >= inode.size {
            return Ok(0);
        }
        let to_read = buf
            .len()
            .min(usize::try_from(inode.size - offset).unwrap_or(usize::MAX));
        if inode.is_inline() {
            let start = offset as usize;
            buf[..to_read].copy_from_slice(&inode.payload[start..start + to_read]);
            return Ok(to_read);
        }
        let extents = self.read_extents(&inode)?;
        let mut bytes_read = 0;
        while bytes_read < to_read {
            let position = offset + bytes_read as u64;
            let logical = (position / BLOCK_SIZE as u64) as u32;
            let block_offset = (position % BLOCK_SIZE as u64) as usize;
            let physical = Self::extent_block(&extents, logical)?;
            let mut block = [0u8; BLOCK_SIZE];
            self.disk.read_block(physical, &mut block)?;
            let count = (BLOCK_SIZE - block_offset).min(to_read - bytes_read);
            buf[bytes_read..bytes_read + count]
                .copy_from_slice(&block[block_offset..block_offset + count]);
            bytes_read += count;
        }
        Ok(bytes_read)
    }

    /// Check the V1 logical mapping representation without disk I/O or mutation.
    pub fn validate_write_range(offset: u64, length: usize) -> Result<u64, FsError> {
        let end = offset
            .checked_add(u64::try_from(length).map_err(|_| FsError::InvalidOffset)?)
            .ok_or(FsError::InvalidOffset)?;
        if end > u32::MAX as u64 * BLOCK_SIZE as u64 {
            return Err(FsError::InvalidOffset);
        }
        Ok(end)
    }

    /// Positional write preserves bytes outside the range and the old length.
    /// Extending past EOF zero-fills the gap; an empty write is a no-op.
    pub fn write_file(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.ensure_mutable()?;
        let end = Self::validate_write_range(offset, data.len())?;
        let inode = self.lookup(path)?;
        self.write_content(inode, offset, end, data, false)
    }

    /// Exact whole-file replacement, including truncation to zero bytes.
    /// This is functional in-place mutation, not a crash-safe transaction.
    pub fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.ensure_mutable()?;
        let end = Self::validate_write_range(0, data.len())?;
        let inode = self.lookup(path)?;
        self.write_content(inode, 0, end, data, true)
    }

    /// Set the length of the file at `path` to `len` (POSIX `truncate`): bytes
    /// past `len` are dropped and their blocks freed; growing appends zeros,
    /// allocated like any write. Run it inside [`Self::atomically`] for
    /// all-or-nothing behaviour.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<(), FsError> {
        self.ensure_mutable()?;
        Self::validate_write_range(len, 0)?;
        let mut inode = self.lookup(path)?;
        if !inode.is_file() {
            return Err(FsError::IsADirectory);
        }
        if len > inode.size {
            // `write_content` zero-fills the gap between the old size and the
            // write, so one trailing zero byte grows the file.
            return self
                .write_content(inode, len - 1, len, &[0], false)
                .map(|_| ());
        }
        if len == inode.size {
            return Ok(());
        }
        if inode.is_inline() {
            inode.payload[len as usize..].fill(0);
            inode.size = len;
            inode.inline_size = len as u32;
            self.put_inode(inode);
            return Ok(());
        }
        if len <= INODE_PAYLOAD_SIZE as u64 {
            // Back to an inline file: the replacement frees every block.
            let mut head = [0u8; INODE_PAYLOAD_SIZE];
            let head = &mut head[..len as usize];
            if self.read_file(path, 0, head)? != head.len() {
                return Err(FsError::Corrupted);
            }
            return self.write_content(inode, 0, len, head, true).map(|_| ());
        }
        let needed = len.div_ceil(BLOCK_SIZE as u64) as u32;
        let mut extents = self.read_extents(&inode)?;
        let kept = Self::trimmed(&extents, needed);
        if kept == extents {
            // Same blocks: only the length changes.
            inode.size = len;
            self.put_inode(inode);
            return Ok(());
        }
        let index = self.allocate_index(kept.len())?;
        Self::free_tail(&mut self.allocator, &mut extents, needed)?;
        // Bytes past `len` in the last kept block stay on disk; a later growth
        // zero-fills from the old size (`write_content`), so they never reappear.
        inode.size = len;
        self.store_extents(&mut inode, &kept, index)?;
        self.put_inode(inode);
        Ok(())
    }

    /// `extents` cut to the first `needed` logical blocks.
    fn trimmed(extents: &[Extent], needed: u32) -> Vec<Extent> {
        extents
            .iter()
            .filter_map(|ext| {
                let keep = needed
                    .saturating_sub(ext.logical_block)
                    .min(ext.block_count);
                (keep != 0).then_some(Extent {
                    block_count: keep,
                    ..*ext
                })
            })
            .collect()
    }

    /// Free the data blocks of `extents` past logical block `needed` and cut
    /// the list to match [`Self::trimmed`].
    fn free_tail(
        allocator: &mut BitmapAllocator,
        extents: &mut Vec<Extent>,
        needed: u32,
    ) -> Result<(), FsError> {
        for ext in extents.iter_mut() {
            let keep = needed
                .saturating_sub(ext.logical_block)
                .min(ext.block_count);
            for b in keep..ext.block_count {
                allocator.free_block(ext.physical_block + b as u64)?;
            }
            ext.block_count = keep;
        }
        extents.retain(|e| e.block_count != 0);
        Ok(())
    }

    fn write_content(
        &mut self,
        mut inode: InodeRecord,
        offset: u64,
        end: u64,
        data: &[u8],
        replace: bool,
    ) -> Result<usize, FsError> {
        if !inode.is_file() {
            return Err(FsError::IsADirectory);
        }
        if !replace && data.is_empty() {
            return Ok(0);
        }
        let size = if replace { end } else { inode.size.max(end) };
        let needed =
            u32::try_from(size.div_ceil(BLOCK_SIZE as u64)).map_err(|_| FsError::InvalidOffset)?;
        if needed as u64 > self.active_sb.total_blocks {
            return Err(FsError::NoSpace);
        }
        let was_inline = inode.is_inline();
        let old_size = if replace { 0 } else { inode.size };
        let mut extents = if was_inline {
            Vec::new()
        } else {
            self.read_extents(&inode)?
        };
        let original = extents.clone();
        if size <= INODE_PAYLOAD_SIZE as u64 && (replace || was_inline) {
            for ext in &extents {
                for b in 0..ext.block_count {
                    self.allocator.free_block(ext.physical_block + b as u64)?;
                }
            }
            let old_index = index_block_list(&inode);
            if replace {
                inode.payload.fill(0);
            } else if offset > inode.size {
                inode.payload[inode.size as usize..offset as usize].fill(0);
            }
            inode.payload[offset as usize..end as usize].copy_from_slice(data);
            inode.payload[size as usize..].fill(0);
            inode.size = size;
            inode.inline_size = size as u32;
            inode.extent_count = 0;
            inode.flags = INODE_FLAG_INLINE;
            self.release_cow_blocks(inode.inode_num, &old_index)?;
            self.put_inode(inode);
            return Ok(data.len());
        }
        let current = extents
            .last()
            .map_or(0, |e| e.logical_block + e.block_count);
        if needed > current && (needed - current) as u64 > self.allocator.free_block_count() {
            return Err(FsError::NoSpace);
        }
        for logical in current..needed {
            let physical = match extents.last() {
                Some(last) => self
                    .allocator
                    .allocate_block_at_or_first(last.physical_block + last.block_count as u64)?,
                None => self.allocator.allocate_block()?,
            };
            if let Some(last) = extents.last_mut() {
                if last.physical_block + last.block_count as u64 == physical {
                    last.block_count = last
                        .block_count
                        .checked_add(1)
                        .ok_or(FsError::InvalidOffset)?;
                    continue;
                }
            }
            if extents.len() == Extent::INDEXED_MAX {
                return Err(FsError::NoSpace);
            }
            extents.push(Extent {
                logical_block: logical,
                block_count: 1,
                physical_block: physical,
            });
        }
        // Index blocks are taken (and a refusal happens) before any data write;
        // a mapping that did not change keeps its blocks.
        let kept = Self::trimmed(&extents, needed);
        let index = if was_inline || kept != original {
            Some(self.allocate_index(kept.len())?)
        } else {
            None
        };
        // Tail retirement is immediate; crash-preserving retirement is out of scope.
        if replace {
            Self::free_tail(&mut self.allocator, &mut extents, needed)?;
        }
        // Include gap blocks and block zero during inline-to-extent conversion.
        let first = if was_inline {
            0
        } else {
            offset.min(old_size) / BLOCK_SIZE as u64
        };
        for logical in first..end.div_ceil(BLOCK_SIZE as u64) {
            let start = logical * BLOCK_SIZE as u64;
            let stop = start + BLOCK_SIZE as u64;
            let mut block = [0u8; BLOCK_SIZE];
            let physical = Self::extent_block(&extents, logical as u32)?;
            let preserved_end = old_size.min(stop);
            if was_inline && logical == 0 && old_size != 0 {
                block[..old_size as usize].copy_from_slice(&inode.payload[..old_size as usize]);
            } else if !was_inline && start < old_size && (offset > start || end < preserved_end) {
                self.disk.read_block(physical, &mut block)?;
            }
            if end > old_size {
                let gap_start = old_size.max(start);
                let gap_end = offset.min(stop);
                if gap_start < gap_end {
                    block[(gap_start - start) as usize..(gap_end - start) as usize].fill(0);
                }
            }
            let copy_start = offset.max(start);
            let copy_end = end.min(stop);
            if copy_start < copy_end {
                let source = (copy_start - offset) as usize;
                let count = (copy_end - copy_start) as usize;
                block[(copy_start - start) as usize..(copy_end - start) as usize]
                    .copy_from_slice(&data[source..source + count]);
            }
            self.disk.write_block(physical, &block)?;
        }
        inode.flags &= !INODE_FLAG_INLINE;
        inode.inline_size = 0;
        inode.size = size;
        if let Some(index) = index {
            self.store_extents(&mut inode, &extents, index)?;
        }
        self.put_inode(inode);
        Ok(data.len())
    }

    /// Physical block of `logical` in a validated (logically contiguous) list.
    fn extent_block(extents: &[Extent], logical: u32) -> Result<u64, FsError> {
        let i = extents.partition_point(|e| e.logical_block <= logical);
        i.checked_sub(1)
            .and_then(|i| extents.get(i))
            .filter(|e| logical - e.logical_block < e.block_count)
            .map(|e| e.physical_block + (logical - e.logical_block) as u64)
            .ok_or(FsError::Corrupted)
    }

    /// List directory contents: returns vector of `(entry_name, is_dir, size)`.
    /// A symbolic link lists as a non-directory (see [`Self::list_entries`]).
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<(String, bool, u64)>, FsError> {
        Ok(self
            .list_entries(path)?
            .into_iter()
            .map(|(name, mode, size)| (name, mode == INODE_MODE_DIR, size))
            .collect())
    }

    /// List directory contents with each entry's inode mode:
    /// `(entry_name, mode, size)`.
    pub fn list_entries(&mut self, path: &str) -> Result<Vec<(String, u16, u64)>, FsError> {
        let inode = self.lookup(path)?;
        if !inode.is_dir() {
            return Err(FsError::NotADirectory);
        }

        let entries = self.dir_entries(&inode)?;
        let mut res = Vec::new();

        for e in entries {
            let child_inode = self.get_inode(e.inode_num)?;
            if u16::from(e.file_type) != child_inode.mode {
                return Err(FsError::Corrupted);
            }
            res.push((
                e.name_as_str().to_string(),
                child_inode.mode,
                child_inode.size,
            ));
        }

        Ok(res)
    }

    /// Unlink (delete) a regular file or a symbolic link.
    pub fn unlink(&mut self, path: &str) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let trimmed = path.trim_matches('/');
        let (parent_path, leaf_name) = match trimmed.rfind('/') {
            Some(pos) => (&trimmed[..pos], &trimmed[pos + 1..]),
            None => ("", trimmed),
        };

        let child_inode = self.lookup(trimmed)?;
        if child_inode.is_dir() {
            return Err(FsError::IsADirectory);
        }

        let mut parent_inode = self.lookup(parent_path)?;
        if !parent_inode.is_dir() {
            return Err(FsError::NotADirectory);
        }

        self.dir_remove(&mut parent_inode, leaf_name)?;

        if !child_inode.is_inline() {
            let extents = self.read_extents(&child_inode)?;
            for ext in extents {
                for b in 0..ext.block_count {
                    self.allocator.free_block(ext.physical_block + b as u64)?;
                }
            }
            self.release_cow_blocks(child_inode.inode_num, &index_block_list(&child_inode))?;
        }

        self.put_inode(parent_inode);
        self.retire_inode(child_inode);
        Ok(())
    }

    /// Remove an EMPTY directory at `path`.
    pub fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let trimmed = path.trim_matches('/');
        let (parent_path, leaf_name) = match trimmed.rfind('/') {
            Some(pos) => (&trimmed[..pos], &trimmed[pos + 1..]),
            None => ("", trimmed),
        };

        let child_inode = self.lookup(trimmed)?;
        if !child_inode.is_dir() {
            return Err(FsError::NotADirectory);
        }

        if Self::dir_len(&child_inode) > 0 {
            return Err(FsError::AlreadyExists); // Directory not empty
        }

        let mut parent_inode = self.lookup(parent_path)?;
        if !parent_inode.is_dir() {
            return Err(FsError::NotADirectory);
        }

        self.dir_remove(&mut parent_inode, leaf_name)?;

        self.put_inode(parent_inode);
        self.retire_inode(child_inode);
        Ok(())
    }
    /// Atomic non-replacing rename of a file or a directory from `old_path` to
    /// `new_path`. A directory moves with its whole subtree (entries name inodes,
    /// there is no `..` to rewrite); moving it into itself or below is refused
    /// (`InvalidName`), as is the root.
    pub fn rename(&mut self, old_path: &str, new_path: &str) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let old_trimmed = old_path.trim_matches('/');
        let new_trimmed = new_path.trim_matches('/');

        if old_trimmed.is_empty() || new_trimmed.is_empty() {
            return Err(FsError::InvalidName);
        }

        let old_inode = self.lookup(old_trimmed)?;
        let components = |path: &'_ str| -> Vec<String> {
            path.split('/')
                .filter(|part| !part.is_empty())
                .map(String::from)
                .collect()
        };
        let (old_parts, new_parts) = (components(old_trimmed), components(new_trimmed));
        if old_parts == new_parts {
            return Ok(());
        }
        if old_inode.is_dir() && new_parts.starts_with(&old_parts) {
            return Err(FsError::InvalidName);
        }
        let file_type = old_inode.mode as u8;

        // Check target does not exist
        match self.lookup(new_trimmed) {
            Ok(_) => return Err(FsError::AlreadyExists),
            Err(FsError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let (old_parent_path, old_leaf) = match old_trimmed.rfind('/') {
            Some(pos) => (&old_trimmed[..pos], &old_trimmed[pos + 1..]),
            None => ("", old_trimmed),
        };

        let (new_parent_path, new_leaf) = match new_trimmed.rfind('/') {
            Some(pos) => (&new_trimmed[..pos], &new_trimmed[pos + 1..]),
            None => ("", new_trimmed),
        };

        let mut old_parent = self.lookup(old_parent_path)?;
        let mut new_parent = self.lookup(new_parent_path)?;
        if !old_parent.is_dir() || !new_parent.is_dir() {
            return Err(FsError::NotADirectory);
        }
        // Insertion independently refuses duplicates, including equivalent path spellings.
        if self.dir_find(&new_parent, new_leaf)?.is_some() {
            return Err(FsError::AlreadyExists);
        }
        let new_entry = DirEntryRecord::new(old_inode.inode_num, file_type, new_leaf)
            .ok_or(FsError::InvalidName)?;
        self.dir_remove(&mut old_parent, old_leaf)?;
        if old_parent.inode_num == new_parent.inode_num {
            self.dir_insert(&mut old_parent, new_entry)?;
            self.put_inode(old_parent);
        } else {
            self.dir_insert(&mut new_parent, new_entry)?;
            self.put_inode(old_parent);
            self.put_inode(new_parent);
        }

        Ok(())
    }

    /// Publish regular file `src` at `dst` only if `dst` still matches `expect`.
    ///
    /// Checked and applied in memory as one step; the caller's next `sync` publishes
    /// it in one superblock flip. On `Conflict` nothing is staged. A replaced
    /// destination's inode is retired and its blocks freed. Not crash-preservation proof.
    pub fn rename_replace_if(
        &mut self,
        src: &str,
        dst: &str,
        expect: Expect,
    ) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let src = src.trim_matches('/');
        let dst = dst.trim_matches('/');
        if src.is_empty() || dst.is_empty() {
            return Err(FsError::InvalidName);
        }
        let src_inode = self.lookup(src)?;
        if !src_inode.is_file() {
            return Err(FsError::IsADirectory);
        }
        let current = match self.lookup(dst) {
            Ok(inode) => Some(inode),
            Err(FsError::NotFound) => None,
            Err(error) => return Err(error),
        };
        let matches = match (expect, &current) {
            (Expect::Absent, None) => true,
            (
                Expect::Present {
                    inode_num,
                    generation,
                },
                Some(found),
            ) => found.is_file() && found.inode_num == inode_num && found.generation == generation,
            _ => false,
        };
        if !matches {
            return Err(FsError::Conflict);
        }
        if src_inode.inode_num == current.map_or(0, |c| c.inode_num) {
            return Err(FsError::Conflict);
        }
        let Some(old) = current else {
            return self.rename(src, dst);
        };
        let (src_parent_path, src_leaf) = split_parent(src);
        let (dst_parent_path, dst_leaf) = split_parent(dst);
        let new_entry =
            DirEntryRecord::new(src_inode.inode_num, 1, dst_leaf).ok_or(FsError::InvalidName)?;
        let old_extents = if old.is_inline() {
            Vec::new()
        } else {
            self.read_extents(&old)?
        };
        let mut src_parent = self.lookup(src_parent_path)?;
        let mut dst_parent = self.lookup(dst_parent_path)?;
        let same = src_parent.inode_num == dst_parent.inode_num;
        // Edit payload copies first; nothing is staged until every step succeeded.
        self.dir_remove(&mut src_parent, src_leaf)?;
        if same {
            self.dir_remove(&mut src_parent, dst_leaf)?;
            self.dir_insert(&mut src_parent, new_entry)?;
        } else {
            self.dir_remove(&mut dst_parent, dst_leaf)?;
            self.dir_insert(&mut dst_parent, new_entry)?;
        }
        for ext in old_extents {
            for b in 0..ext.block_count {
                self.allocator.free_block(ext.physical_block + b as u64)?;
            }
        }
        self.release_cow_blocks(old.inode_num, &index_block_list(&old))?;
        self.put_inode(src_parent);
        if !same {
            self.put_inode(dst_parent);
        }
        self.retire_inode(old);
        Ok(())
    }

    /// Publish metadata through the two existing barriers. This is not crash-preservation proof.
    pub fn sync(&mut self) -> Result<(), FsError> {
        self.ensure_mutable()?;
        let mut new_sb = self.active_sb;
        new_sb.sequence = new_sb.sequence.checked_add(1).ok_or(FsError::NoSpace)?;
        let released = self.released_cow_blocks()?;

        if !self.dirty_inodes.is_empty() {
            // Group dirty inodes by table block slot (each slot covers 8 inodes)
            let mut slots: BTreeMap<usize, Vec<(usize, InodeRecord)>> = BTreeMap::new();
            for (&inode_num, record) in &mut self.dirty_inodes {
                let slot = ((inode_num - 1) / (INODES_PER_BLOCK as u64)) as usize;
                let idx = ((inode_num - 1) % (INODES_PER_BLOCK as u64)) as usize;
                record.update_checksum();
                slots.entry(slot).or_default().push((idx, *record));
            }

            for (slot, records) in slots {
                if slot >= new_sb.inode_blocks.len() {
                    return Err(FsError::NoSpace);
                }
                let old_block = new_sb.inode_blocks[slot];
                let new_block = self.allocator.allocate_block_from_end()?;

                let mut block_buf = [0u8; BLOCK_SIZE];
                if old_block != 0 {
                    self.disk.read_block(old_block, &mut block_buf)?;
                }

                for (idx, record) in records {
                    let offset = idx * INODE_SIZE;
                    block_buf[offset..offset + INODE_SIZE].copy_from_slice(&record.to_bytes());
                }

                self.disk.write_block(new_block, &block_buf)?;

                if old_block != 0 {
                    self.allocator.free_block(old_block)?;
                }
                new_sb.inode_blocks[slot] = new_block;
            }

            self.dirty_inodes.clear();
        }

        new_sb.root_inode_block = new_sb.inode_blocks[0];

        // Save allocator bitmap changes
        self.allocator.save_to_disk(&mut self.disk)?;
        self.disk.flush()?;

        // Prepare new Superblock with incremented sequence
        new_sb.free_block_count = self.allocator.free_block_count();
        new_sb.update_checksum();

        // Alternate slot: 0 -> write to slot 1 (B); 1 -> write to slot 0 (A)
        let target_slot = 1 - self.active_slot;
        let target_block = if target_slot == 0 {
            SUPERBLOCK_A_BLOCK
        } else {
            SUPERBLOCK_B_BLOCK
        };

        self.disk.write_block(target_block, &new_sb.to_bytes())?;
        self.disk.flush()?;

        self.active_sb = new_sb;
        self.active_slot = target_slot;
        // The new superblock no longer reaches replaced directory and extent
        // index blocks; the bitmap records their release at the next sync.
        for block in released {
            self.allocator.free_block(block)?;
        }
        Ok(())
    }

    /// Durable commit (D03 `CommittedDurable`): publish so that the new state survives
    /// power loss, and before return a cut leaves the old or the new state whole.
    ///
    /// Skeleton only. This engine cannot give that guarantee (see the crate note and
    /// `.agents/261025-cellosfs-crash-safety/plan.md`), so it always refuses and
    /// writes nothing. Callers keep using [`Self::sync`] and report `Committed`.
    pub fn sync_durable(&mut self) -> Result<(), DurabilityUnavailable> {
        Err(DurabilityUnavailable)
    }
}

/// A durable commit cannot be acknowledged by this filesystem (see
/// `.agents/261025-cellosfs-crash-safety/plan.md`). Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurabilityUnavailable;

/// Expected destination state for [`CellosFs::rename_replace_if`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    Absent,
    Present { inode_num: u64, generation: u64 },
}

#[cfg(not(all(feature = "g2-cow-experiment", not(target_os = "none"))))]
fn split_parent(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(pos) => (&path[..pos], &path[pos + 1..]),
        None => ("", path),
    }
}

/// The default-off host experiment preserves the existing library interface.
#[cfg(all(feature = "g2-cow-experiment", not(target_os = "none")))]
pub struct CellosFs<D: BlockDevice> {
    inner: crate::cow_experiment::Cow<D>,
}

#[cfg(all(feature = "g2-cow-experiment", not(target_os = "none")))]
impl<D: BlockDevice> CellosFs<D> {
    pub fn format(disk: D, total_blocks: u64) -> Result<Self, FsError> {
        crate::cow_experiment::Cow::format(disk, total_blocks).map(|inner| Self { inner })
    }
    pub fn open(disk: D) -> Result<Self, FsError> {
        crate::cow_experiment::Cow::open(disk).map(|inner| Self { inner })
    }
    pub fn superblock(&self) -> &Superblock {
        self.inner.superblock()
    }
    pub fn free_blocks(&self) -> u64 {
        self.inner.free_blocks()
    }
    pub fn into_disk(self) -> D {
        self.inner.into_disk()
    }
    /// The experiment keeps no times.
    pub fn set_now(&mut self, _now_ns: u64) {}
    /// The experiment keeps no times: refused before any change.
    pub fn set_mtime(&mut self, path: &str, _mtime_ns: u64) -> Result<(), FsError> {
        self.inner.lookup(path)?;
        Err(FsError::InvalidName)
    }
    /// The experiment keeps no permission bits: refused before any change.
    pub fn set_perm(&mut self, path: &str, _perm: u16) -> Result<(), FsError> {
        self.inner.lookup(path)?;
        Err(FsError::InvalidName)
    }
    pub fn lookup(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        self.inner.lookup(path)
    }
    pub fn create_file(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        self.inner.create(path, INODE_MODE_FILE)
    }
    pub fn create_dir(&mut self, path: &str) -> Result<InodeRecord, FsError> {
        self.inner.create(path, INODE_MODE_DIR)
    }
    pub fn read_file(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.inner.read_file(path, offset, buf)
    }
    pub fn validate_write_range(offset: u64, length: usize) -> Result<u64, FsError> {
        let end = offset
            .checked_add(u64::try_from(length).map_err(|_| FsError::InvalidOffset)?)
            .ok_or(FsError::InvalidOffset)?;
        if end > u32::MAX as u64 * BLOCK_SIZE as u64 {
            return Err(FsError::InvalidOffset);
        }
        Ok(end)
    }
    pub fn write_file(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.inner.write_file(path, offset, data, false)
    }
    pub fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.inner.write_file(path, 0, data, true)
    }
    /// The experiment rewrites the whole candidate on every write, so a cut
    /// re-writes the kept prefix and a growth appends zeros.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<(), FsError> {
        Self::validate_write_range(len, 0)?;
        let inode = self.inner.lookup(path)?;
        if !inode.is_file() {
            return Err(FsError::IsADirectory);
        }
        let size = inode.size;
        if len == size {
            return Ok(());
        }
        if len > size {
            let gap = usize::try_from(len - size).map_err(|_| FsError::InvalidOffset)?;
            return self
                .write_file(path, size, &alloc::vec![0; gap])
                .map(|_| ());
        }
        let mut head = alloc::vec![0u8; len as usize];
        if self.inner.read_file(path, 0, &mut head)? != head.len() {
            return Err(FsError::Corrupted);
        }
        self.replace_file(path, &head).map(|_| ())
    }
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<(String, bool, u64)>, FsError> {
        self.inner.list_dir(path)
    }
    pub fn list_entries(&mut self, path: &str) -> Result<Vec<(String, u16, u64)>, FsError> {
        Ok(self
            .inner
            .list_dir(path)?
            .into_iter()
            .map(|(name, dir, size)| {
                (
                    name,
                    if dir { INODE_MODE_DIR } else { INODE_MODE_FILE },
                    size,
                )
            })
            .collect())
    }
    /// The experiment's layout has no link mode: refused before any change.
    pub fn create_symlink(&mut self, _path: &str, _target: &str) -> Result<InodeRecord, FsError> {
        Err(FsError::InvalidName)
    }
    /// No entry of the experiment is a link.
    pub fn read_link(&mut self, path: &str) -> Result<String, FsError> {
        self.inner.lookup(path)?;
        Err(FsError::InvalidName)
    }
    pub fn unlink(&mut self, path: &str) -> Result<(), FsError> {
        self.inner.remove(path, false)
    }
    pub fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        self.inner.remove(path, true)
    }
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), FsError> {
        self.inner.rename(old, new)
    }
    pub fn sync(&mut self) -> Result<(), FsError> {
        self.inner.sync()
    }
    /// See the default engine: the experiment is not a production durability proof.
    pub fn sync_durable(&mut self) -> Result<(), DurabilityUnavailable> {
        Err(DurabilityUnavailable)
    }
}
