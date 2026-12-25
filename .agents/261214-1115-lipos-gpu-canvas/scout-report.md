# Scout report: Lipos GPU canvas

Orientation for a wgpu `Canvas`/`Renderer` (design: Lipos `docs/canvas-gpu-mapping.md`). Paths relative to `~/lipos` at `main` `fbe0ed2`.

## Contracts the backend implements
- `Canvas` trait: `libs/lipos/src/canvas.rs:167`, 16 methods + `scroll_rect` default `false`.
  - The calls: `fill_rect`, `fill_round_rect`, `stroke_round_rect`, `draw_line`, `stroke_line`, `draw_text_run`, `draw_bitmap`, `draw_shadow`.
  - State: `push_clip`/`pop_clip`/`clip_rect`, `push_opacity`/`pop_opacity`, `paint_layer`.
- `Renderer` trait: `libs/lipos/src/renderer.rs:36`.
  - `render(damage, draw)` submits one frame; `size()` reports the surface.
  - The CPU implementation is `TargetRenderer<T: PixelTarget>`, with `SharedTarget` for sharing.
- `Paint` (non_exhaustive) has three variants: `Solid`, `Linear`, `Radial`. See `libs/lipos/src/canvas/paint.rs:106`.

## How App drives a renderer (decides the GPU frame model)
- **App relies on pixels from earlier frames being kept.**
  - `app_runner.rs:702` calls `renderer.render(Some(rect))` once per damage rectangle and repaints only that rectangle: clip, window fill, then the culled widgets.
  - So a GPU backend MUST keep a persistent frame texture; rendering into a fresh swapchain image would lose everything outside the damage.
- **Scrolling** (`app_scoped.rs:135`):
  - `render(Some(rect))` calls `canvas.scroll_rect(rect, dy)`.
  - `true` means only the uncovered strip is repainted; `false` means the whole rect is repainted, which is still correct, only slower.
- **HiDPI:** `ScaledCanvas` wraps the target, so the backend only ever sees physical pixels.

## CPU parity details (GPU output must match these)
- **Snapping** (`canvas/framebuffer.rs:108` `shape`):
  - Rect edges are truncated toward zero with `as i32`, not rounded.
  - Radii go through `Radii::pixels()`, which rounds them to whole pixels.
  - `shape` is private today.
- **Text** (`lipos-text/src/run.rs:126` `draw_run`):
  - Glyph origin is `round_pixel(x + g.x + xmin)`; baseline is `y + run.ascent`.
  - Coverage comes from `GlyphAtlas::rasterize_glyph` (ab_glyph, R8). Alpha is `(a·cov + 127)/255`, then `blend_coverage` on BGRA.
  - Colour glyphs: `Fonts::color_image` gives premultiplied BGRA, drawn with `color::blit` using the text alpha only.
  - `Fonts::with` (`fonts.rs:260`) and `color_image` (`:289`) are `pub(crate)`, so a backend outside the crate cannot reach the glyph pixels.
- **Bitmaps:**
  - `Bitmap::id()` (`canvas/bitmap.rs:67`) is the cache key.
  - Shrinking uses halvings from `MipCache`; `halve` (`canvas/mip.rs:149`) is `pub(crate)`.
  - Then `resample::sample` filters: bilinear when enlarging, exact at 1:1.
- **Blending:**
  - Integer src-over on an opaque BGRA buffer, in sRGB-encoded values. No linear light.
  - A non-sRGB `Bgra8Unorm` target with standard alpha blending matches this to about ±1 per channel.
- **Lines:** `draw_line` is Xiaolin Wu, computed in f64 (`lipos-raster/src/smooth_line.rs`).
- **Clip and opacity are snapshots:**
  - A rounded clip saves the corner boxes and restores them by coverage (`layers.rs:52`).
  - Opacity is `blend_back` (`layers.rs:78`).
- **Bitmaps carry a `version`** (`bitmap.rs:15,79`).
- **Device limits:** the phase-19 device uses `downlevel_webgl2_defaults()` (`present_gpu_device.rs:41`).
- **Layers** (`framebuffer.rs:400`):
  - A move or uniform scale draws straight through, with `push_opacity` when opacity < 1.
  - A rotation or skew goes offscreen and is drawn twice (on black and on white) to recover coverage.

## Existing GPU code (phase 19, lipos-winit feature `gpu`)
- `present_gpu.rs`: the presenter.
- `present_gpu_device.rs`: per-thread shared adapter/device; refuses software adapters unless forced.
- `present_gpu_pipeline.rs`: the WGSL that draws one triangle.
- `present_gpu_texture.rs`:
  - `Bgra8Unorm` texture created with usage `TEXTURE_BINDING | COPY_DST`, or `Bgra8UnormSrgb` on sRGB surfaces (`:37`);
  - `pick_format`.
  - A GPU frame texture needs more: see plan G2.
- `backend.rs`: `Backend::{Auto,Cpu,Gpu}`, `LIPOS_BACKEND`, fallback reasons.
- `embedded.rs:138`: builds the presenter. `:147` hands `App` a `TargetRenderer` over the shared CPU buffer. `:389` `frame()` presents.
- wgpu 31 (`dx12`, `metal`, `vulkan`, `wgsl`); MSRV 1.89 holds (`scripts/check.sh` builds `--features gpu` on 1.89).

## Verification assets
- **Frame goldens:**
  - `libs/lipos-designs/tests/designs.rs`, with `common/gallery.rs` (`gallery()` and `frames(design, palette)`, which uses `TargetRenderer`).
  - Hashes live in `designs.frames`; re-recorded with `UPDATE_FRAMES=1`.
- **Headless PNG harness:** from phase 1 of the previous plan.
- **Benches:** `libs/lipos/src/app_runner_bench.rs` (ignored test style) and `libs/lipos-winit/examples/bench_present.rs`.
- **CI:**
  - The Linux smoke installs lavapipe; the GPU present step forces `LIPOS_BACKEND=gpu` on Linux (lavapipe), macOS (Metal) and Windows (WARP).
  - The check job has no Vulkan driver yet.

## Constraints carried over
- Core crates are no_std + `forbid(unsafe_code)` and build for riscv. The GPU crate is desktop/`std` only and must stay out of the riscv build.
- Files ~≤200 lines; comments state contracts; CHANGELOG per user-visible change.
- Cellos sync list copies specific crates; a new path dependency of `lipos-winit` must be added to it, otherwise `cargo metadata` fails in Cellos even when the dependency is optional.
- Gate in `canvas-gpu-mapping.md`: plan a wgpu `Canvas` only if drawing (not presenting) misses 60 fps on text-heavy 4K windows.
  - Not measured yet; phase 1 measures it.
