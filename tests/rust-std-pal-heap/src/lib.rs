//! Host tests for the rust-std PAL heap, compiled from the patch (see build.rs).
#![cfg(test)]

include!(concat!(env!("OUT_DIR"), "/hole_list_mod.rs"));

use hole_list::{FreeError, HoleList, MIN_BLOCK};
use std::alloc::{Layout, alloc_zeroed, dealloc};

const REGION: usize = 256 * 1024;

/// A heap over a fresh 4 KiB-aligned region, freed on drop.
struct Arena {
    list: HoleList,
    base: *mut u8,
    layout: Layout,
}

impl Arena {
    fn new(size: usize) -> Arena {
        let layout = Layout::from_size_align(size, 4096).unwrap();
        // SAFETY: non-zero size.
        let base = unsafe { alloc_zeroed(layout) };
        assert!(!base.is_null());
        let mut list = HoleList::empty();
        // SAFETY: the region is fresh, writable and outlives `list`.
        unsafe { list.init(base, size) };
        Arena { list, base, layout }
    }

    fn contains(&self, ptr: *mut u8, size: usize) -> bool {
        let (start, end) = (self.base as usize, self.base as usize + self.layout.size());
        ptr as usize >= start && ptr as usize + size <= end
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` with this layout.
        unsafe { dealloc(self.base, self.layout) };
    }
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

/// Deterministic xorshift64 for test orders and sizes.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn freeing_everything_in_any_order_restores_one_hole() {
    let mut arena = Arena::new(REGION);
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..20 {
        let mut live = Vec::new();
        loop {
            let size = 1 + (rng.next() % 700) as usize;
            let align = 1usize << (rng.next() % 7);
            let l = layout(size, align);
            let p = arena.list.allocate(l);
            if p.is_null() {
                break;
            }
            assert_eq!(p as usize % align, 0, "round {round}: misaligned block");
            assert!(arena.contains(p, size));
            // Fill so an overlap with another block or a header would be caught on free.
            unsafe { p.write_bytes(0xA5, size) };
            live.push((p, l));
        }
        assert!(
            live.len() > 100,
            "round {round}: only {} blocks fit",
            live.len()
        );
        while !live.is_empty() {
            let i = (rng.next() % live.len() as u64) as usize;
            let (p, l) = live.swap_remove(i);
            assert_eq!(unsafe { arena.list.deallocate(p, l) }, Ok(()));
        }
        // Full coalescing: the whole region is one hole again.
        let whole = arena.list.allocate(layout(REGION, 16));
        assert_eq!(whole, arena.base, "round {round}: region not coalesced");
        assert_eq!(
            unsafe { arena.list.deallocate(whole, layout(REGION, 16)) },
            Ok(())
        );
    }
}

#[test]
fn blocks_never_overlap_and_honour_large_alignments() {
    let mut arena = Arena::new(REGION);
    let mut blocks = Vec::new();
    for align in [1, 8, 16, 64, 256, 4096] {
        for size in [1, 15, 16, 17, 100, 4096] {
            let l = layout(size, align);
            let p = arena.list.allocate(l);
            assert!(!p.is_null());
            assert_eq!(p as usize % align, 0);
            blocks.push((p as usize, size.max(MIN_BLOCK), l));
        }
    }
    let mut spans: Vec<_> = blocks.iter().map(|&(p, s, _)| (p, p + s)).collect();
    spans.sort();
    assert!(spans.windows(2).all(|w| w[0].1 <= w[1].0), "blocks overlap");
    for (p, _, l) in blocks {
        assert_eq!(unsafe { arena.list.deallocate(p as *mut u8, l) }, Ok(()));
    }
    assert_eq!(arena.list.allocate(layout(REGION, 16)), arena.base);
}

#[test]
fn exhaustion_returns_null_and_a_free_makes_room() {
    let mut arena = Arena::new(4096);
    let l = layout(1024, 16);
    let blocks: Vec<_> = (0..4).map(|_| arena.list.allocate(l)).collect();
    assert!(blocks.iter().all(|p| !p.is_null()));
    assert!(arena.list.allocate(l).is_null());
    assert!(
        arena
            .list
            .allocate(layout(isize::MAX as usize - 64, 16))
            .is_null()
    );
    assert_eq!(unsafe { arena.list.deallocate(blocks[2], l) }, Ok(()));
    assert_eq!(arena.list.allocate(l), blocks[2]);
}

#[test]
fn bad_frees_are_refused_without_changing_the_heap() {
    let mut arena = Arena::new(4096);
    let l = layout(64, 16);
    let a = arena.list.allocate(l);
    let b = arena.list.allocate(l);
    assert_eq!(unsafe { arena.list.deallocate(a, l) }, Ok(()));
    // Double free, a free overlapping the hole `a` left, and a foreign pointer.
    assert_eq!(
        unsafe { arena.list.deallocate(a, l) },
        Err(FreeError::Overlap)
    );
    assert_eq!(
        unsafe { arena.list.deallocate(b, layout(4000, 16)) },
        Err(FreeError::Overlap)
    );
    let mut outside = [0u64; 8];
    assert_eq!(
        unsafe { arena.list.deallocate(outside.as_mut_ptr().cast(), l) },
        Err(FreeError::OutOfRange)
    );
    assert_eq!(unsafe { arena.list.deallocate(b, l) }, Ok(()));
    assert_eq!(arena.list.allocate(layout(4096, 16)), arena.base);
}

#[test]
fn a_region_the_list_cannot_use_is_refused() {
    let arena = Arena::new(4096);
    for (offset, size) in [(8, 4000), (0, 4000 + 8), (0, 8), (0, 0)] {
        let mut list = HoleList::empty();
        unsafe { list.init(arena.base.wrapping_add(offset), size) };
        assert!(
            list.allocate(layout(16, 16)).is_null(),
            "offset {offset} size {size}"
        );
    }
}
