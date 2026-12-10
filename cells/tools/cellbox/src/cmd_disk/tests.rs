//! The pure halves of `df`/`du`.

use super::*;
use alloc::collections::BTreeMap;
use alloc::vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

#[test]
fn human_sizes_round_up_like_coreutils() {
    for (bytes, text) in [
        (0, "0"),
        (1023, "1023"),
        (1024, "1.0K"),
        (1536, "1.5K"),
        (1537, "1.6K"),
        (10 * 1024, "10K"),
        (10 * 1024 * 1024 - 1, "10M"),
        (20 * 1024 * 1024, "20M"),
        (3 << 30, "3.0G"),
    ] {
        assert_eq!(human(bytes), text, "{bytes}");
    }
    assert_eq!((kib(0), kib(1), kib(1024), kib(1025)), (0, 1, 1, 2));
}

#[test]
fn df_reports_kib_and_rounds_the_percentage_up() {
    let volumes = [
        Volume::new("/srv", 4096, 1000, 250),
        Volume::new("/tmp", 1, 0, 0),
        // A backend that over-reports free space is clamped, never negative.
        Volume::new("/data", 512, 10, 20),
    ];
    let table = df_table(&volumes, false);
    let lines: Vec<&str> = table.lines().collect();
    assert!(lines[0].starts_with("Mounted on") && lines[0].contains("1K-blocks"));
    let row: Vec<&str> = lines[1].split_whitespace().collect();
    assert_eq!(row, ["/srv", "4000", "3000", "1000", "75%"]);
    assert!(lines[2].ends_with(" -"), "{}", lines[2]);
    let row: Vec<&str> = lines[3].split_whitespace().collect();
    assert_eq!(row, ["/data", "5", "0", "5", "0%"]);
    let human_rows = df_table(&volumes[..1], true);
    assert!(
        human_rows.lines().nth(1).unwrap().contains("4.0M"),
        "{human_rows}"
    );
    // 1 of 3 used is 34%, not 33%.
    assert!(Volume::new("/x", 1, 3, 2).percent() == "34%");
}

#[test]
fn du_options_parse() {
    let (o, p) = parse_du(&s(&["-sh", "a", "b"])).unwrap();
    assert!(o.summarize && o.human && !o.all);
    assert_eq!(p, s(&["a", "b"]));
    assert_eq!(parse_du(&s(&[])).unwrap().1, s(&["."]));
    assert!(parse_du(&s(&["-x"])).is_err());
    assert!(parse_du(&s(&["-as"])).is_err());
}

/// path -> (size, is_dir); children found by prefix.
struct Fake(BTreeMap<String, (u64, bool)>);

impl Fake {
    fn new(entries: &[(&str, u64, bool)]) -> Self {
        Fake(
            entries
                .iter()
                .map(|(p, n, d)| (String::from(*p), (*n, *d)))
                .collect(),
        )
    }
}

impl Tree for Fake {
    fn stat(&mut self, path: &str) -> Option<(u64, bool)> {
        self.0.get(path).copied()
    }
    fn list(&mut self, path: &str) -> Option<Vec<(String, bool)>> {
        let prefix = if path == "/" {
            String::from("/")
        } else {
            format!("{path}/")
        };
        Some(
            self.0
                .iter()
                .filter_map(|(p, (_, dir))| {
                    let rest = p.strip_prefix(&prefix)?;
                    (!rest.is_empty() && !rest.contains('/')).then(|| (String::from(rest), *dir))
                })
                .collect(),
        )
    }
}

fn tree() -> Fake {
    Fake::new(&[
        ("/p", 0, true),
        ("/p/a", 1, false),
        ("/p/d", 0, true),
        ("/p/d/b", 2048, false),
        ("/p/d/c", 1025, false),
        ("/p/e", 0, true),
    ])
}

#[test]
fn du_sums_rounded_files_and_lists_directories_children_first() {
    let options = DuOptions::default();
    let (lines, total) = du_walk(&mut tree(), "/p", ".", &options).unwrap();
    // a: 1K, b: 2K, c: 2K (1025 bytes rounds up).
    assert_eq!(total, 5 * 1024);
    assert_eq!(lines, "4\t./d\n0\t./e\n5\t.\n");

    let all = DuOptions {
        all: true,
        ..DuOptions::default()
    };
    let (lines, _) = du_walk(&mut tree(), "/p", "p", &all).unwrap();
    assert_eq!(lines, "1\tp/a\n2\tp/d/b\n2\tp/d/c\n4\tp/d\n0\tp/e\n5\tp\n");

    let sum = DuOptions {
        summarize: true,
        human: true,
        ..DuOptions::default()
    };
    assert_eq!(
        du_walk(&mut tree(), "/p", "p", &sum).unwrap().0,
        "5.0K\tp\n"
    );
    // A file operand reports itself.
    assert_eq!(
        du_walk(&mut tree(), "/p/d/c", "c", &options).unwrap(),
        (String::from("2\tc\n"), 2048)
    );
    assert_eq!(
        du_walk(&mut tree(), "/none", "x", &options),
        Err(DuError::Missing)
    );
}

#[test]
fn du_stops_at_its_bounds() {
    let mut deep = vec![(String::from("/r"), 0u64, true)];
    let mut path = String::from("/r");
    for _ in 0..=DU_MAX_DEPTH + 1 {
        path.push_str("/d");
        deep.push((path.clone(), 0, true));
    }
    let entries: Vec<(&str, u64, bool)> =
        deep.iter().map(|(p, n, d)| (p.as_str(), *n, *d)).collect();
    assert!(matches!(
        du_walk(&mut Fake::new(&entries), "/r", "r", &DuOptions::default()),
        Err(DuError::TooDeep(_))
    ));

    let names: Vec<String> = (0..=DU_MAX_ENTRIES).map(|n| format!("/w/{n}")).collect();
    let mut wide = vec![("/w", 0u64, true)];
    wide.extend(names.iter().map(|p| (p.as_str(), 1u64, false)));
    assert_eq!(
        du_walk(&mut Fake::new(&wide), "/w", "w", &DuOptions::default()),
        Err(DuError::TooMany)
    );
}
