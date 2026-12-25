---
phase: 7
title: "Media: image decoding, SVG, QR code (optional features)"
status: completed
priority: P3
effort: "3d"
dependencies: []
tier: high
checkpoint: true
---

# Phase 7: Media features

## Context Links
- `~/lipos/libs/lipos/src/widgets/image.rs` (takes `Signal<Option<Bitmap>>`), `docs/slint-to-lipos.md`
  ("image files and decoding: not supported")
- Precedent in Cellos: Ocel decodes PNG/JPEG with `zune-png` / `zune-jpeg` (`default-features = false`, no_std)
  and rasterises a flat SVG subset (`gui/cells/apps/ocel/src/image/svg.rs`, 713 lines, MIT)
- iced `image`, `svg`, `qr_code`; Slint `Image` (PNG/JPEG/SVG via `@image-url`)

## Overview
Apps today must decode images themselves and hand Lipos a `Bitmap`. Add opt-in decoding (PNG, JPEG), SVG icons,
and a QR code widget — behind Cargo features so the default build and the Cellos binaries do not grow.

## Key Insights
- Features unify across a workspace build (Cellos gui builds all apps together), so every feature here must be
  off by default and cost nothing when off — the font-size lesson from the 0.3.0 sync.
- `zune-*` already passes Cellos' license and `no_std` bar (used by Ocel) [assumption: also passes Lipos'
  `deny.toml`; check before adding].
- SVG: full `resvg/usvg` needs `std` [assumption: verify]; a flat subset (paths, fills, strokes, transforms,
  viewBox — icons) fits `no_std` and the existing `Canvas` path fill. Port Ocel's rasteriser concept onto
  `Canvas` paths rather than copying its own scanline code.
- QR: `qrcodegen-no-heap` / `qrcodegen` (MIT) [assumption: no_std; verify] → draw modules as rects.

## Requirements
- Feature `image-decode`: `Bitmap::decode(bytes) -> Result<Bitmap, DecodeError>` (PNG incl. alpha, baseline +
  progressive JPEG), size limits (max 16384×16384, max 256 MiB decoded) checked before allocation.
  `.lipos` `Image { source: @image_url("ui/logo.png"); }` → `include_bytes!` + decode once (lazy static per image)
  [assumption: compiler can resolve paths relative to the `.lipos` file, as `import` does].
- Feature `svg`: `Svg::new(bytes_or_str)` scaled to its box, `.color(Value<Color>)` to tint monochrome icons;
  unsupported elements (text, filters, gradients beyond linear) are skipped and reported once via `log`-free
  `Svg::unsupported()` list; `.lipos` `Svg { source: @image_url("icon.svg"); colorize: c; }`.
- Feature `qr`: `QrCode::new(Value<String>)` `.cell_size(px)`, error-correction level; `.lipos` `QrCode { data: s; }`.

## Architecture
`libs/lipos/src/media/{decode.rs, svg/{parse.rs, draw.rs}, qr.rs}` each `#[cfg(feature = ..)]`; widgets in
`widgets/svg.rs`, `widgets/qr_code.rs`. Compiler emits the feature-gated code only when used and errors with
"enable the `svg` feature of lipos" if the feature is off [assumption: detectable via `cfg!` in generated code].

## Related Code Files
- Modify: `libs/lipos/Cargo.toml` (features, optional deps), `widgets/image.rs`, `lower/widget_table.rs`,
  `deny.toml`, `scripts/check.sh` (check each feature alone and all together, stable + 1.88 + riscv64)
- Create: files above, test assets (small PNG/JPEG/SVG under `libs/lipos/tests/assets/`, own work, license noted)

## Implementation Steps
1. Research spike (0.5d): confirm no_std + license + MSRV 1.88 for `zune-png`, `zune-jpeg`, a QR crate; decide
   SVG subset parser (own, `roxmltree` if no_std). Record results in this phase's Deviation Log.
2. `image-decode` + limits + `@image_url` lowering.
3. `svg` subset + tint.
4. `qr`.
5. Docs (language, syntax, slint-to-lipos: remove "image files and decoding"), CHANGELOG, README feature table.

## Todo List
- [x] Dependency spike
- [x] image-decode + @image_url
- [x] svg subset
- [x] qr
- [x] Docs + check.sh feature matrix

## Success Criteria
- Decode tests: known PNG/JPEG pixels match expected BGRA; a 70000×70000 header is refused before allocating;
  truncated files return `Err`, never panic (fuzz target added under `fuzz/` if the repo has one [assumption]).
- SVG: icon set renders equal to reference frames (looked at before recording); tint changes colour only.
- QR: decoded back by a reference decoder in a test [assumption: dev-dependency available] or matches known
  module patterns for fixed inputs.
- Default build binary size unchanged (compare `examples` release size before/after); gate + deny green with
  each feature on.

## Risk Assessment
- Untrusted image bytes are an attack surface: limits + no unsafe + fuzzing; decoding stays opt-in.
- Dependency licences: checked in the spike; MPL/OFL-style exceptions only with owner approval.
- Rollback: features are independent; removing one deletes its module and Cargo feature.

## Security Considerations
Decoders parse untrusted input: size limits before allocation, no `unsafe` in Lipos code, fuzz the decode entry
points, document that apps should not decode unbounded network data on the UI thread.

## Next Steps
Cellos could replace Ocel's private decoders with Lipos' features later (separate Cellos task; Ocel's MIT code
can move with attribution).

## Deviation Log
- **Spike:** `zune-png 0.5.2` (MSRV 1.87), `zune-jpeg 0.5.15`, `zune-core 0.5.4`: MIT/Apache/Zlib, no_std
  with `default-features = false`; `qrcodegen-no-heap 1.8.1` (MIT, `#![no_std]`); SVG coverage via
  `ab_glyph_rasterizer 0.1.10`, already in the tree through `ab_glyph` (no new crate for `svg`).
  `cargo deny --all-features` OK; the 1.88 bare-metal build with all three features is in `check.sh`.
- **Decision — `image_url("..")`, not `@image_url`:** `.lipos` keeps `@` as an error that names the
  replacement (as for `@linear-gradient`). Paths are relative to the `.lipos` file, kept in the crate,
  checked to exist with a fitting extension, and emitted as `include_bytes!` of the absolute path.
  Works in files compiled by lipos-build, not in `lipos!` (no folder): an error says so.
- **Deviation — decoded when the component is built**, not once per program (no lazy static in
  no_std without a sync primitive); documented in the language reference.
- **Decision — SVG drawn into a bitmap** at the box size (cached by size and tint) and blitted;
  Canvas has no path fill. Strokes are quads plus round joins/caps. Fill rule: non-zero only.
  Curves flattened to ~2 px lines; lines are clipped at the canvas sides so coverage never wraps rows.
- **Decision — `colorize`** (Slint's name) rather than `.color`: one vocabulary.
- **Feature gates:** generated code goes through `__lipos_image_file!` / `__lipos_svg!` / `__lipos_qr!`,
  which name the feature in a `compile_error!` when it is off (checked by hand in a scratch crate).
- No fuzz directory in the repo; truncation of every prefix is a unit test instead.
- No QR reference decoder available (no zbar/OpenCV): tests check version size and finder patterns.

## Evidence
- `scripts/check.sh` OK (incl. each feature alone + none on riscv64, MSRV all features);
  `cargo deny --all-features` OK. Unit: image decode (3: PNG RGBA/gray/16-bit pixels, baseline +
  progressive JPEG, 70000² header TooLarge before decode, truncations, foreign bytes), svg (9), qr (1).
  Compiler `assets_tests.rs` (2), fixture `media.lipos` + twin equal. Example `media_gallery` frame
  looked at (decoded PNG, tinted hearts at two sizes, stroked gear, QR), behaviour test.
- Default build: `cargo tree -p lipos` on the bare target lists no zune/qrcodegen.
