---
title: "Lipos GPU backend (wgpu), referencing iced and Slint"
description: "Optional desktop GPU renderer behind the existing Canvas/Renderer seam; the CPU raster stays the reference and the no_std path"
status: superseded (by 261214-1115-lipos-gpu-canvas)
priority: P2
effort: 17d (one person)
branch: main (dxsl-org/lipos); Cellos re-syncs lipos/lipos-text/lipos-winit at checkpoints (lipos-wgpu is not vendored)
tags: [lipos, gpu, wgpu, renderer, desktop]
blockedBy: [owner testing of 0.3.0 (no publish until the owner says so)]
blocks: []
created: 2026-12-11
---

# Lipos GPU backend

## Overview
Lipos already has the seam a GPU needs: widgets draw only through `dyn Canvas` and `App` owns a
`Box<dyn Renderer>` ([scout-report.md](scout-report.md)). This plan adds a new std crate `lipos-wgpu` that
implements both on wgpu, plus a pluggable presentation backend in `lipos-winit`. No widget, `.lipos` syntax or
compiler change. Cellos has no 3D GPU and keeps the CPU path unchanged.

Taken from iced: wgpu with minimal limits, headless screenshot, env-var backend choice with a CPU fallback,
frame latency 1. Taken from Slint: the software renderer stays `no_std` and is the reference, GPU renderers are
separate optional crates, offscreen screenshot tests on llvmpipe/lavapipe in CI. Not taken: iced's fixed
per-layer draw order (Lipos interleaves rects and text), Skia/FemtoVG (C++ or path APIs), SDF anti-aliasing.

## Key decisions (owner may override)
1. **Pixel parity with the CPU.** The GPU reproduces the CPU's crisp integer geometry (insets evaluated in the
   shader; line spans, gradient direction, clip boxes computed on the CPU by shared code) and its snapshot-based
   clip/opacity semantics. Opaque shapes, clips, lines and opaque bitmaps: 0 differing pixels. Translucent
   fills, gradients, text, opacity: ≤ 1 per channel. Anti-aliasing is out of scope: apps would look different
   per backend.
2. **Persistent canvas texture.** `App` repaints only the damage rect, so the GPU renderer keeps its own
   `Bgra8Unorm` (non-sRGB) canvas texture, draws damage into it, and blits it to the swapchain. The `Renderer`
   contract does not change.
3. **Opt-in.** `lipos-wgpu` is a separate crate; apps call `.backend(lipos_wgpu::auto())`. At run time
   `LIPOS_BACKEND=gpu|cpu` picks; the GPU path falls back to softbuffer when there is no adapter or the window
   exceeds the device's texture limit. buttre and Cellos are unaffected.

## Phases
| Phase | Name | Status | Checkpoint |
|-------|------|--------|------------|
| 1 | [Renderer-agnostic test harness with interaction scripts, CPU baseline numbers](phase-01-seams-and-baseline.md) | done (`1b16579`) | |
| 2 | [lipos-wgpu core: headless device, canvas texture, shapes, gradients, lines, clips, parity harness](phase-02-wgpu-core-shapes.md) | planned | ✓ |
| 3 | [Text, bitmaps, opacity; every example scene GPU ≈ CPU](phase-03-text-bitmaps-opacity.md) | planned | ✓ |
| 4 | [Window backend: Backend trait in lipos-winit, surface, `LIPOS_BACKEND`, fallback, CI smoke, docs, measured speed-up](phase-04-window-backend.md) | planned | ✓ |

## Dependencies
```text
01 ──► 02 ──► 03 ──► 04
```
Strictly sequential for one person. Phase 2 is the risk gate: if opaque-shape parity or the wgpu MSRV fails there,
stop and re-decide before phase 3. Red team (history://GpuPlanRedTeam) moved the lipos-winit trait to phase 4,
made line spans and gradient direction CPU-side, split exact vs ≤ 1 tolerance, fixed the 2048 px downlevel
texture limit, and added interaction scripts to the harness.

## Assumptions (verify in the named phase)
- A wgpu release supports Rust 1.88 and raw-window-handle 0.6 / winit 0.30 (phase 2; iced 0.14 pins wgpu 27).
- wgpu's dependency tree passes the current deny.toml, or needs only a licence addition the owner accepts
  (phase 2).
- Mesa lavapipe gives an adapter on GitHub ubuntu runners; the WSL2 dev box gets one via lavapipe or dozen
  (phase 2).
- The GPU is faster than the CPU raster for full 1080p/4K frames; damage-only frames may not be. Phase 1 records
  the baseline, phase 4 the comparison; if the gain is small the owner decides whether to ship.

## Gates (every phase)
`~/lipos/scripts/check.sh`, `cargo deny --all-features check`, CPU frame goldens unchanged, CI green on push.
At checkpoints: sync changed libs into `cellos/gui/libs`, Cellos gui fmt, riscv64 clippy, host tests, tier1
closure check, `cargo metadata --locked`, `cargo deny check`. No crates.io publish.
