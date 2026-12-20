//! Three-way merge primitives (LCA `merge_base`, 3-way line merge, 3-way tree merge)
//! shared by `git merge` and `git rebase`.
//!
//! Heap discipline (6 MiB cell arena): `cmd_text::edit_script` allocates a Myers trace
//! proportional to `D^2` (up to ~3.9 MiB at `DIFF_MAX_EDITS = 700`). We trim identical
//! prefix/suffix lines first and convert each side's edit script into compact `Hunk`
//! ranges sequentially so two Myers traces never coexist in memory.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::cmd_text::{edit_script, Edit, DIFF_MAX_EDITS};

use super::cmd::{self, ancestors, blob, index_snap, HISTORY_MAX};
use super::diff;
use super::index::Entry;
use super::object::{self, Kind, Oid, Snap, MODE_EXEC, MODE_FILE, MODE_GITLINK, MODE_LINK};
use super::{FileKind, Host, Repo};

// ── LCA (merge-base) ─────────────────────────────────────────────────────────

/// Lowest common ancestor of `a` and `b`, or `None` for unrelated histories.
/// When criss-cross merges yield multiple undominated LCAs, picks the one with
/// the latest committer timestamp (breaking ties deterministically by OID).
pub(super) fn merge_base(
    host: &mut dyn Host,
    repo: &mut Repo,
    a: &Oid,
    b: &Oid,
) -> Result<Option<Oid>, String> {
    let a = repo.peel(host, a)?;
    let b = repo.peel(host, b)?;
    if a == b {
        return Ok(Some(a));
    }
    let anc_a = ancestors(host, repo, &a)?;
    if anc_a.contains(&b) {
        return Ok(Some(b));
    }
    let anc_b = ancestors(host, repo, &b)?;
    if anc_b.contains(&a) {
        return Ok(Some(a));
    }
    let common: BTreeSet<Oid> = anc_a.intersection(&anc_b).copied().collect();
    if common.is_empty() {
        return Ok(None);
    }

    // Mark every node in `common` that is a proper ancestor of another node in `common`.
    let mut dominated = BTreeSet::new();
    let mut visited_proper = BTreeSet::new();
    let mut visits = 0usize;
    for &start in &common {
        if dominated.contains(&start) {
            continue;
        }
        let mut stack = repo.read_commit(host, &start)?.parents;
        while let Some(oid) = stack.pop() {
            visits += 1;
            if visits > HISTORY_MAX * 2 {
                return Err(format!("fatal: more than {HISTORY_MAX} commits"));
            }
            if !visited_proper.insert(oid) {
                continue;
            }
            if common.contains(&oid) {
                dominated.insert(oid);
            }
            stack.extend(repo.read_commit(host, &oid)?.parents);
        }
    }

    let mut best: Option<(i64, Oid)> = None;
    for oid in common.difference(&dominated) {
        let c = repo.read_commit(host, oid)?;
        let ts = object::parse_sig(&c.committer).1;
        let key = (ts, *oid);
        if best.is_none_or(|b| key > b) {
            best = Some(key);
        }
    }
    Ok(best.map(|(_, oid)| oid))
}

// ── 3-way text merge ─────────────────────────────────────────────────────────

pub(super) struct MergeText {
    pub bytes: Vec<u8>,
    pub clean: bool,
}

#[derive(Clone, Copy, Debug)]
struct Hunk {
    base_start: usize,
    base_end: usize,
    repl_start: usize,
    repl_end: usize,
}

fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    if data.is_empty() {
        Vec::new()
    } else {
        data.split_inclusive(|&b| b == b'\n').collect()
    }
}

/// Convert `base -> side` into compact replacement hunks, trimming shared prefix/suffix
/// lines first so `edit_script` only runs on the differing core.
fn diff_hunks(base: &[&[u8]], side: &[&[u8]]) -> Option<Vec<Hunk>> {
    let prefix = base
        .iter()
        .zip(side.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let base_rem = base.len() - prefix;
    let side_rem = side.len() - prefix;
    let suffix = base[prefix..]
        .iter()
        .rev()
        .zip(side[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(base_rem)
        .min(side_rem);
    let b_mid = &base[prefix..base.len() - suffix];
    let s_mid = &side[prefix..side.len() - suffix];
    if b_mid.is_empty() && s_mid.is_empty() {
        return Some(Vec::new());
    }
    let edits = edit_script(b_mid, s_mid, DIFF_MAX_EDITS)?;
    let mut hunks = Vec::new();
    let (mut bi, mut si) = (prefix, prefix);
    let mut cur: Option<Hunk> = None;
    for edit in edits {
        match edit {
            Edit::Keep => {
                if let Some(h) = cur.take() {
                    hunks.push(h);
                }
                bi += 1;
                si += 1;
            }
            Edit::Delete => {
                let h = cur.get_or_insert(Hunk {
                    base_start: bi,
                    base_end: bi,
                    repl_start: si,
                    repl_end: si,
                });
                bi += 1;
                h.base_end = bi;
            }
            Edit::Insert => {
                let h = cur.get_or_insert(Hunk {
                    base_start: bi,
                    base_end: bi,
                    repl_start: si,
                    repl_end: si,
                });
                si += 1;
                h.repl_end = si;
            }
        }
    }
    if let Some(h) = cur.take() {
        hunks.push(h);
    }
    Some(hunks)
}

fn hunks_overlap(a: Hunk, b: Hunk) -> bool {
    a.base_start <= b.base_end && b.base_start <= a.base_end
}

fn reconstruct_region<'a>(
    base: &[&'a [u8]],
    side: &[&'a [u8]],
    hunks: &[Hunk],
    c_start: usize,
    c_end: usize,
) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut pos = c_start;
    for &h in hunks {
        if h.base_start > pos {
            out.extend_from_slice(&base[pos..h.base_start]);
        }
        out.extend_from_slice(&side[h.repl_start..h.repl_end]);
        pos = h.base_end;
    }
    if pos < c_end {
        out.extend_from_slice(&base[pos..c_end]);
    }
    out
}

fn push_lines(out: &mut Vec<u8>, lines: &[&[u8]]) {
    for l in lines {
        out.extend_from_slice(l);
    }
}

fn push_conflict(
    out: &mut Vec<u8>,
    ours: &[&[u8]],
    theirs: &[&[u8]],
    ours_label: &str,
    theirs_label: &str,
) {
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b"<<<<<<< ");
    out.extend_from_slice(ours_label.as_bytes());
    out.push(b'\n');
    push_lines(out, ours);
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b"=======\n");
    push_lines(out, theirs);
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b">>>>>>> ");
    out.extend_from_slice(theirs_label.as_bytes());
    out.push(b'\n');
}

/// Three-way text merge producing standard `<<<<<<<` / `=======` / `>>>>>>>` markers.
pub(super) fn merge3_text(
    base: &[u8],
    ours: &[u8],
    theirs: &[u8],
    ours_label: &str,
    theirs_label: &str,
) -> MergeText {
    if ours == theirs {
        return MergeText {
            bytes: ours.to_vec(),
            clean: true,
        };
    }
    if base == ours {
        return MergeText {
            bytes: theirs.to_vec(),
            clean: true,
        };
    }
    if base == theirs {
        return MergeText {
            bytes: ours.to_vec(),
            clean: true,
        };
    }

    let base_l = split_lines(base);
    let ours_l = split_lines(ours);
    let theirs_l = split_lines(theirs);

    // Run sequentially so the Myers trace for `ours` is dropped before `theirs`.
    let ours_hunks = diff_hunks(&base_l, &ours_l);
    let theirs_hunks = diff_hunks(&base_l, &theirs_l);

    let (Some(oh), Some(th)) = (ours_hunks, theirs_hunks) else {
        // Fallback past DIFF_MAX_EDITS: keep 3-way common prefix/suffix, conflict the middle.
        let pref = base_l
            .iter()
            .zip(ours_l.iter())
            .zip(theirs_l.iter())
            .take_while(|((b, o), t)| b == o && o == t)
            .count();
        let suff = base_l[pref..]
            .iter()
            .rev()
            .zip(ours_l[pref..].iter().rev())
            .zip(theirs_l[pref..].iter().rev())
            .take_while(|((b, o), t)| b == o && o == t)
            .count();
        let mut out = Vec::new();
        push_lines(&mut out, &base_l[..pref]);
        push_conflict(
            &mut out,
            &ours_l[pref..ours_l.len() - suff],
            &theirs_l[pref..theirs_l.len() - suff],
            ours_label,
            theirs_label,
        );
        push_lines(&mut out, &base_l[base_l.len() - suff..]);
        return MergeText {
            bytes: out,
            clean: false,
        };
    };

    let mut out = Vec::new();
    let mut clean = true;
    let mut base_pos = 0usize;
    let (mut oi, mut ti) = (0usize, 0usize);

    while oi < oh.len() || ti < th.len() {
        match (oh.get(oi).copied(), th.get(ti).copied()) {
            (Some(o), None) => {
                if o.base_start > base_pos {
                    push_lines(&mut out, &base_l[base_pos..o.base_start]);
                }
                push_lines(&mut out, &ours_l[o.repl_start..o.repl_end]);
                base_pos = o.base_end;
                oi += 1;
            }
            (None, Some(t)) => {
                if t.base_start > base_pos {
                    push_lines(&mut out, &base_l[base_pos..t.base_start]);
                }
                push_lines(&mut out, &theirs_l[t.repl_start..t.repl_end]);
                base_pos = t.base_end;
                ti += 1;
            }
            (Some(o), Some(t)) if !hunks_overlap(o, t) => {
                if o.base_start < t.base_start
                    || (o.base_start == t.base_start && o.base_end < t.base_end)
                {
                    if o.base_start > base_pos {
                        push_lines(&mut out, &base_l[base_pos..o.base_start]);
                    }
                    push_lines(&mut out, &ours_l[o.repl_start..o.repl_end]);
                    base_pos = o.base_end;
                    oi += 1;
                } else {
                    if t.base_start > base_pos {
                        push_lines(&mut out, &base_l[base_pos..t.base_start]);
                    }
                    push_lines(&mut out, &theirs_l[t.repl_start..t.repl_end]);
                    base_pos = t.base_end;
                    ti += 1;
                }
            }
            (Some(o), Some(t)) => {
                // Coalesce overlapping/adjacent hunks on both sides to a common base sync point.
                let c_start = o.base_start.min(t.base_start);
                let mut c_end = o.base_end.max(t.base_end);
                let (o_begin, t_begin) = (oi, ti);
                oi += 1;
                ti += 1;
                loop {
                    let mut grew = false;
                    while let Some(&next_o) = oh.get(oi) {
                        if next_o.base_start <= c_end {
                            c_end = c_end.max(next_o.base_end);
                            oi += 1;
                            grew = true;
                        } else {
                            break;
                        }
                    }
                    while let Some(&next_t) = th.get(ti) {
                        if next_t.base_start <= c_end {
                            c_end = c_end.max(next_t.base_end);
                            ti += 1;
                            grew = true;
                        } else {
                            break;
                        }
                    }
                    if !grew {
                        break;
                    }
                }
                if c_start > base_pos {
                    push_lines(&mut out, &base_l[base_pos..c_start]);
                }
                let ours_reg =
                    reconstruct_region(&base_l, &ours_l, &oh[o_begin..oi], c_start, c_end);
                let theirs_reg =
                    reconstruct_region(&base_l, &theirs_l, &th[t_begin..ti], c_start, c_end);
                if ours_reg == theirs_reg {
                    push_lines(&mut out, &ours_reg);
                } else {
                    clean = false;
                    push_conflict(&mut out, &ours_reg, &theirs_reg, ours_label, theirs_label);
                }
                base_pos = c_end;
            }
            (None, None) => break,
        }
    }

    if base_pos < base_l.len() {
        push_lines(&mut out, &base_l[base_pos..]);
    }
    MergeText { bytes: out, clean }
}

// ── 3-way tree merge ─────────────────────────────────────────────────────────

#[derive(Clone)]
pub(super) enum PathOutcome {
    /// Clean stage-0 file. `bytes` is `Some` when the worktree must be written (or `None`
    /// when identical to `ours` and already up to date in worktree/index).
    Clean {
        mode: u32,
        oid: Oid,
        bytes: Option<Vec<u8>>,
    },
    /// Clean deletion (absent in merged tree).
    Delete,
    /// Unmerged conflict stages `(base, ours, theirs)` plus optional worktree bytes to write.
    Conflict {
        base: Option<(u32, Oid)>,
        ours: Option<(u32, Oid)>,
        theirs: Option<(u32, Oid)>,
        work_write: Option<(u32, Vec<u8>)>,
    },
}

pub(super) struct TreeMerge {
    pub outcomes: BTreeMap<String, PathOutcome>,
    pub conflicts: Vec<String>,
    pub warnings: Vec<String>,
    pub conflict_paths: Vec<String>,
}

impl TreeMerge {
    pub fn is_clean(&self) -> bool {
        self.conflict_paths.is_empty()
    }

    /// Snapshot of all stage-0 files when `is_clean()`.
    pub fn clean_snap(&self) -> Snap {
        let mut snap = Snap::new();
        for (path, outcome) in &self.outcomes {
            if let PathOutcome::Clean { mode, oid, .. } = outcome {
                snap.insert(path.clone(), (*mode, *oid));
            }
        }
        snap
    }
}

fn is_regular(mode: u32) -> bool {
    mode == MODE_FILE || mode == MODE_EXEC
}

fn resolve_regular_mode(b: Option<u32>, o: u32, t: u32) -> u32 {
    if o == t {
        return o;
    }
    match b {
        Some(bm) if o == bm => t,
        Some(bm) if t == bm => o,
        _ => {
            if o == MODE_EXEC || t == MODE_EXEC {
                MODE_EXEC
            } else {
                o
            }
        }
    }
}

/// Compute a 3-way merge of `base`, `ours`, and `theirs` without touching the worktree or index.
/// Cleanly merged blobs are written into the object store.
pub(super) fn merge_snaps(
    host: &mut dyn Host,
    repo: &mut Repo,
    base: &Snap,
    ours: &Snap,
    theirs: &Snap,
    ours_label: &str,
    theirs_label: &str,
) -> Result<TreeMerge, String> {
    let all_paths: BTreeSet<String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .cloned()
        .collect();

    let mut outcomes = BTreeMap::new();
    let mut conflicts = Vec::new();
    let mut warnings = Vec::new();
    let mut conflict_paths = Vec::new();

    for path in all_paths {
        let b = base.get(&path).copied();
        let o = ours.get(&path).copied();
        let t = theirs.get(&path).copied();

        if o == t {
            match o {
                None => {
                    outcomes.insert(path, PathOutcome::Delete);
                }
                Some((mode, oid)) => {
                    outcomes.insert(
                        path,
                        PathOutcome::Clean {
                            mode,
                            oid,
                            bytes: None,
                        },
                    );
                }
            }
            continue;
        }
        if b == o {
            match t {
                None => {
                    outcomes.insert(path, PathOutcome::Delete);
                }
                Some((mode, oid)) => {
                    let bytes = if mode == MODE_GITLINK {
                        None
                    } else {
                        Some(blob(host, repo, &oid)?)
                    };
                    outcomes.insert(path, PathOutcome::Clean { mode, oid, bytes });
                }
            }
            continue;
        }
        if b == t {
            match o {
                None => {
                    outcomes.insert(path, PathOutcome::Delete);
                }
                Some((mode, oid)) => {
                    outcomes.insert(
                        path,
                        PathOutcome::Clean {
                            mode,
                            oid,
                            bytes: None,
                        },
                    );
                }
            }
            continue;
        }

        // Diverged on `path`.
        match (b, o, t) {
            // Modify/delete: deleted in theirs, modified in ours.
            (Some(_), Some(_), None) => {
                conflicts.push(format!(
                    "CONFLICT (modify/delete): {path} deleted in {theirs_label} and modified in {ours_label}.  Version {ours_label} of {path} left in tree."
                ));
                conflict_paths.push(path.clone());
                outcomes.insert(
                    path,
                    PathOutcome::Conflict {
                        base: b,
                        ours: o,
                        theirs: None,
                        work_write: None,
                    },
                );
            }
            // Modify/delete: deleted in ours, modified in theirs.
            (Some(_), None, Some((t_mode, t_oid))) => {
                conflicts.push(format!(
                    "CONFLICT (modify/delete): {path} deleted in {ours_label} and modified in {theirs_label}.  Version {theirs_label} of {path} left in tree."
                ));
                conflict_paths.push(path.clone());
                let work_write = if t_mode == MODE_GITLINK {
                    None
                } else {
                    Some((t_mode, blob(host, repo, &t_oid)?))
                };
                outcomes.insert(
                    path,
                    PathOutcome::Conflict {
                        base: b,
                        ours: None,
                        theirs: t,
                        work_write,
                    },
                );
            }
            // Both present (add/add or modify/modify) and `o != t`.
            (_, Some((o_mode, o_oid)), Some((t_mode, t_oid))) => {
                if !is_regular(o_mode)
                    || !is_regular(t_mode)
                    || b.is_some_and(|(bm, _)| !is_regular(bm))
                {
                    let kind = if b.is_none() { "add/add" } else { "content" };
                    if o_mode == MODE_LINK || t_mode == MODE_LINK {
                        conflicts.push(format!(
                            "CONFLICT (symlink/{kind}): Merge conflict in {path}"
                        ));
                    } else {
                        conflicts.push(format!("CONFLICT ({kind}): Merge conflict in {path}"));
                    }
                    conflict_paths.push(path.clone());
                    outcomes.insert(
                        path,
                        PathOutcome::Conflict {
                            base: b,
                            ours: o,
                            theirs: t,
                            work_write: None,
                        },
                    );
                    continue;
                }

                let merged_mode = resolve_regular_mode(b.map(|(m, _)| m), o_mode, t_mode);
                if o_oid == t_oid {
                    // Only execute bit changed cleanly on one side.
                    outcomes.insert(
                        path,
                        PathOutcome::Clean {
                            mode: merged_mode,
                            oid: o_oid,
                            bytes: if merged_mode == o_mode {
                                None
                            } else {
                                Some(blob(host, repo, &o_oid)?)
                            },
                        },
                    );
                    continue;
                }

                let base_bytes = match b {
                    Some((_, b_oid)) => blob(host, repo, &b_oid)?,
                    None => Vec::new(),
                };
                let ours_bytes = blob(host, repo, &o_oid)?;
                let theirs_bytes = blob(host, repo, &t_oid)?;

                if diff::is_binary(&base_bytes)
                    || diff::is_binary(&ours_bytes)
                    || diff::is_binary(&theirs_bytes)
                {
                    warnings.push(format!(
                        "warning: Cannot merge binary files: {path} ({ours_label} vs. {theirs_label})"
                    ));
                    let kind = if b.is_none() { "add/add" } else { "content" };
                    conflicts.push(format!("CONFLICT ({kind}): Merge conflict in {path}"));
                    conflict_paths.push(path.clone());
                    outcomes.insert(
                        path,
                        PathOutcome::Conflict {
                            base: b,
                            ours: o,
                            theirs: t,
                            work_write: None,
                        },
                    );
                    continue;
                }

                let merged = merge3_text(
                    &base_bytes,
                    &ours_bytes,
                    &theirs_bytes,
                    ours_label,
                    theirs_label,
                );
                if merged.clean {
                    let oid = repo.store.write(host, Kind::Blob, &merged.bytes)?;
                    outcomes.insert(
                        path,
                        PathOutcome::Clean {
                            mode: merged_mode,
                            oid,
                            bytes: Some(merged.bytes),
                        },
                    );
                } else {
                    let kind = if b.is_none() { "add/add" } else { "content" };
                    conflicts.push(format!("CONFLICT ({kind}): Merge conflict in {path}"));
                    conflict_paths.push(path.clone());
                    outcomes.insert(
                        path,
                        PathOutcome::Conflict {
                            base: b,
                            ours: o,
                            theirs: t,
                            work_write: Some((merged_mode, merged.bytes)),
                        },
                    );
                }
            }
            _ => {
                outcomes.insert(path, PathOutcome::Delete);
            }
        }
    }

    // Detect file/directory (D/F) collisions among surviving paths (`foo` vs `foo/bar`).
    let surviving: Vec<String> = outcomes
        .iter()
        .filter(|(_, out)| !matches!(out, PathOutcome::Delete))
        .map(|(p, _)| p.clone())
        .collect();
    let mut df_files = BTreeSet::new();
    for p in &surviving {
        let mut cut = 0;
        while let Some(slash) = p[cut..].find('/') {
            let dir = &p[..cut + slash];
            if outcomes
                .get(dir)
                .is_some_and(|o| !matches!(o, PathOutcome::Delete))
            {
                df_files.insert(String::from(dir));
            }
            cut += slash + 1;
        }
    }
    for file_path in df_files {
        let b = base.get(&file_path).copied();
        let o = ours.get(&file_path).copied();
        let t = theirs.get(&file_path).copied();
        conflicts.push(format!(
            "CONFLICT (file/directory): directory in the way of {file_path}"
        ));
        if !conflict_paths.contains(&file_path) {
            conflict_paths.push(file_path.clone());
        }
        // Keep the directory children on disk; leave `file_path` unmerged in index without
        // attempting to overwrite the directory.
        outcomes.insert(
            file_path,
            PathOutcome::Conflict {
                base: b,
                ours: o,
                theirs: t,
                work_write: None,
            },
        );
    }

    Ok(TreeMerge {
        outcomes,
        conflicts,
        warnings,
        conflict_paths,
    })
}

/// Verify no dirty tracked file (index != `head` or worktree != index) and no untracked
/// worktree file collides with paths that `merge` will modify or delete.
pub(super) fn check_worktree_safety(
    host: &mut dyn Host,
    repo: &Repo,
    head: &Snap,
    entries: &[Entry],
    merge: &TreeMerge,
    verb: &str,
) -> Result<(), String> {
    let index = index_snap(entries);
    let mut blocked = Vec::new();
    let mut untracked = Vec::new();

    for (path, outcome) in &merge.outcomes {
        let touched = match outcome {
            PathOutcome::Clean {
                mode, oid, bytes, ..
            } => bytes.is_some() || head.get(path) != Some(&(*mode, *oid)),
            PathOutcome::Delete => head.contains_key(path),
            PathOutcome::Conflict { .. } => true,
        };
        if !touched {
            continue;
        }
        let in_index = index.get(path).copied();
        if in_index != head.get(path).copied() {
            blocked.push(path.clone());
            continue;
        }
        match entries.iter().find(|e| e.path == *path && e.stage() == 0) {
            Some(entry) => {
                let work = repo.work_state(host, entry)?.map(|(m, o, _, _)| (m, o));
                if work != in_index {
                    blocked.push(path.clone());
                }
            }
            None => {
                let will_write = matches!(
                    outcome,
                    PathOutcome::Clean { bytes: Some(_), .. }
                        | PathOutcome::Conflict {
                            work_write: Some(_),
                            ..
                        }
                );
                if will_write
                    && host
                        .stat(&repo.path(path))
                        .is_some_and(|s| s.kind != FileKind::Dir)
                {
                    untracked.push(path.clone());
                }
            }
        }
    }

    if !blocked.is_empty() {
        let mut text = format!(
            "error: Your local changes to the following files would be overwritten by {verb}:\n"
        );
        for p in &blocked {
            text.push_str(&format!("\t{p}\n"));
        }
        text.push_str(&format!(
            "Please commit your changes or stash them before you {verb}.\nAborting"
        ));
        return Err(text);
    }
    if !untracked.is_empty() {
        let mut text = format!(
            "error: The following untracked working tree files would be overwritten by {verb}:\n"
        );
        for p in &untracked {
            text.push_str(&format!("\t{p}\n"));
        }
        text.push_str(&format!(
            "Please move or remove them before you {verb}.\nAborting"
        ));
        return Err(text);
    }
    Ok(())
}

/// Apply a pre-validated [`TreeMerge`] to the work tree and `.git/index`.
/// Deletions run before writes so file <-> directory replacements never collide.
pub(super) fn apply_tree_merge(
    host: &mut dyn Host,
    repo: &Repo,
    old_entries: &[Entry],
    merge: &TreeMerge,
) -> Result<Vec<Entry>, String> {
    let old_stage0: BTreeMap<&str, &Entry> = old_entries
        .iter()
        .filter(|e| e.stage() == 0)
        .map(|e| (e.path.as_str(), e))
        .collect();

    // 1. Apply deletions first.
    for (path, outcome) in &merge.outcomes {
        if matches!(outcome, PathOutcome::Delete) {
            repo.remove_file(host, path);
        }
    }

    // 2. Apply writes and assemble the new index.
    let mut fresh = Vec::new();
    for (path, outcome) in &merge.outcomes {
        match outcome {
            PathOutcome::Delete => {}
            PathOutcome::Clean { mode, oid, bytes } => {
                if let Some(data) = bytes {
                    let stat = repo.checkout_file(host, path, *mode, data)?;
                    fresh.push(Entry::new(path, *oid, *mode, Some(&stat)));
                } else if let Some(&prev) = old_stage0.get(path.as_str()) {
                    if (prev.mode, prev.oid) == (*mode, *oid) {
                        fresh.push(prev.clone());
                    } else {
                        fresh.push(Entry::new(path, *oid, *mode, None));
                    }
                } else {
                    fresh.push(Entry::new(path, *oid, *mode, None));
                }
            }
            PathOutcome::Conflict {
                base,
                ours,
                theirs,
                work_write,
            } => {
                if let Some((mode, data)) = work_write {
                    // Only write if a directory is not occupying `path` (D/F collision).
                    if !host
                        .stat(&repo.path(path))
                        .is_some_and(|s| s.kind == FileKind::Dir)
                    {
                        let _ = repo.checkout_file(host, path, *mode, data)?;
                    }
                }
                if let Some((mode, oid)) = base {
                    fresh.push(Entry::staged(path, *oid, *mode, 1));
                }
                if let Some((mode, oid)) = ours {
                    fresh.push(Entry::staged(path, *oid, *mode, 2));
                }
                if let Some((mode, oid)) = theirs {
                    fresh.push(Entry::staged(path, *oid, *mode, 3));
                }
            }
        }
    }

    repo.write_index(host, &mut fresh)?;
    Ok(fresh)
}

/// Emit any binary warnings to stderr and conflict lines to stdout.
pub(super) fn report_conflicts(host: &mut dyn Host, merge: &TreeMerge) {
    for w in &merge.warnings {
        host.err(w);
    }
    for c in &merge.conflicts {
        cmd::out(host, &format!("{c}\n"));
    }
}
