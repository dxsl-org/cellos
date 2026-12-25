// SPDX-License-Identifier: MPL-2.0
//! Extent-indexed anonymous virtual-memory window for Tier-2 private roots
//! (`AnonMemory = 440`, CP1 D-M13/D-M14).

#![cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Start of the 64 GiB Tier-2 anonymous window (192 GiB, above PIE slots).
pub const ANON_WINDOW_START: usize = 0x30_0000_0000;
/// Exclusive end of the 64 GiB Tier-2 anonymous window (256 GiB = `USER_LIMIT`).
pub const ANON_WINDOW_END: usize = 0x40_0000_0000;
/// Maximum distinct anonymous extents per private root (bounds kernel metadata).
pub const MAX_ANON_EXTENTS: usize = 1024;

/// Protection state recorded for an anonymous extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnonProt {
    /// `PROT_NONE`: reserved VA or contents-preserving downgraded pages.
    None,
    /// `PROT_READ`: user-readable, non-writable, non-executable.
    Read,
    /// `PROT_READ | PROT_WRITE`: user read-write, non-executable.
    ReadWrite,
}

impl AnonProt {
    #[inline]
    pub const fn from_rw(read: bool, write: bool) -> Self {
        match (read, write) {
            (false, _) => Self::None,
            (true, false) => Self::Read,
            (true, true) => Self::ReadWrite,
        }
    }

    #[inline]
    pub const fn readable(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite)
    }

    #[inline]
    pub const fn writable(self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

/// One contiguous range of uniform protection inside `[ANON_WINDOW_START, ANON_WINDOW_END)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnonExtent {
    pub start: usize,
    pub len: usize,
    pub prot: AnonProt,
}

impl AnonExtent {
    #[inline]
    pub const fn end(self) -> usize {
        self.start + self.len
    }
}

/// Per-`AddressSpace` anonymous VA extent table and pending-invalidation ranges.
#[derive(Debug, Default)]
pub struct AnonWindow {
    extents: BTreeMap<usize, AnonExtent>,
    /// Ranges `[start, end)` whose TLB tag invalidation was unacknowledged.
    pending_invalidation: Vec<(usize, usize)>,
}

impl AnonWindow {
    pub const fn new() -> Self {
        Self {
            extents: BTreeMap::new(),
            pending_invalidation: Vec::new(),
        }
    }

    /// True if `[start, start + len)` lies completely inside the anonymous window.
    #[inline]
    pub fn in_window(start: usize, len: usize) -> bool {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        len > 0 && start >= ANON_WINDOW_START && end <= ANON_WINDOW_END
    }

    /// Look up the protection of page-aligned `page_va` in O(log N).
    pub fn lookup_page(&self, page_va: usize) -> Option<AnonProt> {
        let (&_, ext) = self.extents.range(..=page_va).next_back()?;
        if page_va < ext.end() {
            Some(ext.prot)
        } else {
            None
        }
    }

    /// True when `[start, end)` overlaps any unconfirmed-invalidation range.
    pub fn overlaps_pending(&self, start: usize, end: usize) -> bool {
        self.pending_invalidation
            .iter()
            .any(|&(p_start, p_end)| start < p_end && p_start < end)
    }

    /// Record a range whose TLB shootdown was unacknowledged so VA reuse is blocked.
    #[allow(dead_code)]
    pub fn mark_pending_invalidation(&mut self, start: usize, end: usize) {
        if start < end {
            self.pending_invalidation.push((start, end));
        }
    }

    /// Forget pending ranges once a fresh tag invalidation succeeds.
    #[allow(dead_code)]
    pub fn clear_pending_invalidation(&mut self) {
        self.pending_invalidation.clear();
    }

    /// True iff every byte in `[start, end)` is covered by existing anonymous extents
    /// (with no unmapped holes). Required by `ANON_PROTECT`.
    pub fn fully_covered(&self, start: usize, end: usize) -> bool {
        if start >= end || start < ANON_WINDOW_START || end > ANON_WINDOW_END {
            return false;
        }
        let mut cursor = start;
        while cursor < end {
            let Some((&_, ext)) = self.extents.range(..=cursor).next_back() else {
                return false;
            };
            if cursor >= ext.end() {
                return false;
            }
            cursor = ext.end().min(end);
        }
        true
    }

    /// True if any existing extent overlapping `[start, end)` has readable permissions.
    #[allow(dead_code)]
    pub fn any_readable_in_range(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        if let Some((_, ext)) = self.extents.range(..start).next_back() {
            if ext.end() > start && ext.prot.readable() {
                return true;
            }
        }
        self.extents
            .range(start..end)
            .any(|(_, ext)| ext.prot.readable())
    }

    /// True if any existing extent overlaps `[start, end)` (including `PROT_NONE`).
    #[allow(dead_code)]
    pub fn any_overlap(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        if let Some((_, ext)) = self.extents.range(..start).next_back() {
            if ext.end() > start {
                return true;
            }
        }
        self.extents.range(start..end).next().is_some()
    }

    /// Non-mutating check of whether `apply_range(start, len, new_prot)` fits within
    /// `MAX_ANON_EXTENTS`.
    #[allow(dead_code)]
    pub fn can_apply_range(&self, start: usize, len: usize, new_prot: Option<AnonProt>) -> bool {
        if !Self::in_window(start, len) {
            return false;
        }
        let end = start + len;
        let mut overlap_count = 0usize;
        let mut left_prot: Option<AnonProt> = None;
        let mut right_prot: Option<AnonProt> = None;
        if let Some((_, ext)) = self.extents.range(..start).next_back() {
            if ext.end() > start {
                overlap_count += 1;
                left_prot = Some(ext.prot);
                if ext.end() > end {
                    right_prot = Some(ext.prot);
                }
            }
        }
        for (_, ext) in self.extents.range(start..end) {
            overlap_count += 1;
            if ext.end() > end {
                right_prot = Some(ext.prot);
            }
        }
        let added = usize::from(left_prot.is_some())
            + usize::from(right_prot.is_some())
            + usize::from(new_prot.is_some());
        let resulting = self.extents.len() - overlap_count + added;
        if resulting <= MAX_ANON_EXTENTS {
            return true;
        }
        let mut merges = 0usize;
        if let Some(p) = new_prot {
            let left_matches = match left_prot {
                Some(l) => l == p,
                None => self
                    .extents
                    .range(..start)
                    .next_back()
                    .is_some_and(|(_, e)| e.end() == start && e.prot == p),
            };
            let right_matches = match right_prot {
                Some(r) => r == p,
                None => self.extents.get(&end).is_some_and(|e| e.prot == p),
            };
            merges = usize::from(left_matches) + usize::from(right_matches);
        }
        resulting.saturating_sub(merges) <= MAX_ANON_EXTENTS
    }

    /// Lowest-fit free VA of length `len` inside `[ANON_WINDOW_START, ANON_WINDOW_END)`
    /// avoiding all live extents and pending-invalidation ranges.
    pub fn find_free(&self, len: usize) -> Option<usize> {
        if len == 0 || len > ANON_WINDOW_END - ANON_WINDOW_START {
            return None;
        }
        let mut cursor = ANON_WINDOW_START;
        loop {
            let candidate_end = cursor.checked_add(len)?;
            if candidate_end > ANON_WINDOW_END {
                return None;
            }
            let mut blocked_until: Option<usize> = None;

            // Check any live extent overlapping [cursor, candidate_end).
            if let Some((&_, prev)) = self.extents.range(..=cursor).next_back() {
                if prev.end() > cursor {
                    blocked_until = Some(prev.end());
                }
            }
            if blocked_until.is_none() {
                if let Some((&_, next)) = self.extents.range(cursor..candidate_end).next() {
                    blocked_until = Some(next.end());
                }
            }

            // Check any pending-invalidation range overlapping [cursor, candidate_end).
            for &(p_start, p_end) in &self.pending_invalidation {
                if cursor < p_end && p_start < candidate_end {
                    blocked_until = Some(blocked_until.map_or(p_end, |b| b.max(p_end)));
                }
            }

            match blocked_until {
                Some(next_cursor) => cursor = next_cursor,
                None => return Some(cursor),
            }
        }
    }

    /// Insert/replace `[start, start + len)` with `new_prot` (`Some`) or unmap it
    /// (`None`, ignoring holes), splitting overlapping extents and coalescing adjacent
    /// extents with identical protection. Enforces `MAX_ANON_EXTENTS` atomically.
    pub fn apply_range(
        &mut self,
        start: usize,
        len: usize,
        new_prot: Option<AnonProt>,
    ) -> Result<(), ()> {
        if !Self::in_window(start, len) {
            return Err(());
        }
        let end = start + len;

        // Collect all overlapping extents (including one starting before `start`).
        let mut overlapping = Vec::new();
        if let Some((&k, &ext)) = self.extents.range(..start).next_back() {
            if ext.end() > start {
                overlapping.push((k, ext));
            }
        }
        for (&k, &ext) in self.extents.range(start..end) {
            overlapping.push((k, ext));
        }

        // Compute left/right split remainders.
        let mut left_rem = None;
        let mut right_rem = None;
        for &(_, ext) in &overlapping {
            if ext.start < start {
                left_rem = Some(AnonExtent {
                    start: ext.start,
                    len: start - ext.start,
                    prot: ext.prot,
                });
            }
            if ext.end() > end {
                right_rem = Some(AnonExtent {
                    start: end,
                    len: ext.end() - end,
                    prot: ext.prot,
                });
            }
        }

        // Predict resulting count before mutating so MAX_ANON_EXTENTS never leaves
        // partial edits behind.
        let added = usize::from(left_rem.is_some())
            + usize::from(right_rem.is_some())
            + usize::from(new_prot.is_some());
        let resulting = self.extents.len() - overlapping.len() + added;
        if resulting > MAX_ANON_EXTENTS {
            // Check whether coalescing would bring it back within the cap.
            let mut merges = 0usize;
            if let Some(p) = new_prot {
                let left_matches = match left_rem {
                    Some(l) => l.prot == p,
                    None => self
                        .extents
                        .range(..start)
                        .next_back()
                        .is_some_and(|(_, e)| e.end() == start && e.prot == p),
                };
                let right_matches = match right_rem {
                    Some(r) => r.prot == p,
                    None => self.extents.get(&end).is_some_and(|e| e.prot == p),
                };
                merges = usize::from(left_matches) + usize::from(right_matches);
            }
            if resulting.saturating_sub(merges) > MAX_ANON_EXTENTS {
                return Err(());
            }
        }

        for (k, _) in overlapping {
            self.extents.remove(&k);
        }
        if let Some(l) = left_rem {
            self.extents.insert(l.start, l);
        }
        if let Some(r) = right_rem {
            self.extents.insert(r.start, r);
        }
        if let Some(prot) = new_prot {
            let mut merged_start = start;
            let mut merged_end = end;
            if let Some((&k, &prev)) = self.extents.range(..merged_start).next_back() {
                if prev.end() == merged_start && prev.prot == prot {
                    self.extents.remove(&k);
                    merged_start = prev.start;
                }
            }
            if let Some(&next) = self.extents.get(&merged_end) {
                if next.prot == prot {
                    self.extents.remove(&merged_end);
                    merged_end = next.end();
                }
            }
            self.extents.insert(
                merged_start,
                AnonExtent {
                    start: merged_start,
                    len: merged_end - merged_start,
                    prot,
                },
            );
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn extent_count(&self) -> usize {
        self.extents.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 4096;

    #[test]
    fn lowest_fit_and_reuse_after_unmap() {
        let mut w = AnonWindow::new();
        let a = w.find_free(4 * PAGE).unwrap();
        assert_eq!(a, ANON_WINDOW_START);
        w.apply_range(a, 4 * PAGE, Some(AnonProt::ReadWrite))
            .unwrap();

        let b = w.find_free(4 * PAGE).unwrap();
        assert_eq!(b, ANON_WINDOW_START + 4 * PAGE);
        w.apply_range(b, 4 * PAGE, Some(AnonProt::Read)).unwrap();
        assert_eq!(w.extent_count(), 2);

        // Unmap middle of `a` -> splits `a` into 2 extents; hole of 2 pages is reused.
        w.apply_range(a + PAGE, 2 * PAGE, None).unwrap();
        assert_eq!(w.extent_count(), 3);
        assert_eq!(w.lookup_page(a), Some(AnonProt::ReadWrite));
        assert_eq!(w.lookup_page(a + PAGE), None);
        assert_eq!(w.lookup_page(a + 3 * PAGE), Some(AnonProt::ReadWrite));

        let c = w.find_free(2 * PAGE).unwrap();
        assert_eq!(c, a + PAGE);
        w.apply_range(c, 2 * PAGE, Some(AnonProt::ReadWrite))
            .unwrap();
        // Coalesced back into one ReadWrite extent!
        assert_eq!(w.extent_count(), 2);
    }

    #[test]
    fn protect_splits_coalesces_and_checks_holes() {
        let mut w = AnonWindow::new();
        let base = w.find_free(8 * PAGE).unwrap();
        w.apply_range(base, 8 * PAGE, Some(AnonProt::None)).unwrap();
        assert!(w.fully_covered(base, base + 8 * PAGE));
        assert!(!w.fully_covered(base, base + 9 * PAGE));

        // Commit middle 4 pages RW.
        w.apply_range(base + 2 * PAGE, 4 * PAGE, Some(AnonProt::ReadWrite))
            .unwrap();
        assert_eq!(w.extent_count(), 3);
        assert_eq!(w.lookup_page(base + PAGE), Some(AnonProt::None));
        assert_eq!(w.lookup_page(base + 2 * PAGE), Some(AnonProt::ReadWrite));
        assert_eq!(w.lookup_page(base + 6 * PAGE), Some(AnonProt::None));

        // Unmap whole range including trailing unmapped pages (POSIX hole tolerance).
        w.apply_range(base, 12 * PAGE, None).unwrap();
        assert_eq!(w.extent_count(), 0);
        assert!(!w.fully_covered(base, base + PAGE));
    }

    #[test]
    fn pending_invalidation_blocks_reuse_until_cleared() {
        let mut w = AnonWindow::new();
        w.mark_pending_invalidation(ANON_WINDOW_START, ANON_WINDOW_START + 4 * PAGE);
        assert!(w.overlaps_pending(ANON_WINDOW_START + PAGE, ANON_WINDOW_START + 2 * PAGE));
        assert_eq!(w.find_free(2 * PAGE), Some(ANON_WINDOW_START + 4 * PAGE));
        w.clear_pending_invalidation();
        assert_eq!(w.find_free(2 * PAGE), Some(ANON_WINDOW_START));
    }

    #[test]
    fn max_extents_enforced_atomically() {
        let mut w = AnonWindow::new();
        for i in 0..MAX_ANON_EXTENTS {
            let va = ANON_WINDOW_START + i * 2 * PAGE;
            w.apply_range(va, PAGE, Some(AnonProt::ReadWrite)).unwrap();
        }
        assert_eq!(w.extent_count(), MAX_ANON_EXTENTS);
        let extra = ANON_WINDOW_START + MAX_ANON_EXTENTS * 2 * PAGE;
        assert!(w
            .apply_range(extra, PAGE, Some(AnonProt::ReadWrite))
            .is_err());
        assert_eq!(w.extent_count(), MAX_ANON_EXTENTS);
    }
}
