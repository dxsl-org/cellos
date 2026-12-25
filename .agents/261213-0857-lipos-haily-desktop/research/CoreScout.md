# Lipos gap analysis: P0-4, P0-6, P1-9, P1-10, P1-11, P2-14, P2-15, P2-16

## Summary

Lipos keeps a widget tree (retained mode) and draws it straight into a persistent CPU back buffer. It does not record a display list, and it has no real offscreen layers. Repaints are clipped to one union damage rectangle per frame.

- **Nearly done:** rounded clip, box shadow, linear gradient, subtree opacity, context menu, tooltip, popover flip, Tab traversal, focus ring, theme tokens, headless harness, cross-thread channel.
- **Biggest gaps:**
  - **P0-4:** there is no list that is keyed, variable-height and measured lazily.
  - **P0-6:** bitmaps cannot be changed in place, and WebP/GIF do not decode.
  - **P1-9:** there are no transforms and no radial gradient.
  - **P1-10:** there are no window-level shortcuts and no mnemonics.
  - **P2-14:** there is no accessibility support at all.
  - **P2-15:** frames cannot be written as PNG.
  - **P2-16:** the channel queue is unbounded, with no backpressure.

I read code only. I did not run any tests or benchmarks.

## Architecture facts that affect sequencing

1. **Frame pipeline** (`libs/lipos/src/app_runner.rs:339-660`, `App::tick_with_dt`), in order:
   1. Channel inboxes drain (`:378`).
   2. Clocks advance.
   3. Overlay actions are applied.
   4. `remeasure`.
   5. Input events are routed.
   6. Then one of two layout paths:
      - **Path A, full layout:** used when `layout_dirty`. It lays out root, overlays and toasts, then `refresh_focus`, then `resubscribe` (rebuilds every signal subscription in the tree), then `mark_all`, so the **whole window repaints**.
      - **Path A′, `layout_in_place`:** used when scrolling. Only nodes that asked are laid out again, but `refresh_focus` and `resubscribe` still **walk the whole tree on every scroll tick** (`:534-551`).
   7. **Path B:** `renderer.render(damage, …)` pushes a clip of the damage rect, fills the background, paints root, overlays, toasts and the focus ring.
2. **Damage** (`dirty.rs:118-125`, `DirtyRect::mark`) is a single union `Rect`, not a list of regions, so two small changes far apart repaint their bounding box.
   - Any `Measure` probe that reports a size change sets `layout_dirty` (`app_runner.rs:737-744`), which means full layout plus full repaint. A chat message growing by streamed tokens therefore re-lays out the entire tree every tick.
3. **Culling:** `node::paint_children` (`node.rs:259-270`) skips children outside clip ± `cull_margin`, where the margin is the largest `paint_overflow` in the tree. Layout itself is never culled.
4. **Renderer:** `Renderer::render(damage: Option<Rect>, draw)` (`renderer.rs:37-44`).
   - `TargetRenderer` wraps a `FramebufferCanvas` over the persistent target buffer and draws immediately.
   - `ScaledCanvas` (`canvas/scaled.rs`) applies DPI scaling.
   - The winit host presents only damaged rows through softbuffer `present_with_damage` and buffer age (`lipos-winit/src/present.rs:54-90`).
5. **Layers:** none are true offscreen buffers (`canvas/layers.rs`).
   - `push_opacity` copies the pixels of the **whole current clip** (`framebuffer.rs` `push_opacity`), and `pop_opacity` blends them back (`Snapshot::blend_back`). This gives the right result for src-over drawing, but it cannot do transforms.
   - The cost is one copy of the clip area per group; for a full 1080p damage rect that is about 8 MB.
   - Rounded clips copy only the corner boxes (`corner_boxes`, `restore_outside`).
6. **Text caching:**
   - Glyph bitmaps are cached per font, capped at 512 glyphs / 256 KB (`lipos-text/src/font_atlas.rs:50-51`).
   - Shaped runs are **not cached**: `RenderCtx::draw_text` shapes on every call (`render_ctx.rs:39`), and `Text::paint` runs `fonts().layout` again on every paint (`widgets/plain_text.rs:224`).
   - `Markdown` caches its block layouts keyed by `(width, px)` (`widgets/markdown/view.rs:41-72`).
7. **Single window:** `lipos-winit/src/app.rs` `Handler` holds one `Embedded`. `Embedded` itself is per window, and its doc mentions hosts with several windows. Popups and menus are overlays drawn inside the window, never native windows, so they cannot extend past the window edge.
8. **Constraints that bind new code:**
   - The core crate is `#![no_std]` + alloc and `#![forbid(unsafe_code)]` (`lib.rs:14-15`). `std` is only a feature (it gates `channel`).
   - `hashbrown` is not a dependency, so any cache must use `alloc::collections::BTreeMap`.
   - `deny.toml` allows MIT, Apache, BSD, ISC, Zlib, MPL-2.0 and similar licenses, denies unknown registries and git sources, and flags unmaintained crates as errors.
   - Golden frames (`examples/tests/*.frames`, `lipos-designs/tests/designs.frames`) are FNV-64 hashes of raw BGRA frames (`examples/tests/common/mod.rs:23-44`). Any change that moves pixels needs these files re-blessed.
   - Benchmarks are `#[ignore]` tests run with `--release` (`app_runner_bench.rs`, `app_runner_bench_markdown.rs`), on a 1280×800 surface.

## Report

### P0-4: virtualised list (variable heights, keys, stick-to-bottom)

**Status: partial (fixed-height virtual list only).**

**What exists:**
- `ListView` (`widgets/list_view.rs:70-450`):
  - Rows are text only, from `Value<Vec<String>>`.
  - `.item_heights(Signal<Vec<f32>>)` takes heights the caller supplies. Nothing is measured.
  - `prefix_sum` is rebuilt on every paint and every `item_at` call, which is O(n).
  - Wheel scrolling uses `SCROLL_SPEED = 3.0`, i.e. 3 px per line.
- `VirtualListView` with the `ListDataProvider` trait (`:488-512`), `VecProvider` (`:519`) and `VirtualSlot`:
  - Every row has the same height. The doc says so (`:484-487`), and the provider exposes only `item_height()`.
  - Rows are addressed by index; there are no keys.
  - `take_reset()` rebuilds every slot but keeps `scroll_y` in pixels.
  - It keeps O(visible) slots, so memory does not grow with rows scrolled past.
- `rebind_slots` (`:726`) binds slot i to `first + i`. When `first` changes, **every** slot's target changes, so **all visible rows are rebuilt** (`build_item`) each time the list scrolls one row.
- Scrolling goes through `EventCx::relayout_in_place` and Path A′.
- Touch fling decays once per *event*, not over time (`:871-880`).
- `ScrollArea` (`widgets/scroll_area.rs`) lays out its whole child again on every wheel notch (`layout_in_place`, `:157`). `SCROLL_SPEED = 30` px per line.
- Pixel deltas: `lipos-winit/src/input.rs:104-116` turns `PixelDelta` into lines by dividing by `PIXELS_PER_LINE = 20`. The `Event::Scroll` doc says "in lines" (`event.rs:122-131`).

**Gap against the acceptance criteria:**
- Missing:
  - A keyed provider.
  - Height estimates, then measurement with `Node::measure` at the row width when a row comes into view.
  - A height cache per key, and an `invalidate(key)` call.
  - An O(log n) offset structure (Fenwick or segment tree) instead of rebuilding prefix sums.
  - Anchored scroll position stored as (key, offset), so prepending rows does not jump.
  - Stick-to-bottom, which turns off when the user scrolls up.
  - A `scroll_to_key` / `scroll_to_index` API. Today scroll offsets are private, with no Signal or handle.
  - Pixel-precise deltas, which need either a pixel variant of `Event::Scroll` or a `precise` flag.
  - Smooth or animated scrolling.
  - Slot recycling that rebuilds only rows that actually entered the view.
- Performance risks for 5000 messages × 1–200 lines at 60 fps:
  - Every scroll tick runs `resubscribe` and `refresh_focus` over the whole tree.
  - A height change anywhere triggers full layout and full repaint.
  - `Text` and draw calls are shaped again on every paint.
  - Wrapped Vietnamese/CJK text at several sizes may thrash the 512-glyph cache.

**Where new code goes:**
- A new keyed list widget in `libs/lipos/src/widgets/` (no_std), replacing or extending `VirtualListView`.
  - Use `BTreeMap<u64, f32>` for the height cache.
  - Row heights changing should mark only the list. The list can trigger its own `layout_in_place` rather than going through `request_layout`.
- `App` would need a resubscribe scoped to the subtree that changed (`tree::subscribe_tree` is currently whole-tree), so the Path A′ cost scales with what changed.
- Scroll deltas: `Event::Scroll` in `event.rs` and its conversion in `lipos-winit/src/input.rs`.
- Benchmark in the style of `app_runner_bench.rs`. It runs at 1280×800 today; the target is 1080p.

### P0-6: images and textures updated continuously

**Status: partial.**

**What exists:**
- `Bitmap` (`canvas/bitmap.rs`) is `Arc<Data>`: immutable, `Send + Sync`, with a unique `id()`. There is **no mutable-pixels API**.
- `Bitmap::decode` (`image_decode.rs:56-89`, feature `image-decode`) decodes PNG and JPEG with zune-png/zune-jpeg.
  - Limits: `MAX_SIDE = 16384`, `MAX_BYTES = 256 MiB`.
  - It always allocates a new `Vec`. `to_bgra` converts in place, so there is never a second full image in memory.
  - `DecodeError::Unsupported` is returned for anything else; GIF is tested to fail (`image_decode_tests.rs:53`).
- Scaling (`canvas/resample.rs`): bilinear when enlarging; when shrinking, a box filter of at most 4 taps per axis (`MAX_TAPS = 4`), premultiplied. There is no mip chain, so shrinking by more than 4× aliases.
- `Image` widget (`widgets/image.rs`):
  - Source is `Value<Option<Bitmap>>`.
  - A new bitmap of the same size only marks the widget's bounds dirty (repaint). A size change requests a layout.
  - Its doc says "nearest neighbour", but the canvas actually filters, so the doc is stale (`:18`).
- The GPU mapping doc keys textures by `Bitmap::id()` (`docs/canvas-gpu-mapping.md`).

**Gap against the acceptance criteria:**
- No WebP or static GIF decoding.
- No mipmaps.
- No reusable texture or in-place update. Every frame needs a new `Bitmap`: a fresh 4 MB allocation at 1280×800 and a new id, so a GPU backend would re-upload each frame.
- No decode-into-an-existing-buffer path.
- No fit/cover modes on `Image`.
- No 10-minute leak test.

**Where new code goes:**
- A reusable texture type or `Bitmap::make_mut` in `canvas/bitmap.rs`, for example a double buffer plus a generation counter. It must have a stable id and a version so damage and GPU upload can follow changes.
- `Image` would subscribe to the version.
- WebP/GIF decoders behind feature flags in `image_decode.rs`. Candidate crates are `image-webp` and `gif` (MIT/Apache); they may need `std` [INFERENCE].
- A mip-level cache, possibly stored next to the `Bitmap` data, used by `resample::sample`.

### P1-9: drawing (rounded clip, shadow, gradients, transform, opacity)

**Rounded-rect clip of children: have.**
- `Canvas::push_clip(rect, Radii)` (`canvas.rs:179`), implemented in `framebuffer.rs` `push_clip`/`pop_clip` by restoring the corner boxes.
- `Decoration::clip(Value<bool>)` (`widgets/decoration.rs:217`) clips content to the rounded box (`:91`).
- Nested clips work, up to `CLIP_STACK_DEPTH = 32`.

**Blurred box shadow: have, with limits.**
- `BoxShadow { color, blur, offset_x, offset_y }` (`canvas/shadow.rs`). `MAX_BLUR` and `MAX_OFFSET` are both 32. The raster side is `lipos_raster::Shadow` with `drop_shadow` (`lipos-raster/src/shadow.rs`).
- The falloff is `(1−t)²`, not Gaussian. There is no spread or inset shadow, and at most 4 casters.
- The caster's own pixels are never written, so a translucent card does not show its shadow through.
- Exposed through `Decoration::drop_shadow_*` and `Theme::elevation`.

**Linear gradient: have.**
- `Paint::Linear(LinearGradient { angle, stops })` (`canvas/paint.rs`) with a per-pixel shader closure (`LinearGradient::shader`).

**Radial gradient: missing.**
- Add `Paint::Radial` in `paint.rs`.
- Handle it in the `match paint` in `framebuffer.rs` `fill_round_rect`/`stroke_round_rect` and in `ScaledCanvas`.
- Update `docs/canvas-gpu-mapping.md`.
- The `Paint` enum is not `#[non_exhaustive]`, so adding a variant breaks the API.

**Subtree opacity: have.**
- `push_opacity`/`pop_opacity`, and `Decoration::opacity(Value<f32>)`, which can be animated.

**Transform (translate, scale, rotate): missing.**
- The `Canvas` trait has no transform call. `navigation/stack_nav.rs:14,125` notes that slide animations are waiting for "push_transform".
- A crate-private `Affine` type exists in `svg/style.rs:15`, behind the `svg` feature.
- Transforms need real offscreen layers:
  1. A `FramebufferCanvas` over a temporary `Vec`.
  2. An affine bitmap blit with bilinear filtering.
  3. Inverse-transformed hit testing in `event_children` / `tree::focusable_at`.
  4. A damage rect computed from the transformed bounds.
  5. Cull logic that knows about transforms.
- Translate alone could be done as an offset inside the canvas.

**Where new code goes:** the `Canvas` trait (`canvas.rs`), `framebuffer.rs`, `scaled.rs`, `layers.rs` (turned into real layers), and `Decoration` or a new `Transform` widget.

### P1-10: interaction

**Context menu: have.**
- `ContextMenuArea` (`widgets/menu_context.rs`) opens on right click or Shift+F10, using `Menu`/`MenuPopup` with submenus and check marks.

**Tooltip with delay: have.**
- `Tooltip` (`widgets/tooltip.rs`) uses a `Rest` clock with `DELAY_MS = 500`.
- The delay is `pub(crate)`, not configurable. The tip appears 20 px below the pointer, and also through `Decoration::tooltip`.

**Anchored popover with auto-flip: have (inside the window).**
- `popup::place` with `Placement::{Below, Above, Right, Left, At}` (`popup.rs:33-80`) flips to the opposite side, then clamps into the window.
- `PopupHandle` and `PopupAnchor` (`widgets/popup_anchor.rs`).
- Gap: the anchor rect is captured when the popup subscribes. An open popup does not follow its anchor when the content scrolls, and it cannot extend past the window edge.

**Tab traversal: have.**
- `app_focus.rs` `FocusState::step` gives Tab/Shift+Tab in tree pre-order with wrap-around.
- Modals trap focus; Ctrl+Tab is passed to widgets.
- Hooks: `Node::is_focusable`, `children_focusable`, `FocusHandle`.

**Focus ring: have.**
- Tokens come from `Theme::focus_ring() -> FocusRing`; `Look::focus_ring` paints it after everything else (`app_runner.rs` Path B), with damage widened by `FOCUS_RING_REACH`.
- Gap: the ring also shows after mouse focus; there is no focus-visible heuristic.

**Window-level shortcuts: missing.**
- `route_key` (`app_focus.rs:143-196`) sends keys only to the focused node, then to its ancestors through `Node::unhandled_key`. With nothing focused, every key except Enter and Escape is dropped.
- `MenuItem::shortcut` (`widgets/menu.rs:99-101`) is a display label only.
- **Where:** add a shortcut registry on `App` (e.g. `App::add_shortcut(KeyCode, Modifiers, cb)`), checked first in `route_key`.

**Mnemonics: missing.**
- There is no `&` label parsing and no Alt handling in `menu_bar.rs` (grep found nothing).

**Timed eased transitions: have, limited.**
- `Animated<T: Lerp>` (`animation/animated.rs`): duration plus any `fn(f32) -> f32` easing, so a custom cubic-bezier can be passed. It respects `reduced_motion`.
- Built-in easings are 4 quadratic curves (`animation.rs`). `Lerp` is implemented only for `f32` and `Color`.
- It runs through the `Animate` widget clock; `next_deadline` drives winit `WaitUntil`.
- Gaps:
  - No `Lerp` for `Rect`/`Point`/`Size`.
  - No enter/exit animation for overlays.
  - Animating a panel open/closed through its height would cause layout every frame, and with it full repaint.

### P1-11: runtime theme tokens

**Status: have, with one gap.**

**What exists:**
- `Theme` trait (`theme.rs:36-163`): colours, `padding_*`, `font_size_body/heading`, `shape() -> Shape` (radii, border), `metrics() -> Metrics`, `state_layer`, `focus_ring`, `elevation`, `window_backdrop`, `look() -> &dyn Look`.
- Runtime switching: `App::set_theme`, `follow_system_theme`, `follow_palette(Value<SystemPalette>)`, `set_design`, `follow_design` (`app_theme.rs:48-74`).
- System light/dark through `theme::system` with serials.

**Gaps:**
- There is no scoped theme or font-size override for a subtree. Font size can only be set per widget (`Text::font_size`, `Markdown::font_scale(f32)`, where `font_scale` is a plain value, not reactive), or globally (`App::set_font_size`, which also changes the chrome).
- **Where:** a theme/size scope node that swaps `cx.theme` or the font size in `LayoutCx`/`RenderCtx`, or make `Markdown::font_scale` take a `Value`.

### P2-14: AccessKit

**Status: missing.**
- There is no accesskit dependency, and `Node` has no role, name, state or value methods (`node.rs`).
- Nodes are addressed only by `NodePath` slot indices (`tree.rs`), which are not stable across virtual-list slot rebinding. AccessKit needs stable `NodeId`s, keyed by data key for list rows.
- **Where:**
  - An accessibility method on `Node` (core, no_std; accesskit's no_std support is [INFERENCE]).
  - A tree walk in `tree.rs`.
  - An `accesskit_winit` adapter in lipos-winit.
  - Licence check in deny.toml.

### P2-15: headless render to PNG and input simulation

**Status: partial.**

**What exists:**
- `testing::Harness` (`testing.rs`):
  - Construction: `new(root, size)`, `with_scale(root, size, scale)` (the DPI case), `with_renderer`.
  - Frames: `frame() -> Vec<u8>` (raw BGRA), `take_damage()`, `app()`, and the free function `testing::render`.
  - Input: `send`, `advance(dt_ms)`, `click`, `hover`, `type_text`, `press`, `press_with`.
- Golden tests compare FNV hashes.

**Gaps:**
- No PNG encoder, so frames cannot be written as files.
- No `scroll()` or drag helpers; `send(&[Event::Scroll{..}])` works.
- No image-diff output.

**Where:** a PNG writer in `testing.rs` behind `std` or a feature (zune-png may include an encoder [INFERENCE]), plus `Harness::scroll` and `Harness::save_png`.

### P2-16: `App::channel` with coalescing and backpressure

**Status: partial.**

**What exists:**
- `App::channel(receive) -> Sender<T>` and `App::set_waker` (`app_input.rs:153-169`, feature `std`).
- `channel.rs`: an unbounded `std::sync::mpsc`.
- `Sender::send` takes a mutex and calls the waker on **every** send; in winit the waker is `EventLoopProxy::send_event` (`lipos-winit/src/app.rs:55`), and `user_event` calls `request_redraw`.
- The inbox drains everything in one tick (`app_runner.rs:378`), so rendering is naturally limited to one frame per tick. `receive` is still called once per item.
- One usage exists: `examples/src/apps.rs:82`.

**Gaps:**
- No bounded queue, `try_send` or full-queue result.
- No drop/merge policy and no latest-value channel.
- No batch receiver (`FnMut(Vec<T>)` or drain-into).
- No limit on items per tick.
- No tokio documentation or example.
- No 1000 events/s test or benchmark.

**Where:** `channel.rs` (e.g. `App::channel_bounded(cap, receive_batch)` using `mpsc::sync_channel` or an `Arc<Mutex<VecDeque>>` with a wake-pending flag so the waker fires once per frame), plus a `std`-gated test next to `app_input.rs`.

## Files

- `libs/lipos/src/app_runner.rs:105-150` App fields, `:339-660` tick pipeline, `:723-744` overflow/remeasure
- `libs/lipos/src/dirty.rs` DirtyRect (union rect, layout flags, measures, clocks)
- `libs/lipos/src/renderer.rs` Renderer, TargetRenderer, clipped_damage
- `libs/lipos/src/canvas.rs:140-200` Canvas trait; `canvas/framebuffer.rs` CPU impl; `canvas/layers.rs` snapshots; `canvas/paint.rs` Paint/LinearGradient/Radii; `canvas/shadow.rs`; `canvas/bitmap.rs`; `canvas/resample.rs`; `canvas/scaled.rs`
- `libs/lipos/src/node.rs` Node trait, paint_children/event_children; `tree.rs` path walks, subscribe_tree, focusables
- `libs/lipos/src/widgets/list_view.rs` ListView `:70-478`, VirtualListView `:480-980`; `widgets/scroll_area.rs`
- `libs/lipos/src/image_decode.rs`, `widgets/image.rs`
- `libs/lipos/src/widgets/decoration.rs:59-110` (opacity, clip, shadow paint)
- `libs/lipos/src/popup.rs`, `widgets/popup_anchor.rs`, `overlay.rs`, `widgets/tooltip.rs`, `widgets/menu_context.rs`, `widgets/menu.rs:99`
- `libs/lipos/src/app_focus.rs`, `focus.rs`, `app_input.rs:153-169`, `channel.rs`
- `libs/lipos/src/animation.rs`, `animation/animated.rs`, `widgets/animate.rs`
- `libs/lipos/src/theme.rs:36-163`, `theme/tokens.rs`, `app_theme.rs`
- `libs/lipos/src/testing.rs`, `examples/tests/common/mod.rs`
- `libs/lipos/src/svg/style.rs:15` (Affine, could be reused for transforms)
- `libs/lipos-winit/src/input.rs:14,104`, `embedded.rs:136-210`, `present.rs`, `app.rs`
- `docs/canvas-gpu-mapping.md`, `deny.toml`, `libs/lipos/Cargo.toml` (features: `macros`, `std`, `image-decode`, `svg`, `qr`)