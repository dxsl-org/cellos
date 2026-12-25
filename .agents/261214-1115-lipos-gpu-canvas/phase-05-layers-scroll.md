---
phase: 5
title: "Layers and scroll: transformed layers, scroll_rect, full gallery parity"
status: pending
priority: P2
effort: "3d"
dependencies: [3, 4]
tier: thinking
checkpoint: true
---

# Phase 5: Layers and scroll

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G3, G4 · [reports/red-team.md](./reports/red-team.md) #2, 9, 13, 21, 24
- CPU: `libs/lipos/src/canvas/{framebuffer.rs:117-157,165,400-450,scaled.rs,layer_buffer.rs}`, `libs/lipos/src/app_scoped.rs:135`; `libs/lipos-designs/tests/common/gallery.rs:83`

## Overview
This phase completes the `Canvas` contract:
- `paint_layer`, where a move or uniform scale goes through `ScaledCanvas::with_offset`, as on the CPU, and a rotation or skew goes through one offscreen pass;
- `scroll_rect` through texture copies;
- full-gallery parity on every design, palette and scale.

## Key Insights
- **Uniform scale:** the CPU wraps itself in `ScaledCanvas::with_offset` (`framebuffer.rs:416-428`).
  - That rounds scaled edges, re-shapes text at the scaled size and rounds strokes.
  - Wrapping the GPU canvas the same way gives parity for free. A transform uniform would stretch already-snapped geometry.
- **Rotation or skew:**
  - Copy the `layer_buffer` layout: scale clamped to [1/16, 8], a 4096² cap, and the visible bounds rounded out (`framebuffer.rs:117-157`).
  - Draw the content through `ScaledCanvas::with_offset` (`:165`) without mip levels.
  - The GPU target has alpha, so one pass is enough (the CPU draws twice, on black and on white). Composite with the CPU's sampling positions.
- **`scroll_rect`:**
  - wgpu rejects any copy within the same subresource (`wgpu-core transfer.rs:653-692`), so copy to scratch and back.
  - The copy breaks the pass and is encoded in call order.
  - Return `true` only under the CPU's conditions (`framebuffer.rs:437-450`: x,y ≥ 0, rect inside the surface, whole pixels, shift < h).
- **Gallery parity location:** the test lives in `lipos-wgpu/tests/`, with lipos-designs as a dev-dependency and its gallery module included via `#[path]`.
  - Then lipos-designs (a member of Cellos's no_std workspace) never depends on wgpu.

## Requirements
- `paint_layer` for both cases as above; `opacity < 1` uses the phase-3 opacity stack, as on the CPU.
- `scroll_rect` as above.
- **`gpu_parity` test:**
  - every design × {dark, light, paper} × scale {1, 1.25, 2}, via `Harness::with_renderer`;
  - `gallery::frames` switches to `with_renderer`, and the CPU test keeps its hashes unchanged.
- **Parity cases:**
  - rotated, skewed and scaled layers with text and clips inside;
  - opacity layers;
  - scroll up and down plus a strip repaint, compared to a CPU full repaint;
  - the `scroll_rect` refusal conditions.

## Architecture
- `libs/lipos-wgpu/src/{layers.rs,scroll.rs}`. Layer targets come from the phase-3 pool (byte budget).

## Related Code Files
- Modify:
  - `libs/lipos-wgpu/src/{canvas.rs,renderer.rs,batch.rs,shader.wgsl}`, `tests/parity.rs`;
  - `libs/lipos-designs/tests/common/gallery.rs` (use `with_renderer`);
  - `libs/lipos/src/canvas/layer_buffer.rs` (layout public via `lipos::render`);
  - `docs/canvas-gpu-mapping.md` (implemented; differences found; stencil/offscreen-opacity rows replaced by snapshot semantics);
  - `CHANGELOG.md`.
- Create: `libs/lipos-wgpu/src/{layers.rs,scroll.rs}`, `libs/lipos-wgpu/tests/gpu_parity.rs`.

## Implementation Steps
1. Uniform `paint_layer` via `ScaledCanvas::with_offset`; parity.
2. Offscreen rotated/skewed layers with the shared layout; parity.
3. `scroll_rect`; parity.
4. Gallery `with_renderer`; `gpu_parity`; fix mismatches at their root.
5. Mapping doc.

## Todo List
- [ ] Uniform layers via ScaledCanvas
- [ ] Rotated/skewed layers
- [ ] scroll_rect
- [ ] Gallery parity (all designs × palettes × scales)
- [ ] Mapping doc updated

## Success Criteria
- The debug "not done yet" counter from phase 2 is removed: every call is implemented.
- **Checkpoint evidence:**
  - `gpu_parity` passes on lavapipe, WARP and Metal in CI (`LIPOS_REQUIRE_GPU=1`) and locally;
  - diff PNGs reviewed for the worst three frames;
  - check.sh, clippy on three targets, deny and riscv OK; Cellos gate OK;
  - the independent reviewer has run, with every finding fixed.

## Assumptions
- **Claim:** single-pass rotated layers match the CPU's two-pass coverage recovery within the metric.
  - **Confidence:** medium.
  - **How to verify:** parity with translucent content inside rotated layers.

## Risk Assessment
- **Risk:** scroll via a scratch copy costs more than a repaint on some GPUs.
  - **Mitigation:** measure in phase 6; return `false` when slower (allowed by the contract).
- **Rollback:** revert the PR. Layers then draw untransformed, as the contract allows.

## Security Considerations
- Layer sizes are bounded by the shared layout cap and the pool byte budget.

## Next Steps
- Phase 6.

## Deviation Log

## Evidence
