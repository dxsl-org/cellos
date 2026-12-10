//! `CellosFs::set_len`: cut, zero-grow, inline <-> extent, persistence, and
//! block accounting (runs on the default engine and the g2-cow lane).

use cellos_fs::{CellosFs, FsError, MemDisk};

const B: usize = 4096;

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8 ^ 0x5A).collect()
}

fn read_all(fs: &mut CellosFs<MemDisk>, path: &str) -> Vec<u8> {
    let size = fs.lookup(path).unwrap().size as usize;
    let mut out = vec![0u8; size];
    let n = fs.read_file(path, 0, &mut out).unwrap();
    assert_eq!(n, size);
    out
}

fn volume() -> CellosFs<MemDisk> {
    let mut fs = CellosFs::format(MemDisk::new(1024), 1024).unwrap();
    fs.create_file("/f").unwrap();
    fs
}

#[test]
fn cut_keeps_prefix_and_growth_reads_zeros() {
    let mut fs = volume();
    let data = pattern(6 * B + 33);
    fs.write_file("/f", 0, &data).unwrap();
    fs.sync().unwrap();
    let free_full = fs.free_blocks();

    fs.set_len("/f", 2 * B as u64 + 9).unwrap();
    fs.sync().unwrap();
    assert_eq!(read_all(&mut fs, "/f"), data[..2 * B + 9]);
    if !cfg!(feature = "g2-cow-experiment") {
        assert!(fs.free_blocks() >= free_full + 4);
    }

    fs.set_len("/f", 4 * B as u64).unwrap();
    let grown = read_all(&mut fs, "/f");
    assert_eq!(grown[..2 * B + 9], data[..2 * B + 9]);
    assert!(
        grown[2 * B + 9..].iter().all(|b| *b == 0),
        "old tail resurfaced"
    );
}

#[test]
fn extent_to_inline_to_empty_and_back() {
    let mut fs = volume();
    let data = pattern(3 * B);
    fs.write_file("/f", 0, &data).unwrap();
    fs.sync().unwrap();
    let free_full = fs.free_blocks();

    fs.set_len("/f", 100).unwrap();
    assert_eq!(read_all(&mut fs, "/f"), data[..100]);
    fs.set_len("/f", 40).unwrap();
    assert_eq!(read_all(&mut fs, "/f"), data[..40]);
    fs.set_len("/f", 50).unwrap();
    let mut want = data[..40].to_vec();
    want.resize(50, 0);
    assert_eq!(read_all(&mut fs, "/f"), want);
    fs.set_len("/f", 0).unwrap();
    fs.sync().unwrap();
    assert!(read_all(&mut fs, "/f").is_empty());
    // The CoW lane keeps its own allocator accounting.
    if !cfg!(feature = "g2-cow-experiment") {
        assert!(fs.free_blocks() >= free_full + 3);
    }

    fs.set_len("/f", B as u64 + 1).unwrap();
    let grown = read_all(&mut fs, "/f");
    assert_eq!(grown.len(), B + 1);
    assert!(grown.iter().all(|b| *b == 0));
}

#[test]
fn survives_reopen() {
    let mut fs = volume();
    let data = pattern(5 * B);
    fs.write_file("/f", 0, &data).unwrap();
    fs.set_len("/f", B as u64 + 3).unwrap();
    fs.sync().unwrap();
    let mut fs = CellosFs::open(fs.into_disk()).unwrap();
    assert_eq!(read_all(&mut fs, "/f"), data[..B + 3]);
}

#[test]
fn refuses_missing_paths_and_directories() {
    let mut fs = volume();
    assert_eq!(fs.set_len("/none", 1), Err(FsError::NotFound));
    fs.create_dir("/d").unwrap();
    assert_eq!(fs.set_len("/d", 0), Err(FsError::IsADirectory));
}
