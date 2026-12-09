**VERDICT:** PASS_WITH_RISK. The code is ready to publish: it uses no nightly features, builds on stable 1.100.1, and every crate name is free. The packaging and repo setup are not ready yet.

Checks I ran: cargo +stable check/clippy/package, rustdoc, doctests, MSRV probes with old toolchains, and crates.io API lookups. I did not edit anything or run lanes/QEMU.

## High

**[HIGH] Manifests are not publishable as a set.** All 9 manifests (e.g. `gui/libs/viui/Cargo.toml:1-6`) are missing `repository`, `homepage`/`documentation`, `readme`, `keywords`, `categories` and `rust-version`.
- `cargo package` warns "no documentation, homepage or repository" for every crate.
- Version numbers are mixed: `viui` and `viui-macros` are 0.2.0, everything else is 0.1.0.
- The crates sit in 4 separate workspace roots (gui, viui-winit, vi-compiler, viui-build). So `cargo +stable package -p viui-raster -p viui-fonts -p viui-text -p viui` fails with "no matching package named `viui-macros`", because viui-macros depends on vi-compiler, which is outside the gui workspace.
- **Fix (M):** in the new repo, use one root `Cargo.toml` with all 8 crates as members. Put the shared fields in `[workspace.package]`: one version for all crates, edition, rust-version, repository and homepage, with license overridden per crate. Declare internal deps once in `[workspace.dependencies]` with path + version. Each crate gets `readme`, keywords and categories (`gui`, `no-std`, `rendering`, `graphics`, `embedded`). Commit one `Cargo.lock`; today only viui-winit's is tracked, and the vi-compiler and viui-build locks are untracked.

**[HIGH] `gui/libs/viui/src/vi_eject_tests.rs:11,28` — tests include files from another crate.** They `include!("../../../tools/vi-compiler/tests/snapshots/…")`, and the module is pulled in at `build.rs:178`. Running `cargo test` on the published viui tarball will fail. This is [INFERENCE]: the lib-only package verification passes, so it hasn't been seen yet.
- **Fix (S):** move the snapshot compile test into a workspace-only test crate with `publish = false`, or copy the snapshots into `viui/tests/fixtures`.

**[HIGH] Two Cellos contracts would become semver obligations of a public crate.**
- **The `gles2` feature is a stub.** `gles2_canvas.rs:1-40` says "All draw methods are stubs": `Gl` is a placeholder and `flush()` does nothing. Yet the feature is part of Cellos's ratified app-tier matrix (`scripts/app_tier_acceptance/source.py:89`), and `public_api.py:19-24` reads viui's lib.rs and Cargo.toml through the gui gitlink.
- **`LineIcon` values are wire ABI.** `viui-raster/src/icons.rs:149-150` pins them for `SET_ICON` (`docs/abi-boundary-records.md`), and viui re-exports them publicly (`viui/src/surface/icons.rs:6`, `surface.rs:14`).
- **Fix (M):**
  - Drop `gles2` before the first publish (it builds today but ships nothing), and update the app-tier matrix and the `public_api.py` source roots to read the registry or a pinned version.
  - Document the `LineIcon` discriminants as stable public API and version viui-raster in lockstep with viui.
- **Rollback:** a crates.io version can be yanked but never deleted or reused, so anything published with `gles2` stays public.

## Medium

**[MED] MSRV is not declared, and the nightly pin isn't needed.** There is no `#![feature` anywhere.
- Core crates plus macros check clean on stable 1.100.1 and on nightly-2025-06-20 (1.89).
- On 1.85 they fail at `viui-raster/src/canvas.rs:133,139` (`slice_as_chunks`, stable since 1.88).
- viui-winit, vi-compiler and viui-build, including the example, check clean on stable. Dependency floors: winit 1.70, softbuffer 1.71, ab_glyph undeclared.
- The standalone gate copies Cellos's `rust-toolchain.toml` and says "stable is not checked" (`scripts/check-viui-standalone.sh:13-14,63`).
- **Fix (S):** `rust-version = "1.88"` ([INFERENCE]: 1.88 itself is untested; 1.89 is verified). Ship no toolchain file in the new repo, and run a stable + MSRV CI matrix. The riscv no_std build there needs only `rustup target add`, no build-std.

**[MED] Rustdoc has warnings, big gaps and no runnable examples.**
- `cargo doc` warnings:
  - `viui/src/lib.rs:12` (unescaped `<T>`, twice)
  - `signal.rs:2` (same)
  - `node_widgets/markdown/parse.rs:42` (unresolved link `url`)
  - `viui-raster/src/shadow.rs:19` (links to private `MAX_SPREAD`)
- `-W missing_docs` counts: viui 340, raster 33, text 17, fonts 6, macros 1.
- None of viui's doctests run. All 7 are `rust,ignore`: `animation.rs:13,130`, `app_runner.rs:24`, `build.rs:4`, `lib.rs:75,90`, `dropdown.rs:11`. `viui-macros/src/lib.rs:14` is also `ignore`.
- The README is not the crate doc, so its examples are never compiled.
- The docs CI builds riscv only and does not deny warnings (`docs.yml:57-61`).
- **Fix (M):**
  - Un-ignore the doctests; they are pure alloc code and can run on the host.
  - Add `#![doc = include_str!("../README.md")]` to viui.
  - Add `#![warn(missing_docs)]` one crate at a time.
  - Set `RUSTDOCFLAGS=-D warnings` in CI.
  - Add `[package.metadata.docs.rs]` with no `gles2`.

**[MED] CI does not cover the split.**
- Host tests (`ci.yml:2413-2416`) skip viui-macros and viui-build. The gui repo's CI tests only `-p viui` (`gui/.github/workflows/ci.yml:101-102`).
- The fmt check (`ci.yml:264`) skips the 3 excluded workspaces. They are formatted today; I checked.
- No clippy runs on host `--all-targets`. Running it on stable gives:
  - an **error** (deny-by-default `approx_constant`) at `vi-compiler/tests/expr_tests.rs:37`
  - a manual `strip_prefix` at `parser.rs:704`
  - `chunks_exact` with a constant size at `viui/src/font_context.rs:142`, `viui-text/src/font_atlas.rs:396,398` and `viui-raster/src/tests.rs:105`
  - an unused `font` at `flex_box.rs:1019`
- `viui-standalone` (`ci.yml:2473-2490`) runs only test plus a riscv build on the pinned nightly. Nothing runs `cargo package`.
- **Fix (M):** the new repo's CI runs:
  - fmt
  - clippy `--all-targets -D warnings` on the host and on a no_std target
  - test and doc with `-D warnings`
  - MSRV
  - `cargo publish --dry-run --workspace`
  - cargo-deny, moved from `ci.yml:3140`
  - the winit Windows/macOS checks, moved from `ci.yml:2431-2435`

**[MED] License headers are inconsistent.**
- SPDX headers per crate (files with header / total files): viui 63/72, viui-raster **0/6**, viui-text 2/3 (`font_atlas.rs` has none), vi-compiler 0/17, viui-build 0/1, viui-macros 0/1, viui-fonts 0/1.
- The ostd originals never had MPL headers either (checked `aeada68377^`); plan phase-01 line 23 assumed they did.
- Font third-party notices live only in `gui/NOTICE`, and no crate ships that file. `viui-fonts` has no root LICENSE, but `fonts/*/OFL.txt` is packaged (verified).
- Licenses are mixed: MIT, Apache-2.0 OR MIT, and MPL-2.0.
- **Fix (S):** add MPL Exhibit A headers to every file in raster and text, and SPDX headers everywhere else. Put a NOTICE at the new repo root and give viui-fonts a README with font provenance. Optionally relicense the MIT crates as `MIT OR Apache-2.0`; that is the owner's call.

## Low

**[LOW] Names and descriptions.** Every name is free on crates.io: the API returns 404 for viui, viui-raster, viui-text, viui-fonts, viui-macros, viui-cellos, viui-winit, vi-compiler (and vi_compiler) and viui-build, with `serde` returning 200 as the control.
- `vi-compiler` is a generic, off-brand name.
- The `viui-macros` description says "ViUI v2" (`Cargo.toml:6`).
- The vi-compiler description says "lexer + parser → AST" but the crate also generates Rust code.
- The brand is spelled three ways: ViUI, viUI, CellOS.
- **Fix (S):** rename to `viui-compiler` (lib `viui_compiler`, same binary), use "viUI" everywhere, and publish soon to claim the names.

**[LOW] `viui-cellos/Cargo.toml:9-12` and other gui workspace crates have no `publish = false`.** viui-cellos depends on unpublished ostd, wire and display-proto. **Fix (S).**

**[LOW] `viui/Cargo.toml:14`, `lib.rs:66` — viui always pulls in the proc macro and vi-compiler,** even for apps that only use the Rust builder. **Fix (S):** make it an optional `macros` feature, on by default.

**[LOW] Crate docs are written from Cellos's point of view.**
- `viui-raster/src/lib.rs:1,31-34` and `icons.rs:1,6` ("CellOS Linear", "the compositor")
- `viui-text/src/lib.rs:5-8` ("Moved from ostd unchanged")
- `viui/src/lib.rs:2` and `app_runner.rs:130`
- `docs/specs/28-viui.md` (147 lines) and `docs/guides/viui-guide.md` (246 lines) live in the Cellos repo.
- **Fix (S):** make the crate docs platform-neutral, move the guide into the new repo, and keep the adapter section in Cellos.

## Moving to its own repo

- **History.** 59 of the 184 cellos-gui commits touch the 8 crate directories.
  - Extract with `git filter-repo --path libs/viui --path libs/viui-raster … --path tools/vi-compiler --path tools/viui-build` on a clone of cellos-gui.
  - Older raster/text history stays in core cellos (`libs/ostd/src/display/linear*.rs`, `font_atlas.rs`, `typography.rs`, deleted in `aeada68377`). `--follow` stops at gui commit `ceb3280`. Either accept that and cite the core commit in NOTICE, or graft that history in with filter-repo.
- **Consumers in Cellos.** 13 manifests under `gui/cells/**` use path deps:
  - apps: chrome, desktop, fb-console, files, ocel, robot-dashboard, terminal
  - demos: doom, tetris, tetris-c, tetris-lua, viui-demo (plus its `viui-build` build-dep)
  - services: compositor

  Switch them to `[workspace.dependencies] viui = "0.x"` in `gui/Cargo.toml` with `.workspace = true` in each crate. For co-development, use `[patch.crates-io]` pointing at a sibling checkout or a git rev. viui-cellos stays in cellos-gui and depends on the published `viui`.
- **Cellos tooling to change.**
  - Remove the viui steps at `ci.yml:2413-2435`, the `viui-standalone` job (`ci.yml:2473-2490`) and `scripts/check-viui-standalone.sh`.
  - Move cargo-deny for viui-winit (`ci.yml:3140`) and the font exception (`deny.toml:85`) to the new repo.
  - Update `docs.yml:59`.
  - Point the app-tier validator (`public_api.py:19-24`, `source.py:89`) at the pinned registry source.
  - Update `gui/LICENSE:16-30`, the font entries in `gui/NOTICE`, and `LICENSING.md:38`.
  - Cellos's build-std and rv64 RUSTFLAGS apply to registry crates the same way, so the build needs no change.
- **Publish order:** viui-fonts → viui-raster → viui-text → vi-compiler (renamed) → viui-macros → viui → viui-build → viui-winit.

## Keep as is

- `#![forbid(unsafe_code)]` and `no_std` on every core crate. No feature gates, so the code is stable-ready.
- The platform boundary: viui depends on no OS crate, enforced by `cargo tree` in CI (`ci.yml:2417-2423`). The standalone gate's metadata check that every local package sits inside the copy is worth carrying into the new repo.
- viui-text doesn't leak `ab_glyph` types in its public API.
- Fonts are a separate OFL crate. Packages are small (fonts 1.0 MiB compressed). OFL texts are packaged.
- Every license field is valid SPDX, every crate has a LICENSE file, and path deps already carry `version =`.
- viui-winit has its own example and checks for the Windows and macOS targets. `gles2` and all examples compile.