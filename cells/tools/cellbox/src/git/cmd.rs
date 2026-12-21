//! The `git` subcommands. Output and statuses follow git: diagnostics on stderr,
//! `fatal:` → 128, `error:` → 1, usage → 129.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::diff::{self, Change, Side};
use super::index::Entry;
use super::object::{self, Kind, Oid, Snap, MODE_GITLINK};
use super::{absolute, join, mkdirs, under, FileKind, Head, Host, Ignore, Repo, GLOBAL_CONFIG};

pub(super) type R = Result<i32, String>;

const COMMANDS: &[&str] = &[
    "add",
    "rm",
    "mv",
    "restore",
    "status",
    "diff",
    "log",
    "show",
    "commit",
    "branch",
    "switch",
    "checkout",
    "merge",
    "rebase",
    "reset",
    "tag",
    "stash",
    "rev-parse",
    "cat-file",
    "ls-files",
    "hash-object",
    "remote",
    "fetch",
    "pull",
    "push",
];
const USAGE: &str = "usage: git <command> [<args>]\n\n  init clone config remote fetch pull push add rm mv restore status diff log show\n  commit branch switch checkout merge rebase reset tag stash rev-parse cat-file ls-files hash-object\n\nTransports: ssh://, user@host:path, http://, https://, git://, file://, local paths.\n";
/// Most commits one history walk visits.
pub(super) const HISTORY_MAX: usize = 100_000;
const NULL_OID: &str = "0000000000000000000000000000000000000000";
const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Run `git ARGS` with the current directory `cwd`; returns the exit status.
pub fn run(host: &mut dyn Host, cwd: &str, args: &[String]) -> i32 {
    run_inner(host, cwd, args, &mut super::remote::NetCtx::LocalOnly)
}

/// Run `git ARGS` inside `/bin/cellbox-ssh` with outbound network & KMS SSH rights.
#[cfg(all(not(test), not(feature = "shell_test")))]
pub fn run_with_net(
    host: &mut dyn Host,
    cwd: &str,
    args: &[String],
    session: Option<&mut terminal_sdk::session::TerminalSession>,
) -> i32 {
    run_inner(
        host,
        cwd,
        args,
        &mut super::remote::NetCtx::CellosNet(session),
    )
}

#[cfg(test)]
pub(super) fn run_with_transport(
    host: &mut dyn Host,
    cwd: &str,
    args: &[String],
    transport: &mut dyn super::transport::GitTransport,
) -> i32 {
    run_inner(
        host,
        cwd,
        args,
        &mut super::remote::NetCtx::Injected(transport),
    )
}

fn run_inner(
    host: &mut dyn Host,
    cwd: &str,
    args: &[String],
    net: &mut super::remote::NetCtx<'_>,
) -> i32 {
    let Some((sub, rest)) = args.split_first() else {
        host.out(USAGE.as_bytes());
        return 1;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let result = match sub.as_str() {
        "init" => init(host, cwd, &rest),
        "clone" => super::remote::clone(host, cwd, &rest, net),
        "config" => config(host, cwd, &rest),
        "help" | "--help" | "-h" => {
            host.out(USAGE.as_bytes());
            Ok(0)
        }
        "version" | "--version" => {
            host.out(b"git version 2.43.0.cellos\n");
            Ok(0)
        }
        "submodule" => Err(String::from(
            "fatal: 'git submodule' is not supported by Cellos git",
        )),
        name if COMMANDS.contains(&name) => match Repo::discover(host, cwd) {
            Ok(mut repo) => dispatch(host, &mut repo, cwd, name, &rest, net),
            Err(why) => Err(why),
        },
        name => {
            host.err(&format!(
                "git: '{name}' is not a git command. See 'git --help'."
            ));
            return 1;
        }
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            for line in message.lines() {
                host.err(line);
            }
            if message.lines().any(|l| l.starts_with("fatal:")) {
                128
            } else if message.starts_with("usage:") {
                129
            } else {
                1
            }
        }
    }
}

fn dispatch(
    host: &mut dyn Host,
    repo: &mut Repo,
    cwd: &str,
    sub: &str,
    args: &[&str],
    net: &mut super::remote::NetCtx<'_>,
) -> R {
    match sub {
        "add" => add(host, repo, args),
        "rm" => rm(host, repo, args),
        "mv" => mv(host, repo, args),
        "restore" => restore(host, repo, args),
        "status" => status(host, repo, args),
        "diff" => diff_cmd(host, repo, args),
        "log" => log(host, repo, args),
        "show" => show(host, repo, args),
        "commit" => commit(host, repo, args),
        "branch" => branch(host, repo, args),
        "switch" => switch(host, repo, args),
        "checkout" => checkout(host, repo, args),
        "merge" => super::merge::merge(host, repo, args),
        "rebase" => super::rebase::rebase(host, repo, args),
        "reset" => reset(host, repo, args),
        "tag" => tag(host, repo, args),
        "stash" => stash(host, repo, args),
        "rev-parse" => rev_parse(host, repo, args),
        "cat-file" => cat_file(host, repo, args),
        "ls-files" => ls_files(host, repo, args),
        "remote" => super::remote::remote(host, repo, args),
        "fetch" => super::remote::fetch(host, repo, cwd, args, net),
        "pull" => super::remote::pull(host, repo, cwd, args, net),
        "push" => super::remote::push(host, repo, cwd, args, net),
        _ => hash_object(host, repo, args),
    }
}

// ── helpers ──────────────────────────────────────────────────────────────────

pub(super) fn out(host: &mut dyn Host, text: &str) {
    host.out(text.as_bytes());
}

/// Arguments before and after `--`.
fn split_dashdash<'a>(args: &[&'a str]) -> (Vec<&'a str>, Option<Vec<&'a str>>) {
    match args.iter().position(|a| *a == "--") {
        Some(at) => (args[..at].to_vec(), Some(args[at + 1..].to_vec())),
        None => (args.to_vec(), None),
    }
}

pub(super) fn unknown_option(cmd: &str, arg: &str) -> String {
    format!("usage: git {cmd}: unknown option '{arg}'")
}

pub(super) fn index_snap(entries: &[Entry]) -> Snap {
    entries
        .iter()
        .filter(|e| e.stage() == 0)
        .map(|e| (e.path.clone(), (e.mode, e.oid)))
        .collect()
}

fn has_tracked_under(tracked: &BTreeSet<String>, dir: &str) -> bool {
    let prefix = format!("{dir}/");
    tracked.contains(dir)
        || tracked
            .range(prefix.clone()..)
            .next()
            .is_some_and(|t| t.starts_with(&prefix))
}

pub(super) fn blob(host: &mut dyn Host, repo: &mut Repo, oid: &Oid) -> Result<Vec<u8>, String> {
    let (kind, data) = repo.store.read(host, oid)?;
    if kind != Kind::Blob {
        return Err(format!("fatal: {} is not a blob", oid.hex()));
    }
    Ok(data)
}

/// Repository paths of the operands (relative to the current directory).
fn specs(repo: &Repo, operands: &[&str]) -> Result<Vec<String>, String> {
    operands.iter().map(|o| repo.rel(o)).collect()
}

fn keeper(specs: &[String]) -> impl Fn(&str) -> bool + '_ {
    move |p: &str| specs.is_empty() || specs.iter().any(|s| under(p, s))
}

/// The tracked paths as the work tree holds them.
struct Work {
    snap: Snap,
    /// Content read for paths whose stat did not match the index.
    data: BTreeMap<String, Vec<u8>>,
}

/// Compare the work tree with the index entries `keep` selects. Entries found
/// unchanged by content get their stat refreshed (`dirty` is then set).
fn scan(
    host: &mut dyn Host,
    repo: &Repo,
    entries: &mut [Entry],
    keep: &dyn Fn(&str) -> bool,
    dirty: &mut bool,
) -> Result<Work, String> {
    let mut work = Work {
        snap: Snap::new(),
        data: BTreeMap::new(),
    };
    for entry in entries.iter_mut() {
        if entry.stage() != 0 {
            continue;
        }
        if !keep(&entry.path) || entry.mode == MODE_GITLINK {
            work.snap
                .insert(entry.path.clone(), (entry.mode, entry.oid));
            continue;
        }
        if let Some((mode, oid, data, stat)) = repo.work_state(host, entry)? {
            if let Some(data) = data {
                if mode == entry.mode && oid == entry.oid {
                    entry.set_stat(&stat);
                    *dirty = true;
                } else {
                    work.data.insert(entry.path.clone(), data);
                }
            }
            work.snap.insert(entry.path.clone(), (mode, oid));
        }
    }
    Ok(work)
}

fn save_refreshed(host: &mut dyn Host, repo: &Repo, entries: &mut Vec<Entry>, dirty: bool) {
    if dirty {
        // A read-only work tree only loses the cache.
        let _ = repo.write_index(host, entries);
    }
}

/// Where the content of one side of a diff comes from.
enum Src<'a> {
    Store,
    Work(&'a Work),
}

fn side_data(
    host: &mut dyn Host,
    repo: &mut Repo,
    src: &Src<'_>,
    path: &str,
    side: Side,
) -> Result<Vec<u8>, String> {
    let Some((_, oid)) = side else {
        return Ok(Vec::new());
    };
    if let Src::Work(work) = src {
        if let Some(data) = work.data.get(path) {
            return Ok(data.clone());
        }
    }
    if side.is_some_and(|(mode, _)| mode == MODE_GITLINK) {
        return Ok(format!("Subproject commit {}\n", oid.hex()).into_bytes());
    }
    blob(host, repo, &oid)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Patch,
    Stat,
    NameOnly,
    NameStatus,
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn summary(files: usize, ins: usize, del: usize) -> String {
    let mut text = format!(" {files} file{} changed", plural(files));
    if ins > 0 || del == 0 {
        text.push_str(&format!(", {ins} insertion{}(+)", plural(ins)));
    }
    if del > 0 || ins == 0 {
        text.push_str(&format!(", {del} deletion{}(-)", plural(del)));
    }
    text
}

fn emit_changes(
    host: &mut dyn Host,
    repo: &mut Repo,
    changes: &[Change],
    left: &Src<'_>,
    right: &Src<'_>,
    fmt: Fmt,
) -> Result<(), String> {
    match fmt {
        Fmt::NameOnly => {
            for c in changes {
                out(host, &format!("{}\n", c.path));
            }
        }
        Fmt::NameStatus => {
            for c in changes {
                let letter = match (c.old, c.new) {
                    (None, _) => 'A',
                    (_, None) => 'D',
                    _ => 'M',
                };
                out(host, &format!("{letter}\t{}\n", c.path));
            }
        }
        Fmt::Patch => {
            for c in changes {
                let a = side_data(host, repo, left, &c.path, c.old)?;
                let b = side_data(host, repo, right, &c.path, c.new)?;
                let text = diff::patch(&c.path, c.old, &a, c.new, &b);
                host.out(&text);
            }
        }
        Fmt::Stat => {
            if changes.is_empty() {
                return Ok(());
            }
            let mut rows = Vec::new();
            let (mut ins, mut del) = (0, 0);
            for c in changes {
                let a = side_data(host, repo, left, &c.path, c.old)?;
                let b = side_data(host, repo, right, &c.path, c.new)?;
                if diff::is_binary(&a) || diff::is_binary(&b) {
                    rows.push((
                        c.path.clone(),
                        format!("Bin {} -> {} bytes", a.len(), b.len()),
                        0,
                        0,
                    ));
                    continue;
                }
                let (add, rem) = diff::counts(&a, &b);
                ins += add;
                del += rem;
                rows.push((c.path.clone(), String::new(), add, rem));
            }
            let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
            let most = rows.iter().map(|r| r.2 + r.3).max().unwrap_or(0);
            let digits = most.to_string().len();
            for (path, bin, add, rem) in &rows {
                if !bin.is_empty() {
                    out(host, &format!(" {path:<width$} | {bin}\n"));
                    continue;
                }
                let (mut p, mut m) = (*add, *rem);
                if most > 50 {
                    p = (p * 50).div_ceil(most);
                    m = (m * 50).div_ceil(most);
                }
                out(
                    host,
                    &format!(
                        " {path:<width$} | {:>digits$} {}{}\n",
                        add + rem,
                        "+".repeat(p),
                        "-".repeat(m)
                    ),
                );
            }
            out(host, &format!("{}\n", summary(rows.len(), ins, del)));
        }
    }
    Ok(())
}

fn git_date(sig: &str) -> String {
    let (_, secs, tz) = object::parse_sig(sig);
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let digits: i64 = tz.trim_start_matches(['+', '-']).parse().unwrap_or(0);
    let offset = sign * (digits / 100 * 3600 + digits % 100 * 60);
    let local = (secs + offset).max(0);
    let c = crate::mtime::civil(local as u64 * 1_000_000_000);
    format!(
        "{} {} {} {:02}:{:02}:{:02} {} {tz}",
        DAYS[(local / 86_400 % 7) as usize],
        MONTHS[(c.month - 1) as usize],
        c.day,
        c.hour,
        c.minute,
        c.second,
        c.year
    )
}

fn who(sig: &str) -> &str {
    object::parse_sig(sig).0
}

fn indent(message: &str) -> String {
    let mut text = String::new();
    for line in message.trim_end_matches('\n').lines() {
        if line.is_empty() {
            text.push('\n');
        } else {
            text.push_str(&format!("    {line}\n"));
        }
    }
    text
}

fn commit_header(oid: &Oid, c: &object::Commit) -> String {
    let mut text = format!("commit {}\n", oid.hex());
    if c.parents.len() > 1 {
        let short: Vec<String> = c.parents.iter().map(Oid::short).collect();
        text.push_str(&format!("Merge: {}\n", short.join(" ")));
    }
    text.push_str(&format!(
        "Author: {}\nDate:   {}\n\n{}",
        who(&c.author),
        git_date(&c.author),
        indent(&c.message)
    ));
    text
}

/// The commit's changes against its first parent (the empty tree for a root).
fn commit_changes(
    host: &mut dyn Host,
    repo: &mut Repo,
    c: &object::Commit,
    keep: &dyn Fn(&str) -> bool,
) -> Result<Vec<Change>, String> {
    let new = repo.snap(host, &c.tree)?;
    let old = match c.parents.first() {
        Some(parent) => repo.snap(host, parent)?,
        None => Snap::new(),
    };
    Ok(diff::changes(&old, &new, keep))
}

/// Commits reachable from `starts`, newest committer time first, stopping at `hide`.
fn history(
    host: &mut dyn Host,
    repo: &mut Repo,
    starts: &[Oid],
    hide: &BTreeSet<Oid>,
) -> Result<Vec<(Oid, object::Commit)>, String> {
    let mut queue: BTreeMap<(i64, usize), Oid> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut order = 0usize;
    for start in starts {
        let oid = repo.peel(host, start)?;
        if !hide.contains(&oid) && seen.insert(oid) {
            let c = repo.read_commit(host, &oid)?;
            queue.insert((object::parse_sig(&c.committer).1, usize::MAX - order), oid);
            order += 1;
        }
    }
    let mut out = Vec::new();
    while let Some((_, oid)) = queue.pop_last() {
        if out.len() >= HISTORY_MAX {
            return Err(format!("fatal: more than {HISTORY_MAX} commits"));
        }
        let c = repo.read_commit(host, &oid)?;
        for parent in &c.parents {
            if !hide.contains(parent) && seen.insert(*parent) {
                let pc = repo.read_commit(host, parent)?;
                queue.insert(
                    (object::parse_sig(&pc.committer).1, usize::MAX - order),
                    *parent,
                );
                order += 1;
            }
        }
        out.push((oid, c));
    }
    Ok(out)
}

pub(super) fn ancestors(
    host: &mut dyn Host,
    repo: &mut Repo,
    start: &Oid,
) -> Result<BTreeSet<Oid>, String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![repo.peel(host, start)?];
    while let Some(oid) = stack.pop() {
        if seen.len() >= HISTORY_MAX {
            return Err(format!("fatal: more than {HISTORY_MAX} commits"));
        }
        if seen.insert(oid) {
            stack.extend(repo.read_commit(host, &oid)?.parents);
        }
    }
    Ok(seen)
}

pub(super) fn branch_of(head: &Head) -> Option<&str> {
    match head {
        Head::Branch(name) => Some(name.strip_prefix("refs/heads/").unwrap_or(name)),
        Head::Detached(_) => None,
    }
}

fn valid_ref_name(name: &str) -> bool {
    !name.is_empty()
        && name != "HEAD"
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && !name.contains("/.")
        && !name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
}

pub(super) fn subject_line(
    host: &mut dyn Host,
    repo: &mut Repo,
    oid: &Oid,
) -> Result<String, String> {
    let c = repo.read_commit(host, oid)?;
    Ok(format!("{} {}", oid.short(), c.subject()))
}

// ── init and config ──────────────────────────────────────────────────────────

fn init(host: &mut dyn Host, cwd: &str, args: &[&str]) -> R {
    let mut quiet = false;
    let mut bare = false;
    let mut branch = None;
    let mut dir = None;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-q" | "--quiet" => quiet = true,
            "--bare" => bare = true,
            "-b" | "--initial-branch" => {
                branch = Some(
                    it.next()
                        .ok_or("usage: git init [-q] [--bare] [-b BRANCH] [DIR]")?
                        .to_string(),
                )
            }
            a if a.starts_with("--initial-branch=") => branch = Some(a[17..].to_string()),
            a if a.starts_with('-') => return Err(unknown_option("init", a)),
            a => dir = Some(a),
        }
    }
    let root = absolute(cwd, dir.unwrap_or("."));
    mkdirs(host, &root)?;
    let git = if bare {
        root.clone()
    } else {
        join(&root, ".git")
    };
    let again = host.stat(&join(&git, "HEAD")).is_some();
    if !again {
        let branch = match branch {
            Some(b) => b,
            None => host
                .read(GLOBAL_CONFIG, 1 << 20)?
                .and_then(|t| super::config_get(&String::from_utf8_lossy(&t), "init.defaultBranch"))
                .unwrap_or_else(|| String::from("master")),
        };
        if !valid_ref_name(&branch) {
            return Err(format!("fatal: invalid initial branch name: '{branch}'"));
        }
        for dir in [
            "objects/info",
            "objects/pack",
            "refs/heads",
            "refs/tags",
            "info",
        ] {
            mkdirs(host, &join(&git, dir))?;
        }
        host.write(
            &join(&git, "HEAD"),
            format!("ref: refs/heads/{branch}\n").as_bytes(),
        )?;
        let cfg = if bare {
            &b"[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = true\n"[..]
        } else {
            &b"[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tlogallrefupdates = true\n"[..]
        };
        host.write(&join(&git, "config"), cfg)?;
        host.write(
            &join(&git, "description"),
            b"Unnamed repository; edit this file 'description' to name the repository.\n",
        )?;
    }
    if !quiet {
        let verb = if again {
            "Reinitialized existing"
        } else {
            "Initialized empty"
        };
        out(host, &format!("{verb} Git repository in {git}/\n"));
    }
    Ok(0)
}

fn config(host: &mut dyn Host, cwd: &str, args: &[&str]) -> R {
    let mut global = false;
    let mut list = false;
    let mut words = Vec::new();
    for &arg in args {
        match arg {
            "--global" => global = true,
            "--local" => global = false,
            "--get" => {}
            "-l" | "--list" => list = true,
            a if a.starts_with('-') => return Err(unknown_option("config", a)),
            a => words.push(a),
        }
    }
    let repo = Repo::discover(host, cwd).ok();
    let local = repo.as_ref().map(|r| join(&r.git, "config"));
    let file = if global {
        Some(String::from(GLOBAL_CONFIG))
    } else {
        local.clone()
    };
    let read = |host: &mut dyn Host, path: &str| -> Result<String, String> {
        Ok(host
            .read(path, 1 << 20)?
            .map(|t| String::from_utf8_lossy(&t).into_owned())
            .unwrap_or_default())
    };
    if list {
        let mut files = vec![String::from(GLOBAL_CONFIG)];
        if !global {
            files.extend(local);
        }
        for path in files {
            for (k, v) in super::config_list(&read(host, &path)?) {
                out(host, &format!("{k}={v}\n"));
            }
        }
        return Ok(0);
    }
    match words.as_slice() {
        [key] => {
            let mut files = Vec::new();
            if !global {
                files.extend(local);
            }
            files.push(String::from(GLOBAL_CONFIG));
            for path in files {
                if let Some(value) = super::config_get(&read(host, &path)?, key) {
                    out(host, &format!("{value}\n"));
                    return Ok(0);
                }
            }
            Ok(1)
        }
        [key, value] => {
            let file = file.ok_or("fatal: not in a git directory")?;
            let text = super::config_set(&read(host, &file)?, key, value)
                .ok_or_else(|| format!("error: key does not contain a section: {key}"))?;
            host.write(&file, text.as_bytes())?;
            Ok(0)
        }
        _ => Err(String::from(
            "usage: git config [--global] [--list | KEY [VALUE]]",
        )),
    }
}

// ── add, rm, mv ──────────────────────────────────────────────────────────────

/// Work tree files the specs name. Explicitly named ignored files are returned apart.
/// Files to stage, and explicitly named paths that are ignored.
type Named = (Vec<(String, super::Stat)>, Vec<String>);

fn named_files(
    host: &mut dyn Host,
    repo: &Repo,
    specs: &[String],
    tracked: &BTreeSet<String>,
    ignore: &mut Ignore,
    force: bool,
) -> Result<Named, String> {
    let mut files = Vec::new();
    let mut ignored = Vec::new();
    let is_tracked = |p: &str| force || has_tracked_under(tracked, p);
    for spec in specs {
        if crate::glob::has_glob(spec) {
            for (rel, stat) in repo.walk(host, "", &is_tracked, ignore)? {
                if under(&rel, spec) {
                    files.push((rel, stat));
                }
            }
            continue;
        }
        match host.stat(&repo.path(spec)) {
            Some(stat) if stat.kind == FileKind::Dir => {
                if !spec.is_empty() && !is_tracked(spec) && ignore.ignored(host, repo, spec, true) {
                    ignored.push(spec.clone());
                    continue;
                }
                files.extend(repo.walk(host, spec, &is_tracked, ignore)?);
            }
            Some(stat) => {
                if !is_tracked(spec) && ignore.ignored(host, repo, spec, false) {
                    ignored.push(spec.clone());
                } else {
                    files.push((spec.clone(), stat));
                }
            }
            None => {}
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.dedup_by(|a, b| a.0 == b.0);
    Ok((files, ignored))
}

/// Stage the work tree file `rel` (its blob is written).
fn stage(
    host: &mut dyn Host,
    repo: &mut Repo,
    entries: &mut Vec<Entry>,
    rel: &str,
    stat: &super::Stat,
) -> Result<(), String> {
    let has_conflict = entries.iter().any(|e| e.path == rel && e.stage() != 0);
    if !has_conflict {
        if let Some(at) = entries.iter().position(|e| e.path == rel && e.stage() == 0) {
            if let Some((mode, oid, data, stat)) = repo.work_state(host, &entries[at])? {
                if data.is_none() {
                    return Ok(());
                }
                let oid = if mode == entries[at].mode && oid == entries[at].oid {
                    oid
                } else {
                    repo.store
                        .write(host, Kind::Blob, &data.unwrap_or_default())?
                };
                entries[at] = Entry::new(rel, oid, mode, Some(&stat));
                return Ok(());
            }
        }
    }
    let old_mode = entries
        .iter()
        .find(|e| e.path == rel && (e.stage() == 0 || e.stage() == 2))
        .or_else(|| entries.iter().find(|e| e.path == rel && e.stage() == 3))
        .map(|e| e.mode);
    let (mode, data) = repo.work_blob(host, rel, stat, old_mode)?;
    let oid = repo.store.write(host, Kind::Blob, &data)?;
    entries.retain(|e| {
        // A file replaces a directory of the same name, and the reverse.
        e.path != rel
            && !e.path.starts_with(&format!("{rel}/"))
            && !rel.starts_with(&format!("{}/", e.path))
    });
    entries.push(Entry::new(rel, oid, mode, Some(stat)));
    Ok(())
}

fn add(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut all, mut update, mut force, mut verbose, mut dry) =
        (false, false, false, false, false);
    let mut operands = Vec::new();
    let (before, after) = split_dashdash(args);
    for arg in before {
        match arg {
            "-A" | "--all" => all = true,
            "-u" | "--update" => update = true,
            "-f" | "--force" => force = true,
            "-v" | "--verbose" => verbose = true,
            "-n" | "--dry-run" => dry = true,
            a if a.starts_with('-') && a.len() > 1 => return Err(unknown_option("add", a)),
            a => operands.push(a),
        }
    }
    operands.extend(after.unwrap_or_default());
    if operands.is_empty() && !all && !update {
        host.err("Nothing specified, nothing added.");
        host.err("hint: Maybe you wanted to say 'git add .'?");
        return Ok(0);
    }
    let specs = if operands.is_empty() {
        vec![String::new()]
    } else {
        specs(repo, &operands)?
    };
    let mut entries = repo.read_index_raw(host)?;
    let tracked: BTreeSet<String> = entries.iter().map(|e| e.path.clone()).collect();
    let mut ignore = Ignore::new(host, repo);
    let (files, ignored) = if update {
        let keep = keeper(&specs);
        let mut files = Vec::new();
        for p in tracked.iter().filter(|p| keep(p)) {
            if let Some(stat) = host.stat(&repo.path(p)) {
                files.push((p.clone(), stat));
            }
        }
        (files, Vec::new())
    } else {
        named_files(host, repo, &specs, &tracked, &mut ignore, force)?
    };
    for (spec, operand) in specs.iter().zip(&operands) {
        let matched = files.iter().any(|(p, _)| under(p, spec))
            || tracked.iter().any(|p| under(p, spec))
            || ignored.contains(spec);
        if !matched {
            return Err(format!(
                "fatal: pathspec '{operand}' did not match any files"
            ));
        }
    }
    let present: BTreeSet<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    let keep = keeper(&specs);
    let gone: Vec<String> = tracked
        .iter()
        .filter(|p| keep(p) && !present.contains(p.as_str()) && host.stat(&repo.path(p)).is_none())
        .cloned()
        .collect();
    for (rel, stat) in &files {
        if verbose || dry {
            let unmerged = entries.iter().any(|e| e.path == *rel && e.stage() != 0);
            let known = entries
                .iter()
                .find(|e| e.path == *rel && e.stage() == 0)
                .cloned();
            let changed = if unmerged {
                true
            } else {
                match &known {
                    Some(e) => repo
                        .work_state(host, e)?
                        .is_some_and(|(m, o, _, _)| (m, o) != (e.mode, e.oid)),
                    None => true,
                }
            };
            if changed {
                out(host, &format!("add '{}'\n", repo.show(rel)));
            }
        }
        if !dry {
            stage(host, repo, &mut entries, rel, stat)?;
        }
    }
    for rel in &gone {
        if verbose || dry {
            out(host, &format!("remove '{}'\n", repo.show(rel)));
        }
        entries.retain(|e| e.path != *rel);
    }
    if !dry {
        repo.write_index(host, &mut entries)?;
    }
    if !ignored.is_empty() {
        let mut text =
            String::from("The following paths are ignored by one of your .gitignore files:\n");
        for p in &ignored {
            text.push_str(&repo.show(p));
            text.push('\n');
        }
        text.push_str("hint: Use -f if you really want to add them.");
        return Err(text);
    }
    Ok(0)
}

fn rm(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut cached, mut recursive, mut force, mut quiet, mut dry) =
        (false, false, false, false, false);
    let mut operands = Vec::new();
    let (before, after) = split_dashdash(args);
    for arg in before {
        match arg {
            "--cached" => cached = true,
            "-r" => recursive = true,
            "-f" | "--force" => force = true,
            "-q" | "--quiet" => quiet = true,
            "-n" | "--dry-run" => dry = true,
            "-rf" | "-fr" => {
                recursive = true;
                force = true;
            }
            a if a.starts_with('-') && a.len() > 1 => return Err(unknown_option("rm", a)),
            a => operands.push(a),
        }
    }
    operands.extend(after.unwrap_or_default());
    if operands.is_empty() {
        return Err(String::from(
            "usage: git rm [-r] [--cached] [-f] [-q] <file>...",
        ));
    }
    let specs = specs(repo, &operands)?;
    let mut entries = repo.read_index_raw(host)?;
    let head = repo.head_snap(host)?;
    let mut doomed_paths = BTreeSet::new();
    let mut doomed_entries = Vec::new();
    for (spec, operand) in specs.iter().zip(&operands) {
        let hits: Vec<&Entry> = entries.iter().filter(|e| under(&e.path, spec)).collect();
        if hits.is_empty() {
            return Err(format!(
                "fatal: pathspec '{operand}' did not match any files"
            ));
        }
        if !recursive && hits.iter().any(|e| e.path != *spec) && !crate::glob::has_glob(spec) {
            return Err(format!(
                "fatal: not removing '{operand}' recursively without -r"
            ));
        }
        for e in hits {
            if doomed_paths.insert(e.path.clone()) {
                doomed_entries.push(e.clone());
            }
        }
    }
    if !force {
        let mut local = Vec::new();
        for e in &doomed_entries {
            if e.stage() != 0 {
                // Removing an unmerged path resolves the conflict as deleted.
                continue;
            }
            let staged = head.get(&e.path) != Some(&(e.mode, e.oid));
            let work = repo.work_state(host, e)?.map(|(m, o, _, _)| (m, o));
            let modified = work.is_some_and(|w| w != (e.mode, e.oid));
            if (modified && !cached)
                || (staged && modified)
                || (staged && !cached && work.is_some())
            {
                local.push(e.path.clone());
            }
        }
        if !local.is_empty() {
            let mut text = String::from("error: the following files have local modifications:\n");
            for p in &local {
                text.push_str(&format!("    {}\n", repo.show(p)));
            }
            text.push_str("(use --cached to keep the file, or -f to force removal)");
            return Err(text);
        }
    }
    for path in &doomed_paths {
        if !quiet {
            out(host, &format!("rm '{path}'\n"));
        }
        if !dry && !cached {
            repo.remove_file(host, path);
        }
    }
    if !dry {
        entries.retain(|e| !doomed_paths.contains(&e.path));
        repo.write_index(host, &mut entries)?;
    }
    Ok(0)
}

/// Move one work tree file, by rename or by copy.
fn move_file(host: &mut dyn Host, repo: &Repo, from: &str, to: &str) -> Result<(), String> {
    let (old, new) = (repo.path(from), repo.path(to));
    mkdirs(host, &new[..new.rfind('/').unwrap_or(0)])?;
    if host.rename(&old, &new) {
        return Ok(());
    }
    let stat = host
        .stat(&old)
        .ok_or_else(|| format!("fatal: bad source, source={from}"))?;
    if stat.kind == FileKind::Link {
        let target = host.read_link(&old).unwrap_or_default();
        if !host.symlink(&new, &target) {
            return Err(format!("fatal: renaming '{from}' failed"));
        }
    } else {
        let data = host.read(&old, object::OBJECT_MAX)?.unwrap_or_default();
        host.write(&new, &data)?;
    }
    host.remove(&old);
    Ok(())
}

fn mv(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut force = false;
    let mut verbose = false;
    let mut operands = Vec::new();
    for &arg in args {
        match arg {
            "-f" | "--force" => force = true,
            "-v" | "--verbose" => verbose = true,
            "--" => {}
            a if a.starts_with('-') && a.len() > 1 => return Err(unknown_option("mv", a)),
            a => operands.push(a),
        }
    }
    let Some((dest, sources)) = operands.split_last() else {
        return Err(String::from("usage: git mv [-f] <source>... <destination>"));
    };
    if sources.is_empty() {
        return Err(String::from("usage: git mv [-f] <source>... <destination>"));
    }
    let dest_rel = repo.rel(dest)?;
    let dest_dir = host
        .stat(&repo.path(&dest_rel))
        .is_some_and(|s| s.kind == FileKind::Dir);
    if sources.len() > 1 && !dest_dir {
        return Err(format!("fatal: destination '{dest}' is not a directory"));
    }
    let mut entries = repo.read_index(host)?;
    for source in sources {
        let src = repo.rel(source)?;
        let to = if dest_dir {
            join(&dest_rel, src.rsplit('/').next().unwrap_or(&src))
        } else {
            dest_rel.clone()
        };
        let moved: Vec<String> = entries
            .iter()
            .filter(|e| under(&e.path, &src))
            .map(|e| e.path.clone())
            .collect();
        if moved.is_empty() {
            return Err(format!(
                "fatal: not under version control, source={src}, destination={to}"
            ));
        }
        if host.stat(&repo.path(&to)).is_some() && !force {
            return Err(format!(
                "fatal: destination exists, source={src}, destination={to}"
            ));
        }
        if verbose {
            out(host, &format!("Renaming {src} to {to}\n"));
        }
        let src_dir = host
            .stat(&repo.path(&src))
            .is_some_and(|s| s.kind == FileKind::Dir);
        if src_dir && !host.rename(&repo.path(&src), &repo.path(&to)) {
            for path in &moved {
                let target = format!("{to}{}", &path[src.len()..]);
                move_file(host, repo, path, &target)?;
            }
            for path in &moved {
                repo.remove_file(host, path);
            }
        } else if !src_dir {
            move_file(host, repo, &src, &to)?;
        }
        for e in entries.iter_mut().filter(|e| under(&e.path, &src)) {
            e.path = format!("{to}{}", &e.path[src.len()..]);
            if let Some(stat) = host.stat(&repo.path(&e.path)) {
                e.set_stat(&stat);
            }
        }
    }
    repo.write_index(host, &mut entries)?;
    Ok(0)
}

// ── status ───────────────────────────────────────────────────────────────────

struct State {
    staged: Vec<Change>,
    unstaged: Vec<Change>,
    unmerged: Vec<(String, &'static str, &'static str)>,
    untracked: Vec<String>,
}

fn unmerged_label(stages: (bool, bool, bool)) -> (&'static str, &'static str) {
    match stages {
        (false, false, true) => ("UA", "added by them:"),
        (false, true, false) => ("AU", "added by us:"),
        (false, true, true) => ("AA", "both added:"),
        (true, false, false) => ("DD", "both deleted:"),
        (true, false, true) => ("DU", "deleted by us:"),
        (true, true, false) => ("UD", "deleted by them:"),
        _ => ("UU", "both modified:"),
    }
}

fn state(
    host: &mut dyn Host,
    repo: &mut Repo,
    keep: &dyn Fn(&str) -> bool,
    with_untracked: bool,
) -> Result<State, String> {
    let head = repo.head_snap(host)?;
    let mut entries = repo.read_index_raw(host)?;
    let mut stage_map: BTreeMap<String, (bool, bool, bool)> = BTreeMap::new();
    for e in &entries {
        match e.stage() {
            1 => stage_map.entry(e.path.clone()).or_default().0 = true,
            2 => stage_map.entry(e.path.clone()).or_default().1 = true,
            3 => stage_map.entry(e.path.clone()).or_default().2 = true,
            _ => {}
        }
    }
    let unmerged_set: BTreeSet<String> = stage_map.keys().cloned().collect();
    let unmerged: Vec<(String, &'static str, &'static str)> = stage_map
        .into_iter()
        .filter(|(p, _)| keep(p))
        .map(|(p, stages)| {
            let (code, lbl) = unmerged_label(stages);
            (p, code, lbl)
        })
        .collect();
    let index = index_snap(&entries);
    let keep_merged = |p: &str| keep(p) && !unmerged_set.contains(p);
    let staged = diff::changes(&head, &index, &keep_merged);
    let mut dirty = false;
    let work = scan(host, repo, &mut entries, &keep_merged, &mut dirty)?;
    save_refreshed(host, repo, &mut entries, dirty);
    let unstaged = diff::changes(&index, &work.snap, &keep_merged);
    let mut untracked = Vec::new();
    if with_untracked {
        let tracked: BTreeSet<String> = index.keys().chain(unmerged_set.iter()).cloned().collect();
        let mut ignore = Ignore::new(host, repo);
        let files = repo.walk(host, "", &|p| has_tracked_under(&tracked, p), &mut ignore)?;
        let mut shown = BTreeSet::new();
        for (rel, _) in files
            .into_iter()
            .filter(|(p, _)| !tracked.contains(p) && keep(p))
        {
            let mut label = rel.clone();
            let mut at = 0;
            while let Some(slash) = rel[at..].find('/') {
                let dir = &rel[..at + slash];
                if !has_tracked_under(&tracked, dir) {
                    label = format!("{dir}/");
                    break;
                }
                at += slash + 1;
            }
            shown.insert(label);
        }
        untracked = shown.into_iter().collect();
    }
    Ok(State {
        staged,
        unstaged,
        unmerged,
        untracked,
    })
}

fn label(c: &Change) -> &'static str {
    match (c.old, c.new) {
        (None, _) => "new file:",
        (_, None) => "deleted:",
        (Some((m1, _)), Some((m2, _)))
            if (m1 == object::MODE_LINK) != (m2 == object::MODE_LINK) =>
        {
            "typechange:"
        }
        _ => "modified:",
    }
}

fn letter(c: &Change) -> char {
    match (c.old, c.new) {
        (None, _) => 'A',
        (_, None) => 'D',
        (Some((m1, _)), Some((m2, _)))
            if (m1 == object::MODE_LINK) != (m2 == object::MODE_LINK) =>
        {
            'T'
        }
        _ => 'M',
    }
}

fn show_path(repo: &Repo, rel: &str) -> String {
    match rel.strip_suffix('/') {
        Some(dir) => format!("{}/", repo.show(dir)),
        None => repo.show(rel),
    }
}

fn upstream_divergence(
    host: &mut dyn Host,
    repo: &mut Repo,
    branch: &str,
) -> Result<Option<(String, usize, usize)>, String> {
    let Some(remote) = repo.config(host, &format!("branch.{branch}.remote"))? else {
        return Ok(None);
    };
    let Some(merge) = repo.config(host, &format!("branch.{branch}.merge"))? else {
        return Ok(None);
    };
    let short = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
    let label = format!("{remote}/{short}");
    let Some(up_oid) = repo.resolve_ref(host, &format!("refs/remotes/{label}"))? else {
        return Ok(None);
    };
    let Some(head_oid) = repo.head_commit(host)? else {
        return Ok(None);
    };
    if head_oid == up_oid {
        return Ok(Some((label, 0, 0)));
    }
    let head_anc = ancestors(host, repo, &head_oid)?;
    let up_anc = ancestors(host, repo, &up_oid)?;
    let ahead = head_anc.difference(&up_anc).count();
    let behind = up_anc.difference(&head_anc).count();
    Ok(Some((label, ahead, behind)))
}

fn print_status(host: &mut dyn Host, repo: &mut Repo, st: &State) -> Result<(), String> {
    let head = repo.head(host)?;
    let mut text = match &head {
        Head::Branch(name) => format!(
            "On branch {}\n",
            name.strip_prefix("refs/heads/").unwrap_or(name)
        ),
        Head::Detached(oid) => format!("HEAD detached at {}\n", oid.short()),
    };
    if let Some(name) = branch_of(&head) {
        if let Some((up, ahead, behind)) = upstream_divergence(host, repo, name)? {
            match (ahead, behind) {
                (0, 0) => text.push_str(&format!("Your branch is up to date with '{up}'.\n")),
                (a, 0) => text.push_str(&format!(
                    "Your branch is ahead of '{up}' by {a} commit{}.\n",
                    plural(a)
                )),
                (0, b) => text.push_str(&format!(
                    "Your branch is behind '{up}' by {b} commit{}.\n",
                    plural(b)
                )),
                (a, b) => text.push_str(&format!(
                    "Your branch and '{up}' have diverged,\nand have {a} and {b} different commits each, respectively.\n"
                )),
            }
        }
    }
    let unborn = repo.head_commit(host)?.is_none();
    let merging = !repo.merge_heads(host)?.is_empty();
    let rebasing = repo.in_rebase(host);
    if rebasing {
        let onto = host
            .read(&join(&repo.git, "rebase-merge/onto"), 128)?
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default();
        let short = &onto[..onto.len().min(7)];
        text.push_str(&format!("rebase in progress; onto {short}\n"));
        if st.unmerged.is_empty() {
            text.push_str("  (all conflicts fixed: run \"git rebase --continue\")\n");
        } else {
            text.push_str("  (fix conflicts and then run \"git rebase --continue\")\n");
            text.push_str("  (use \"git rebase --skip\" to skip this patch)\n");
            text.push_str("  (use \"git rebase --abort\" to check out the original branch)\n");
        }
        text.push('\n');
    } else if merging {
        if st.unmerged.is_empty() {
            text.push_str("All conflicts fixed but you are still merging.\n");
            text.push_str("  (use \"git commit\" to conclude merge)\n\n");
        } else {
            text.push_str("You have unmerged paths.\n");
            text.push_str("  (fix conflicts and run \"git commit\")\n");
            text.push_str("  (use \"git merge --abort\" to abort the merge)\n\n");
        }
    }
    if unborn {
        text.push_str("\nNo commits yet\n\n");
    }
    // Each list ends with a blank line, as git prints it.
    if !st.staged.is_empty() {
        text.push_str("Changes to be committed:\n");
        text.push_str(if unborn {
            "  (use \"git rm --cached <file>...\" to unstage)\n"
        } else {
            "  (use \"git restore --staged <file>...\" to unstage)\n"
        });
        for c in &st.staged {
            text.push_str(&format!("\t{:<12}{}\n", label(c), repo.show(&c.path)));
        }
        text.push('\n');
    }
    if !st.unmerged.is_empty() {
        text.push_str("Unmerged paths:\n");
        text.push_str("  (use \"git add/rm <file>...\" as appropriate to mark resolution)\n");
        for (path, _, lbl) in &st.unmerged {
            text.push_str(&format!("\t{lbl:<17}{}\n", repo.show(path)));
        }
        text.push('\n');
    }
    if !st.unstaged.is_empty() {
        text.push_str("Changes not staged for commit:\n");
        if st.unstaged.iter().any(|c| c.new.is_none()) {
            text.push_str("  (use \"git add/rm <file>...\" to update what will be committed)\n");
        } else {
            text.push_str("  (use \"git add <file>...\" to update what will be committed)\n");
        }
        text.push_str(
            "  (use \"git restore <file>...\" to discard changes in working directory)\n",
        );
        for c in &st.unstaged {
            text.push_str(&format!("\t{:<12}{}\n", label(c), repo.show(&c.path)));
        }
        text.push('\n');
    }
    if !st.untracked.is_empty() {
        text.push_str(
            "Untracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n",
        );
        for p in &st.untracked {
            text.push_str(&format!("\t{}\n", show_path(repo, p)));
        }
        text.push('\n');
    }
    if !st.staged.is_empty() || !st.unmerged.is_empty() || merging {
        // Nothing follows the lists.
    } else if !st.unstaged.is_empty() {
        text.push_str("no changes added to commit (use \"git add\" and/or \"git commit -a\")\n");
    } else if !st.untracked.is_empty() {
        text.push_str(
            "nothing added to commit but untracked files present (use \"git add\" to track)\n",
        );
    } else if unborn {
        text.push_str("nothing to commit (create/copy files and use \"git add\" to track)\n");
    } else {
        text.push_str("nothing to commit, working tree clean\n");
    }
    out(host, &text);
    Ok(())
}

fn status(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut short, mut porcelain, mut branch, mut untracked) = (false, false, false, true);
    let (before, after) = split_dashdash(args);
    let mut operands = Vec::new();
    for arg in before {
        match arg {
            "-s" | "--short" => short = true,
            "-sb" | "-bs" => {
                short = true;
                branch = true;
            }
            "--porcelain" | "--porcelain=v1" => porcelain = true,
            "-b" | "--branch" => branch = true,
            "-uno" | "--untracked-files=no" => untracked = false,
            "-u" | "-uall" | "-unormal" | "--untracked-files" => untracked = true,
            a if a.starts_with('-') => return Err(unknown_option("status", a)),
            a => operands.push(a),
        }
    }
    operands.extend(after.unwrap_or_default());
    let specs = specs(repo, &operands)?;
    let keep = keeper(&specs);
    let st = state(host, repo, &keep, untracked)?;
    if !short && !porcelain {
        print_status(host, repo, &st)?;
        return Ok(0);
    }
    let mut text = String::new();
    if branch {
        let head = repo.head(host)?;
        match branch_of(&head) {
            Some(name) if repo.head_commit(host)?.is_none() => {
                text.push_str(&format!("## No commits yet on {name}\n"))
            }
            Some(name) => {
                if let Some((up, ahead, behind)) = upstream_divergence(host, repo, name)? {
                    match (ahead, behind) {
                        (0, 0) => text.push_str(&format!("## {name}...{up}\n")),
                        (a, 0) => text.push_str(&format!("## {name}...{up} [ahead {a}]\n")),
                        (0, b) => text.push_str(&format!("## {name}...{up} [behind {b}]\n")),
                        (a, b) => {
                            text.push_str(&format!("## {name}...{up} [ahead {a}, behind {b}]\n"))
                        }
                    }
                } else {
                    text.push_str(&format!("## {name}\n"));
                }
            }
            None => text.push_str("## HEAD (no branch)\n"),
        }
    }
    let shown = |p: &str| {
        if porcelain {
            String::from(p)
        } else {
            show_path(repo, p)
        }
    };
    let staged: BTreeMap<&str, char> = st
        .staged
        .iter()
        .map(|c| (c.path.as_str(), letter(c)))
        .collect();
    let unstaged: BTreeMap<&str, char> = st
        .unstaged
        .iter()
        .map(|c| (c.path.as_str(), letter(c)))
        .collect();
    let unmerged: BTreeMap<&str, &str> = st
        .unmerged
        .iter()
        .map(|(p, code, _)| (p.as_str(), *code))
        .collect();
    let paths: BTreeSet<&str> = staged
        .keys()
        .chain(unstaged.keys())
        .chain(unmerged.keys())
        .copied()
        .collect();
    for p in paths {
        if let Some(code) = unmerged.get(p) {
            text.push_str(&format!("{code} {}\n", shown(p)));
        } else {
            let x = staged.get(p).copied().unwrap_or(' ');
            let y = unstaged.get(p).copied().unwrap_or(' ');
            text.push_str(&format!("{x}{y} {}\n", shown(p)));
        }
    }
    for p in &st.untracked {
        text.push_str(&format!("?? {}\n", shown(p)));
    }
    out(host, &text);
    Ok(0)
}

// ── diff, log, show ──────────────────────────────────────────────────────────

fn parse_fmt(arg: &str, fmt: &mut Fmt) -> bool {
    *fmt = match arg {
        "--stat" => Fmt::Stat,
        "--name-only" => Fmt::NameOnly,
        "--name-status" => Fmt::NameStatus,
        "-p" | "--patch" | "-u" => Fmt::Patch,
        _ => return false,
    };
    true
}

/// Split operands into revisions (those that resolve) and paths.
fn revs_and_paths<'a>(
    host: &mut dyn Host,
    repo: &mut Repo,
    before: &[&'a str],
    after: Option<Vec<&'a str>>,
) -> Result<(Vec<Oid>, Vec<String>), String> {
    let mut revs = Vec::new();
    let mut paths = Vec::new();
    let mut in_paths = false;
    for &arg in before {
        if !in_paths {
            if let Some((a, b)) = arg.split_once("..") {
                let a = if a.is_empty() { "HEAD" } else { a };
                let b = if b.is_empty() { "HEAD" } else { b };
                revs.push(repo.rev(host, a)?);
                revs.push(repo.rev(host, b)?);
                continue;
            }
            match repo.rev(host, arg) {
                Ok(oid) => {
                    revs.push(oid);
                    continue;
                }
                Err(why) => {
                    let rel = repo.rel(arg)?;
                    if after.is_some() || host.stat(&repo.path(&rel)).is_none() {
                        return Err(format!("{why}\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'"));
                    }
                    in_paths = true;
                }
            }
        }
        paths.push(repo.rel(arg)?);
    }
    for arg in after.unwrap_or_default() {
        paths.push(repo.rel(arg)?);
    }
    Ok((revs, paths))
}

fn diff_cmd(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut cached, mut quiet, mut exit_code) = (false, false, false);
    let mut fmt = Fmt::Patch;
    let (before, after) = split_dashdash(args);
    let mut operands = Vec::new();
    for arg in before {
        match arg {
            "--cached" | "--staged" => cached = true,
            "--quiet" => quiet = true,
            "--exit-code" => exit_code = true,
            a if parse_fmt(a, &mut fmt) => {}
            a if a.starts_with('-') && a.len() > 1 => return Err(unknown_option("diff", a)),
            a => operands.push(a),
        }
    }
    let (revs, paths) = revs_and_paths(host, repo, &operands, after)?;
    let keep = keeper(&paths);
    let mut entries = repo.read_index_raw(host)?;
    let index = index_snap(&entries);
    let mut dirty = false;
    let (changes, work) = match (revs.as_slice(), cached) {
        ([], false) => {
            let work = scan(host, repo, &mut entries, &keep, &mut dirty)?;
            (diff::changes(&index, &work.snap, &keep), Some(work))
        }
        ([], true) | ([_], true) => {
            let left = match revs.first() {
                Some(rev) => repo.snap(host, rev)?,
                None => repo.head_snap(host)?,
            };
            (diff::changes(&left, &index, &keep), None)
        }
        ([rev], false) => {
            let left = repo.snap(host, rev)?;
            let work = scan(host, repo, &mut entries, &keep, &mut dirty)?;
            (diff::changes(&left, &work.snap, &keep), Some(work))
        }
        ([a, b], false) => {
            let (left, right) = (repo.snap(host, a)?, repo.snap(host, b)?);
            (diff::changes(&left, &right, &keep), None)
        }
        _ => {
            return Err(String::from(
                "usage: git diff [--cached] [<commit> [<commit>]] [-- <path>...]",
            ))
        }
    };
    save_refreshed(host, repo, &mut entries, dirty);
    if !quiet {
        let right = match &work {
            Some(work) => Src::Work(work),
            None => Src::Store,
        };
        emit_changes(host, repo, &changes, &Src::Store, &right, fmt)?;
    }
    Ok(i32::from((quiet || exit_code) && !changes.is_empty()))
}

fn log(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut oneline, mut all) = (false, false);
    let mut patch: Option<Fmt> = None;
    let mut limit = usize::MAX;
    let (before, after) = split_dashdash(args);
    let mut operands = Vec::new();
    let mut it = before.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--oneline" => oneline = true,
            "--all" => all = true,
            "-n" | "--max-count" => {
                limit = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("usage: git log -n <number>")?;
            }
            a if a.starts_with("--max-count=") => {
                limit = a[12..]
                    .parse()
                    .map_err(|_| String::from("usage: git log --max-count=<number>"))?
            }
            a if a.len() > 1
                && a.starts_with('-')
                && a[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                limit = a[1..].parse().unwrap_or(usize::MAX)
            }
            a => {
                let mut fmt = Fmt::Patch;
                if parse_fmt(a, &mut fmt) {
                    patch = Some(fmt);
                } else if a.starts_with('-') {
                    return Err(unknown_option("log", a));
                } else {
                    operands.push(a);
                }
            }
        }
    }
    let mut hide = BTreeSet::new();
    let mut starts = Vec::new();
    for &op in &operands {
        if let Some((a, b)) = op.split_once("..") {
            let a = if a.is_empty() { "HEAD" } else { a };
            let b = if b.is_empty() { "HEAD" } else { b };
            let a = repo.rev(host, a)?;
            hide.extend(ancestors(host, repo, &a)?);
            starts.push(repo.rev(host, b)?);
        } else if let Some(hidden) = op.strip_prefix('^') {
            let a = repo.rev(host, hidden)?;
            hide.extend(ancestors(host, repo, &a)?);
        }
    }
    let plain: Vec<&str> = operands
        .iter()
        .copied()
        .filter(|o| !o.contains("..") && !o.starts_with('^'))
        .collect();
    let (revs, paths) = revs_and_paths(host, repo, &plain, after)?;
    starts.extend(revs);
    if all {
        for prefix in ["refs/heads/", "refs/tags/"] {
            starts.extend(repo.refs(host, prefix)?.into_values());
        }
        starts.extend(repo.head_commit(host)?);
    }
    if starts.is_empty() && !operands.iter().any(|o| o.contains("..")) {
        match repo.head_commit(host)? {
            Some(head) => starts.push(head),
            None => {
                let name = branch_of(&repo.head(host)?).unwrap_or("HEAD").to_string();
                return Err(format!(
                    "fatal: your current branch '{name}' does not have any commits yet"
                ));
            }
        }
    }
    let keep = keeper(&paths);
    let mut shown = 0;
    let mut text = Vec::new();
    for (oid, c) in history(host, repo, &starts, &hide)? {
        if shown >= limit {
            break;
        }
        let changes = if !paths.is_empty() || patch.is_some() {
            Some(commit_changes(host, repo, &c, &keep)?)
        } else {
            None
        };
        if !paths.is_empty() && changes.as_ref().is_some_and(Vec::is_empty) {
            continue;
        }
        if oneline {
            text.extend(format!("{} {}\n", oid.short(), c.subject()).bytes());
        } else {
            if shown > 0 {
                text.push(b'\n');
            }
            text.extend(commit_header(&oid, &c).bytes());
        }
        host.out(&text);
        text.clear();
        if let (Some(fmt), Some(changes)) = (patch, changes) {
            if !changes.is_empty() && c.parents.len() < 2 {
                if !oneline {
                    out(host, "\n");
                }
                emit_changes(host, repo, &changes, &Src::Store, &Src::Store, fmt)?;
            }
        }
        shown += 1;
    }
    Ok(0)
}

fn show(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut fmt = Some(Fmt::Patch);
    let mut oneline = false;
    let mut operands = Vec::new();
    for &arg in args {
        match arg {
            "-s" | "--no-patch" => fmt = None,
            "--oneline" => oneline = true,
            a => {
                let mut f = Fmt::Patch;
                if parse_fmt(a, &mut f) {
                    fmt = Some(f);
                } else if a.starts_with('-') && a.len() > 1 {
                    return Err(unknown_option("show", a));
                } else {
                    operands.push(a);
                }
            }
        }
    }
    if operands.is_empty() {
        operands.push("HEAD");
    }
    for (i, op) in operands.iter().enumerate() {
        if let Some((rev, path)) = op.split_once(':') {
            let rev = if rev.is_empty() { "HEAD" } else { rev };
            let oid = repo.rev(host, rev)?;
            let snap = repo.snap(host, &oid)?;
            let rel = path.trim_start_matches("./");
            let rel = if path.starts_with("./") {
                repo.rel(rel)?
            } else {
                rel.to_string()
            };
            let (_, blob_oid) = snap
                .get(&rel)
                .copied()
                .ok_or_else(|| format!("fatal: path '{rel}' does not exist in '{rev}'"))?;
            let data = blob(host, repo, &blob_oid)?;
            host.out(&data);
            continue;
        }
        let oid = repo.rev(host, op)?;
        let (kind, data) = repo.store.read(host, &oid)?;
        if i > 0 {
            out(host, "\n");
        }
        match kind {
            Kind::Blob => host.out(&data),
            Kind::Tree => {
                let mut text = format!("tree {op}\n\n");
                for e in object::parse_tree(&data)? {
                    let slash = if e.mode == object::MODE_DIR { "/" } else { "" };
                    text.push_str(&format!("{}{slash}\n", e.name));
                }
                out(host, &text);
            }
            Kind::Tag => {
                let text = String::from_utf8_lossy(&data);
                let (head, message) = text.split_once("\n\n").unwrap_or((&text, ""));
                let name = head
                    .lines()
                    .find_map(|l| l.strip_prefix("tag "))
                    .unwrap_or("");
                let tagger = head
                    .lines()
                    .find_map(|l| l.strip_prefix("tagger "))
                    .unwrap_or("");
                out(
                    host,
                    &format!(
                        "tag {name}\nTagger: {}\nDate:   {}\n\n{}\n",
                        who(tagger),
                        git_date(tagger),
                        message.trim_end_matches('\n')
                    ),
                );
                let target = repo.peel(host, &oid)?;
                show_commit(host, repo, &target, fmt, oneline)?;
            }
            Kind::Commit => show_commit(host, repo, &oid, fmt, oneline)?,
        }
    }
    Ok(0)
}

fn show_commit(
    host: &mut dyn Host,
    repo: &mut Repo,
    oid: &Oid,
    fmt: Option<Fmt>,
    oneline: bool,
) -> Result<(), String> {
    let c = repo.read_commit(host, oid)?;
    if oneline {
        out(host, &format!("{} {}\n", oid.short(), c.subject()));
    } else {
        out(host, &commit_header(oid, &c));
    }
    if let Some(fmt) = fmt {
        if c.parents.len() < 2 {
            let changes = commit_changes(host, repo, &c, &|_| true)?;
            if !changes.is_empty() {
                if !oneline {
                    out(host, "\n");
                }
                emit_changes(host, repo, &changes, &Src::Store, &Src::Store, fmt)?;
            }
        }
    }
    Ok(())
}

// ── commit ───────────────────────────────────────────────────────────────────

/// Git's `whitespace` cleanup: trailing spaces, leading and trailing blank lines and
/// runs of blank lines go; the message ends in one newline.
pub(super) fn clean_message(text: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Drop `#` comment lines (as git strips from `MERGE_MSG`) and normalize whitespace.
pub(super) fn strip_message_comments(text: &str) -> String {
    let mut body = String::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    clean_message(&body)
}

/// Stage modifications and deletions of tracked files (`commit -a`, `stash`).
fn stage_tracked(
    host: &mut dyn Host,
    repo: &mut Repo,
    entries: &mut Vec<Entry>,
) -> Result<(), String> {
    let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    for p in paths {
        if entries
            .iter()
            .any(|e| e.path == p && e.mode == MODE_GITLINK)
        {
            continue;
        }
        match host.stat(&repo.path(&p)) {
            Some(stat) if stat.kind != FileKind::Dir => stage(host, repo, entries, &p, &stat)?,
            _ => entries.retain(|e| e.path != p),
        }
    }
    Ok(())
}

pub(super) fn write_commit(
    host: &mut dyn Host,
    repo: &mut Repo,
    tree: Oid,
    parents: Vec<Oid>,
    author: String,
    message: String,
) -> Result<Oid, String> {
    let committer = repo.ident(host, "COMMITTER")?;
    let c = object::Commit {
        tree,
        parents,
        author,
        committer,
        message,
    };
    repo.store
        .write(host, Kind::Commit, &object::encode_commit(&c))
}

pub(super) fn commit(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut all, mut amend, mut allow_empty, mut quiet) = (false, false, false, false);
    let mut messages: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-a" | "--all" => all = true,
            "--amend" => amend = true,
            "--allow-empty" => allow_empty = true,
            "--no-edit" => {}
            "-q" | "--quiet" => quiet = true,
            "-m" | "--message" => messages.push(
                it.next()
                    .ok_or("error: switch `m' requires a value")?
                    .to_string(),
            ),
            "-F" | "--file" => {
                let file = it.next().ok_or("error: switch `F' requires a value")?;
                let path = absolute(&repo.path(&repo.prefix), file);
                let data = host
                    .read(&path, 1 << 20)?
                    .ok_or_else(|| format!("fatal: could not read log file '{file}'"))?;
                messages.push(String::from_utf8_lossy(&data).into_owned());
            }
            a if a.starts_with("--message=") => messages.push(a[10..].to_string()),
            // Bundled short options: `-am MSG`, `-qam MSG`, `-mMSG`.
            a if a.len() > 2 && a.starts_with('-') && !a.starts_with("--") => {
                for (at, flag) in a[1..].char_indices() {
                    match flag {
                        'a' => all = true,
                        'q' => quiet = true,
                        'm' => {
                            let rest = &a[at + 2..];
                            messages.push(if rest.is_empty() {
                                it.next()
                                    .ok_or("error: switch `m' requires a value")?
                                    .to_string()
                            } else {
                                rest.to_string()
                            });
                            break;
                        }
                        _ => return Err(unknown_option("commit", a)),
                    }
                }
            }
            a => return Err(unknown_option("commit", a)),
        }
    }
    let mut entries = repo.read_index_raw(host)?;
    if !Repo::unmerged_paths(&entries).is_empty() {
        return Err(String::from(
            "error: Committing is not possible because you have unmerged files.\n\
             hint: Fix them up in the work tree, and then use 'git add/rm <file>'\n\
             hint: as appropriate to mark resolution and make a commit.\n\
             fatal: Exiting because of an unresolved conflict.",
        ));
    }
    let merge_heads = repo.merge_heads(host)?;
    if amend && !merge_heads.is_empty() {
        return Err(String::from(
            "fatal: You are in the middle of a merge -- cannot amend.",
        ));
    }
    if all {
        stage_tracked(host, repo, &mut entries)?;
        repo.write_index(host, &mut entries)?;
    }
    let head = repo.head_commit(host)?;
    let old = match (&head, amend) {
        (Some(oid), true) => Some(repo.read_commit(host, oid)?),
        (None, true) => return Err(String::from("fatal: You have nothing to amend.")),
        _ => None,
    };
    let message = if messages.is_empty() {
        if let Some(c) = &old {
            c.message.clone()
        } else if let Some(data) = host.read(&join(&repo.git, "MERGE_MSG"), 1 << 20)? {
            strip_message_comments(&String::from_utf8_lossy(&data))
        } else if let Some(data) = host.read(&join(&repo.git, "SQUASH_MSG"), 1 << 20)? {
            strip_message_comments(&String::from_utf8_lossy(&data))
        } else {
            return Err(String::from(
                "error: no commit message: use -m MESSAGE or -F FILE (Cellos git starts no editor)",
            ));
        }
    } else {
        clean_message(&messages.join("\n\n"))
    };
    if message.is_empty() {
        return Err(String::from("Aborting commit due to empty commit message."));
    }
    let mut sorted = entries.clone();
    sorted.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    let tree = repo.store.write_tree(host, &sorted)?;
    let parents = match &old {
        Some(c) => c.parents.clone(),
        None => {
            let mut ps: Vec<Oid> = head.into_iter().collect();
            ps.extend(merge_heads.iter().copied());
            ps
        }
    };
    let parent_snap = match parents.first() {
        Some(p) => repo.snap(host, p)?,
        None => Snap::new(),
    };
    let new_snap = index_snap(&sorted);
    let changes = diff::changes(&parent_snap, &new_snap, &|_| true);
    if changes.is_empty() && !allow_empty && !amend && parents.len() <= 1 {
        let st = state(host, repo, &|_| true, true)?;
        print_status(host, repo, &st)?;
        return Ok(1);
    }
    let author = match &old {
        Some(c) => c.author.clone(),
        None => repo.ident(host, "AUTHOR")?,
    };
    let oid = write_commit(host, repo, tree, parents.clone(), author, message.clone())?;
    if let Some(prev) = repo.head_commit(host)? {
        host.write(
            &join(&repo.git, "ORIG_HEAD"),
            format!("{}\n", prev.hex()).as_bytes(),
        )?;
    }
    repo.advance_head(host, &oid)?;
    if !merge_heads.is_empty() || host.stat(&join(&repo.git, "SQUASH_MSG")).is_some() {
        repo.clear_merge_state(host);
    }
    if quiet {
        return Ok(0);
    }
    let head = repo.head(host)?;
    let where_ = match branch_of(&head) {
        Some(name) => String::from(name),
        None => String::from("detached HEAD"),
    };
    let root = if parents.is_empty() {
        " (root-commit)"
    } else {
        ""
    };
    let subject = message.lines().next().unwrap_or("");
    let mut text = format!("[{where_}{root} {}] {subject}\n", oid.short());
    let (mut ins, mut del) = (0, 0);
    let mut modes = String::new();
    for c in &changes {
        let a = side_data(host, repo, &Src::Store, &c.path, c.old)?;
        let b = side_data(host, repo, &Src::Store, &c.path, c.new)?;
        let (add, rem) = diff::counts(&a, &b);
        ins += add;
        del += rem;
        match (c.old, c.new) {
            (None, Some((mode, _))) => {
                modes.push_str(&format!(" create mode {mode:o} {}\n", c.path))
            }
            (Some((mode, _)), None) => {
                modes.push_str(&format!(" delete mode {mode:o} {}\n", c.path))
            }
            (Some((m1, _)), Some((m2, _))) if m1 != m2 => {
                modes.push_str(&format!(" mode change {m1:o} => {m2:o} {}\n", c.path))
            }
            _ => {}
        }
    }
    text.push_str(&summary(changes.len(), ins, del));
    text.push('\n');
    text.push_str(&modes);
    out(host, &text);
    Ok(0)
}

// ── branches, switching, reset, restore ──────────────────────────────────────

fn branch(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut delete = None;
    let mut rename = false;
    let mut force = false;
    let mut show_current = false;
    let mut list_heads = true;
    let mut list_remotes = false;
    let mut operands = Vec::new();
    for &arg in args {
        match arg {
            "-d" | "--delete" => delete = Some(false),
            "-D" => delete = Some(true),
            "-m" | "--move" => rename = true,
            "-M" => {
                rename = true;
                force = true;
            }
            "-f" | "--force" => force = true,
            "--show-current" => show_current = true,
            "-r" | "--remotes" => {
                list_heads = false;
                list_remotes = true;
            }
            "-a" | "--all" => {
                list_heads = true;
                list_remotes = true;
            }
            "-l" | "--list" | "-v" | "-vv" => {}
            a if a.starts_with('-') => return Err(unknown_option("branch", a)),
            a => operands.push(a),
        }
    }
    let head = repo.head(host)?;
    let current = branch_of(&head).map(String::from);
    if show_current {
        if let Some(name) = current {
            out(host, &format!("{name}\n"));
        }
        return Ok(0);
    }
    if let Some(force_delete) = delete {
        if operands.is_empty() {
            return Err(String::from("fatal: branch name required"));
        }
        let head_oid = repo.head_commit(host)?;
        let mut status = 0;
        for name in operands {
            let full = format!("refs/heads/{name}");
            let Some(oid) = repo.resolve_ref(host, &full)? else {
                host.err(&format!("error: branch '{name}' not found"));
                status = 1;
                continue;
            };
            if current.as_deref() == Some(name) {
                host.err(&format!(
                    "error: cannot delete branch '{name}' used by worktree at '{}'",
                    repo.root
                ));
                status = 1;
                continue;
            }
            if !force_delete {
                let merged = match head_oid {
                    Some(h) => ancestors(host, repo, &h)?.contains(&oid),
                    None => false,
                };
                if !merged {
                    host.err(&format!("error: the branch '{name}' is not fully merged."));
                    host.err(&format!(
                        "If you are sure you want to delete it, run 'git branch -D {name}'."
                    ));
                    status = 1;
                    continue;
                }
            }
            repo.delete_ref(host, &full)?;
            out(
                host,
                &format!("Deleted branch {name} (was {}).\n", oid.short()),
            );
        }
        return Ok(status);
    }
    if rename {
        let (old, new) = match operands.as_slice() {
            [new] => (
                current
                    .clone()
                    .ok_or("fatal: cannot rename the current branch while not on any.")?,
                *new,
            ),
            [old, new] => (String::from(*old), *new),
            _ => return Err(String::from("usage: git branch -m [<old>] <new>")),
        };
        if !valid_ref_name(new) {
            return Err(format!("fatal: '{new}' is not a valid branch name"));
        }
        let new_full = format!("refs/heads/{new}");
        if !force && repo.resolve_ref(host, &new_full)?.is_some() {
            return Err(format!("fatal: a branch named '{new}' already exists"));
        }
        let old_full = format!("refs/heads/{old}");
        match repo.resolve_ref(host, &old_full)? {
            Some(oid) => {
                repo.write_ref(host, &new_full, &oid)?;
                repo.delete_ref(host, &old_full)?;
            }
            None if current.as_deref() == Some(old.as_str()) => {}
            None => {
                return Err(format!(
                    "error: refname refs/heads/{old} not found\nfatal: branch rename failed"
                ))
            }
        }
        if current.as_deref() == Some(old.as_str()) {
            repo.set_head(host, &Head::Branch(new_full))?;
        }
        return Ok(0);
    }
    match operands.as_slice() {
        [] => {
            let mut text = String::new();
            if list_heads {
                if let Head::Detached(oid) = head {
                    text.push_str(&format!("* (HEAD detached at {})\n", oid.short()));
                }
                for name in repo.refs(host, "refs/heads/")?.keys() {
                    let mark = if current.as_deref() == Some(name.as_str()) {
                        '*'
                    } else {
                        ' '
                    };
                    text.push_str(&format!("{mark} {name}\n"));
                }
            }
            if list_remotes {
                for name in repo.refs(host, "refs/remotes/")?.keys() {
                    if name.ends_with("/HEAD") {
                        continue;
                    }
                    if list_heads {
                        text.push_str(&format!("  remotes/{name}\n"));
                    } else {
                        text.push_str(&format!("  {name}\n"));
                    }
                }
            }
            out(host, &text);
            Ok(0)
        }
        [name, rest @ ..] if rest.len() <= 1 => {
            if !valid_ref_name(name) {
                return Err(format!("fatal: '{name}' is not a valid branch name"));
            }
            let full = format!("refs/heads/{name}");
            if !force && repo.resolve_ref(host, &full)?.is_some() {
                return Err(format!("fatal: a branch named '{name}' already exists"));
            }
            let start = match rest.first() {
                Some(rev) => repo.rev(host, rev)?,
                None => repo.head_commit(host)?.ok_or_else(|| {
                    format!(
                        "fatal: not a valid object name: '{}'",
                        current.as_deref().unwrap_or("HEAD")
                    )
                })?,
            };
            let start = repo.peel(host, &start)?;
            repo.read_commit(host, &start)?;
            repo.write_ref(host, &full, &start)?;
            Ok(0)
        }
        _ => Err(String::from(
            "usage: git branch [-d | -D | -m] [<name> [<start>]]",
        )),
    }
}

/// Move the index and work tree from `from` to `to`, keeping local changes in paths
/// the two trees agree on. Refuses, changing nothing, when a change would be lost.
pub(super) fn switch_tree(
    host: &mut dyn Host,
    repo: &mut Repo,
    from: &Snap,
    to: &Snap,
    verb: &str,
) -> Result<(), String> {
    let mut entries = repo.read_index(host)?;
    let index = index_snap(&entries);
    let paths: Vec<String> = diff::changes(from, to, &|_| true)
        .into_iter()
        .map(|c| c.path)
        .collect();
    let mut blocked = Vec::new();
    let mut untracked = Vec::new();
    for p in &paths {
        let want = to.get(p).copied();
        let in_index = index.get(p).copied();
        if in_index != from.get(p).copied() && in_index != want {
            blocked.push(p.clone());
            continue;
        }
        match entries.iter().find(|e| e.path == *p) {
            Some(entry) => {
                let work = repo.work_state(host, entry)?.map(|(m, o, _, _)| (m, o));
                if work != in_index && work != want {
                    blocked.push(p.clone());
                }
            }
            None => {
                if want.is_some()
                    && host
                        .stat(&repo.path(p))
                        .is_some_and(|s| s.kind != FileKind::Dir)
                {
                    untracked.push(p.clone());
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
            "Please commit your changes or stash them before you {}.\nAborting",
            if verb == "checkout" {
                "switch branches"
            } else {
                verb
            }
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
        text.push_str("Please move or remove them before you switch branches.\nAborting");
        return Err(text);
    }
    // Remove deleted paths before creating new ones to handle file <-> directory replacements.
    for p in &paths {
        if !to.contains_key(p) {
            repo.remove_file(host, p);
            entries.retain(|e| e.path != *p);
        }
    }
    for p in &paths {
        if let Some(&(mode, oid)) = to.get(p) {
            let data = blob(host, repo, &oid)?;
            let stat = repo.checkout_file(host, p, mode, &data)?;
            entries.retain(|e| e.path != *p);
            entries.push(Entry::new(p, oid, mode, Some(&stat)));
        }
    }
    repo.write_index(host, &mut entries)
}

/// Make the index and the tracked work tree files exactly `to` (untracked files stay).
pub(super) fn hard_reset(host: &mut dyn Host, repo: &mut Repo, to: &Snap) -> Result<(), String> {
    let entries = repo.read_index_raw(host)?;
    let mut removed = BTreeSet::new();
    for e in &entries {
        if !to.contains_key(&e.path) && removed.insert(e.path.clone()) {
            repo.remove_file(host, &e.path);
        }
    }
    let old: BTreeMap<String, Entry> = entries
        .into_iter()
        .filter(|e| e.stage() == 0)
        .map(|e| (e.path.clone(), e))
        .collect();
    let mut fresh = Vec::new();
    for (p, &(mode, oid)) in to {
        if let Some(e) = old.get(p) {
            if (e.mode, e.oid) == (mode, oid) {
                if let Some((m, o, _, stat)) = repo.work_state(host, e)? {
                    if (m, o) == (mode, oid) {
                        let mut kept = e.clone();
                        kept.set_stat(&stat);
                        fresh.push(kept);
                        continue;
                    }
                }
            }
        }
        if mode == MODE_GITLINK {
            fresh.push(Entry::new(p, oid, mode, None));
            continue;
        }
        let data = blob(host, repo, &oid)?;
        let stat = repo.checkout_file(host, p, mode, &data)?;
        fresh.push(Entry::new(p, oid, mode, Some(&stat)));
    }
    repo.write_index(host, &mut fresh)
}

pub(super) fn snap_or_empty(
    host: &mut dyn Host,
    repo: &mut Repo,
    oid: Option<Oid>,
) -> Result<Snap, String> {
    match oid {
        Some(oid) => repo.snap(host, &oid),
        None => Ok(Snap::new()),
    }
}

/// Switch HEAD to `target` (a branch name or a detached commit).
pub(super) fn go(
    host: &mut dyn Host,
    repo: &mut Repo,
    head: Head,
    oid: Option<Oid>,
) -> Result<(), String> {
    if !repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "error: you need to resolve your current index first",
        ));
    }
    let from = repo.head_commit(host)?;
    if from != oid {
        let from_snap = snap_or_empty(host, repo, from)?;
        let to_snap = snap_or_empty(host, repo, oid)?;
        switch_tree(host, repo, &from_snap, &to_snap, "checkout")?;
    }
    repo.set_head(host, &head)
}

pub(super) fn switch_to(host: &mut dyn Host, repo: &mut Repo, name: &str) -> R {
    let full = format!("refs/heads/{name}");
    let Some(oid) = repo.resolve_ref(host, &full)? else {
        return Err(format!("fatal: invalid reference: {name}"));
    };
    if repo.head(host)? == Head::Branch(full.clone()) {
        host.err(&format!("Already on '{name}'"));
        return Ok(0);
    }
    go(host, repo, Head::Branch(full), Some(oid))?;
    host.err(&format!("Switched to branch '{name}'"));
    Ok(0)
}

fn create_and_switch(
    host: &mut dyn Host,
    repo: &mut Repo,
    name: &str,
    start: Option<&str>,
    force: bool,
) -> R {
    if !valid_ref_name(name) {
        return Err(format!("fatal: '{name}' is not a valid branch name"));
    }
    let full = format!("refs/heads/{name}");
    if !force && repo.resolve_ref(host, &full)?.is_some() {
        return Err(format!("fatal: a branch named '{name}' already exists"));
    }
    let oid = match start {
        Some(rev) => {
            let oid = repo.rev(host, rev)?;
            Some(repo.peel(host, &oid)?)
        }
        None => repo.head_commit(host)?,
    };
    go(host, repo, Head::Branch(full.clone()), oid)?;
    if let Some(oid) = oid {
        repo.write_ref(host, &full, &oid)?;
    }
    host.err(&format!("Switched to a new branch '{name}'"));
    Ok(0)
}

fn detach(host: &mut dyn Host, repo: &mut Repo, rev: &str) -> R {
    let oid = repo.rev(host, rev)?;
    let oid = repo.peel(host, &oid)?;
    repo.read_commit(host, &oid)?;
    go(host, repo, Head::Detached(oid), Some(oid))?;
    let line = subject_line(host, repo, &oid)?;
    host.err(&format!("HEAD is now at {line}"));
    Ok(0)
}

fn switch(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    match args {
        ["-c" | "--create", name] => create_and_switch(host, repo, name, None, false),
        ["-c" | "--create", name, start] => create_and_switch(host, repo, name, Some(start), false),
        ["-C" | "--force-create", name, rest @ ..] if rest.len() <= 1 => {
            create_and_switch(host, repo, name, rest.first().copied(), true)
        }
        ["-d" | "--detach", rev] => detach(host, repo, rev),
        ["--detach"] => detach(host, repo, "HEAD"),
        [name] if !name.starts_with('-') => switch_to(host, repo, name),
        _ => Err(String::from(
            "usage: git switch [-c <new-branch> [<start>]] [--detach <commit>] <branch>",
        )),
    }
}

/// Write conflict stage `stage` (2 = ours, 3 = theirs) into the work tree without
/// clearing the unmerged index stages (matches `git checkout/restore --ours/--theirs`).
fn restore_conflict_stage(
    host: &mut dyn Host,
    repo: &mut Repo,
    operands: &[&str],
    stage: u16,
) -> R {
    if operands.is_empty() {
        return Err(String::from("fatal: you must specify path(s) to restore"));
    }
    let specs = specs(repo, operands)?;
    let entries = repo.read_index_raw(host)?;
    let unmerged = Repo::unmerged_paths(&entries);
    for (spec, operand) in specs.iter().zip(operands) {
        if !entries.iter().any(|e| under(&e.path, spec)) {
            return Err(format!(
                "error: pathspec '{operand}' did not match any file(s) known to git"
            ));
        }
    }
    let keep = keeper(&specs);
    let targets: BTreeSet<String> = entries
        .iter()
        .filter(|e| keep(&e.path))
        .map(|e| e.path.clone())
        .collect();
    let label = if stage == 2 { "our" } else { "their" };
    for p in &targets {
        if !unmerged.contains(p) {
            return Err(format!("error: path '{p}' does not have {label} version"));
        }
        let Some(entry) = entries.iter().find(|e| e.path == *p && e.stage() == stage) else {
            return Err(format!("error: path '{p}' does not have {label} version"));
        };
        let data = blob(host, repo, &entry.oid)?;
        repo.checkout_file(host, p, entry.mode, &data)?;
    }
    Ok(0)
}

fn checkout(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (before, after) = split_dashdash(args);
    match (before.as_slice(), &after) {
        (["--ours"], Some(paths)) => restore_conflict_stage(host, repo, paths, 2),
        (["--theirs"], Some(paths)) => restore_conflict_stage(host, repo, paths, 3),
        (["--ours", rest @ ..], None) if !rest.is_empty() => {
            restore_conflict_stage(host, repo, rest, 2)
        }
        (["--theirs", rest @ ..], None) if !rest.is_empty() => {
            restore_conflict_stage(host, repo, rest, 3)
        }
        (["-b", name], None) => create_and_switch(host, repo, name, None, false),
        (["-b", name, start], None) => create_and_switch(host, repo, name, Some(start), false),
        (["-B", name, rest @ ..], None) if rest.len() <= 1 => {
            create_and_switch(host, repo, name, rest.first().copied(), true)
        }
        (["--detach", rev], None) => detach(host, repo, rev),
        ([], Some(paths)) => restore_paths(host, repo, paths, None, false, true),
        ([rev], Some(paths)) => restore_paths(host, repo, paths, Some(rev), true, true),
        ([name], None) if !name.starts_with('-') => {
            if repo
                .resolve_ref(host, &format!("refs/heads/{name}"))?
                .is_some()
            {
                return switch_to(host, repo, name);
            }
            if repo.rev(host, name).is_ok() {
                return detach(host, repo, name);
            }
            restore_paths(host, repo, &[name], None, false, true)
        }
        (paths, None) if !paths.is_empty() && !paths[0].starts_with('-') => {
            restore_paths(host, repo, paths, None, false, true)
        }
        _ => Err(String::from(
            "usage: git checkout [-b <new-branch> [<start>]] <branch> | [--ours|--theirs|<commit>] -- <path>...",
        )),
    }
}

/// Restore `operands` from `source` (default: the index for the work tree, HEAD for
/// the index) into the index (`staged`) and/or the work tree (`worktree`).
fn restore_paths(
    host: &mut dyn Host,
    repo: &mut Repo,
    operands: &[&str],
    source: Option<&str>,
    staged: bool,
    worktree: bool,
) -> R {
    if operands.is_empty() {
        return Err(String::from("fatal: you must specify path(s) to restore"));
    }
    let specs = specs(repo, operands)?;
    let mut entries = repo.read_index_raw(host)?;
    let unmerged = Repo::unmerged_paths(&entries);
    let index = index_snap(&entries);
    let from = match (source, staged) {
        (Some(rev), _) => {
            let oid = repo.rev(host, rev)?;
            repo.snap(host, &oid)?
        }
        (None, true) => repo.head_snap(host)?,
        (None, false) => index.clone(),
    };
    for (spec, operand) in specs.iter().zip(operands) {
        if !from
            .keys()
            .chain(index.keys())
            .chain(unmerged.iter())
            .any(|p| under(p, spec))
        {
            return Err(format!(
                "error: pathspec '{operand}' did not match any file(s) known to git"
            ));
        }
    }
    let keep = keeper(&specs);
    let paths: BTreeSet<String> = from
        .keys()
        .chain(index.keys())
        .chain(unmerged.iter())
        .filter(|p| keep(p))
        .cloned()
        .collect();
    if source.is_none() && !staged {
        for p in &paths {
            if unmerged.contains(p) {
                return Err(format!("error: path '{p}' is unmerged"));
            }
        }
    }
    for p in &paths {
        let want = from.get(p).copied();
        if worktree {
            match want {
                Some((mode, oid)) => {
                    let data = blob(host, repo, &oid)?;
                    let stat = repo.checkout_file(host, p, mode, &data)?;
                    if let Some(e) = entries
                        .iter_mut()
                        .find(|e| e.path == *p && e.stage() == 0 && (e.mode, e.oid) == (mode, oid))
                    {
                        e.set_stat(&stat);
                    }
                    if staged {
                        entries.retain(|e| e.path != *p);
                        entries.push(Entry::new(p, oid, mode, Some(&stat)));
                    }
                }
                None => {
                    if staged || !index.contains_key(p) {
                        repo.remove_file(host, p);
                    }
                }
            }
        }
        if staged && !worktree {
            entries.retain(|e| e.path != *p);
            if let Some((mode, oid)) = want {
                entries.push(Entry::new(p, oid, mode, None));
            }
        } else if staged && want.is_none() {
            entries.retain(|e| e.path != *p);
        }
    }
    repo.write_index(host, &mut entries)?;
    Ok(0)
}

fn restore(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut staged, mut worktree) = (false, false);
    let mut source = None;
    let mut conflict_stage: Option<u16> = None;
    let (before, after) = split_dashdash(args);
    let mut operands = Vec::new();
    let mut it = before.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-S" | "--staged" => staged = true,
            "-W" | "--worktree" => worktree = true,
            "--ours" => conflict_stage = Some(2),
            "--theirs" => conflict_stage = Some(3),
            "-s" | "--source" => {
                source = Some(*it.next().ok_or("usage: git restore --source <tree>")?)
            }
            a if a.starts_with("--source=") => source = Some(&a[9..]),
            a if a.starts_with('-') && a.len() > 1 => return Err(unknown_option("restore", a)),
            a => operands.push(a),
        }
    }
    operands.extend(after.unwrap_or_default());
    if let Some(stage) = conflict_stage {
        if staged || source.is_some() {
            return Err(String::from(
                "fatal: --ours/--theirs cannot be combined with --staged or --source",
            ));
        }
        return restore_conflict_stage(host, repo, &operands, stage);
    }
    if !staged {
        worktree = true;
    }
    restore_paths(host, repo, &operands, source, staged, worktree)
}

fn reset(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut mode = "mixed";
    let mut quiet = false;
    let (before, after) = split_dashdash(args);
    let mut operands = Vec::new();
    for arg in before {
        match arg {
            "--soft" => mode = "soft",
            "--mixed" => mode = "mixed",
            "--hard" => mode = "hard",
            "-q" | "--quiet" => quiet = true,
            a if a.starts_with('-') => return Err(unknown_option("reset", a)),
            a => operands.push(a),
        }
    }
    let (revs, paths) = revs_and_paths(host, repo, &operands, after)?;
    if revs.len() > 1 {
        return Err(String::from(
            "usage: git reset [--soft | --mixed | --hard] [<commit>] [-- <path>...]",
        ));
    }
    let target = match revs.first() {
        Some(oid) => Some(repo.peel(host, oid)?),
        None => repo.head_commit(host)?,
    };
    let to = snap_or_empty(host, repo, target)?;
    if !paths.is_empty() {
        if mode != "mixed" {
            return Err(format!("fatal: Cannot do {mode} reset with paths."));
        }
        let keep = keeper(&paths);
        let mut entries = repo.read_index_raw(host)?;
        let unmerged = Repo::unmerged_paths(&entries);
        let index = index_snap(&entries);
        for p in to
            .keys()
            .chain(index.keys())
            .chain(unmerged.iter())
            .filter(|p| keep(p))
            .cloned()
            .collect::<BTreeSet<_>>()
        {
            let want = to.get(&p).copied();
            if !unmerged.contains(&p) && index.get(&p).copied() == want {
                continue;
            }
            entries.retain(|e| e.path != p);
            if let Some((m, o)) = want {
                entries.push(Entry::new(&p, o, m, None));
            }
        }
        repo.write_index(host, &mut entries)?;
        return Ok(0);
    }
    if mode == "soft" {
        let raw = repo.read_index_raw(host)?;
        if !Repo::unmerged_paths(&raw).is_empty() || !repo.merge_heads(host)?.is_empty() {
            return Err(String::from(
                "fatal: Cannot do a soft reset in the middle of a merge.",
            ));
        }
    }
    let old = repo.head_commit(host)?;
    if let Some(old) = old {
        host.write(
            &join(&repo.git, "ORIG_HEAD"),
            format!("{}\n", old.hex()).as_bytes(),
        )?;
    }
    match mode {
        "hard" => hard_reset(host, repo, &to)?,
        "mixed" => {
            let entries = repo.read_index_raw(host)?;
            let old: BTreeMap<String, Entry> = entries
                .into_iter()
                .filter(|e| e.stage() == 0)
                .map(|e| (e.path.clone(), e))
                .collect();
            let mut fresh: Vec<Entry> = to
                .iter()
                .map(|(p, &(m, o))| match old.get(p) {
                    Some(e) if (e.mode, e.oid) == (m, o) => e.clone(),
                    _ => Entry::new(p, o, m, None),
                })
                .collect();
            repo.write_index(host, &mut fresh)?;
        }
        _ => {}
    }
    if mode != "soft" {
        repo.clear_merge_state(host);
    }
    if let Some(target) = target {
        repo.advance_head(host, &target)?;
    }
    if quiet {
        return Ok(0);
    }
    match (mode, target) {
        ("hard", Some(target)) => {
            let line = subject_line(host, repo, &target)?;
            out(host, &format!("HEAD is now at {line}\n"));
        }
        ("mixed", _) => {
            let st = state(host, repo, &|_| true, false)?;
            if !st.unstaged.is_empty() {
                let mut text = String::from("Unstaged changes after reset:\n");
                for c in &st.unstaged {
                    text.push_str(&format!(
                        "{}\t{}\n",
                        letter(c).to_string().replace('A', "M"),
                        c.path
                    ));
                }
                out(host, &text);
            }
        }
        _ => {}
    }
    Ok(0)
}

// ── tags ─────────────────────────────────────────────────────────────────────

fn tag(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (mut annotate, mut delete, mut force, mut list) = (false, false, false, false);
    let mut message = None;
    let mut operands = Vec::new();
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-a" | "--annotate" => annotate = true,
            "-d" | "--delete" => delete = true,
            "-f" | "--force" => force = true,
            "-l" | "--list" => list = true,
            "-m" | "--message" => {
                annotate = true;
                message = Some(
                    it.next()
                        .ok_or("error: switch `m' requires a value")?
                        .to_string(),
                );
            }
            a if a.starts_with('-') => return Err(unknown_option("tag", a)),
            a => operands.push(a),
        }
    }
    if delete {
        let mut status = 0;
        for name in operands {
            let full = format!("refs/tags/{name}");
            match repo.resolve_ref(host, &full)? {
                Some(oid) => {
                    repo.delete_ref(host, &full)?;
                    out(
                        host,
                        &format!("Deleted tag '{name}' (was {})\n", oid.short()),
                    );
                }
                None => {
                    host.err(&format!("error: tag '{name}' not found."));
                    status = 1;
                }
            }
        }
        return Ok(status);
    }
    if list || operands.is_empty() {
        let pattern = operands.first().copied();
        let mut text = String::new();
        for name in repo.refs(host, "refs/tags/")?.keys() {
            if pattern.is_none_or(|p| crate::glob::matches_text(p, name)) {
                text.push_str(&format!("{name}\n"));
            }
        }
        out(host, &text);
        return Ok(0);
    }
    let (name, rev) = match operands.as_slice() {
        [name] => (*name, "HEAD"),
        [name, rev] => (*name, *rev),
        _ => {
            return Err(String::from(
                "usage: git tag [-a] [-m <msg>] [-d] <name> [<commit>]",
            ))
        }
    };
    if !valid_ref_name(name) {
        return Err(format!("fatal: '{name}' is not a valid tag name."));
    }
    let full = format!("refs/tags/{name}");
    if !force && repo.resolve_ref(host, &full)?.is_some() {
        return Err(format!("fatal: tag '{name}' already exists"));
    }
    let target = repo.rev(host, rev)?;
    let oid = if annotate {
        let message = clean_message(
            &message
                .ok_or("fatal: no tag message: use -m MESSAGE (Cellos git starts no editor)")?,
        );
        let (kind, _) = repo.store.read(host, &target)?;
        let tagger = repo.ident(host, "COMMITTER")?;
        let data = format!(
            "object {}\ntype {}\ntag {name}\ntagger {tagger}\n\n{message}",
            target.hex(),
            kind.name()
        );
        repo.store.write(host, Kind::Tag, data.as_bytes())?
    } else {
        target
    };
    repo.write_ref(host, &full, &oid)?;
    Ok(0)
}

// ── stash ────────────────────────────────────────────────────────────────────

const STASH_REF: &str = "refs/stash";
const STASH_LOG: &str = "logs/refs/stash";

/// The stash reflog, oldest first: (new oid, the whole line).
fn stash_entries(host: &mut dyn Host, repo: &Repo) -> Result<Vec<(Oid, String)>, String> {
    let Some(data) = host.read(&join(&repo.git, STASH_LOG), 4 << 20)? else {
        return Ok(Vec::new());
    };
    Ok(String::from_utf8_lossy(&data)
        .lines()
        .filter_map(|line| {
            let new = line.split(' ').nth(1)?;
            Some((Oid::from_hex(new)?, line.to_string()))
        })
        .collect())
}

fn stash_index(arg: Option<&&str>, count: usize) -> Result<usize, String> {
    let n = match arg {
        None => 0,
        Some(a) => {
            let inner = a
                .strip_prefix("stash@{")
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(a);
            inner
                .parse()
                .map_err(|_| format!("error: {a} is not a valid reference"))?
        }
    };
    if n >= count {
        return Err(if count == 0 {
            String::from("No stash entries found.")
        } else {
            format!("error: stash@{{{n}}} is not a valid reference")
        });
    }
    Ok(count - 1 - n)
}

fn write_stash_log(
    host: &mut dyn Host,
    repo: &Repo,
    entries: &[(Oid, String)],
) -> Result<(), String> {
    let log = join(&repo.git, STASH_LOG);
    match entries.last() {
        None => {
            host.remove(&log);
            repo.delete_ref(host, STASH_REF)
        }
        Some((top, _)) => {
            let mut text = String::new();
            for (_, line) in entries {
                text.push_str(line);
                text.push('\n');
            }
            host.write(&log, text.as_bytes())?;
            repo.write_ref(host, STASH_REF, top)
        }
    }
}

fn stash(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (sub, rest) = match args.split_first() {
        Some((sub, rest)) if !sub.starts_with('-') => (*sub, rest),
        _ => ("push", args),
    };
    match sub {
        "push" | "save" => stash_push(host, repo, rest),
        "list" => {
            let entries = stash_entries(host, repo)?;
            let mut text = String::new();
            for (i, (_, line)) in entries.iter().rev().enumerate() {
                let message = line.split_once('\t').map_or("", |(_, m)| m);
                text.push_str(&format!("stash@{{{i}}}: {message}\n"));
            }
            out(host, &text);
            Ok(0)
        }
        "show" => {
            let entries = stash_entries(host, repo)?;
            let patch = rest.contains(&"-p") || rest.contains(&"--patch");
            let at = stash_index(rest.iter().find(|a| !a.starts_with('-')), entries.len())?;
            let w = repo.read_commit(host, &entries[at].0)?;
            let base = repo.snap(host, w.parents.first().ok_or("fatal: corrupt stash")?)?;
            let new = repo.snap(host, &w.tree)?;
            let changes = diff::changes(&base, &new, &|_| true);
            let fmt = if patch { Fmt::Patch } else { Fmt::Stat };
            emit_changes(host, repo, &changes, &Src::Store, &Src::Store, fmt)?;
            Ok(0)
        }
        "apply" | "pop" => {
            let mut entries = stash_entries(host, repo)?;
            let at = stash_index(rest.first(), entries.len())?;
            let oid = entries[at].0;
            stash_apply(host, repo, &oid)?;
            if sub == "pop" {
                entries.remove(at);
                write_stash_log(host, repo, &entries)?;
                let n = entries.len() - at;
                out(host, &format!("Dropped refs/stash@{{{n}}} ({})\n", oid.hex()));
            }
            Ok(0)
        }
        "drop" => {
            let mut entries = stash_entries(host, repo)?;
            let at = stash_index(rest.first(), entries.len())?;
            let (oid, _) = entries.remove(at);
            write_stash_log(host, repo, &entries)?;
            let n = entries.len() - at;
            out(host, &format!("Dropped refs/stash@{{{n}}} ({})\n", oid.hex()));
            Ok(0)
        }
        "clear" => {
            write_stash_log(host, repo, &[])?;
            Ok(0)
        }
        other => Err(format!("usage: git stash [push [-m <message>] | list | show | apply | pop | drop | clear]: unknown subcommand '{other}'")),
    }
}

fn stash_push(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut message = None;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-m" | "--message" => {
                message = Some(*it.next().ok_or("error: switch `m' requires a value")?)
            }
            "-q" | "--quiet" => {}
            a => return Err(unknown_option("stash", a)),
        }
    }
    let Some(head) = repo.head_commit(host)? else {
        return Err(String::from("You do not have the initial commit yet"));
    };
    let st = state(host, repo, &|_| true, false)?;
    if st.staged.is_empty() && st.unstaged.is_empty() {
        out(host, "No local changes to save\n");
        return Ok(0);
    }
    let branch = branch_of(&repo.head(host)?)
        .unwrap_or("(no branch)")
        .to_string();
    let line = subject_line(host, repo, &head)?;
    let mut entries = repo.read_index(host)?;
    entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    let index_tree = repo.store.write_tree(host, &entries)?;
    let author = repo.ident(host, "AUTHOR")?;
    let i = write_commit(
        host,
        repo,
        index_tree,
        vec![head],
        author.clone(),
        format!("index on {branch}: {line}\n"),
    )?;
    let mut work = entries.clone();
    stage_tracked(host, repo, &mut work)?;
    work.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    let work_tree = repo.store.write_tree(host, &work)?;
    let title = match message {
        Some(m) => format!("On {branch}: {m}"),
        None => format!("WIP on {branch}: {line}"),
    };
    let w = write_commit(
        host,
        repo,
        work_tree,
        vec![head, i],
        author,
        format!("{title}\n"),
    )?;
    let old = repo.resolve_ref(host, STASH_REF)?;
    let committer = repo.ident(host, "COMMITTER")?;
    let log_line = format!(
        "{} {} {committer}\t{title}",
        old.map_or_else(|| String::from(NULL_OID), |o| o.hex()),
        w.hex()
    );
    let mut log = stash_entries(host, repo)?;
    log.push((w, log_line));
    mkdirs(host, &join(&repo.git, "logs/refs"))?;
    write_stash_log(host, repo, &log)?;
    let head_snap = repo.snap(host, &head)?;
    hard_reset(host, repo, &head_snap)?;
    out(
        host,
        &format!("Saved working directory and index state {title}\n"),
    );
    Ok(0)
}

fn stash_apply(host: &mut dyn Host, repo: &mut Repo, oid: &Oid) -> Result<(), String> {
    let w = repo.read_commit(host, oid)?;
    let base = repo.snap(host, w.parents.first().ok_or("fatal: corrupt stash")?)?;
    let stashed = repo.snap(host, &w.tree)?;
    let changes = diff::changes(&base, &stashed, &|_| true);
    let mut entries = repo.read_index(host)?;
    let mut blocked = Vec::new();
    for c in &changes {
        let entry = entries.iter().find(|e| e.path == c.path).cloned();
        let in_index = entry.as_ref().map(|e| (e.mode, e.oid));
        let work = match &entry {
            Some(e) => repo.work_state(host, e)?.map(|(m, o, _, _)| (m, o)),
            None => host.stat(&repo.path(&c.path)).map(|_| (0, Oid([0; 20]))),
        };
        let fine = |side: Side| side == c.old || side == c.new;
        if !fine(in_index) || !fine(work) {
            blocked.push(c.path.clone());
        }
    }
    if !blocked.is_empty() {
        let mut text = String::from(
            "error: Your local changes to the following files would be overwritten by merge:\n",
        );
        for p in &blocked {
            text.push_str(&format!("\t{p}\n"));
        }
        text.push_str("Please commit your changes or stash them before you merge.\nAborting");
        return Err(text);
    }
    for c in &changes {
        match c.new {
            Some((mode, blob_oid)) => {
                let data = blob(host, repo, &blob_oid)?;
                let stat = repo.checkout_file(host, &c.path, mode, &data)?;
                if c.old.is_none() {
                    entries.retain(|e| e.path != c.path);
                    entries.push(Entry::new(&c.path, blob_oid, mode, Some(&stat)));
                }
            }
            None => {
                repo.remove_file(host, &c.path);
                entries.retain(|e| e.path != c.path);
            }
        }
    }
    repo.write_index(host, &mut entries)?;
    let st = state(host, repo, &|_| true, true)?;
    print_status(host, repo, &st)
}

// ── plumbing ─────────────────────────────────────────────────────────────────

fn rev_parse(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let mut short = false;
    let mut abbrev = false;
    let mut text = String::new();
    for &arg in args {
        match arg {
            "--show-toplevel" => text.push_str(&format!("{}\n", repo.root)),
            "--git-dir" => text.push_str(&format!("{}\n", repo.git)),
            "--is-inside-work-tree" => text.push_str("true\n"),
            "--show-prefix" => {
                if !repo.prefix.is_empty() {
                    text.push_str(&format!("{}/", repo.prefix));
                }
                text.push('\n');
            }
            "--short" => short = true,
            "--abbrev-ref" => abbrev = true,
            "--verify" | "-q" | "--quiet" => {}
            a if a.starts_with('-') => return Err(unknown_option("rev-parse", a)),
            rev => {
                if abbrev && rev == "HEAD" {
                    let head = repo.head(host)?;
                    text.push_str(branch_of(&head).unwrap_or("HEAD"));
                    text.push('\n');
                    continue;
                }
                let oid = repo.rev(host, rev)?;
                text.push_str(&if short { oid.short() } else { oid.hex() });
                text.push('\n');
            }
        }
    }
    out(host, &text);
    Ok(0)
}

fn cat_file(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let (flag, rev) = match args {
        [flag, rev] => (*flag, *rev),
        _ => {
            return Err(String::from(
                "usage: git cat-file (-t | -s | -e | -p | <type>) <object>",
            ))
        }
    };
    let oid = match repo.rev(host, rev) {
        Ok(oid) => oid,
        Err(_) if flag == "-e" => return Ok(1),
        Err(why) => return Err(why),
    };
    let (kind, data) = match repo.store.read(host, &oid) {
        Ok(found) => found,
        Err(_) if flag == "-e" => return Ok(1),
        Err(why) => return Err(why),
    };
    match flag {
        "-e" => {}
        "-t" => out(host, &format!("{}\n", kind.name())),
        "-s" => out(host, &format!("{}\n", data.len())),
        "-p" if kind == Kind::Tree => {
            let mut text = String::new();
            for e in object::parse_tree(&data)? {
                let kind = match e.mode {
                    object::MODE_DIR => "tree",
                    MODE_GITLINK => "commit",
                    _ => "blob",
                };
                text.push_str(&format!(
                    "{:06o} {kind} {}\t{}\n",
                    e.mode,
                    e.oid.hex(),
                    e.name
                ));
            }
            out(host, &text);
        }
        "-p" => host.out(&data),
        name if name == kind.name() => host.out(&data),
        name => {
            return Err(format!(
                "fatal: git cat-file {rev}: bad file (not a {name})"
            ))
        }
    }
    Ok(0)
}

fn ls_files(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let stage = args.contains(&"-s") || args.contains(&"--stage");
    let unmerged_only = args.contains(&"-u") || args.contains(&"--unmerged");
    let entries = repo.read_index_raw(host)?;
    let mut text = String::new();
    let mut seen = BTreeSet::new();
    for e in entries.iter().filter(|e| under(&e.path, &repo.prefix)) {
        if unmerged_only && e.stage() == 0 {
            continue;
        }
        let shown = repo.show(&e.path);
        if stage || unmerged_only {
            text.push_str(&format!(
                "{:06o} {} {}\t{shown}\n",
                e.mode,
                e.oid.hex(),
                e.stage()
            ));
        } else if seen.insert(e.path.clone()) {
            text.push_str(&format!("{shown}\n"));
        }
    }
    out(host, &text);
    Ok(0)
}

fn hash_object(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    let write = args.contains(&"-w");
    let mut text = String::new();
    for file in args.iter().filter(|a| !a.starts_with('-')) {
        let path = absolute(&repo.path(&repo.prefix), file);
        let data = host.read(&path, object::OBJECT_MAX)?.ok_or_else(|| {
            format!("fatal: could not open '{file}' for reading: No such file or directory")
        })?;
        let oid = if write {
            repo.store.write(host, Kind::Blob, &data)?
        } else {
            object::hash(Kind::Blob, &data)
        };
        text.push_str(&format!("{}\n", oid.hex()));
    }
    out(host, &text);
    Ok(0)
}
