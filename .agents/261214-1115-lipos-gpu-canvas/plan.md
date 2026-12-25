---
title: "Lipos GPU canvas (wgpu Canvas + Renderer)"
description: "Draw Lipos frames on the GPU, call by call, per docs/canvas-gpu-mapping.md; CPU canvas stays default, the reference and the no_std path"
status: completed
priority: P2
effort: ~21 dev-days
branch: per phase, feat/<slug> in dxsl-org/lipos
tags: [lipos, gpu, wgpu, rendering]
blockedBy: []
blocks: []
supersedes: 261211-2235-lipos-gpu-backend (paused; its phase 1 harness + baseline is reused)
created: 2026-12-14
---

# Lipos GPU canvas

**Sources:**
- Orientation and contracts: [scout-report](./scout-report.md).
- Design: Lipos `docs/canvas-gpu-mapping.md`.
- Earlier work: [261211-2235-lipos-gpu-backend](../261211-2235-lipos-gpu-backend/plan.md). Its phase 1 is done (`Harness::with_renderer`, `frame_bench`, CPU baseline); its decisions are folded in here.

Each phase = one Lipos PR + Cellos sync (same loop as the Haily plan). Red team: [reports/red-team.md](./reports/red-team.md): 1 blocker, 10 major and 15 minor findings, all applied.

## Decisions
- **G1 Crate.**
  - New `libs/lipos-wgpu` (std, `forbid(unsafe_code)`, publishable) owns the device cache, `GpuRenderer`, shaders and the headless target.
  - From lipos-winit only `Gpu`/`SHARED`/`check_software` move there.
  - Surface creation (`unsafe`), the presenter and winit calls stay in lipos-winit.
- **G2 Frame model.**
  - A persistent frame texture `Bgra8Unorm` with `view_formats: [Bgra8UnormSrgb]` and usages `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC | COPY_DST`.
  - Drawing goes through the Unorm view. The presenter samples the Srgb view on sRGB surfaces, so no colour is encoded twice.
  - Each `render(damage)` uses `LoadOp::Load` + a damage scissor, because App repaints only damage rects (`app_runner.rs:702`).
  - `GpuRenderer` reports "rendered since last present", so an idle window presents nothing.
- **G3 Parity by construction.**
  - Every CPU rounding step is moved into public `lipos::render` functions used by both backends:
    - rect truncation, radii, stroke width, shadow blur/offset/`MAX_SPREAD`, clip ints;
    - gradient direction/length/centre (`libm`);
    - glyph placement, `MipCache::level`;
    - the `layer_buffer` layout.
  - The GPU evaluates coverage and taps; the CPU computes geometry.
  - Uniform-scale layers reuse `ScaledCanvas::with_offset`, as the CPU does.
- **G4 Verification.**
  - The CPU frame is the oracle. Every GPU phase compares headless GPU frames to CPU frames via `Harness::with_renderer`.
  - **Metric:**
    - opaque non-edge pixels: exact;
    - translucent, gradient, text and opacity pixels: ≤ 1 per channel;
    - pixels the CPU anti-aliases, marked by an edge mask: ≤ 2;
    - any cluster of more than 16 mismatched pixels fails.
  - The metric is tightened only, never loosened without a Deviation Log entry.
  - CI runs parity on lavapipe, WARP and Metal with `LIPOS_REQUIRE_GPU=1`, at scales 1, 1.25 and 2.
- **G5 Pipelines and state.**
  - **One instanced ubershader** (instance `kind`) keeps call order. The layout is limited to ≤ 16 attributes and ≤ 15 varyings.
  - **Device limits:** `downlevel_defaults().using_resolution(adapter.limits())`.
  - **Clip and opacity copy the CPU's snapshot semantics:**
    - push copies the corner boxes or the clip rect into a pooled scratch texture;
    - pop draws them back with `1 − coverage` / `1 − alpha`;
    - pushes beyond depth 32 are dropped with their pops, as on the CPU;
    - no stencil, no offscreen opacity targets.
  - **The stream breaks on:** texture bind changes, pushes (copies), `scroll_rect` (copies), atlas overflow (submit) and offscreen layers.
  - **Uploads that must be ordered within a frame** go through staging buffers and `copy_buffer_to_texture`.
- **G6 Opt-in.**
  - `Backend::Gpu` selects it; `Auto` stays CPU, and software adapters are refused unless forced (as in phase 19).
  - **Device loss, OOM or a validation error:** a flag set from the wgpu callbacks clears the shared device and switches every window on the thread to the CPU via `App::set_renderer`.
  - **A lost surface** is rebuilt (existing behaviour).
- **G7 Gate first.**
  - Phase 1 measures whether CPU *drawing* misses 60 fps on text-heavy 4K.
  - Earlier baseline: ≤ 1.8 ms per full 4K frame on dashboard/settings/table scenes. A text-heavy chat was not measured.
  - On no-go: stop and ask the user.

## Phases

| # | Phase | Deps | Effort | Status | CP |
|---|---|---|---|---|---|
| 1 | [Draw-cost bench + go/no-go gate](./phase-01-draw-cost-gate.md) | – | 1d | merged (PR #25) | ✓ |
| 2 | [lipos-wgpu core: frame texture, rects, Wu lines, square clips, parity harness, Cellos wiring](./phase-02-wgpu-core-parity-harness.md) | 1 | 5d | completed | |
| 3 | [Shapes and paints: rrects, gradients, thick lines, shadows, rounded clips, opacity](./phase-03-shapes-paints-clips.md) | 2 | 4d | completed | |
| 4 | [Text and bitmaps: glyph atlases, bitmap cache, CPU taps](./phase-04-text-bitmaps.md) | 2 | 4d | completed | |
| 5 | [Layers and scroll: transformed layers, scroll_rect, full gallery parity](./phase-05-layers-scroll.md) | 3, 4 | 3d | completed | ✓ |
| 6 | [lipos-winit integration, runtime fallback, bench, CI](./phase-06-winit-integration.md) | 5 | 4d | completed | ✓ |
| 7 | Tầng 2A: 2D vector paths (`fill_path`, `stroke_path`, Y-banded analytic coverage) | 6 | – | completed | ✓ |
| 8 | Tầng 2B: 2D meshes (`draw_mesh`) and batch transformed sprites (`draw_sprites`) | 6 | – | completed | ✓ |
| 9 | Tầng 2C: Zero-copy `GpuViewport` / external `wgpu::Texture`, 4K/8K suite & `gpu_showcase` | 7, 8 | – | completed | ✓ |

**Parallelism:** phases 3 and 4 can run in parallel after phase 2 has fixed the instance layout. The shared files are `instance.rs` and `shader.wgsl`, so phase 4 rebases on phase 3.

## Acceptance (whole plan)
- Every design × {dark, light, paper} × scale {1, 1.25, 2} passes the G4 metric against its CPU frame on lavapipe, WARP and Metal.
- `frame_bench --backend gpu` on a hardware adapter at 3840×2160 holds ≥ 60 fps for full and scroll repaints of the text-heavy chat.
- An idle window does no GPU work.
- `Backend::Gpu` survives device loss by switching every window to the CPU, without a black frame.
- The CPU path, no_std/riscv, MSRV 1.89 and existing goldens are unchanged. The Cellos gate passes at every phase.

## Out of scope
- A GL/GLES backend.
- SDF/MSDF glyph atlases.
- GPU in Cellos/riscv.
- `Auto` preferring the GPU: a follow-up after hardware numbers.
