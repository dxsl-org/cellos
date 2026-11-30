/// PAL heap for the witness. Provisional (Monty P1 phase 1): the largest that
/// today's kernel spawns from Cellbox, which bills two copies of the ELF plus a
/// record per loaded page to the shell's quota (phase 3 lifts that); phase 5
/// picks the per-arch size from the measured image.
const PAL_HEAP: usize = 8 * 1024 * 1024;

fn main() {
    cell_build::emit_linker_script_heap(PAL_HEAP);
    // `limits` derives the soft memory limit from the heap actually linked.
    println!("cargo:rustc-env=CELLOS_PAL_HEAP_BYTES={PAL_HEAP}");
}
