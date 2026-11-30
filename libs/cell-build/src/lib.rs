//! Build helper for ViCell Cells.
//!
//! Generates a per-architecture PIE linker script and emits the Cargo
//! directives needed to compile a cell as a Position-Independent Executable.
//!
//! # Usage
//!
//! In any cell's `build.rs`:
//! ```no_run
//! fn main() {
//!     cell_build::emit_linker_script();
//! }
//! ```
//!
//! For cells with a non-standard entry point (e.g. C cells using `_start`):
//! ```no_run
//! fn main() {
//!     cell_build::emit_linker_script_entry("_start");
//! }
//! ```
//!
//! Rust `std` cells (`*-unknown-cellos` targets) also get the PAL heap: a
//! region at the end of `.bss` bounded by `__cellos_heap_start`/`__cellos_heap_end`,
//! [`DEFAULT_STD_HEAP`] unless the cell asks for another size:
//! ```no_run
//! fn main() {
//!     cell_build::emit_linker_script_heap(20 * 1024 * 1024);
//! }
//! ```
//! `no_std` cells (`*-unknown-none`) get neither the heap nor its size check,
//! so their images are unchanged.

use std::{env, fs, path::PathBuf};

/// Arch-neutral linker script template.  `OUTPUT_ARCH` is prepended per-arch.
const TEMPLATE: &str = include_str!("cell.ld.in");

/// PAL heap of a std cell that does not choose one: the size the PAL's fixed
/// array had before the heap moved into the linker script.
pub const DEFAULT_STD_HEAP: usize = 4 * 1024 * 1024;

/// The highest end address a std cell's image (heap included) may reach: the
/// kernel's default 32 MiB cell VA slot (`kernel/src/loader/va_alloc.rs`,
/// `CELL_VA_STRIDE`) less a 2 MiB margin. `large-cell-va` kernels have larger
/// slots; a std cell is sized for the default so it runs on every kernel.
const STD_IMAGE_LIMIT: usize = 30 * 1024 * 1024;

/// Emit the Cargo directives to build this cell as a PIE entered at `_start`.
///
/// `_start` (ostd crt0) runs the init-array constructors, calls `main`, and —
/// crucially — issues the `Exit` ecall when `main` returns. Entering at bare
/// `main` skipped that wrapper: a cell whose `main` loops forever never noticed,
/// but a finite CLI cell (mqtt, wget) returned into `ret` with `ra = 0` → jump
/// to 0 → instruction page fault (scause=0xc, sepc=0) on exit. `_start` calls
/// `main` the same way, so loop-forever cells are unaffected; the init-array
/// loop is a no-op for pure-Rust cells (no static ctors) and correctly runs C
/// static constructors for Tier-1b cells.
///
/// `_start`'s init-array addressing is PC-relative on all three arches (riscv
/// `lla`, aarch64 `adrp`/`add`, x86 RIP-relative `lea`) so it links clean under
/// `-pie` — the ABS64 landmine that once forced `ENTRY(main)` is gone (Spec 17).
pub fn emit_linker_script() {
    emit("_start", None);
}

/// Like [`emit_linker_script`], for a Rust `std` cell whose PAL heap is `bytes`
/// long instead of [`DEFAULT_STD_HEAP`]. The link fails when image + heap passes
/// the default VA slot less its margin.
///
/// # Panics
/// When `bytes` is zero or not a multiple of 16 (the PAL heap's block size).
pub fn emit_linker_script_heap(bytes: usize) {
    assert!(
        bytes != 0 && bytes % 16 == 0,
        "cell-build: PAL heap must be a non-zero multiple of 16"
    );
    emit("_start", Some(bytes));
}

/// Emit the Cargo directives to build this cell as a PIE with a custom entry.
///
/// Use this for cells whose entry symbol is not `main` (e.g. C cells that
/// define `_start` or `cell_main`).
pub fn emit_linker_script_entry(entry: &str) {
    emit(entry, None);
}

fn emit(entry: &str, heap: Option<usize>) {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "none" && target_os != "cellos" {
        return;
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let output_arch = match arch.as_str() {
        "riscv64" | "riscv32" => "riscv",
        "aarch64" => "aarch64",
        "x86_64" => "i386:x86-64",
        other => {
            println!(
                "cargo:warning=cell-build: unsupported arch '{other}', linker script not emitted"
            );
            return;
        }
    };

    // Replace ENTRY(main) with the requested entry point; only std cells get
    // the PAL heap and the image-size check.
    let (std_heap, slot_assert) = if target_os == "cellos" {
        let bytes = heap.unwrap_or(DEFAULT_STD_HEAP);
        (
            format!(
                "        . = ALIGN(16);\n        PROVIDE_HIDDEN(__cellos_heap_start = .);\n        \
                 . += {bytes:#x};\n        PROVIDE_HIDDEN(__cellos_heap_end = .);"
            ),
            format!(
                "    ASSERT(. <= {STD_IMAGE_LIMIT:#x}, \"cell-build: image + PAL heap exceed the \
                 default 32 MiB cell VA slot less 2 MiB\")"
            ),
        )
    } else {
        assert!(
            heap.is_none(),
            "cell-build: a PAL heap needs a *-unknown-cellos (std) target"
        );
        (String::new(), String::new())
    };
    let content = format!(
        "OUTPUT_ARCH({output_arch})\n{}",
        TEMPLATE
            .replace("ENTRY(main)", &format!("ENTRY({entry})"))
            .replace("@STD_HEAP@", &std_heap)
            .replace("@SLOT_ASSERT@", &slot_assert)
    );

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set by Cargo");
    let ld_path = PathBuf::from(&out_dir).join("cell.ld");
    fs::write(&ld_path, &content).expect("cell-build: failed to write cell.ld to OUT_DIR");

    // Absolute path prevents the linker-search-path collision where two crates
    // both emit `-T cell.ld` and the wrong one wins (Embedonomicon §Overriding).
    println!("cargo:rustc-link-arg=-T{}", ld_path.display());

    // PIE: pass -pie to the linker so the ELF type is ET_DYN.
    // The kernel loader checks ET_DYN to detect PIE cells and allocates a
    // dynamic VA base at spawn time via the cell VA allocator.
    // NOTE: `cargo:rustc-flags` only allows -l/-L; codegen flags (-C) must be
    // set via .cargo/config.toml per-target or RUSTFLAGS at build time.
    // We rely on the linker -pie flag alone — the linker script VA=0x0 base
    // combined with R_RELATIVE relocations from rustc's default static model
    // is sufficient for the kernel's cell loader.
    println!("cargo:rustc-link-arg=-pie");

    // Drop assembler-temporary locals (`.L*`) from the symbol table. Since
    // nightly-2026-11-21 LLVM keeps tens of thousands of RISC-V `.L0` labels
    // there (cellbox: 19k -> 62k symbols, +1.5 MB of .symtab/.strtab), which
    // pushed the RV64 P6 cell store past its 32 MB window. Loadable sections
    // and named symbols are unchanged.
    println!("cargo:rustc-link-arg=--discard-locals");

    println!("cargo:rerun-if-changed=build.rs");
    // The template is embedded via include_str! — a change to cell.ld.in must
    // also invalidate this build script's output.
    println!("cargo:rerun-if-changed=src/cell.ld.in");
}
