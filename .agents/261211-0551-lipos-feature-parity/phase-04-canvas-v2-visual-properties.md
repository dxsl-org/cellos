# Phase 04: Canvas v2 (GPU-ready) and common visual properties

## Context Links
- [plan.md](plan.md) D3 · `libs/lipos/src/canvas.rs`, `renderer.rs` · 261210 D2 and `reports/review-api.md`
  (why the old GPU skeleton was removed)

## Overview
Settle the public `Canvas` contract before 0.3.0 so that a GPU renderer can implement it later without a
breaking change, and use it to give every element `background`, `border-radius`, `border`, `opacity` and `clip`.

## Key Insights
- `Canvas` is public and implemented by renderers. After publishing, adding a defaulted method is compatible;
  changing a signature is not. The GPU-hostile parts today:
  - `draw_image(dest, pixels, stride)` passes raw pixels on every call: a GPU backend would upload each frame.
  - No rounded rect, opacity group or gradient: a GPU backend would have to rasterise them on the CPU.
  - `draw_text` takes `&mut Font` (CPU atlas state) instead of a shaped run the backend can cache.
- The CPU renderer stays the default and the `no_std` path; GPU is an optional crate (D3), not a feature of `lipos`.
- Partial repaint (damage) stays in `Renderer::render(damage, …)`; a GPU backend may redraw the full frame.

## Requirements
- `Canvas` v2: `fill_round_rect(rect, radii, paint)`, `stroke_round_rect(rect, radii, width, paint)`, `Paint`
  = solid colour or linear gradient; `push_opacity(alpha)` / `pop`; `push_clip_round(rect, radii)` / `pop`;
  `draw_image(dest, &Image)` where `Image` is a shared handle with a stable id (backends cache uploads);
  text drawn from a shaped `TextRun` (glyph ids + positions + font id) produced by a `TextShaper` the backend
  can share. Old methods removed (unpublished).
- CPU implementation of all of it in `lipos-raster` (MPL) / `FramebufferCanvas`, pixel-exact tests.
- Common element properties in `.lps` and the builder: `background` (color or gradient), `border-radius`,
  `border-width`, `border-color`, `opacity`, `clip` — on every widget via a shared `Decoration` wrapper.
- `Card` becomes a thin preset over `Decoration`.
- `TextRun` is shaping-ready, so shaping, fallback and bidi can be added later without changing it: per glyph
  a glyph id, a font id (glyphs of one run may come from different fonts), a position and the source cluster;
  per run a bidi level. The first `TextShaper` maps characters one to one (today's behaviour); a `harfrust`/
  `rustybuzz` shaper and bidi are follow-ups.
- `Image` data can be created on any thread (`Send` bytes), and handed to the UI thread through `App::channel`
  (phase 07).

## Architecture
- `Decoration` node wraps any `Node`: paints background/border, pushes opacity/clip around the child.
- `Image` handle: `Arc<ImageData>` + `u64` id; `Image::from_bgra` now, decoders later (group 4).
- `TextShaper` lives in `lipos-text`; `Font` stays as the shaper's state.
- A design note in `docs/` describes how a `lipos-wgpu` backend maps each `Canvas` call (texture atlas for
  glyphs and images, instanced quads, stencil or SDF for rounded clips) — reviewed, not implemented.

## Related Code Files
- `libs/lipos/src/{canvas.rs,renderer.rs,render_ctx.rs,target.rs}`, `widgets/{card,image,label,*}.rs`
- `libs/lipos-raster/src/{canvas.rs,shadow.rs}`, `libs/lipos-text/src/*`
- `libs/lipos-winit` (renderer wiring), compiler `widget_table.rs` (common properties)
- Cellos follow-up (not in this repo): `lipos-cellos` surface target adapts when Cellos switches.

## Implementation Steps
1. Write the Canvas v2 contract and the GPU mapping note; owner review.
2. Raster primitives: rounded fill/stroke, gradient, opacity layer, rounded clip (MPL crate, tests).
3. `Image` handle and `TextShaper`/`TextRun`; migrate widgets.
4. `Decoration` + common properties in builder and `.lps`.
5. Pixel tests, docs, AI kit entries.

## Todo List
- [x] contract + GPU mapping note (`spec-delta-04.md`, `docs/canvas-gpu-mapping.md`; owner review at the pre-release review)
- [x] raster primitives (paint closures, wide rounded strokes, `RoundRect::inset`)
- [x] Image handle (`Bitmap`) + TextRun (`lipos_text::{fonts, run}`, `Fonts`, fallback list)
- [x] Decoration + properties (`Decoration`, `Card` on the same `Look`, `.lps` box properties, `brush`)
- [x] tests + docs (canvas, raster, decoration frame tests, `visuals.lps` + twin, diagnostics)

Notes (2026-12-11):
- Opacity and rounded clips on the CPU are snapshot-and-blend (exact for src-over), not offscreen layers.
- `scripts/check.sh` now runs the publish dry-run in a fresh target dir and clears the temporary
  registry copy: a reused one built against an earlier run's packages.


## Success Criteria
- Every widget frame test passes or its pixel change is reviewed and intended.
- New frame tests: radius + border + opacity + nested clip.
- The GPU mapping note covers every `Canvas` method with no CPU-only fallback.
- `scripts/check.sh` green; `lipos-winit` example unchanged visually except intended.

## Risk Assessment
- High: touches every widget's paint path and the public trait; largest pixel churn of the plan.
- Opacity layers cost memory on small targets: the CPU path must bound its offscreen buffer (clip-sized).
- Rollback: revert (unpublished).

## Security Considerations
Offscreen layer sizes are clamped to the clip and the target; no unbounded allocation from layout values.

## Next Steps
Phase 05 builds text styling on `TextRun`. GPU backend plan (`lipos-wgpu`) after 0.3.0.
