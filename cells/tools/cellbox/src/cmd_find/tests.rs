use super::*;
use alloc::collections::BTreeMap;
use alloc::string::ToString;

/// An in-memory tree: path → (size, kind); a directory's children are the paths
/// one component below it.
struct Fake {
    nodes: BTreeMap<String, (u64, Kind)>,
    out: Vec<u8>,
    errors: Vec<String>,
    runs: Vec<Vec<String>>,
    can_exec: bool,
    times: BTreeMap<String, u64>,
    clock: u64,
}

fn fake(entries: &[(&str, u64, Kind)]) -> Fake {
    let mut nodes = BTreeMap::new();
    nodes.insert(String::from("/w"), (0, Kind::Dir));
    for (path, size, kind) in entries {
        nodes.insert(format!("/w/{path}"), (*size, *kind));
    }
    Fake {
        nodes,
        out: Vec::new(),
        errors: Vec::new(),
        runs: Vec::new(),
        can_exec: true,
        times: BTreeMap::new(),
        clock: 0,
    }
}

impl FindHost for Fake {
    fn stat(&mut self, path: &str) -> Option<(u64, bool)> {
        self.nodes
            .get(path)
            .map(|(size, kind)| (*size, *kind == Kind::Dir))
    }
    fn mtime(&mut self, path: &str) -> u64 {
        self.times.get(path).copied().unwrap_or(0)
    }
    fn now(&mut self) -> u64 {
        self.clock
    }
    fn list(&mut self, path: &str) -> Option<Vec<(String, Kind)>> {
        let prefix = format!("{path}/");
        Some(
            self.nodes
                .iter()
                .filter_map(|(p, (_, kind))| {
                    let rest = p.strip_prefix(&prefix)?;
                    (!rest.contains('/')).then(|| (rest.to_string(), *kind))
                })
                .collect(),
        )
    }
    fn emit(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
    fn error(&mut self, message: &str) {
        self.errors.push(message.to_string());
    }
    fn remove(&mut self, path: &str, _dir: bool) -> bool {
        self.nodes.remove(path).is_some()
    }
    fn exec(&mut self, argv: &[String]) -> Option<i32> {
        self.can_exec.then(|| {
            self.runs.push(argv.to_vec());
            0
        })
    }
}

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn tree() -> Fake {
    fake(&[
        ("a.rs", 10, Kind::File),
        ("b.txt", 0, Kind::File),
        ("src", 0, Kind::Dir),
        ("src/main.rs", 2000, Kind::File),
        ("src/deep", 0, Kind::Dir),
        ("src/deep/x.RS", 5, Kind::File),
        ("link", 0, Kind::Link),
        ("empty", 0, Kind::Dir),
    ])
}

fn find(host: &mut Fake, args: &[&str]) -> (String, i32) {
    let plan = parse(&s(args)).expect("parses");
    let status = run(&plan, host, &|root| {
        if root.starts_with('/') {
            root.to_string()
        } else {
            format!("/w/{}", root.trim_start_matches("./"))
                .trim_end_matches(&['/', '.'][..])
                .to_string()
        }
    });
    (String::from_utf8(host.out.clone()).unwrap(), status)
}

#[test]
fn plain_walk_prints_every_path_sorted_root_first() {
    let (out, status) = find(&mut tree(), &["/w"]);
    assert_eq!(status, 0);
    assert_eq!(
        out,
        "/w\n/w/a.rs\n/w/b.txt\n/w/empty\n/w/link\n/w/src\n/w/src/deep\n/w/src/deep/x.RS\n/w/src/main.rs\n"
    );
}

#[test]
fn name_type_and_depth_filters() {
    assert_eq!(
        find(&mut tree(), &["/w", "-name", "*.rs"]).0,
        "/w/a.rs\n/w/src/main.rs\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-iname", "*.rs", "-type", "f"]).0,
        "/w/a.rs\n/w/src/deep/x.RS\n/w/src/main.rs\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-type", "d"]).0,
        "/w\n/w/empty\n/w/src\n/w/src/deep\n"
    );
    assert_eq!(find(&mut tree(), &["/w", "-type", "l"]).0, "/w/link\n");
    assert_eq!(
        find(&mut tree(), &["/w", "-maxdepth", "1", "-type", "d"]).0,
        "/w\n/w/empty\n/w/src\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-mindepth", "2", "-type", "f"]).0,
        "/w/src/deep/x.RS\n/w/src/main.rs\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-path", "*/deep/*"]).0,
        "/w/src/deep/x.RS\n"
    );
}

#[test]
fn size_empty_and_operators() {
    assert_eq!(
        find(&mut tree(), &["/w", "-size", "+1k"]).0,
        "/w/src/main.rs\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-size", "-1", "-type", "f"]).0,
        "/w/b.txt\n"
    );
    assert_eq!(find(&mut tree(), &["/w", "-size", "10c"]).0, "/w/a.rs\n");
    assert_eq!(
        find(&mut tree(), &["/w", "-empty"]).0,
        "/w/b.txt\n/w/empty\n"
    );
    assert_eq!(
        find(
            &mut tree(),
            &["/w", "(", "-name", "a.rs", "-o", "-name", "b.txt", ")", "-print"]
        )
        .0,
        "/w/a.rs\n/w/b.txt\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-type", "f", "!", "-name", "*.rs"]).0,
        "/w/b.txt\n/w/src/deep/x.RS\n"
    );
}

#[test]
fn relative_root_keeps_its_label() {
    assert_eq!(
        find(&mut tree(), &["src", "-name", "*.rs"]).0,
        "src/main.rs\n"
    );
    assert_eq!(find(&mut tree(), &[".", "-name", "a.rs"]).0, "./a.rs\n");
}

#[test]
fn prune_quit_and_print0() {
    assert_eq!(
        find(
            &mut tree(),
            &["/w", "-name", "src", "-prune", "-o", "-type", "f", "-print"]
        )
        .0,
        "/w/a.rs\n/w/b.txt\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-type", "f", "-print", "-quit"]).0,
        "/w/a.rs\n"
    );
    assert_eq!(
        find(&mut tree(), &["/w", "-name", "*.txt", "-print0"]).0,
        "/w/b.txt\0"
    );
}

#[test]
fn exec_semicolon_runs_once_per_path() {
    let mut host = tree();
    let (out, status) = find(
        &mut host,
        &["/w", "-name", "*.rs", "-exec", "wc", "-c", "{}", ";"],
    );
    assert_eq!((out.as_str(), status), ("", 0));
    assert_eq!(
        host.runs,
        [
            s(&["wc", "-c", "/w/a.rs"]),
            s(&["wc", "-c", "/w/src/main.rs"])
        ]
    );
}

#[test]
fn exec_plus_batches_paths() {
    let mut host = tree();
    find(
        &mut host,
        &["/w", "-name", "*.rs", "-exec", "grep", "fn", "{}", "+"],
    );
    assert_eq!(host.runs, [s(&["grep", "fn", "/w/a.rs", "/w/src/main.rs"])]);
}

#[test]
fn exec_without_a_runner_fails_once() {
    let mut host = tree();
    host.can_exec = false;
    let (_, status) = find(&mut host, &["/w", "-exec", "echo", "{}", ";"]);
    assert_eq!(status, 1);
    assert_eq!(host.errors.len(), 1);
}

#[test]
fn delete_is_depth_first() {
    let mut host = tree();
    find(&mut host, &["/w/src", "-delete"]);
    assert!(!host.nodes.keys().any(|p| p.starts_with("/w/src")));
    assert!(host.nodes.contains_key("/w/a.rs"));
}

#[test]
fn missing_root_reports_and_continues() {
    let mut host = tree();
    let (out, status) = find(&mut host, &["/nope", "/w/a.rs"]);
    assert_eq!((out.as_str(), status), ("/w/a.rs\n", 1));
    assert!(host.errors[0].contains("/nope"));
}

#[test]
fn parse_errors() {
    for bad in [
        &["-bogus"][..],
        &["-name"],
        &["-type", "x"],
        &["(", "-name", "a"],
        &["-exec", "echo", "{}"],
        &["-size", "1q"],
        &["-newer"],
        &["-mtime", "x"],
        &["-mmin"],
        &["-atime", "1"],
        &["-maxdepth", "x"],
    ] {
        assert!(parse(&s(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn mtime_mmin_and_newer() {
    const MIN: u64 = 60 * 1_000_000_000;
    let mut host = tree();
    host.clock = 10_000 * MIN;
    host.times
        .insert(String::from("/w/a.rs"), host.clock - 5 * MIN);
    host.times
        .insert(String::from("/w/b.txt"), host.clock - 3 * 1440 * MIN);
    host.times
        .insert(String::from("/w/src/main.rs"), host.clock - 30 * MIN);
    // Unknown times (0) never match.
    assert_eq!(find(&mut host, &["/w", "-mmin", "-10"]).0, "/w/a.rs\n");
    host.out.clear();
    assert_eq!(
        find(&mut host, &["/w", "-type", "f", "-mmin", "+10"]).0,
        "/w/b.txt\n/w/src/main.rs\n"
    );
    host.out.clear();
    assert_eq!(find(&mut host, &["/w", "-mtime", "+1"]).0, "/w/b.txt\n");
    host.out.clear();
    assert_eq!(
        find(&mut host, &["/w", "-mtime", "0", "-type", "f"]).0,
        "/w/a.rs\n/w/src/main.rs\n"
    );
    host.out.clear();
    assert_eq!(
        find(&mut host, &["/w", "-newer", "src/main.rs"]).0,
        "/w/a.rs\n"
    );
    host.out.clear();
    let (out, status) = find(&mut host, &["/w", "-newer", "nope"]);
    assert_eq!((out.as_str(), status), ("", 1));
}
