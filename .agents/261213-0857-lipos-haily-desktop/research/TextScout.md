I read the code but ran nothing: no builds, tests or benches. Claims marked [INFERENCE] are reasoned from the code and were not observed.

# Summary
- **Shaping:** there is no OpenType shaping. Each cluster is NFC-normalised and drawn as one glyph per character, using ab_glyph's `kern` table only (no GSUB/GPOS). Kerning is skipped across a font switch. No bidi (only level 0 is produced). `ShapedGlyph` already carries glyph id, font, cluster and level, so a rustybuzz shaper could fill the same struct.
- **Fallback:** it is per-character, through an ordered list `Fonts::add_fallback`. `resolve()` returns the first font with a non-zero glyph id. `lipos-winit` loads only the OS UI font (one regular face plus semibold) and adds Inter as the only fallback. No emoji or CJK system fonts are loaded and there is no per-character system lookup, so CJK and emoji show as tofu.
- **Colour glyphs:** impossible today. `GlyphAtlas` caches 1-byte coverage from `outline_glyph`, and `draw_run` blends one flat colour. There is no COLR/CBDT/sbix path. The canvas does have `draw_bitmap(dest, &Bitmap)` (BGRA), which a colour-glyph path could reuse.
- **Selection:** only in `TextEdit` (it has a `read_only` mode), through a `pub(crate) Editor` holding anchor/cursor plus `View` geometry. `RichText`, `Markdown` and `Text` have no selection, focus or copy. `Platform::set_clipboard_text` exists end to end (arboard in winit). There is no triple-click event (`Event::DoubleClick` only), no cross-widget selection model and no copy hook.
- **Markdown:** the parser is in-house (~200 lines, line-based, not pulldown-cmark). It has a small subset: no tables, task lists, strikethrough, autolinks, images, ordered lists or paragraph continuation. There is no append API: every source change runs a full `parse(source)`. Layout is incremental (head/tail block diff); parsing is not. There is no highlighter hook, and code blocks draw in the default UI font, not mono.
- **Content font size:** partial. `Markdown::font_scale(f32)` exists, `RichText` has no size knob, and the `Theme::font_size_body/heading` tokens are defined but never read by any widget.

# Report (per requirement)

## P0-1 Shaping / fallback / emoji / NFC-NFD / CJK

| Item | Status | Evidence | Gap |
|---|---|---|---|
| OpenType shaping GSUB/GPOS | **missing** | `lipos-text/src/run.rs:91-129` `Fonts::each_glyph`: splits clusters at non-combining marks, `normalized_chars` (NFC), `resolve(c)` per char, `glyph_kerning` (ab_glyph `kern_unscaled`, legacy kern only). Doc at `run.rs:5-9` says full shaping is meant to come later without changing `TextRun`. | No rustybuzz, no ligatures or mark positioning (GPOS), no ZWJ sequences, no bidi. `ShapedGlyph.y` is always 0. |
| Glyph id model | have (ready) | `ShapedGlyph{glyph:u16, font:FontId, x, y, cluster:u32}`, `TextRun{glyphs, px, width, ascent, line_height, level}` (`run.rs:18-49`). `TextRun::boundaries` turns clusters into caret stops. | A colour glyph needs a "bitmap/colour" flag or a separate rendering path. |
| System font fallback chain | **partial** | `Fonts::add_fallback` / `resolve` (`fonts.rs:206-213, 233-245`). `lipos-winit/src/system_font.rs:24-46` `system_fonts()` puts the OS UI font at `FontId::UI`/`UI_SEMIBOLD` and registers Inter as the **only** fallback. Windows tries `SegUIVar.ttf`/`segoeui.ttf`, macOS `SFNS.ttf`, Linux uses the portal `font-name` plus `fontdb` (`system_font.rs:76-176`). | No Segoe UI Emoji / Apple Color Emoji / Noto CJK / MS YaHei / Meiryo etc. No coverage lookup per character through fontconfig/fontdb, no lazy loading of fallbacks. Only face index 0 is read, so `.ttc` collections are skipped (`system_font.rs:157-160`); msyh.ttc and PingFang are TTCs. `ab_glyph`'s `FontRef::try_from_slice` reads index 0 only (`font_atlas.rs:105`); `try_from_slice_and_index` is not used. |
| Colour emoji COLRv0 / CBDT / sbix | **missing** | `font_atlas.rs:146-200` `rasterize_glyph` gives coverage `Vec<u8>` only. `run.rs:132-196` `draw_run` blends one `color`. Canvas trait `draw_text_run(origin, run, color, fonts)` (`canvas.rs:167`). `draw_bitmap(dest,&Bitmap)` exists (`canvas.rs:171`, `canvas/framebuffer.rs:181`). | Need colour glyph decoding: ttf-parser (under ab_glyph) exposes `glyph_raster_image` (CBDT/sbix PNG) and COLR. PNG decoding needs `zune-png`, which sits behind core's `image-decode` feature. Also needs an RGBA glyph cache and a BGRA blit in `draw_run`. Flags and skin tones need ZWJ/VS16/regional-indicator clustering plus GSUB (a shaper). |
| NFC = NFD Vietnamese | **have** | `typography.rs:13` `normalized_chars = text.nfc()`. Clusters keep marks with their base (`run.rs:101-106`). Tests: `run_tests.rs:42` `decomposed_vietnamese_shapes_measures_and_paints_identically`, `:74` `clusters_keep_combining_marks_with_their_base`; `font_context.rs` tests `cursor_boundaries_match_nfc_advances_without_splitting_vietnamese_marks` and `canvas_text_is_normalized_antialiased_clipped_and_bgra`. | Works only because Inter has precomposed glyphs. NFD sequences that do not compose (or a system font lacking a precomposed glyph) fall back to unpositioned marks, which need GPOS mark-to-base. `TextEdit` keeps source offsets through `cluster`, OK. |
| `"Đã xong 🔥 👨‍💻"` = 2 colour emoji | **missing** | — | `👨‍💻` would draw 3 glyphs (man, ZWJ, laptop), each falling back separately and coming out tofu or monochrome. |
| CJK via fallback | **missing** | The mechanism exists (`resolve`) but no CJK font is loaded. | Also wrapping: `widgets/text/wrap.rs:72-107` breaks only at ASCII `' '`/`'\n'`, and `lipos-text/src/layout.rs:107-141` breaks after spaces or mid-word at overflow. There is no UAX#14 line breaking, so CJK runs wrap only through the overflow fallback in `layout.rs`, and `RichText` wrap never splits a CJK "word" (it overflows the row). |

**Extension points and constraints**
- **Shaping:** `lipos-text` is `#![cfg_attr(not(test), no_std)]` + `forbid(unsafe_code)` (`lipos-text/src/lib.rs:8-9`). rustybuzz is no_std-capable and pure Rust (MIT), so it passes the `deny.toml` license allow-list.
  - Its ttf-parser is the same crate as ab_glyph's. `deny.toml` already ignores RUSTSEC-2026-0192 for ttf-parser and says "migration to skrifa is a separate task". Expect `multiple-versions = "warn"` if the ttf-parser versions differ.
  - Replace `Fonts::each_glyph` (`run.rs:91`) with itemisation (font-run segmentation from `resolve`) followed by a shape call per run. `measure` and `shape_spaced` both go through `each_glyph`.
  - `Fonts::advance/kerning` are public per-character APIs (`fonts.rs:262-280`). With real shaping they become inexact; check their callers.
- **Fallback discovery:** std-only, so it belongs in `lipos-winit/src/system_font.rs` (fontdb is already a dependency, but only on Linux behind the `system-appearance` feature). Windows and macOS have no fontdb dependency today; they would need fontdb on all targets, or extra files by path (`seguiemj.ttf`, `msyh.ttc`, `Apple Color Emoji.ttc`, `PingFang.ttc`).
  - Core `Fonts` needs: (a) TTC index support, `GlyphAtlas::from_static_index`; (b) a lazy, coverage-keyed fallback (a closure or trait `FallbackSource` that `Fonts` asks on a miss). It must stay no_std, using only `RefCell` interior mutability, as `Entry.atlas` already does.
- **Colour:**
  - `font_atlas.rs`: add a cached RGBA variant. The budget is `MAX_CACHED_GLYPHS=512` and `MAX_CACHE_BYTES=256KiB`, and the whole cache is cleared on overflow. Colour emoji bitmaps (CBDT strikes are 136 px) will blow this budget; it needs raising or a separate budget.
  - `run.rs::draw_run`: add a BGRA blit.
  - `canvas/scaled.rs:116` `draw_text_run` must also handle it.
  - `MAX_FONT_PX=128` (`font_atlas.rs:56`).
- **Tests:** unit tests sit in `lipos-text/src/run_tests.rs` and `layout_tests.rs`; golden frames are in `examples/tests/*.frames` and `libs/lipos-designs/tests/designs.frames`. System fonts make goldens machine-dependent, so they need bundled test fonts.

## P0-2 Select + copy in read-only RichText/Markdown

| Item | Status | Evidence | Gap |
|---|---|---|---|
| Selection state machine | **have (in TextEdit only)** | `widgets/editor.rs:47-149` `pub(crate) struct Editor{cursor, anchor,…}`: `selection()`, `has_selection()`, `selected(text)`, `move_to(text,pos,extend)`, `motion(text, Motion, extend)` (Left/Right/WordLeft/WordRight/LineStart/LineEnd/Start/End), `select_all`, `select_word_at`. Grapheme handling uses `is_combining_mark`. | Crate-private. Works on one `&str`; RichText spans and markdown blocks would need a flattened text with offset mapping. No `select_paragraph`/line selection. Word segmentation is `is_alphanumeric`, not UAX#29. |
| Geometry / hit testing | have (TextEdit) | `widgets/text_edit_view.rs`: `View{layout, stops: Vec<Vec<(usize,f32)>>}`, `hit(Point)`, `hit_in_line`, `locate`, `caret`, `spans(sel)->Vec<(row,x0,x1)>`. Selection paint at `text_edit.rs:395-397`. | Built on `TextLayout` (a single style). RichText uses its own `Wrapped{words: Vec<Word{span,start,end,rect,size_px,font}>}` (`widgets/text/wrap.rs:20-35`), which has rects per word but no stops inside words. Hit testing inside a word needs `TextRun::boundaries` on that word. |
| Mouse drag / double / triple click | partial | `text_edit_keys.rs:52-77`: `MousePress` → `move_to`, `MouseMove` while `dragging` → extend, `DoubleClick` → `select_word_at`. `app_input.rs:13-40` `Clicks` (500 ms, 4 px slop) emits `Event::DoubleClick{pos}` (`event.rs:183`). | No triple-click event (needs a click count in `Clicks`/`Event`). RichText/Markdown `event()` handles links only (`rich_text.rs:155-175`, `markdown/view.rs:171-190`). |
| Shift+arrows, Ctrl+A when focused | partial (TextEdit) | `text_edit_keys.rs` key handling. `Node::is_focusable` at `node.rs:149`. | RichText/Markdown are not focusable and have no key handling. |
| Cross-widget selection | **missing** | — | No document-level selection model. Each widget owns its own state, and `App` has no concept of a selection spanning nodes. Needs: a shared `SelectionScope` (e.g. a container widget, or an `App` service like `Platform`) that orders participating text nodes and turns pointer positions into (node, offset). Each text node must expose `hit(pos)->offset`, `text_in(range)->String` and `paint_selection(range)`. [INFERENCE] `MouseMove` reaches nodes that are not under the cursor (TextEdit relies on a `dragging` flag), so a drag that leaves a node can be tracked. |
| Ctrl+C plain text + app hook | partial | `Platform::set_clipboard_text(&str)` / `clipboard_text()` (`platform.rs:14-28`). `lipos-winit/src/platform.rs:14-40` uses arboard. TextEdit copies at `text_edit_keys.rs:181-184`. | No copy hook (`on_copy(selection) -> Option<String>`) and no multi-format clipboard (text only, no HTML/markdown MIME). Markdown would need to keep source byte ranges per block to give "markdown gốc" (the original markdown source) to the hook; `MarkdownBlock` drops them today. |

**Extension point:** promote `Editor`'s selection part, or a new `widgets/text/selection.rs`, in core (no_std OK). Add a `Selectable` capability on `Node`, or a container `SelectableArea` that owns the anchor and focus across children. Tests should follow `text_edit_tests.rs:96 selection_clipboard_and_undo_through_the_app` (it uses `ui.app().platform_clipboard()`).

## P0-3 GFM Markdown + incremental append

Parser: `widgets/markdown/parse.rs` (own code, ported from v1, single forward scan, `MAX_LIST_INDENT=16`). Blocks: `Heading{level,text}`, `Paragraph{spans}`, `CodeBlock{lang,lines}`, `ListItem{indent,bullet,spans}`, `Blockquote{spans}`, `Rule` (`parse.rs:20-41`). Inlines: `` `code` ``, `**bold**`, `*italic*`, `[label](url)` (`parse.rs:45-97`).

| Item | Status | Evidence / Gap |
|---|---|---|
| Tables | missing | No block type, no grid layout in markdown. A core `widgets/table.rs` exists but is a separate widget. |
| Task lists | missing | `- [ ]` parses as a list item with literal text. |
| Strikethrough | missing | `TextSpan` has no `strike` field (`text/span.rs:14-33`); paint draws only the link underline (`wrap.rs:160-164`). |
| Autolinks | missing | Bare URLs and `<url>` are not detected. |
| Links clickable + callback | **have** | `Markdown::on_link(Fn(&str))` (`markdown/view.rs:131`). `link_in` (`block_layout.rs:174`), `link_press` press/release matching (`widgets/text/link.rs`). Test: `markdown_tests.rs:174`. No hover cursor confirmed [INFERENCE]. Headings are a plain `String`, so links/bold inside headings are not parsed (`parse.rs:142-148`, painted through `draw_text_at_size`). |
| Inline images via `Image` | missing | `![]()` parses as `!` + link. `Image::new(Value<Option<Bitmap>>)` (`widgets/image.rs:38`) and `Canvas::draw_bitmap` exist; decoding is behind the `image-decode` feature. Needs a span or block variant plus an app image resolver (URL → Bitmap), since the core has no network. |
| Blockquote | partial | Single line only, `"> "` prefix (`parse.rs:149`). No nesting, no block content inside quotes. |
| Nested lists | partial | `-`/`*` with indent/2 levels. No ordered lists (`1.`), no `+`, no continuation lines or paragraphs inside items. Every line is its own block; consecutive paragraph lines are **not** joined (`parse.rs:170`). |
| Inline / fenced code | have (basic) | Inline code renders as a `button_normal` chip. Fences: only ```` ``` ````; `~~~` and indented code are not supported. Code lines are drawn through `cx.draw_text_at_size` → `FontContext::shape_at`, which uses the **default UI font, not MONO** (`markdown/paint.rs:79`, `font_context.rs:134`). No horizontal scroll; long lines overflow (no clip push seen [INFERENCE]). |
| Highlighter hook `(lang,text)->Vec<(range,style)>` | missing | `CodeBlock{lang, lines}` keeps `lang`, but paint draws each line in one colour. The hook goes on `Markdown` (a builder like `on_link`), stored as `Rc<dyn Fn(&str,&str)->Vec<(Range<usize>,Style)>>`. Results should be cached per block (the block-equality diff in `relayout` gives a natural cache key). syntect is std-only, which is fine since it would be supplied by the app. |
| Append API reparsing only the open last block | **missing** | `Markdown::new(impl Into<Value<String>>)` only. `Doc::update` calls `parse(source)` over the **entire** source on any change (`markdown/view.rs:44-71`). Layout is incremental: `relayout` diffs the unchanged head/tail blocks with `PartialEq` and lays out only the middle (`block_layout.rs:116-170`), counted by `wraps`. But every append still: clones the source signal String (the app has to rebuild it), parses fully (O(n)), and compares blocks O(n). `MarkdownBlock` has no source ranges, so "last open block" cannot be found. |
| Perf <1 ms/append on 20 KB | unknown | Bench `app_runner_bench_markdown.rs`: 5 000 blocks in `ScrollArea` on 1280×800, scenarios "M1 edit one block" (`source.set(document(..))`, so a full reparse) and "M2 scroll". Run with `cargo test --release -p lipos --target x86_64-unknown-linux-gnu -- --ignored --nocapture bench_markdown`. No streaming-append scenario. [INFERENCE] A 20 KB reparse itself is probably sub-ms, but layout of the open last block reshapes every word, and paint reshapes every visible word every frame (see below). |

**Extension point**
- `widgets/markdown/parse.rs`: add GFM and keep a `Range<usize>` per block. Add an `IncrementalParser{closed: Vec<MarkdownBlock>, open_from: usize}` and a `Markdown::append(&str)` / `MarkdownSource` handle that re-parses `source[open_from..]` only.
- `Doc` already supports reuse of the head: appending changes only the tail, so `relayout` reuses everything before it. The `PartialEq` head scan is O(blocks) and could be skipped with an explicit "first dirty block" index.
- Determinism: "final result equals one-shot parse" can be checked against `parse()`. Existing tests in `markdown_tests.rs` (`editing_one_block_lays_out_only_that_block`, `hostile_input_stays_bounded`) are the pattern; the bench file is the place for a streaming scenario.
- If pulldown-cmark is chosen instead (MIT, supports no_std through `default-features=false` + `hashbrown`? verify), the license passes `deny.toml`. Its incremental story is nil, so a re-parse of the last block would still be custom.

## P1-11 Content font size separate from chrome

| Item | Status | Evidence | Gap |
|---|---|---|---|
| Runtime app font size | have | `App::set_font_size(px)` / `font_size()` (`app_runner.rs:279-292`) → `FontContext::set_size_px`. `set_text_scale` for the OS text-size preference (`font_context.rs:37`, `app_runner.rs:175,360`). | Global: it changes chrome too. |
| Content-only size | partial | `Markdown::font_scale(f32)`, relative to the app size (`markdown/view.rs:123`, applied at `:157`). `TextSpan::size(px)` per span. `TextStyle.size` / `Text::font_size` per widget. | `RichText` has no widget-level size: it uses `cx.font.size_px()` (`rich_text.rs:127`). `font_scale` is a plain `f32`, not a `Value<f32>`/signal, so a runtime change needs a rebuild. `Theme::font_size_body/heading` (`theme.rs:83-90`, default 0 = inherit) are **never read** by any widget. Fix: a reactive `Value<f32>` size on RichText and Markdown (the caches already key on `px`, so a change triggers relayout), or a scoped "content typography" token. |

# Architecture facts affecting sequencing
- **Text pipeline:** `Fonts` (lipos-text, no_std) → `FontContext` (core, owns `Fonts` plus default font, size and text scale) → `LayoutCx`/`RenderCtx.font` → `Canvas::draw_text_run(origin, &TextRun, Color, &Fonts)` → `Fonts::draw_run` writes straight into BGRA (`canvas/framebuffer.rs:175-180`). Any shaper or colour-glyph change goes through `each_glyph` and `draw_run` alone. The GPU backend (P1-12) will need glyph ids, which the run model already provides.
- **No shaped-run cache:**
  - `RichText`/`Markdown` cache only word rects (`Wrapped`). `paint_words` calls `fonts.shape(text, font, px)` **per word per paint** (`wrap.rs:157`), and `wrap()` calls `fonts.measure` per word at layout.
  - `Text::paint` re-runs the full `fonts.layout` every paint (`plain_text.rs:239-242`).
  - Only glyph bitmaps are cached, in a bounded `BTreeMap` per font that is cleared wholesale on overflow.
  - Once rustybuzz is in (more expensive per call), a run cache becomes needed for the 1 ms streaming budget and for scrolling.
- **Word-based wrap:** `RichText` wrap measures words in isolation (split at ASCII space), so shaping and kerning across span or word boundaries are lost. That is acceptable for Latin, wrong for CJK and emoji ZWJ inside "words" (they stay intact only because there is no space). A shaped-paragraph layout with per-span font runs would replace `wrap.rs`, and selection geometry (P0-2) should be built on that same layout. **Sequence P0-1 shaping/layout → P0-2 selection → P0-3 GFM rendering**, so selection and markdown are not built twice.
- **Rendering of rich content:** RichText and Markdown render inline, inside one node; they are not child widgets. Inline images, tables and checkboxes need either sub-node hosting inside `Markdown` or new `Body` variants with custom paint.
- **Dependency policy:** `deny.toml` allows permissive licenses only (MIT/Apache/BSD/ISC/Zlib/Unicode-3.0/MPL-2.0, OFL only for `lipos-fonts`). Emoji fonts cannot be bundled unless OFL is extended (Noto Color Emoji is OFL, so an exception entry would be needed). Unmaintained advisories are denied, with the ttf-parser ignore already present.
- **Core features:** `std` (channel only), `image-decode` (zune PNG/JPEG), `svg`, `qr`, `macros`. A colour-emoji PNG path in `lipos-text` would need its own optional zune-png dependency, or the decoding has to move.

# Files
- `/home/dmin/lipos/libs/lipos-text/src/run.rs:18-196`: `ShapedGlyph`, `TextRun`, `shape`/`shape_spaced`/`each_glyph` (per-character, kern, fallback), `draw_run` (coverage blend).
- `/home/dmin/lipos/libs/lipos-text/src/fonts.rs`: `FontId` constants, `Fonts::new/with_faces/register/register_static/by_name/add_fallback/resolve/measure/advance/kerning`.
- `/home/dmin/lipos/libs/lipos-text/src/font_atlas.rs:52-276`: `GlyphAtlas` (ab_glyph `FontArc`, coverage cache, limits, `MAX_FONT_PX`).
- `/home/dmin/lipos/libs/lipos-text/src/layout.rs`: `LayoutOptions`, `TextLayout`, `Line`, space-based wrap and elide.
- `/home/dmin/lipos/libs/lipos-text/src/typography.rs`: NFC iterator, `is_combining_mark`.
- `/home/dmin/lipos/libs/lipos-text/src/run_tests.rs`: NFD/NFC, fallback and kerning tests.
- `/home/dmin/lipos/libs/lipos-fonts`: Inter (4 faces) and JetBrains Mono (2 faces), OFL.
- `/home/dmin/lipos/libs/lipos-winit/src/system_font.rs`: OS UI font discovery and the Inter fallback.
- `/home/dmin/lipos/libs/lipos-winit/src/platform.rs:14-40`: arboard clipboard.
- `/home/dmin/lipos/libs/lipos/src/text.rs`: re-exports, `TextStyle`/`FontFamily`/`FontWeight`.
- `/home/dmin/lipos/libs/lipos/src/font_context.rs`: `FontContext` (size, text scale, `cursor_positions`, `hit_position`).
- `/home/dmin/lipos/libs/lipos/src/render_ctx.rs`: `draw_text`/`draw_text_at_size` (default font)/`draw_run`.
- `/home/dmin/lipos/libs/lipos/src/canvas.rs:141-195`: `Canvas` trait (`draw_text_run`, `draw_bitmap`).
- `/home/dmin/lipos/libs/lipos/src/widgets/text/{span.rs,wrap.rs,rich_text.rs,link.rs}`: `TextSpan`, word wrap and paint, `RichText` (`on_link`, `line_spacing`, `color`).
- `/home/dmin/lipos/libs/lipos/src/widgets/markdown/{parse.rs,view.rs,block_layout.rs,paint.rs,markdown_tests.rs}`: parser, `Markdown` widget (`new`, `font_scale`, `on_link`), incremental layout, paint.
- `/home/dmin/lipos/libs/lipos/src/app_runner_bench_markdown.rs`: markdown bench (edit and scroll, no append).
- `/home/dmin/lipos/libs/lipos/src/widgets/editor.rs`: `Editor` selection, undo and motions (crate-private).
- `/home/dmin/lipos/libs/lipos/src/widgets/text_edit_view.rs`: `View` stops, hit, caret and selection spans.
- `/home/dmin/lipos/libs/lipos/src/widgets/text_edit_keys.rs:39-77,181-195`: mouse, double-click, copy and paste.
- `/home/dmin/lipos/libs/lipos/src/platform.rs`: `Platform` trait (text-only clipboard), `LocalPlatform`.
- `/home/dmin/lipos/libs/lipos/src/app_input.rs:13-40`: double-click detection only.
- `/home/dmin/lipos/libs/lipos/src/theme.rs:81-90`: unused `font_size_body/heading`.
- `/home/dmin/lipos/libs/lipos/src/app_runner.rs:279-292`: `App::set_font_size`/`font_size`.
- `/home/dmin/lipos/deny.toml`: license, advisory and ban policy.
- Golden frames: `/home/dmin/lipos/examples/tests/*.frames`, `/home/dmin/lipos/libs/lipos-designs/tests/designs.frames`.