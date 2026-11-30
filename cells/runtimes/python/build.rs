/// PAL heap per architecture: the hard memory limit of one python instance.
///
/// Up to four instances run at once (kernel `task/live_limit.rs`), each holding
/// its heap, its ~8.3 MB image and a 2 MiB stack. RV64 and AArch64 boot in
/// 256 MiB, so 8 MiB each (4 x ~18.5 MiB); the x86 desktop has 2 GiB or more.
/// Image + heap must stay under cell-build's 30 MiB slot (scripts/build-python-cell.sh).
const MIB: usize = 1024 * 1024;

fn main() {
    let heap = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => 16 * MIB,
        _ => 8 * MIB,
    };
    cell_build::emit_linker_script_heap(heap);
    // `limits` derives the soft memory limit from the heap actually linked.
    println!("cargo:rustc-env=CELLOS_PAL_HEAP_BYTES={heap}");
}
