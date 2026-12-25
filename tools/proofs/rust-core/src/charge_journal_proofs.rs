use vstd::prelude::*;

verus! {

/// Mirrors `libs/durable-charge-journal/src/slot_select.rs` & `head_record.rs`.
pub const BLOCK_BYTES: usize = 4096;
pub const RECORD_OVERHEAD: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SuperblockMeta {
    pub sequence: u64,
    pub head_revision: u64,
    pub writer_epoch: u64,
    pub content_hash_tag: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JournalError {
    Corrupt,
}

pub open spec fn spec_strict_successor(old: SuperblockMeta, new: SuperblockMeta) -> bool {
    &&& new.sequence > old.sequence
    &&& new.head_revision >= old.head_revision
    &&& new.writer_epoch >= old.writer_epoch
}

/// Verified anti-equivocation slot selector isomorphic to `slot_select::newer_of`.
pub fn verified_newer_of(a: SuperblockMeta, b: SuperblockMeta) -> (res: Result<(SuperblockMeta, u64), JournalError>)
    ensures
        (a.sequence == b.sequence && a != b) ==> res is Err,
        (a.sequence == b.sequence && a == b) ==> res == Ok::<(SuperblockMeta, u64), JournalError>((a, 0u64)),
        (a.sequence > b.sequence && spec_strict_successor(b, a)) ==> res == Ok::<(SuperblockMeta, u64), JournalError>((a, 0u64)),
        (a.sequence > b.sequence && !spec_strict_successor(b, a)) ==> res is Err,
        (b.sequence > a.sequence && spec_strict_successor(a, b)) ==> res == Ok::<(SuperblockMeta, u64), JournalError>((b, 1u64)),
        (b.sequence > a.sequence && !spec_strict_successor(a, b)) ==> res is Err,
{
    if a.sequence == b.sequence {
        if a.head_revision == b.head_revision
            && a.writer_epoch == b.writer_epoch
            && a.content_hash_tag == b.content_hash_tag
        {
            return Ok((a, 0u64));
        } else {
            return Err(JournalError::Corrupt);
        }
    }
    let (new_sb, old_sb, slot) = if a.sequence > b.sequence {
        (a, b, 0u64)
    } else {
        (b, a, 1u64)
    };
    if old_sb.head_revision > new_sb.head_revision || old_sb.writer_epoch > new_sb.writer_epoch {
        return Err(JournalError::Corrupt);
    }
    Ok((new_sb, slot))
}

/// Streaming head-record partition proof mirroring `head_record::verify_head`:
/// proves that iterating block-by-block hashes exact `[0..len-32)` body bytes
/// and copies exact `[len-32..len)` trailer bytes without overflow or gap.
pub fn verified_stream_partition(len: usize) -> (counts: (usize, usize))
    requires
        RECORD_OVERHEAD <= len <= 16 * BLOCK_BYTES,
    ensures
        counts.0 == len - 32,
        counts.1 == 32,
        counts.0 + counts.1 == len,
{
    let body: usize = len - 32;
    let num_blocks: usize = (len + BLOCK_BYTES - 1) / BLOCK_BYTES;
    let mut index: usize = 0;
    let mut total_hashed: usize = 0;
    let mut total_trailer: usize = 0;

    while index < num_blocks
        invariant
            32 <= len <= 16 * BLOCK_BYTES,
            body == len - 32,
            num_blocks as int == (len as int + BLOCK_BYTES as int - 1) / (BLOCK_BYTES as int),
            0 <= index <= num_blocks,
            total_hashed as int == (
                if index * BLOCK_BYTES < body { index * BLOCK_BYTES } else { body as int }
            ),
            total_trailer as int == (
                if index * BLOCK_BYTES >= len {
                    32int
                } else if index * BLOCK_BYTES > body {
                    index * BLOCK_BYTES - (body as int)
                } else {
                    0int
                }
            ),
        decreases num_blocks - index,
    {
        let start: usize = index * BLOCK_BYTES;
        let rem: usize = len - start;
        let chunk: usize = if BLOCK_BYTES < rem { BLOCK_BYTES } else { rem };
        let body_rem: usize = if body > start { body - start } else { 0 };
        let hashed: usize = if chunk < body_rem { chunk } else { body_rem };
        let tr_part: usize = chunk - hashed;

        total_hashed = total_hashed + hashed;
        total_trailer = total_trailer + tr_part;
        index = index + 1;
    }
    (total_hashed, total_trailer)
}

/// Non-vacuity witness for slot selection and multi-block record streaming.
pub fn witness_journal_slot_and_stream() -> (slot: u64)
    ensures slot == 1u64,
{
    let s0 = SuperblockMeta { sequence: 10, head_revision: 5, writer_epoch: 2, content_hash_tag: 111 };
    let s1 = SuperblockMeta { sequence: 11, head_revision: 6, writer_epoch: 2, content_hash_tag: 222 };
    let picked = verified_newer_of(s0, s1);
    let _parts = verified_stream_partition(5000);
    match picked {
        Ok((_, idx)) => idx,
        Err(_) => 0,
    }
}

} // verus!
