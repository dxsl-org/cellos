# Plan: viUI as a standalone, cross-platform library

Owner request (2026-12-09): split viUI out of Cellos, following
`.agents/reports/research-261208-1738-viui-standalone-cross-platform.md`.

Scout: [scout-report.md](scout-report.md).

## Owner decisions (2026-12-09)
- **D1 license.** `viui` (core) stays MIT. Raster/text code moved out of `ostd` stays MPL-2.0 in its own crates.
  Fonts stay OFL in their own crate.
- **D2 repo.** Everything stays in `gui/` for this plan. The viUI crates lose every path dependency on
  `../../../libs`, and CI builds them on their own. A separate repo and crates.io publishing come in a later plan,
  once the API is stable.
- **D3 platforms.** Desktop only: winit 0.30 + softbuffer on Linux, Windows and macOS. Web and embedded come later.

## Scope
- **In:**
  - move raster/text/fonts out of `ostd` into gui crates;
  - define a platform contract in the core (`PixelTarget`, `PixelFormat`, palette input, own key types);
  - `viui-cellos` adapter;
  - `viui-winit` desktop adapter with a runnable example;
  - a CI gate that builds and tests the viUI stack without Cellos.
- **Out:**
  - separate repo and crates.io;
  - web, embedded;
  - GPU backends (`gles2` stays an unpublished skeleton);
  - replacing the rasterizer (tiny-skia/vello);
  - full HiDPI layout scaling.

## Phases

| # | Phase | Deliverable | Checkpoint | Status |
|---|---|---|---|---|
| 01 | [Raster and text leave ostd](phase-01-raster-text-crates.md) | `viui-raster` (MPL), `viui-text` (MPL), `viui-fonts` (OFL); every gui caller migrated; `ostd` loses `linear`/`font*`/`typography`; `LineIcon` as a `u8` wire value | **true** (slice A) | done: lanes green 2026-12-09 |
| 02 | [Core platform contract](phase-02-core-platform-contract.md) | `PixelTarget`, core `PixelFormat`/`KeyState`/palette input; `surface::*`, renderer and executor draw on `&mut dyn PixelTarget` | — | done: lanes green 2026-12-09 |
| 03 | [viui-cellos adapter](phase-03-viui-cellos.md) | `window_lifecycle`, `managed_surface`, `input_bridge`, `ViSurface` target and appearance live in `viui-cellos`; apps migrated; `cargo tree -p viui` has no `ostd`/`wire`/`display-proto` | **true** (slice B) | done: lanes green 2026-12-09 |
| 04 | [viui-winit desktop adapter](phase-04-viui-winit.md) | winit 0.30 + softbuffer adapter, desktop example, Linux run plus Windows/macOS `cargo check` in CI | — | done 2026-12-09 |
| 05 | [Standalone gate and docs](phase-05-standalone-gate.md) | CI job building and testing the viUI crates copied out of the tree; README, license files | **true** (slice C) | done 2026-12-09 |

Dependencies: 01 → 02 → 03 → 04 → 05. Phase 04 needs the core free of `ostd` (03). Phase 05 checks what 01–04
produced.

## Target layout
```mermaid
flowchart TD
  apps["Cellos GUI cells"] --> vc["viui-cellos (gui/libs)"]
  apps --> ostd
  desk["desktop apps / examples"] --> vw["viui-winit (std, own workspace)"]
  vc --> core["viui (no_std + alloc, MIT)"]
  vw --> core
  vc --> ostd["ostd: ViSurface, input, appearance (core, MPL)"]
  core --> raster["viui-raster (MPL): linear canvas, icons, bitmap font"]
  core --> text["viui-text (MPL): GlyphAtlas, typography"]
  text --> fonts["viui-fonts (OFL)"]
  core --> macros["viui-macros → vi-compiler"]
  comp["compositor"] --> raster
  comp --> text
```

## Assumptions (unverified)
- A1: `winit` 0.30 and `softbuffer` `cargo check` for `x86_64-pc-windows-gnu` and `aarch64-apple-darwin` on the
  Linux CI host without platform SDKs (check only, no link). Phase 04 verifies this first; if it fails, the fallback
  is a hosted `windows-latest`/`macos-latest` job.
- A2: the core's global system palette (`theme::system_*`) can stay a process-wide value that each adapter sets,
  instead of being injected per window. A desktop process follows one system appearance.
- A3: no core (root workspace) crate needs raster/text; verified by grep in the scout. Phase 01 re-checks with
  `cargo tree`.

## Verification at checkpoints
Every checkpoint runs:
- host tests (viui, compositor, activator, vi-compiler);
- clippy for the gui workspace on rv64;
- `check-gui-boundary.py`, `cellos-sign --check --strict`;
- lanes `viui-managed-surface` and Tier 3 Chrome x86 (flaky; triage by A/B against the parent commit);
- an independent review.

Slice A also runs the phase04 GUI glyph lane. Slice C adds the desktop example run and the standalone gate.
