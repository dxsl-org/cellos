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
    fn new() -> T {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("cellbox-git-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
    assert!(t.host.err[0].contains("local only"), "{:?}", t.host.err);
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
