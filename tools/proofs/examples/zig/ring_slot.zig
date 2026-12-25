// Verified Zig subset module for Cellos ring-buffer slot indexing.
pub export fn ring_next_slot(slot: u64, mask: u64) u64 {
    if (mask == 0) return 0;
    return (slot +% 1) & mask;
}
