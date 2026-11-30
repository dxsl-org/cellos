//! Extract `pal/cellos/hole_list.rs` from the rust-std patch into OUT_DIR,
//! wrapped in `pub mod hole_list { … }` for `include!`.
use std::{env, fs, path::PathBuf};

const PATCH: &str = "../../patches/rust-std-cellos.patch";
const FILE: &str = "library/std/src/sys/pal/cellos/hole_list.rs";

fn main() {
    println!("cargo:rerun-if-changed={PATCH}");
    let patch = fs::read_to_string(PATCH).expect("read the rust-std patch");
    let header = format!("diff --git a/{FILE} b/{FILE}\n");
    let block = patch
        .split_once(&header)
        .expect("hole_list.rs block in the patch")
        .1;
    let body = block.split_once("\n@@ ").expect("hunk header").1;
    let mut source = String::from("pub mod hole_list {\n");
    for line in body.lines().skip(1) {
        let Some(added) = line.strip_prefix('+') else {
            break;
        };
        source.push_str(added);
        source.push('\n');
    }
    source.push_str("}\n");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("hole_list_mod.rs");
    fs::write(out, source).expect("write the extracted module");
}
