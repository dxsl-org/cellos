//! The pure halves of `ln`, `chmod` and `tar`.

use super::*;
use alloc::vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

fn file(name: &str, data: &[u8]) -> Member {
    Member {
        name: name.into(),
        kind: Kind::File(data.to_vec()),
    }
}

#[test]
fn tar_round_trips_files_dirs_and_links() {
    let long = format!("{}/{}", "d".repeat(120), "f".repeat(90));
    let members = vec![
        Member {
            name: "src".into(),
            kind: Kind::Dir,
        },
        file("src/a.txt", b"hello\n"),
        file("src/empty", b""),
        file("src/big", &[7u8; 1500]),
        Member {
            name: "src/l".into(),
            kind: Kind::Link("a.txt".into()),
        },
        file(&long, b"x"),
    ];
    let archive = tar_pack(&members).unwrap();
    assert_eq!(archive.len() % 512, 0);
    assert!(archive.ends_with(&[0u8; 1024]));
    assert_eq!(tar_unpack(&archive).unwrap(), members);
}

#[test]
fn tar_header_is_valid_ustar() {
    let archive = tar_pack(&[file("a", b"abc")]).unwrap();
    assert_eq!(&archive[257..263], b"ustar\0");
    assert_eq!(&archive[124..136], b"00000000003\0");
    assert_eq!(archive[156], b'0');
    // Checksum: six octal digits, NUL, space.
    assert_eq!(archive[154], 0);
    assert_eq!(archive[155], b' ');
    assert_eq!(&archive[512..515], b"abc");
}

#[test]
fn tar_refuses_what_it_cannot_hold_or_trust() {
    let too_long = "n".repeat(300);
    assert!(tar_pack(&[file(&too_long, b"")]).is_err());
    let link = Member {
        name: "l".into(),
        kind: Kind::Link("t".repeat(101)),
    };
    assert!(tar_pack(&[link]).is_err());

    let mut archive = tar_pack(&[file("a", b"abc")]).unwrap();
    archive[0] = b'b';
    assert_eq!(
        tar_unpack(&archive).unwrap_err(),
        "tar: bad header checksum"
    );
    let archive = tar_pack(&[file("a", &[1u8; 600])]).unwrap();
    assert!(tar_unpack(&archive[..700]).is_err(), "truncated data");
    assert!(tar_unpack(&archive[..512 + 1024]).is_err(), "no end blocks");
}

#[test]
fn tar_reads_gnu_and_pax_long_names() {
    let name = "p".repeat(150);
    for flag in *b"Lx" {
        let payload = if flag == b'L' {
            let mut v = name.clone().into_bytes();
            v.push(0);
            v
        } else {
            let body = format!("path={name}\n");
            // The record length counts itself.
            let len = body.len() + 4;
            format!("{len} {body}").into_bytes()
        };
        let mut head = header("././@LongLink", &Kind::File(payload.clone())).unwrap();
        head[156] = flag;
        for b in &mut head[148..156] {
            *b = b' ';
        }
        let sum = checksum(&head);
        head[148..154].copy_from_slice(format!("{:06o}", sum).as_bytes());
        head[154] = 0;
        let mut archive = head.to_vec();
        archive.extend_from_slice(&payload);
        archive.resize(archive.len().div_ceil(512) * 512, 0);
        archive.extend(tar_pack(&[file("short", b"z")]).unwrap());
        let members = tar_unpack(&archive).unwrap();
        assert_eq!(members, vec![file(&name, b"z")], "flag {}", flag as char);
    }
}

#[test]
fn member_paths_never_escape() {
    assert_eq!(safe_member_path("./a/b").as_deref(), Some("a/b"));
    assert_eq!(safe_member_path("/etc/x").as_deref(), Some("etc/x"));
    assert_eq!(safe_member_path("a//b/").as_deref(), Some("a/b"));
    assert_eq!(safe_member_path("../x"), None);
    assert_eq!(safe_member_path("a/../../x"), None);
    assert_eq!(safe_member_path("./"), None);
}

#[test]
fn tar_arguments_parse_like_gnu_tar() {
    let plan = parse_tar(&s(&["cvf", "/tmp/a.tar", "-C", "/data", "src", "x"])).unwrap();
    assert_eq!(plan.mode, TarMode::Create);
    assert!(plan.verbose);
    assert_eq!(plan.file, "/tmp/a.tar");
    assert_eq!(plan.dir.as_deref(), Some("/data"));
    assert_eq!(plan.operands, s(&["src", "x"]));
    let plan = parse_tar(&s(&["-x", "-f", "a.tar"])).unwrap();
    assert_eq!((plan.mode, plan.verbose), (TarMode::Extract, false));
    assert_eq!(parse_tar(&s(&["-tf", "-"])).unwrap().file, "-");
    assert!(parse_tar(&s(&["cf", "a.tar"])).is_err(), "empty archive");
    assert!(parse_tar(&s(&["-ct", "-f", "a", "b"])).is_err());
    assert!(parse_tar(&s(&["-c", "b"])).is_err(), "no -f");
    assert!(parse_tar(&s(&["czf", "a.tgz", "b"])).unwrap().gzip);
    assert!(!parse_tar(&s(&["cf", "a.tar", "b"])).unwrap().gzip);
    assert_eq!(
        parse_tar(&s(&["cjf", "a.tbz", "b"])).unwrap_err(),
        "tar: only gzip (z) compression is supported"
    );
}

#[test]
fn gzip_arguments_and_output_names() {
    let gz = parse_gzip("gzip", &s(&["-k9", "a", "b"])).unwrap();
    assert!(!gz.decompress && gz.keep && !gz.stdout);
    assert_eq!(gz.files, s(&["a", "b"]));
    assert!(parse_gzip("gunzip", &s(&["x.gz"])).unwrap().decompress);
    let z = parse_gzip("zcat", &s(&["x.gz"])).unwrap();
    assert!(z.decompress && z.stdout);
    assert!(
        parse_gzip("gzip", &[]).unwrap().stdout,
        "stdin goes to stdout"
    );
    assert!(
        parse_gzip("gzip", &s(&["-dc", "--", "-odd"]))
            .unwrap()
            .files
            == s(&["-odd"])
    );
    assert!(parse_gzip("gzip", &s(&["-x"])).is_err());

    assert_eq!(gz_output_name("a.txt", false).unwrap(), "a.txt.gz");
    assert_eq!(gz_output_name("d/a.txt.gz", true).unwrap(), "d/a.txt");
    assert_eq!(gz_output_name("a.tgz", true).unwrap(), "a.tar");
    assert!(gz_output_name("a.txt", true).is_err());
    assert!(gz_output_name(".gz", true).is_err());
}

#[test]
fn listing_lines() {
    let link = Member {
        name: "l".into(),
        kind: Kind::Link("t".into()),
    };
    assert_eq!(list_line(&link, true), "lrwxrwxrwx         0 l -> t");
    assert_eq!(
        list_line(&file("f", b"abc"), true),
        "-rw-r--r--         3 f"
    );
    let dir = Member {
        name: "d".into(),
        kind: Kind::Dir,
    };
    assert_eq!(list_line(&dir, false), "d/");
}

#[test]
fn chmod_modes() {
    for ok in ["755", "0644", "7", "u+x", "go-w", "a=rX,u+s", "+x", "u+x-w"] {
        assert!(valid_mode(ok), "{ok}");
    }
    for bad in ["", "8", "12345", "u", "u+q", "x+r", "u+x,"] {
        assert!(!valid_mode(bad), "{bad}");
    }
}

#[test]
fn chmod_applies_octal_and_symbolic_modes() {
    assert_eq!(apply_mode("755", 0o600, false), Some(0o755));
    assert_eq!(apply_mode("4755", 0o600, false), Some(0o755));
    assert_eq!(apply_mode("0", 0o644, false), Some(0));
    assert_eq!(apply_mode("+x", 0o644, false), Some(0o755));
    assert_eq!(apply_mode("u+x", 0o644, false), Some(0o744));
    assert_eq!(apply_mode("go-w", 0o666, false), Some(0o644));
    assert_eq!(apply_mode("u=rw,go=", 0o755, false), Some(0o600));
    assert_eq!(apply_mode("u+x-w", 0o644, false), Some(0o544));
    assert_eq!(apply_mode("a=rX", 0o600, false), Some(0o444));
    assert_eq!(apply_mode("a=rX", 0o700, false), Some(0o555));
    assert_eq!(apply_mode("a+X", 0o600, true), Some(0o711));
    assert_eq!(apply_mode("u+s,o+t", 0o644, false), Some(0o644));
    assert_eq!(apply_mode("u+q", 0o644, false), None);
    assert_eq!(mode_string(false, 0o750), "-rwxr-x---");
    assert_eq!(mode_string(true, default_perm(true)), "drwxr-xr-x");
}

#[test]
fn ln_arguments() {
    let plan = parse_ln(&s(&["-sf", "a.txt", "/data/l"])).unwrap();
    assert!(plan.force);
    assert_eq!(plan.targets, s(&["a.txt"]));
    assert_eq!(plan.link.as_deref(), Some("/data/l"));
    let plan = parse_ln(&s(&["-s", "/x/y"])).unwrap();
    assert_eq!(plan.link, None);
    assert_eq!(link_name_in("/x/y/"), "y");
    let plan = parse_ln(&s(&["-s", "a", "b", "dir"])).unwrap();
    assert_eq!((plan.targets.len(), plan.link.as_deref()), (2, Some("dir")));
    assert!(parse_ln(&s(&["a", "b"]))
        .unwrap_err()
        .contains("hard links"));
    assert!(parse_ln(&s(&["-s"])).is_err());
    assert!(parse_ln(&s(&["-sq", "a"])).is_err());
    let plan = parse_ln(&s(&["-s", "--", "-odd", "l"])).unwrap();
    assert_eq!(plan.targets, s(&["-odd"]));
}
