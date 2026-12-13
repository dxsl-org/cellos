use super::*;
use alloc::string::String;
use alloc::vec::Vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

#[test]
fn md5_matches_rfc_1321_vectors() {
    assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        hex(&md5(b"The quick brown fox jumps over the lazy dog")),
        "9e107d9d372bb6826bd81d3542a419d6"
    );
    let eighty =
        b"12345678901234567890123456789012345678901234567890123456789012345678901234567890";
    assert_eq!(hex(&md5(eighty)), "57edf4a22be3c955ac49da2e2107b67a");
    assert_eq!(
        hex(&ostd::session::sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn check_lines_accept_text_and_binary_mode() {
    let h = "d41d8cd98f00b204e9800998ecf8427e";
    assert_eq!(parse_check_line(&format!("{h}  a b"), 32), Some((h, "a b")));
    assert_eq!(parse_check_line(&format!("{h} *f"), 32), Some((h, "f")));
    assert_eq!(parse_check_line(&format!("{h} f"), 32), None);
    assert_eq!(parse_check_line("zz  f", 2), None);
    assert_eq!(parse_check_line(h, 32), None);
}

#[test]
fn cmp_reports_first_difference_or_eof() {
    assert_eq!(cmp_bytes(b"abc", b"abc"), Ok(None));
    assert_eq!(cmp_bytes(b"a\nbc", b"a\nbd"), Ok(Some((4, 2))));
    assert_eq!(cmp_bytes(b"ab", b"abc"), Err((true, 2, 1)));
    assert_eq!(cmp_bytes(b"a\nb\n", b"a\n"), Err((false, 2, 1)));
    assert_eq!(cmp_bytes(b"", b"x"), Err((true, 0, 1)));
}

#[test]
fn nl_numbers_non_empty_lines_by_default() {
    let o = NlOptions::default();
    assert_eq!(text(nl(b"a\n\nb\n", &o)), "     1\ta\n       \n     2\tb\n");
    let all = NlOptions {
        style: b'a',
        width: 2,
        sep: String::from(": "),
        start: 10,
        incr: 5,
    };
    assert_eq!(text(nl(b"a\n\nb", &all)), "10: a\n15: \n20: b\n");
    let (parsed, files) = parse_nl(&s(&["-ba", "-w", "3", "f"])).unwrap();
    assert_eq!((parsed.style, parsed.width, files), (b'a', 3, s(&["f"])));
    assert!(parse_nl(&s(&["-b", "x"])).is_err());
}

#[test]
fn rev_and_tac() {
    assert_eq!(text(rev(b"abc\nh\xc3\xa9\n")), "cba\n\u{e9}h\n");
    assert_eq!(text(tac(b"1\n2\n3\n")), "3\n2\n1\n");
    assert_eq!(text(tac(b"1\n2")), "2\n1\n");
    assert!(tac(b"").is_empty());
}

#[test]
fn paste_joins_columns_and_serial() {
    let a = b"1\n2\n3\n".to_vec();
    let b = b"x\ny\n".to_vec();
    let tab = paste_delims("\\t");
    assert_eq!(
        text(paste(&[a.clone(), b.clone()], &tab, false)),
        "1\tx\n2\ty\n3\t\n"
    );
    assert_eq!(text(paste(&[a.clone(), b], &tab, true)), "1\t2\t3\nx\ty\n");
    assert_eq!(
        text(paste(&[a.clone()], &paste_delims(","), true)),
        "1,2,3\n"
    );
    assert_eq!(text(paste(&[a], &paste_delims("\\0"), true)), "123\n");
    assert_eq!(paste_delims(",;"), [Some(','), Some(';')]);
}

#[test]
fn fold_wraps_at_width_and_blanks() {
    assert_eq!(text(fold(b"abcdefg\n", 3, false)), "abc\ndef\ng\n");
    assert_eq!(text(fold(b"ab cd ef\n", 6, true)), "ab cd \nef\n");
    assert_eq!(text(fold(b"short\n", 80, true)), "short\n");
}

#[test]
fn column_table_and_fill() {
    assert_eq!(
        text(column_table(b"a bb c\nddd e f\n", None, "  ")),
        "a    bb  c\nddd  e   f\n"
    );
    assert_eq!(
        text(column_table(b"x:y\nlong:z\n", Some(":"), " | ")),
        "x    | y\nlong | z\n"
    );
    assert_eq!(text(column_fill(b"a\nb\nc\nd\ne\n", 9)), "a  c  e\nb  d\n");
    assert_eq!(text(column_fill(b"a\nb\n", 80)), "a  b\n");
}

#[test]
fn comm_three_columns() {
    let a = b"a\nb\nd\n";
    let b = b"b\nc\nd\n";
    assert_eq!(text(comm(a, b, [true; 3])), "a\n\t\tb\n\tc\n\t\td\n");
    assert_eq!(text(comm(a, b, [false, false, true])), "b\nd\n");
    assert_eq!(text(comm(a, b, [true, false, false])), "a\n");
}

#[test]
fn join_pairs_unpaired_and_separators() {
    let a = b"1 alice\n2 bob\n4 dan\n";
    let b = b"1 red\n2 blue\n2 green\n3 grey\n";
    let o = JoinOptions {
        field: [1, 1],
        ..JoinOptions::default()
    };
    assert_eq!(
        text(join(a, b, &o)),
        "1 alice red\n2 bob blue\n2 bob green\n"
    );
    let left = JoinOptions {
        field: [1, 1],
        unpaired: [true, false],
        ..JoinOptions::default()
    };
    assert_eq!(
        text(join(a, b, &left)),
        "1 alice red\n2 bob blue\n2 bob green\n4 dan\n"
    );
    let only = JoinOptions {
        field: [1, 1],
        unpaired: [false, true],
        only_unpaired: true,
        ..JoinOptions::default()
    };
    assert_eq!(text(join(a, b, &only)), "3 grey\n");
    let csv = JoinOptions {
        sep: Some(','),
        field: [2, 1],
        ..JoinOptions::default()
    };
    assert_eq!(text(join(b"x,k\n", b"k,v\n", &csv)), "k,x,v\n");
    let (parsed, files) = parse_join(&s(&["-t", ":", "-1", "2", "-v", "1", "a", "b"])).unwrap();
    assert_eq!(parsed.sep, Some(':'));
    assert_eq!(parsed.field, [2, 1]);
    assert!(parsed.only_unpaired && parsed.unpaired[0]);
    assert_eq!(files, [String::from("a"), String::from("b")]);
    assert!(parse_join(&s(&["a"])).is_err());
}

#[test]
fn od_formats_types_and_collapses_repeats() {
    let t = |spec| parse_od_type(spec).unwrap();
    assert_eq!(od(b"AB", t("x1"), b'x', false), "000000 41 42\n000002\n");
    assert_eq!(
        od(b"\x01\x00\x02\x00", t("x2"), b'n', false),
        " 0001 0002\n"
    );
    assert_eq!(
        od(b"a\n", t("c"), b'o', false),
        "0000000   a  \\n\n0000002\n"
    );
    assert_eq!(od(b"\xff", t("d1"), b'd', false), "0000000   -1\n0000001\n");
    assert_eq!(od(b"\x08", t("o1"), b'o', false), "0000000 010\n0000001\n");
    let zeros = [0u8; 48];
    assert_eq!(
        od(&zeros, t("x4"), b'x', false),
        "000000 00000000 00000000 00000000 00000000\n*\n000030\n"
    );
    assert_eq!(od(&zeros, t("x4"), b'x', true).matches('\n').count(), 4);
    assert_eq!(
        parse_od_type("x"),
        Some(OdType {
            kind: b'x',
            size: 4
        })
    );
    assert_eq!(
        parse_od_type("uC"),
        Some(OdType {
            kind: b'u',
            size: 1
        })
    );
    assert_eq!(parse_od_type("x3"), None);
    assert_eq!(parse_od_type("q"), None);
}

#[test]
fn strings_keeps_long_printable_runs() {
    assert_eq!(
        text(strings(b"\x00hello\x01ab\x02world!\n", 4)),
        "hello\nworld!\n"
    );
    assert_eq!(text(strings(b"ab\x00cd", 2)), "ab\ncd\n");
}

#[test]
fn yes_line_and_split_helpers() {
    assert_eq!(yes_line(&[]), "y\n");
    assert_eq!(yes_line(&s(&["a", "b"])), "a b\n");
    assert_eq!(
        split_pieces(b"1\n2\n3\n", SplitBy::Lines(2)),
        [&b"1\n2\n"[..], &b"3\n"[..]]
    );
    assert_eq!(
        split_pieces(b"abcde", SplitBy::Bytes(2)),
        [&b"ab"[..], b"cd", b"e"]
    );
    assert_eq!(
        split_pieces(b"1\n2", SplitBy::Lines(1)),
        [&b"1\n"[..], b"2"]
    );
    assert_eq!(split_suffix(0, 2, false).as_deref(), Some("aa"));
    assert_eq!(split_suffix(27, 2, false).as_deref(), Some("bb"));
    assert_eq!(split_suffix(7, 2, true).as_deref(), Some("07"));
    assert_eq!(split_suffix(676, 2, false), None);
    assert_eq!(parse_size("2K"), Some(2048));
    assert_eq!(parse_size("1m"), Some(1 << 20));
    assert_eq!(parse_size("0"), None);
}
