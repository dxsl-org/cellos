//! Local `git merge`: fast-forward, `--no-ff`, `--ff-only`, `--squash`, 3-way merge
//! with conflict stages `1..=3`, `--continue`, and `--abort`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::cmd::{
    clean_message, commit, hard_reset, index_snap, out, switch_tree, unknown_option, write_commit,
    R,
};
use super::diff;
use super::merge3::{
    apply_tree_merge, check_worktree_safety, merge_base, merge_snaps, report_conflicts,
};
use super::object::Snap;
use super::{absolute, join, Host, Repo};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FfMode {
    Default,
    NoFf,
    FfOnly,
}

pub(super) fn merge(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut ff = FfMode::Default;
    let mut squash = false;
    let mut allow_unrelated = false;
    let mut abort = false;
    let mut cont = false;
    let mut messages: Vec<String> = Vec::new();
    let mut targets: Vec<&str> = Vec::new();

    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--abort" => abort = true,
            "--continue" => cont = true,
            "--ff" => ff = FfMode::Default,
            "--no-ff" => ff = FfMode::NoFf,
            "--ff-only" => ff = FfMode::FfOnly,
            "--squash" => squash = true,
            "--no-squash" => squash = false,
            "--no-edit" | "--edit" => {}
            "--allow-unrelated-histories" => allow_unrelated = true,
            "-m" | "--message" => messages.push(
                it.next()
                    .ok_or("error: switch `m' requires a value")?
                    .to_string(),
            ),
            a if a.starts_with("--message=") => messages.push(a[10..].to_string()),
            "-F" | "--file" => {
                let file = it.next().ok_or("error: switch `F' requires a value")?;
                let path = absolute(&repo.path(&repo.prefix), file);
                let data = host
                    .read(&path, 1 << 20)?
                    .ok_or_else(|| format!("fatal: could not read log file '{file}'"))?;
                messages.push(String::from_utf8_lossy(&data).into_owned());
            }
            a if a.starts_with('-') => return Err(unknown_option("merge", a)),
            a => targets.push(a),
        }
    }

    if abort {
        if !targets.is_empty() || cont {
            return Err(String::from("usage: git merge --abort"));
        }
        return merge_abort(host, repo);
    }
    if cont {
        if !targets.is_empty() {
            return Err(String::from("usage: git merge --continue"));
        }
        return merge_continue(host, repo);
    }
    if targets.len() != 1 {
        return Err(String::from(
            "usage: git merge [--ff | --no-ff | --ff-only] [--squash] [-m <msg>] <commit> | --continue | --abort",
        ));
    }
    let target_spec = targets[0];

    if !repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "fatal: You have not concluded your merge (MERGE_HEAD exists).\n\
             hint: Please, commit your changes before merging.",
        ));
    }
    if repo.in_rebase(host) {
        return Err(String::from(
            "fatal: You are in the middle of a rebase; finish or abort it before merging.",
        ));
    }
    let entries = repo.read_index_raw(host)?;
    if !Repo::unmerged_paths(&entries).is_empty() {
        return Err(String::from(
            "error: Merging is not possible because you have unmerged files.\n\
             hint: Fix them up in the work tree, and then use 'git add/rm <file>'\n\
             hint: as appropriate to mark resolution and make a commit.\n\
             fatal: Exiting because of an unresolved conflict.",
        ));
    }

    let target_oid = repo.rev(host, target_spec)?;
    let target_oid = repo.peel(host, &target_oid)?;
    let target_commit = repo.read_commit(host, &target_oid)?;
    let target_snap = repo.snap(host, &target_oid)?;

    // Unborn HEAD: fast-forward into target when permitted.
    let Some(head_oid) = repo.head_commit(host)? else {
        if ff == FfMode::NoFf {
            return Err(String::from(
                "fatal: Non-fast-forward commit does not make sense into an empty head",
            ));
        }
        switch_tree(host, repo, &Snap::new(), &target_snap, "merge")?;
        if squash {
            let msg = format!(
                "Squashed commit of the following:\n\ncommit {}\n\n    {}\n",
                target_oid.hex(),
                target_commit.subject()
            );
            host.write(&join(&repo.git, "SQUASH_MSG"), msg.as_bytes())?;
            out(
                host,
                "Squash commit -- not updating HEAD\n\
                 Automatic merge went well; stopped before committing as requested\n",
            );
        } else {
            repo.advance_head(host, &target_oid)?;
            out(host, &format!("Fast-forward to {}\n", target_oid.short()));
        }
        return Ok(0);
    };

    let base_oid = merge_base(host, repo, &head_oid, &target_oid)?;
    if base_oid == Some(target_oid) {
        out(host, "Already up to date.\n");
        return Ok(0);
    }
    if base_oid.is_none() && !allow_unrelated {
        return Err(String::from("fatal: refusing to merge unrelated histories"));
    }

    let head_snap = repo.snap(host, &head_oid)?;

    // Fast-forward path.
    if base_oid == Some(head_oid) && ff != FfMode::NoFf {
        switch_tree(host, repo, &head_snap, &target_snap, "merge")?;
        if squash {
            let msg = format!(
                "Squashed commit of the following:\n\ncommit {}\n\n    {}\n",
                target_oid.hex(),
                target_commit.subject()
            );
            host.write(&join(&repo.git, "SQUASH_MSG"), msg.as_bytes())?;
            out(
                host,
                &format!(
                    "Updating {}..{}\nFast-forward (no commit created; -m option ignored)\nSquash commit -- not updating HEAD\n",
                    head_oid.short(),
                    target_oid.short()
                ),
            );
            return Ok(0);
        }
        host.write(
            &join(&repo.git, "ORIG_HEAD"),
            format!("{}\n", head_oid.hex()).as_bytes(),
        )?;
        repo.advance_head(host, &target_oid)?;
        out(
            host,
            &format!(
                "Updating {}..{}\nFast-forward\n",
                head_oid.short(),
                target_oid.short()
            ),
        );
        return Ok(0);
    }

    if ff == FfMode::FfOnly {
        return Err(String::from(
            "fatal: Not possible to fast-forward, aborting.",
        ));
    }

    // Refuse when the index already has staged changes differing from HEAD.
    let index = index_snap(&entries);
    if !diff::changes(&head_snap, &index, &|_| true).is_empty() {
        return Err(String::from(
            "error: Your local changes to the index would be overwritten by merge.\n\
             Please commit your changes or stash them before you merge.\nAborting",
        ));
    }

    let base_snap = match base_oid {
        Some(oid) => repo.snap(host, &oid)?,
        None => Snap::new(),
    };
    let result = merge_snaps(
        host,
        repo,
        &base_snap,
        &head_snap,
        &target_snap,
        "HEAD",
        target_spec,
    )?;

    check_worktree_safety(host, repo, &head_snap, &entries, &result, "merge")?;

    let default_msg = if repo
        .resolve_ref(host, &format!("refs/heads/{target_spec}"))?
        .is_some()
    {
        format!("Merge branch '{target_spec}'\n")
    } else {
        format!("Merge commit '{target_spec}'\n")
    };
    let message = if messages.is_empty() {
        default_msg
    } else {
        clean_message(&messages.join("\n\n"))
    };
    if message.is_empty() {
        return Err(String::from("Aborting merge due to empty commit message."));
    }

    host.write(
        &join(&repo.git, "ORIG_HEAD"),
        format!("{}\n", head_oid.hex()).as_bytes(),
    )?;
    apply_tree_merge(host, repo, &entries, &result)?;

    if result.is_clean() {
        if squash {
            let squash_msg = format!(
                "Squashed commit of the following:\n\ncommit {}\n\n    {}\n",
                target_oid.hex(),
                target_commit.subject()
            );
            host.write(&join(&repo.git, "SQUASH_MSG"), squash_msg.as_bytes())?;
            out(
                host,
                "Squash commit -- not updating HEAD\n\
                 Automatic merge went well; stopped before committing as requested\n",
            );
            return Ok(0);
        }
        let tree_oid = repo.store.write_snap(host, &result.clean_snap())?;
        let author = repo.ident(host, "AUTHOR")?;
        let commit_oid = write_commit(
            host,
            repo,
            tree_oid,
            vec![head_oid, target_oid],
            author,
            message,
        )?;
        repo.advance_head(host, &commit_oid)?;
        out(host, "Merge made by the 'ort' strategy.\n");
        Ok(0)
    } else {
        let mut msg_body = message;
        if !msg_body.ends_with('\n') {
            msg_body.push('\n');
        }
        msg_body.push_str("\n# Conflicts:\n");
        for p in &result.conflict_paths {
            msg_body.push_str(&format!("#\t{p}\n"));
        }
        if squash {
            host.write(&join(&repo.git, "SQUASH_MSG"), msg_body.as_bytes())?;
        } else {
            host.write(
                &join(&repo.git, "MERGE_HEAD"),
                format!("{}\n", target_oid.hex()).as_bytes(),
            )?;
            host.write(&join(&repo.git, "MERGE_MSG"), msg_body.as_bytes())?;
            let mode_text = if ff == FfMode::NoFf { "no-ff" } else { "" };
            host.write(&join(&repo.git, "MERGE_MODE"), mode_text.as_bytes())?;
        }
        report_conflicts(host, &result);
        out(
            host,
            "Automatic merge failed; fix conflicts and then commit the result.\n",
        );
        Ok(1)
    }
}

fn merge_abort(host: &mut dyn Host, repo: &mut Repo) -> R {
    if repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "fatal: There is no merge to abort (MERGE_HEAD missing).",
        ));
    }
    let head_snap = repo.head_snap(host)?;
    hard_reset(host, repo, &head_snap)?;
    repo.clear_merge_state(host);
    Ok(0)
}

fn merge_continue(host: &mut dyn Host, repo: &mut Repo) -> R {
    if repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "fatal: There is no merge in progress (MERGE_HEAD missing).",
        ));
    }
    commit(host, repo, &["--no-edit"])
}
