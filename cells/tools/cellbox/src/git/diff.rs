//! `git diff` output: the extended header (`diff --git`, modes, `index`) and unified
//! hunks with 3 lines of context and git's "\ No newline at end of file" marker.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::object::{Oid, Snap};
use crate::cmd_text::{edit_script, lines, Edit, DIFF_MAX_EDITS};

const CONTEXT: usize = 3;
const NULL_SHORT: &str = "0000000";

/// One side of a change: mode and blob, `None` when the path is absent.
pub type Side = Option<(u32, Oid)>;

pub struct Change {
    pub path: String,
    pub old: Side,
    pub new: Side,
}

/// The paths whose mode or blob differ between `a` and `b`, in path order.
pub fn changes(a: &Snap, b: &Snap, keep: &dyn Fn(&str) -> bool) -> Vec<Change> {
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter()
        .filter(|p| keep(p))
        .filter_map(|p| {
            let (old, new) = (a.get(p).copied(), b.get(p).copied());
            (old != new).then(|| Change {
                path: p.clone(),
                old,
                new,
            })
        })
        .collect()
}

pub fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

/// Both texts as lines and the edits between them.
type Script<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>, Option<Vec<Edit>>);

/// The edit script of two texts, with a change in only the final newline shown as
/// the last line replaced (as git does). `None` beyond [`DIFF_MAX_EDITS`].
fn script<'a>(a: &'a [u8], b: &'a [u8]) -> Script<'a> {
    let la: Vec<&[u8]> = lines(a).collect();
    let lb: Vec<&[u8]> = lines(b).collect();
    let mut edits = edit_script(&la, &lb, DIFF_MAX_EDITS);
    let (a_nl, b_nl) = (
        a.is_empty() || a.ends_with(b"\n"),
        b.is_empty() || b.ends_with(b"\n"),
    );
    if let Some(list) = edits.as_mut() {
        if a_nl != b_nl {
            // The last lines are equal as text: the trailing Keep pairs them.
            if let Some(at) = list.iter().rposition(|e| *e == Edit::Keep) {
                let after_a = list[at + 1..]
                    .iter()
                    .filter(|e| **e != Edit::Insert)
                    .count();
                let after_b = list[at + 1..]
                    .iter()
                    .filter(|e| **e != Edit::Delete)
                    .count();
                if after_a == 0 && after_b == 0 {
                    list.splice(at..=at, [Edit::Delete, Edit::Insert]);
                }
            }
        }
    }
    (la, lb, edits)
}

/// Lines added and removed from `a` to `b`.
pub fn counts(a: &[u8], b: &[u8]) -> (usize, usize) {
    if is_binary(a) || is_binary(b) {
        return (0, 0);
    }
    let (la, lb, edits) = script(a, b);
    match edits {
        Some(edits) => (
            edits.iter().filter(|e| **e == Edit::Insert).count(),
            edits.iter().filter(|e| **e == Edit::Delete).count(),
        ),
        None => (lb.len(), la.len()),
    }
}

/// The `git diff` text of one change, `old_data`/`new_data` being the blob contents
/// (empty for an absent side).
pub fn patch(path: &str, old: Side, old_data: &[u8], new: Side, new_data: &[u8]) -> Vec<u8> {
    let mut head = format!("diff --git a/{path} b/{path}\n");
    match (old, new) {
        (None, None) => return Vec::new(),
        (None, Some((mode, oid))) => {
            head.push_str(&format!(
                "new file mode {mode:o}\nindex {NULL_SHORT}..{}\n",
                oid.short()
            ));
        }
        (Some((mode, oid)), None) => {
            head.push_str(&format!(
                "deleted file mode {mode:o}\nindex {}..{NULL_SHORT}\n",
                oid.short()
            ));
        }
        (Some((m1, o1)), Some((m2, o2))) => {
            if m1 != m2 {
                head.push_str(&format!("old mode {m1:o}\nnew mode {m2:o}\n"));
                if o1 == o2 {
                    return head.into_bytes();
                }
                head.push_str(&format!("index {}..{}\n", o1.short(), o2.short()));
            } else {
                head.push_str(&format!("index {}..{} {m1:o}\n", o1.short(), o2.short()));
            }
        }
    }
    if old_data.is_empty() && new_data.is_empty() {
        return head.into_bytes();
    }
    let a_name = if old.is_some() {
        format!("a/{path}")
    } else {
        String::from("/dev/null")
    };
    let b_name = if new.is_some() {
        format!("b/{path}")
    } else {
        String::from("/dev/null")
    };
    if is_binary(old_data) || is_binary(new_data) {
        head.push_str(&format!("Binary files {a_name} and {b_name} differ\n"));
        return head.into_bytes();
    }
    head.push_str(&format!("--- {a_name}\n+++ {b_name}\n"));
    let mut out = head.into_bytes();
    hunks(old_data, new_data, &mut out);
    out
}

fn hunks(a: &[u8], b: &[u8], out: &mut Vec<u8>) {
    let (la, lb, edits) = script(a, b);
    let Some(edits) = edits else {
        out.extend(
            format!(
                "@@ -1,{} +1,{} @@\n(more than {DIFF_MAX_EDITS} changed lines; not shown)\n",
                la.len(),
                lb.len()
            )
            .bytes(),
        );
        return;
    };
    let (a_nl, b_nl) = (
        a.is_empty() || a.ends_with(b"\n"),
        b.is_empty() || b.ends_with(b"\n"),
    );
    let mut pos = Vec::with_capacity(edits.len() + 1);
    let (mut ia, mut ib) = (0usize, 0usize);
    for e in &edits {
        pos.push((ia, ib));
        match e {
            Edit::Keep => {
                ia += 1;
                ib += 1;
            }
            Edit::Delete => ia += 1,
            Edit::Insert => ib += 1,
        }
    }
    pos.push((ia, ib));
    let changes: Vec<usize> = (0..edits.len())
        .filter(|&i| edits[i] != Edit::Keep)
        .collect();
    let range = |s: usize, len: usize| match len {
        0 => format!("{s},0"),
        1 => format!("{}", s + 1),
        _ => format!("{},{len}", s + 1),
    };
    let mut c = 0;
    while c < changes.len() {
        let start = changes[c].saturating_sub(CONTEXT);
        let mut last = changes[c];
        while c + 1 < changes.len() && changes[c + 1] - last <= 2 * CONTEXT {
            c += 1;
            last = changes[c];
        }
        c += 1;
        let end = (last + 1 + CONTEXT).min(edits.len());
        let (a0, b0) = pos[start];
        let (a1, b1) = pos[end];
        out.extend(format!("@@ -{} +{} @@\n", range(a0, a1 - a0), range(b0, b1 - b0)).bytes());
        for i in start..end {
            let (pa, pb) = pos[i];
            let (mark, line, last_of_a, last_of_b) = match edits[i] {
                Edit::Keep => (b' ', la[pa], pa + 1 == la.len(), pb + 1 == lb.len()),
                Edit::Delete => (b'-', la[pa], pa + 1 == la.len(), false),
                Edit::Insert => (b'+', lb[pb], false, pb + 1 == lb.len()),
            };
            out.push(mark);
            out.extend_from_slice(line);
            out.push(b'\n');
            if (last_of_a && !a_nl) || (last_of_b && !b_nl) {
                out.extend_from_slice(b"\\ No newline at end of file\n");
            }
        }
    }
}
