---
phase: 4
title: "Window backend: Backend trait in lipos-winit, wgpu surface, LIPOS_BACKEND, fallback, CI smoke, docs, measured speed-up"
status: planned
effort: 4.5d
checkpoint: true
---

# Phase 4: Window backend

## Context Links
- [plan.md](plan.md), [phase-02](phase-02-wgpu-core-shapes.md) (shared renderer state), [phase-03](phase-03-text-bitmaps-opacity.md)
- lipos-winit today: `libs/lipos-winit/src/{app.rs:35,49,85-122,147,180-184, present.rs:22-51, platform.rs:207-213,
  window.rs:23}`
- iced: `wgpu/src/window/compositor.rs` (surface config, frame latency 1, error handling),
  `renderer/src/fallback.rs` (`ICED_BACKEND`); Slint backend selection docs (`SLINT_BACKEND`)

## Overview
Add a presentation `Backend` trait to lipos-winit (softbuffer = default implementation) and implement it in
`lipos-wgpu` (optional feature `winit`), so a desktop app runs on the GPU with one builder call, chosen again at
run time by `LIPOS_BACKEND`, with softbuffer as the fallback. Measure against the phase 1 baseline and document.

## Key Insights
- The trait needs no Cargo feature in lipos-winit, so the Cellos copy (own Cargo.toml) stays warning-free under
  `-D warnings`. `Rc<Window>` (`app.rs:49,89`, `present.rs:22,29`, `platform.rs:207-213`) becomes `Arc<Window>`:
  wgpu's `Surface<'static>` needs a Send+Sync handle; nothing `!Send` blocks it.
- `Window` derives `Clone + Debug` (`window.rs:23`): the factory field is `Arc<dyn BackendFactory>` with a
  hand-written `Debug`. `frame()` returns `SoftBufferError` (`app.rs:147`): the trait gets its own error type.
- Resize: `Renderer` has no resize; today the presenter replaces the shared `BufferTarget` and the app is marked
  dirty (`present.rs:43-51`, `app.rs:180-184`). The GPU presenter resizes the shared `WgpuRenderer` state the same
  way. A window larger than `max_texture_dimension_2d` → CPU fallback.
- Presenting = one blit of the persistent canvas texture to the swapchain image (fullscreen triangle). The canvas
  keeps damage-only drawing; the blit is the only full-frame GPU work.
- Surface format: prefer `Bgra8Unorm`/`Rgba8Unorm`; if the surface offers only sRGB formats, use a non-sRGB view
  format when allowed, else convert in the blit shader. Never let the hardware gamma-convert (colours would
  shift vs the CPU).
- `desired_maximum_frame_latency: 1`, `PresentMode::Fifo` default (`LIPOS_PRESENT_MODE` override only if
  needed — YAGNI unless a test shows tearing/latency problems).
- `Surface` errors: `Outdated`/`Lost` → reconfigure and redraw all; `Timeout` → skip frame; `OutOfMemory` →
  fall back to softbuffer for the rest of the session with one log line.

## Requirements
- `lipos_winit::{Backend, BackendFactory, SoftbufferFactory}`, `Window::backend(..)`; `run`/`run_app` unchanged;
  softbuffer behaviour byte-for-byte unchanged.
- `lipos_wgpu::WgpuBackend` (feature `winit`), used as `Window::new(..).backend(lipos_wgpu::auto())`.
- `LIPOS_BACKEND`: `gpu`, `cpu`, or a comma list in order (`gpu,cpu` is the default for `auto()`); unknown names
  are skipped with a warning; no adapter → next entry. `cpu` alone never touches wgpu.
- Resize, scale-factor change, minimise (size 0: skip configure), theme change: same behaviour as softbuffer.
- Startup adapter request on the main thread (`pollster`, or wgpu's blocking helper if present); log the chosen
  adapter and backend once.
- Examples: `examples` crate gets a `gpu` feature; `cargo run -p examples --features gpu --bin <x>` uses
  `auto()`. CI Linux smoke runs one example headless-windowed under xvfb with `LIPOS_BACKEND=gpu`
  (lavapipe), Windows/macOS build only.
- Docs: `libs/lipos-wgpu/README.md`, update `docs/canvas-gpu-mapping.md` from "design review" to the implemented
  design (parity rules, clip/opacity scheme, limits), lipos-winit README (backends), changelog entry.
- Measurement: frame time CPU vs GPU for the phase 1 scenes and sizes, plus a damage-only frame (one button
  hover) — the common case, where the CPU may win.

## Architecture
```text
Window::backend(lipos_wgpu::auto())
  └─ BackendFactory::create(Arc<Window>)
       ├─ for name in LIPOS_BACKEND (default gpu,cpu):
       │    gpu: Instance → Surface(Arc<Window>) → Adapter(compatible_surface) → Device → WgpuRenderer + SurfacePresenter
       │    cpu: lipos_winit::SoftbufferFactory
       └─ present(damage): acquire frame → blit canvas → submit → present
```

## Related Code Files
- Create: `libs/lipos-winit/src/backend.rs`, `libs/lipos-wgpu/src/{window.rs,surface.rs,select.rs}`,
  `src/shaders/blit.wgsl`.
- Modify: `libs/lipos-winit/src/{app.rs,present.rs,platform.rs,window.rs,lib.rs}`, lipos-winit README.
- Modify: `libs/lipos-wgpu/Cargo.toml` (feature `winit` → `lipos-winit`, `winit`), `examples/Cargo.toml`
  (+ `gpu` feature) and a couple of example mains, `.github/workflows/ci.yml`, docs listed above,
  `scripts/check.sh` (feature loop for lipos-wgpu: none, `winit`).

## Implementation Steps
0. lipos-winit: `Arc<Window>`, `Backend` trait + error type, softbuffer moved behind it, `Window::backend`;
   existing smoke example and CI Windows/macOS builds unchanged.
1. `select.rs`: parse `LIPOS_BACKEND` (unit-tested: order, unknown names, empty, `cpu` only).
2. Surface presenter: configure, blit, error handling, resize/minimise.
3. `auto()` factory with fallback; log line.
4. Examples feature + CI smoke (xvfb + lavapipe).
5. Benchmark: extend `frame_bench` with the GPU renderer (headless, includes readback-free submit + `poll(Wait)`
   timing); record the table in Evidence; manual run on the dev box with a real window for both backends.
6. Docs + changelog.
7. Checkpoint: push, CI green; sync `lipos-winit` into Cellos with the full gate list (rsync excludes
   Cargo.toml; the trait adds no dependency). `lipos-wgpu` is not vendored into Cellos.

## Todo List
- [ ] lipos-winit Backend trait + Arc window
- [ ] LIPOS_BACKEND parser + tests
- [ ] surface presenter + error paths
- [ ] auto() fallback
- [ ] examples `gpu` feature + CI smoke
- [ ] measurements recorded
- [ ] docs + changelog
- [ ] Cellos sync

## Success Criteria
- An example runs on screen with `LIPOS_BACKEND=gpu` (Linux lavapipe in CI, dev box manually) and with
  `LIPOS_BACKEND=cpu`; forcing a missing adapter falls back to softbuffer with one warning.
- Resize stress (drag-resize 10 s) shows no stale or garbage pixels; viewed, not assumed.
- Measured table CPU vs GPU in Evidence; the owner decides whether `auto()` defaults to `gpu,cpu` or `cpu,gpu`.
- Gates as in plan.md; CI green on all three OSes.

## Risk Assessment
- Driver quirks (Wayland/X11 surface formats, Windows DX12 vs Vulkan): fallback to CPU keeps apps usable; log
  the adapter for bug reports.
- Binary size: wgpu adds several MB per backend [INFERENCE]; enable only needed backends via wgpu features
  (Vulkan, Metal, DX12, GL) and record sizes. buttre and Cellos are unaffected because they do not opt in.
- Rollback: apps stop calling `.backend(..)`; the crate can be removed without touching lipos or lipos-winit.

## Security Considerations
Environment variable only selects among compiled-in backends; no paths or code loaded from it. GPU driver
crashes are outside Lipos; the CPU fallback is always compiled.

## Next Steps
Owner review of the measurements; optional follow-ups (not planned): anti-aliasing as an opt-in shader mode,
transforms in `Canvas`, Cellos virtio-gpu 3D (virgl) — a kernel-side project of its own.
