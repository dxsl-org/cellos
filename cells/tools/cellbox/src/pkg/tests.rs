//! Package name rules, the structural image check and command lookup order.

use super::*;
use abi::manifest::{MANIFEST_FLAG_NETWORK, MANIFEST_MAGIC};
use alloc::vec;

fn manifest(flags: u16) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&MANIFEST_MAGIC.to_le_bytes());
    m.push(2); // version
    m.push(0); // tier
    m.extend_from_slice(&flags.to_le_bytes());
    m.extend_from_slice(&[0; 8]);
    m
}

/// A minimal ELF64: header, the named sections' bytes, `.shstrtab`, section table.
fn elf(machine: u16, sections: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = vec![0u8; 0x40];
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = 2;
    out[5] = 1;
    out[6] = 1;
    out[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
    let mut strtab = vec![0u8];
    let mut headers = vec![[0u64; 3]]; // null section: (name, offset, size)
    for (name, data) in sections {
        let name_off = strtab.len() as u64;
        strtab.extend_from_slice(name);
        strtab.push(0);
        headers.push([name_off, out.len() as u64, data.len() as u64]);
        out.extend_from_slice(data);
    }
    let shstr_name = strtab.len() as u64;
    strtab.extend_from_slice(b".shstrtab\0");
    headers.push([shstr_name, out.len() as u64, strtab.len() as u64]);
    out.extend_from_slice(&strtab);
    let shoff = out.len() as u64;
    for [name, offset, size] in &headers {
        let mut h = [0u8; 0x40];
        h[..4].copy_from_slice(&(*name as u32).to_le_bytes());
        h[0x18..0x20].copy_from_slice(&offset.to_le_bytes());
        h[0x20..0x28].copy_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&h);
    }
    out[0x28..0x30].copy_from_slice(&shoff.to_le_bytes());
    out[0x3A..0x3C].copy_from_slice(&0x40u16.to_le_bytes());
    out[0x3C..0x3E].copy_from_slice(&(headers.len() as u16).to_le_bytes());
    out[0x3E..0x40].copy_from_slice(&((headers.len() - 1) as u16).to_le_bytes());
    out
}

#[test]
fn names_are_plain_lowercase_words_never_paths_or_backups() {
    for good in ["hello", "a", "jq", "my-tool", "tool_2", "x.y", "9lives"] {
        assert!(valid_name(good), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        ".hidden",
        "-x",
        "a/b",
        "../bin/sh",
        "Hello",
        "tool.prev",
        "sp ace",
        "naïve",
        &"x".repeat(33),
    ] {
        assert!(!valid_name(bad), "{bad:?}");
    }
    assert_eq!(default_name("/mnt/sd/hello"), "hello");
    assert_eq!(default_name("hello"), "hello");
    assert_eq!(package_path("hello"), "/data/bin/hello");
}

#[test]
fn an_unprivileged_cell_for_this_architecture_is_accepted() {
    let m = manifest(0);
    let unsigned = elf(EM_HOST, &[(b"__ViCell_manifest", &m)]);
    assert_eq!(inspect(&unsigned).map(|i| i.signed), Ok(false));
    let signed = elf(
        EM_HOST,
        &[(b"__ViCell_manifest", &m), (b"__ViCell_sig", &[7; 64])],
    );
    let found = inspect(&signed).unwrap();
    assert!(found.signed);
    assert_eq!(capability_names(found.flags), "none");
}

#[test]
fn images_that_could_never_run_from_the_sandbox_are_refused_early() {
    let m = manifest(0);
    assert_eq!(inspect(b"#!/bin/sh\necho hi\n"), Err(Reject::NotElf));
    assert_eq!(inspect(&[]), Err(Reject::NotElf));
    let other = if EM_HOST == 62 { 243 } else { 62 };
    assert_eq!(
        inspect(&elf(other, &[(b"__ViCell_manifest", &m)])),
        Err(Reject::WrongMachine(other))
    );
    assert_eq!(
        inspect(&elf(EM_HOST, &[(b".text", &[0x90; 8])])),
        Err(Reject::NoManifest)
    );
    assert_eq!(
        inspect(&elf(EM_HOST, &[(b"__ViCell_manifest", &[1, 2, 3])])),
        Err(Reject::BadManifest)
    );
    assert_eq!(
        inspect(&elf(
            EM_HOST,
            &[(b"__ViCell_manifest", &manifest(MANIFEST_FLAG_NETWORK))]
        )),
        Err(Reject::Privileged)
    );
    // Section table pointing past the end.
    let mut broken = elf(EM_HOST, &[(b"__ViCell_manifest", &m)]);
    broken[0x28..0x30].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(inspect(&broken), Err(Reject::Malformed));
    let mut huge = elf(EM_HOST, &[(b"__ViCell_manifest", &m)]);
    huge.resize(PKG_MAX + 1, 0);
    assert_eq!(inspect(&huge), Err(Reject::TooLarge));
}

#[test]
fn system_programs_always_win_the_lookup() {
    let installed = |names: &'static [&'static str]| move |path: &str| names.contains(&path);
    // Only a package: it runs.
    assert_eq!(
        resolve_in("hello", None, installed(&["/data/bin/hello"])),
        "/data/bin/hello"
    );
    // Both: the system program, never the package.
    assert_eq!(
        resolve_in("cat", None, installed(&["/bin/cat", "/data/bin/cat"])),
        "/bin/cat"
    );
    // Neither: the /bin path, so the launch reports the usual unknown command.
    assert_eq!(resolve_in("nope", None, installed(&[])), "/bin/nope");
    // Absolute paths and names that are not package names never consult /data/bin.
    assert_eq!(resolve_in("/bin/x", None, installed(&[])), "/bin/x");
    assert_eq!(
        resolve_in("Hello", None, installed(&["/data/bin/Hello"])),
        "/bin/Hello"
    );
    assert_eq!(
        resolve_in("x.prev", None, installed(&["/data/bin/x.prev"])),
        "/bin/x.prev"
    );
}

#[test]
fn path_entries_are_absolute_deduplicated_and_never_bin() {
    assert_eq!(search_dirs("/data/bin"), ["/data/bin"]);
    assert_eq!(
        search_dirs("/bin:/data/bin/:/home/u/bin::.:rel:/data/bin:/"),
        ["/data/bin", "/home/u/bin"]
    );
    assert!(search_dirs("").is_empty());
    let many: String = (0..40).map(|i| format!("/d{i}:")).collect();
    assert_eq!(search_dirs(&many).len(), SEARCH_MAX);
}

#[test]
fn path_orders_lookup_after_bin() {
    let installed = |names: &'static [&'static str]| move |path: &str| names.contains(&path);
    let have = installed(&[
        "/bin/cat",
        "/home/u/bin/cat",
        "/home/u/bin/tool",
        "/data/bin/tool",
    ]);
    // `/bin` first whatever PATH says.
    assert_eq!(resolve_in("cat", Some("/home/u/bin"), have), "/bin/cat");
    // PATH order decides between the other directories.
    assert_eq!(
        resolve_in("tool", Some("/home/u/bin:/data/bin"), have),
        "/home/u/bin/tool"
    );
    assert_eq!(
        resolve_in("tool", Some("/data/bin:/home/u/bin"), have),
        "/data/bin/tool"
    );
    // No PATH: the default sandbox only; an emptied PATH: only `/bin`.
    assert_eq!(resolve_in("tool", None, have), "/data/bin/tool");
    assert_eq!(resolve_in("tool", Some(""), have), "/bin/tool");
    // The cwd is never searched.
    assert_eq!(resolve_in("tool", Some(".:home/u/bin"), have), "/bin/tool");
}

#[test]
fn env_shows_the_effective_search_order() {
    assert_eq!(effective_path(None), "/bin:/data/bin");
    assert_eq!(effective_path(Some("/bin:/opt/x:.")), "/bin:/opt/x");
    assert_eq!(effective_path(Some("")), "/bin");
}

#[test]
fn the_command_line_grammar_is_closed() {
    let words = |w: &[&str]| w.iter().map(|s| String::from(*s)).collect::<Vec<_>>();
    let a = words(&["install", "/mnt/sd/hello"]);
    assert_eq!(
        parse(&a),
        Some(Invocation::Install {
            source: "/mnt/sd/hello",
            name: "hello"
        })
    );
    let a = words(&["install", "./build/x", "tool"]);
    assert_eq!(
        parse(&a),
        Some(Invocation::Install {
            source: "./build/x",
            name: "tool"
        })
    );
    assert_eq!(parse(&words(&["rm", "x"])), Some(Invocation::Remove("x")));
    assert_eq!(parse(&words(&["list"])), Some(Invocation::List));
    assert_eq!(parse(&words(&["info", "x"])), Some(Invocation::Info("x")));
    for bad in [
        &[][..],
        &["install"][..],
        &["install", "a", "b", "c"][..],
        &["upgrade", "x"][..],
        &["list", "-a"][..],
    ] {
        assert_eq!(parse(&words(bad)), None, "{bad:?}");
    }
}
