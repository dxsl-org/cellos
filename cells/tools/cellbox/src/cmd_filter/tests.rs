use super::*;
use alloc::string::ToString;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn lines(n: Unit, count: usize, signed: bool) -> Span {
    Span {
        unit: n,
        count,
        signed,
    }
}

#[test]
fn head_counts_lines_and_bytes() {
    let data = b"a\nb\nc\nd";
    assert_eq!(head_bytes(data, lines(Unit::Lines, 2, false)), b"a\nb\n");
    assert_eq!(head_bytes(data, lines(Unit::Lines, 9, false)), data);
    assert_eq!(head_bytes(data, lines(Unit::Lines, 1, true)), b"a\nb\nc\n");
    assert_eq!(head_bytes(data, lines(Unit::Bytes, 3, false)), b"a\nb");
    assert_eq!(head_bytes(data, lines(Unit::Bytes, 2, true)), b"a\nb\nc");
    assert_eq!(head_bytes(b"", lines(Unit::Lines, 2, false)), b"");
}

#[test]
fn tail_counts_lines_and_bytes() {
    let data = b"a\nb\nc\n";
    assert_eq!(tail_bytes(data, lines(Unit::Lines, 2, false)), b"b\nc\n");
    assert_eq!(tail_bytes(data, lines(Unit::Lines, 2, true)), b"b\nc\n");
    assert_eq!(tail_bytes(data, lines(Unit::Lines, 0, false)), b"");
    assert_eq!(tail_bytes(data, lines(Unit::Bytes, 2, false)), b"c\n");
    assert_eq!(tail_bytes(data, lines(Unit::Bytes, 3, true)), b"b\nc\n");
    assert_eq!(tail_bytes(b"x\ny", lines(Unit::Lines, 1, false)), b"y");
}

#[test]
fn head_tail_flags() {
    let head = parse_head_tail(&s(&["-c", "5", "f", "g"]), false).unwrap();
    assert_eq!(head.span, lines(Unit::Bytes, 5, false));
    assert_eq!(head.files, s(&["f", "g"]));
    assert_eq!(
        parse_head_tail(&s(&["-n-2"]), false).unwrap().span,
        lines(Unit::Lines, 2, true)
    );
    assert_eq!(
        parse_head_tail(&s(&["-3"]), false).unwrap().span,
        lines(Unit::Lines, 3, false)
    );
    assert_eq!(
        parse_head_tail(&s(&["-c1k"]), false).unwrap().span,
        lines(Unit::Bytes, 1024, false)
    );
    let tail = parse_head_tail(&s(&["-f", "-n", "+3", "-s", "2", "-q", "log"]), true).unwrap();
    assert!(tail.follow);
    assert_eq!(tail.span, lines(Unit::Lines, 3, true));
    assert_eq!((tail.sleep_secs, tail.headers), (2, Some(false)));
    assert_eq!(
        parse_head_tail(&s(&["+2"]), true).unwrap().span,
        lines(Unit::Lines, 2, true)
    );
    assert!(parse_head_tail(&s(&["-f"]), false).is_err());
    assert!(parse_head_tail(&s(&["-n", "x"]), true).is_err());
    assert!(parse_head_tail(&s(&["-n"]), true).is_err());
}

fn sorted(args: &[&str], text: &str) -> String {
    let plan = parse_sort(&s(args)).unwrap();
    let out: Vec<&[u8]> = sort_records(&plan, records(text.as_bytes(), plan.zero));
    out.iter()
        .map(|l| core::str::from_utf8(l).unwrap())
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn sort_whole_line_orders() {
    let data = "10\n9\nb\n-2\n9\n1.5x\n";
    assert_eq!(sorted(&[], data), "-2,1.5x,10,9,9,b");
    assert_eq!(sorted(&["-n"], data), "-2,b,1.5x,9,9,10");
    assert_eq!(sorted(&["-nru"], data), "10,9,1.5x,b,-2");
    assert_eq!(sorted(&["-f"], "b\nA\na\nB\n"), "A,a,B,b");
    assert_eq!(sorted(&["-h"], "1G\n2K\n3M\n10\n"), "10,2K,3M,1G");
    assert_eq!(
        sorted(&["-V"], "v1.10\nv1.2\nv1.9\nv1.02\n"),
        "v1.02,v1.2,v1.9,v1.10"
    );
}

#[test]
fn sort_keys_and_separator() {
    let csv = "b,3\na,10\nc,2\n";
    assert_eq!(sorted(&["-t", ",", "-k", "2n"], csv), "c,2,b,3,a,10");
    assert_eq!(sorted(&["-t,", "-k2,2nr"], csv), "a,10,b,3,c,2");
    assert_eq!(sorted(&["-t", ",", "-k1,1"], csv), "a,10,b,3,c,2");
    // Blank-separated fields keep their leading blanks unless -b.
    let ws = "x  2\ny 10\nz 1\n";
    assert_eq!(sorted(&["-k2n"], ws), "z 1,x  2,y 10");
    assert_eq!(
        sorted(&["-k", "2.2"], "a 19\nb 21\nc 30\n"),
        "a 19,b 21,c 30"
    );
    assert_eq!(
        sorted(&["-k", "2.2b"], "a 19\nb 21\nc 30\n"),
        "c 30,b 21,a 19"
    );
    // Ties fall back to the whole line; -s keeps the input order.
    assert_eq!(sorted(&["-t,", "-k2n"], "b,1\na,1\n"), "a,1,b,1");
    assert_eq!(sorted(&["-s", "-t,", "-k2n"], "b,1\na,1\n"), "b,1,a,1");
    // -u compares keys only.
    assert_eq!(sorted(&["-u", "-t,", "-k2n"], "b,1\na,1\nc,2\n"), "b,1,c,2");
}

#[test]
fn sort_zero_terminated_and_check() {
    assert_eq!(sorted(&["-z"], "b\0a\0"), "a,b");
    let plan = parse_sort(&s(&["-c", "-n"])).unwrap();
    let data = records(b"1\n3\n2\n", false);
    assert_eq!(first_disorder(&plan, &data), Some((3, &b"2"[..])));
    assert_eq!(first_disorder(&plan, &records(b"1\n2\n", false)), None);
}

#[test]
fn sort_parse_errors() {
    for bad in [
        &["-k"][..],
        &["-k0"],
        &["-k1x"],
        &["-t", "ab"],
        &["-q"],
        &["--bogus"],
    ] {
        assert!(parse_sort(&s(bad)).is_err(), "{bad:?}");
    }
    let plan = parse_sort(&s(&["-o", "out", "-t\\t", "in"])).unwrap();
    assert_eq!(plan.output.as_deref(), Some("out"));
    assert_eq!(plan.separator, Some(b'\t'));
    assert_eq!(plan.files, s(&["in"]));
}

#[test]
fn version_compare_handles_leading_zeros_and_prefixes() {
    assert_eq!(version_cmp(b"a2", b"a10"), Ordering::Less);
    assert_eq!(version_cmp(b"a010", b"a10"), Ordering::Equal);
    assert_eq!(version_cmp(b"1.2", b"1.2.1"), Ordering::Less);
}
