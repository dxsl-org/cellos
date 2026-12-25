# Scout report: GPU rendering for Lipos

Lipos at `d096a09`; iced 0.14.0; Slint master (Dec 2026). Sources: two scouts (history://LiposRenderRecon,
history://IcedSlintGpuResearch) plus direct reads listed below. Nothing was built or measured.

## Lipos today (file:line in ~/lipos)
- **Seam already exists.** Widgets draw only through `dyn Canvas` (`libs/lipos/src/canvas.rs:152`, 14 methods:
  `fill_rect`, `fill_round_rect(rect, Radii, &Paint)`, `stroke_round_rect(.., width, ..)`, `draw_line` (1 px),
  `draw_text_run`, `draw_bitmap`, `push_clip(rect, radii)`/`pop_clip`/`clip_rect`, `push_opacity`/`pop_opacity`,
  `width`/`height`). `App` holds `Box<dyn Renderer>` (`renderer.rs:35-42`: `render(damage, draw)`, `size()`).
- **No transforms, paths, radial gradients or shadows in `Canvas`.** `Paint` = `Solid | Linear{angle, stops: Vec}`
  (`canvas/paint.rs:74-212`). Shadows exist only in lipos-raster for the Cellos compositor chrome.
- **CPU raster is crisp, not anti-aliased** (`lipos-raster/src/lib.rs:7-15`). Rounded rects are integer per-row
  insets: `corner_inset(r,row) = r - ceil(isqrt(4r² - d²)/2)` (`lipos-raster/src/lib.rs:111-160`), closed form,
  portable to a shader for exact parity.
- **Frame = damage only.** `App::tick_with_dt` clips to the damage rect and repaints only it
  (`app_runner.rs:555-601`); the previous pixels must survive between frames. A GPU swapchain image does not keep
  them, so a GPU renderer needs its own persistent canvas texture.
- **Pixel format** BGRA8888 straight alpha everywhere (`canvas.rs:7-10`, `target.rs:12-17`). Blending is plain
  8-bit math in gamma space (`lipos-text/src/font_atlas.rs:264`): a GPU target must be a non-sRGB format.
- **Text**: shaping on CPU (`Fonts::shape`), glyphs rasterized by ab_glyph into a per-glyph coverage cache
  (`lipos-text/src/font_atlas.rs:42-141`, max 512 glyphs / 256 KB, max 128 px), placement
  `x + g.x + xmin`, `baseline − (ymin + h)` rounded (`run.rs:161-163`). `GlyphAtlas::rasterize_glyph` (`:129`)
  is the upload source for a GPU atlas.
- **Bitmaps**: `Arc` BGRA straight alpha with a unique `id()` (`canvas/bitmap.rs:12-19,85`), nearest sampling.
- **Opacity** = snapshot then blend back (`canvas/framebuffer.rs:246-264`); rounded clip = corner snapshot
  restore (`:194-235`), clip depth ≤ 32.
- **lipos-winit** (`libs/lipos-winit/src/app.rs:85-122`, `present.rs`): `Rc<Window>`, softbuffer 0.4,
  `BufferTarget` back buffer shared with `TargetRenderer`; resize allocates a new target and marks dirty; present
  copies damage when `buffer.age()==1`. `MakeApp = dyn FnOnce(Box<dyn Renderer>) -> App` (`app.rs:35`).
- **Tests**: example goldens are FNV-64 hashes of CPU frames (`examples/tests/common/mod.rs:19-51`), exact, no
  tolerance. `lipos::testing::render`/`Harness` hard-wire `BufferTarget` (`testing.rs:55-60`).
- **Design note** `docs/canvas-gpu-mapping.md` already maps each `Canvas` call to GPU work (instanced quads, SDF,
  glyph atlas keyed `(FontId, glyph, px)`, bitmap textures keyed by `id()`, scissor + stencil clips, offscreen
  opacity layers).
- **Gates**: MSRV 1.88; `scripts/check.sh` (fmt, clippy, riscv64 no_std, feature loop, tests, docs, publish
  dry-run, again on 1.88); deny.toml licenses MIT/Apache/MPL/BSD/ISC/Zlib/Unicode-3.0/0BSD, unknown git sources
  denied; CI builds lipos-winit on Windows and macOS.

## Cellos
- No 3D GPU anywhere: virtio-gpu cell is 2D copy + `flush_rect` (`cells/drivers/virtio-gpu/src/display.rs:177-219`);
  `VIRGL` flag defined but never negotiated (`kernel/third_party/virtio_drivers/src/device/gpu.rs:14,354`).
  The compositor composites on the CPU with lipos-raster. Cellos keeps the CPU path; this plan does not touch it.

## iced 0.14 (what to copy)
- `core::Renderer` tiny (`fill_quad`, layers = scissor, transforms); text/image/mesh separate traits.
- wgpu 27 (`std`, `wgsl`), instanced SDF quad shader (`wgpu/src/shader/quad/solid.wgsl`) with per-corner radius,
  border, analytic shadow; MSAA only for meshes; cryoglyph text atlas; own image atlas.
- `fallback::Renderer<wgpu, tiny_skia>` + `ICED_BACKEND` env, each compositor rejects names not its own.
- `desired_maximum_frame_latency: 1`, `Limits::default()` then `downlevel_defaults()`, no required features.
- Headless screenshot through an adapter with no surface.
- Fixed draw order per layer (quads, meshes, images, text): **not usable for Lipos**, whose painter's order
  interleaves rects and text inside one clip.

## Slint (what to copy)
- `ItemRenderer` immediate mode with `combine_clip(rect, radius)`, `apply_opacity`, `visit_layer` hooks so a GPU
  renderer composites groups offscreen — same shape as Lipos `Canvas`.
- Software renderer stays `no_std`; GPU renderers are separate optional crates.
- `SLINT_BACKEND=winit-skia`: event loop and renderer chosen separately, unknown names fall back.
- Screenshot tests: FemtoVG via wgpu offscreen, llvmpipe/WARP in CI, colour tolerance ≥ 4.5, skipped without an
  adapter unless `SLINT_TEST_REQUIRE_WGPU` is set.

## Options considered for the GPU library
| Option | Verdict |
|---|---|
| wgpu | **Chosen.** MIT/Apache, pure Rust, Vulkan/Metal/DX12/GL, same choice as iced and one of Slint's; downlevel limits cover old GL. |
| femtovg | Path-based vector API; more than Lipos needs (no paths in `Canvas`) and its own AA would break parity. |
| skia-safe | C++ build or prebuilt binary download; conflicts with "pure Rust, small". |
| vello_gpu / vello_cpu | Young; a path renderer again; would replace rather than reuse lipos-raster semantics. |
| raw OpenGL (glow) | Smaller, but one API only (no Metal); wgpu's GL backend already covers it. |
