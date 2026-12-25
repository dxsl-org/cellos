---
phase: 4
title: "Text and bitmaps: glyph atlases, bitmap cache, CPU taps"
status: pending
priority: P2
effort: "4d"
dependencies: [2]
tier: thinking
checkpoint: false
---

# Phase 4: Text and bitmaps

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G3, G5 · [reports/red-team.md](./reports/red-team.md) #3–5, 25
- `libs/lipos-text/src/{run.rs:126,fonts.rs:260,289,color.rs}`; `libs/lipos/src/canvas/{bitmap.rs:15,67,79,109,mip.rs:75-90,resample.rs:26-59}`; `examples/screencast.rs`

## Overview
- `draw_text_run` through an R8 coverage atlas and a premultiplied RGBA colour-glyph atlas, both filled by the CPU rasterizers, using the same placement code as the CPU.
- `draw_bitmap` through a version-aware texture cache. Levels come from the CPU's `MipCache`, and the CPU's taps are ported to WGSL (no hardware filtering).

## Key Insights
- **Placement:** extract a placement iterator from `draw_run` and use it on both sides; the CPU calls it too:
  - the kind (mask or colour);
  - the integer rect from `round_pixel(x + g.x + xmin)` and the baseline;
  - the key `(font, glyph, px)`.
- **Hidden glyph pixels:** `Fonts::with` and `color_image` are `pub(crate)`. Add `Fonts::glyph_mask(font, glyph, px, f)` and `Fonts::color_glyph(font, glyph, px)`.
- **Text alpha** is `(a·cov + 127)/255`, then `blend_coverage`. A colour glyph uses only the text alpha (`color::blit`).
- **Bitmaps have a `version`** (`bitmap.rs:15,79`); `replace` can change the size under the same id (`:109`).
  - The screencast streams frames into one stable id, so a cache keyed by id only would freeze it.
- **`resample::sample` is not hardware bilinear:**
  - enlarging uses fixed-point 1/256 taps;
  - shrinking uses `ceil(src/dst)` equal-weight point taps;
  - colours are weighted by alpha (`resample.rs:26-59`).
  - So port it with `textureLoad` and integer maths. Pick the level through the CPU's `MipCache::level` (made public); level bitmaps have stable ids and versions.
- **`queue.write_texture` runs before the whole next submit**, so slots reused mid-frame would corrupt earlier draws.
  - On overflow: submit what has been recorded, then evict.
  - Alternatively, upload via staging + `copy_buffer_to_texture` in the encoder.

## Requirements
- **lipos-text (no_std kept):** a `placement` iterator and the two accessors. `draw_run` is rebuilt on the iterator; goldens unchanged; `color-glyphs` feature respected.
- **Atlases:**
  - Shelf packing, 1024² pages, ≤ 4 pages per kind.
  - Key `(FontId, glyph, px.to_bits())`.
  - LRU by frame stamp. Overflow follows the rule above and never fails a frame.
  - A glyph larger than a page is drawn as its own texture.
- **Bitmap cache:**
  - Key `id`, storing `version` and size. A changed version means re-upload (same size) or recreate.
  - Evicted after 120 unused frames or above a 64 MiB budget.
  - Bitmaps over `max_texture_dimension_2d` draw from a CPU halving level that fits, with a log entry.
- **Instance kinds:** `Glyph`, `ColorGlyph`, `Bitmap` (dest rect, source level, tap parameters).
- **Parity cases:**
  - Latin, Vietnamese, CJK fallback, COLR and CBDT emoji, at sizes 11, 14, 20 and 48, and at scales 1, 1.25 and 2;
  - bitmaps at 1:1 (exact), ×1.5, ×3, ×0.5, ×0.3, with fractional destinations and translucent edges;
  - a `Texture` updated between two frames (the screencast case);
  - more distinct glyphs in one frame than 4 pages hold.

## Architecture
- `libs/lipos-wgpu/src/{atlas.rs,glyphs.rs,bitmaps.rs}`. A `MipCache` is owned by `GpuRenderer`.
- The batch breaks on bind changes (atlas page, bitmap texture) and on overflow submits.

## Related Code Files
- Modify:
  - `libs/lipos-text/src/{run.rs,fonts.rs,lib.rs,run_tests.rs}`;
  - `libs/lipos/src/canvas/{mip.rs,resample.rs}` and `lib.rs` (`MipCache::level` + tap helpers public via `lipos::render`);
  - `libs/lipos-wgpu/src/{canvas.rs,batch.rs,instance.rs,shader.wgsl}`, `tests/parity.rs`;
  - `CHANGELOG.md`.
- Create: `libs/lipos-text/src/placement.rs`, `libs/lipos-wgpu/src/{atlas.rs,glyphs.rs,bitmaps.rs}`.

## Implementation Steps
1. Placement iterator; switch the CPU over; run goldens across lipos-text, lipos and lipos-designs.
2. Public accessors; no_std/riscv builds.
3. Atlas packer + LRU + overflow rule (unit tests).
4. Glyph + colour-glyph kinds; text parity.
5. `MipCache::level` public; WGSL taps; bitmap cache with versions; bitmap parity, including the update case.

## Todo List
- [ ] Placement iterator (goldens unchanged)
- [ ] Public glyph accessors
- [ ] Atlas packer + LRU + overflow submit
- [ ] Glyph + colour-glyph kinds
- [ ] Bitmap cache (versions, levels, CPU taps, oversize)

## Success Criteria
- Goldens are unchanged after the refactor.
- Text and bitmap parity pass the G4 metric on lavapipe, WARP and Metal; 1:1 bitmaps are exact.
- Both the screencast-style update case and the 4-page overflow case pass.
- check.sh (riscv included), clippy on three targets and deny are OK.

## Assumptions
- **Claim:** fixed-function src-over with straight colour × coverage alpha reproduces `blend_coverage` within ±1.
  - **Confidence:** medium.
  - **How to verify:** single-pixel unit comparison + parity.

## Risk Assessment
- **Risk:** the placement refactor changes CPU output.
  - **Mitigation:** goldens are the gate; no re-bless is allowed in this phase.
- **Risk:** CJK-heavy documents thrash the atlas.
  - **Mitigation:** 4 pages + LRU; the phase-6 bench.
- **Rollback:** revert the PR. The new public items are additive.

## Security Considerations
- Glyph and bitmap sizes come from untrusted fonts and images: clamp them and keep byte budgets; never panic on size.

## Next Steps
- Phase 5.

## Deviation Log

## Evidence
