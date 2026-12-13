use super::{bre_prefix_match, CompiledPattern, PatternKind, PrefixMatch};
use alloc::string::String;

fn m(pattern: &str, text: &str) -> PrefixMatch {
    bre_prefix_match(pattern, text).expect("pattern compiles")
}

#[test]
fn expr_match_counts_the_anchored_prefix() {
    assert_eq!(m("[a-z]*", "abc123"), PrefixMatch::Length(3));
    assert_eq!(m("abc", "abcdef"), PrefixMatch::Length(3));
    assert_eq!(m("b", "abc"), PrefixMatch::Length(0));
    assert_eq!(m(".*", "hello"), PrefixMatch::Length(5));
    assert_eq!(m("a\\{2\\}", "aaa"), PrefixMatch::Length(2));
}

#[test]
fn expr_match_returns_the_first_group() {
    assert_eq!(
        m("\\([a-z]*\\)\\.c", "main.c"),
        PrefixMatch::Group(String::from("main"))
    );
    assert_eq!(m("v\\([0-9]*\\)", "x1"), PrefixMatch::Group(String::new()));
    assert_eq!(
        m(".*-\\(.*\\)", "a-b-c"),
        PrefixMatch::Group(String::from("c"))
    );
}

#[test]
fn bre_literals_and_brackets() {
    assert_eq!(m("a+b", "a+b"), PrefixMatch::Length(3));
    assert_eq!(m("(x)", "(x)"), PrefixMatch::Length(3));
    assert_eq!(m("*a", "*a"), PrefixMatch::Length(2));
    assert_eq!(m("a\\+", "aaab"), PrefixMatch::Length(3));
    assert_eq!(m("[[:digit:]]*", "42x"), PrefixMatch::Length(2));
    assert_eq!(m("[]a]*", "]a]b"), PrefixMatch::Length(3));
    assert_eq!(m("[^ ]*", "ab cd"), PrefixMatch::Length(2));
    assert!(bre_prefix_match("\\(", "x").is_err());
}

#[test]
fn find_at_reports_byte_ranges() {
    let fixed = CompiledPattern::compile(PatternKind::Fixed, "ab", true).unwrap();
    assert_eq!(fixed.find_at("xAbab", 0), Some((1, 3)));
    assert_eq!(fixed.find_at("xAbab", 2), Some((3, 5)));
    assert_eq!(fixed.find_at("xAbab", 4), None);
    let re = CompiledPattern::compile(PatternKind::ERELite, "^a|b+", false).unwrap();
    assert_eq!(re.find_at("abbb", 0), Some((0, 1)));
    // `^` keeps meaning the start of the haystack.
    assert_eq!(re.find_at("aa bb", 1), Some((3, 5)));
    assert_eq!(re.find_at("ab", 9), None);
}
