//! Live-instance limits: how many roots of one program may hold their image at once.
//!
//! A program with a large image (an interpreter's link-time heap) is already
//! bounded per instance by its VA slot; this bounds how many instances exist.
//! A root counts from admission until its `Task` is dropped, which is when its
//! image frames are released, so a dead but unreaped root still counts.
//!
//! A launch counts against a limit when it was launched as the listed path, or
//! when its verified signed image names the listed program. The second rule
//! catches the same signed bytes launched under another path through the
//! caller-supplied ELF route. Unsigned bytes under another path are not
//! recognised; only a development posture admits unsigned cells at all.

use core::sync::atomic::{AtomicUsize, Ordering};

/// One limited program.
struct Limit {
    /// Install path of the program.
    path: &'static str,
    /// The program name its signed image carries.
    program: &'static str,
    /// Most roots that may hold the image at once.
    max: usize,
}

/// Monty (Python): ~8 MiB of image plus its link-time PAL heap per instance.
const LIMITS: [Limit; 1] = [Limit {
    path: "/bin/python",
    program: "python",
    max: 4,
}];

/// Roots currently admitted per entry of [`LIMITS`].
static LIVE: [AtomicUsize; LIMITS.len()] = [const { AtomicUsize::new(0) }; LIMITS.len()];

/// One admitted root of a limited program. Released exactly once, on drop.
#[derive(Debug)]
pub(crate) struct LiveSlot(usize);

impl Drop for LiveSlot {
    fn drop(&mut self) {
        LIVE[self.0].fetch_sub(1, Ordering::AcqRel);
    }
}

/// Admit one more root launched as `path` with `image`: `Ok(None)` when no
/// limit applies, `Ok(Some(slot))` when one does and an instance was free, and
/// `OutOfMemory` (nothing taken) when the limit is reached. The caller keeps
/// the slot on the root's `Task`, so it is released when the image is.
pub(crate) fn admit(
    path: &str,
    image: &abi::cell_image::ImageIdentity,
) -> Result<Option<LiveSlot>, types::ViError> {
    let Some(index) = LIMITS
        .iter()
        .position(|limit| limit.path == path || image.is_signed_program(limit.program))
    else {
        return Ok(None);
    };
    let limit = &LIMITS[index];
    LIVE[index]
        .try_update(Ordering::AcqRel, Ordering::Acquire, |live| {
            (live < limit.max).then_some(live + 1)
        })
        .map(|_| Some(LiveSlot(index)))
        .map_err(|live| {
            log::warn!(
                "[loader] {}: {live} of {} instances hold an image; launch refused",
                limit.path,
                limit.max
            );
            types::ViError::OutOfMemory
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::cell_image::{ImageIdentity, ANCHOR_DEV};

    #[test]
    fn a_limited_program_is_refused_past_its_limit_until_an_instance_ends() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        let unsigned = ImageIdentity::unsigned([1; 32]);
        let mut held: alloc::vec::Vec<_> = (0..LIMITS[0].max)
            .map(|_| admit("/bin/python", &unsigned).unwrap().unwrap())
            .collect();
        assert_eq!(
            admit("/bin/python", &unsigned).unwrap_err(),
            types::ViError::OutOfMemory
        );
        // Other programs are not limited.
        assert!(admit("/bin/lua", &unsigned).unwrap().is_none());
        held.pop();
        let again = admit("/bin/python", &unsigned).unwrap();
        assert!(again.is_some());
        drop(again);
        drop(held);
        assert_eq!(LIVE[0].load(Ordering::Acquire), 0);
    }
    #[test]
    fn the_signed_python_image_counts_under_any_path() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        let signed = ImageIdentity::signed([2; 32], ANCHOR_DEV, b"python").unwrap();
        let held: alloc::vec::Vec<_> = (0..LIMITS[0].max)
            .map(|_| admit("/home/user/x", &signed).unwrap().unwrap())
            .collect();
        assert_eq!(
            admit("/bin/lua", &signed).unwrap_err(),
            types::ViError::OutOfMemory
        );
        drop(held);
        let lua = ImageIdentity::signed([3; 32], ANCHOR_DEV, b"lua").unwrap();
        assert!(admit("/bin/lua", &lua).unwrap().is_none());
    }
}
