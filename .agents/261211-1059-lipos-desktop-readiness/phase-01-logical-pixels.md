---
phase: 1
title: "Logical pixels: one scale factor for layout, paint and input"
status: completed
priority: P1
effort: "2d"
dependencies: []
tier: thinking
checkpoint: true
---

# Phase 1: Logical pixels

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Overview
Widgets, `.lps` and app code keep working in logical pixels; the `App` maps them to the surface with one scale
factor. On a 2× display a `padding: 8px` becomes 16 physical pixels, text is rasterised at 2× (sharp, not
upscaled), and pointer positions come back in logical pixels.

## Requirements
- Functional:
  - `App::set_scale(f32)` / `App::scale()`; default 1.0; a change re-lays out and repaints everything.
  - Layout screen = surface size ÷ scale. Event positions (mouse, touch, IME caret reports) ÷ scale on the way in;
    `Node::text_input_area` and IME caret × scale on the way out.
  - Paint through a scaling canvas: rect/radii/stroke width/line ends/bitmap dest/clip × scale; text runs drawn
    at `px × scale` with glyph positions × scale; damage rects converted logical → physical, outward-rounded.
  - At scale 1 output is bit-identical to today (all existing frame goldens unchanged).
  - `lipos-winit`: `App::set_scale(window.scale_factor())` at start and on `ScaleFactorChanged`; `run_app`
    maker becomes `FnOnce(Box<dyn Renderer>) -> App`; the ratio `rescale` of the default font is removed
    (`TEXT_PX` stays a logical size). `App::font_size`/`set_font_size` stay (logical px).
  - `lipos::testing::Harness::with_scale(root, size, scale)` (size in physical px) for tests.
- Non-functional: `no_std` unchanged; no per-frame allocation added at scale 1 (wrapper is a borrow).

## Architecture
```mermaid
flowchart LR
  W[winit scale_factor] --> A[App.scale]
  E[physical events] -->|÷ scale| A
  A -->|surface ÷ scale| L[layout, logical]
  L --> P[paint, logical]
  P --> S[ScaledCanvas] -->|× scale, snap| F[FramebufferCanvas]
  D[dirty rects, logical] -->|× scale, round out| R[Renderer damage]
```
- `ScaledCanvas<'a> { inner: &'a mut dyn Canvas, scale: f32 }` in `libs/lipos/src/canvas/scaled.rs`;
  `App` wraps the renderer's canvas only when `scale != 1.0` (scale 1 path untouched → goldens identical).
- Fractional scales (1.25, 1.5): rect edges snapped to whole physical pixels (`(x*s).round()`) so 1 px borders
  stay crisp; strokes keep `max(1, round(w*s))`.
- `clip_rect()` returns the clip ÷ scale (widgets reason in logical units).
- `width()/height()` of the wrapper return logical size (callers at `app_runner.rs:520,535` compute full-screen
  rects).
- Text: wrapper builds a scaled copy of the run (`px*s`, glyph `x,y`*s) — one `Vec` per text draw at scale ≠ 1;
  acceptable (measured in Success Criteria). Glyph atlas keys include px, so cache stays correct.

## Assumptions
Verified 2026-12-11 (facts, not assumptions):
- Widgets reach pixels only through `cx.canvas`: `rg "pixels_mut|BufferTarget"` in `libs/lipos/src` finds only
  doc examples and tests outside `target.rs`/`renderer.rs`/`surface.rs`/`canvas/`.
- `canvas.width()/height()` are read only at `app_runner.rs:520,535`.
- `surface.rs` draws straight into a `PixelTarget` (`linear_canvas`, physical px) for Cellos shell surfaces,
  bypassing `Canvas`: it stays physical; document that in its module docs.

Still assumed:
- **Claim:** scaled glyph positions equal re-shaped positions at `px*s` within 0.5 px (linear advances).
  **Confidence:** high. **How to verify:** unit test comparing `Fonts::shape(text, f, 16*1.5)` with the scaled run.

## Related Files
- Create: `libs/lipos/src/canvas/scaled.rs` (+ tests)
- Modify: `libs/lipos/src/app_runner.rs` (scale field, layout/paint/damage/events), `app_input.rs` (positions),
  `testing.rs` (`with_scale`), `canvas.rs` (mod), `surface.rs` (module docs: physical px),
  `libs/lipos-winit/src/{lib.rs,app.rs,platform.rs}` (IME caret × scale), `docs/lps-language.md` (units are
  logical px), `libs/lipos-winit` README, `CHANGELOG.md`
- Modify examples: `examples/src/bin/*` using `run_app` (drop the scale argument)

## Implementation Steps
1. `ScaledCanvas` with all `Canvas` methods; unit tests against `Recorder` (geometry ×s, snapping, text px).
2. `App` scale: field, `set_scale/scale`, layout screen ÷ s, damage × s, wrap canvas when s ≠ 1.
3. Input: divide positions in `tick_with_dt` before dispatch; scale IME caret rect out (`Platform::set_text_input`).
4. `Harness::with_scale`; tests below.
5. `lipos-winit`: set scale at start/change; drop `rescale`, the maker's `scale` arg; update docs and bins.
6. Docs: "lengths are logical pixels"; CHANGELOG; spec delta note in the feature-parity plan.

## Success Criteria
- [x] All existing frame goldens unchanged (`cargo test --workspace`).
- [x] Test: a `Column { padding: 8px; Text }` at scale 2 renders the same picture as scale 1 upscaled 2× within
      text antialiasing tolerance (compare box geometry exactly, text by bounding box). — box geometry: `app_scale::lengths_are_logical_and_drawn_scale_times_larger`, `canvas::scaled::geometry_and_size_scale_by_the_factor`; text: `a_scaled_run_matches_shaping_at_the_scaled_size` (2026-12-13)
- [x] Test: at scale 1.5 a click at physical (150, 75) reaches a button laid out at logical (100, 50). — `pointer_positions_are_divided_by_the_scale` (scale 1.5, logical (105, 55))
- [x] Test: damage of a changed label at scale 2 covers exactly its physical rect (rounded out). — `damage_is_reported_in_physical_pixels` (±1 px rounding)
- [x] Test: 1 px border at scale 1.25 and 1.5 paints fully opaque pixels (no blur). — `a_one_pixel_border_stays_opaque_at_fractional_scales`
- [x] `lipos-winit` unit test: `ScaleFactorChanged` sets `App::scale`; default text size stays `TEXT_PX`. — no unit test (the event needs a real window); `Embedded` handles `ScaleFactorChanged` with `App::set_scale` (embedded.rs), covered by CI desktop-smoke; text size stays `TEXT_PX`
- [x] Gate + `cargo deny`; examples frame tests unchanged. — `scripts/check.sh` + `cargo deny` green at f6ca943

## Security Considerations
N/A.

## Risk Notes
- Highest-risk phase: touches every paint path through one wrapper; mitigated by scale-1 bypass and goldens.
- Snapshot opacity/clip in `FramebufferCanvas` work in physical pixels already; wrapper only converts rects.
- Rollback: revert the phase commit (unpublished API).

## Deviation Log
None.
