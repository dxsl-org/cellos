---
phase: 3
title: "Text, bitmaps, opacity; every example scene GPU ≈ CPU"
status: planned
effort: 5d
checkpoint: true
---

# Phase 3: Text, bitmaps, opacity

## Context Links
- [plan.md](plan.md), [phase-02](phase-02-wgpu-core-shapes.md)
- CPU reference: `libs/lipos-text/src/{font_atlas.rs:141,256,264-286, run.rs:161-177, fonts.rs:187}`,
  `libs/lipos/src/canvas/{bitmap.rs, framebuffer.rs:166-194,246-264, layers.rs:73-83}`
- iced: `wgpu/src/text.rs` (atlas overflow), `wgpu/src/image/atlas.rs`

## Overview
Finish the `Canvas` surface on wgpu (glyph atlas, bitmap textures, group opacity), then run every example
through the phase 1 harness and its interaction scripts on both backends.

## Key Insights (verified by red team against code)
- `GlyphAtlas::rasterize_glyph` is already public (`font_atlas.rs:141`), but per-font access is not: `Fonts::with`
  (`fonts.rs:187`) and `round_pixel` (`font_atlas.rs:256`) are private. Add a public
  `Fonts::glyph(font, id, px, f)` and **one shared glyph-placement function** that the CPU `draw_run` also uses,
  so placement and coverage alpha (`run.rs:177`, integer) are identical by construction.
- `blend_coverage`: alpha 255 is an exact copy; opaque destination is off by ≤ 1 on GPU; the transparent-
  destination branch (`:279-286`) cannot happen in an App (bg filled at alpha 255, `app_runner.rs:569`) —
  document it, test the App path only.
- Opacity = snapshot of the current clip box, draw the group, blend the snapshot back with a constant blend factor
  (same lerp as `layers.rs:73-83`); interleaves with clips through the phase 2 command list.
- Bitmaps: the CPU maps destination pixel to source by integer left edge `(x−x0)·bw/w` (`framebuffer.rs:193-194`).
  The shader uses `textureLoad` with that same integer mapping, not a sampler.
- Atlas policy mirrors the CPU cache: shelf allocator on one R8 texture (2048²), clear and refill mid-frame on
  overflow (flush pending draws first).

## Requirements
- `draw_text_run`, `draw_bitmap` (texture per `Bitmap::id()`, upload on first use, evict after 120 unused
  frames, reject sizes above `max_texture_dimension_2d` without panicking), `push_opacity`/`pop_opacity`
  (`alpha ≥ 1` pushes nothing).
- Additive `lipos-text` API: `Fonts::glyph`, shared placement function; CPU goldens unchanged.
- Sweep: every example scene, scale 1 and 2, first frame plus scripts (focus ring, scrim, hover damage,
  `Decoration` opacity).

## Architecture
```text
draw_text_run ─► shared placement ─► atlas.get_or_insert((FontId, glyph, px)) ─► Instance{Glyph, uv, pos, color}
draw_bitmap   ─► textures.get_or_upload(id) ─► Instance{Bitmap, tex, dest} (textureLoad, integer mapping)
push_opacity  ─► Cmd::SnapshotOpacity(clip box) … pop ─► Cmd::BlendBack(box, α)
```

## Related Code Files
- Create: `libs/lipos-wgpu/src/{glyph_atlas.rs,shelf.rs,bitmaps.rs,opacity.rs}`, `src/shaders/{glyph.wgsl,
  bitmap.wgsl}`, `tests/parity/examples.rs`.
- Modify: `libs/lipos-wgpu/src/{canvas.rs,commands.rs}`, `libs/lipos-text/src/{fonts.rs,run.rs,font_atlas.rs}`.

## Implementation Steps
1. lipos-text: `Fonts::glyph` + shared placement; CPU unchanged (goldens).
2. Shelf allocator + atlas with clear-on-full; unit tests (packing, overflow).
3. Glyph pipeline; scenes: 8/13/24/96/128 px, Vietnamese stacked diacritics, CJK, translucent colour, text in
   rounded clips, an atlas-overflow page.
4. Bitmaps; scenes: decoded PNG/JPEG, SVG, QR, scaled up/down and at scale 2.
5. Opacity; nested in rounded clips, α 0/0.5/1, interleaved clip/opacity pushes.
6. Example sweep; per-scene diff table in Evidence.

## Todo List
- [ ] lipos-text glyph API + shared placement
- [ ] shelf allocator + atlas
- [ ] glyph pipeline + scenes
- [ ] bitmaps + scenes
- [ ] opacity + scenes
- [ ] example sweep

## Success Criteria
- Opaque bitmaps exact; text, translucent bitmaps (SVG edges), scrim and opacity ≤ 1 per channel; differing
  pixels reported per scene.
- All example scenes and scripts within tolerance at scale 1 and 2, lavapipe (CI) and dev box.
- Gates as in plan.md; checkpoint: CI green, Cellos sync of `lipos`/`lipos-text` with the full Cellos gate list.

## Risk Assessment
- Blend rounding > 1: blend in the shader against a destination copy, only if the owner wants exact text.
- Atlas thrash on huge text: covered by the overflow scene; measured in phase 4.
- Rollback: additive commits; revert per commit.

## Security Considerations
Texture sizes bounded by device limits (no panic); glyph size already capped at 128 px by lipos-text; image decode
limits unchanged.

## Next Steps
Phase 4 puts the renderer in a window.
