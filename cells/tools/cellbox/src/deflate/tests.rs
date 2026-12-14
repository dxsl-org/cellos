//! DEFLATE / gzip round trips, a stream from host gzip, and the failure paths.

use super::*;

fn sample() -> Vec<u8> {
    let mut text = Vec::new();
    for i in 0..60u32 {
        text.extend_from_slice(
            format!(
                "line {i}: the quick brown fox jumps over the lazy dog {}\n",
                i * i % 97
            )
            .as_bytes(),
        );
    }
    text
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// `gzip.compress(sample(), compresslevel=9, mtime=0)` from CPython 3 (a dynamic block).
const HOST_GZIP: &str = "1f8b08000000000002039dd6595203310c45d17f56e125c4833cb01b860602210d8130ad9e827e5ac0f577ea9565eb489dc3feb884dd65787f58c2eb797ff314ae4febe731dcad5fe1f1fcfcf216d68fe5f4fff3e1eae73bdcaef7617771f84b45968a5b2ab154d95299a5c6962ab0c2bac58cc5926db1ca6259a735f820ba5b67b1aa871c2cd6d5b5088964c5a091a42a2355d294834e5a520e4af1189492fd352195eae7412b433223c492bd7d504bd36648504bd4fd12e462aa33412e43a3972097229e097219befba097e2f7835e86d709bd98f70f7ae98a412e553c33e49234ed1972e9aa33432ee61f21c8258975865cba567c865caa9865fa25f23e402ed1cfa35c347e997a51ae402f457d2fd04b56ff0af412fd3ce8c5af47b78bb644815cbada5e2097e6ffae2097e6e7412ecdef37e672b69babd3e2dcbb589aeb83e5b9be5b99626636a7daeadc14599b9b5aeb735bc206de4abf4070db2c0d0d0000";

#[test]
fn crc32_matches_the_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn round_trips_text_binary_empty_and_long_runs() {
    let mut noise = Vec::new();
    let mut x = 0x1234_5678u32;
    for _ in 0..70_000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        noise.push(x as u8);
    }
    let cases: [Vec<u8>; 6] = [
        Vec::new(),
        b"a".to_vec(),
        sample(),
        vec![0u8; 200_000],
        noise,
        b"abcabcabcabcabcabcabcabcabcabcabcabcabc".repeat(3000),
    ];
    for data in &cases {
        let packed = gzip(data, Some("f.txt"));
        assert!(is_gzip(&packed));
        assert_eq!(
            &gunzip(&packed, usize::MAX).unwrap(),
            data,
            "len {}",
            data.len()
        );
    }
}

#[test]
fn compresses_repetitive_text_and_never_grows_much() {
    let text = sample();
    assert!(deflate(&text).len() < text.len() / 3);
    let zeros = vec![0u8; 100_000];
    assert!(deflate(&zeros).len() < 1_000);
    let random: Vec<u8> = (0..5000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    assert!(deflate(&random).len() <= random.len() + 10);
}

#[test]
fn reads_a_dynamic_huffman_member_from_host_gzip() {
    assert_eq!(gunzip(&unhex(HOST_GZIP), usize::MAX).unwrap(), sample());
}

#[test]
fn concatenated_members_and_zero_padding_decode_as_one_stream() {
    let mut both = gzip(b"hello ", None);
    both.extend(gzip(b"world\n", None));
    both.extend_from_slice(&[0; 32]);
    assert_eq!(gunzip(&both, usize::MAX).unwrap(), b"hello world\n");
}

#[test]
fn refuses_corruption_truncation_and_oversized_output() {
    let packed = gzip(&sample(), None);
    assert_eq!(
        gunzip(b"plain text", 1 << 20).unwrap_err(),
        "not in gzip format"
    );

    let mut bad_crc = packed.clone();
    let at = bad_crc.len() - 8;
    bad_crc[at] ^= 1;
    assert_eq!(gunzip(&bad_crc, 1 << 20).unwrap_err(), "CRC check failed");

    assert!(gunzip(&packed[..packed.len() - 12], 1 << 20).is_err());

    let mut garbage = packed.clone();
    garbage.extend_from_slice(b"xyz");
    assert_eq!(
        gunzip(&garbage, 1 << 20).unwrap_err(),
        "trailing garbage after gzip data"
    );

    let bomb = gzip(&vec![0u8; 100_000], None);
    assert!(bomb.len() < 1_000);
    assert!(gunzip(&bomb, 50_000)
        .unwrap_err()
        .contains("larger than 50000"));
}

#[test]
fn every_corrupted_byte_fails_cleanly() {
    let packed = gzip(&sample(), Some("s"));
    for i in 0..packed.len() {
        for flip in [0x01u8, 0x80] {
            let mut broken = packed.clone();
            broken[i] ^= flip;
            // Any result is fine as long as it does not panic or exceed the bound.
            if let Ok(out) = gunzip(&broken, 10_000) {
                assert!(out.len() <= 10_000);
            }
        }
    }
}

#[test]
fn adler32_matches_the_reference_values() {
    assert_eq!(adler32(b""), 1);
    assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    // Long input crosses the reduction blocks.
    let long = vec![0xFFu8; 100_000];
    let (mut a, mut b) = (1u64, 0u64);
    for &x in &long {
        a = (a + u64::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    assert_eq!(adler32(&long), (b << 16 | a) as u32);
}

/// `zlib.compress(b"blob 6\0hello\n")` from CPython 3 (level 6), as git writes it.
const HOST_ZLIB: &str = "789c4bcac94f523063c848cdc9c9e702001dc50414";

#[test]
fn zlib_round_trips_and_reads_a_host_stream() {
    for data in [Vec::new(), sample(), vec![7u8; 70_000]] {
        let packed = zlib(&data);
        let (out, used) = unzlib(&packed, usize::MAX).unwrap();
        assert_eq!(out, data);
        assert_eq!(used, packed.len());
    }
    let host = unhex(HOST_ZLIB);
    let mut trailing = host.clone();
    trailing.extend_from_slice(b"next stream");
    let (out, used) = unzlib(&trailing, 1 << 20).unwrap();
    assert_eq!(out, b"blob 6\0hello\n");
    assert_eq!(used, host.len());
}

#[test]
fn zlib_refuses_bad_headers_checksums_and_bombs() {
    assert_eq!(unzlib(b"\x1f\x8b", 100).unwrap_err(), "not a zlib stream");
    assert!(unzlib(&[0x78, 0xBB, 0, 0], 100)
        .unwrap_err()
        .contains("dictionary"));
    let mut bad = zlib(b"some text");
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert_eq!(unzlib(&bad, 100).unwrap_err(), "zlib checksum failed");
    let packed = zlib(&sample());
    assert!(unzlib(&packed[..packed.len() - 3], 1 << 20).is_err());
    assert!(unzlib(&zlib(&vec![0u8; 50_000]), 1000)
        .unwrap_err()
        .contains("larger than 1000"));
}
