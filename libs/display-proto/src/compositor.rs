// SPDX-License-Identifier: Apache-2.0
//! Compositor wire. Opcodes, events and frame layouts are owned by
//! [`crate`]; this module adds the bytes that were literals.

pub use crate::{compositor_events, compositor_ops, COMPOSITOR_ENDPOINT};
pub use wire::proto::supervisor::{OWNER_EXITED_LEN, OWNER_EXITED_RELAY};

/// One-byte boolean reply of the grant and surface requests.
pub const REPLY_FALSE: u8 = 0;
pub const REPLY_TRUE: u8 = 1;

/// `DESTROY_SURFACE` status reply; note it is not the boolean above.
pub const DESTROY_OK: u8 = 0;
/// Unknown surface, or the caller does not own it.
pub const DESTROY_REFUSED: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    /// Byte pins (moved from `wire::proto`): a failing assertion is a wire
    /// break, never a test to update.
    #[test]
    fn compositor_bytes() {
        assert_eq!((REPLY_FALSE, REPLY_TRUE), (0, 1));
        assert_eq!((DESTROY_OK, DESTROY_REFUSED), (0, 1));
        assert_eq!((OWNER_EXITED_RELAY, COMPOSITOR_ENDPOINT), (0xE2, 5));
    }
}
