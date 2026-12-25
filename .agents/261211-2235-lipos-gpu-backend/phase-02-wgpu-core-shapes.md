---
phase: 2
title: "lipos-wgpu core: headless device, canvas texture, shapes, gradients, lines, clips, parity harness"
status: planned
effort: 6.5d
checkpoint: true
---

# Phase 2: wgpu core and shape parity

## Context Links
- [plan.md](plan.md), [phase-01](phase-01-seams-and-baseline.md), `~/lipos/docs/canvas-gpu-mapping.md`
- CPU reference: `libs/lipos/src/canvas/framebuffer.rs:85-264`, `canvas/layers.rs:51-83`,
  `canvas/paint.rs:45-58,84-87,168-212`, `libs/lipos-raster/src/{lib.rs:111-160, canvas.rs:73-99,142-174,211-217,
  clip.rs:25-60}`
- iced: `wgpu/src/window/compositor.rs` (limits, latency), headless path in `wgpu/src/lib.rs`

## Overview
New crate `libs/lipos-wgpu` (std, MIT OR Apache-2.0), headless in this phase: `WgpuRenderer` implements
`Renderer` + `Canvas` for rects, rounded rects (fill, stroke), lines, gradients and clips, into a persistent canvas
texture with BGRA read-back. The phase 1 harness compares it with the CPU. This is the go/no-go gate.

## Key Insights (verified by red team against code)
- Rounded-rect geometry is per-row and stateless (`lipos-raster/lib.rs:111-142`, `canvas.rs:142-174`): a fragment
  shader can evaluate the same integer insets, outline and wide-stroke bands. Rect edges truncate
  (`framebuffer.rs:96-101`), radii and stroke width round (`paint.rs:45-58`, `framebuffer.rs:141-145`): this
  conversion, **and the clip-box intersection/truncation (`framebuffer.rs:206-212`)**, move into shared public
  functions in `lipos` used by both backends.
- **Lines are Bresenham with a running error term**, endpoints clipped in f64 against the current clip, which
  includes the damage rect (`canvas.rs:73-99`, `clip.rs:25-60`). The GPU canvas generates the pixel spans on the
  CPU with the same code and draws them as 1-px-high rects.
- **Gradient direction/length use `libm::sinf/cosf`** on the float rect (`paint.rs:84-87`): computed on the CPU,
  passed per instance; the shader only evaluates `t` and the stops.
- **Translucent colours** blend with integer rounding and force alpha 255 (`canvas.rs:211-217`); fixed-function
  blending differs by ≤ 1. Opaque draws are exact.
- Clip and opacity are snapshot-based, nothing per-span: rounded clip = corner-box snapshot at push, restore
  outside the shape at pop (`framebuffer.rs:213-243`, `layers.rs:51-67`). Clip and opacity stacks are separate but
  interleave → one ordered command list. Pushes beyond depth 32 are dropped together with their pops
  (`:201-204,228-231`); copy exactly. Only pushes split render passes (texture copy); restores are plain draws.
- `Limits::downlevel_defaults()` caps textures at 2048 px: request
  `downlevel_defaults().using_resolution(adapter.limits())`; a surface larger than `max_texture_dimension_2d`
  is an error the window backend turns into CPU fallback.

## Requirements
- `WgpuRenderer::headless(size)`, `resize(w, h)` (new texture **cleared to 0** like `BufferTarget::new`,
  `target.rs:81`), `read_bgra() -> Vec<u8>`; renderer state shareable (`Rc<RefCell<..>>`, like `SharedTarget`)
  so the phase 4 presenter can resize it.
- Canvas texture `Bgra8Unorm` non-sRGB, persistent across frames.
- Pipelines: integer round-rect fill/stroke (radii 0 = rect) with solid or gradient paint; CPU-generated line spans.
- Gradient stops in a per-frame uniform buffer (offset + count per instance).
- Clip/opacity command list as above; `push_opacity`/text/bitmaps arrive in phase 3 (debug panic until then,
  unreachable from phase 2 scenes).
- Parity harness (`libs/lipos-wgpu/tests/parity/`): scripted scenes on both backends; on failure report
  differing-pixel count, max channel delta, and dump CPU/GPU/diff images under `target/`.
- No adapter → tests print a skip notice, unless `LIPOS_TEST_REQUIRE_GPU=1` (CI Linux).

## Architecture
```text
App ─► WgpuRenderer::render(damage, draw)
         ├─ GpuCanvas records Instance{kind, shape i32×4, radii u32×4, paint ref, scissor}
         │      + Cmd{Draw(range) | Scissor | SnapshotClip(box) | RestoreClip(box, shape) | (phase 3) Opacity…}
         └─ submit: one encoder; a render pass ends only at a snapshot copy
canvas texture (persistent) ─► read_bgra() │ blit to swapchain (phase 4)
```

## Related Code Files
- Create: `libs/lipos-wgpu/{Cargo.toml,README.md}`, `src/{lib.rs,device.rs,renderer.rs,canvas.rs,commands.rs,
  shapes.rs,lines.rs,clip.rs,readback.rs}`, `src/shaders/{shape.wgsl,restore.wgsl}`, `tests/parity/*.rs`.
- Modify: workspace `Cargo.toml`; `libs/lipos/src/canvas/framebuffer.rs` + new shared geometry module (shape,
  clip box, gradient direction, line spans via lipos-raster); `scripts/check.sh` (host-only crate in clippy/tests/
  publish dry-run, excluded from riscv64); `deny.toml` only if needed; `.github/workflows/ci.yml`
  (`mesa-vulkan-drivers`, `LIPOS_TEST_REQUIRE_GPU=1` on Linux).

## Implementation Steps
1. Choose wgpu: newest with MSRV ≤ 1.88 and raw-window-handle 0.6; `cargo deny` the tree before writing code;
   record version, any licence additions, `cargo tree` size. New licence outside deny.toml → ask the owner.
2. Shared geometry in `lipos` (shape, clip box, gradient direction, line spans); CPU goldens byte-identical.
3. Device (limits as above), canvas texture, resize/clear, read-back (256-byte row alignment); clear test.
4. Shape + gradient pipeline; line spans.
5. Clip/command list with depth-32 drop semantics.
6. Parity scenes: every corner combination, radii > half side, zero/negative/off-screen rects, stroke 1/2/5,
   gradients 0°/45°/90°/137° with 2 and 6 stops, translucent fills, lines in all octants crossing a damage clip,
   nested rounded clips 3 deep and 33 deep, damage-only second frame, resize then draw.
7. CI Linux parity on lavapipe; Windows/macOS build only.

## Todo List
- [ ] wgpu version + deny + MSRV recorded
- [ ] shared geometry in lipos
- [ ] device, limits, canvas texture, resize, read-back
- [ ] shapes + gradients + line spans
- [ ] clip command list
- [ ] parity scenes
- [ ] CI lavapipe job

## Success Criteria
- 0 differing pixels: opaque shapes, strokes, lines, clips, damage-only and resize frames.
  ≤ 1 per channel: translucent fills and gradients. On lavapipe (CI) and the dev box.
- `scripts/check.sh` (incl. 1.88), `cargo deny --all-features check` green; CPU goldens unchanged.
- Checkpoint: CI green; Cellos sync of `lipos` (shared geometry) with the full Cellos gate list.

## Risk Assessment
- **Opaque parity not exact**: measure, report, owner decides (tolerance or stop).
- **wgpu MSRV > 1.88**: older wgpu, or crate-local `rust-version`; owner decides. Rollback: delete the new crate.
- **No CI adapter**: try `WGPU_BACKEND=gl` with llvmpipe.
- Many rounded clips → many pass splits: measured in phase 4.

## Security Considerations
New dependency tree (wgpu, naga, ash/glow, platform bindings) goes through `cargo deny` (advisories, licences,
sources). `lipos-wgpu` is `#![forbid(unsafe_code)]`.

## Next Steps
Phase 3: text, bitmaps, opacity, full example sweep.
