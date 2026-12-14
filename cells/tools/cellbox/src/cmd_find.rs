//! `find` (P3): a GNU-style expression over a directory walk.
//!
//! `find [PATH...] [EXPR]` with the operators `!`/`-not`, `-a`/`-and` (or nothing),
//! `-o`/`-or` and `( )`; the tests `-name -iname -path -ipath -type -size -empty
//! -true -false`; the actions `-print -print0 -prune -quit -delete -exec CMD {} ;`
//! and `-exec CMD {} +`; the options `-maxdepth -mindepth -depth`. With no action
//! the whole expression is followed by `-print`. Times: `-mtime N` (days),
//! `-mmin N` (minutes), `-newer FILE`, each `+N`/`-N`/`N` as GNU; an entry whose
//! time is unknown (0) never matches a time test. `-atime`/`-ctime` are refused:
//! only modification times are kept.
//!
//! The parser and the walk are pure over [`FindHost`] so they run on the host; the
//! shell adapter lists directories page by page (`OpenRootDir` + `ListDirPage`), so
//! a large directory is never cut at one reply.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Deepest level the walk descends to; deeper directories are reported, not entered.
pub const FIND_MAX_DEPTH: usize = 32;
/// Paths one `-exec … {} +` invocation receives at most.
const EXEC_BATCH: usize = 128;

/// What a directory entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    Other,
}

/// The file system and shell `find` works against.
pub trait FindHost {
    /// `(size, is_dir)` of `path`; `None` when it does not exist.
    fn stat(&mut self, path: &str) -> Option<(u64, bool)>;
    /// Modification time of `path` in ns; 0 when missing or unknown.
    fn mtime(&mut self, path: &str) -> u64;
    /// The wall clock in ns; 0 without one.
    fn now(&mut self) -> u64;
    /// The entries of directory `path`; `None` when it cannot be read.
    fn list(&mut self, path: &str) -> Option<Vec<(String, Kind)>>;
    fn emit(&mut self, bytes: &[u8]);
    fn error(&mut self, message: &str);
    /// Remove the file or empty directory `path`.
    fn remove(&mut self, path: &str, dir: bool) -> bool;
    /// Run one command line; `None` when this caller cannot run commands.
    fn exec(&mut self, argv: &[String]) -> Option<i32>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmp {
    Less,
    Exact,
    More,
}

#[derive(Debug, PartialEq, Eq)]
enum Expr {
    True,
    False,
    Name {
        pattern: String,
        fold: bool,
    },
    Path {
        pattern: String,
        fold: bool,
    },
    Type(Vec<Kind>),
    Size {
        cmp: Cmp,
        count: u64,
        unit: u64,
    },
    Empty,
    /// `-mtime`/`-mmin`: age in whole `unit_ns`.
    Age {
        cmp: Cmp,
        count: u64,
        unit_ns: u64,
    },
    /// `-newer FILE`, resolved to the file's time when the walk starts.
    Newer(String),
    Print,
    Print0,
    Prune,
    Quit,
    Delete,
    /// `batch` is the index of the `{} +` queue, `None` for `;`.
    Exec {
        argv: Vec<String>,
        batch: Option<usize>,
    },
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

/// A parsed command line.
#[derive(Debug)]
pub struct FindPlan {
    roots: Vec<String>,
    expr: Expr,
    min_depth: usize,
    max_depth: usize,
    depth_first: bool,
    /// The command of each `{} +` action, `{}` excluded.
    batches: Vec<Vec<String>>,
}

struct Parser<'a> {
    args: &'a [String],
    pos: usize,
    plan_min: usize,
    plan_max: usize,
    depth_first: bool,
    has_action: bool,
    batches: Vec<Vec<String>>,
}

/// Parse `find` arguments.
///
/// # Errors
/// A diagnostic (without the trailing newline) for an unknown predicate, a missing
/// or bad value, or unbalanced parentheses.
pub fn parse(args: &[String]) -> Result<FindPlan, String> {
    let split = args
        .iter()
        .position(|arg| arg.starts_with('-') && arg.len() > 1 || arg == "!" || arg == "(")
        .unwrap_or(args.len());
    let mut roots: Vec<String> = args[..split].to_vec();
    if roots.is_empty() {
        roots.push(String::from("."));
    }
    let mut parser = Parser {
        args: &args[split..],
        pos: 0,
        plan_min: 0,
        plan_max: usize::MAX,
        depth_first: false,
        has_action: false,
        batches: Vec::new(),
    };
    let mut expr = if parser.args.is_empty() {
        Expr::True
    } else {
        parser.or()?
    };
    if let Some(extra) = parser.args.get(parser.pos) {
        return Err(format!("find: unexpected '{extra}'"));
    }
    if !parser.has_action {
        expr = Expr::And(Box::new(expr), Box::new(Expr::Print));
    }
    Ok(FindPlan {
        roots,
        expr,
        min_depth: parser.plan_min,
        max_depth: parser.plan_max,
        depth_first: parser.depth_first,
        batches: parser.batches,
    })
}

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.args.get(self.pos).map(String::as_str)
    }

    fn value(&mut self, flag: &str) -> Result<String, String> {
        let value = self
            .args
            .get(self.pos)
            .ok_or_else(|| format!("find: missing argument to '{flag}'"))?;
        self.pos += 1;
        Ok(value.clone())
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while matches!(self.peek(), Some("-o" | "-or")) {
            self.pos += 1;
            let right = self.and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            match self.peek() {
                Some("-a" | "-and") => self.pos += 1,
                None | Some("-o" | "-or" | ")") => return Ok(left),
                Some(_) => {}
            }
            let right = self.unary()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some("!" | "-not") => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.unary()?)))
            }
            Some("(") => {
                self.pos += 1;
                let inner = self.or()?;
                if self.peek() != Some(")") {
                    return Err(String::from("find: missing ')'"));
                }
                self.pos += 1;
                Ok(inner)
            }
            Some(_) => self.primary(),
            None => Err(String::from("find: expression expected")),
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let flag = self.value("")?;
        Ok(match flag.as_str() {
            "-name" | "-iname" => Expr::Name {
                pattern: self.value(&flag)?,
                fold: flag == "-iname",
            },
            "-path" | "-ipath" | "-wholename" | "-iwholename" => Expr::Path {
                pattern: self.value(&flag)?,
                fold: flag.starts_with("-i"),
            },
            "-type" => Expr::Type(parse_types(&self.value(&flag)?)?),
            "-size" => parse_size(&self.value(&flag)?)?,
            "-empty" => Expr::Empty,
            "-true" => Expr::True,
            "-false" => Expr::False,
            "-maxdepth" | "-mindepth" => {
                let value = self.value(&flag)?;
                let depth = value
                    .parse()
                    .map_err(|_| format!("find: {flag}: '{value}' is not a depth"))?;
                if flag == "-maxdepth" {
                    self.plan_max = depth;
                } else {
                    self.plan_min = depth;
                }
                Expr::True
            }
            "-depth" => {
                self.depth_first = true;
                Expr::True
            }
            "-print" | "-print0" | "-quit" | "-delete" => {
                self.has_action = true;
                match flag.as_str() {
                    "-print" => Expr::Print,
                    "-print0" => Expr::Print0,
                    "-quit" => Expr::Quit,
                    _ => {
                        self.depth_first = true;
                        Expr::Delete
                    }
                }
            }
            "-prune" => Expr::Prune,
            "-exec" => self.exec()?,
            "-mtime" | "-mmin" => {
                let value = self.value(&flag)?;
                let (cmp, digits) = match value.as_bytes().first() {
                    Some(b'+') => (Cmp::More, &value[1..]),
                    Some(b'-') => (Cmp::Less, &value[1..]),
                    _ => (Cmp::Exact, value.as_str()),
                };
                let count = digits
                    .parse()
                    .map_err(|_| format!("find: {flag}: invalid argument '{value}'"))?;
                let unit_ns = if flag == "-mtime" { 86_400 } else { 60 } * 1_000_000_000;
                Expr::Age {
                    cmp,
                    count,
                    unit_ns,
                }
            }
            "-newer" => Expr::Newer(self.value(&flag)?),
            "-atime" | "-amin" | "-ctime" | "-cmin" | "-anewer" | "-cnewer" | "-newermt" => {
                return Err(format!(
                    "find: {flag}: only modification times are kept (-mtime, -mmin, -newer)"
                ))
            }
            other => return Err(format!("find: unknown predicate '{other}'")),
        })
    }

    fn exec(&mut self) -> Result<Expr, String> {
        self.has_action = true;
        let start = self.pos;
        while let Some(word) = self.peek() {
            let plus = word == "+" && self.pos > start && self.args[self.pos - 1] == "{}";
            if word == ";" || plus {
                let argv: Vec<String> = self.args[start..self.pos].to_vec();
                self.pos += 1;
                if argv.is_empty() {
                    return Err(String::from("find: -exec: no command"));
                }
                if !plus {
                    return Ok(Expr::Exec { argv, batch: None });
                }
                // The trailing `{}` becomes the batch of paths.
                self.batches.push(argv[..argv.len() - 1].to_vec());
                if self.batches[self.batches.len() - 1].is_empty() {
                    return Err(String::from("find: -exec: no command"));
                }
                return Ok(Expr::Exec {
                    argv: Vec::new(),
                    batch: Some(self.batches.len() - 1),
                });
            }
            self.pos += 1;
        }
        Err(String::from(
            "find: missing argument to '-exec' (end it with \\; or {} +)",
        ))
    }
}

impl Expr {
    /// Call `f` with the operand of every `-newer`.
    fn visit_newer(&self, f: &mut dyn FnMut(&str)) {
        match self {
            Expr::Newer(file) => f(file),
            Expr::Not(inner) => inner.visit_newer(f),
            Expr::And(left, right) | Expr::Or(left, right) => {
                left.visit_newer(f);
                right.visit_newer(f);
            }
            _ => {}
        }
    }
}

fn parse_types(value: &str) -> Result<Vec<Kind>, String> {
    value
        .split(',')
        .map(|letter| match letter {
            "f" => Ok(Kind::File),
            "d" => Ok(Kind::Dir),
            "l" => Ok(Kind::Link),
            _ => Err(format!("find: -type: unknown type '{letter}' (f, d or l)")),
        })
        .collect()
}

fn parse_size(value: &str) -> Result<Expr, String> {
    let bad = || format!("find: -size: invalid size '{value}'");
    let (cmp, rest) = match value.as_bytes().first() {
        Some(b'+') => (Cmp::More, &value[1..]),
        Some(b'-') => (Cmp::Less, &value[1..]),
        _ => (Cmp::Exact, value),
    };
    let (digits, unit) = match rest.as_bytes().last() {
        Some(b'c') => (&rest[..rest.len() - 1], 1),
        Some(b'w') => (&rest[..rest.len() - 1], 2),
        Some(b'b') => (&rest[..rest.len() - 1], 512),
        Some(b'k') => (&rest[..rest.len() - 1], 1024),
        Some(b'M') => (&rest[..rest.len() - 1], 1024 * 1024),
        Some(b'G') => (&rest[..rest.len() - 1], 1024 * 1024 * 1024),
        _ => (rest, 512),
    };
    let count = digits.parse().map_err(|_| bad())?;
    Ok(Expr::Size { cmp, count, unit })
}

/// One file the walk reached.
struct Node<'a> {
    path: &'a str,
    label: &'a str,
    name: &'a str,
    kind: Kind,
}

struct Walk<'h, 'p> {
    host: &'h mut dyn FindHost,
    plan: &'p FindPlan,
    pending: Vec<Vec<String>>,
    status: i32,
    prune: bool,
    quit: bool,
    exec_refused: bool,
    /// The wall clock when the walk started.
    now: u64,
    /// `-newer FILE` operand → that file's time, looked up once.
    newer: BTreeMap<String, u64>,
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn glob(pattern: &str, text: &str, fold: bool) -> bool {
    if fold {
        crate::glob::matches_text(&pattern.to_lowercase(), &text.to_lowercase())
    } else {
        crate::glob::matches_text(pattern, text)
    }
}

impl Walk<'_, '_> {
    fn fail(&mut self, message: &str) {
        self.host.error(message);
        self.status = 1;
    }

    fn eval(&mut self, expr: &Expr, node: &Node<'_>) -> bool {
        if self.quit {
            return false;
        }
        match expr {
            Expr::True => true,
            Expr::False => false,
            Expr::Name { pattern, fold } => glob(pattern, node.name, *fold),
            Expr::Path { pattern, fold } => glob(pattern, node.label, *fold),
            Expr::Type(kinds) => kinds.contains(&node.kind),
            Expr::Size { cmp, count, unit } => {
                let size = self.host.stat(node.path).map_or(0, |(size, _)| size);
                let units = size.div_ceil(*unit);
                match cmp {
                    Cmp::Less => units < *count,
                    Cmp::Exact => units == *count,
                    Cmp::More => units > *count,
                }
            }
            Expr::Empty => match node.kind {
                Kind::Dir => self.host.list(node.path).is_some_and(|e| e.is_empty()),
                Kind::File => self.host.stat(node.path).is_some_and(|(size, _)| size == 0),
                _ => false,
            },
            Expr::Age {
                cmp,
                count,
                unit_ns,
            } => {
                let mtime = self.host.mtime(node.path);
                let now = self.now;
                let order = match cmp {
                    Cmp::Less => -1,
                    Cmp::Exact => 0,
                    Cmp::More => 1,
                };
                mtime != 0
                    && now != 0
                    && crate::mtime::age_matches(mtime, now, *unit_ns, order, *count)
            }
            Expr::Newer(file) => {
                let mtime = self.host.mtime(node.path);
                let reference = self.newer.get(file).copied().unwrap_or(0);
                mtime != 0 && reference != 0 && mtime > reference
            }
            Expr::Print | Expr::Print0 => {
                let mut line = Vec::with_capacity(node.label.len() + 1);
                line.extend_from_slice(node.label.as_bytes());
                line.push(if *expr == Expr::Print { b'\n' } else { 0 });
                self.host.emit(&line);
                true
            }
            Expr::Prune => {
                self.prune = true;
                true
            }
            Expr::Quit => {
                self.quit = true;
                true
            }
            Expr::Delete => {
                if self.host.remove(node.path, node.kind == Kind::Dir) {
                    true
                } else {
                    self.fail(&format!("find: cannot delete '{}'", node.label));
                    false
                }
            }
            Expr::Exec { argv, batch: None } => {
                let argv: Vec<String> = argv
                    .iter()
                    .map(|arg| arg.replace("{}", node.label))
                    .collect();
                self.run(&argv).is_some_and(|code| code == 0)
            }
            Expr::Exec {
                batch: Some(index), ..
            } => {
                self.pending[*index].push(String::from(node.label));
                if self.pending[*index].len() >= EXEC_BATCH {
                    self.flush(*index);
                }
                true
            }
            Expr::Not(inner) => !self.eval(inner, node),
            Expr::And(left, right) => self.eval(left, node) && self.eval(right, node),
            Expr::Or(left, right) => self.eval(left, node) || self.eval(right, node),
        }
    }

    fn run(&mut self, argv: &[String]) -> Option<i32> {
        let code = self.host.exec(argv);
        if code.is_none() && !self.exec_refused {
            self.exec_refused = true;
            self.fail("find: -exec runs only in the interactive shell");
            self.quit = true;
        }
        code
    }

    fn flush(&mut self, index: usize) {
        let paths = core::mem::take(&mut self.pending[index]);
        if paths.is_empty() {
            return;
        }
        let mut argv = self.plan.batches[index].clone();
        argv.extend(paths);
        if self.run(&argv).is_some_and(|code| code != 0) {
            self.status = 1;
        }
    }

    fn visit(&mut self, path: &str, label: &str, name: &str, kind: Kind, depth: usize) {
        if self.quit {
            return;
        }
        let node = Node {
            path,
            label,
            name,
            kind,
        };
        let in_range = depth >= self.plan.min_depth;
        self.prune = false;
        let plan = self.plan;
        if in_range && !plan.depth_first {
            self.eval(&plan.expr, &node);
        }
        let descend = kind == Kind::Dir && depth < plan.max_depth && !self.prune && !self.quit;
        if descend {
            if depth >= FIND_MAX_DEPTH {
                self.fail(&format!(
                    "find: '{label}': deeper than {FIND_MAX_DEPTH} levels; not entered"
                ));
            } else if let Some(mut entries) = self.host.list(path) {
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                for (child, child_kind) in entries {
                    let child_path = join(path, &child);
                    let child_label = join(label, &child);
                    self.visit(&child_path, &child_label, &child, child_kind, depth + 1);
                    if self.quit {
                        break;
                    }
                }
            } else {
                self.fail(&format!("find: '{label}': cannot read directory"));
            }
        }
        if in_range && plan.depth_first && !self.quit {
            self.eval(&plan.expr, &node);
        }
    }
}

/// Run `plan`. `resolve` maps a root operand to the path the host understands.
pub fn run(plan: &FindPlan, host: &mut dyn FindHost, resolve: &dyn Fn(&str) -> String) -> i32 {
    let mut newer = BTreeMap::new();
    let mut missing = None;
    plan.expr.visit_newer(&mut |file| {
        if newer.contains_key(file) || missing.is_some() {
            return;
        }
        let path = resolve(file);
        if host.stat(&path).is_none() {
            missing = Some(String::from(file));
        }
        newer.insert(String::from(file), host.mtime(&path));
    });
    if let Some(file) = missing {
        host.error(&format!("find: '{file}': No such file or directory"));
        return 1;
    }
    let now = host.now();
    let mut walk = Walk {
        host,
        plan,
        pending: vec![Vec::new(); plan.batches.len()],
        status: 0,
        prune: false,
        quit: false,
        exec_refused: false,
        now,
        newer,
    };
    for root in &plan.roots {
        let path = resolve(root);
        let Some((_, is_dir)) = walk.host.stat(&path) else {
            walk.fail(&format!("find: '{root}': No such file or directory"));
            continue;
        };
        let trimmed = root.trim_end_matches('/');
        let name = match trimmed.rsplit('/').next() {
            Some("") | None => "/",
            Some(name) => name,
        };
        let kind = if is_dir { Kind::Dir } else { Kind::File };
        walk.visit(&path, root, name, kind, 0);
        if walk.quit {
            break;
        }
    }
    for index in 0..plan.batches.len() {
        if !walk.exec_refused {
            walk.flush(index);
        }
    }
    walk.status
}

// ── adapters (the shell's I/O) ───────────────────────────────────────────────

/// Runs one `-exec` command line and returns its status.
pub type ExecRunner<'a> = &'a mut dyn FnMut(&[String]) -> i32;

struct VfsHost<'a> {
    client: ostd::clients::VfsClient,
    exec: Option<ExecRunner<'a>>,
}

impl FindHost for VfsHost<'_> {
    fn stat(&mut self, path: &str) -> Option<(u64, bool)> {
        crate::cmd_fs::stat_file_vfs(path).map(|(size, dir)| (size as u64, dir))
    }

    fn mtime(&mut self, path: &str) -> u64 {
        crate::cmd_fs::mtime_of(path)
    }

    fn now(&mut self) -> u64 {
        crate::mtime::now_ns()
    }

    fn list(&mut self, path: &str) -> Option<Vec<(String, Kind)>> {
        use wire::ipc::vfs_dir_page::EntryKind;
        let Ok(dir) = self.client.open_root_dir(path) else {
            // Mount roots served only by the older listing.
            return crate::cmd_fs::vfs_list_dir_details(path).map(|entries| {
                entries
                    .into_iter()
                    .map(|(name, dir)| (name, if dir { Kind::Dir } else { Kind::File }))
                    .collect()
            });
        };
        let mut page = vec![0u8; ostd::clients::vfs::VFS_DIR_PAGE_MAX];
        let mut cursor = 0;
        let mut entries = Vec::new();
        let complete = loop {
            match self.client.list_page(dir, cursor, &mut page) {
                Ok(listing) => {
                    entries.extend(listing.entries().map(|entry| {
                        let kind = match entry.kind {
                            EntryKind::File => Kind::File,
                            EntryKind::Dir | EntryKind::Mount => Kind::Dir,
                            EntryKind::Other => Kind::Other,
                        };
                        (String::from(entry.name), kind)
                    }));
                    if listing.complete {
                        break true;
                    }
                    cursor = listing.next;
                }
                Err(_) => break false,
            }
        };
        let _ = self.client.close_dir(dir);
        if !complete {
            return None;
        }
        // CellosFS lists a symbolic link as "other"; ReadLink tells it apart.
        for (name, kind) in &mut entries {
            if *kind == Kind::Other && self.client.read_link(&join(path, name)).is_ok() {
                *kind = Kind::Link;
            }
        }
        Some(entries)
    }

    fn emit(&mut self, bytes: &[u8]) {
        crate::cmd_text::out(bytes);
    }

    fn error(&mut self, message: &str) {
        crate::executor::shell_stderrln(message);
    }

    fn remove(&mut self, path: &str, dir: bool) -> bool {
        if dir {
            self.client.rmdir(path).is_ok()
        } else {
            self.client.unlink(path).is_ok()
        }
    }

    fn exec(&mut self, argv: &[String]) -> Option<i32> {
        self.exec.as_mut().map(|run| run(argv))
    }
}

/// `find` from the catalog (one-shot and pipelines): no `-exec`.
pub fn cmd_find(args: &[String]) -> i32 {
    run_with(args, None)
}

/// `find` with a command runner for `-exec`.
pub fn run_with(args: &[String], exec: Option<ExecRunner<'_>>) -> i32 {
    let plan = match parse(args) {
        Ok(plan) => plan,
        Err(why) => return crate::cmd_text::fail(&why, 1),
    };
    let mut host = VfsHost {
        client: ostd::clients::VfsClient::new(),
        exec,
    };
    run(&plan, &mut host, &|root| {
        crate::cmd_fs::resolve_shell_path(root)
    })
}

#[cfg(test)]
#[path = "cmd_find/tests.rs"]
mod tests;
