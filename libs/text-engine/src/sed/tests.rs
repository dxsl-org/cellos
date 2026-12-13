use super::{compile, execute, run, SedState};
use alloc::string::String;
use alloc::vec::Vec;

fn sed(script: &str, suppress: bool, input: &str) -> Vec<String> {
    execute(script, suppress, input).expect("script should succeed")
}

const NUMS: &str = "1\n2\n3\n4\n5\n6\n";

#[test]
fn substitutes_and_expands_match() {
    let output = sed(r"s|foo([0-9]+)|<&>|gp", false, "foo12\nbar");
    assert_eq!(output, ["<foo12>", "<foo12>", "bar"]);
}

#[test]
fn supports_address_print_and_delete() {
    assert_eq!(
        sed(r"/^ERR/p", true, "OK\nERR one\nERR two"),
        ["ERR one", "ERR two"]
    );
    assert_eq!(sed(r"/^ERR/d", false, "OK\nERR one\nWARN"), ["OK", "WARN"]);
    assert_eq!(sed("2p", true, "one\ntwo\nthree"), ["two"]);
}

#[test]
fn several_commands_and_ranges() {
    assert_eq!(
        sed("s/1/one/;s/2/two/", false, NUMS),
        ["one", "two", "3", "4", "5", "6"]
    );
    assert_eq!(sed("2,4d", false, NUMS), ["1", "5", "6"]);
    assert_eq!(sed("2,4!d", false, NUMS), ["2", "3", "4"]);
    assert_eq!(sed("/3/,$p", true, NUMS), ["3", "4", "5", "6"]);
    assert_eq!(sed("/2/,+1d", false, NUMS), ["1", "4", "5", "6"]);
    assert_eq!(
        sed("/2/,/4/s/^/>/", false, NUMS),
        ["1", ">2", ">3", ">4", "5", "6"]
    );
    // An end line already behind the start makes a one-line range.
    assert_eq!(sed("4,2p", true, NUMS), ["4"]);
    assert_eq!(sed("$p", true, NUMS), ["6"]);
    assert_eq!(sed("$!d", false, NUMS), ["6"]);
    assert_eq!(sed("\n2p\n\n# comment\n3p\n", true, NUMS), ["2", "3"]);
}

#[test]
fn text_commands_append_insert_change() {
    assert_eq!(sed("2a after", false, "x\ny\n"), ["x", "y", "after"]);
    assert_eq!(sed("1i\\\nbefore", false, "x\ny\n"), ["before", "x", "y"]);
    assert_eq!(sed("$a\\end", false, "x\ny\n"), ["x", "y", "end"]);
    assert_eq!(
        sed("/y/c\\changed", false, "x\ny\nz\n"),
        ["x", "changed", "z"]
    );
    assert_eq!(sed("1,2c\\both", false, "x\ny\nz\n"), ["both", "z"]);
    assert_eq!(sed("1a one\n1a two", false, "x\n"), ["x", "one", "two"]);
}

#[test]
fn translate_groups_quit_and_line_numbers() {
    assert_eq!(sed("y/abc/xyz/", false, "aabbcc\n"), ["xxyyzz"]);
    // ERE-lite: `\(` is a literal parenthesis, so there is no group 2 to refer to.
    assert!(execute(r"s/\([a-z]*\)=\(.*\)/\2=\1/", false, "k=v\n").is_err());
    assert_eq!(
        sed(r"s/([a-z]+)=(.*)/\2=\1/", false, "key=val\n"),
        ["val=key"]
    );
    assert_eq!(sed("s/o/0/2", false, "foo boo\n"), ["fo0 boo"]);
    assert_eq!(sed("s/O/0/gI", false, "foo\n"), ["f00"]);
    assert_eq!(sed("/abc/Ip", true, "x\nABC\n"), ["ABC"]);
    assert_eq!(sed("2q", false, NUMS), ["1", "2"]);
    assert_eq!(sed("2Q", false, NUMS), ["1"]);
    assert_eq!(sed("=", false, "a\nb\n"), ["1", "a", "2", "b"]);
    let out = run(
        &compile("3q 5").unwrap(),
        false,
        &[NUMS],
        &mut SedState::default(),
    )
    .unwrap();
    assert_eq!((out.lines.len(), out.exit_code, out.quit), (3, 5, true));
}

#[test]
fn blocks_hold_space_and_next() {
    assert_eq!(
        sed("/2/,/3/{s/^/[/;s/$/]/}", false, "1\n2\n3\n4\n"),
        ["1", "[2]", "[3]", "4"]
    );
    assert_eq!(sed("2!{p}", true, "a\nb\nc\n"), ["a", "c"]);
    // tac: keep the hold space reversed and print it at the end.
    assert_eq!(sed("1!G;h;$!d", false, "a\nb\nc\n"), ["c\nb\na"]);
    assert_eq!(sed("x;$!d;x;G", false, "a\nb\n"), ["b\na"]);
    assert_eq!(sed("n;d", false, NUMS), ["1", "3", "5"]);
    assert_eq!(sed("$!n;s/^/>/", false, "a\nb\nc\n"), ["a", ">b", ">c"]);
}

#[test]
fn several_inputs_form_one_stream() {
    let script = compile("$p;1p").unwrap();
    let out = run(&script, true, &["a\nb\n", "c\n"], &mut SedState::default()).unwrap();
    assert_eq!(out.lines, ["a", "c"]);
    let out = run(
        &compile("=").unwrap(),
        true,
        &["a\n", "b\n"],
        &mut SedState::default(),
    )
    .unwrap();
    assert_eq!(out.lines, ["1", "2"]);
}
