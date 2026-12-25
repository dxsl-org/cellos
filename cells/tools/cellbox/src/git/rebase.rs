//! Local non-interactive `git rebase`: `[--onto <newbase>] <upstream> [<branch>]`,
//! `--continue`, `--skip`, and `--abort`.
//!
//! State is stored in `.git/rebase-merge/` + `.git/REBASE_HEAD` + `.git/MERGE_MSG`
//! using git's standard layout so host `git status` recognizes an in-progress rebase.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::cmd::{
    ancestors, branch_of, clean_message, hard_reset, index_snap, out, switch_to, switch_tree,
    unknown_option, write_commit, HISTORY_MAX, R,
};
use super::diff;
use super::merge3::{apply_tree_merge, check_worktree_safety, merge_snaps, report_conflicts};
use super::object::{Oid, Snap};
use super::{join, mkdirs, FileKind, Head, Host, Repo};

const STATE_DIR: &str = "rebase-merge";

pub(super) fn rebase(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut onto_spec: Option<&str> = None;
    let mut cont = false;
    let mut skip = false;
    let mut abort = false;
    let mut operands: Vec<&str> = Vec::new();

    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-i" | "--interactive" => {
                return Err(String::from(
                    "fatal: interactive rebase needs an editor; Cellos git runs non-interactively",
                ));
            }
            "--continue" => cont = true,
            "--skip" => skip = true,
            "--abort" => abort = true,
            "--onto" => {
                onto_spec = Some(
                    *it.next()
                        .ok_or("usage: git rebase --onto <newbase> <upstream>")?,
                );
            }
            a if a.starts_with("--onto=") => onto_spec = Some(&a[7..]),
            a if a.starts_with('-') => return Err(unknown_option("rebase", a)),
            a => operands.push(a),
        }
    }

    let action_count = usize::from(cont) + usize::from(skip) + usize::from(abort);
    if action_count > 1 {
        return Err(String::from(
            "fatal: --continue, --skip and --abort are mutually exclusive",
        ));
    }
    if abort {
        return rebase_abort(host, repo);
    }
    if cont {
        return rebase_continue(host, repo);
    }
    if skip {
        return rebase_skip(host, repo);
    }

    if repo.in_rebase(host) {
        return Err(String::from(
            "fatal: It seems that there is already a rebase-merge directory, and\n\
             I wonder if you are in the middle of another rebase.  If that is the\n\
             case, please try\n\tgit rebase (--continue | --abort | --skip)",
        ));
    }
    if !repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "fatal: You are in the middle of a merge; finish or abort it before rebasing.",
        ));
    }
    let raw = repo.read_index_raw(host)?;
    if !Repo::unmerged_paths(&raw).is_empty() {
        return Err(String::from(
            "error: cannot rebase: You have unmerged paths.",
        ));
    }

    if operands.is_empty() || operands.len() > 2 {
        return Err(String::from(
            "usage: git rebase [--onto <newbase>] <upstream> [<branch>] | --continue | --skip | --abort",
        ));
    }
    let upstream_spec = operands[0];
    if let Some(&branch_name) = operands.get(1) {
        switch_to(host, repo, branch_name)?;
    }

    require_clean_worktree(host, repo)?;

    let orig_head = repo
        .head_commit(host)?
        .ok_or_else(|| String::from("fatal: cannot rebase an unborn branch"))?;
    let upstream_oid = repo.rev(host, upstream_spec)?;
    let upstream_oid = repo.peel(host, &upstream_oid)?;
    let onto_oid = match onto_spec {
        Some(spec) => {
            let oid = repo.rev(host, spec)?;
            repo.peel(host, &oid)?
        }
        None => upstream_oid,
    };

    let head = repo.head(host)?;
    let head_name = match &head {
        Head::Branch(full) => full.clone(),
        Head::Detached(_) => String::from("detached HEAD"),
    };
    let display_branch = branch_of(&head).unwrap_or("HEAD").to_string();

    if onto_spec.is_none() {
        let anc_orig = ancestors(host, repo, &orig_head)?;
        if anc_orig.contains(&upstream_oid) {
            out(
                host,
                &format!("Current branch {display_branch} is up to date.\n"),
            );
            return Ok(0);
        }
        let anc_up = ancestors(host, repo, &upstream_oid)?;
        if anc_up.contains(&orig_head) {
            let from_snap = repo.snap(host, &orig_head)?;
            let to_snap = repo.snap(host, &upstream_oid)?;
            switch_tree(host, repo, &from_snap, &to_snap, "rebase")?;
            host.write(
                &join(&repo.git, "ORIG_HEAD"),
                format!("{}\n", orig_head.hex()).as_bytes(),
            )?;
            repo.advance_head(host, &upstream_oid)?;
            out(
                host,
                &format!("Fast-forwarded {display_branch} to {upstream_spec}.\n"),
            );
            return Ok(0);
        }
    }

    // Collect non-merge commits in `upstream..orig_head` in topological oldest-first order.
    let mut hide = ancestors(host, repo, &upstream_oid)?;
    if onto_oid != upstream_oid {
        hide.extend(ancestors(host, repo, &onto_oid)?);
    }
    let commits = collect_linear_commits(host, repo, &orig_head, &hide)?;

    // Check out `onto` in detached HEAD mode (checking untracked collisions first).
    let orig_snap = repo.snap(host, &orig_head)?;
    let onto_snap = repo.snap(host, &onto_oid)?;
    switch_tree(host, repo, &orig_snap, &onto_snap, "rebase")?;
    host.write(
        &join(&repo.git, "ORIG_HEAD"),
        format!("{}\n", orig_head.hex()).as_bytes(),
    )?;
    repo.set_head(host, &Head::Detached(onto_oid))?;

    if commits.is_empty() {
        finish_head(host, repo, &head_name, &onto_oid)?;
        out(
            host,
            &format!("Successfully rebased and updated {head_name}.\n"),
        );
        return Ok(0);
    }

    // Initialize `.git/rebase-merge/`.
    let dir = join(&repo.git, STATE_DIR);
    mkdirs(host, &dir)?;
    host.write(
        &join(&dir, "head-name"),
        format!("{head_name}\n").as_bytes(),
    )?;
    host.write(
        &join(&dir, "orig-head"),
        format!("{}\n", orig_head.hex()).as_bytes(),
    )?;
    host.write(
        &join(&dir, "onto"),
        format!("{}\n", onto_oid.hex()).as_bytes(),
    )?;
    host.write(&join(&dir, "msgnum"), b"0\n")?;
    host.write(
        &join(&dir, "end"),
        format!("{}\n", commits.len()).as_bytes(),
    )?;
    host.write(&join(&dir, "done"), b"")?;

    let mut todo = String::new();
    for oid in &commits {
        let c = repo.read_commit(host, oid)?;
        todo.push_str(&format!("pick {} {}\n", oid.hex(), c.subject()));
    }
    host.write(&join(&dir, "git-rebase-todo"), todo.as_bytes())?;

    apply_remaining(host, repo)
}

fn require_clean_worktree(host: &mut dyn Host, repo: &mut Repo) -> Result<(), String> {
    let head = repo.head_snap(host)?;
    let entries = repo.read_index_raw(host)?;
    let index = index_snap(&entries);
    if !diff::changes(&head, &index, &|_| true).is_empty() {
        return Err(String::from(
            "error: cannot rebase: Your index contains uncommitted changes.\n\
             error: Please commit or stash them.",
        ));
    }
    for e in &entries {
        if e.stage() != 0 {
            continue;
        }
        let work = repo.work_state(host, e)?.map(|(m, o, _, _)| (m, o));
        if work != Some((e.mode, e.oid)) {
            return Err(String::from(
                "error: cannot rebase: You have unstaged changes.\n\
                 error: Please commit or stash them.",
            ));
        }
    }
    Ok(())
}

/// Collect commits reachable from `tip` and not in `hide` in topological oldest-first order,
/// skipping merge commits (`parents.len() > 1`), using an iterative post-order DFS.
fn collect_linear_commits(
    host: &mut dyn Host,
    repo: &mut Repo,
    tip: &Oid,
    hide: &BTreeSet<Oid>,
) -> Result<Vec<Oid>, String> {
    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    let mut stack: Vec<(Oid, bool)> = vec![(*tip, false)];

    while let Some((oid, expanded)) = stack.pop() {
        if hide.contains(&oid) {
            continue;
        }
        if expanded {
            let c = repo.read_commit(host, &oid)?;
            if c.parents.len() <= 1 {
                order.push(oid);
            }
            continue;
        }
        if !visited.insert(oid) {
            continue;
        }
        if visited.len() > HISTORY_MAX {
            return Err(format!("fatal: more than {HISTORY_MAX} commits"));
        }
        let c = repo.read_commit(host, &oid)?;
        stack.push((oid, true));
        // Push parents in reverse so the first parent is explored first.
        for parent in c.parents.iter().rev() {
            if !hide.contains(parent) && !visited.contains(parent) {
                stack.push((*parent, false));
            }
        }
    }
    Ok(order)
}

fn read_state_file(host: &mut dyn Host, repo: &Repo, name: &str) -> Result<String, String> {
    let path = join(&join(&repo.git, STATE_DIR), name);
    let data = host
        .read(&path, 4 * 1024 * 1024)?
        .ok_or_else(|| format!("fatal: corrupt rebase state (missing {name})"))?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

fn read_state_oid(host: &mut dyn Host, repo: &Repo, name: &str) -> Result<Oid, String> {
    let text = read_state_file(host, repo, name)?;
    Oid::from_hex(text.trim()).ok_or_else(|| format!("fatal: corrupt OID in rebase-merge/{name}"))
}

fn remove_tree(host: &mut dyn Host, dir: &str) {
    if let Some(entries) = host.list(dir) {
        for (name, kind) in entries {
            let child = join(dir, &name);
            if kind == FileKind::Dir {
                remove_tree(host, &child);
            } else {
                let _ = host.remove(&child);
            }
        }
    }
    let _ = host.rmdir(dir);
}

fn cleanup_rebase_state(host: &mut dyn Host, repo: &Repo) {
    let _ = host.remove(&join(&repo.git, "REBASE_HEAD"));
    let _ = host.remove(&join(&repo.git, "MERGE_MSG"));
    remove_tree(host, &join(&repo.git, STATE_DIR));
}

fn finish_head(
    host: &mut dyn Host,
    repo: &Repo,
    head_name: &str,
    final_oid: &Oid,
) -> Result<(), String> {
    if head_name.starts_with("refs/heads/") {
        repo.write_ref(host, head_name, final_oid)?;
        repo.set_head(host, &Head::Branch(String::from(head_name)))?;
    } else {
        repo.set_head(host, &Head::Detached(*final_oid))?;
    }
    Ok(())
}

fn pop_next_todo(host: &mut dyn Host, repo: &Repo) -> Result<Option<(Oid, String)>, String> {
    let dir = join(&repo.git, STATE_DIR);
    let todo = read_state_file(host, repo, "git-rebase-todo")?;
    let mut lines = todo.lines();
    let mut picked: Option<(Oid, String, String)> = None;
    let mut rest = String::new();
    for line in lines.by_ref() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(3, ' ');
        let cmd_word = parts.next().unwrap_or("");
        let hex = parts.next().unwrap_or("");
        let subj = parts.next().unwrap_or("").to_string();
        if cmd_word != "pick" {
            return Err(format!(
                "fatal: unsupported rebase todo command '{cmd_word}'"
            ));
        }
        let oid =
            Oid::from_hex(hex).ok_or_else(|| format!("fatal: invalid commit in todo: {hex}"))?;
        picked = Some((oid, subj, trimmed.to_string()));
        break;
    }
    for line in lines {
        rest.push_str(line);
        rest.push('\n');
    }
    let Some((oid, subj, raw_line)) = picked else {
        return Ok(None);
    };
    host.write(&join(&dir, "git-rebase-todo"), rest.as_bytes())?;
    let mut done = read_state_file(host, repo, "done").unwrap_or_default();
    done.push_str(&raw_line);
    done.push('\n');
    host.write(&join(&dir, "done"), done.as_bytes())?;
    let msgnum: usize = read_state_file(host, repo, "msgnum")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
        + 1;
    host.write(&join(&dir, "msgnum"), format!("{msgnum}\n").as_bytes())?;
    Ok(Some((oid, subj)))
}

fn apply_remaining(host: &mut dyn Host, repo: &mut Repo) -> R {
    let dir = join(&repo.git, STATE_DIR);
    while let Some((pick_oid, subj)) = pop_next_todo(host, repo)? {
        let pick_commit = repo.read_commit(host, &pick_oid)?;
        let current_head = repo
            .head_commit(host)?
            .ok_or_else(|| String::from("fatal: detached HEAD lost during rebase"))?;
        let current_commit = repo.read_commit(host, &current_head)?;
        let parent_snap = match pick_commit.parents.first() {
            Some(p) => repo.snap(host, p)?,
            None => Snap::new(),
        };
        let ours_snap = repo.snap(host, &current_head)?;
        let theirs_snap = repo.snap(host, &pick_oid)?;
        let theirs_label = format!("{} ({})", pick_oid.short(), pick_commit.subject());
        let result = merge_snaps(
            host,
            repo,
            &parent_snap,
            &ours_snap,
            &theirs_snap,
            "HEAD",
            &theirs_label,
        )?;
        let entries = repo.read_index_raw(host)?;
        check_worktree_safety(host, repo, &ours_snap, &entries, &result, "rebase")?;

        if result.is_clean() {
            let tree_oid = repo.store.write_snap(host, &result.clean_snap())?;
            if tree_oid == current_commit.tree {
                out(
                    host,
                    &format!(
                        "dropping {} {} -- patch contents already upstream\n",
                        pick_oid.short(),
                        subj
                    ),
                );
                continue;
            }
            apply_tree_merge(host, repo, &entries, &result)?;
            let new_oid = write_commit(
                host,
                repo,
                tree_oid,
                vec![current_head],
                pick_commit.author,
                pick_commit.message,
            )?;
            repo.advance_head(host, &new_oid)?;
        } else {
            apply_tree_merge(host, repo, &entries, &result)?;
            host.write(
                &join(&dir, "stopped-sha"),
                format!("{}\n", pick_oid.hex()).as_bytes(),
            )?;
            host.write(&join(&dir, "message"), pick_commit.message.as_bytes())?;
            host.write(
                &join(&repo.git, "REBASE_HEAD"),
                format!("{}\n", pick_oid.hex()).as_bytes(),
            )?;
            host.write(
                &join(&repo.git, "MERGE_MSG"),
                pick_commit.message.as_bytes(),
            )?;
            report_conflicts(host, &result);
            host.err(&format!(
                "error: could not apply {}... {}",
                pick_oid.short(),
                pick_commit.subject()
            ));
            host.err("hint: Resolve all conflicts manually, mark them as resolved with");
            host.err(
                "hint: \"git add/rm <conflicted_files>\", then run \"git rebase --continue\".",
            );
            host.err("hint: You can instead skip this commit: run \"git rebase --skip\".");
            host.err("hint: To abort and get back to the state before \"git rebase\", run \"git rebase --abort\".");
            return Ok(1);
        }
    }

    let head_name = read_state_file(host, repo, "head-name")?.trim().to_string();
    let final_oid = repo
        .head_commit(host)?
        .ok_or_else(|| String::from("fatal: HEAD missing at rebase finish"))?;
    finish_head(host, repo, &head_name, &final_oid)?;
    cleanup_rebase_state(host, repo);
    out(
        host,
        &format!("Successfully rebased and updated {head_name}.\n"),
    );
    Ok(0)
}

fn rebase_continue(host: &mut dyn Host, repo: &mut Repo) -> R {
    if !repo.in_rebase(host) {
        return Err(String::from("fatal: No rebase in progress?"));
    }
    let entries = repo.read_index_raw(host)?;
    let unmerged = Repo::unmerged_paths(&entries);
    if !unmerged.is_empty() {
        for p in &unmerged {
            out(host, &format!("{p}: needs merge\n"));
        }
        host.err("You must edit all merge conflicts and then");
        host.err("mark them as resolved using git add");
        return Ok(1);
    }
    let dir = join(&repo.git, STATE_DIR);
    if let Ok(stopped_oid) = read_state_oid(host, repo, "stopped-sha") {
        let orig_commit = repo.read_commit(host, &stopped_oid)?;
        let current_head = repo
            .head_commit(host)?
            .ok_or_else(|| String::from("fatal: HEAD missing during rebase --continue"))?;
        let current_commit = repo.read_commit(host, &current_head)?;
        let mut sorted = entries;
        sorted.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        let tree_oid = repo.store.write_tree(host, &sorted)?;
        if tree_oid == current_commit.tree {
            out(
                host,
                "No changes - did you forget to use 'git add'?\n\
                 If there is nothing left to stage, chances are that something else\n\
                 already introduced the same changes; you might want to skip this patch.\n",
            );
            return Ok(1);
        }
        let msg = read_state_file(host, repo, "message")
            .ok()
            .map(|m| clean_message(&m))
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| orig_commit.message.clone());
        let new_oid = write_commit(
            host,
            repo,
            tree_oid,
            vec![current_head],
            orig_commit.author,
            msg,
        )?;
        repo.advance_head(host, &new_oid)?;
        let _ = host.remove(&join(&dir, "stopped-sha"));
        let _ = host.remove(&join(&repo.git, "REBASE_HEAD"));
        let _ = host.remove(&join(&repo.git, "MERGE_MSG"));
    }
    apply_remaining(host, repo)
}

fn rebase_skip(host: &mut dyn Host, repo: &mut Repo) -> R {
    if !repo.in_rebase(host) {
        return Err(String::from("fatal: No rebase in progress?"));
    }
    let current_head = repo
        .head_commit(host)?
        .ok_or_else(|| String::from("fatal: HEAD missing during rebase --skip"))?;
    let head_snap = repo.snap(host, &current_head)?;
    hard_reset(host, repo, &head_snap)?;
    let dir = join(&repo.git, STATE_DIR);
    let _ = host.remove(&join(&dir, "stopped-sha"));
    let _ = host.remove(&join(&repo.git, "REBASE_HEAD"));
    let _ = host.remove(&join(&repo.git, "MERGE_MSG"));
    apply_remaining(host, repo)
}

fn rebase_abort(host: &mut dyn Host, repo: &mut Repo) -> R {
    if !repo.in_rebase(host) {
        return Err(String::from("fatal: No rebase in progress?"));
    }
    let orig_head = read_state_oid(host, repo, "orig-head")?;
    let head_name = read_state_file(host, repo, "head-name")?.trim().to_string();
    let orig_snap = repo.snap(host, &orig_head)?;
    hard_reset(host, repo, &orig_snap)?;
    finish_head(host, repo, &head_name, &orig_head)?;
    cleanup_rebase_state(host, repo);
    Ok(0)
}
