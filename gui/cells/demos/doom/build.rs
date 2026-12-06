// Build script for the DOOM cell.
//
// Prerequisites (one-time manual steps):
//   1. Clone doomgeneric into src/c/doomgeneric/:
//        git clone https://github.com/ozkl/doomgeneric gui/cells/demos/doom/src/c/doomgeneric
//   2. Copy doom1.wad (shareware) to the ViCell FAT32 disk image as /doom1.wad.
//
// The build compiles all doomgeneric .c files, renaming main() to __doom_c_entry
// so the Rust ostd entry point owns the process start.  Platform hooks (DG_Init,
// DG_DrawFrame, DG_GetKey, DG_GetTicksMs, DG_SleepMs, DG_Quit) are implemented
// as #[no_mangle] extern "C" functions in src/main.rs — no doomgeneric_*.c needed.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_wrapper(name: &str) -> Option<PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let path = Path::new(&manifest).join("../../../../tools").join(name);
    if path.exists() && have(path.to_str().unwrap_or_default()) {
        path.canonicalize().ok()
    } else {
        None
    }
}

fn have(cmd: &str) -> bool {
    std::process::Command::new(cmd)
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}
// The ozkl/doomgeneric repo nests the C sources one level deeper:
// cells/games/doom/src/c/doomgeneric/  ← git repo root (has README, .sln)
//                                doomgeneric/  ← actual C source
const DOOMGENERIC_DIR: &str = "src/c/doomgeneric/doomgeneric";

fn main() {
    let dg_path = Path::new(DOOMGENERIC_DIR);
    if !dg_path.exists() {
        // Emit a Cargo warning (not an error) so `cargo check` can still
        // type-check the Rust source.  A full `cargo build` will fail at the
        // link step with unresolved C symbols — that's intentional.
        println!(
            "cargo:warning=\
            doomgeneric source not found at {DOOMGENERIC_DIR}. \
            Run: git clone https://github.com/ozkl/doomgeneric {DOOMGENERIC_DIR}"
        );
        // Emit a dummy empty archive so the linker step does not fail on
        // cargo check (no linking happens there anyway — this is future-proofing).
        return;
    }

    let target = std::env::var("TARGET").unwrap_or_default();

    // Collect all .c files from doomgeneric/, excluding:
    //  - doomgeneric_*.c  : example platform impls (SDL/Xlib/etc.) — we provide DG_* in Rust
    //  - i_allegromusic.c / i_allegrosound.c : Allegro sound backends (require allegro headers)
    //  - i_sdlmusic.c / i_sdlsound.c         : SDL sound backends (require SDL headers)
    // Keep doomgeneric.c itself (owns DG_ScreenBuffer + doomgeneric_Create).
    const EXCLUDED: &[&str] = &[
        "i_allegromusic",
        "i_allegrosound",
        "i_sdlmusic",
        "i_sdlsound",
    ];
    let c_files: Vec<_> = fs::read_dir(dg_path)
        .expect("read doomgeneric dir")
        .filter_map(|e| {
            let e = e.ok()?;
            let name = e.file_name().into_string().ok()?;
            if !name.ends_with(".c") {
                return None;
            }
            let stem = name.trim_end_matches(".c");
            if stem.starts_with("doomgeneric_") {
                return None;
            }
            if EXCLUDED.contains(&stem) {
                return None;
            }
            Some(e.path())
        })
        .collect();

    let cflags_key = format!("CFLAGS_{}", target.replace('-', "_"));
    std::env::remove_var(&cflags_key);

    let mut build = cc::Build::new();

    let env_key = target.replace('-', "_");
    let use_zig = std::env::var("CELLOS_USE_ZIG")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    let custom_cc = std::env::var(format!("CC_{env_key}"))
        .or_else(|_| std::env::var("CC"))
        .ok();
    let custom_ar = std::env::var(format!("AR_{env_key}"))
        .or_else(|_| std::env::var("AR"))
        .ok();

    if use_zig {
        if let Some(wrapper) = repo_wrapper("cellos-zig-cc") {
            build.compiler(wrapper);
            if let Some(ar) = repo_wrapper("cellos-zig-ar") {
                build.archiver(ar);
            }
        }
    } else if let Some(cc) = &custom_cc {
        build.compiler(cc);
    } else if let Some(wrapper) = repo_wrapper("cellos-zig-cc") {
        build.compiler(wrapper);
        if let Some(ar) = repo_wrapper("cellos-zig-ar") {
            build.archiver(ar);
        }
    }

    if let Some(ar) = &custom_ar {
        build.archiver(ar);
    }

    // RISC-V bare-metal toolchain
    if target.contains("riscv") {
        if !use_zig
            && custom_cc.is_none()
            && std::env::var("CC_riscv64gc_unknown_none_elf").is_err()
        {
            build.compiler("riscv-none-elf-gcc");
        }
        build.flag("-mabi=lp64d");
        if !use_zig
            && custom_ar.is_none()
            && std::env::var("AR_riscv64gc_unknown_none_elf").is_err()
            && std::env::var("AR_riscv64gc-unknown-none-elf").is_err()
            && std::env::var("TARGET_AR").is_err()
            && std::env::var("AR").is_err()
        {
            build.archiver("riscv-none-elf-ar");
        }
        let sysroot = run_gcc(&["--print-sysroot"]);
        if !sysroot.is_empty() && sysroot != "." {
            build.flag(format!("-I{}/include", sysroot));
        } else {
            for inc in [
                "/mnt/c/RISCV/xpack-riscv-none-elf-gcc-15.2.0-1/riscv-none-elf/include",
                "/mnt/c/RISCV/riscv-none-elf-gcc-15.2.0-1/riscv-none-elf/include",
            ] {
                if std::path::Path::new(inc).exists() {
                    build.flag(format!("-isystem{inc}"));
                    break;
                }
            }
        }
    }

    // Override code-model for cells (well below 2GB)
    if target.contains("x86_64") {
        build.flag("-mno-red-zone");
        build.flag("-mcmodel=small");
    } else if target.contains("aarch64") {
        build.flag("-mgeneral-regs-only");
        build.flag("-mcmodel=small");
    }

    build.warnings(false);
    build.flag_if_supported("-std=gnu99");
    build.flag_if_supported("-Wno-implicit-function-declaration");
    build.flag_if_supported("-Wno-int-conversion");
    // doomgeneric exposes doomgeneric_Create + doomgeneric_Tick; we call
    // them from Rust main() directly, so no main()-rename trick needed.

    // Standard DOOM defines for doomgeneric
    build.define("_GNU_SOURCE", None);
    build.define("DOOMGENERIC_RESX", Some("320"));
    build.define("DOOMGENERIC_RESY", Some("200"));
    // No sound by default (no audio backend yet)
    build.define("NOSOUND", None);

    build.include(DOOMGENERIC_DIR);

    let qjs_include = Path::new("../../services/ocel-quickjs/vendor/include");
    if qjs_include.exists() {
        build.include(qjs_include);
    }

    for path in &c_files {
        build.file(path);
    }

    build.compile("doom");

    // PIE linker script — kernel assigns VA at spawn time.
    cell_build::emit_linker_script_entry("_start");

    // RISC-V needs picolibc for sprintf/strtod/etc. used heavily in DOOM
    if target.contains("riscv") {
        link_picolibc();
    }

    println!("cargo:rerun-if-changed={DOOMGENERIC_DIR}");
}

fn link_picolibc() {
    let libc = run_gcc(&["--print-file-name=libc.a"]);
    let libgcc = run_gcc(&["--print-libgcc-file-name"]);
    for p in [&libc, &libgcc] {
        if let Some(dir) = std::path::Path::new(p).parent() {
            let d = dir.to_string_lossy();
            if !d.is_empty() && d != "." {
                println!("cargo:rustc-link-search=native={d}");
            }
        }
    }
    println!("cargo:rustc-link-lib=static=c");
    println!("cargo:rustc-link-lib=static=m");
    println!("cargo:rustc-link-lib=static=gcc");
    println!("cargo:rustc-link-arg=--allow-multiple-definition");
    // Redirect picolibc malloc's _sbrk calls to __wrap__sbrk defined in main.rs.
    // Without this, sysio.rs's _sbrk (returns NULL) causes Z_Init to get NULL
    // from malloc and call I_Error("couldn't allocate zone heap") immediately.
    println!("cargo:rustc-link-arg=--wrap=_sbrk");
}

fn run_gcc(args: &[&str]) -> String {
    let mut all = vec!["-march=rv64gc", "-mabi=lp64d"];
    all.extend_from_slice(args);
    std::process::Command::new("riscv-none-elf-gcc")
        .args(&all)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}
