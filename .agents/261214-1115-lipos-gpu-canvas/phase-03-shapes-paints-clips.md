---
phase: 3
title: "Shapes and paints: rrects, gradients, thick lines, shadows, rounded clips, opacity"
status: pending
priority: P2
effort: "4d"
dependencies: [2]
tier: thinking
checkpoint: false
---

# Phase 3: Shapes, paints, rounded clips, opacity

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G3, G5 · [reports/red-team.md](./reports/red-team.md) #1, 8, 14
- CPU: `libs/lipos/src/canvas/{framebuffer.rs:233,300-307,330,paint.rs,layers.rs:52,78,shadow.rs}`, `libs/lipos-raster/src/{lib.rs,shadow.rs}`

## Overview
Implement on the GPU:
- `fill_round_rect` and `stroke_round_rect` with `Paint` (solid, linear, radial);
- `stroke_line`;
- `draw_shadow`;
- rounded `push_clip`/`pop_clip`;
- `push_opacity`/`pop_opacity`.

Clips and opacity copy the CPU's snapshot semantics exactly.

## Key Insights
- **CPU rounded clip:**
  - On push it saves the corner-box pixels (`framebuffer.rs:330`, `layers.rs` `corner_boxes`).
  - On pop it restores them outside the shape by partial coverage: `n = s + (n−s)·cov` (`layers.rs:52`).
  - A stencil is binary and cannot match that, so the stencil approach is dropped (red-team blocker).
- **CPU opacity:** `blend_back` gives `now·a + saved·(1−a)` (`layers.rs:78`) over the clip rect.
- **GPU equivalent of both:**
  - Push ends the pass and `copy_texture_to_texture`s the region into a pooled scratch texture.
  - Pop draws the saved pixels back with alpha = `1 − coverage` (clip) or `1 − a` (opacity), using normal src-over.
  - This needs no offscreen targets and no premultiplied compositing.
- **Geometry stays on the CPU** via shared functions (G3). The shader receives:
  - integer rects and radii;
  - stroke px;
  - shadow blur/offset (rounded, blur capped at `MAX_SPREAD` 96);
  - gradient direction/length/centre, computed with `libm` on the **unsnapped** float rect (`paint.rs` `shader(rect)`).
- **Coverage formulas** must be read from `lipos-raster` (rounded corners, stroke bands, shadow fade `(1 − d/blur)²`) and ported literally.

## Requirements
- **Instance kinds** `RRect` (fill/stroke) and `Shadow`.
  - Paint stops (≤ 8) are inline; more go in a small stop texture (no storage buffers needed, G5).
  - An unknown non_exhaustive `Paint` falls back to its first stop, with a Deviation Log entry.
- **`stroke_line`:** port the CPU algorithm: a quad `width + 1` wide, coverage `clamp(width/2 + 0.5 − d)`, round ends.
- **Clip/opacity stack:**
  - One ordered stack (clips and opacity interleave), depth ≤ 32 with drops as on the CPU.
  - Scratch textures come from a pool keyed by size class and are reused across frames.
- **Make public, for tests:** `LinearGradient`/`RadialGradient` `t` functions, to unit-test `t` against the CPU.
- **Parity cases:**
  - every shape × paint × radius set {0, small, ≥ half, uneven} × stroke widths {1, 1.5, 3};
  - thick lines at all angles;
  - shadows (blur 0/small/large, offsets, `MAX_SPREAD`);
  - rounded clips 3 deep over contrasting content;
  - opacity inside a rounded clip and the reverse;
  - nesting beyond 32.

## Architecture
- `libs/lipos-wgpu/src/{paint.rs,stack.rs}`. WGSL sections: `rrect`, `gradient`, `segment`, `shadow`, `restore` (draws saved pixels back with a coverage or alpha mask).
- Pushes split the pass (copy); pops are plain draws (G5).

## Related Code Files
- Modify: `libs/lipos-wgpu/src/{canvas.rs,batch.rs,instance.rs,clip.rs,shader.wgsl}`, `tests/parity.rs`; `libs/lipos/src/canvas/{paint.rs,framebuffer.rs,shadow.rs}` and `lib.rs` (shared functions + re-exports).
- Create: `libs/lipos-wgpu/src/{paint.rs,stack.rs}`.

## Implementation Steps
1. Shared CPU functions (stroke px, shadow params, gradient params, `t`); goldens unchanged.
2. `RRect` fill/stroke, with paints; parity.
3. `stroke_line`; parity.
4. `Shadow`; parity.
5. Snapshot stack for clips and opacity; parity, including nesting and overflow.

## Todo List
- [ ] Shared CPU functions (stroke, shadow, gradient params, `t`)
- [ ] RRect fill/stroke + paints
- [ ] stroke_line
- [ ] Shadow
- [ ] Snapshot clip/opacity stack

## Success Criteria
- All shape, paint, clip and opacity parity cases pass the G4 metric on lavapipe, WARP and Metal (CI), at three scales.
- Gradient `t` unit tests match the CPU to 1e-5.
- Goldens are unchanged.
- check.sh, clippy on three targets, deny and riscv are OK.

## Assumptions
- **Claim:** copying corner boxes per rounded push costs little enough.
  - **Confidence:** medium. Cards push rounded clips often.
  - **How to verify:** count copies per frame in the gallery; phase 6 benches them.

## Risk Assessment
- **Risk:** many pushes per frame split the pass too often.
  - **Mitigation:** merge adjacent copies into one encoder segment; measure in phase 6.
- **Rollback:** revert the PR. Phase-2 calls keep working.

## Security Considerations
- Blur, stop counts and the pool size are bounded.

## Next Steps
- Phase 5 builds layers on this stack.

## Deviation Log

## Evidence
