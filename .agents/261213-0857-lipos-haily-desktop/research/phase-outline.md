# Phase outline (author's brief; expand into phase-NN files)

Global acceptance rule from Haily: "done" = runnable example + tests. Every phase: branch `feat/<slug>`
in `~/lipos`, `scripts/check.sh` (stable + 1.89 MSRV), `cargo deny --all-features check`, riscv
clippy for touched no_std crates, PR, then Cellos sync gate. Goldens re-blessed only with a visual check (PNG from phase 1).

## 1 Headless PNG + harness input (P2-15)
- `testing::Harness::save_png(path)` / `frame_png() -> Vec<u8>` behind `std` (encoder: zune-png encoder if present, else a tiny stored-deflate PNG writer — no new dep). `Harness::scroll(pos, dx, dy)`, `drag(from, to, steps)`, `double_click`, `triple_click` (after phase 6 adds click count; leave triple for 6).
- `testing::diff(a, b) -> Option<(Rect, usize)>` for failure output; golden helper writes `actual.png`/`expected` hash on mismatch under `target/lipos-goldens/`.
- Example `examples/headless.rs` rendering a tree at size + DPI to PNG. Tests: PNG round-trips through zune-png decode (dev) equal to frame; DPI 2.0 output size doubles.

## 2 OpenType shaping + line breaking (P0-1)
- `lipos-text`: replace `Fonts::each_glyph` with itemize (font runs from `resolve` per grapheme cluster, via unicode-segmentation) → `rustybuzz::shape` per run → fill existing `ShapedGlyph{glyph,font,x,y,cluster}`. Kerning/ligatures/marks from GPOS/GSUB. Keep NFC normalization (needed for caret stops) but shape the normalized text with cluster mapping back to source offsets.
- Per-`Fonts` shaped-run cache: bounded `BTreeMap<(FontId, px_bits, hash(text)), Rc<TextRun>>` (LRU-ish, byte budget); `RichText`/`Text`/`draw_text` stop reshaping every paint.
- `layout.rs` + `widgets/text/wrap.rs`: break opportunities from `unicode-linebreak` (UAX#14) instead of ASCII space; CJK breaks per character.
- Callers of per-char `Fonts::advance/kerning` audited (lsp references); deprecate or reimplement via shaping.
- Bidi: out of scope (note); level 0 kept.
- Tests: ligature "fi" with Inter (glyph count), Vietnamese NFD/NFC identical, combining mark GPOS offset non-zero on a font without precomposed glyph (bundled test subset), CJK wraps mid-run, cache hit count. Bench: shape cost per word (release) before/after; budget for phase 8 streaming.
- Cellos: rustybuzz must build for riscv64gc-unknown-none-elf; tier1 closure + Cellos deny updated in the sync.

## 3 System font fallback (P0-1)
- `lipos-text`: `trait FallbackSource { fn font_for(&self, ch: char, script hint) -> Option<FontData> }` (no_std, `FontData` = `Arc<[u8]>` + face index); `Fonts::set_fallback_source`; miss → ask once per char, register lazily, negative cache. TTC support: `GlyphAtlas::from_*_index` + rustybuzz `Face::from_slice(data, index)`.
- `lipos-winit/src/system_font.rs`: fontdb on all targets (feature `system-fonts`, default); ordered preference lists: Windows Segoe UI Emoji, Segoe UI Symbol, Microsoft YaHei/JhengHei, Yu Gothic/Meiryo, Malgun Gothic; macOS Apple Color Emoji, PingFang, Hiragino, Apple SD Gothic Neo; Linux fontconfig substitutes (fontdb `Query` by family list + coverage check). Memory: mmap not allowed in core; host reads file on demand, keeps only faces actually used.
- Tests (core, bundled fonts): fallback source called once per missing char, negative cache, TTC index 1 picked. Host test: on CI machines, a CJK char resolves to some system face (skip if none, logged).
- Example `lipos-winit/examples/text_fallback.rs` (Vietnamese NFC/NFD, CJK, emoji line).

## 4 Colour emoji (P0-1) — checkpoint
- `lipos-text` feature `color-glyphs` (dep zune-png optional): `GlyphAtlas` gets an RGBA cache entry kind with its own byte budget (default 4 MiB); sources: `glyph_raster_image` (CBDT/sbix PNG, pick strike ≥ px, scale down bilinear), COLR v0 layers (rasterize each layer outline with ab_glyph, tint by CPAL), COLR v1 via ttf-parser `Painter` (solid + linear/radial/sweep gradients, clip boxes; composite modes beyond src-over approximated, logged).
- Clustering: emoji ZWJ sequences, VS16, skin-tone modifiers, regional-indicator pairs (flags) shaped as one cluster by rustybuzz with the emoji font; itemizer keeps ZWJ sequences in one font run.
- `draw_run`/`Canvas::draw_text_run`/`ScaledCanvas`: colour glyphs blit premultiplied BGRA, ignore text colour; opacity respected.
- Acceptance: `"Đã xong 🔥 👨‍💻"` → exactly 2 colour glyphs (test counts `ShapedGlyph` with colour flag); flags 🇻🇳, 👍🏽. Test font: subset of Noto Color Emoji (OFL) as test asset (not a crate dependency); one golden per format (CBDT, COLRv0, COLRv1).
- Checkpoint A: example from phase 3 shows emoji in colour on Windows (Segoe UI Emoji = COLR), macOS (sbix), Linux (Noto CBDT/COLRv1): manual screenshot set + CI smoke runs the example.

## 5 Paragraph layout + content font size (P0-2, P1-11)
- New `lipos::text::Paragraph` (core): spans (style, font, size, colour, link, strike, code) → shaped runs per style run → UAX#14 lines → glyph positions; APIs `hit(Point) -> TextPos`, `caret(TextPos) -> Rect`, `selection_rects(Range) -> Vec<Rect>`, `text_in(Range) -> String`, cached by (width, scale, content version).
- `RichText` and `Markdown` paint/layout move from per-word `wrap.rs` to `Paragraph` (kerning across words, CJK, emoji); `wrap.rs` deleted. `TextSpan` gains `strike`.
- Content font size: `RichText::font_size(Value<f32>)`, `Markdown::font_scale(Value<f32>)` reactive; plus `TypographyScope` node (overrides body size for a subtree in LayoutCx/RenderCtx) so Haily's chat `fontSize` doesn't touch chrome. Wire `Theme::font_size_body/heading` or delete them (decide; lsp refs).
- Tests: markdown/richtext goldens re-blessed after PNG review; hit/caret round-trip; size change relayouts only that subtree.

## 6 Read-only selection + copy (P0-2)
- `Event::Click{pos, count}` or `ClickCount` in `app_input.rs::Clicks` → triple click; `Harness::triple_click`.
- Core `SelectableArea` container: owns anchor/focus as `(child order index, TextPos)`; children implementing new `Node::selectable_text()` capability (RichText, Markdown, Text, Paragraph-based widgets) expose `hit`, `selection_rects`, `text_in`, `source_in` (markdown source range). Drag across children (pointer capture while dragging), double = word (UAX#29), triple = paragraph/block, Shift+arrows/Home/End, Ctrl+A in focused area, Esc clears.
- Copy: Ctrl+C → plain text joined with `\n` between blocks/messages; `SelectableArea::on_copy(Fn(&Selection) -> Option<String>)` hook (Haily returns markdown); `Platform::set_clipboard_text`. Context menu "Copy" via `ContextMenuArea`.
- Promote shared selection primitives from crate-private `widgets/editor.rs` (no duplicate logic; TextEdit keeps working).
- Acceptance test: two Markdown children, drag from middle of A to middle of B, Ctrl+C → exact text with line breaks.

## 7 GFM parser + incremental append (P0-3)
- `widgets/markdown/parse.rs` → module `markdown/parse/{block.rs, inline.rs, table.rs}`; blocks carry `source: Range<usize>`; GFM: paragraphs join continuation lines, ATX + setext headings with inlines, ordered/unordered nested lists with continuation, task items, block quotes with nested blocks, fenced (``` and ~~~) + indented code, tables (alignment), thematic breaks, HTML blocks shown as text; inlines: emphasis per CommonMark delimiter rules (simplified, documented), strikethrough `~~`, code spans, links, autolinks (`<url>`, bare www/http), images `![alt](src)`, hard breaks, escapes.
- `IncrementalDoc { closed: Vec<Block>, open_from: usize }`: `append(&str)` reparses only `source[open_from..]` (last open block + any blocks it closes); `set(source)` full parse. `MarkdownSource` handle (`Rc`) so `Markdown::from_source(handle)` and `handle.append(token)` without cloning the String.
- Tests: differential vs pulldown-cmark (dev-dependency, std, block kinds + text) on a corpus (CommonMark spec examples subset + Haily-like chat transcripts); property test: append in random token chunks == one-shot parse; hostile input bounds kept.
- Bench (release, ignored test): 20 KB markdown appended ~30 tokens/s style chunks, per-append parse time p99.

## 8 GFM rendering + highlighter hook (P0-3) — checkpoint
- Render all phase-7 blocks with `Paragraph`: tables (column widths by content, horizontal scroll when wider than viewport), task list checkboxes (read-only, `on_task_toggle` optional), strike, nested list indents/markers, block quote bars, images via `Markdown::image_resolver(Fn(&str) -> Value<Option<Bitmap>>)` (placeholder size until loaded), code blocks in MONO font with horizontal scroll + copy button hook, links hover cursor.
- Highlighter hook: `Markdown::highlighter(Fn(&str lang, &str code) -> Vec<(Range<usize>, CodeStyle)>)`, cached per block content hash; only the open (last) code block is re-highlighted while streaming.
- Layout reuse: appended token relayouts only the last block (block cache keyed by source range + content hash, not O(n) PartialEq scan).
- Acceptance bench: 20 KB markdown streamed in ~30 tokens/s chunks, append + relayout + paint < 1 ms p99 at 1920×1080 release; final frame == one-shot render (hash equal).
- Example `examples/markdown_stream.rs` (+ desktop smoke). Checkpoint B: chat-like transcript example with selection (phase 6 may land after; checkpoint covers 5,7,8).

## 9 Frame pipeline scoping (P0-4)
- `app_runner.rs` Path A′: `resubscribe` and `refresh_focus` limited to subtrees that changed (dirty node set) instead of whole tree per scroll tick; `tree::subscribe_tree` takes a root path.
- Size change from `Measure` probes: re-layout from the nearest ancestor that absorbs size (relayout boundary: ScrollArea/list/fixed-size parents) instead of `layout_dirty` for the whole window; repaint only that boundary's rect.
- Damage: allow up to N (e.g. 4) disjoint rects before union (`DirtyRect`), renderer clips per rect; host presents rect list (softbuffer supports multiple damage rects).
- Scroll blit: `Canvas::scroll_rect(rect, dy)` on framebuffer (memmove) so scrolling repaints only the exposed strip; ScrollArea/lists use it when content unchanged.
- Bench (extend `app_runner_bench.rs`): scroll tick cost on 5 000-node tree before/after; markdown block growth cost.

## 10 Bounded, coalescing channels (P2-16)
- `channel.rs`: waker fires once per frame (wake-pending flag reset at drain); `App::channel_bounded(cap, receive)` (`try_send` → `Full`), `App::channel_batch(receive: FnMut(Vec<T>))`, `App::latest<T>()` (single slot, overwrite), max items drained per tick with the rest carried (keeps frame time bounded).
- Docs + example `lipos-winit/examples/tokio_events.rs` (tokio is dev-dependency only): producer at 1 000 ev/s, UI at 60 fps, queue length bounded; test (std) asserting bounded queue and one wake per frame.

## 11 Keyed variable-height message list (P0-4) — checkpoint
- `widgets/message_list.rs` (`MessageList`): `KeyedProvider { len, key(i) -> u64, build(i) -> Box<dyn Node>, estimate(i) -> f32 }`; heights measured lazily at row width when realized, cached `BTreeMap<u64, f32>`, `invalidate(key)`, Fenwick tree for offsets (O(log n)); slots recycled by key (only rows entering view build).
- Scroll anchor (key, offset): prepend keeps viewport; stick-to-bottom while at bottom (row growth keeps bottom), disengage on user scroll up, re-engage at bottom; `MessageListHandle::scroll_to_key(key, align)`, `scroll_to_bottom()`, `is_at_bottom()` signal.
- Precise scrolling: `Event::Scroll` gets `unit: ScrollUnit::{Lines, Pixels}` (non_exhaustive event change, migrate all handlers); `lipos-winit/src/input.rs` passes pixel deltas; kinetic/smooth scroll via `Animated` for wheel lines.
- Rows are arbitrary nodes (Markdown messages), growing rows (streaming) update height via phase-9 relayout boundary.
- Acceptance bench: 5 000 messages × 1–200 lines, scroll sweep at 1920×1080 CPU, p95 frame < 16 ms; memory flat after scrolling all (realized-slot count bounded). Checkpoint C covers 9–11 with example `examples/chat_history.rs`.

## 12 Multi-window host + window control (P0-5)
- `lipos-winit::Host` runner: `HashMap<WindowId, Embedded>`, user event enum (Wake(WindowId), Open(spec)), exit when last window closes (or `Host::exit`); `run_app`/`Window::run` become thin wrappers.
- Opening from UI code: `WindowOpener` handle (std, in lipos-winit, cloneable) `open(Window, impl FnOnce() -> App)` -> `WindowId`; obtainable via `Host` at startup and from inside an app through a `Platform` extension (`platform().downcast` or explicit handle passed in).
- Core `Platform` default methods: `begin_window_drag()`, `begin_window_resize(ResizeEdge)`, `set_window_state(Minimized|Maximized|Restored)`, `window_state() -> WindowState`, `CursorIcon` diagonal variants; window-state signal on App (`App::window_state()`), fed from Resized/Occluded.
- Geometry: `Window::position`, `Window::maximized`, `Embedded::geometry() -> WindowGeometry{pos,size,maximized,monitor}` + `on_geometry` for app persistence (serde-free struct; app saves). Wayland: position ignored (documented).
- DPI: test moving between monitors via synthetic ScaleFactorChanged in host test; `inner_size_writer` honoured.
- Example `two_windows.rs` reworked: opens second window at runtime from a button, closes independently.

## 13 Frameless chrome + Win11 snap (P0-5)
- `Window::decorations(false)`, `Window::shadow(true)` (Windows `with_undecorated_shadow`, macOS default, X11/Wayland: compositor or none, documented).
- Core widgets: `DragRegion` (press → `begin_window_drag`, double-click → toggle maximize), `ResizeBorder` (edge/corner hit zones, cursors, `begin_window_resize`), `TitleBarButtons` (min/max/restore/close drawn with Look, reflect window state).
- Windows 11 snap layouts: `lipos-winit/src/windows_chrome.rs` subclasses the HWND (`SetWindowSubclass`), answers `WM_NCHITTEST` with HTCAPTION/HTMAXBUTTON/edges from regions the app reports via new `Platform::set_chrome_regions(ChromeRegions{caption, maximize_button, ...})`; HTMAXBUTTON hover/press forwarded back to the widget for its visual state. Needs windows crate features `Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_Foundation`.
- macOS: transparent titlebar + full-size content view as alternative (traffic lights kept) — document choice.
- Acceptance: `examples/two_windows.rs` (one frameless, one framed) on Windows, macOS, X11, Wayland; CI smoke runs it; Wayland job added in phase 20 (temporarily: manual on WSLg).

## 14 OS services (P0-7) — checkpoint
- Core: `Platform::open_url(&str) -> bool`, `clipboard_image() -> Option<Bitmap>`, `set_clipboard_image(&Bitmap)`, `Event::FileHover{pos, paths}`, `FileDrop{pos, paths}`, `FileHoverCancel` (paths as `String`), routed to the widget under the pointer (last known position; documented limitation) + `DropArea` widget with `on_drop` and hover highlight.
- Dialogs: `lipos-winit::dialog` wrapping `rfd::AsyncFileDialog` (open, open many, folder, save, filters), result delivered through `App::channel`; never blocks the loop. Linux backend: xdg-portal (rfd `xdg-portal` feature) — check zbus version vs ours (single zbus 6).
- Host: arboard `image-data` (+ `wayland-data-control`), `open` crate (MIT) or per-OS calls for open_url; winit DroppedFile/HoveredFile mapped (note Wayland support gap in winit 0.30).
- Acceptance example `lipos-winit/examples/composer.rs`: TextEdit + DropArea takes dragged files (chips), Ctrl+V pastes an image (thumbnail), buttons open dialogs, link opens browser. Checkpoint D covers 12–14 on 3 OS CI smoke.

## 15 Images: WebP/GIF, mipmaps, live textures (P0-6)
- Decoders: `image-webp` (std-only → feature `image-webp` requires `std`), `gif` first frame (feature `image-gif`), keep zune PNG/JPEG; limits as today.
- Mipmaps: lazily built half-size chain stored beside `Bitmap` data (`OnceCell`-like via `spin`-free `RefCell` in owner? Bitmap is Arc+Sync — use per-canvas mip cache keyed by `Bitmap::id()` instead); used when downscale > 2×.
- Live texture: `Texture` (core): stable id, `version()`, `update(|pixels: &mut [u8]|)` / `update_from(&[u8])` reusing the buffer (double buffer so paint reads a consistent frame), `Image::texture(Texture)` marks only its rect dirty; `Bitmap::decode_into(bytes, &mut Texture)` reuses allocation for same size JPEG frames.
- `Image::fit(Fit::{Contain, Cover, Fill, None})`.
- Acceptance: example `examples/screencast.rs` decoding 1280×800 JPEG at 30 fps; soak test (ignored, release) 18 000 frames (10 min equivalent, run accelerated) with allocation counter/RSS flat; 1-minute variant in CI.

## 16 Paint: radial gradient, layers, transforms (P1-9)
- `Paint::Radial(RadialGradient{center, radius, stops})`; mark `Paint` `#[non_exhaustive]` (breaking, CHANGELOG).
- Real offscreen layers: `Canvas::push_layer(bounds, LayerStyle{opacity, transform})` renders the subtree into a temp BGRA buffer, composited with affine bilinear blit; replaces snapshot opacity where cheaper.
- `Transform` widget (translate/scale/rotate around origin) + `Decoration::transform(Value<Affine>)`; hit testing and focus use inverse transform (`node::event_children`, `tree::focusable_at`); damage = transformed bounds; culling transform-aware. Promote `svg/style.rs` Affine to `math::Affine`.
- `Lerp` for Point/Size/Rect/Affine; `stack_nav` slide animation uses transforms.
- Shadow: optional Gaussian-ish (3-pass box) blur + spread; keep `(1−t)²` default for goldens or re-bless.
- docs/canvas-gpu-mapping.md updated. Tests: goldens for radial, rotated card, hit test through rotation.

## 17 Interaction (P1-10) — checkpoint
- `App::shortcuts()` registry: `add(KeyCombo, cb) -> ShortcutId`, scoped per window, checked before focus routing (configurable whether focused TextEdit wins for plain keys); `MenuItem::shortcut` binds the same combo.
- Mnemonics: `&File` label parsing in Menu/MenuBar/Button, Alt shows underlines, Alt+letter activates.
- Focus-visible: ring only after keyboard navigation (Look query `focus_visible`).
- Tooltip delay configurable (`Tooltip::delay_ms`, theme token), popovers follow anchor on scroll/relayout, flip on window edge.
- Overlay enter/exit transitions (fade/scale via phase 16 layers; fade-only if 16 not landed).
- Checkpoint E covers 15–17.

## 18 Webview window (P0-8) — checkpoint
- New crate `libs/lipos-webview` (std; deps wry 0.57, depends on lipos-winit Host): `WebviewWindow::builder().html(str) | dir(path).csp(str).allow_origin(..).on_message(Fn(String)).open(&opener) -> WebviewHandle{post(String), eval(js), close()}`.
- Folder content via custom protocol `lipos://` with CSP header; navigation handler denies everything outside the protocol; new-window requests denied; devtools only in debug.
- Release: dropping handle drops `WebView` + winit window; Windows test counts `msedgewebview2.exe` children of our PID after 20 open/close cycles (CI windows job). Linux: WebKitGTK needs GTK main context — pump `gtk::main_iteration_do(false)` from Host `about_to_wait` (risk; fallback: separate helper process). macOS: WKWebView on main thread.
- Bridge: JS `window.ipc.postMessage` → `on_message` → app via `App::channel`; Rust → JS `post` evaluates `window.dispatchEvent(new MessageEvent(...))`.
- Example `lipos-webview/examples/skill_ui.rs` mirrors Haily's SkillUiTab sandbox.

## 19 GPU present (P1-12)
- `lipos-winit` feature `gpu`: `GpuPresenter` (wgpu) uploads damaged rows of the BGRA `BufferTarget` into a texture (`Bgra8Unorm`, no per-pixel conversion) and draws one quad; selected per window (`Window::backend(Backend::Gpu|Cpu|Auto)`), CPU fallback when no adapter.
- Bench: 4K full-screen scroll (with phase 9 scroll blit) fps CPU vs GPU present; idle CPU 0 when nothing changes (no continuous redraw).
- Decision gate recorded: if 4K ≥ 60 fps not met, open follow-up plan for full wgpu `Canvas` per `docs/canvas-gpu-mapping.md`.
- cargo deny review for wgpu tree (licences, duplicates); MSRV impact checked (wgpu MSRV vs 1.89).

## 20 Platform parity (P1-13) — checkpoint
- IME: fix `embedded.rs:176` gating so KeyboardInput text is accepted unless a preedit is active; manual matrix Windows (Unikey, EVKey, MS Telex), macOS (Telex built-in), Linux X11 + Wayland (IBus-Bamboo, fcitx5-unikey); record results table in docs.
- Wayland: CI job running smoke + two_windows under headless weston/cage; arboard `wayland-data-control`.
- macOS Intel: `macos-13` runner smoke.
- Checkpoint F: all smoke examples on 4 targets.

## 21 AccessKit (P2-14) — checkpoint
- Core `Node::accessibility(&self, &mut AccessNode)` (role, label, value, state, actions); stable ids from `(parent id, key)` with keyed list rows using data keys; `tree.rs` builds `accesskit::TreeUpdate` incrementally on dirty nodes (accesskit no_std check; else build an own no_std node struct in core and convert in host).
- `lipos-winit`: `accesskit_winit` adapter per window; actions (focus, click, set value) routed back as events.
- Coverage: Button, Checkbox, Switch, TextEdit, Text/RichText/Markdown (reads message text), MessageList rows, Menu, Dialog.
- Test: tree snapshot for a sample UI; manual NVDA/VoiceOver/Orca reads chat messages.
