use vstd::prelude::*;

verus! {

/// Byte-exact constants mirroring `cells/apps/hypha/tools/fs/src/workspace.rs`.
pub const MAX_PATH_BYTES: usize = 192;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PathRefusal {
    Empty,
    TooLong,
    NotAbsolute,
    BadByte,
    BadComponent,
    OutsideWorkspace,
    ProtectedSpecNamespace,
}

/// Specification of the exact 17-byte protected spec prefix `/data/hypha/specs`.
pub open spec fn spec_protected_specs_prefix() -> Seq<u8> {
    seq![
        0x2fu8, 0x64u8, 0x61u8, 0x74u8, 0x61u8, 0x2fu8,
        0x68u8, 0x79u8, 0x70u8, 0x68u8, 0x61u8, 0x2fu8,
        0x73u8, 0x70u8, 0x65u8, 0x63u8, 0x73u8
    ]
}

pub open spec fn spec_in_protected_specs(s: Seq<u8>) -> bool {
    let sp = spec_protected_specs_prefix();
    s.len() >= 17 && s.subrange(0, 17) =~= sp && (s.len() == 17 || s[17] == 0x2fu8)
}

/// Specification of printable ASCII without backslash (`0x20 <= b < 0x7f && b != b'\\'`).
pub open spec fn spec_valid_byte(b: u8) -> bool {
    0x20u8 <= b && b < 0x7fu8 && b != 0x5cu8
}

/// Specification of the exact 11-byte prefix `/data/hypha`.
pub open spec fn spec_workspace_prefix() -> Seq<u8> {
    seq![0x2fu8, 0x64u8, 0x61u8, 0x74u8, 0x61u8, 0x2fu8, 0x68u8, 0x79u8, 0x70u8, 0x68u8, 0x61u8]
}

/// Specification: no empty segment (`//`), no `.` segment (`/.` at end or `/./`),
/// and no `..` segment (`/..` at end or `/../`) anywhere in `s`.
pub open spec fn spec_no_traversal_segments(s: Seq<u8>) -> bool {
    &&& forall|i: int| 0 <= i < s.len() - 1 ==> !((#[trigger] s[i]) == 0x2fu8 && s[i + 1] == 0x2fu8)
    &&& forall|i: int| 0 <= i < s.len() - 1 ==> !(
        (#[trigger] s[i]) == 0x2fu8 && s[i + 1] == 0x2eu8 && (i + 2 == s.len() || s[i + 2] == 0x2fu8)
    )
    &&& forall|i: int| 0 <= i < s.len() - 2 ==> !(
        (#[trigger] s[i]) == 0x2fu8 && s[i + 1] == 0x2eu8 && s[i + 2] == 0x2eu8
        && (i + 3 == s.len() || s[i + 3] == 0x2fu8)
    )
}

pub open spec fn spec_confined_to_hypha(s: Seq<u8>) -> bool {
    let pfx = spec_workspace_prefix();
    &&& 11 <= s.len() <= MAX_PATH_BYTES
    &&& s.subrange(0, 11) =~= pfx
    &&& (s.len() == 11 || s[11] == 0x2fu8)
    &&& (s.len() > 1 ==> s[s.len() - 1] != 0x2fu8)
    &&& (forall|k: int| 0 <= k < s.len() ==> spec_valid_byte(#[trigger] s[k]))
    &&& spec_no_traversal_segments(s)
}

/// Verified byte-level implementation isomorphic to `workspace::confine`.
pub fn verify_confine_bytes(path: &[u8]) -> (res: Result<usize, PathRefusal>)
    ensures
        res is Ok ==> {
            let n = res->Ok_0;
            &&& n <= path@.len()
            &&& (n == path@.len() || (n + 1 == path@.len() && path@[n as int] == 0x2fu8))
            &&& spec_confined_to_hypha(path@.subrange(0, n as int))
        },
        (11 <= path@.len() <= MAX_PATH_BYTES
            && path@[path@.len() - 1] != 0x2fu8
            && spec_confined_to_hypha(path@))
            ==> res == Ok::<usize, PathRefusal>(path@.len() as usize),
        path@.len() == 0 ==> res == Err::<usize, PathRefusal>(PathRefusal::Empty),
        path@.len() > MAX_PATH_BYTES ==> res == Err::<usize, PathRefusal>(PathRefusal::TooLong),
{
    let len = path.len();
    if len == 0 {
        return Err(PathRefusal::Empty);
    }
    if len > MAX_PATH_BYTES {
        return Err(PathRefusal::TooLong);
    }
    if path[0] != 0x2fu8 {
        return Err(PathRefusal::NotAbsolute);
    }

    let mut idx: usize = 0;
    while idx < len
        invariant
            len == path@.len(),
            0 <= idx <= len <= MAX_PATH_BYTES,
            forall|k: int| 0 <= k < idx as int ==> spec_valid_byte(#[trigger] path@[k]),
        decreases len - idx,
    {
        let b = path[idx];
        if b < 0x20u8 || b >= 0x7fu8 || b == 0x5cu8 {
            return Err(PathRefusal::BadByte);
        }
        idx = idx + 1;
    }

    let eff_len: usize = if len > 1 && path[len - 1] == 0x2fu8 {
        len - 1
    } else {
        len
    };

    // Check segment integrity (`//`, `/.`, `/..`) across `path[0..eff_len]`
    if eff_len >= 2 && path[eff_len - 1] == 0x2fu8 {
        return Err(PathRefusal::BadComponent);
    }

    let mut p: usize = 0;
    while p < eff_len
        invariant
            len == path@.len(),
            1 <= eff_len <= len <= MAX_PATH_BYTES,
            (eff_len == len || (eff_len + 1 == len && path@[eff_len as int] == 0x2fu8)),
            (len > 1 && path@[len as int - 1] != 0x2fu8) ==> eff_len == len,
            0 <= p <= eff_len,
            path@[0] == 0x2fu8,
            eff_len > 1 ==> path@[eff_len as int - 1] != 0x2fu8,
            forall|k: int| 0 <= k < len as int ==> spec_valid_byte(#[trigger] path@[k]),
            forall|i: int| 0 <= i < p as int && i < eff_len as int - 1 ==> !(
                (#[trigger] path@[i]) == 0x2fu8 && path@[i + 1] == 0x2fu8
            ),
            forall|i: int| 0 <= i < p as int && i < eff_len as int - 1 ==> !(
                (#[trigger] path@[i]) == 0x2fu8 && path@[i + 1] == 0x2eu8
                && (i + 2 == eff_len as int || path@[i + 2] == 0x2fu8)
            ),
            forall|i: int| 0 <= i < p as int && i < eff_len as int - 2 ==> !(
                (#[trigger] path@[i]) == 0x2fu8 && path@[i + 1] == 0x2eu8 && path@[i + 2] == 0x2eu8
                && (i + 3 == eff_len as int || path@[i + 3] == 0x2fu8)
            ),
        decreases eff_len - p,
    {
        if path[p] == 0x2fu8 {
            if p + 1 < eff_len && path[p + 1] == 0x2fu8 {
                return Err(PathRefusal::BadComponent);
            }
            if p + 1 < eff_len && path[p + 1] == 0x2eu8 && (p + 2 == eff_len || path[p + 2] == 0x2fu8) {
                return Err(PathRefusal::BadComponent);
            }
            if p + 2 < eff_len
                && path[p + 1] == 0x2eu8
                && path[p + 2] == 0x2eu8
                && (p + 3 == eff_len || path[p + 3] == 0x2fu8)
            {
                return Err(PathRefusal::BadComponent);
            }
        }
        p = p + 1;
    }

    let prefix: [u8; 11] = [
        0x2fu8, 0x64u8, 0x61u8, 0x74u8, 0x61u8, 0x2fu8,
        0x68u8, 0x79u8, 0x70u8, 0x68u8, 0x61u8,
    ];
    if eff_len < 11 {
        return Err(PathRefusal::OutsideWorkspace);
    }
    let mut m: usize = 0;
    while m < 11
        invariant
            len == path@.len(),
            0 <= m <= 11 <= eff_len <= len <= MAX_PATH_BYTES,
            (len > 1 && path@[len as int - 1] != 0x2fu8) ==> eff_len == len,
            prefix@ =~= spec_workspace_prefix(),
            forall|k: int| 0 <= k < m as int ==> (#[trigger] path@[k]) == spec_workspace_prefix()[k],
        decreases 11 - m,
    {
        if path[m] != prefix[m] {
            return Err(PathRefusal::OutsideWorkspace);
        }
        m = m + 1;
    }
    if eff_len > 11 && path[11] != 0x2fu8 {
        return Err(PathRefusal::OutsideWorkspace);
    }

    assert(path@.subrange(0, eff_len as int).subrange(0, 11) =~= spec_workspace_prefix());
    assert(forall|k: int| 0 <= k < eff_len as int ==>
        (#[trigger] path@.subrange(0, eff_len as int)[k]) == path@[k]
    );
    Ok(eff_len)
}

/// Non-vacuity witness: proves a concrete valid workspace path is accepted (`Ok(15)`).
pub fn witness_confine_accepts_valid_path() -> (out: Result<usize, PathRefusal>)
    ensures out == Ok::<usize, PathRefusal>(15usize),
{
    let sample: [u8; 15] = [
        0x2fu8, 0x64u8, 0x61u8, 0x74u8, 0x61u8, 0x2fu8,
        0x68u8, 0x79u8, 0x70u8, 0x68u8, 0x61u8, 0x2fu8,
        0x61u8, 0x2eu8, 0x63u8,
    ];
    verify_confine_bytes(&sample)
}

/// Proves `confine_for_mutation` strictly blocks `/data/hypha/specs` and `/data/hypha/specs/...`.
pub fn verify_confine_for_mutation_bytes(path: &[u8]) -> (res: Result<usize, PathRefusal>)
    ensures
        res is Ok ==> {
            let n = res->Ok_0;
            &&& spec_confined_to_hypha(path@.subrange(0, n as int))
            &&& !spec_in_protected_specs(path@.subrange(0, n as int))
        },
{
    let eff_len = match verify_confine_bytes(path) {
        Ok(n) => n,
        Err(e) => return Err(e),
    };
    let specs_pfx: [u8; 17] = [
        0x2fu8, 0x64u8, 0x61u8, 0x74u8, 0x61u8, 0x2fu8,
        0x68u8, 0x79u8, 0x70u8, 0x68u8, 0x61u8, 0x2fu8,
        0x73u8, 0x70u8, 0x65u8, 0x63u8, 0x73u8,
    ];
    if eff_len >= 17 {
        let mut i: usize = 0;
        let mut all_eq: bool = true;
        let ghost mut diff_k: int = 0;
        while i < 17
            invariant
                eff_len <= path@.len(),
                17 <= eff_len,
                0 <= i <= 17,
                specs_pfx@ =~= spec_protected_specs_prefix(),
                all_eq ==> (forall|k: int| 0 <= k < i as int ==> (#[trigger] path@[k]) == spec_protected_specs_prefix()[k]),
                !all_eq ==> (0 <= diff_k < i as int && path@[diff_k] != spec_protected_specs_prefix()[diff_k]),
            decreases 17 - i,
        {
            if path[i] != specs_pfx[i] {
                all_eq = false;
                proof { diff_k = i as int; }
            }
            i = i + 1;
        }
        if all_eq && (eff_len == 17 || path[17] == 0x2fu8) {
            return Err(PathRefusal::ProtectedSpecNamespace);
        }
        proof {
            if all_eq {
                assert(path@.subrange(0, eff_len as int)[17] == path@[17]);
            } else {
                assert(path@.subrange(0, eff_len as int).subrange(0, 17)[diff_k] == path@[diff_k]);
            }
        }
    }
    Ok(eff_len)
}

} // verus!
