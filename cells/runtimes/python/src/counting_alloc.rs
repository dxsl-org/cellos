//! The cell's global allocator: the PAL heap (`System`), counted into
//! `monty_types::resource::LIVE_MEMORY` so Monty's `max_memory` is enforced.
//!
//! Monty raises `MemoryError` at its checkpoints once the count passes the soft
//! limit (`limits`). The hard limit is the link-time PAL heap itself: when it
//! cannot satisfy a request, the cell reports why and exits with
//! [`HARD_LIMIT_EXIT`] instead of returning null, which would reach the
//! allocation-error handler and end the cell as a fault.
//!
//! `monty-alloc` is not used: it reports through `io::stderr()` (UART only in
//! the PAL) and ends with `process::exit`/`abort` (a trapping instruction here).

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use monty_types::LIVE_MEMORY;

/// Exit status when the PAL heap is exhausted (128 + 9, the usual "killed").
pub const HARD_LIMIT_EXIT: usize = 137;

/// Why the cell ends at the hard limit.
pub const HARD_LIMIT_REASON: &str =
    "[monty] hard memory limit: the PAL heap is exhausted; exiting 137\n";

/// Where the reason goes; the UART when unset.
static REPORTER: OnceLock<fn(&str)> = OnceLock::new();

/// Send the hard-limit reason to `report` (e.g. the session's stderr) instead
/// of the UART. `report` runs inside the allocator with the heap exhausted: it
/// must not allocate. Set once, before the first run.
pub fn set_reporter(report: fn(&str)) {
    let _ = REPORTER.set(report);
}

/// `System`, counted. Install with `#[global_allocator]`.
pub struct Counting;

// SAFETY: every method forwards its arguments unchanged to `System` and only
// adds bookkeeping; a null result never reaches the caller (`exhausted`).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` comes from the caller unchanged.
        let ptr = unsafe { System.alloc(layout) };
        checked(ptr, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` comes from the caller unchanged.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        checked(ptr, layout.size())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_MEMORY.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from this allocator with this `layout`.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr`/`layout` describe a live block of this allocator.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if new_ptr.is_null() {
            exhausted();
        }
        // The old block is gone only on success, so the count moves only then.
        LIVE_MEMORY.fetch_sub(layout.size(), Ordering::Relaxed);
        LIVE_MEMORY.fetch_add(new_size, Ordering::Relaxed);
        new_ptr
    }
}

/// Count a successful allocation of `size` bytes, or end the cell on null.
fn checked(ptr: *mut u8, size: usize) -> *mut u8 {
    if ptr.is_null() {
        exhausted();
    }
    LIVE_MEMORY.fetch_add(size, Ordering::Relaxed);
    ptr
}

/// The PAL heap cannot satisfy a request: report it without allocating and end
/// the cell. Never returns.
#[cold]
#[inline(never)]
fn exhausted() -> ! {
    #[cfg(target_os = "cellos")]
    {
        match REPORTER.get() {
            Some(report) => report(HARD_LIMIT_REASON),
            None => ostd::io::print(HARD_LIMIT_REASON),
        }
        ostd::syscall::sys_exit(HARD_LIMIT_EXIT)
    }
    #[cfg(not(target_os = "cellos"))]
    std::process::exit(HARD_LIMIT_EXIT as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every path keeps the count exact: grow and shrink through `realloc`
    /// and zeroed blocks.
    #[test]
    fn the_live_count_returns_to_its_start_after_every_kind_of_call() {
        let before = LIVE_MEMORY.load(Ordering::Relaxed);
        let a = Layout::from_size_align(100, 8).unwrap();
        let b = Layout::from_size_align(4096, 64).unwrap();
        // SAFETY: each block is freed with the layout it currently has.
        unsafe {
            let p = Counting.alloc(a);
            let q = Counting.alloc_zeroed(b);
            assert!(q.cast::<[u8; 4096]>().read().iter().all(|&x| x == 0));
            assert_eq!(LIVE_MEMORY.load(Ordering::Relaxed), before + 100 + 4096);
            let p = Counting.realloc(p, a, 10_000);
            assert_eq!(LIVE_MEMORY.load(Ordering::Relaxed), before + 10_000 + 4096);
            let p = Counting.realloc(p, Layout::from_size_align(10_000, 8).unwrap(), 10);
            Counting.dealloc(p, Layout::from_size_align(10, 8).unwrap());
            Counting.dealloc(q, b);
        }
        assert_eq!(LIVE_MEMORY.load(Ordering::Relaxed), before);
    }
}
