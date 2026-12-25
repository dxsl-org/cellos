---
title: "Lipos CPU rendering quality: anti-aliased shapes, filtered bitmaps, drop shadows"
status: done
priority: P2
effort: 4d
branch: main (dxsl-org/lipos); Cellos re-syncs after phase 3
created: 2026-12-12
---

# Smooth CPU rendering

Replaces the paused GPU plan (`../261211-2235-lipos-gpu-backend/`): phase 1 measured CPU paint at ≤ 1.8 ms for
a full 4K frame, and the visible gap to iced/Slint is edge quality, not speed. Owner asked for items 1–3.

## Phases
| Phase | Name | Status |
|---|---|---|
| 1 | Anti-aliased rounded fills/strokes, rounded clips, lines (`FramebufferCanvas`) | done (`a41697f`) |
| 2 | Filtered bitmap scaling (bilinear up, up to 4 averaged taps down, premultiplied) | done (`a41697f`) |
| 3 | Drop shadows: `Canvas::draw_shadow`, `Decoration` + `.lipos` `drop_shadow_*` | done (`a41697f`) |

## Decisions
- `lipos-raster` keeps its crisp primitives (Cellos compositor chrome relies on that contract); the smooth ones
  are new functions in a new module. Only `FramebufferCanvas` (the widget path) switches to them.
- Coverage is integer and `no_std`: signed distance to the corner circle in 1/256 px via `u64` isqrt, coverage
  `clamp(0.5 − d)`. Straight edges stay on whole pixels (crisp, as layout snaps them). Lines: Xiaolin Wu with the
  float endpoints `Canvas::draw_line` already receives.
- Rounded clips restore by coverage: `out = saved + (now − saved)·cov`.
- Shadows reuse `lipos_raster::Shadow` (`spread` = blur, max 32, offsets clamped to ±32). Painting outside a
  node's bounds needs `paint_children` to cull with a margin of the maximum shadow reach, and `Decoration` marks
  its bounds inflated by its shadow when shadow properties change.
- Names follow Slint: `drop_shadow_blur`, `drop_shadow_color`, `drop_shadow_offset_x`, `drop_shadow_offset_y`.

## Gates
`scripts/check.sh`, `cargo deny --all-features check`; frame goldens re-recorded only after viewing frames;
CI green; Cellos sync with the full gate list after phase 3. No publish.

## Evidence
- Lipos `a41697f`: `scripts/check.sh` OK (stable + 1.88), `cargo deny --all-features check` OK, CI green.
- Frames viewed before `UPDATE_FRAMES=1` (boxes, drawing, settings, media, dashboard): smooth corners and
  chart line, shadow under "rounded with a border".
- Culling deviation: a fixed 64 px margin broke the damage-only paint tests, so the margin is the largest
  `Node::paint_overflow` in the tree (0 without shadows), computed after each layout. Test
  `repainting_a_neighbour_keeps_the_shadow_that_falls_on_it` fails when the margin is removed (checked).
- frame_bench after: full 4K frame 1.8–2.8 ms (was 1.5–1.7 ms).
- Cellos gui `d97bee2`, core `c897ddc888`: fmt, riscv clippy, host tests, tools tests, tier1, metadata,
  deny all OK locally.
