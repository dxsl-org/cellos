# Phase 05: Standalone gate and docs (checkpoint: slice C)

## Context Links
- [plan.md](plan.md) D2 · phases [01](phase-01-raster-text-crates.md)–[04](phase-04-viui-winit.md)

## Overview
Show that the viUI stack is a library of its own:
- a CI job copies the viUI crates out of the Cellos tree and builds and tests them there;
- each crate carries its license and a README;
- the docs describe the crate set.

## Key Insights
- **What counts as path-free.** The gui workspace still contains Cellos cells, so "path-free" means the viUI
  crates' own manifests reference only each other and crates.io. A copy into a temp directory proves that: a stray
  `../../../libs` breaks the build.
- **The copied set:**
  - `viui`, `viui-raster`, `viui-text`, `viui-fonts`, `viui-macros`, `vi-compiler`, `viui-build`, `viui-winit`;
  - not `viui-cellos` (it is Cellos-specific by design).
- **Licenses per D1:**
  - MIT: `viui`, `viui-macros`, `viui-winit`;
  - MPL-2.0: `viui-raster`, `viui-text`;
  - OFL-1.1: `viui-fonts`;
  - Apache-2.0 OR MIT: `vi-compiler`, `viui-build`.
  - The README states the combined obligations (MPL file-level copyleft on the two raster/text crates).

## Requirements
- `scripts/check-viui-standalone.sh`:
  1. copy the crate set into a temp dir with a generated `[workspace]`;
  2. run `cargo test` (host) and `cargo build --target riscv64gc-unknown-none-elf` for the no_std crates;
  3. fail on any path outside the copy.
- CI job "viUI standalone" running the script.
- `LICENSE` / `OFL.txt` files in every crate, `license` fields correct, and a README in `gui/libs/viui/README.md`
  covering:
  - the crates and their roles;
  - the three ways to build UI;
  - how to run the desktop example;
  - licenses.
- Docs:
  - `docs/specs/28-viui.md` (crate layout, adapters);
  - `docs/guides/viui-guide.md` (desktop quick start);
  - changelog.

## Architecture
- The script is the contract: anything that needs Cellos fails it.

## Related Code Files
- New: `scripts/check-viui-standalone.sh`, `gui/libs/*/LICENSE*`, `gui/libs/viui/README.md`
- Edit: `.github/workflows/ci.yml`, `docs/specs/28-viui.md`, `docs/guides/viui-guide.md`,
  `docs/project-changelog.md`

## Implementation Steps
1. Write the script; run it locally until green.
2. Licenses and README.
3. CI job and docs.
4. Checkpoint.

## Todo List
- [x] standalone script
- [x] licenses, README
- [x] CI job, docs
- [x] checkpoint

## Success Criteria
- The script passes locally and in CI.
- **Checkpoint:**
  - every gate from phases 01 and 03;
  - the desktop example run;
  - Tier 3 Chrome x86;
  - an independent review of phases 01–05.

## Risk Assessment
- Low. The phase adds a script, files and docs.
  - Risk: the rv64 no_std build in the copy needs Cellos' `.cargo/config.toml` (linker/flags). Mitigation: the
    script builds libraries only (no linking), with `-Z build-std` as the gui CI does.
- Rollback: remove the job and the script.

## Security Considerations
- The license text must match each crate's actual origin; the MPL headers moved in phase 01 must survive.

## Next Steps
A later plan covers a separate repository and crates.io publishing (D2), and web/embedded adapters (D3).

## Results (2026-12-09)
- `scripts/check-viui-standalone.sh [work-dir]` builds and tests the viUI crates outside the Cellos tree:
  - It copies `viui`, `viui-raster`, `viui-text`, `viui-fonts`, `viui-macros`, `viui-winit`, `vi-compiler` and
    `viui-build` (not `viui-cellos`) into a fresh workspace with the same `libs/`/`tools/` layout.
  - It drops the members' own `[workspace]` tables, generates a root workspace, copies the pinned
    `rust-toolchain.toml`, and seeds `Cargo.lock` from viui-winit's.
  - `cargo metadata` must show every local package inside the copy.
  - It runs `cargo test --workspace` on the host triple (from `rustc -vV`) and
    `cargo build -p viui -p viui-raster -p viui-text -p viui-fonts --target riscv64gc-unknown-none-elf`.
  - `RUSTFLAGS`, `CARGO_BUILD_TARGET` and the rv64 `CARGO_TARGET_*` overrides are cleared first.
  - Safety: the work dir is made absolute and must be outside the repository, and either empty or an earlier copy
    (marker `.viui-standalone-work`).
  - Runs:
    - passes twice with a relative dir (`/tmp/p06/rel-standalone`);
    - fails, as it should, when an out-of-tree path dep (`wire`) is injected (it lists `abi`, `types` and `wire`);
    - refuses `.`, `gui` and a non-empty foreign dir.
- CI job `viui-standalone` (30 min) runs the script in `$RUNNER_TEMP/viui-standalone`, with the nightly toolchain
  and the rv64 target installed.
- Licenses:
  - `LICENSE` (MIT, "Copyright (c) 2025-2026 DXSL", from the workspace `authors`) in `viui`, `viui-macros`,
    `viui-winit` and `viui-cellos`;
  - `LICENSE-MIT` and `LICENSE-APACHE` (the full Apache-2.0 text) in `vi-compiler` and `viui-build`;
  - the MPL `LICENSE` in `viui-raster`/`viui-text` and `OFL.txt` per font family were added in phase 01.
- `gui/libs/viui/README.md` covers:
  - the crate table with roles and licenses;
  - the contract a platform implements;
  - the three ways to build UI (builder, `.vi` with `viui-build`, `vi_design!`);
  - the desktop quick start (`run`/`run_app`);
  - license obligations (MIT; Apache-2.0 OR MIT; MPL-2.0 §3.2 for the raster/text files, changed or not; OFL for
    the fonts).
- Docs:
  - spec 28 §2.1 "Crate layout and platform adapters", with source anchors (spec-status regenerated);
  - guide section "Running on the desktop";
  - changelog entry for phases 02-05.
- Review (`haily-reviewer`, phases 04-05): BLOCKED. Every finding is fixed; see phase 04 "Review fixes". Phase 05
  items:
  - the script's work-dir safety and relative paths;
  - environment cleanup and the host triple;
  - CI job placement (moved above the KSSH comment block);
  - the README's MPL wording;
  - the guide's theme and DPI statements.
- Checks after the fixes:
  - gui workspace clippy for rv64 with `-D warnings`, and gles2: clean;
  - host tests: viui 106 (2 ignored), viui-cellos 6;
  - viui-winit: `cargo test --locked` gives 7 + 1; `cargo check --locked --all-targets` passes for Windows-gnu and
    aarch64-apple-darwin; `cargo deny` is OK;
  - the Xvfb run shows `Count: 0` then `2`, with the Markdown pane and 0 CPU ticks while idle;
  - `cellos-sign --check --strict` and `check-gui-boundary.py`: OK.
  - checkpoint lanes after the fixes: `viui-managed-surface` passed; Tier 3 Chrome x86 39/39.

## Follow-up fixes (2026-12-10)
- Core layout: `Column` is now as wide as its widest child, and `Row` as tall as its tallest child. They used to
  claim the whole cross axis, so in `row![column, x]` the `x` got zero width, and a widget below a `row!` in a
  column got zero height. A child that fills, such as a progress bar or a scroll area, still fills its parent.
  - New tests: `a_flex_row_gives_a_growing_pane_room_beside_a_boxed_column` and
    `a_row_in_a_column_is_as_tall_as_its_content`. Both fail on the old layout.
- `FlexBox::{child, flex_child, min_child}` and `FlexItem::{fixed, grow}` take `impl IntoNode`, so a `.vi`
  component's `into_node()` box fits.
- The desktop example is back to the planned side-by-side layout: `row![Counter::new(), scroll(markdown(..))]`.
- New core `ViApp::set_font`. `viui_winit::run` resizes the default font on `ScaleFactorChanged`; `run_app` leaves
  font choice to the app.
- GUI-4 Ctrl-C flake in the phase04 lane: fixed in cellbox (2026-12-10). It was not caused by viUI.
  - Cause: `TopSource` (`native_rows.rs`) polls the job latch while it waits for the next frame. When Ctrl-C
    arrived during that wait, it ended its rows like a finished stream. `ExtRun::refill` then closed the external
    stage's stdin, `p03-filter` exited 0, and `settle_external_segment` read only `ExtRun`'s own `interrupted`
    flag. The result was status 0 with no `^C`. Whether it showed up depended on which poller saw Ctrl-C first.
  - Fix: `ExtRun` treats a latch set by any poller of the job as an interrupt, both in `refill` after a fill and in
    `interrupted()`/`conclude`.
  - Checks: `cargo test -p app-cellbox` 252 passed; clippy for rv64 and x86_64-none clean; phase04 lane 3/3 green
    (268 checks, `GUI-4-ctrl-c-status-130-exact`). Before the fix the same tree passed 1/4.
