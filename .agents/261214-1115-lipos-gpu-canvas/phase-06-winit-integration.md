---
phase: 6
title: "lipos-winit integration, runtime fallback, bench, CI"
status: pending
priority: P2
effort: "4d"
dependencies: [5]
tier: thinking
checkpoint: true
---

# Phase 6: lipos-winit integration

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G2, G6 · [reports/red-team.md](./reports/red-team.md) #11, 18, 19, 26
- `libs/lipos-winit/src/{backend.rs:76-90,embedded.rs:138,147,389,present_gpu.rs:127-131,200-201,present_gpu_device.rs}`; wgpu 31 `Device::destroy`, `set_device_lost_callback`, `on_uncaptured_error`, `CurrentSurfaceTexture::{Lost,Outdated}`

## Overview
- `Backend::Gpu` now draws through `GpuRenderer`. The presenter blits its frame texture, through the Srgb view on sRGB surfaces; the CPU buffer and row uploads go away.
- Creation-time fallback is as in phase 19. Runtime device loss, OOM or a validation error switch every window on the thread to the CPU.
- GPU benches and CI smokes are added.

## Key Insights
- **`App` owns `Box<dyn Renderer>`** (`embedded.rs:147`), so Embedded keeps an `Rc<RefCell<GpuRenderer>>` handle. It uses the handle to resize, read the frame view and `take_rendered()`, and wraps the same handle in a small `Renderer` adapter for App.
- **Fallback needs `App::set_renderer(Box<dyn Renderer>)`**, which marks full damage. Two paths use it:
  - the existing "window too large" path, which today swaps only the presenter (`backend.rs:76-90`);
  - runtime loss.
- **A lost surface is already rebuilt** (`present_gpu.rs:127-131`); that is not a reason to switch to the CPU.
- **Device sharing:** the device is shared through a thread-local `Weak`. On loss, clear `SHARED` so new windows do not pick up the dead device, and switch all windows.
- **The presenter stays in lipos-winit** (surface creation is `unsafe`; it calls `pre_present_notify` and `request_redraw`). It now samples a `TextureView` from `GpuRenderer`.

## Requirements
- **`backend::renderer_and_presenter`:**
  - `Gpu` gives `(GpuRenderer handle, FramePresenter)` and `Cpu` gives `(TargetRenderer, SoftPresenter)`.
  - The phase-19 row-upload path is deleted once the smokes pass (clean cutover).
- **`FramePresenter`:**
  - Draws only when `take_rendered()` is true or after a reconfigure, so an idle window presents 0 frames.
  - Picks the Srgb or Unorm view to match the surface format.
- **Runtime fallback:**
  - `Embedded::frame` checks `Gpu::failed` before rendering.
  - When it is set: build a CPU buffer at the current size, call `App::set_renderer`, switch the presenter to softbuffer, repaint fully before the next present, and log the reason once.
  - Every window on the thread does this.
- **Bench:** `frame_bench --backend gpu`, headless, using the phase-1 scenes, plus a windowed variant in lipos-winit `examples/bench_draw.rs` that reports fps and idle presents.
- **CI:**
  - Smoke, `two_windows`, the screencast and `gpu_lost --smoke` run with `LIPOS_BACKEND=gpu` on lavapipe, WARP and Metal.
  - `gpu_lost` calls `Device::destroy` after N frames. With two windows open, both must keep painting on the CPU.
  - The GPU bench numbers are logged.
- **Docs:** `canvas-gpu-mapping.md` (implemented + bench table), lipos-winit `lib.rs` backend docs, the lipos-wgpu README, `CHANGELOG.md`.

## Architecture
- `lipos-winit/src/backend.rs` (choice and fallback chain), `embedded.rs` (renderer handle, set_renderer swap) and `present_gpu.rs` (now `FramePresenter`). `present_gpu_pipeline.rs` is kept, sampling the given view; `present_gpu_texture.rs` is reduced to format picking.
- `libs/lipos/src/app*.rs`: `set_renderer`.

## Related Code Files
- Modify:
  - `libs/lipos/src/app_runner.rs` (or `app.rs`), with tests;
  - `libs/lipos-winit/src/{backend.rs,embedded.rs,window.rs,lib.rs,present_gpu.rs,present_gpu_pipeline.rs,present_gpu_texture.rs}`, `Cargo.toml`;
  - `examples/src/bin/frame_bench.rs`;
  - `.github/workflows/ci.yml`;
  - `docs/canvas-gpu-mapping.md`;
  - `CHANGELOG.md`.
- Create: `libs/lipos-winit/examples/{bench_draw.rs,gpu_lost.rs}`.

## Implementation Steps
1. `App::set_renderer`, with a test that the next tick repaints everything.
2. Renderer handle + `FramePresenter` + `renderer_and_presenter`; the too-large path swaps the renderer too.
3. Failure flag → all-windows CPU switch; `gpu_lost` example.
4. Benches (local llvmpipe forced; CI log).
5. CI smokes with `LIPOS_BACKEND=gpu`; delete the row-upload path; docs; changelog.
6. Cellos sync + gate.

## Todo List
- [ ] `App::set_renderer`
- [ ] Renderer handle + FramePresenter + backend wiring (incl. too-large swap)
- [ ] Runtime fallback (all windows) + gpu_lost smoke
- [ ] GPU benches (local + CI)
- [ ] CI smokes with LIPOS_BACKEND=gpu; row-upload path removed; docs; changelog
- [ ] Cellos sync + gate
- [ ] Hardware GPU measurement (DX12 / Metal / Vulkan) at 4K, recorded in the gate. Manual: the status stays in-progress until it is done.

## Success Criteria
- On the three CI OSes with `LIPOS_BACKEND=gpu`:
  - smoke, `two_windows`, the screencast (frames advance) and `gpu_lost` (both windows keep painting) pass;
  - idle presents 0 frames in 5 s.
- Phase-5 parity still passes.
- check.sh, clippy on three targets, deny and riscv OK; the Cellos gate is OK.
- The independent reviewer has run, with every finding fixed.

## Assumptions
- **Claim:** wgpu 31's lost callback and `on_uncaptured_error` fire on the thread that polls the device.
  - **Confidence:** medium.
  - **How to verify:** read wgpu 31 before step 3; the `gpu_lost` smoke.

## Risk Assessment
- **Risk:** a black frame during the fallback.
  - **Mitigation:** do a full CPU repaint before the next present; the screencast check.
- **Risk:** the renderer handle adapter adds borrow conflicts.
  - **Mitigation:** borrow only inside `render`/`frame`, never across calls.
- **Rollback:** revert the PR. The phase-19 presenter returns with the revert.

## Security Considerations
- No new input surface. The `unsafe` stays confined to lipos-winit surface creation.

## Next Steps
- After the hardware numbers: decide whether `Auto` should prefer the GPU (a separate small change).

## Deviation Log

## Evidence
