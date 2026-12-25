//! Host tests: the commands run over a real directory, next to the host's `git`, which
//! reads what Cellos writes (`git fsck`) and writes what Cellos reads.

extern crate std;

use super::*;
use alloc::string::ToString;
use alloc::vec;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::PathBuf;
use std::process::Command;

struct StdHost {
    out: Vec<u8>,
    err: Vec<String>,
    vars: BTreeMap<String, String>,
    clock: u64,
}

impl Host for StdHost {
    fn stat(&mut self, path: &str) -> Option<Stat> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let kind = if meta.file_type().is_symlink() {
            FileKind::Link
        } else if meta.is_dir() {
            FileKind::Dir
        } else {
            FileKind::File
        };
        let mtime_ns = meta.mtime() as u64 * 1_000_000_000 + meta.mtime_nsec() as u64;
        Some(Stat {
            size: meta.len(),
            kind,
            mtime_ns,
        })
    }
    fn read(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(path) {
            Ok(data) if data.len() > max => Err(format!("fatal: {path}: too large")),
            Ok(data) => Ok(Some(data)),
            Err(_) => Ok(None),
        }
    }
    fn read_at(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let start = (offset as usize).min(data.len());
        let end = (start + len).min(data.len());
        Ok(data[start..end].to_vec())
    }
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        std::fs::write(path, data).map_err(|e| format!("fatal: {path}: {e}"))
    }
    fn mkdir(&mut self, path: &str) -> bool {
        std::fs::create_dir(path).is_ok()
    }
    fn remove(&mut self, path: &str) -> bool {
        std::fs::remove_file(path).is_ok()
    }
    fn rmdir(&mut self, path: &str) -> bool {
        std::fs::remove_dir(path).is_ok()
    }
    fn list(&mut self, path: &str) -> Option<Vec<(String, FileKind)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            let ft = entry.file_type().ok()?;
            let kind = if ft.is_symlink() {
                FileKind::Link
            } else if ft.is_dir() {
                FileKind::Dir
            } else {
                FileKind::File
            };
            out.push((entry.file_name().to_string_lossy().into_owned(), kind));
        }
        Some(out)
    }
    fn read_link(&mut self, path: &str) -> Option<String> {
        std::fs::read_link(path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }
    fn symlink(&mut self, path: &str, target: &str) -> bool {
        symlink(target, path).is_ok()
    }
    fn rename(&mut self, old: &str, new: &str) -> bool {
        std::fs::rename(old, new).is_ok()
    }
    fn now_ns(&mut self) -> u64 {
        self.clock += 1_000_000_000;
        self.clock
    }
    fn var(&mut self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }
    fn out(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
    fn err(&mut self, line: &str) {
        self.err.push(line.to_string());
    }
}

struct T {
    dir: PathBuf,
    host: StdHost,
}

static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl T {
    fn at(dir: PathBuf) -> T {
        let mut vars = BTreeMap::new();
        for (k, v) in [
            ("GIT_AUTHOR_NAME", "Cell Dev"),
            ("GIT_AUTHOR_EMAIL", "dev@cellos"),
            ("GIT_COMMITTER_NAME", "Cell Dev"),
            ("GIT_COMMITTER_EMAIL", "dev@cellos"),
        ] {
            vars.insert(k.to_string(), v.to_string());
        }
        T {
            dir,
            host: StdHost {
                out: Vec::new(),
                err: Vec::new(),
                vars,
                clock: 1_700_000_000_000_000_000,
            },
        }
    }
    fn new() -> T {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("cellbox-git-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self::at(dir)
    }
    fn root(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }
    /// Run Cellos git in `sub` (relative to the test directory); returns (status, stdout).
    fn git_in(&mut self, sub: &str, args: &[&str]) -> (i32, String) {
        self.host.out.clear();
        self.host.err.clear();
        let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let cwd = join(&self.root(), sub);
        let code = run(&mut self.host, &cwd, &argv);
        (code, String::from_utf8_lossy(&self.host.out).into_owned())
    }
    fn git(&mut self, args: &[&str]) -> (i32, String) {
        self.git_in("", args)
    }
    fn ok(&mut self, args: &[&str]) -> String {
        let (code, out) = self.git(args);
        assert_eq!(code, 0, "git {args:?}: {out}\n{:?}", self.host.err);
        out
    }
    fn write(&self, rel: &str, text: &str) {
        let path = self.dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(rel)).ok()
    }
    /// The host's git in the test directory; `None` when it is not installed.
    fn host_git(&self, args: &[&str]) -> Option<(bool, String)> {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.dir)
            .env("GIT_AUTHOR_NAME", "Host Dev")
            .env("GIT_AUTHOR_EMAIL", "host@example.com")
            .env("GIT_COMMITTER_NAME", "Host Dev")
            .env("GIT_COMMITTER_EMAIL", "host@example.com")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .ok()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Some((out.status.success(), text))
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn has_host_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn sha1_and_blob_names_match_git() {
    assert_eq!(
        object::hash(Kind::Blob, b"hello\n").hex(),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert_eq!(
        object::hash(Kind::Blob, b"").hex(),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    let long = vec![b'a'; 1_000_000];
    assert_eq!(
        Oid(object::sha1(&long)).hex(),
        "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
    );
}

#[test]
fn init_add_commit_log_status() {
    let mut t = T::new();
    let out = t.ok(&["init", "-b", "main"]);
    assert!(
        out.starts_with("Initialized empty Git repository in "),
        "{out}"
    );
    let (code, _) = t.git(&["log"]);
    assert_eq!(code, 128);
    t.write("a.txt", "one\n");
    t.write("src/lib.rs", "fn x() {}\n");
    let st = t.ok(&["status", "-s"]);
    assert_eq!(st, "?? a.txt\n?? src/\n");
    t.ok(&["add", "."]);
    assert_eq!(t.ok(&["status", "--short"]), "A  a.txt\nA  src/lib.rs\n");
    let out = t.ok(&["commit", "-m", "first"]);
    assert!(out.starts_with("[main (root-commit) "), "{out}");
    assert!(out.contains(" 2 files changed, 2 insertions(+)"), "{out}");
    assert!(out.contains(" create mode 100644 a.txt"), "{out}");
    assert!(t
        .ok(&["status"])
        .contains("nothing to commit, working tree clean"));
    t.write("a.txt", "one\ntwo\n");
    assert_eq!(t.ok(&["status", "-s"]), " M a.txt\n");
    let d = t.ok(&["diff"]);
    assert!(d.contains("diff --git a/a.txt b/a.txt\n"), "{d}");
    assert!(d.contains("@@ -1 +1,2 @@\n one\n+two\n"), "{d}");
    assert!(t.ok(&["diff", "--cached"]).is_empty());
    let out = t.ok(&["commit", "-am", "second"]);
    assert!(out.contains("1 file changed, 1 insertion(+)"), "{out}");
    let log = t.ok(&["log", "--oneline"]);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0].ends_with(" second") && lines[1].ends_with(" first"),
        "{log}"
    );
    assert_eq!(t.ok(&["log", "-n", "1", "--oneline"]).lines().count(), 1);
    let show = t.ok(&["show", "HEAD~1", "--stat"]);
    assert!(show.contains("Author: Cell Dev <dev@cellos>"), "{show}");
    assert!(show.contains(" a.txt      | 1 +"), "{show}");
    assert_eq!(t.ok(&["show", "HEAD~1:a.txt"]), "one\n");
    // A subdirectory sees paths relative to it.
    t.write("src/lib.rs", "fn y() {}\n");
    assert_eq!(t.git_in("src", &["status", "-s"]).1, " M lib.rs\n");
    assert_eq!(t.git_in("src", &["diff", "--name-only"]).1, "src/lib.rs\n");
}

#[test]
fn gitignore_rm_mv_restore_and_reset() {
    let mut t = T::new();
    t.ok(&["init", "-q"]);
    t.write(".gitignore", "*.o\nbuild/\n");
    t.write("main.c", "int main;\n");
    t.write("main.o", "obj");
    t.write("build/out", "x");
    t.ok(&["add", "."]);
    assert_eq!(t.ok(&["ls-files"]), ".gitignore\nmain.c\n");
    let (code, _) = t.git(&["add", "main.o"]);
    assert_eq!(code, 1);
    assert!(t.host.err[0].contains("ignored"), "{:?}", t.host.err);
    t.ok(&["commit", "-qm", "base"]);
    t.ok(&["mv", "main.c", "app.c"]);
    assert_eq!(t.ok(&["status", "-s"]), "A  app.c\nD  main.c\n");
    assert!(t.read("app.c").is_some() && t.read("main.c").is_none());
    t.ok(&["restore", "--staged", "app.c"]);
    assert_eq!(t.ok(&["status", "-s"]), "D  main.c\n?? app.c\n");
    t.ok(&["reset", "--hard", "-q"]);
    assert_eq!(t.read("main.c").as_deref(), Some("int main;\n"));
    assert_eq!(t.ok(&["status", "-s"]), "?? app.c\n");
    std::fs::remove_file(t.dir.join("app.c")).unwrap();
    t.write("main.c", "changed\n");
    t.ok(&["restore", "main.c"]);
    assert_eq!(t.read("main.c").as_deref(), Some("int main;\n"));
    t.ok(&["rm", "-q", "main.c"]);
    assert!(t.read("main.c").is_none());
    assert_eq!(t.ok(&["status", "-s"]), "D  main.c\n");
    t.ok(&["reset", "-q"]);
    assert_eq!(t.ok(&["status", "-s"]), " D main.c\n");
}

#[test]
fn branches_switch_tags_and_stash() {
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("f", "base\n");
    t.ok(&["add", "f"]);
    t.ok(&["commit", "-qm", "base"]);
    t.ok(&["switch", "-c", "topic"]);
    assert_eq!(
        t.host.err,
        vec![String::from("Switched to a new branch 'topic'")]
    );
    t.write("f", "topic\n");
    t.write("g", "new\n");
    t.ok(&["add", "-A"]);
    t.ok(&["commit", "-qm", "topic work"]);
    assert_eq!(t.ok(&["branch"]), "  main\n* topic\n");
    t.ok(&["checkout", "main"]);
    assert_eq!(t.read("f").as_deref(), Some("base\n"));
    assert!(t.read("g").is_none());
    // A local change the switch would overwrite stops it.
    t.write("f", "local\n");
    let (code, _) = t.git(&["switch", "topic"]);
    assert_eq!(code, 1);
    assert!(
        t.host.err[0].contains("would be overwritten by checkout"),
        "{:?}",
        t.host.err
    );
    let out = t.ok(&["stash"]);
    assert!(
        out.starts_with("Saved working directory and index state WIP on main:"),
        "{out}"
    );
    assert_eq!(t.read("f").as_deref(), Some("base\n"));
    assert!(t
        .ok(&["stash", "list"])
        .starts_with("stash@{0}: WIP on main:"));
    t.ok(&["switch", "topic"]);
    t.ok(&["switch", "main"]);
    t.ok(&["stash", "pop"]);
    assert_eq!(t.read("f").as_deref(), Some("local\n"));
    assert_eq!(t.ok(&["stash", "list"]), "");
    t.ok(&["tag", "v1"]);
    t.ok(&["tag", "-a", "v2", "-m", "release", "topic"]);
    assert_eq!(t.ok(&["tag"]), "v1\nv2\n");
    assert_eq!(t.ok(&["rev-parse", "v2"]).len(), 41);
    assert_eq!(t.ok(&["log", "--oneline", "v2"]).lines().count(), 2);
    assert_eq!(
        t.ok(&["log", "--oneline", "main..topic"]).lines().count(),
        1
    );
    let (code, _) = t.git(&["branch", "-d", "topic"]);
    assert_eq!(code, 1);
    t.ok(&["branch", "-D", "topic"]);
    assert_eq!(t.ok(&["branch"]), "* main\n");
    t.ok(&["checkout", "--detach", "v1"]);
    assert!(t.ok(&["status"]).starts_with("HEAD detached at "));
}

#[test]
fn identity_and_messages_are_required() {
    let mut t = T::new();
    t.ok(&["init", "-q"]);
    t.write("f", "x\n");
    t.ok(&["add", "f"]);
    let (code, _) = t.git(&["commit"]);
    assert_eq!(code, 1);
    assert!(
        t.host.err[0].contains("no commit message"),
        "{:?}",
        t.host.err
    );
    t.host.vars.clear();
    let (code, _) = t.git(&["commit", "-m", "x"]);
    assert_eq!(code, 128);
    assert!(t
        .host
        .err
        .iter()
        .any(|l| l.contains("Please tell me who you are")));
    t.ok(&["config", "user.name", "Local Name"]);
    t.ok(&["config", "user.email", "local@cellos"]);
    assert_eq!(t.ok(&["config", "user.name"]), "Local Name\n");
    t.ok(&["commit", "-qm", "x"]);
    assert!(t.ok(&["log"]).contains("Author: Local Name <local@cellos>"));
    let (code, _) = t.git(&["push"]);
    assert_eq!(code, 128);
    assert!(
        t.host.err[0].contains("No configured push destination"),
        "{:?}",
        t.host.err
    );
    let (code, _) = t.git(&["submodule"]);
    assert_eq!(code, 128);
    assert!(t.host.err[0].contains("not supported"), "{:?}", t.host.err);
}

#[test]
fn the_host_git_accepts_a_cellos_repository() {
    if !has_host_git() {
        return;
    }
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("README.md", "# demo\n");
    t.write("src/a/b.rs", "pub fn b() {}\n");
    t.write("empty", "");
    symlink("README.md", t.dir.join("link")).unwrap();
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "cellos commit\n\nwith a body"]);
    t.write("README.md", "# demo\nmore\n");
    t.ok(&["commit", "-qam", "second"]);
    t.ok(&["tag", "-a", "v1", "-m", "tagged"]);
    let (ok, text) = t.host_git(&["fsck", "--strict"]).unwrap();
    assert!(ok, "{text}");
    let (ok, text) = t.host_git(&["status", "--porcelain"]).unwrap();
    assert!(ok && text.is_empty(), "{text}");
    let (_, log) = t.host_git(&["log", "--format=%s|%an", "main"]).unwrap();
    assert_eq!(log, "second|Cell Dev\ncellos commit|Cell Dev\n");
    let (_, files) = t.host_git(&["ls-files", "-s"]).unwrap();
    assert!(
        files.contains("120000 ") && files.contains("src/a/b.rs"),
        "{files}"
    );
    let (_, head) = t.host_git(&["rev-parse", "HEAD"]).unwrap();
    assert_eq!(head, t.ok(&["rev-parse", "HEAD"]));
    let (_, tag) = t.host_git(&["cat-file", "-p", "v1"]).unwrap();
    assert!(
        tag.contains("tag v1\ntagger Cell Dev <dev@cellos>"),
        "{tag}"
    );
}

#[test]
fn cellos_reads_a_host_repository_with_packs() {
    if !has_host_git() {
        return;
    }
    let mut t = T::new();
    t.host_git(&["init", "-q", "-b", "main"]).unwrap();
    let mut body = String::new();
    for i in 0..200 {
        body.push_str(&format!("line {i} of a file that packs well\n"));
    }
    t.write("big.txt", &body);
    t.write("dir/x", "x\n");
    t.host_git(&["add", "."]).unwrap();
    t.host_git(&["commit", "-qm", "host one"]).unwrap();
    t.write("big.txt", &body.replace("line 100 ", "LINE 100 "));
    t.host_git(&["commit", "-qam", "host two"]).unwrap();
    t.host_git(&["tag", "-a", "v1", "-m", "host tag"]).unwrap();
    // Deltas, packed objects and packed refs.
    let (ok, text) = t.host_git(&["gc", "-q", "--aggressive"]).unwrap();
    assert!(ok, "{text}");
    assert!(
        std::fs::read_dir(t.dir.join(".git/objects/pack"))
            .unwrap()
            .count()
            >= 2
    );
    let log = t.ok(&["log", "--oneline"]);
    assert!(
        log.contains(" host two\n") && log.contains(" host one\n"),
        "{log}"
    );
    assert_eq!(t.ok(&["status", "-s"]), "");
    let show = t.ok(&["show", "v1"]);
    assert!(
        show.contains("-line 100 of") && show.contains("+LINE 100 of"),
        "{show}"
    );
    assert_eq!(t.ok(&["show", "HEAD~1:big.txt"]), body);
    // Cellos commits on top; the host still verifies the mixed store.
    t.write("dir/x", "y\n");
    t.ok(&["commit", "-qam", "cellos on top"]);
    let (ok, text) = t.host_git(&["fsck", "--strict"]).unwrap();
    assert!(ok, "{text}");
    let (_, log) = t.host_git(&["log", "--format=%s"]).unwrap();
    assert_eq!(log, "cellos on top\nhost two\nhost one\n");
    let (_, st) = t.host_git(&["status", "--porcelain"]).unwrap();
    assert_eq!(st, "");
}

#[test]
fn porcelain_output_matches_the_host_git() {
    if !has_host_git() {
        return;
    }
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("a.txt", "one\ntwo\nthree\n");
    t.write("dir/b.txt", "bee\n");
    t.write("gone", "x\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "base"]);
    t.write("a.txt", "one\n2\nthree\nfour");
    std::fs::remove_file(t.dir.join("gone")).unwrap();
    t.write("dir/new.txt", "n\n");
    t.write("staged.txt", "s\n");
    t.ok(&["add", "staged.txt"]);
    t.write("top/deep/u.txt", "u\n");
    for args in [
        &["status"][..],
        &["status", "-s"],
        &["status", "--porcelain", "-b"],
        &["diff"],
        &["diff", "--cached"],
        &["diff", "--stat"],
        &["diff", "HEAD", "--name-status"],
        &["log"],
        &["show", "--stat", "HEAD"],
        &["ls-files", "-s"],
    ] {
        let ours = t.git(args).1;
        let (_, theirs) = t.host_git(args).unwrap();
        assert_eq!(ours, theirs, "git {args:?}");
    }
    let ours = t.git_in("dir", &["status", "-s"]).1;
    let (_, theirs) = {
        let out = Command::new("git")
            .args(["status", "-s"])
            .current_dir(t.dir.join("dir"))
            .output()
            .unwrap();
        (true, String::from_utf8_lossy(&out.stdout).into_owned())
    };
    assert_eq!(ours, theirs, "status -s in a subdirectory");
}

#[test]
fn merge_fast_forward_no_ff_ff_only_squash_and_clean_3way() {
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("doc.txt", "line1\nline2\nline3\nline4\nline5\n");
    t.write("keep.txt", "same\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "base"]);

    // Fast-forward merge.
    t.ok(&["switch", "-c", "ff"]);
    t.write("ff.txt", "fast\n");
    t.ok(&["add", "ff.txt"]);
    t.ok(&["commit", "-qm", "ff commit"]);
    let ff_tip = t.ok(&["rev-parse", "HEAD"]);
    t.ok(&["switch", "main"]);
    let out = t.ok(&["merge", "ff"]);
    assert!(out.contains("Fast-forward"), "{out}");
    assert_eq!(t.ok(&["rev-parse", "HEAD"]), ff_tip);
    assert_eq!(t.ok(&["merge", "ff"]), "Already up to date.\n");

    // --no-ff creates a 2-parent merge commit even when fast-forward is possible.
    t.ok(&["switch", "-c", "noff"]);
    t.write("noff.txt", "n\n");
    t.ok(&["add", "noff.txt"]);
    t.ok(&["commit", "-qm", "noff commit"]);
    t.ok(&["switch", "main"]);
    let out = t.ok(&["merge", "--no-ff", "noff"]);
    assert!(out.contains("Merge made by"), "{out}");
    let cat = t.ok(&["cat-file", "-p", "HEAD"]);
    assert_eq!(
        cat.lines().filter(|l| l.starts_with("parent ")).count(),
        2,
        "{cat}"
    );
    assert!(cat.contains("Merge branch 'noff'"), "{cat}");

    // Diverged branches: --ff-only refuses, normal 3-way merges both non-overlapping edits cleanly.
    t.ok(&["switch", "-c", "feat"]);
    t.write("doc.txt", "LINE1\nline2\nline3\nline4\nline5\n");
    t.write("only_feat.txt", "f\n");
    t.write("same_edit.txt", "identical\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "feat edits top"]);

    t.ok(&["switch", "main"]);
    t.write("doc.txt", "line1\nline2\nline3\nline4\nLINE5\n");
    t.write("only_main.txt", "m\n");
    t.write("same_edit.txt", "identical\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "main edits bottom"]);

    let (code, _) = t.git(&["merge", "--ff-only", "feat"]);
    assert_eq!(code, 128);

    // Dirty worktree on a touched path refuses without changing anything.
    t.write("only_feat.txt", "untracked collision\n");
    let (code, _) = t.git(&["merge", "feat"]);
    assert_eq!(code, 1);
    assert_eq!(
        t.read("only_feat.txt").as_deref(),
        Some("untracked collision\n")
    );
    std::fs::remove_file(t.dir.join("only_feat.txt")).unwrap();

    // --squash stages the 3-way merge without committing or writing MERGE_HEAD.
    let out = t.ok(&["merge", "--squash", "feat"]);
    assert!(out.contains("Squash commit"), "{out}");
    assert!(!t.dir.join(".git/MERGE_HEAD").exists());
    assert_eq!(
        t.read("doc.txt").as_deref(),
        Some("LINE1\nline2\nline3\nline4\nLINE5\n")
    );
    t.ok(&["reset", "--hard", "HEAD"]);

    // Full clean 3-way merge commit.
    let out = t.ok(&["merge", "feat"]);
    assert!(out.contains("Merge made by"), "{out}");
    assert_eq!(
        t.read("doc.txt").as_deref(),
        Some("LINE1\nline2\nline3\nline4\nLINE5\n")
    );
    assert_eq!(t.read("only_feat.txt").as_deref(), Some("f\n"));
    assert_eq!(t.read("only_main.txt").as_deref(), Some("m\n"));
    assert_eq!(t.read("same_edit.txt").as_deref(), Some("identical\n"));
    assert_eq!(t.ok(&["status", "-s"]), "");

    if has_host_git() {
        let (ok, text) = t.host_git(&["fsck", "--strict"]).unwrap();
        assert!(ok, "{text}");
        let (_, st) = t.host_git(&["status", "--porcelain"]).unwrap();
        assert_eq!(st, "");
    }
}

#[test]
fn merge_conflicts_stages_ours_theirs_continue_and_abort() {
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("both.txt", "a\nbase\nz\n");
    t.write("del_theirs.txt", "orig\n");
    t.write("del_ours.txt", "orig\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "base"]);

    t.ok(&["switch", "-c", "side"]);
    t.write("both.txt", "a\ntheirs\nz\n");
    t.write("added.txt", "side add\n");
    t.ok(&["rm", "-q", "del_theirs.txt"]);
    t.write("del_ours.txt", "side modified\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "side changes"]);

    t.ok(&["switch", "main"]);
    t.write("both.txt", "a\nours\nz\n");
    t.write("added.txt", "main add\n");
    t.write("del_theirs.txt", "main modified\n");
    t.ok(&["rm", "-q", "del_ours.txt"]);
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "main changes"]);
    let main_tip = t.ok(&["rev-parse", "HEAD"]);

    // Merge stops with exit 1 and writes conflict markers + DIRC stages 1..=3.
    let (code, out) = t.git(&["merge", "side"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("CONFLICT (content): Merge conflict in both.txt"),
        "{out}"
    );
    assert!(
        out.contains("CONFLICT (add/add): Merge conflict in added.txt"),
        "{out}"
    );
    assert!(
        out.contains("CONFLICT (modify/delete): del_theirs.txt"),
        "{out}"
    );
    assert!(
        out.contains("CONFLICT (modify/delete): del_ours.txt"),
        "{out}"
    );

    let conflicted = t.read("both.txt").unwrap();
    assert_eq!(
        conflicted,
        "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\nz\n"
    );
    assert!(t.dir.join(".git/MERGE_HEAD").exists());
    assert!(t.dir.join(".git/MERGE_MSG").exists());

    // Host git sees the exact same unmerged index stages and porcelain status!
    if has_host_git() {
        let ours_porcelain = t.ok(&["status", "--porcelain"]);
        let (_, host_porcelain) = t.host_git(&["status", "--porcelain"]).unwrap();
        assert_eq!(ours_porcelain, host_porcelain);

        let ours_stages = t.ok(&["ls-files", "-s"]);
        let (_, host_stages) = t.host_git(&["ls-files", "-s"]).unwrap();
        assert_eq!(ours_stages, host_stages);
    }

    // Committing while unmerged fails with exit 128.
    assert_eq!(t.git(&["commit", "-m", "nope"]).0, 128);

    // Abort cleanly restores HEAD worktree + index and removes MERGE_HEAD.
    t.ok(&["merge", "--abort"]);
    assert!(!t.dir.join(".git/MERGE_HEAD").exists());
    assert_eq!(t.ok(&["rev-parse", "HEAD"]), main_tip);
    assert_eq!(t.read("both.txt").as_deref(), Some("a\nours\nz\n"));
    assert_eq!(t.ok(&["status", "-s"]), "");

    // Re-run merge, resolve using --ours / --theirs / rm / add, and finish with --continue.
    assert_eq!(t.git(&["merge", "side"]).0, 1);
    t.ok(&["checkout", "--ours", "both.txt"]);
    assert_eq!(t.read("both.txt").as_deref(), Some("a\nours\nz\n"));
    t.ok(&["restore", "--theirs", "added.txt"]);
    assert_eq!(t.read("added.txt").as_deref(), Some("side add\n"));
    t.ok(&["add", "both.txt", "added.txt", "del_theirs.txt"]);
    t.ok(&["rm", "-q", "del_ours.txt"]);
    assert!(t.ok(&["status"]).contains("All conflicts fixed"));
    t.ok(&["merge", "--continue"]);
    assert!(!t.dir.join(".git/MERGE_HEAD").exists());
    assert_eq!(t.ok(&["status", "-s"]), "");

    let cat = t.ok(&["cat-file", "-p", "HEAD"]);
    assert_eq!(
        cat.lines().filter(|l| l.starts_with("parent ")).count(),
        2,
        "{cat}"
    );
    assert!(cat.contains("Merge branch 'side'"), "{cat}");

    if has_host_git() {
        let (ok, text) = t.host_git(&["fsck", "--strict"]).unwrap();
        assert!(ok, "{text}");
        let (_, st) = t.host_git(&["status", "--porcelain"]).unwrap();
        assert_eq!(st, "");
    }
}

#[test]
fn rebase_linear_onto_continue_skip_abort_and_host_interop() {
    let mut t = T::new();
    t.ok(&["init", "-q", "-b", "main"]);
    t.write("base.txt", "1\n2\n3\n4\n5\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "root"]);

    t.ok(&["switch", "-c", "topic"]);
    t.host.vars.insert(
        String::from("GIT_AUTHOR_NAME"),
        String::from("Original Author"),
    );
    t.write("topic1.txt", "t1\n");
    t.ok(&["add", "topic1.txt"]);
    t.ok(&["commit", "-qm", "topic one"]);
    t.write("base.txt", "ONE\n2\n3\n4\n5\n");
    t.ok(&["add", "base.txt"]);
    t.ok(&["commit", "-qm", "topic two"]);
    t.host
        .vars
        .insert(String::from("GIT_AUTHOR_NAME"), String::from("Test User"));

    t.ok(&["switch", "main"]);
    t.write("main1.txt", "m1\n");
    t.write("base.txt", "1\n2\n3\n4\nFIVE\n");
    t.ok(&["add", "."]);
    t.ok(&["commit", "-qm", "main advances"]);
    let main_oid = t.ok(&["rev-parse", "HEAD"]);

    // Interactive rebase is explicitly refused.
    t.ok(&["switch", "topic"]);
    assert_eq!(t.git(&["rebase", "-i", "main"]).0, 128);

    // Clean linear rebase replays both commits on top of main preserving original author.
    let out = t.ok(&["rebase", "main"]);
    assert!(
        out.contains("Successfully rebased and updated refs/heads/topic"),
        "{out}"
    );
    assert_eq!(t.read("base.txt").as_deref(), Some("ONE\n2\n3\n4\nFIVE\n"));
    assert_eq!(t.read("main1.txt").as_deref(), Some("m1\n"));
    assert_eq!(t.read("topic1.txt").as_deref(), Some("t1\n"));
    assert_eq!(t.ok(&["rev-parse", "HEAD~2"]), main_oid);
    assert!(t.ok(&["show", "HEAD"]).contains("Original Author"));
    assert_eq!(
        t.ok(&["rebase", "main"]),
        "Current branch topic is up to date.\n"
    );

    // --onto moves a sub-branch onto a different base.
    t.ok(&["switch", "-c", "sub"]);
    t.write("sub.txt", "s\n");
    t.ok(&["add", "sub.txt"]);
    t.ok(&["commit", "-qm", "sub commit"]);
    t.ok(&["rebase", "--onto", "main", "topic", "sub"]);
    assert_eq!(t.ok(&["rev-parse", "HEAD~1"]), main_oid);
    assert!(!t.dir.join("topic1.txt").exists());
    assert_eq!(t.read("sub.txt").as_deref(), Some("s\n"));

    // Conflicted rebase: abort restores original tip; continue and skip both work.
    t.ok(&["switch", "main"]);
    t.write("c.txt", "main line\n");
    t.ok(&["add", "c.txt"]);
    t.ok(&["commit", "-qm", "main adds c"]);

    t.ok(&["switch", "-c", "conflict-br", "HEAD~1"]);
    t.write("c.txt", "first conflict\n");
    t.ok(&["add", "c.txt"]);
    t.ok(&["commit", "-qm", "first c"]);
    t.write("after.txt", "after\n");
    t.ok(&["add", "after.txt"]);
    t.ok(&["commit", "-qm", "second commit"]);
    let orig_conflict_tip = t.ok(&["rev-parse", "HEAD"]);

    // 1) Start rebase -> conflict on first commit -> inspect with host git -> abort.
    assert_eq!(t.git(&["rebase", "main"]).0, 1);
    assert!(t.dir.join(".git/rebase-merge/stopped-sha").exists());
    if has_host_git() {
        let (_, host_st) = t.host_git(&["status", "--porcelain"]).unwrap();
        assert_eq!(t.ok(&["status", "--porcelain"]), host_st);
    }
    t.ok(&["rebase", "--abort"]);
    assert!(!t.dir.join(".git/rebase-merge").exists());
    assert_eq!(t.ok(&["rev-parse", "HEAD"]), orig_conflict_tip);
    assert_eq!(t.ok(&["status", "-s"]), "");

    // 2) Start rebase -> conflict -> resolve + add + continue -> replays second commit cleanly.
    assert_eq!(t.git(&["rebase", "main"]).0, 1);
    assert_eq!(t.git(&["rebase", "--continue"]).0, 1); // still unmerged
    t.write("c.txt", "resolved line\n");
    t.ok(&["add", "c.txt"]);
    let out = t.ok(&["rebase", "--continue"]);
    assert!(out.contains("Successfully rebased"), "{out}");
    assert_eq!(t.read("c.txt").as_deref(), Some("resolved line\n"));
    assert_eq!(t.read("after.txt").as_deref(), Some("after\n"));
    assert!(!t.dir.join(".git/rebase-merge").exists());

    // 3) Start rebase -> conflict -> --skip drops conflicted commit and replays next commit.
    t.ok(&["switch", "-c", "skip-br", orig_conflict_tip.trim()]);
    assert_eq!(t.git(&["rebase", "main"]).0, 1);
    let out = t.ok(&["rebase", "--skip"]);
    assert!(out.contains("Successfully rebased"), "{out}");
    assert_eq!(t.read("c.txt").as_deref(), Some("main line\n"));
    assert_eq!(t.read("after.txt").as_deref(), Some("after\n"));

    if has_host_git() {
        let (ok, text) = t.host_git(&["fsck", "--strict"]).unwrap();
        assert!(ok, "{text}");
        let (_, st) = t.host_git(&["status", "--porcelain"]).unwrap();
        assert_eq!(st, "");
    }
}

#[test]
fn pack_roundtrip_thin_fix_and_host_verify_pack() {
    if !has_host_git() {
        return;
    }
    let mut src = T::new();
    src.ok(&["init", "-q", "-b", "main"]);
    let mut base_body = String::new();
    for i in 0..80 {
        base_body.push_str(&format!(
            "line {i}: repeated payload for delta compression\n"
        ));
    }
    src.write("big.txt", &base_body);
    src.ok(&["add", "big.txt"]);
    src.ok(&["commit", "-qm", "base"]);
    let c1 = src.ok(&["rev-parse", "HEAD"]).trim().to_string();

    let mod_body = base_body.replace("line 40:", "LINE 40 EDITED:");
    src.write("big.txt", &mod_body);
    src.ok(&["commit", "-qam", "edit"]);
    let c2 = src.ok(&["rev-parse", "HEAD"]).trim().to_string();

    // Ask host git to create a real thin pack (c2 delta'd against c1, with c1 omitted).
    let mut po = Command::new("git")
        .args([
            "-C",
            &src.dir.to_string_lossy(),
            "pack-objects",
            "--revs",
            "--thin",
            "--stdout",
            "-q",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let stdin = po.stdin.as_mut().unwrap();
        stdin
            .write_all(format!("{c2}\n^{c1}\n").as_bytes())
            .unwrap();
    }
    let thin_out = po.wait_with_output().unwrap();
    assert!(thin_out.status.success());
    let thin_pack = thin_out.stdout;

    // Seed destination repo with c1 only, then ingest the thin pack and verify with host git.
    let mut dst = T::new();
    dst.ok(&["init", "-q", "-b", "main"]);
    let mut src_repo = Repo::discover(&mut dst.host, &src.dir.to_string_lossy()).unwrap();
    let c1_oid = super::object::Oid::from_hex(&c1).unwrap();
    let c1_objs = src_repo
        .store
        .reachable_missing(&mut dst.host, &[c1_oid], &[])
        .unwrap();
    let c1_pack = super::pack::build_pack(&mut src_repo.store, &mut dst.host, &c1_objs).unwrap();

    let mut dst_repo = Repo::discover(&mut dst.host, &dst.dir.to_string_lossy()).unwrap();
    assert!(super::pack::ingest_pack(&mut dst_repo.store, &mut dst.host, &c1_pack).unwrap() >= 3);
    assert!(super::pack::ingest_pack(&mut dst_repo.store, &mut dst.host, &thin_pack).unwrap() >= 3);
    let c2_oid = super::object::Oid::from_hex(&c2).unwrap();
    dst_repo
        .write_ref(&mut dst.host, "refs/heads/main", &c2_oid)
        .unwrap();

    // Verify every generated .idx with `git verify-pack -v` and whole repo with `git fsck --strict`.
    let pack_dir = dst.dir.join(".git/objects/pack");
    let mut idx_count = 0;
    for entry in std::fs::read_dir(&pack_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) == Some("idx") {
            idx_count += 1;
            let vp = Command::new("git")
                .args(["verify-pack", "-v", &path.to_string_lossy()])
                .output()
                .unwrap();
            assert!(
                vp.status.success(),
                "verify-pack failed: {}",
                String::from_utf8_lossy(&vp.stderr)
            );
        }
    }
    assert!(idx_count >= 1);
    let (ok, text) = dst.host_git(&["fsck", "--strict"]).unwrap();
    assert!(ok, "{text}");
}

#[test]
fn local_remote_clone_fetch_pull_rebase_and_push() {
    let mut bare = T::new();
    bare.ok(&["init", "-q", "--bare", "-b", "main"]);
    let bare_path = bare.dir.to_string_lossy().into_owned();

    // Alice initializes, adds/renames/sets-url remote, commits, and pushes -u.
    let mut alice = T::new();
    alice.ok(&["init", "-q", "-b", "main"]);
    alice.ok(&["remote", "add", "up", "/nonexistent"]);
    alice.ok(&["remote", "rename", "up", "origin"]);
    alice.ok(&["remote", "set-url", "origin", &bare_path]);
    assert_eq!(alice.ok(&["remote", "get-url", "origin"]).trim(), bare_path);
    assert!(alice.ok(&["remote", "-v"]).contains("(push)"));
    assert!(alice
        .ok(&["remote", "show", "origin"])
        .contains("Fetch URL:"));

    alice.write("app.txt", "v1\n");
    alice.ok(&["add", "app.txt"]);
    alice.ok(&["commit", "-qm", "initial"]);
    alice.ok(&["push", "-u", "origin", "main"]);
    assert!(alice.ok(&["branch", "-r"]).contains("origin/main"));
    assert!(alice.ok(&["branch", "-a"]).contains("remotes/origin/main"));
    assert!(alice
        .ok(&["status"])
        .contains("up to date with 'origin/main'"));

    // Bob clones from bare, edits, commits, and pushes.
    let mut ws = T::new();
    let bob_dir = ws.dir.join("bob");
    let bob_path = bob_dir.to_string_lossy().into_owned();
    assert_eq!(ws.git(&["clone", "-q", &bare_path, &bob_path]).0, 0);
    assert!(bob_dir.join(".git/objects/pack").exists());
    assert_eq!(
        std::fs::read_to_string(bob_dir.join("app.txt")).unwrap(),
        "v1\n"
    );

    let mut bob = T::at(bob_dir);
    bob.write("bob.txt", "from bob\n");
    bob.ok(&["add", "bob.txt"]);
    bob.ok(&["commit", "-qm", "bob work"]);
    assert!(bob.ok(&["status", "-sb"]).contains("[ahead 1]"));
    bob.ok(&["push"]);

    // Alice makes a concurrent commit: non-fast-forward push must be refused.
    alice.write("alice.txt", "from alice\n");
    alice.ok(&["add", "alice.txt"]);
    alice.ok(&["commit", "-qm", "alice work"]);
    let (code, _) = alice.git(&["push"]);
    assert_eq!(code, 1);
    assert!(
        alice
            .host
            .err
            .iter()
            .any(|l| l.contains("non-fast-forward")),
        "{:?}",
        alice.host.err
    );

    // `git pull --ff-only` refuses divergence (exit 128); `git pull --rebase` replays cleanly.
    assert_eq!(alice.git(&["pull", "--ff-only"]).0, 128);
    alice.ok(&["pull", "--rebase"]);
    assert_eq!(alice.read("bob.txt").as_deref(), Some("from bob\n"));
    assert_eq!(alice.read("alice.txt").as_deref(), Some("from alice\n"));
    assert!(alice.ok(&["status", "-sb"]).contains("[ahead 1]"));
    alice.ok(&["push"]);

    // Tags, topic branch push + delete + prune.
    alice.ok(&["tag", "-a", "v1.0", "-m", "release"]);
    alice.ok(&["push", "--tags"]);
    alice.ok(&["switch", "-c", "topic"]);
    alice.write("topic.txt", "t\n");
    alice.ok(&["add", "topic.txt"]);
    alice.ok(&["commit", "-qm", "topic commit"]);
    alice.ok(&["push", "origin", "topic"]);
    bob.ok(&["fetch"]);
    assert!(bob.ok(&["branch", "-r"]).contains("origin/topic"));
    alice.ok(&["push", "--delete", "origin", "topic"]);
    bob.ok(&["fetch", "--prune"]);
    assert!(!bob.ok(&["branch", "-r"]).contains("origin/topic"));

    // Remote remove cleans config and tracking refs.
    bob.ok(&["remote", "remove", "origin"]);
    assert_eq!(bob.ok(&["remote"]), "");
    assert_eq!(bob.ok(&["branch", "-r"]), "");

    if has_host_git() {
        let (ok, text) = bare.host_git(&["fsck", "--strict"]).unwrap();
        assert!(ok, "{text}");
        let (_, log) = bare.host_git(&["log", "--format=%s", "main"]).unwrap();
        assert_eq!(log, "alice work\nbob work\ninitial\n");
    }
}

#[test]
fn smart_http_interop_with_host_git_http_backend() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    if !has_host_git() {
        return;
    }
    let exec_path = Command::new("git").arg("--exec-path").output().unwrap();
    let backend = std::path::PathBuf::from(String::from_utf8_lossy(&exec_path.stdout).trim())
        .join("git-http-backend");
    if !backend.exists() {
        return;
    }

    let root = T::new();
    let bare = root.dir.join("upstream.git");
    assert!(Command::new("git")
        .args([
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            &bare.to_string_lossy()
        ])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args([
            "-C",
            &bare.to_string_lossy(),
            "config",
            "http.receivepack",
            "true"
        ])
        .status()
        .unwrap()
        .success());

    // Seed upstream.git with one commit made by host git.
    let seed = root.dir.join("seed");
    assert!(Command::new("git")
        .args(["init", "-q", "-b", "main", &seed.to_string_lossy()])
        .status()
        .unwrap()
        .success());
    for args in [
        &["config", "user.name", "Host"][..],
        &["config", "user.email", "host@test"],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(seed.join("README.md"), "hello from host\n").unwrap();
    for args in [
        &["add", "README.md"][..],
        &["commit", "-qm", "host init"],
        &["push", "-q", &bare.to_string_lossy(), "main"],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    // Minimal loopback HTTP/1.1 CGI server driving real git-http-backend with Bearer auth.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let project_root = root.dir.clone();
    let backend_bin = backend.clone();
    let server = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((mut conn, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            let _ = conn.set_nonblocking(false);
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let hdr_end = loop {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                match conn.read(&mut tmp) {
                    Ok(0) | Err(_) => break 0,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            };
            if hdr_end == 0 {
                continue;
            }
            let hdr_str = String::from_utf8_lossy(&buf[..hdr_end - 4]).into_owned();
            let mut lines = hdr_str.split("\r\n");
            let req_line = lines.next().unwrap_or("");
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or("GET");
            let target = parts.next().unwrap_or("/");
            let mut content_len = 0usize;
            let mut content_type = String::new();
            let mut auth = String::new();
            for l in lines {
                if let Some((k, v)) = l.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    } else if k.eq_ignore_ascii_case("content-type") {
                        content_type = v.trim().to_string();
                    } else if k.eq_ignore_ascii_case("authorization") {
                        auth = v.trim().to_string();
                    }
                }
            }
            let mut body = buf[hdr_end..].to_vec();
            while body.len() < content_len {
                match conn.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => body.extend_from_slice(&tmp[..n]),
                }
            }
            body.truncate(content_len);

            if auth != "Bearer test-token-42" {
                let _ = conn.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                continue;
            }

            let (path_info, query) = target.split_once('?').unwrap_or((target, ""));
            let mut cmd = Command::new(&backend_bin);
            cmd.env("GIT_PROJECT_ROOT", &project_root)
                .env("GIT_HTTP_EXPORT_ALL", "1")
                .env("REQUEST_METHOD", method)
                .env("PATH_INFO", path_info)
                .env("QUERY_STRING", query)
                .env("CONTENT_TYPE", &content_type)
                .env("CONTENT_LENGTH", body.len().to_string())
                .env("REMOTE_USER", "dev")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            if !body.is_empty() {
                child.stdin.as_mut().unwrap().write_all(&body).unwrap();
            }
            let out = child.wait_with_output().unwrap();
            let raw = out.stdout;
            let sep = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|p| (p, 4))
                .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| (p, 2)))
                .unwrap();
            let cgi_hdr = String::from_utf8_lossy(&raw[..sep.0]);
            let cgi_body = &raw[sep.0 + sep.1..];
            let mut status_line = "200 OK".to_string();
            let mut out_hdrs = Vec::new();
            for l in cgi_hdr.lines() {
                let l = l.trim_end_matches('\r');
                if let Some(st) = l.strip_prefix("Status:") {
                    status_line = st.trim().to_string();
                } else if !l.is_empty() {
                    out_hdrs.push(l.to_string());
                }
            }
            // Exercise chunked transfer encoding on GET and Content-Length on POST.
            let mut resp = format!("HTTP/1.1 {status_line}\r\nConnection: close\r\n");
            for h in out_hdrs {
                resp.push_str(&format!("{h}\r\n"));
            }
            if method == "GET" {
                resp.push_str("Transfer-Encoding: chunked\r\n\r\n");
                let _ = conn.write_all(resp.as_bytes());
                for chunk in cgi_body.chunks(64) {
                    let _ = conn.write_all(format!("{:x}\r\n", chunk.len()).as_bytes());
                    let _ = conn.write_all(chunk);
                    let _ = conn.write_all(b"\r\n");
                }
                let _ = conn.write_all(b"0\r\n\r\n");
            } else {
                resp.push_str(&format!("Content-Length: {}\r\n\r\n", cgi_body.len()));
                let _ = conn.write_all(resp.as_bytes());
                let _ = conn.write_all(cgi_body);
            }
        }
    });

    let url = format!("http://127.0.0.1:{port}/upstream.git");
    let mut client_ws = T::new();

    // 1) Without token: 401 -> Authentication failed.
    let (code, _) = client_ws.git(&["clone", &url, "unauth"]);
    assert_eq!(code, 128);
    assert!(
        client_ws
            .host
            .err
            .iter()
            .any(|l| l.contains("Authentication failed")),
        "{:?}",
        client_ws.host.err
    );
    assert!(!client_ws.dir.join("unauth").exists());

    // 2) With Bearer token: clone over chunked Smart HTTP.
    client_ws.host.vars.insert(
        String::from("GIT_HTTP_TOKEN"),
        String::from("test-token-42"),
    );
    let clone_dir = client_ws.dir.join("repo");
    assert_eq!(
        client_ws
            .git(&["clone", "-q", &url, &clone_dir.to_string_lossy()])
            .0,
        0
    );
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("README.md")).unwrap(),
        "hello from host\n"
    );

    let mut client = T::at(clone_dir);
    client.host.vars.insert(
        String::from("GIT_HTTP_TOKEN"),
        String::from("test-token-42"),
    );

    // 3) Commit and push from Cellos over Smart HTTP POST.
    client.write("cellos.txt", "pushed over http\n");
    client.ok(&["add", "cellos.txt"]);
    client.ok(&["commit", "-qm", "cellos http push"]);
    client.ok(&["push"]);

    let fsck = Command::new("git")
        .args(["-C", &bare.to_string_lossy(), "fsck", "--strict"])
        .output()
        .unwrap();
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );

    // 4) Host pushes a concurrent commit; Cellos commits locally, pulls --rebase, tags and pushes.
    assert!(Command::new("git")
        .args([
            "-C",
            &seed.to_string_lossy(),
            "pull",
            "-q",
            &bare.to_string_lossy(),
            "main"
        ])
        .status()
        .unwrap()
        .success());
    std::fs::write(seed.join("host2.txt"), "from host 2\n").unwrap();
    for args in [
        &["add", "host2.txt"][..],
        &["commit", "-qm", "host second"],
        &["push", "-q", &bare.to_string_lossy(), "main"],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    client.write("local2.txt", "rebased commit\n");
    client.ok(&["add", "local2.txt"]);
    client.ok(&["commit", "-qm", "cellos rebased"]);
    client.ok(&["pull", "--rebase"]);
    assert_eq!(client.read("host2.txt").as_deref(), Some("from host 2\n"));
    assert_eq!(
        client.read("local2.txt").as_deref(),
        Some("rebased commit\n")
    );
    client.ok(&["tag", "v2.0"]);
    client.ok(&["push"]);
    client.ok(&["push", "--tags"]);
    client.ok(&["push", "--delete", "origin", "v2.0"]);

    let log = Command::new("git")
        .args(["-C", &bare.to_string_lossy(), "log", "--format=%s", "main"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout),
        "cellos rebased\nhost second\ncellos http push\nhost init\n"
    );
    let fsck2 = Command::new("git")
        .args(["-C", &bare.to_string_lossy(), "fsck", "--strict"])
        .output()
        .unwrap();
    assert!(
        fsck2.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck2.stderr)
    );

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
}

#[test]
fn stateful_stream_interop_with_host_upload_and_receive_pack() {
    use std::io::{Read, Write};

    if !has_host_git() {
        return;
    }
    let root = T::new();
    let bare = root.dir.join("repo.git");
    assert!(Command::new("git")
        .args([
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            &bare.to_string_lossy()
        ])
        .status()
        .unwrap()
        .success());
    let seed = root.dir.join("seed");
    assert!(Command::new("git")
        .args(["init", "-q", "-b", "main", &seed.to_string_lossy()])
        .status()
        .unwrap()
        .success());
    for args in [
        &["config", "user.name", "Host"][..],
        &["config", "user.email", "host@test"],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(seed.join("f.txt"), "stream seed\n").unwrap();
    for args in [
        &["add", "f.txt"][..],
        &["commit", "-qm", "stream init"],
        &["push", "-q", &bare.to_string_lossy(), "main"],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    /// Drives real `git-upload-pack` / `git-receive-pack` through `StatefulDriver`,
    /// exercising the exact duplex protocol used over SSH exec channels.
    struct SubprocessStreamTransport(std::path::PathBuf);
    impl super::transport::GitTransport for SubprocessStreamTransport {
        fn exchange(
            &mut self,
            host: &mut dyn Host,
            service: super::transport::Service,
            _quiet: bool,
            build_request: &mut super::transport::RequestFn<'_>,
        ) -> Result<Option<Vec<u8>>, String> {
            let sub = match service {
                super::transport::Service::UploadPack => "upload-pack",
                super::transport::Service::ReceivePack => "receive-pack",
            };
            let mut child = Command::new("git")
                .args([sub, &self.0.to_string_lossy()])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("fatal: spawn git {sub}: {e}"))?;
            let mut stdout = child.stdout.take().unwrap();
            let mut stdin = child.stdin.take();
            let mut driver = super::transport::StatefulDriver::new(build_request);
            let mut buf = [0u8; 256];
            loop {
                let n = stdout.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                let mut to_send = Vec::new();
                let eof = driver.on_stdout(host, &buf[..n], &mut to_send)?;
                if !to_send.is_empty() {
                    if let Some(ref mut s) = stdin {
                        s.write_all(&to_send).unwrap();
                        s.flush().unwrap();
                    }
                }
                if eof {
                    stdin.take();
                }
            }
            let status = child.wait().unwrap();
            assert!(status.success(), "git {sub} exited {status}");
            driver.finish()
        }
    }

    let mut ws = T::new();
    let clone_dir = ws.dir.join("cloned");
    let mut tr = SubprocessStreamTransport(bare.clone());
    let clone_args = vec![
        String::from("clone"),
        String::from("-q"),
        String::from("git@example.com:repo.git"),
        clone_dir.to_string_lossy().into_owned(),
    ];
    assert_eq!(
        super::cmd::run_with_transport(
            &mut ws.host,
            &ws.dir.to_string_lossy(),
            &clone_args,
            &mut tr,
        ),
        0
    );
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("f.txt")).unwrap(),
        "stream seed\n"
    );

    // Commit and push back through StatefulDriver + git-receive-pack.
    std::fs::write(clone_dir.join("g.txt"), "via ssh stream\n").unwrap();
    let mut client = T::at(clone_dir.clone());
    client.ok(&["add", "g.txt"]);
    client.ok(&["commit", "-qm", "stream push"]);
    let push_args = vec![String::from("push"), String::from("-q")];
    assert_eq!(
        super::cmd::run_with_transport(
            &mut client.host,
            &clone_dir.to_string_lossy(),
            &push_args,
            &mut tr,
        ),
        0
    );
    let log = Command::new("git")
        .args(["-C", &bare.to_string_lossy(), "log", "--format=%s", "main"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout),
        "stream push\nstream init\n"
    );

    // Verify network-worker delegation decision.
    assert!(super::remote::needs_network_worker(
        &mut client.host,
        &clone_dir.to_string_lossy(),
        &[String::from("push")]
    ));
    assert!(super::remote::needs_network_worker(
        &mut client.host,
        &clone_dir.to_string_lossy(),
        &[
            String::from("clone"),
            String::from("https://github.com/org/repo.git")
        ]
    ));
    assert!(!super::remote::needs_network_worker(
        &mut client.host,
        &clone_dir.to_string_lossy(),
        &[String::from("clone"), String::from("/data/local-repo")]
    ));
    assert!(!super::remote::needs_network_worker(
        &mut client.host,
        &clone_dir.to_string_lossy(),
        &[String::from("remote"), String::from("-v")]
    ));
}
