use super::SedPattern;
use crate::sed::replacement::Replacement;

#[test]
fn regex_replace_supports_matched_expansion() {
    let pattern = SedPattern::compile(r"foo([0-9]+)", '/', false).expect("pattern compiles");
    let replacement = Replacement::compile(r"<&>", '/').expect("replacement compiles");
    let (out, changed) = pattern
        .replace("foo12 bar", &replacement, false, 1)
        .expect("replace works");
    assert!(changed);
    assert_eq!(out, "<foo12> bar");
}

#[test]
fn literal_replace_honors_global_flag() {
    let pattern = SedPattern::compile(r"a\|b", '|', false).expect("pattern compiles");
    let replacement = Replacement::compile("x", '|').expect("replacement compiles");
    let (out, changed) = pattern
        .replace("a|b a|b", &replacement, true, 1)
        .expect("replace works");
    assert!(changed);
    assert_eq!(out, "x x");
}

#[test]
fn groups_occurrences_and_case() {
    let pattern = SedPattern::compile(r"([a-z]+)=([0-9]+)", '/', false).unwrap();
    assert_eq!(pattern.groups(), 2);
    let swap = Replacement::compile(r"\2:\1", '/').unwrap();
    let (out, _) = pattern.replace("a=1 b=2 c=3", &swap, false, 2).unwrap();
    assert_eq!(out, "a=1 2:b c=3");
    let (out, _) = pattern.replace("a=1 b=2 c=3", &swap, true, 2).unwrap();
    assert_eq!(out, "a=1 2:b 3:c");
    let literal = SedPattern::compile("o", '/', false).unwrap();
    let x = Replacement::compile("0", '/').unwrap();
    assert_eq!(
        literal.replace("foo boo", &x, false, 3).unwrap().0,
        "foo b0o"
    );
    assert!(!literal.replace("foo", &x, false, 3).unwrap().1);
    let nocase = SedPattern::compile("abc", '/', true).unwrap();
    assert!(nocase.is_match("xABCx"));
    assert_eq!(nocase.replace("ABC", &x, false, 1).unwrap().0, "0");
}
