//! Default resource limits for running Python, in one table.
//!
//! The soft memory limit is the PAL heap less Monty's own headroom, so a
//! `MemoryError` is raised while the heap can still carry the exception
//! machinery; past it the heap itself is the hard limit (`counting_alloc`).
//! The PAL never resizes in place: growing one buffer holds the old and new
//! copies at once, so a single growing object reaches only about half the
//! heap before the hard limit (exit 137) instead of the soft one.

use std::sync::atomic::Ordering;
use std::time::Duration;

use monty_types::{ResourceLimits, BASELINE_MEMORY, LIVE_MEMORY};

/// The PAL heap the cell was linked with (`build.rs`, `emit_linker_script_heap`).
pub const PAL_HEAP: usize = parse_bytes(env!("CELLOS_PAL_HEAP_BYTES"));

/// Room the soft limit leaves under the heap for exception objects, tracebacks
/// and the work between two interpreter checkpoints.
const HEADROOM: usize = 4 * 1024 * 1024;

/// Wall-clock limit of one script, `-c` run or REPL line unless overridden.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Python call depth.
const MAX_RECURSION_DEPTH: usize = 1000;

/// Total time `time.sleep`/`asyncio.sleep` may block across one run, charged
/// by the cell's host (`budget`): Monty's own charge runs only in `MontyRun::run`.
pub const MAX_TOTAL_SLEEP: Duration = Duration::from_secs(60);

/// The soft memory limit Monty checks against.
pub const fn max_memory() -> usize {
    PAL_HEAP.saturating_sub(HEADROOM)
}

/// What Python may still allocate under the soft limit: the bound for one
/// host-side buffer (a file read) built before Monty's next check.
pub fn memory_left() -> usize {
    let used = LIVE_MEMORY
        .load(Ordering::Relaxed)
        .saturating_sub(BASELINE_MEMORY.load(Ordering::Relaxed));
    max_memory().saturating_sub(used)
}

/// The defaults with a feed timeout of `timeout` (`None`: no time limit).
pub fn defaults(timeout: Option<Duration>) -> ResourceLimits {
    ResourceLimits {
        max_memory: Some(max_memory()),
        max_feed_duration: timeout,
        max_recursion_depth: MAX_RECURSION_DEPTH,
        max_total_sleep: Some(MAX_TOTAL_SLEEP),
        ..ResourceLimits::default()
    }
}

/// Count what the cell has allocated so far as its baseline, so `max_memory`
/// limits only what Python allocates. Call once, before the first run: Monty
/// measures `LIVE_MEMORY - BASELINE_MEMORY`, which is 0 while the baseline is unset.
pub fn arm() {
    BASELINE_MEMORY.store(LIVE_MEMORY.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// Decimal byte count from the build environment, at compile time.
const fn parse_bytes(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut value = 0;
    let mut index = 0;
    while index < bytes.len() {
        assert!(
            bytes[index].is_ascii_digit(),
            "CELLOS_PAL_HEAP_BYTES must be decimal"
        );
        value = value * 10 + (bytes[index] - b'0') as usize;
        index += 1;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soft_limit_leaves_headroom_under_the_heap() {
        assert!(max_memory() > 0 && max_memory() + HEADROOM == PAL_HEAP);
        let limits = defaults(Some(DEFAULT_TIMEOUT));
        assert_eq!(limits.max_memory, Some(max_memory()));
        assert_eq!(limits.max_feed_duration, Some(DEFAULT_TIMEOUT));
        assert_eq!(defaults(None).max_feed_duration, None);
    }
}
