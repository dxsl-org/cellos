//! `git` (P6, D2): a local git that reads and writes the formats of git itself, so a
//! repository moves between Cellos and a host with `scp -r`/`sftp` and both sides keep
//! working on it. No network: clone, fetch and push stay on the host.
//!
//! Objects are loose zlib streams named by SHA-1 ([`object`]); packs a host wrote are
//! read, never written ([`pack`]); the index is DIRC version 2/3 ([`index`]); refs are
//! loose files plus a read-only `packed-refs` (deleting a packed ref rewrites it).
//! `.gitignore` files, `.git/info/exclude` and `core.excludesFile` are not all the same
//! in git; here every `.gitignore` in the tree and `.git/info/exclude` apply.
//!
//! Everything runs against [`Host`], so the commands are host-tested over a real
//! directory next to the host's own `git` (`tests.rs`); the shell adapter is `vfs.rs`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

mod cmd;
mod diff;
pub mod index;
mod merge;
mod merge3;
pub mod object;
mod pack;
mod protocol;
mod rebase;
mod remote;
mod transport;
mod vfs;

#[cfg(test)]
mod tests;

pub use cmd::run;
#[cfg(all(not(test), not(feature = "shell_test")))]
pub use cmd::run_with_net;
#[cfg(all(not(test), not(feature = "shell_test")))]
pub use remote::needs_network_worker;
pub use vfs::cmd_git;
#[cfg(all(not(test), not(feature = "shell_test")))]
pub use vfs::run_net_child;

use index::Entry;
use object::{Kind, Oid, Snap, Store, MODE_FILE, MODE_LINK};

/// What a path is (a final symbolic link is not followed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    File,
    Dir,
    Link,
}

/// The metadata git compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub kind: FileKind,
    /// 0 when the file system keeps no time.
    pub mtime_ns: u64,
}

/// The file system and the shell git runs against. Paths are absolute.
pub trait Host {
    fn stat(&mut self, path: &str) -> Option<Stat>;
    /// The whole file; `Ok(None)` when it does not exist.
    fn read(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String>;
    /// Up to `len` bytes at `offset` (fewer at the end of the file).
    fn read_at(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String>;
    /// Create or replace the file.
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    fn mkdir(&mut self, path: &str) -> bool;
    /// Remove a file or a symbolic link.
    fn remove(&mut self, path: &str) -> bool;
    /// Remove an empty directory.
    fn rmdir(&mut self, path: &str) -> bool;
    fn list(&mut self, path: &str) -> Option<Vec<(String, FileKind)>>;
    fn read_link(&mut self, path: &str) -> Option<String>;
    fn symlink(&mut self, path: &str, target: &str) -> bool;
    fn rename(&mut self, old: &str, new: &str) -> bool;
    /// The wall clock in ns; 0 without one.
    fn now_ns(&mut self) -> u64;
    /// A shell variable (`GIT_AUTHOR_NAME`, ...).
    fn var(&mut self, name: &str) -> Option<String>;
    fn out(&mut self, bytes: &[u8]);
    /// One diagnostic line.
    fn err(&mut self, line: &str);
}

/// The global configuration file (Cellos keeps no per-user home).
pub const GLOBAL_CONFIG: &str = "/data/.gitconfig";
/// Most entries one directory walk visits.
const WALK_MAX: usize = 20_000;
const WALK_DEPTH: usize = 64;

pub fn join(dir: &str, name: &str) -> String {
    if name.is_empty() {
        String::from(dir)
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// `path` made absolute against `cwd`, with `.` and `..` folded.
pub fn absolute(cwd: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let joined = if path.starts_with('/') {
        String::from(path)
    } else {
        format!("{cwd}/{path}")
    };
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let mut out = String::from("/");
    out.push_str(&parts.join("/"));
    out
}

fn parent(rel: &str) -> &str {
    rel.rfind('/').map_or("", |at| &rel[..at])
}

/// Whether the repository path `rel` is `spec` or lies under it (`""` is everything).
pub fn under(rel: &str, spec: &str) -> bool {
    spec.is_empty()
        || rel == spec
        || (rel.len() > spec.len() && rel.starts_with(spec) && rel.as_bytes()[spec.len()] == b'/')
        || (crate::glob::has_glob(spec) && crate::glob::matches_text(spec, rel))
}

// ── the repository ───────────────────────────────────────────────────────────

/// A work tree file as git sees it: mode, blob name, the content when it had to be
/// read, and its stat.
pub type WorkFile = (u32, Oid, Option<Vec<u8>>, Stat);

/// Where HEAD points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// `refs/heads/NAME`, possibly unborn.
    Branch(String),
    Detached(Oid),
}

pub struct Repo {
    /// The work tree, absolute.
    pub root: String,
    /// `ROOT/.git`.
    pub git: String,
    /// The current directory relative to `root` (`""` at the top).
    pub prefix: String,
    pub store: Store,
}

impl Repo {
    /// The repository holding `cwd`: the nearest directory upwards with a `.git`.
    pub fn discover(host: &mut dyn Host, cwd: &str) -> Result<Repo, String> {
        let mut dir = absolute(cwd, ".");
        loop {
            let git = join(&dir, ".git");
            if host.stat(&git).is_some_and(|s| s.kind == FileKind::Dir)
                && host.stat(&join(&git, "HEAD")).is_some()
            {
                let prefix = if dir == "/" {
                    cwd.trim_start_matches('/').to_string()
                } else {
                    absolute(cwd, ".")[dir.len()..]
                        .trim_start_matches('/')
                        .to_string()
                };
                return Ok(Repo {
                    store: Store::new(&git),
                    root: dir,
                    git,
                    prefix,
                });
            }
            if dir == "/" {
                return Err(String::from(
                    "fatal: not a git repository (or any of the parent directories): .git",
                ));
            }
            dir = String::from(match dir.rfind('/') {
                Some(0) | None => "/",
                Some(at) => &dir[..at],
            });
        }
    }

    /// Open either a worktree repository (`<path>/.git`) or a bare repository (`<path>/HEAD`).
    pub fn open_any(host: &mut dyn Host, path: &str) -> Result<(Repo, bool), String> {
        let dot_git = join(path, ".git");
        if host.stat(&dot_git).is_some_and(|s| s.kind == FileKind::Dir)
            && host.stat(&join(&dot_git, "HEAD")).is_some()
        {
            return Ok((
                Repo {
                    store: Store::new(&dot_git),
                    root: String::from(path),
                    git: dot_git,
                    prefix: String::new(),
                },
                false,
            ));
        }
        if host.stat(&join(path, "HEAD")).is_some()
            && host
                .stat(&join(path, "objects"))
                .is_some_and(|s| s.kind == FileKind::Dir)
        {
            return Ok((
                Repo {
                    store: Store::new(path),
                    root: String::from(path),
                    git: String::from(path),
                    prefix: String::new(),
                },
                true,
            ));
        }
        Err(format!(
            "fatal: '{path}' does not appear to be a git repository"
        ))
    }

    pub fn path(&self, rel: &str) -> String {
        join(&self.root, rel)
    }

    fn git_path(&self, rel: &str) -> String {
        join(&self.git, rel)
    }

    /// The repository path of the operand `spec` given in the current directory.
    pub fn rel(&self, spec: &str) -> Result<String, String> {
        let abs = absolute(&join(&self.root, &self.prefix), spec);
        if abs == self.root {
            return Ok(String::new());
        }
        let base = if self.root == "/" {
            String::from("/")
        } else {
            format!("{}/", self.root)
        };
        abs.strip_prefix(&base).map(String::from).ok_or_else(|| {
            format!(
                "fatal: {spec}: '{abs}' is outside repository at '{}'",
                self.root
            )
        })
    }

    /// `rel` as the user sees it from the current directory.
    pub fn show(&self, rel: &str) -> String {
        if self.prefix.is_empty() {
            return String::from(rel);
        }
        let here: Vec<&str> = self.prefix.split('/').collect();
        let there: Vec<&str> = rel.split('/').collect();
        let common = here.iter().zip(&there).take_while(|(a, b)| a == b).count();
        let mut out = "../".repeat(here.len() - common);
        out.push_str(&there[common..].join("/"));
        out
    }

    // ── index ──

    /// Read `.git/index`, preserving conflict stages `1..=3`.
    pub fn read_index_raw(&self, host: &mut dyn Host) -> Result<Vec<Entry>, String> {
        match host.read(&self.git_path("index"), 64 * 1024 * 1024)? {
            Some(data) => index::parse(&data),
            None => Ok(Vec::new()),
        }
    }

    /// Paths carrying any non-zero merge stage (`1..=3`).
    pub fn unmerged_paths(entries: &[Entry]) -> BTreeSet<String> {
        entries
            .iter()
            .filter(|e| e.stage() != 0)
            .map(|e| e.path.clone())
            .collect()
    }

    pub fn read_index(&self, host: &mut dyn Host) -> Result<Vec<Entry>, String> {
        let entries = self.read_index_raw(host)?;
        if entries.iter().any(|e| e.stage() != 0) {
            return Err(String::from(
                "error: you need to resolve your current index first",
            ));
        }
        Ok(entries)
    }

    pub fn write_index(&self, host: &mut dyn Host, entries: &mut Vec<Entry>) -> Result<(), String> {
        entries.sort_by(|a, b| (a.path.as_bytes(), a.stage()).cmp(&(b.path.as_bytes(), b.stage())));
        entries.dedup_by(|a, b| a.path == b.path && a.stage() == b.stage());
        host.write(&self.git_path("index"), &index::encode(entries))
    }

    // ── merge / rebase state ──

    pub fn merge_heads(&self, host: &mut dyn Host) -> Result<Vec<Oid>, String> {
        let Some(data) = host.read(&self.git_path("MERGE_HEAD"), 4096)? else {
            return Ok(Vec::new());
        };
        let mut heads = Vec::new();
        for line in String::from_utf8_lossy(&data).lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let oid =
                Oid::from_hex(line).ok_or_else(|| String::from("fatal: corrupt MERGE_HEAD"))?;
            heads.push(oid);
        }
        Ok(heads)
    }

    pub fn clear_merge_state(&self, host: &mut dyn Host) {
        for name in ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "SQUASH_MSG"] {
            let _ = host.remove(&self.git_path(name));
        }
    }

    pub fn in_rebase(&self, host: &mut dyn Host) -> bool {
        host.stat(&self.git_path("rebase-merge")).is_some()
    }

    // ── refs ──

    pub fn head(&self, host: &mut dyn Host) -> Result<Head, String> {
        let data = host
            .read(&self.git_path("HEAD"), 4096)?
            .ok_or_else(|| String::from("fatal: no HEAD"))?;
        let text = String::from_utf8_lossy(&data);
        let text = text.trim();
        if let Some(target) = text.strip_prefix("ref: ") {
            return Ok(Head::Branch(target.trim().to_string()));
        }
        Oid::from_hex(text)
            .map(Head::Detached)
            .ok_or_else(|| String::from("fatal: corrupt HEAD"))
    }

    pub fn set_head(&self, host: &mut dyn Host, head: &Head) -> Result<(), String> {
        let text = match head {
            Head::Branch(name) => format!("ref: {name}\n"),
            Head::Detached(oid) => format!("{}\n", oid.hex()),
        };
        host.write(&self.git_path("HEAD"), text.as_bytes())
    }

    fn packed_refs(&self, host: &mut dyn Host) -> Result<Vec<(String, Oid)>, String> {
        let Some(data) = host.read(&self.git_path("packed-refs"), 16 * 1024 * 1024)? else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&data);
        Ok(text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with('^'))
            .filter_map(|l| {
                let (hex, name) = l.split_once(' ')?;
                Some((name.trim().to_string(), Oid::from_hex(hex)?))
            })
            .collect())
    }

    /// The object the full ref `name` names, following symbolic refs.
    pub fn resolve_ref(&self, host: &mut dyn Host, name: &str) -> Result<Option<Oid>, String> {
        let mut name = String::from(name);
        for _ in 0..5 {
            if let Some(data) = host.read(&self.git_path(&name), 4096)? {
                let text = String::from_utf8_lossy(&data);
                let text = text.trim();
                if let Some(target) = text.strip_prefix("ref: ") {
                    name = target.trim().to_string();
                    continue;
                }
                let first = text.lines().next().unwrap_or("").trim();
                return Ok(first.split_whitespace().next().and_then(Oid::from_hex));
            }
            return Ok(self
                .packed_refs(host)?
                .into_iter()
                .find(|(n, _)| *n == name)
                .map(|(_, oid)| oid));
        }
        Err(String::from("fatal: symbolic ref loop"))
    }

    pub fn write_ref(&self, host: &mut dyn Host, name: &str, oid: &Oid) -> Result<(), String> {
        let path = self.git_path(name);
        mkdirs(host, &path[..path.rfind('/').unwrap_or(0)])?;
        host.write(&path, format!("{}\n", oid.hex()).as_bytes())
    }

    pub fn delete_ref(&self, host: &mut dyn Host, name: &str) -> Result<(), String> {
        let path = self.git_path(name);
        if host.stat(&path).is_some() && !host.remove(&path) {
            return Err(format!("error: cannot remove {path}"));
        }
        let packed = self.git_path("packed-refs");
        if let Some(data) = host.read(&packed, 16 * 1024 * 1024)? {
            let text = String::from_utf8_lossy(&data);
            let mut out = String::new();
            let mut skip_peel = false;
            let mut changed = false;
            for line in text.lines() {
                if line.starts_with('^') && skip_peel {
                    continue;
                }
                skip_peel = line.split_once(' ').is_some_and(|(_, n)| n == name);
                if skip_peel {
                    changed = true;
                    continue;
                }
                out.push_str(line);
                out.push('\n');
            }
            if changed {
                host.write(&packed, out.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Every ref under `prefix` (`refs/heads/`), by its name below the prefix.
    pub fn refs(&self, host: &mut dyn Host, prefix: &str) -> Result<BTreeMap<String, Oid>, String> {
        let mut out = BTreeMap::new();
        for (name, oid) in self.packed_refs(host)? {
            if let Some(short) = name.strip_prefix(prefix) {
                out.insert(short.to_string(), oid);
            }
        }
        let mut stack = alloc::vec![String::new()];
        while let Some(sub) = stack.pop() {
            let dir = self.git_path(&format!("{prefix}{sub}"));
            for (name, kind) in host.list(&dir).unwrap_or_default() {
                let short = if sub.is_empty() {
                    name
                } else {
                    format!("{sub}/{name}")
                };
                if kind == FileKind::Dir {
                    if stack.len() < WALK_DEPTH {
                        stack.push(short);
                    }
                } else if let Some(oid) = self.resolve_ref(host, &format!("{prefix}{short}"))? {
                    out.insert(short, oid);
                }
            }
        }
        Ok(out)
    }

    /// The commit HEAD names; `None` on an unborn branch.
    pub fn head_commit(&self, host: &mut dyn Host) -> Result<Option<Oid>, String> {
        match self.head(host)? {
            Head::Branch(name) => self.resolve_ref(host, &name),
            Head::Detached(oid) => Ok(Some(oid)),
        }
    }

    /// Point HEAD (its branch, or HEAD itself when detached) at `oid`.
    pub fn advance_head(&self, host: &mut dyn Host, oid: &Oid) -> Result<(), String> {
        match self.head(host)? {
            Head::Branch(name) => self.write_ref(host, &name, oid),
            Head::Detached(_) => self.set_head(host, &Head::Detached(*oid)),
        }
    }

    // ── revisions ──

    pub fn read_commit(
        &mut self,
        host: &mut dyn Host,
        oid: &Oid,
    ) -> Result<object::Commit, String> {
        let oid = self.peel(host, oid)?;
        let (kind, data) = self.store.read(host, &oid)?;
        if kind != Kind::Commit {
            return Err(format!("fatal: {} is not a commit", oid.hex()));
        }
        object::parse_commit(&data)
    }

    /// `oid` with annotated tags peeled.
    pub fn peel(&mut self, host: &mut dyn Host, oid: &Oid) -> Result<Oid, String> {
        let mut oid = *oid;
        for _ in 0..8 {
            let (kind, data) = self.store.read(host, &oid)?;
            if kind != Kind::Tag {
                return Ok(oid);
            }
            oid = object::tag_target(&data).ok_or_else(|| String::from("fatal: corrupt tag"))?;
        }
        Err(String::from("fatal: tag chain too long"))
    }

    /// The object a revision names: `HEAD`, a branch, a tag, a full or abbreviated
    /// name, each followed by any number of `~N`, `^` and `^N`.
    pub fn rev(&mut self, host: &mut dyn Host, spec: &str) -> Result<Oid, String> {
        let unknown = || {
            format!("fatal: ambiguous argument '{spec}': unknown revision or path not in the working tree.")
        };
        let cut = spec.find(['~', '^']).unwrap_or(spec.len());
        let (base, mut ops) = spec.split_at(cut);
        let mut oid = self.rev_base(host, base)?.ok_or_else(unknown)?;
        while let Some(op) = ops.chars().next() {
            ops = &ops[1..];
            let digits = ops.chars().take_while(char::is_ascii_digit).count();
            let n: usize = if digits == 0 {
                1
            } else {
                ops[..digits].parse().map_err(|_| unknown())?
            };
            ops = &ops[digits..];
            let commit_oid = self.peel(host, &oid)?;
            if op == '~' {
                oid = commit_oid;
                for _ in 0..n {
                    let commit = self.read_commit(host, &oid)?;
                    oid = *commit.parents.first().ok_or_else(unknown)?;
                }
            } else if n == 0 {
                oid = commit_oid;
            } else {
                let commit = self.read_commit(host, &commit_oid)?;
                oid = *commit.parents.get(n - 1).ok_or_else(unknown)?;
            }
        }
        Ok(oid)
    }

    fn rev_base(&mut self, host: &mut dyn Host, base: &str) -> Result<Option<Oid>, String> {
        if base == "HEAD" || base == "@" {
            return self.head_commit(host);
        }
        if let Some(oid) = Oid::from_hex(base) {
            return Ok(Some(oid));
        }
        if base.is_empty() || base.contains("..") {
            return Ok(None);
        }
        for candidate in [
            format!("refs/heads/{base}"),
            format!("refs/tags/{base}"),
            format!("refs/remotes/{base}"),
            format!("refs/{base}"),
            String::from(base),
        ] {
            if candidate.starts_with("refs/")
                || matches!(
                    candidate.as_str(),
                    "ORIG_HEAD" | "MERGE_HEAD" | "REBASE_HEAD" | "AUTO_MERGE" | "FETCH_HEAD"
                )
            {
                if let Some(oid) = self.resolve_ref(host, &candidate)? {
                    return Ok(Some(oid));
                }
            }
        }
        if (4..40).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.store.expand(host, &base.to_ascii_lowercase());
        }
        Ok(None)
    }

    /// The flattened tree of the commit (or tree) `oid`.
    pub fn snap(&mut self, host: &mut dyn Host, oid: &Oid) -> Result<Snap, String> {
        let oid = self.peel(host, oid)?;
        let (kind, data) = self.store.read(host, &oid)?;
        let tree = match kind {
            Kind::Tree => oid,
            Kind::Commit => object::parse_commit(&data)?.tree,
            _ => return Err(format!("fatal: {} is not a tree-ish", oid.hex())),
        };
        self.store.flatten(host, &tree)
    }

    pub fn head_snap(&mut self, host: &mut dyn Host) -> Result<Snap, String> {
        match self.head_commit(host)? {
            Some(oid) => self.snap(host, &oid),
            None => Ok(Snap::new()),
        }
    }

    // ── configuration ──

    pub fn config(&self, host: &mut dyn Host, key: &str) -> Result<Option<String>, String> {
        let local = host.read(&self.git_path("config"), 1 << 20)?;
        if let Some(value) = local.and_then(|text| config_get(&String::from_utf8_lossy(&text), key))
        {
            return Ok(Some(value));
        }
        Ok(host
            .read(GLOBAL_CONFIG, 1 << 20)?
            .and_then(|text| config_get(&String::from_utf8_lossy(&text), key)))
    }

    pub fn set_config(&self, host: &mut dyn Host, key: &str, value: &str) -> Result<(), String> {
        let path = self.git_path("config");
        let existing = host
            .read(&path, 1 << 20)?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let next = config_set(&existing, key, value)
            .ok_or_else(|| format!("error: invalid config key '{key}'"))?;
        host.write(&path, next.as_bytes())
    }

    pub fn unset_config(&self, host: &mut dyn Host, key: &str) -> Result<(), String> {
        let path = self.git_path("config");
        let Some(existing) = host.read(&path, 1 << 20)? else {
            return Ok(());
        };
        let next = config_unset(&String::from_utf8_lossy(&existing), key);
        host.write(&path, next.as_bytes())
    }

    pub fn remove_config_section(
        &self,
        host: &mut dyn Host,
        section_key: &str,
    ) -> Result<bool, String> {
        let path = self.git_path("config");
        let Some(existing) = host.read(&path, 1 << 20)? else {
            return Ok(false);
        };
        let (next, removed) =
            config_remove_section(&String::from_utf8_lossy(&existing), section_key);
        if removed {
            host.write(&path, next.as_bytes())?;
        }
        Ok(removed)
    }

    /// Configured `(name, url)` remotes from `.git/config`, sorted by name.
    pub fn remotes(&self, host: &mut dyn Host) -> Result<Vec<(String, String)>, String> {
        let Some(data) = host.read(&self.git_path("config"), 1 << 20)? else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&data);
        let mut map = BTreeMap::new();
        for (k, v) in config_list(&text) {
            if let Some(rest) = k.strip_prefix("remote.") {
                if let Some(name) = rest.strip_suffix(".url") {
                    map.insert(String::from(name), v);
                }
            }
        }
        Ok(map.into_iter().collect())
    }

    /// `Name <email> SECONDS TZ` for `who` (`AUTHOR` or `COMMITTER`).
    pub fn ident(&self, host: &mut dyn Host, who: &str) -> Result<String, String> {
        let name = match host.var(&format!("GIT_{who}_NAME")) {
            Some(name) => Some(name),
            None => self.config(host, "user.name")?,
        };
        let email = match host.var(&format!("GIT_{who}_EMAIL")) {
            Some(email) => Some(email),
            None => self.config(host, "user.email")?,
        };
        let (Some(name), Some(email)) = (name, email) else {
            return Err(String::from(
                "Author identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n  git config --global user.email \"you@example.com\"\n  git config --global user.name \"Your Name\"\n\nto set your account's default identity.\nOmit --global to set the identity only in this repository.\n\nfatal: unable to auto-detect email address",
            ));
        };
        let date = match host.var(&format!("GIT_{who}_DATE")) {
            Some(date) => {
                let date = date.trim_start_matches('@');
                let (secs, tz) = date.split_once(' ').unwrap_or((date, "+0000"));
                if secs.parse::<u64>().is_err() {
                    return Err(format!("fatal: invalid date format: {date}"));
                }
                format!("{secs} {tz}")
            }
            None => format!("{} +0000", host.now_ns() / 1_000_000_000),
        };
        Ok(format!("{name} <{email}> {date}"))
    }

    // ── the work tree ──

    /// The mode and content of the work tree file `rel`.
    pub fn work_blob(
        &self,
        host: &mut dyn Host,
        rel: &str,
        stat: &Stat,
        old_mode: Option<u32>,
    ) -> Result<(u32, Vec<u8>), String> {
        let path = self.path(rel);
        if stat.kind == FileKind::Link {
            if let Some(target) = host.read_link(&path) {
                return Ok((MODE_LINK, target.into_bytes()));
            }
        }
        let data = host
            .read(&path, object::OBJECT_MAX)?
            .ok_or_else(|| format!("error: {rel}: vanished"))?;
        // Cellos keeps no execute bit: an executable file stays executable.
        let mode = match old_mode {
            Some(object::MODE_EXEC) => object::MODE_EXEC,
            _ => MODE_FILE,
        };
        Ok((mode, data))
    }

    /// The (mode, name) the work tree holds for `entry`, `None` when the file is gone,
    /// plus the content when it had to be read. A file whose size and time match the
    /// index is taken as unchanged, as git does.
    pub fn work_state(
        &self,
        host: &mut dyn Host,
        entry: &Entry,
    ) -> Result<Option<WorkFile>, String> {
        let Some(stat) = host.stat(&self.path(&entry.path)) else {
            return Ok(None);
        };
        if stat.kind == FileKind::Dir {
            return Ok(None);
        }
        let link = stat.kind == FileKind::Link;
        if stat.mtime_ns != 0
            && index::split_ns(stat.mtime_ns) == entry.mtime
            && u64::from(entry.size) == stat.size
            && link == (entry.mode == MODE_LINK)
        {
            return Ok(Some((entry.mode, entry.oid, None, stat)));
        }
        let (mode, data) = self.work_blob(host, &entry.path, &stat, Some(entry.mode))?;
        let oid = object::hash(Kind::Blob, &data);
        Ok(Some((mode, oid, Some(data), stat)))
    }

    /// Write `data` (mode `mode`) at the work tree path `rel`, creating parents.
    pub fn checkout_file(
        &self,
        host: &mut dyn Host,
        rel: &str,
        mode: u32,
        data: &[u8],
    ) -> Result<Stat, String> {
        let path = self.path(rel);
        mkdirs(host, &self.path(parent(rel)))?;
        if let Some(stat) = host.stat(&path) {
            if stat.kind == FileKind::Dir {
                return Err(format!("error: {rel}: a directory is in the way"));
            }
            if stat.kind == FileKind::Link || mode == MODE_LINK {
                host.remove(&path);
            }
        }
        if mode == MODE_LINK {
            let target = core::str::from_utf8(data)
                .map_err(|_| format!("error: {rel}: link target is not UTF-8"))?;
            if !host.symlink(&path, target) {
                return Err(format!("error: unable to create symlink {rel}"));
            }
        } else {
            host.write(&path, data)?;
        }
        host.stat(&path)
            .ok_or_else(|| format!("error: {rel}: not written"))
    }

    /// Remove the work tree file `rel` and the directories it leaves empty.
    pub fn remove_file(&self, host: &mut dyn Host, rel: &str) {
        let path = self.path(rel);
        if host.stat(&path).is_some_and(|s| s.kind != FileKind::Dir) {
            host.remove(&path);
        }
        let mut dir = parent(rel);
        while !dir.is_empty() {
            let abs = self.path(dir);
            if !host.list(&abs).is_some_and(|l| l.is_empty()) || !host.rmdir(&abs) {
                break;
            }
            dir = parent(dir);
        }
    }

    /// Every file of the work tree under `start` that is not ignored (tracked files
    /// are returned even when a pattern matches them).
    pub fn walk(
        &self,
        host: &mut dyn Host,
        start: &str,
        tracked: &dyn Fn(&str) -> bool,
        ignore: &mut Ignore,
    ) -> Result<Vec<(String, Stat)>, String> {
        let mut out = Vec::new();
        let mut stack = alloc::vec![(String::from(start), 0usize)];
        let mut seen = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            let Some(mut entries) = host.list(&self.path(&dir)) else {
                continue;
            };
            entries.sort();
            for (name, kind) in entries.into_iter().rev() {
                seen += 1;
                if seen > WALK_MAX {
                    return Err(format!(
                        "fatal: more than {WALK_MAX} entries in the work tree"
                    ));
                }
                if name == ".git" {
                    continue;
                }
                let rel = join(&dir, &name);
                let rel = rel.trim_start_matches('/').to_string();
                let is_dir = kind == FileKind::Dir;
                if !tracked(&rel) && ignore.ignored(host, self, &rel, is_dir) {
                    continue;
                }
                if is_dir {
                    if depth < WALK_DEPTH {
                        stack.push((rel, depth + 1));
                    }
                } else if let Some(stat) = host.stat(&self.path(&rel)) {
                    out.push((rel, stat));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

/// Create `path` and its missing parents.
pub fn mkdirs(host: &mut dyn Host, path: &str) -> Result<(), String> {
    if path.is_empty() || path == "/" || host.stat(path).is_some_and(|s| s.kind == FileKind::Dir) {
        return Ok(());
    }
    mkdirs(host, &path[..path.rfind('/').unwrap_or(0)])?;
    if host.mkdir(path) || host.stat(path).is_some_and(|s| s.kind == FileKind::Dir) {
        Ok(())
    } else {
        Err(format!("fatal: cannot create directory {path}"))
    }
}

// ── ignore rules ─────────────────────────────────────────────────────────────

/// `.gitignore` matchers loaded per directory as the walk reaches them.
pub struct Ignore {
    levels: BTreeMap<String, Option<vigrep::ignore::gitignore::Gitignore>>,
    exclude: Option<vigrep::ignore::gitignore::Gitignore>,
}

fn build_ignore(text: &str) -> Option<vigrep::ignore::gitignore::Gitignore> {
    let mut builder = vigrep::ignore::gitignore::GitignoreBuilder::new(".");
    let mut any = false;
    for line in text.lines() {
        if builder.add_line(None, line).is_ok() {
            any = true;
        }
    }
    if !any {
        return None;
    }
    builder.build().ok().filter(|g| !g.is_empty())
}

impl Ignore {
    pub fn new(host: &mut dyn Host, repo: &Repo) -> Ignore {
        let exclude = host
            .read(&repo.git_path("info/exclude"), 1 << 20)
            .ok()
            .flatten()
            .and_then(|data| build_ignore(&String::from_utf8_lossy(&data)));
        Ignore {
            levels: BTreeMap::new(),
            exclude,
        }
    }

    fn level(
        &mut self,
        host: &mut dyn Host,
        repo: &Repo,
        dir: &str,
    ) -> Option<&vigrep::ignore::gitignore::Gitignore> {
        if !self.levels.contains_key(dir) {
            let file = repo.path(&join(dir, ".gitignore"));
            let matcher = host
                .read(&file, 1 << 20)
                .ok()
                .flatten()
                .and_then(|data| build_ignore(&String::from_utf8_lossy(&data)));
            self.levels.insert(dir.to_string(), matcher);
        }
        self.levels.get(dir).and_then(Option::as_ref)
    }

    fn matched(&mut self, host: &mut dyn Host, repo: &Repo, rel: &str, is_dir: bool) -> bool {
        use vigrep::ignore::Match;
        let mut dir = parent(rel);
        loop {
            let sub = if dir.is_empty() {
                rel
            } else {
                &rel[dir.len() + 1..]
            };
            if let Some(matcher) = self.level(host, repo, dir) {
                match matcher.matched(sub, is_dir) {
                    Match::Ignore(_) => return true,
                    Match::Whitelist(_) => return false,
                    Match::None => {}
                }
            }
            if dir.is_empty() {
                break;
            }
            dir = parent(dir);
        }
        self.exclude
            .as_ref()
            .is_some_and(|m| matches!(m.matched(rel, is_dir), Match::Ignore(_)))
    }

    /// Whether `rel` (or a directory above it) is ignored.
    pub fn ignored(&mut self, host: &mut dyn Host, repo: &Repo, rel: &str, is_dir: bool) -> bool {
        let mut at = 0;
        while let Some(slash) = rel[at..].find('/') {
            if self.matched(host, repo, &rel[..at + slash], true) {
                return true;
            }
            at += slash + 1;
        }
        self.matched(host, repo, rel, is_dir)
    }
}

// ── configuration files ──────────────────────────────────────────────────────

/// `section.name` or `section.sub.name` of a header and a key line.
fn config_key(section: &str, name: &str) -> String {
    let section = section.trim();
    let full = match section.split_once(char::is_whitespace) {
        Some((head, sub)) => format!(
            "{}.{}",
            head.to_ascii_lowercase(),
            sub.trim().trim_matches('"')
        ),
        None => section.to_ascii_lowercase(),
    };
    format!("{full}.{}", name.trim().to_ascii_lowercase())
}

/// Normalize a user-given key: section and name are case-insensitive.
fn norm_key(key: &str) -> Option<String> {
    let first = key.find('.')?;
    let last = key.rfind('.')?;
    let section = key[..first].to_ascii_lowercase();
    let name = key[last + 1..].to_ascii_lowercase();
    if name.is_empty() || section.is_empty() {
        return None;
    }
    Some(if first == last {
        format!("{section}.{name}")
    } else {
        format!("{section}.{}.{name}", &key[first + 1..last])
    })
}

pub fn config_list(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') || line.is_empty() {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|l| l.split(']').next()) {
            section = inner.to_string();
            continue;
        }
        let (name, value) = line.split_once('=').unwrap_or((line, "true"));
        let value = value
            .split(" #")
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        out.push((config_key(&section, name), value.to_string()));
    }
    out
}

pub fn config_get(text: &str, key: &str) -> Option<String> {
    let key = norm_key(key)?;
    config_list(text)
        .into_iter()
        .rev()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// `text` with `key` set to `value` (replacing the last setting, else appended to its
/// section, else in a new section).
pub fn config_set(text: &str, key: &str, value: &str) -> Option<String> {
    let key = norm_key(key)?;
    let (section_key, name) = key.rsplit_once('.')?;
    let quoted = if value.contains(['#', ';']) || value.starts_with(' ') || value.ends_with(' ') {
        format!("\"{value}\"")
    } else {
        String::from(value)
    };
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut section = String::new();
    let mut last_set = None;
    let mut section_end = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|l| l.split(']').next()) {
            section = inner.to_string();
            continue;
        }
        if config_key(&section, "x").trim_end_matches(".x") == section_key {
            section_end = Some(i);
            let (k, _) = trimmed.split_once('=').unwrap_or((trimmed, ""));
            if !trimmed.is_empty() && config_key(&section, k) == key {
                last_set = Some(i);
            }
        }
    }
    let line = format!("\t{name} = {quoted}");
    if let Some(i) = last_set {
        lines[i] = line;
    } else if let Some(i) = section_end {
        lines.insert(i + 1, line);
    } else {
        let header = match section_key.split_once('.') {
            Some((head, sub)) => format!("[{head} \"{sub}\"]"),
            None => format!("[{section_key}]"),
        };
        lines.push(header);
        lines.push(line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Some(out)
}

/// Remove every setting matching `key` from a git config file text.
pub fn config_unset(text: &str, key: &str) -> String {
    let Some(key) = norm_key(key) else {
        return String::from(text);
    };
    let mut section = String::new();
    let mut kept = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|l| l.split(']').next()) {
            section = inner.to_string();
            kept.push(line);
            continue;
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with(';') {
            let (k, _) = trimmed.split_once('=').unwrap_or((trimmed, ""));
            if config_key(&section, k) == key {
                continue;
            }
        }
        kept.push(line);
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Remove `[section "sub"]` (where `section_key` is `"section.sub"`) and all its entries.
pub fn config_remove_section(text: &str, section_key: &str) -> (String, bool) {
    let target = match section_key.split_once('.') {
        Some((head, sub)) => format!("{}.{}", head.to_ascii_lowercase(), sub),
        None => section_key.to_ascii_lowercase(),
    };
    let mut skipping = false;
    let mut removed = false;
    let mut kept = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|l| l.split(']').next()) {
            let sec = config_key(inner, "x");
            let sec = sec.trim_end_matches(".x");
            if sec == target {
                skipping = true;
                removed = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            kept.push(line);
        }
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    (out, removed)
}
