use super::parse::parse;
use super::{execute, push_input, LoadedInput};
use crate::records::MAX_INPUT_BYTES;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// Every case here uses only inline operands, so the `-f` reader must never run.
fn no_pattern_files(path: &str) -> Result<String, String> {
    unreachable!("unexpected pattern-file read of {path}")
}

fn cfg(args: &[&str]) -> super::Config {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    parse(&owned, &mut no_pattern_files).expect("config should parse")
}

fn input(label: Option<&str>, text: &str) -> LoadedInput {
    LoadedInput {
        label: label.map(str::to_owned),
        text: text.to_owned(),
    }
}

#[test]
fn grep_prefixes_multiple_files() {
    let outcome = execute(
        &cfg(&["-n", "foo", "a", "b"]),
        &[input(Some("a"), "foo\n"), input(Some("b"), "bar\nfoo\n")],
    )
    .unwrap();
    assert_eq!(outcome.status.exit_code(), 0);
    assert_eq!(outcome.output, "a:1:foo\nb:2:foo\n");
}

#[test]
fn grep_quiet_suppresses_output() {
    let outcome = execute(&cfg(&["-q", "foo"]), &[input(None, "foo\nbar\n")]).unwrap();
    assert_eq!(outcome.status.exit_code(), 0);
    assert!(outcome.output.is_empty());
}

#[test]
fn grep_exact_line_uses_ascii_matching() {
    let outcome = execute(
        &cfg(&["-Fxi", "alpha"]),
        &[input(None, "ALPHA\nalphabeta\n")],
    )
    .unwrap();
    assert_eq!(outcome.output, "ALPHA\n");
}

#[test]
fn grep_regex_and_invert_compose() {
    let outcome = execute(
        &cfg(&["-Evn", "^[A-Z]+$"]),
        &[input(None, "ABC\nabc\nXYZ\n")],
    )
    .unwrap();
    assert_eq!(outcome.output, "2:abc\n");
}

#[test]
fn grep_counts_per_input_and_reports_no_match() {
    let outcome = execute(&cfg(&["-cH", "zzz"]), &[input(Some("a"), "foo\nbar\n")]).unwrap();
    assert_eq!(outcome.status.exit_code(), 1);
    assert_eq!(outcome.output, "a:0\n");
}

#[test]
fn grep_rejects_unknown_flags() {
    let err = parse(
        &[String::from("-z"), String::from("foo")],
        &mut no_pattern_files,
    )
    .unwrap_err();
    assert_eq!(err.message(), "unknown flag '-z'");
}

#[test]
fn grep_reports_invalid_pattern_as_error() {
    let err = execute(&cfg(&["-E", "a{2,1}"]), &[input(None, "aa\n")]).unwrap_err();
    assert!(!err.is_empty(), "compile failure must carry a diagnostic");
}

#[test]
fn aggregate_input_budget_rejects_the_first_excess_byte() {
    let mut inputs: Vec<LoadedInput> = Vec::new();
    let mut total = 0;
    push_input(
        &mut inputs,
        &mut total,
        None,
        String::from_utf8(vec![b'a'; MAX_INPUT_BYTES]).unwrap(),
    )
    .unwrap();
    assert!(push_input(&mut inputs, &mut total, None, String::from("b")).is_err());
    assert_eq!(inputs.len(), 1);
    assert_eq!(total, MAX_INPUT_BYTES);
}

const TEXT: &str = "a\nfoo 1\nb\nc\nd\nfoo 2\ne\nf\ng\nh\nfoo 3\n";

fn run(args: &[&str], inputs: &[LoadedInput]) -> String {
    execute(&cfg(args), inputs).unwrap().output
}

#[test]
fn grep_context_lines_and_group_separators() {
    let one = [input(Some("t"), TEXT)];
    assert_eq!(
        run(&["-A1", "foo"], &one),
        "foo 1\nb\n--\nfoo 2\ne\n--\nfoo 3\n"
    );
    assert_eq!(
        run(&["-B", "1", "-n", "foo"], &one),
        "1-a\n2:foo 1\n--\n5-d\n6:foo 2\n--\n10-h\n11:foo 3\n"
    );
    // Overlapping windows merge without a separator.
    assert_eq!(run(&["-C2", "foo 2"], &one), "c\nd\nfoo 2\ne\nf\n");
    assert_eq!(
        run(&["--context=3", "foo"], &one),
        "a\nfoo 1\nb\nc\nd\nfoo 2\ne\nf\ng\nh\nfoo 3\n"
    );
    let two = [input(Some("x"), "k\nfoo\n"), input(Some("y"), "foo\nk\n")];
    assert_eq!(run(&["-A1", "foo"], &two), "x:foo\n--\ny:foo\ny-k\n");
}

#[test]
fn grep_lists_names_with_and_without_matches() {
    let inputs = [
        input(Some("a"), "foo\n"),
        input(Some("b"), "bar\n"),
        input(Some("c"), "foo\nfoo\n"),
    ];
    assert_eq!(run(&["-l", "foo"], &inputs), "a\nc\n");
    let outcome = execute(&cfg(&["-L", "foo"]), &inputs).unwrap();
    assert_eq!(
        (outcome.output.as_str(), outcome.status.exit_code()),
        ("b\n", 0)
    );
    let outcome = execute(&cfg(&["-L", "o"]), &inputs[..1]).unwrap();
    assert_eq!(
        (outcome.output.as_str(), outcome.status.exit_code()),
        ("", 1)
    );
}

#[test]
fn grep_only_matching_and_word_boundaries() {
    let one = [input(None, "foo=1 bar=22\nnothing\nfoobar foo\n")];
    assert_eq!(run(&["-oE", "[a-z]+=[0-9]+"], &one), "foo=1\nbar=22\n");
    assert_eq!(run(&["-on", "foo"], &one), "1:foo\n3:foo\n3:foo\n");
    assert_eq!(run(&["-w", "foo"], &one), "foo=1 bar=22\nfoobar foo\n");
    assert_eq!(run(&["-ow", "foo"], &one), "foo\nfoo\n");
    assert_eq!(run(&["-cw", "bar"], &one), "1\n");
    assert_eq!(
        run(&["-wE", "fo+"], &[input(None, "foox fooo_ fo\n")]),
        "foox fooo_ fo\n"
    );
    assert_eq!(
        run(&["-owE", "fo+"], &[input(None, "foox fooo_ fo\n")]),
        "fo\n"
    );
    assert_eq!(run(&["-oi", "AB"], &[input(None, "xaBab\n")]), "aB\nab\n");
}

#[test]
fn grep_max_count_and_name_flags() {
    let one = [input(Some("f"), TEXT)];
    assert_eq!(run(&["-m2", "foo"], &one), "foo 1\nfoo 2\n");
    assert_eq!(run(&["-m", "1", "-A1", "foo"], &one), "foo 1\nb\n");
    assert_eq!(run(&["-c", "--max-count=2", "foo"], &one), "2\n");
    assert_eq!(run(&["-H", "-m1", "foo"], &one), "f:foo 1\n");
    let two = [input(Some("x"), "foo\n"), input(Some("y"), "foo\n")];
    assert_eq!(run(&["-h", "foo"], &two), "foo\nfoo\n");
    assert_eq!(
        run(&["--with-filename", "-n", "foo"], &two),
        "x:1:foo\ny:1:foo\n"
    );
    assert_eq!(
        run(&["-H", "foo"], &[input(None, "foo\n")]),
        "(standard input):foo\n"
    );
}

#[test]
fn grep_long_options_and_walk_filters_parse() {
    let c = cfg(&[
        "--include=*.rs",
        "--exclude=*_test.rs",
        "--exclude-dir=target",
        "-r",
        "--ignore-case",
        "x",
        "src",
    ]);
    assert_eq!(c.includes, ["*.rs"]);
    assert_eq!(c.excludes, ["*_test.rs"]);
    assert_eq!(c.exclude_dirs, ["target"]);
    assert!(c.recursive && c.case_insensitive);
    for bad in [
        &["--include", "x"][..],
        &["--bogus", "x"],
        &["-A", "x", "y"],
        &["-C"],
        &["--count=1", "x"],
    ] {
        let owned: Vec<String> = bad.iter().map(|a| a.to_string()).collect();
        assert!(parse(&owned, &mut no_pattern_files).is_err(), "{bad:?}");
    }
}
