# Lipos vs Haily requirements: gap matrix

Source: `/mnt/d/haily/docs/lipos-gui/requirements.md` (Haily wants `haily-lipos` to replace Tauri +
WebView2). Lipos tree: `~/lipos` at `64a3b62` (PR #3 merged). Full evidence per item:
`research/TextScout.md`, `research/CoreScout.md`, `research/HostScout.md` (code read, nothing run).

| Req | Status | What exists | Main gap |
|---|---|---|---|
| P0-1 shaping/fallback/emoji | missing (NFC/NFD: have) | per-char glyphs, legacy `kern`, `Fonts::add_fallback`/`resolve` (`lipos-text/src/run.rs:91`, `fonts.rs:206`); OS UI font + Inter only (`lipos-winit/src/system_font.rs:24`) | no GSUB/GPOS, no ZWJ/flags, no emoji/CJK system fonts, TTC index 0 only, coverage-only glyph cache (no colour), ASCII-space wrap (no UAX#14) |
| P0-2 select/copy read-only | missing (TextEdit only) | crate-private `Editor` + `text_edit_view::View`; arboard text clipboard | RichText/Markdown not focusable/selectable; no triple click; no cross-node selection; no copy hook |
| P0-3 GFM + append | partial | in-house line parser (`widgets/markdown/parse.rs`), links + `on_link`, incremental *layout* (head/tail diff) | tables, task lists, strike, autolinks, images, ordered/nested lists, paragraph joins, mono code, highlighter hook, block source ranges, append API (full reparse today), streaming bench |
| P0-4 virtual list | partial | `ListView` (caller heights, O(n) prefix sums), `VirtualListView` (fixed height, index slots, rebuilds all slots per row scrolled) | keyed lazy-measured heights, Fenwick offsets, anchor (prepend), stick-to-bottom, scroll_to_key, pixel deltas (`input.rs:104` converts px→lines), smooth scroll; whole-tree `resubscribe`/`refresh_focus` per scroll tick; size change ⇒ full layout + full repaint |
| P0-5 windows | partial | `Embedded` per window + `examples/two_windows.rs`; per-window DPI | runtime open/close API, frameless, drag/resize, shadow, Win11 snap (`WM_NCHITTEST`, needs Win32 subclass), min/max, geometry save/restore, Wayland CI |
| P0-6 images/texture | partial | `Bitmap` (Arc, immutable, id), PNG/JPEG (zune), bilinear + ≤4-tap box | WebP, GIF, mipmaps, in-place texture with stable id + version, fit modes, soak test |
| P0-7 OS integration | partial | text clipboard (arboard, `image-data` off) | dialogs (rfd), clipboard image, file DnD events, open URL |
| P0-8 webview | missing | — | `wry` window, HTML/dir loading, CSP, nav block, IPC bridge, release check |
| P1-9 paint | partial | rounded clip, `(1−t)²` shadow, linear gradient, subtree opacity (clip-area snapshot) | radial gradient (`Paint` not non_exhaustive), transforms (needs real offscreen layers + inverse hit test) |
| P1-10 interaction | partial | context menu, tooltip (500 ms fixed), popup flip, Tab traversal, focus ring, `Animated<T>` | window shortcuts (keys only reach focus chain), mnemonics, focus-visible, popup follows anchor, `Lerp` for geometry |
| P1-11 theme | have (one gap) | Theme/Look/Design, runtime switching | content-only font size: `RichText` has none, `Markdown::font_scale` not reactive, `font_size_body` unread |
| P1-12 GPU | missing | design note `docs/canvas-gpu-mapping.md` only; softbuffer path converts BGRA→0RGB per pixel, full copy when buffer age ≠ 1 | GPU present; "wgpu phase 1/4" in the requirements refers to old Cellos ViUI plans, not Lipos |
| P1-13 parity | partial | CI smoke on ubuntu (Xvfb), windows, macOS arm; IME preedit/commit wired | Wayland + Intel mac never run; `embedded.rs:176` IME gating may drop Unikey/EVKey/XIM input; Wayland clipboard needs arboard `wayland-data-control` |
| P2-14 a11y | missing | — | AccessKit roles/names, stable node ids (NodePath slot indices are unstable in virtual lists) |
| P2-15 headless | partial | `testing::Harness` (size + scale, click/hover/type/press, raw BGRA, FNV goldens) | PNG output, scroll/drag helpers, image diff |
| P2-16 async | partial | `App::channel` (unbounded mpsc, waker per send, drains all per tick) | bounded/latest/batch channels, wake once per frame, tokio example, 1000 ev/s test |

## Binding constraints
- `lipos`, `lipos-raster`, `lipos-text`, `lipos-fonts`: `no_std` + alloc, `#![forbid(unsafe_code)]`; Cellos builds them for `riscv64gc-unknown-none-elf`. OS services enter core only as `Platform` default methods / `#[non_exhaustive]` events with alloc types.
- `lipos-winit` allows `unsafe` (macOS appearance already uses it).
- `deny.toml`: permissive licences, no unknown sources, unmaintained = error, `multiple-versions = "warn"`.
- Crate facts checked in `~/.cargo/registry`: `rustybuzz 0.20.1` (no_std, `ttf-parser` = 0.25.1, same as ab_glyph's), `unicode-linebreak 0.1.5` and `unicode-segmentation` (no_std), `pulldown-cmark 0.13` (std only → dev-only oracle), `image-webp 0.2` (std only), `gif 0.14`, `wry 0.57`, `rfd 0.16`. `ttf-parser` exposes `glyph_raster_image` (CBDT/sbix) and COLR v0/v1 painting.
- Goldens are FNV hashes of BGRA frames (`examples/tests/*.frames`, `lipos-designs/tests/designs.frames`); text changes re-bless them. System fonts make goldens machine-dependent: tests use bundled fonts only.
- Every Lipos change ships as a dxsl-org/lipos PR, then a Cellos sync (gate `/tmp/cellos-gui-gate.sh`, pre-push lint).
