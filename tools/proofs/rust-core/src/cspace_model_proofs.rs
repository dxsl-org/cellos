use vstd::prelude::*;

verus! {

/// Mirrors `kernel/src/cell/cspace.rs:15-89` without mutating locked kernel files.
pub const MAX_SLOTS_PER_CELL: usize = 256;
pub const MAX_LINEAGE_DEPTH: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ControlStatus {
    Success,
    Denied,
    Stale,
    WrongType,
    Capacity,
    Exhausted,
    Busy,
    Small,
    Invalid,
    Indeterminate,
    Unsupported,
    AdmissionCut,
    Quarantined,
    Quiesced,
    Pending,
}

pub open spec fn spec_status_code(s: ControlStatus) -> u32 {
    match s {
        ControlStatus::Success => 0,
        ControlStatus::Denied => 1,
        ControlStatus::Stale => 2,
        ControlStatus::WrongType => 3,
        ControlStatus::Capacity => 4,
        ControlStatus::Exhausted => 5,
        ControlStatus::Busy => 6,
        ControlStatus::Small => 7,
        ControlStatus::Invalid => 8,
        ControlStatus::Indeterminate => 9,
        ControlStatus::Unsupported => 10,
        ControlStatus::AdmissionCut => 11,
        ControlStatus::Quarantined => 12,
        ControlStatus::Quiesced => 13,
        ControlStatus::Pending => 14,
    }
}

pub fn status_from_u32(val: u32) -> (res: Option<ControlStatus>)
    ensures
        val <= 14 ==> (res is Some && spec_status_code(res->Some_0) == val),
        val > 14 ==> res is None,
{
    match val {
        0 => Some(ControlStatus::Success),
        1 => Some(ControlStatus::Denied),
        2 => Some(ControlStatus::Stale),
        3 => Some(ControlStatus::WrongType),
        4 => Some(ControlStatus::Capacity),
        5 => Some(ControlStatus::Exhausted),
        6 => Some(ControlStatus::Busy),
        7 => Some(ControlStatus::Small),
        8 => Some(ControlStatus::Invalid),
        9 => Some(ControlStatus::Indeterminate),
        10 => Some(ControlStatus::Unsupported),
        11 => Some(ControlStatus::AdmissionCut),
        12 => Some(ControlStatus::Quarantined),
        13 => Some(ControlStatus::Quiesced),
        14 => Some(ControlStatus::Pending),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Principal {
    Kernel,
    Cell { id: u64, generation: u64 },
}

/// Proves D02 r1 Principal discrimination: Kernel record strictly zeroes bytes `8..40`
/// regardless of ambient `flags`/`sender_tid`, and Cell vs Kernel encodings are disjoint.
pub fn encode_principal_words(p: Principal, flags: u64, sender_tid: u64) -> (words: (u32, u32, u64, u64, u64, u64))
    ensures
        words.0 == 1u32,
        p is Kernel ==> (words.1 == 1u32 && words.2 == 0 && words.3 == 0 && words.4 == 0 && words.5 == 0),
        p is Cell ==> (words.1 == 2u32),
{
    match p {
        Principal::Kernel => (1u32, 1u32, 0u64, 0u64, 0u64, 0u64),
        Principal::Cell { id, generation } => (1u32, 2u32, flags, id, generation, sender_tid),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CapSlotModel {
    pub live: bool,
    pub rights_mask: u64,
    pub depth: u8,
    pub parent_idx: usize, // MAX_SLOTS_PER_CELL means root (no parent)
}

/// Proves D03 monotonic delegation attenuation: a child slot can NEVER gain rights
/// absent in its parent, NEVER exceed `MAX_LINEAGE_DEPTH`, and NEVER derive from a dead slot.
pub fn derive_attenuated_slot(
    parent: CapSlotModel,
    parent_idx: usize,
    requested_mask: u64,
) -> (res: Result<CapSlotModel, ControlStatus>)
    requires
        parent_idx < MAX_SLOTS_PER_CELL,
    ensures
        !parent.live ==> res == Err::<CapSlotModel, ControlStatus>(ControlStatus::Stale),
        (parent.live && parent.depth >= MAX_LINEAGE_DEPTH)
            ==> res == Err::<CapSlotModel, ControlStatus>(ControlStatus::Exhausted),
        (parent.live && parent.depth < MAX_LINEAGE_DEPTH && (requested_mask & !parent.rights_mask) != 0)
            ==> res == Err::<CapSlotModel, ControlStatus>(ControlStatus::Denied),
        (parent.live && parent.depth < MAX_LINEAGE_DEPTH && (requested_mask & !parent.rights_mask) == 0)
            ==> res is Ok,
        res is Ok ==> {
            let child = res->Ok_0;
            &&& child.live
            &&& child.depth == parent.depth + 1
            &&& child.depth <= MAX_LINEAGE_DEPTH
            &&& (child.rights_mask & !parent.rights_mask) == 0
            &&& child.parent_idx == parent_idx
        },
{
    if !parent.live {
        return Err(ControlStatus::Stale);
    }
    if parent.depth >= MAX_LINEAGE_DEPTH {
        return Err(ControlStatus::Exhausted);
    }
    if (requested_mask & !parent.rights_mask) != 0 {
        return Err(ControlStatus::Denied);
    }
    Ok(CapSlotModel {
        live: true,
        rights_mask: requested_mask,
        depth: parent.depth + 1,
        parent_idx,
    })
}

/// Non-vacuity witness for CSpace attenuation and Principal discrimination.
pub fn witness_cspace_derivation() -> (ok: bool)
    ensures ok,
{
    assert((0x03u64 & !0x0fu64) == 0u64) by (bit_vector);
    let root = CapSlotModel { live: true, rights_mask: 0x0fu64, depth: 0, parent_idx: MAX_SLOTS_PER_CELL };
    let child = derive_attenuated_slot(root, 0, 0x03u64);
    let kw = encode_principal_words(Principal::Kernel, 0xffff, 99);
    match child {
        Ok(_) => kw.2 == 0,
        Err(_) => false,
    }
}

} // verus!
