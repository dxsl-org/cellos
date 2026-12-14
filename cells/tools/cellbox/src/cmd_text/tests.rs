//! The pure halves of the B4 text tools, checked against POSIX/GNU behaviour.

use super::*;
use alloc::vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

#[test]
fn basename_and_dirname_follow_posix() {
    for (path, base, dir) in [
        ("/usr/lib/libc.so", "libc.so", "/usr/lib"),
        ("/usr/lib/", "lib", "/usr"),
        ("usr", "usr", "."),
        ("/", "/", "/"),
        ("//x//", "x", "/"),
        ("a/b", "b", "a"),
        ("", "", "."),
    ] {
        assert_eq!(basename(path, None), base, "basename {path:?}");
        assert_eq!(dirname(path), dir, "dirname {path:?}");
    }
    assert_eq!(basename("/x/hello.rs", Some(".rs")), "hello");
    assert_eq!(basename(".rs", Some(".rs")), ".rs", "never the whole name");
}

#[test]
fn printf_formats_reuses_and_escapes() {
    let p = |f: &str, a: &[&str]| String::from_utf8(printf(f, &s(a)).unwrap()).unwrap();
    assert_eq!(p("%s=%d\\n", &["a", "1", "b", "2"]), "a=1\nb=2\n");
    assert_eq!(
        p("[%5s|%-5s|%05d|%x|%o]", &["ab", "cd", "-42", "255", "8"]),
        "[   ab|cd   |-0042|ff|10]"
    );
    assert_eq!(p("%.2s %c %%", &["hello", "xyz"]), "he x %");
    assert_eq!(p("%b", &["a\\tb\\0101"]), "a\tbA");
    assert_eq!(p("%d %d", &["0x10", "'A"]), "16 65");
    assert_eq!(p("no args\\101", &[]), "no argsA");
    assert_eq!(p("%s-", &[]), "-", "missing operands are empty");
    assert!(printf("%d", &s(&["x"])).is_err());
    assert!(printf("%q", &s(&["x"])).is_err());
    assert!(printf("%", &[]).is_err());
}

#[test]
fn seq_counts_both_ways_and_is_bounded() {
    let q = |a: &[&str]| String::from_utf8(seq(&s(a)).unwrap()).unwrap();
    assert_eq!(q(&["3"]), "1\n2\n3\n");
    assert_eq!(q(&["5", "2", "10"]), "5\n7\n9\n");
    assert_eq!(q(&["3", "-1", "1"]), "3\n2\n1\n");
    assert_eq!(q(&["3", "1"]), "");
    assert!(seq(&s(&["1", "0", "5"])).is_err());
    assert!(seq(&s(&["0", "2000000"])).is_err());
    assert!(seq(&s(&[])).unwrap_err().starts_with("Usage"));
}

#[test]
fn cut_selects_bytes_and_fields() {
    assert_eq!(
        parse_list("1,3-4,6-"),
        Some(vec![(1, 1), (3, 4), (6, usize::MAX)])
    );
    assert_eq!(parse_list("-2"), Some(vec![(1, 2)]));
    for bad in ["", "0", "3-1", "a", "-"] {
        assert_eq!(parse_list(bad), None, "{bad:?}");
    }
    let (mode, files) = parse_cut(&s(&["-d:", "-f", "1,3", "/etc/passwd"])).unwrap();
    assert_eq!(files, ["/etc/passwd"]);
    let input = b"root:x:0:0\nnodelim\nbin:x:1\n";
    assert_eq!(cut(input, &mode), b"root:0\nnodelim\nbin:1\n");
    let (mode, _) = parse_cut(&s(&["-s", "-d", ":", "-f2"])).unwrap();
    assert_eq!(cut(input, &mode), b"x\nx\n");
    let (mode, _) = parse_cut(&s(&["-c2-3"])).unwrap();
    assert_eq!(cut(b"hello\nab", &mode), b"el\nb\n");
    assert!(parse_cut(&s(&["file"])).is_err(), "a list is required");
    assert!(parse_cut(&s(&["-b1", "-f1"])).is_err());
    assert!(parse_cut(&s(&["-f1", "-d", "::"])).is_err());
}

#[test]
fn tr_translates_deletes_and_squeezes() {
    let set = |x: &str| expand_set(x).unwrap();
    assert_eq!(set("a-c\\n"), b"abc\n");
    assert_eq!(set("[:digit:]"), b"0123456789");
    assert!(expand_set("z-a").is_err());
    assert_eq!(
        tr(b"hello", false, false, &set("a-z"), &set("A-Z")),
        b"HELLO"
    );
    assert_eq!(tr(b"a1b22c", true, false, &set("[:digit:]"), &[]), b"abc");
    assert_eq!(tr(b"aa  bb   c", false, true, &set(" "), &[]), b"aa bb c");
    // SET2 shorter than SET1: its last byte repeats.
    assert_eq!(tr(b"abcd", false, false, &set("abcd"), &set("xy")), b"xyyy");
    // -ds: delete SET1, squeeze SET2.
    assert_eq!(tr(b"a1aa22b", true, true, &set("0-9"), &set("a")), b"ab");
}

#[test]
fn hexdump_matches_the_canonical_layout() {
    let dump = hexdump(b"Hello, Cellos!\n\x00\xff");
    assert_eq!(
        dump,
        "00000000  48 65 6c 6c 6f 2c 20 43  65 6c 6c 6f 73 21 0a 00  |Hello, Cellos!..|\n\
         00000010  ff                                                |.|\n\
         00000011\n"
    );
    assert_eq!(hexdump(b""), "00000000\n");
}

#[test]
fn diff_prints_unified_hunks_with_context() {
    assert_eq!(diff("a", b"same\n", "b", b"same\n"), Ok(None));
    let a = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
    let b = b"1\n2\nthree\n4\n5\n6\n7\n8\n9\n10\neleven\n";
    let out = String::from_utf8(diff("old", a, "new", b).unwrap().unwrap()).unwrap();
    assert_eq!(
        out,
        "--- old\n+++ new\n\
         @@ -1,6 +1,6 @@\n 1\n 2\n-3\n+three\n 4\n 5\n 6\n\
         @@ -8,3 +8,4 @@\n 8\n 9\n 10\n+eleven\n"
    );
    // Empty sides.
    let out = String::from_utf8(diff("a", b"", "b", b"x\n").unwrap().unwrap()).unwrap();
    assert_eq!(out, "--- a\n+++ b\n@@ -0,0 +1 @@\n+x\n");
    let out = String::from_utf8(diff("a", b"x", "b", b"x\n").unwrap().unwrap()).unwrap();
    assert!(out.ends_with("final newline\n"));
}

#[test]
fn the_edit_script_is_minimal_and_bounded() {
    let a: Vec<&[u8]> = vec![b"a", b"b", b"c", b"a", b"b", b"b", b"a"];
    let b: Vec<&[u8]> = vec![b"c", b"b", b"a", b"b", b"a", b"c"];
    let edits = edit_script(&a, &b, 100).unwrap();
    // The classic Myers example: distance 5.
    assert_eq!(edits.iter().filter(|e| **e != Edit::Keep).count(), 5);
    // Replaying the script gives `b`.
    let (mut ia, mut ib) = (0, 0);
    let mut rebuilt: Vec<&[u8]> = Vec::new();
    for e in &edits {
        match e {
            Edit::Keep => {
                assert_eq!(a[ia], b[ib]);
                rebuilt.push(a[ia]);
                ia += 1;
                ib += 1;
            }
            Edit::Delete => ia += 1,
            Edit::Insert => {
                rebuilt.push(b[ib]);
                ib += 1;
            }
        }
    }
    assert_eq!(rebuilt, b);
    let many: Vec<Vec<u8>> = (0..1000).map(|i| format!("{i}").into_bytes()).collect();
    let refs: Vec<&[u8]> = many.iter().map(Vec::as_slice).collect();
    assert!(edit_script(&refs, &[], 100).is_none());
    let text: Vec<u8> = many
        .iter()
        .flat_map(|l| l.iter().copied().chain(*b"\n"))
        .collect();
    assert!(
        diff("a", &text, "b", b"").is_err(),
        "1000 deletions exceed the bound"
    );
}

#[test]
fn stat_reports_kind_and_time() {
    let text = stat_text(
        "/data/f",
        3,
        wire::ipc::vfs_stat_kind::FILE,
        1_700_000_000_000_000_000,
        None,
    );
    assert_eq!(
        text,
        "  File: /data/f\n  Size: 3           Type: regular file\nAccess: (0644/-rw-r--r--)\nModify: 2023-11-14 22:13:20.000000000 +0000\n"
    );
    assert!(
        stat_text("/d", 0, wire::ipc::vfs_stat_kind::DIR, 0, Some(0o700))
            .ends_with("Type: directory\nAccess: (0700/drwx------)\nModify: -\n")
    );
}
