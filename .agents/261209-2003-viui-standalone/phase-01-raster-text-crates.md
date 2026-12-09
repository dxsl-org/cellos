# Phase 01: Raster and text leave `ostd` (checkpoint: slice A)

## Context Links
- [plan.md](plan.md) D1 (MPL-2.0 stays), D2 (crates live in `gui/`) · [scout-report.md](scout-report.md) "Who else uses"
- Research §Thứ tự thực hiện step 1; `scripts/check-gui-boundary.py`

## Overview
Move the pure pixel code out of `ostd` into three gui crates and migrate every caller in one pass, with no
re-exports left behind:
- the linear canvas, line icons, shadows and the 8×8 bitmap font go to `viui-raster`;
- `GlyphAtlas` and typography go to `viui-text`;
- the bundled Inter and JetBrains Mono fonts go to `viui-fonts`.

The only core-side use, the `LineIcon` wire id that `ViSurface::set_icon` sends, moves to `display-proto`.

## Key Insights
- Core never depends on gui (`check-gui-boundary.py`). The only core reference is `ostd::display::lifecycle.rs:41`
  (`set_icon(LineIcon)`), so the icon *id* must be a protocol type, while the icon *drawing* goes to the raster
  crate.
- The `hypervisor` and `port-platform` crates use `ostd`'s `display` feature for `ViSurface` IPC only, not
  raster/text. After this phase `ostd`'s `fonts` feature has no users and is removed. `display` keeps the IPC
  surface, clipboard, appearance and input routing.
- These files are MPL-2.0. Moving them keeps the license header and the `LICENSE` text; no relicensing (D1).
- `ab_glyph` and `unicode-normalization` move with `viui-text`; `ostd` drops them.

## Requirements
- New `gui/libs/viui-raster` (MPL-2.0, `no_std`, `#![forbid(unsafe_code)]` if the moved code allows it):
  - `linear` canvas, `Bgra`, `RoundRect`, `Radii`, `CONTROL_RADIUS`, `PANEL_RADIUS`, shadows;
  - `icons` drawing;
  - `font8x8`.
- New `gui/libs/viui-text` (MPL-2.0, `no_std`): `GlyphAtlas`, `supported_size`, `MAX_FONT_PX`, `TextFonts`,
  `FontFace`, `normalized_chars`, `is_combining_mark`.
- New `gui/libs/viui-fonts` (OFL-1.1, data only): the six TTFs plus `OFL.txt`, exported as `&'static [u8]`.
- `display-proto`: `LineIcon` (wire value + `from_u…`), used by `ostd::display::lifecycle` and by the raster icons.
- Migrate every caller to the new crates; no re-exports remain in `ostd`:
  - viui;
  - compositor;
  - desktop, files, ocel, terminal, fb-console, chrome;
  - tetris, tetris-c, tetris-lua;
  - `scripts/phase04-gui-glyphs`.
- Delete `ostd::display::linear*`, `ostd::font`, `ostd::font_atlas`, `ostd::typography`, `assets/fonts`, and the
  `fonts` feature.
- `scripts/tier1-closure.generated.toml` regenerated; `cellos-sign --check --strict` green (crates and files move
  between tiers).

## Architecture
- Crates sit beside `viui` in `gui/libs/` and are members of the gui workspace.
- `viui-text` depends on `viui-fonts` only for the default face; `GlyphAtlas::from_static` stays.
- `viui-raster` needs `viui-text` only if `linear` draws scaled text today. Check `linear/canvas.rs`; otherwise the
  two crates stay independent.

## Related Code Files
- Move from: `libs/ostd/src/{display/linear.rs, display/linear/*, font.rs, font_atlas.rs, typography.rs}`,
  `libs/ostd/assets/fonts/**`
- Edit: `libs/ostd/{Cargo.toml, src/lib.rs, src/display.rs, src/display/lifecycle.rs}`,
  `libs/display-proto/src/icon.rs`
- Edit callers: `gui/libs/viui/**`, `gui/cells/services/compositor/**`,
  `gui/cells/apps/{desktop,files,ocel,terminal,fb-console,chrome}/**`, `gui/cells/demos/tetris*/**`,
  `scripts/phase04-gui-glyphs/**`, `gui/Cargo.toml`
- Regenerate: `scripts/tier1-closure.generated.toml`, `docs/spec-status.generated.md` if anchors move

## Implementation Steps
1. Add `LineIcon` to `display-proto`; switch `ostd::display::lifecycle` and the raster icons to it (`ostd` still
   builds).
2. Create the three crates by `git mv`-style moves (keep history readable), with their manifests and licenses.
3. Migrate callers crate by crate (mechanical path rewrite), then delete the `ostd` modules and the `fonts` feature.
4. Regenerate the tier-1 closure; update the cellos-sign allowlist if unsafe-bearing files moved.
5. Checkpoint.

## Todo List
- [x] `LineIcon` wire value (see Deviations: `u8`, not a `display-proto` type)
- [x] `viui-raster`, `viui-text`, `viui-fonts`
- [x] migrate callers, delete from `ostd`
- [x] closure and signing gates
- [x] checkpoint

## Success Criteria
- `rg 'ostd::(display::linear|font_atlas|typography|font::)'` finds nothing; `cargo tree -p ostd` has no
  `ab_glyph`.
- **Checkpoint:**
  - host tests (viui 107, compositor 90, activator 12, vi-compiler);
  - clippy gui rv64 and gles2;
  - root workspace clippy/x86/aarch64 lint via the pre-push gate;
  - `check-gui-boundary.py`;
  - `cellos-sign --check --strict`;
  - lanes `viui-managed-surface`, phase04 GUI glyph test, Tier 3 Chrome x86;
  - independent review.
- Pixels unchanged: the phase04 glyph lane compares rasterized glyphs; viui render tests stay byte-identical.

## Risk Assessment
- Medium. This touches every GUI cell, but only through mechanical import changes.
  - Risk: unsafe allowlist entries keyed by path. Mitigation: update `cellos-sign` inputs in the same commit.
  - Risk: the tier-1 closure stales again. Mitigation: regenerate in the phase.
- Rollback: revert the gui and cellos commits together (submodule pointer). No data or ABI is persisted; the
  `LineIcon` wire values are unchanged.

## Security Considerations
- Moving code must not drop `#![forbid(unsafe_code)]` or the size clamps in `GlyphAtlas` (`supported_size`, the
  64 KiB coverage cap). Diff the moved files against their originals (content-identical except paths).

## Next Steps
Phase 02 defines the core platform contract on top of these crates.

## Results (2026-12-09)
- New gui crates:
  - `viui-raster` (MPL-2.0): `linear` → crate root, plus `icons`, `shadow` and `font8x8`;
  - `viui-text` (MPL-2.0): `font_atlas`, `typography`;
  - `viui-fonts` (OFL-1.1): six TTFs + `OFL.txt`.
  All three are `no_std` (std only under `cfg(test)`) and now `#![forbid(unsafe_code)]`. The moved files are
  byte-identical except for paths and docs; `icons.rs` also lost `for_mime` (below).
- `ostd` lost `display::linear*`, `font`, `font_atlas`, `typography`, `assets/fonts`, the `fonts` feature and the
  `ab_glyph`/`unicode-normalization` dependencies. The root workspace dropped `ab_glyph`; Cargo.lock has 64 fewer
  lines.
- 54 gui files rewritten mechanically. Cargo dependencies were added to viui, the compositor, 7 apps and 5 demos.
  `LineIcon::for_mime` moved to `viui::surface::icon_for_mime`, which keeps `wire` out of the raster crate.
- Gates and docs:
  - CI host tests now run the three crates; the `ostd` test step uses `--features display`;
  - `deny.toml` has an OFL-1.1 exception for `viui-fonts`;
  - tier-1 closure regenerated (+3 packages);
  - ABI record §16, `LICENSING.md`, `LICENSE`, `gui/LICENSE`, `gui/NOTICE` (fonts moved from the
    root `NOTICE`), `gui/README.md`, the ocel guide and the phase04 glyph helper (template and script comments) all
    updated.
- Review (independent `haily-reviewer`): BLOCKED on two High findings, both fixed:
  - the `ostd` CI step still asked for the removed `fonts` feature;
  - cargo-deny rejected OFL.
  The Medium and Low findings were also fixed:
  - `tetris-lua` lost a `cfg(not(lua_c_unavailable))` on an import;
  - the `set_icon` contract (see Deviations) now has a pinning test;
  - the moved code is stated as plain MPL-2.0 (the Cell Linking Exception covers only `libs/ostd/`);
  - stale comments and `LICENSING.md` paths were corrected.
- Checks:
  - host tests:

    | crate | passed | ignored |
    |---|---|---|
    | viui | 107 | 2 |
    | viui-raster | 7 | 0 |
    | viui-text | 6 | 0 |
    | compositor | 90 | 0 |
    | activator | 12 | 0 |
    | ostd (`--features display`) | 114 + 4 + 4 | 0 |

  - clippy for the gui workspace on rv64 `-D warnings`, `-p viui --features gles2`, and `cargo check` of
    doom/tetris-c/tetris-lua: clean (pre-existing warnings only);
  - `cellos-sign --check --strict` OK, `check-gui-boundary.py` OK, `cargo deny … licenses` OK,
    `check-spec-anchors.py` current;
  - lanes:
    - `viui-managed-surface`: passed;
    - phase04 GUI glyph test: 268 checks pass, pixel-exact, canonical hashes unchanged;
    - Tier 3 Chrome x86: 39/39. An earlier run failed only the known `relaunch-shows-chromium` flake.

### Deviations
- `LineIcon` stayed in `viui-raster`, and `ViSurface::set_icon` takes the `u8` wire value (`LineIcon::X as u8`).
  The plan put the id in `display-proto`, but the raster crate then would depend on a core crate and stop being
  standalone (phase 05). The wire field was already a `u8` (`SetIcon.icon`) and the compositor refuses unknown
  values. `viui_raster::icons` now pins every discriminant in a test.
- `icon_for_mime` is now in `viui` (MIT). The 12-line mapping came from an MPL file whose only author is the
  copyright holder; the commit records that it is relicensed under MIT.
- Spec 23 (`docs/specs/23-native-sdk-contract.md`) still lists `font` and `font_atlas` in its STABLE `ostd` core
  helpers row. It is the bound source of the app-tier acceptance ledger: editing it causes "source import or
  digest drift", and a fix needs a `source_amendment` event signed by the steward and the reviewer (like event 19).
  The row is left untouched and is now stale until the owner records that amendment.
