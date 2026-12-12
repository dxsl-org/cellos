//! The manual covers exactly the shell's commands, and `man` parses its argv.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

#[test]
fn pages_are_sorted_and_cover_every_command_once() {
    let names: Vec<&str> = PAGES.iter().map(|p| p.name).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names, sorted, "PAGES must be sorted without repeats");
    let mut expected: BTreeSet<&str> = crate::executor::BUILTINS.iter().copied().collect();
    expected.extend(["[", ".", "select", "where", "sort-by", "take", "to", "from"]);
    assert_eq!(names.iter().copied().collect::<BTreeSet<_>>(), expected);
    for page in PAGES {
        assert!(
            !page.summary.is_empty() && !page.synopsis.is_empty(),
            "{}",
            page.name
        );
        let synopsis = page.synopsis.trim_start_matches("... | ");
        assert!(synopsis.starts_with(page.name), "{} synopsis", page.name);
    }
}

#[test]
fn render_and_apropos() {
    let text = render(find("gzip").unwrap());
    assert!(text.starts_with("NAME\n    gzip - compress or decompress files\n\nSYNOPSIS\n"));
    assert!(text.contains("\nDESCRIPTION\n    Replaces FILE"));
    assert!(!render(find("pwd").unwrap()).contains("DESCRIPTION"));
    let hits: Vec<&str> = apropos("COMPRESS").iter().map(|p| p.name).collect();
    assert_eq!(hits, ["gunzip", "gzip", "zcat"]);
    assert!(apropos("no-such-word").is_empty());
    assert!(find("bash").is_none());
}

#[test]
fn arguments() {
    assert_eq!(parse(&argv(&["ls"])), Ok(Request::Pages(alloc::vec!["ls"])));
    assert_eq!(
        parse(&argv(&["--", "ls", "cat"])),
        Ok(Request::Pages(alloc::vec!["ls", "cat"]))
    );
    assert_eq!(parse(&argv(&["-k", "file"])), Ok(Request::Apropos("file")));
    assert_eq!(parse(&argv(&["--help"])), Ok(Request::Help));
    for bad in [&[][..], &["-k"], &["-x", "ls"], &["-k", "a", "b"]] {
        assert_eq!(parse(&argv(bad)), Err(USAGE), "{bad:?}");
    }
}
