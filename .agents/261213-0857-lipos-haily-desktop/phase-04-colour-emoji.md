---
phase: 4
title: "Colour emoji"
status: completed
priority: P1
effort: "6d"
dependencies: [3]
tier: thinking
checkpoint: true
---

# Phase 4: Colour emoji

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D3 · [scout-report](./scout-report.md) P0-1 · [TextScout](./research/TextScout.md) § Colour · [phase-outline](./research/phase-outline.md) § 4

## Overview
Colour glyphs (CBDT/sbix PNG, COLR v0, COLR v1) with an RGBA glyph cache and BGRA blit, plus emoji clustering (ZWJ, VS16, skin tones, flags). Closes slice A (phases 1–4).

## Key Insights
- `GlyphAtlas::rasterize_glyph` (`libs/lipos-text/src/font_atlas.rs:141`) returns coverage only; budget `MAX_CACHED_GLYPHS=512`, `MAX_CACHE_BYTES=256 KiB` (`:50-51`), cleared wholesale; `MAX_FONT_PX=128` (`:53`).
- `Fonts::draw_run` (`run.rs:132`) blends one colour; canvas entry points `Canvas::draw_text_run` (`libs/lipos/src/canvas.rs:167`), framebuffer `:175`, scaled `canvas/scaled.rs:116`; `draw_bitmap` exists (`canvas.rs:171`).
- zune-png is optional in core (`libs/lipos/Cargo.toml:22`), not in lipos-text.
- `deny.toml:32-33` allows OFL only for `lipos-fonts` → test-only emoji asset needs no deny change if not packaged in a crate.

## Requirements
- Functional: feature `color-glyphs` in lipos-text (dep `zune-png` optional, no default features); RGBA entry kind with separate budget (default 4 MiB); CBDT/sbix pick strike ≥ px, bilinear downscale; COLR v0 layers tinted by CPAL via ab_glyph outlines; COLR v1 via ttf-parser `Painter` (solid, linear/radial/sweep, clip boxes; other composite modes → src-over, logged once); `ShapedGlyph` colour flag; draw path blits premultiplied BGRA, ignores text colour, honours opacity.
- Clustering: itemizer keeps an emoji sequence (ZWJ, VS16, Fitzpatrick, RI pairs) in one font run, resolved on the sequence's first base.
- Non-functional: no_std + forbid(unsafe); riscv build with feature on.

## Architecture
- `ShapedGlyph` gains `flags: u8` (`COLOR`), set when face has COLR/CBDT/sbix entry for glyph (checked once per glyph, memoized).
- `font_atlas.rs`: `enum CachedGlyph { Coverage(Vec<u8>), Rgba(Vec<u8>) }`; `rasterize_color(glyph, px) -> Option<(GlyphMetrics, &[u8])>`; RGBA LRU separate from coverage cache.
- `color.rs` (cfg feature): `raster_image` (ttf-parser `glyph_raster_image` → zune-png decode → premultiply → scale), `colr_v0`, `colr_v1` (`Painter` impl rasterizing paths via ab_glyph outline coverage into a layer buffer, gradient fill per pixel).
- `draw_run`: if `COLOR` → BGRA src-over with `opacity`; else coverage path unchanged.
- `ScaledCanvas` passes through scaled px (no change beyond signature if any).

## Assumptions
- **Claim:** ttf-parser 0.25.1 `Face::paint_color_glyph` + `Painter` trait covers COLR v1 gradients/clip. **Confidence:** medium. **How to verify:** read `ttf-parser-0.25.1/src/tables/colr.rs` in registry.
- **Claim:** ab_glyph exposes the inner ttf-parser face or we can build a second `ttf_parser::Face` on the same bytes. **Confidence:** high (rustybuzz path already re-parses). **How to verify:** phase-2 `Entry` face handle.
- **Claim:** Segoe UI Emoji = COLR (v0/v1), Apple Color Emoji = sbix, Noto Color Emoji = CBDT or COLRv1 build. **Confidence:** high. **How to verify:** checkpoint screenshots.
- **Claim:** emoji subset assets (CBDT, COLRv0, COLRv1; OFL Noto) fit ≤ 300 KB total. **Confidence:** medium. **How to verify:** `pyftsubset` with needed codepoints.
- **Claim:** rustybuzz with emoji font produces a single glyph for ZWJ/RI sequences via GSUB `ccmp/liga`. **Confidence:** high. **How to verify:** test below.

## Related Code Files
- Create: `libs/lipos-text/src/color.rs`, `libs/lipos-text/tests/fonts/emoji-{cbdt,colr0,colr1}.ttf` (+ OFL.txt), `libs/lipos-text/src/color_tests.rs`
- Modify: `libs/lipos-text/src/{font_atlas.rs,run.rs,shape.rs,fonts.rs,lib.rs}`, `libs/lipos-text/Cargo.toml`, `libs/lipos/src/canvas/{framebuffer.rs,scaled.rs}`, `libs/lipos/Cargo.toml` (forward feature), `libs/lipos-winit/Cargo.toml` (enable by default), `libs/lipos-winit/examples/text_fallback.rs`

## Implementation Steps
1. Branch `feat/color-emoji`; feature wiring `lipos-text/color-glyphs` → `lipos/color-glyphs` → enabled by `lipos-winit`.
2. Emoji sequence clustering in itemizer (extend grapheme run with Extended_Pictographic, ZWJ, VS16, modifiers, RI pairs).
3. Colour flag + RGBA cache kind + budgets.
4. CBDT/sbix, COLRv0, COLRv1 rasterizers.
5. BGRA blit in `draw_run`; opacity.
6. Tests + one golden per format (PNG reviewed); update `text_fallback.rs` emoji line.
7. Checkpoint A run (below); checks; Cellos sync (zune-png into lipos-text closure).

## Todo List
- [x] feature + deps
- [x] emoji clustering (grapheme clusters already keep ZWJ/RI/modifiers; VS16 + keycap resolution added)
- [x] RGBA cache
- [x] CBDT/sbix, COLRv0, COLRv1
- [x] blit + opacity
- [x] tests, visual sheet, independent review + fixes
- [x] PR #9 (merged bdff85d), Cellos sync (gui 50f7949); CI Windows screenshot: CJK, Hangul and a colour 🔥 (Segoe UI Emoji); macOS runner screenshots show no app window (screen-capture permission), macOS log reports 0 missing characters

## Success Criteria
- [x] `color::tests::the_status_line_has_two_colour_glyphs`.
- [x] `color::tests::a_flag_and_a_skin_tone_are_one_glyph_each`.
- [x] `color::tests::a_bitmap_emoji_draws_in_its_own_colours` — red vs blue text colour identical; half opacity differs and stays light.
- [x] Per format: `colr_v0_draws_its_layers_in_palette_colours`, `colr_v1_gradients_run_from_red_to_blue` (linear, radial, sweep), CBDT above — pixel assertions instead of FNV goldens.
- [x] `color::tests::the_colour_cache_stays_within_its_budget` (121 sizes of one emoji).
- [x] `color::tests::the_emoji_selector_takes_the_colour_face_over_a_text_font` (❤ vs ❤️).
- [x] `color::tests::a_hostile_paint_graph_draws_nothing_and_stops` (nested 32767× transforms; 5000 v0 layers at 128 px).
- [x] Checkpoint (full; macOS screenshot unavailable on the runner, sbix covered by test font + macOS log 0 missing): `scripts/check.sh`; `cargo test --workspace`; `cargo deny --all-features check`; riscv clippy `lipos-text --features color-glyphs` and `lipos`; CI smoke runs `text_fallback` on 3 OS; manual screenshot set (Windows COLR, macOS sbix, Linux Noto) attached to PR; review via `/hc-review` on the PR.

## Risk Assessment
- COLRv1 full fidelity is large → approximated composite modes, logged. Medium.
- sbix strikes huge (160 px) → downscale cost; cached. Low.
- Rollback: revert PR; `ShapedGlyph` field addition is a public struct change → CHANGELOG + Cellos sync (struct literal users).

## Security Considerations
Embedded PNGs in untrusted fonts: zune-png with dimension cap (≤ 512×512, `MAX_GLYPH_PIXELS`-style limit) before decode; COLR recursion depth capped (ttf-parser limit + own 64).

## Next Steps
Phase 5 uses colour flag in Paragraph paint; phase 8 checkpoint renders emoji in markdown.

## Evidence (after last edit)
- `cargo test -p lipos-text --features color-glyphs`: 32 passed; `scripts/check.sh` OK (stable + 1.89, feature matrix incl. `color-glyphs` on riscv); `cargo deny --all-features check` OK (lock unchanged); `cargo check -p lipos-winit` windows-gnu + aarch64-darwin.
- Visual: sheet with Noto Color Emoji (CBDT) and Segoe UI Emoji (COLR) at 16/32/56 px — Vietnamese text, 🔥 👨‍💻 🇻🇳 👍🏽 😀 1️⃣ 🌈 in colour.

## Deviation Log
- Deviation: colour data read with read-fonts 0.47 (`harfrust::Font` = `read_fonts::model::Font`, already cached per face) instead of ttf-parser: `ColorGlyph::paint` + own `PaintSink` (COLR v0/v1), `BitmapStrikes::select_bitmap` (CBDT/sbix), outlines for clips via read-fonts `PathSink` → `ab_glyph_rasterizer`.
  Why: ttf-parser is unmaintained (RUSTSEC-2026-0192 ignored); read-fonts is maintained and already in the tree. Impact: `lipos-text` optional deps read-fonts, zune-core/png, ab_glyph_rasterizer, libm (no new crates in the lock).
- Decision: `ShapedGlyph::color: bool` (not `flags: u8`); colour checked at shape time only for faces with COLR/CBDT/sbix.
- Decision: colour image cache per font entry, 4 MiB, cleared wholesale when full; images ≤ 512 px a side; bitmaps scaled by area averaging; palette 0; palette index 0xFFFF (text colour) drawn black (cached images do not know the text colour).
- Decision: composite modes: Porter-Duff, plus, screen, multiply exact; other blend modes → source-over.
- Decision: VS16 clusters (❤️) take a colourful face (found or from the source) even when a text font has the character; keycaps resolve by U+20E3.
- Deviation: test fonts: `colr0.ttf`/`colr1.ttf` synthetic (built by `tests/fonts/make_color_fonts.py` with fontTools), `emoji-cbdt.ttf` Noto Color Emoji subset (OFL, `tests/fonts/OFL.txt`); no sbix asset (sbix shares the PNG path; placement differs by origin only).
- Deviation: test asserts pixels/colours instead of FNV goldens per format (more robust to resampling changes); visual check on a sheet rendered with the real Noto Color Emoji (CBDT) and Windows' Segoe UI Emoji (COLR) at 16/32/56 px.
- Surprise: synthetic test glyph on U+E000 resolved to Inter (it has PUA glyphs) → moved to U+1F7E5–7; `hmtx` lsb must equal xMin or read-fonts shifts the outline.
- Decision (review ColorReview, 1 blocker 2 major 4 minor, all fixed): path coordinates capped at 16×512 px (font transforms overflowed/stalled ab_glyph_rasterizer), per-glyph work budget 2^24 pixel ops and ≤ 8 layers, colour bitmaps exclude EBDT (`COLOR_BITMAPS`), VS16 misses cached (`no_emoji`), `#️⃣`/`*️⃣` skip the neutral shortcut, bitmap scale single-valued and px = 0 draws nothing, sweep Pad with equal angles, per-kind skip counters for ignored pushes.
- Deviation: PR #9 also carries `a1e59ac` (phase-3 fix): the first missing character no longer waits for fontdb on Windows/macOS.
- Surprise: Windows' Segoe UI Emoji has no flag glyphs: 🇻🇳 draws as "VN" letters (same as Windows itself).
