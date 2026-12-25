---
phase: 2
title: "lipos-wgpu core: frame texture, rects, Wu lines, square clips, parity harness, Cellos wiring"
status: pending
priority: P2
effort: "5d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 2: lipos-wgpu core

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G1–G5 · [scout-report.md](./scout-report.md) · [reports/red-team.md](./reports/red-team.md) #6–10, 15–17, 20, 23
- Lipos: `libs/lipos/src/{renderer.rs:36,canvas.rs:167,canvas/framebuffer.rs:108,330,testing.rs:103,lib.rs:28}`, `libs/lipos-raster/src/smooth_line.rs`, `libs/lipos-winit/src/present_gpu_device.rs`
- Earlier plan phase 2: [../261211-2235-lipos-gpu-backend/phase-02-wgpu-core-shapes.md](../261211-2235-lipos-gpu-backend/phase-02-wgpu-core-shapes.md)

## Overview
- New crate `libs/lipos-wgpu` containing:
  - the moved device cache, with raised limits;
  - `GpuRenderer: Renderer` with a persistent frame texture;
  - headless BGRA readback;
  - the instanced ubershader with `fill_rect`, `draw_line` (a Wu port) and square clips;
  - the parity harness and metric.
- Cellos is wired for the new crate in this phase, because lipos-winit starts depending on it here.

## Key Insights
- **Shared rounding** moves into public `lipos::render` functions; the `canvas` module is private (`lib.rs:28`), so they are re-exported. The CPU must call them too (G3). They are:
  - `pixel_shape` (truncation + `Radii::pixels`);
  - clip ints by truncation (`framebuffer.rs:330`);
  - `stroke_px` (`(w+0.5) as u32`, min 1).
  - `pixel_shape` returns `lipos_raster::RoundRect`, so lipos-wgpu depends on lipos-raster.
- **`draw_line`** is Xiaolin Wu with f64 maths, where coordinates name pixels (`smooth_line.rs:14-50`), not a 1 px quad.
  - Port it to the fragment shader: a bounding quad ±1 on the minor axis, `near`/`256−near` weights, endpoints `round(u0)..=round(u1)`.
  - Origin and slope are passed relative to the line, so f32 stays precise.
- **Device:**
  - `present_gpu_device.rs:41` uses `downlevel_webgl2_defaults()` (0 storage buffers, 2048 px textures).
  - Request `downlevel_defaults().using_resolution(adapter.limits())` instead.
  - Only `Gpu`, `SHARED` and `check_software` move. `make_surface` (`unsafe`, `:76-79`) stays in lipos-winit.
- **Harness:** `Harness::with_renderer` (`testing.rs:103`) already takes any `Renderer` and reads unpadded BGRA, so the headless target strips the 256-byte row padding.

## Requirements
- **`GpuRenderer`:**
  - `headless(size)`, `new(gpu, size)`, `resize`.
  - `render(damage, draw)`: one encoder, one pass, `Load`, scissor = damage ∩ surface. Instances are collected in call order and submitted once.
  - `frame_view()` and `frame_view_srgb()` for presenters; `take_rendered() -> bool`; `read_bgra()`.
  - Frame texture per G2.
- **Instance:** `Instance { kind, rect, color, params }`, laid out within 16 vertex attributes and 15 inter-stage varyings (documented in `instance.rs`). The growable buffer is reused across frames.
- **Square clips:** a CPU stack of integer rects using the shared clip ints. A change ends the batch and sets the scissor. Depth > 32 drops the push together with its pop, as on the CPU.
- **Errors:**
  - `GpuRenderer` installs `on_uncaptured_error` and `set_device_lost_callback`, which set `Gpu::failed` (an `Arc<AtomicBool>`). No panics. `Renderer::render` returns `()`, so callers read the flag.
  - Inputs are validated on the CPU (NaN, huge rects skipped, as on the CPU).
- **Parity harness** (`lipos-wgpu/tests/parity.rs` + `tests/common/parity.rs`):
  - G4 metric. The edge mask comes from the CPU's coverage, and clusters are counted by flood fill.
  - Per-call cases require 100% of pixels within the metric.
  - A diff PNG is written on failure.
  - With no adapter: skip with the reason, or fail when `LIPOS_REQUIRE_GPU=1`.
  - Scales 1, 1.25 and 2 via `Harness::with_renderer(.., scale)`.
- **Crate metadata:** a version and full metadata, publishable (`check.sh` runs `cargo publish --dry-run --workspace`).
- **Cellos wiring:**
  - `gui/libs/lipos-wgpu` (own `[workspace]` manifest, hand-kept like lipos-winit), listed in the `gui/Cargo.toml` exclude list;
  - the dependency added to Cellos's hand-kept lipos-winit `Cargo.toml` (`winit-head` composition);
  - `LIBS` in `scripts/check-lipos-standalone.sh`;
  - the sync procedure gets the new crate.
  - Mark the old plan `261211-2235` superseded.

## Architecture
- **lipos-wgpu modules:**
  - `device.rs` (moved and extended: limits, failure flag);
  - `renderer.rs`;
  - `canvas.rs` (`GpuCanvas<'a>: Canvas`, recording);
  - `batch.rs`;
  - `instance.rs`;
  - `clip.rs`;
  - `headless.rs`;
  - `shader.wgsl`.
- **Calls not done yet** are recorded in a debug counter and draw nothing; the parity cases do not use them until their phase.
- **lipos-winit `gpu`** uses `lipos_wgpu::device` for its existing row-upload presenter; behaviour is unchanged until phase 6.

## Related Code Files
- Create: `libs/lipos-wgpu/{Cargo.toml,README.md,src/*.rs,src/shader.wgsl,tests/parity.rs,tests/common/parity.rs}`.
- Modify:
  - root `Cargo.toml`;
  - `libs/lipos/src/{canvas.rs,canvas/framebuffer.rs,lib.rs}` (shared rounding + re-exports);
  - `libs/lipos-winit/{Cargo.toml,src/present_gpu.rs,src/present_gpu_device.rs}` (keep `make_surface`; delete the moved parts);
  - `scripts/check.sh` (crate clippy/test, MSRV);
  - `.github/workflows/ci.yml`:
    - `mesa-vulkan-drivers` in the check job;
    - a separate parity step with `LIPOS_REQUIRE_GPU=1`;
    - cross `cargo check -p lipos-wgpu -p lipos-winit --features gpu` for Windows/macOS;
    - parity in the Windows (WARP) and macOS (Metal) smoke jobs.
  - `deny.toml` if needed; `CHANGELOG.md`.
- Cellos: `gui/libs/lipos-wgpu/Cargo.toml`, `gui/Cargo.toml` (exclude), `gui/libs/lipos-winit/Cargo.toml`, `scripts/check-lipos-standalone.sh`.

## Implementation Steps
1. Shared rounding functions; switch the CPU to them; goldens unchanged.
2. Crate skeleton; device move with raised limits and the failure flag; repoint lipos-winit.
3. Headless target + BGRA readback.
4. Instances, ubershader rect + Wu line, square-clip scissor, `Renderer` impl.
5. Parity harness + metric; cases:
   - rect grids (opaque and translucent);
   - lines at all octants, with fractional and clipped endpoints;
   - nested square clips, including depth > 32;
   - two damage renders where the pixels outside the second damage stay intact;
   - resize.
   - Run each at scales 1, 1.25 and 2.
6. Cellos wiring; run the Cellos gate.

## Todo List
- [ ] Shared rounding in `lipos::render`, CPU uses it
- [ ] Crate + device move (limits, failure flag)
- [ ] Headless target + BGRA readback
- [ ] Rect + Wu line + scissor clips
- [ ] Parity harness + metric (+ HiDPI scales)
- [ ] CI: lavapipe parity step, WARP/Metal parity, cross checks
- [ ] Cellos wiring + gate

## Success Criteria
- Parity cases pass on lavapipe locally and on lavapipe, WARP and Metal in CI, with `LIPOS_REQUIRE_GPU=1`.
- Existing goldens are unchanged.
- `scripts/check.sh`, clippy on three targets, `cargo deny` and riscv are OK.
- The Cellos gate passes (`GATE rc=0`) with the new crate synced.

## Assumptions
- **Claim:** lavapipe output is deterministic run to run.
  - **Confidence:** medium.
  - **How to verify:** run parity 10 times; the mismatch counts must be identical.
- **Claim:** WARP and Metal agree with lavapipe within the metric for rects and Wu lines.
  - **Confidence:** medium.
  - **How to verify:** CI.

## Risk Assessment
- **Risk:** the Wu port differs in f32.
  - **Mitigation:** use coordinates relative to the line; parity across all octants.
- **Risk:** Cellos composition breaks.
  - **Mitigation:** wired in this phase, and the gate runs before pushing.
- **Rollback:** revert the PR and the Cellos sync commit. lipos-winit's previous device module returns with the revert.

## Security Considerations
- No `unsafe` in lipos-wgpu.
- Instance counts and sizes are clamped; NaN and huge geometry are skipped on the CPU.

## Next Steps
- Phases 3 and 4.

## Deviation Log

## Evidence
