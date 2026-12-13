use super::*;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

#[test]
fn canonicalize_folds_dots_and_follows_links() {
    let links: BTreeMap<&str, &str> = [
        ("/data/l", "/srv/real"),
        ("/data/rel", "sub/x"),
        ("/data/loop", "/data/loop"),
    ]
    .into_iter()
    .collect();
    let mut read = |p: &str| links.get(p).map(|t| String::from(*t));
    assert_eq!(
        canonicalize("/data", "a/./b/../c", &mut read),
        Ok(String::from("/data/a/c"))
    );
    assert_eq!(
        canonicalize("/data", "l/f", &mut read),
        Ok(String::from("/srv/real/f"))
    );
    assert_eq!(
        canonicalize("/", "/data/rel", &mut read),
        Ok(String::from("/data/sub/x"))
    );
    assert_eq!(
        canonicalize("/", "/../..", &mut read),
        Ok(String::from("/"))
    );
    assert!(canonicalize("/", "/data/loop", &mut read).is_err());
}

#[test]
fn mktemp_template_needs_three_trailing_xs() {
    let random = [0u8, 1, 25, 26, 61, 62, 200, 5, 9, 10];
    assert_eq!(
        fill_template("tmp.XXX", &random).as_deref(),
        Some("tmp.ABZ")
    );
    assert_eq!(
        fill_template("/tmp/aXXXXX", &random).as_deref(),
        Some("/tmp/aABZa9")
    );
    assert_eq!(fill_template("tmp.XX", &random), None);
    assert_eq!(fill_template("XXXa", &random), None);
}

fn ev(words: &[&str]) -> Result<String, ExprError> {
    expr_eval(&s(words))
}

#[test]
fn expr_arithmetic_comparison_and_logic() {
    assert_eq!(ev(&["1", "+", "2", "*", "3"]).unwrap(), "7");
    assert_eq!(ev(&["(", "1", "+", "2", ")", "*", "3"]).unwrap(), "9");
    assert_eq!(ev(&["7", "/", "2"]).unwrap(), "3");
    assert_eq!(ev(&["-7", "%", "3"]).unwrap(), "-1");
    assert_eq!(ev(&["10", "<", "9"]).unwrap(), "0");
    assert_eq!(ev(&["a", "<", "b"]).unwrap(), "1");
    assert_eq!(ev(&["abc", "=", "abc"]).unwrap(), "1");
    assert_eq!(ev(&["", "|", "x"]).unwrap(), "x");
    assert_eq!(ev(&["0", "|", ""]).unwrap(), "0");
    assert_eq!(ev(&["a", "&", "0"]).unwrap(), "0");
    assert_eq!(ev(&["a", "&", "b"]).unwrap(), "a");
    assert!(ev(&["1", "/", "0"]).is_err());
    assert!(ev(&["a", "+", "1"]).is_err());
    assert!(ev(&["1", "+"]).is_err());
    assert!(ev(&["(", "1"]).is_err());
    assert!(ev(&["1", "2"]).is_err());
    assert!(ev(&[]).is_err());
}

#[test]
fn expr_string_functions_and_match() {
    assert_eq!(ev(&["length", "hello"]).unwrap(), "5");
    assert_eq!(ev(&["substr", "hello", "2", "3"]).unwrap(), "ell");
    assert_eq!(ev(&["substr", "hello", "0", "3"]).unwrap(), "");
    assert_eq!(ev(&["index", "hello", "lo"]).unwrap(), "3");
    assert_eq!(ev(&["index", "hello", "z"]).unwrap(), "0");
    assert_eq!(ev(&["main.c", ":", "\\(.*\\)\\.c"]).unwrap(), "main");
    assert_eq!(ev(&["abc12", ":", "[a-z]*"]).unwrap(), "3");
    assert_eq!(ev(&["match", "abc", "b"]).unwrap(), "0");
    assert_eq!(ev(&["+", "length"]).unwrap(), "length");
    assert!(expr_null("0") && expr_null("") && expr_null("-00"));
    assert!(!expr_null("a") && !expr_null("10") && !expr_null("-"));
}

const OLD: &[u8] = b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";

#[test]
fn patch_applies_a_diff_u_of_this_shell() {
    let new = b"one\ntwo\nTHREE\nfour\nfive\nsix\nseven\neight\nnine\nten\neleven\n";
    let diff = crate::cmd_text::diff("a.txt", OLD, "b.txt", new)
        .unwrap()
        .unwrap();
    let files = parse_patch(&diff).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].old.as_str(), files[0].new.as_str()),
        ("a.txt", "b.txt")
    );
    assert_eq!(apply_hunks(OLD, &files[0].hunks, false).unwrap(), new);
    assert_eq!(apply_hunks(new, &files[0].hunks, true).unwrap(), OLD);
}

#[test]
fn patch_finds_a_shifted_hunk_and_rejects_a_mismatch() {
    let diff = b"--- a/f\t2024-01-01\n+++ b/f\n@@ -2,3 +2,3 @@\n two\n-three\n+3\n four\n";
    let files = parse_patch(diff).unwrap();
    assert_eq!(files[0].old, "a/f");
    let shifted = [b"zero\n".as_slice(), OLD].concat();
    let out = apply_hunks(&shifted, &files[0].hunks, false).unwrap();
    assert!(out.starts_with(b"zero\none\ntwo\n3\nfour\n"));
    assert_eq!(apply_hunks(b"x\ny\n", &files[0].hunks, false), Err(1));
}

#[test]
fn patch_creates_files_and_keeps_missing_final_newlines() {
    let create = b"--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
    let files = parse_patch(create).unwrap();
    assert_eq!(
        apply_hunks(b"", &files[0].hunks, false).unwrap(),
        b"hello\nworld\n"
    );
    let no_eol = b"--- a\n+++ b\n@@ -1 +1 @@\n-x\n\\ No newline at end of file\n+y\n\\ No newline at end of file\n";
    let files = parse_patch(no_eol).unwrap();
    let hunk = &files[0].hunks[0];
    assert!(hunk.old_no_eol && hunk.new_no_eol);
    assert_eq!(apply_hunks(b"x", &files[0].hunks, false).unwrap(), b"y");
    let add_eol = b"--- a\n+++ b\n@@ -1 +1 @@\n-x\n\\ No newline at end of file\n+x\n";
    let files = parse_patch(add_eol).unwrap();
    assert_eq!(apply_hunks(b"x", &files[0].hunks, false).unwrap(), b"x\n");
}

#[test]
fn patch_parses_git_diffs_with_several_files() {
    let git = b"diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -1,2 +1 @@\n k\n-gone\n";
    let files = parse_patch(git).unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(
        apply_hunks(b"k\ngone\n", &files[1].hunks, false).unwrap(),
        b"k\n"
    );
    assert!(parse_patch(b"no diff here\n").is_err());
    assert!(parse_patch(b"--- a\n+++ b\n@@ -1,3 +1,3 @@\n x\n").is_err());
}

#[test]
fn strip_components_follows_p() {
    assert_eq!(
        strip_components("a/src/x.rs", Some(1)).as_deref(),
        Some("src/x.rs")
    );
    assert_eq!(
        strip_components("a/src/x.rs", Some(0)).as_deref(),
        Some("a/src/x.rs")
    );
    assert_eq!(
        strip_components("a/src/x.rs", None).as_deref(),
        Some("x.rs")
    );
    assert_eq!(strip_components("x", Some(1)), None);
    assert_eq!(
        strip_components("/dev/null", Some(1)).as_deref(),
        Some("/dev/null")
    );
}

#[test]
fn file_names_formats_by_content() {
    let mut elf = vec![0u8; 64];
    elf[..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2;
    elf[5] = 1;
    elf[16] = 2;
    elf[18] = 0xf3;
    assert_eq!(
        describe_content(&elf, 64),
        "ELF 64-bit LSB executable, RISC-V"
    );
    elf[16] = 3;
    elf[18] = 0x3e;
    assert_eq!(
        describe_content(&elf, 64),
        "ELF 64-bit LSB shared object, x86-64"
    );
    assert_eq!(
        describe_content(b"\x1f\x8b\x08\0", 4),
        "gzip compressed data"
    );
    let mut tar = vec![0u8; 512];
    tar[257..262].copy_from_slice(b"ustar");
    tar[0] = b'f';
    assert_eq!(describe_content(&tar, 512), "POSIX tar archive");
    assert_eq!(describe_content(b"hello\n", 6), "ASCII text");
    assert_eq!(
        describe_content("h\u{e9}\n".as_bytes(), 4),
        "Unicode text, UTF-8 text"
    );
    assert_eq!(
        describe_content(b"a\r\nb\r\n", 6),
        "ASCII text, with CRLF line terminators"
    );
    assert_eq!(
        describe_content(b"#!/usr/bin/env python3\nprint(1)\n", 30),
        "python3 script, ASCII text executable"
    );
    assert_eq!(
        describe_content(b"#!/bin/sh\n", 10),
        "/bin/sh script, ASCII text executable"
    );
    assert_eq!(describe_content(b"\0\x01\x02", 3), "data");
    assert_eq!(describe_content(b"", 0), "empty");
    // A UTF-8 sequence cut by the 1 KiB head is still text.
    assert_eq!(
        describe_content(&"\u{e9}".as_bytes()[..1], 10),
        "Unicode text, UTF-8 text"
    );
}

#[test]
fn tree_draws_sorted_branches_and_counts() {
    let fs: BTreeMap<&str, Vec<(String, bool)>> = [
        (
            "/p",
            vec![
                (String::from("src"), true),
                (String::from("README"), false),
                (String::from(".git"), true),
            ],
        ),
        (
            "/p/src",
            vec![
                (String::from("main.rs"), false),
                (String::from("lib"), true),
            ],
        ),
        ("/p/src/lib", vec![(String::from("a.rs"), false)]),
        ("/p/.git", vec![(String::from("HEAD"), false)]),
    ]
    .into_iter()
    .collect();
    let mut list = |dir: &str| fs.get(dir).cloned();
    let mut text = String::new();
    let counts = render_tree("/p", &TreeOptions::default(), &mut list, &mut text);
    assert_eq!(
        text,
        "\u{251c}\u{2500}\u{2500} README\n\u{2514}\u{2500}\u{2500} src\n    \u{251c}\u{2500}\u{2500} lib\n    \u{2502}   \u{2514}\u{2500}\u{2500} a.rs\n    \u{2514}\u{2500}\u{2500} main.rs\n"
    );
    assert_eq!(counts, TreeCounts { dirs: 2, files: 3 });
    assert_eq!(tree_summary(counts, false), "2 directories, 3 files");
    let mut text = String::new();
    let options = TreeOptions {
        all: true,
        dirs_only: true,
        level: Some(1),
    };
    let counts = render_tree("/p", &options, &mut list, &mut text);
    assert_eq!(
        text,
        "\u{251c}\u{2500}\u{2500} .git\n\u{2514}\u{2500}\u{2500} src\n"
    );
    assert_eq!(tree_summary(counts, true), "2 directories");
    assert_eq!(
        tree_summary(TreeCounts { dirs: 1, files: 1 }, false),
        "1 directory, 1 file"
    );
}
