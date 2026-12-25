---
phase: 19
title: "GPU present"
status: in-progress
priority: P2
effort: "3d"
dependencies: [12]
tier: thinking
checkpoint: false
---

# Phase 19: GPU present

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) D9 · Gap: [scout-report.md](./scout-report.md) P1-12 · Evidence: [HostScout](./research/HostScout.md) §P1-12 · Brief: [phase-outline](./research/phase-outline.md) §19
- `docs/canvas-gpu-mapping.md` (Lipos)

## Overview
`lipos-winit` feature `gpu`: wgpu presenter uploading damaged rows of the CPU BGRA buffer to a texture and drawing one quad. Measures 4K scroll and records the decision gate for a full wgpu `Canvas`.

## Key Insights
- softbuffer path converts every pixel BGRA→0RGB (`libs/lipos-winit/src/present.rs:98` `copy_rect`, `:117` `u32::from_le_bytes([b,g,r,0])`); `copy_out` (`:69`) copies whole frame when buffer age ≠ 1.
- `Embedded::new` hard-codes `BufferTarget` + softbuffer `Presenter` (`embedded.rs:85-96`) ⇒ backend choice plumbs through `Embedded`/`Window`.
- `Renderer` trait (`libs/lipos/src/renderer.rs:36-43`) unchanged — CPU canvas still draws.
- No wgpu in repo (HostScout); MSRV 1.89 (`lipos-winit/Cargo.toml:5`).

## Requirements
- Functional: `Window::backend(Backend::{Auto, Cpu, Gpu})`; `GpuPresenter` creates surface + `Bgra8Unorm` texture sized to window, `queue.write_texture` for damage rect rows only, one fullscreen quad (or `copy_texture_to_texture`-free blit), present; resize recreates texture; `Auto`/`Gpu` fall back to CPU when no adapter/surface (logged once).
- Non-functional: idle = no redraw, no GPU work; no per-pixel conversion; feature off ⇒ zero new deps.

## Architecture
- `present.rs` → `trait Present { resize, present(damage) }` with `SoftPresenter` (existing) and `GpuPresenter` (`present_gpu.rs`, cfg feature). `Embedded` holds `Box<dyn Present>`.
- wgpu instance/adapter/device shared across windows via `Rc` in Host (phase 12) to avoid per-window device.
- Surface format: prefer `Bgra8Unorm`; if only `*Srgb`, use non-srgb view format or sample-and-write shader (no conversion on CPU).
- Damage: multi-rect list from phase 9 if merged, else single rect.

## Assumptions
- **Claim:** current wgpu MSRV ≤ 1.89. **Confidence:** medium. **How to verify:** wgpu `Cargo.toml` `rust-version` in registry; pick newest compatible version.
- **Claim:** wgpu tree passes `cargo deny` (licences incl. Unicode/Zlib; duplicates warn only). **Confidence:** medium. **How to verify:** `cargo deny check --features lipos-winit/gpu`.
- **Claim:** `Bgra8Unorm` surface format available on DX12/Metal/Vulkan targets. **Confidence:** medium. **How to verify:** log `surface.get_capabilities` on 3 CI OSes.
- **Claim:** phase-9 scroll blit exists for the 4K bench. **Confidence:** medium. **How to verify:** phase-09 merged; else bench without blit and log.

## Related Code Files
- Create: `libs/lipos-winit/src/present_gpu.rs`, `examples/bench_present.rs`
- Modify: `libs/lipos-winit/src/present.rs`, `embedded.rs`, `window.rs`, `Cargo.toml` (feature `gpu = ["dep:wgpu", "dep:pollster"]`), `lib.rs` docs (`:2-3` "no GPU"), `.github/workflows/ci.yml` (build with `--features gpu`), `deny.toml`, `docs/canvas-gpu-mapping.md` (gate result), `CHANGELOG.md`

## Implementation Steps
1. Extract `Present` trait; move softbuffer impl behind it (no behaviour change).
2. `Window::backend` + `Embedded` selection + CPU fallback.
3. `GpuPresenter`: device sharing, texture, damage-row upload, quad pipeline, resize.
4. `bench_present` example: 3840×2160 scroll sweep, prints fps CPU vs GPU and idle CPU%.
5. Record decision gate in canvas-gpu-mapping.md (≥ 60 fps 4K met or follow-up plan opened).
6. deny/MSRV review; CI builds feature on 3 OSes.

## Todo List
- [x] Present trait refactor (`present.rs`: `Present`, `SoftPresenter`)
- [x] Backend selection + fallback (`backend.rs`; `Window::backend`, `Embedded::with_backend/backend/presented`)
- [x] GpuPresenter (`present_gpu*.rs`)
- [x] Bench + gate record (`examples/bench_present.rs`, `docs/canvas-gpu-mapping.md`)
- [ ] Hardware GPU measurement (Windows DX12 / macOS Metal / Linux Vulkan) for the gate
- [x] deny/MSRV/CI (check.sh: clippy+test `--features gpu`, MSRV 1.89 build; CI GPU present step on 3 OS)
- [x] PR (CI), Cellos sync — PR #22 merged (0ca7d10)

## Success Criteria
- `cargo test -p lipos-winit` (incl. existing `present` tests) passes unchanged; new `backend_gpu_falls_back_to_cpu_without_adapter` (forced no-adapter env).
- `cargo build -p lipos-winit --features gpu` on windows/macos/ubuntu CI; `cargo deny check` green.
- `cargo run --release -p lipos-winit --features gpu --example bench_present -- --size 3840x2160`: GPU present fps ≥ CPU fps; idle 5 s ⇒ 0 frames presented (counter printed).
- Gate line written in `docs/canvas-gpu-mapping.md` with measured numbers.

## Risk Assessment
- Driver issues/black window → `Auto` prefers CPU unless env `LIPOS_BACKEND=gpu` until validated; GPU default off.
- Binary size/compile time → feature-gated, off by default.
- Rollback: revert PR; feature-gated, no API change for CPU users.

## Security Considerations
None new; GPU driver crashes contained by fallback; no untrusted shaders.

## Next Steps
If gate fails: new plan for full wgpu `Canvas` per canvas-gpu-mapping. Phase 15 texture id/version reused for uploads there.

## Deviation Log
- wgpu 31 (MSRV 1.87), features dx12/metal/vulkan only: `gles` dropped (needs the event loop's display handle in the instance to present on Linux; not plumbed).
- Software adapters (llvmpipe, WARP: `DeviceType::Cpu`) are refused — slower than softbuffer (4K: 30 vs 103 fps here); `LIPOS_BACKEND=gpu` forces any adapter (CI uses it). `Backend::Auto` = CPU.
- No device sharing via Host: a thread-local `Weak<Gpu>` shares instance/adapter/device across windows of the thread (same effect, no Host API).
- A window larger than the device's max texture size swaps to the CPU presenter (`backend::resize`).
- Bench: no scroll blit; every frame repaints 7/8 of the window (a scroll's worst case), measured with `Embedded::presented()` (frames that reached the screen).
- `present_all` (expose) on the GPU re-uploads only damage: the texture keeps the frame.
- Surface via `create_surface_unsafe(from_display_and_window)`: wgpu 31 needs a display handle; window outlives surface by field order.
- Review (reviewer): 0 blocker, 2 major, 6 minor — all fixed: skipped GPU frames redrawn (asked-but-unrendered redraws now call `present`, Timeout/Outdated/Lost request a redraw); oversize windows fall back to CPU instead of a wgpu panic (test `a_window_too_large_for_the_gpu_moves_to_the_cpu`); `presented` counts only frames shown; lost surface recreated; software adapter refused before a device is made; gles dropped; expose uploads only damage; bench sizes in logical px + vsync note.

## Evidence
- Local (WSLg X11, llvmpipe forced): CPU and GPU screenshots of the same frame identical (`ImageChops.difference(...).getbbox() == None`), band on top = orientation and colour order right; resize 400×320→640×480 repaints correctly.
- 4K `bench_present`: CPU 103 fps, GPU (llvmpipe) 30–33 fps; idle 5 s: 0 frames presented on both.
- Unit: `backend_gpu_falls_back_to_cpu_without_adapter` (no backends → "no GPU adapter"), `the_environment_overrides_the_apps_choice`, clip/format tests.

- Hardware GPU, Windows 11 RTX 4070 DX12, 4K at 60 Hz: CPU 113.8 fps, GPU 58.8 fps (vsync), idle 5 s 0 frames on both; recorded in `docs/canvas-gpu-mapping.md`. Metal and Vulkan hardware still to run.
