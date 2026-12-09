# Phase 05: `rich_text` and `markdown` on v2 (checkpoint: slice C)

## Context Links
- [plan.md](plan.md) D2 (owner, 2026-12-08: port to v2, written after the architecture is complete)
- v1 source to port: `gui/libs/viui/src/widgets/{rich_text.rs, markdown.rs}` at gui commit **`dd8417c`**
  (`git -C gui show dd8417c:libs/viui/src/widgets/markdown.rs`)
- Phase 02 (text re-measure, incremental relayout), 03 (builder, `Value<T>`), 04 (`.vi` parity table)

## Overview
Rewrite the two v1-only widgets as `ViNode` widgets once phases 01–04 have fixed the widget model, the builder and
the DSL. Both get all three ways of use: builder functions, `.vi` elements, and the same pixels as the
`canvas()`/direct-draw text primitives.

## Key Insights
- The v1 code splits into **pure parsing** and **v1 rendering**:
  - parsing: `TextSpan` constructors, `MarkdownView::parse`, `parse_inlines`, `MarkdownBlock`;
  - rendering: `ViWidget` layout/paint through `PaintCx`.
  The parsing and the 7 v1 tests (`test_markdown_inline_parsing`, `test_markdown_block_parsing`,
  `test_text_span_constructors`, `test_rich_text_wrapping`, theme-colour tests) carry over; layout and paint are
  rewritten for `ViNode` + `RenderCtx`.
- Wrapping depends on width. After phase 02, a content change that keeps the same size must repaint only, and a size
  change must re-lay out only the affected branch. These widgets must follow that rule, not trigger a full layout.
- Long documents: paint must cull blocks outside the clip (the phase 02 rule), and layout should cache line breaks
  per block so that changing one block does not re-wrap the rest.

## Requirements
- `node_widgets/rich_text.rs`:
  - `RichText` over `Value<Vec<TextSpan>>`;
  - `TextSpan` with plain/bold/italic/code/link and colour/bg/size;
  - wrapping, line spacing, a theme default colour;
  - `.on_link(|url| ..)` when the pointer hits a link span.
- `node_widgets/markdown.rs`:
  - `Markdown` over `Value<String>`;
  - blocks: heading, paragraph, list, code, quote, rule (as in v1);
  - inline spans via `RichText`;
  - `.font_scale(f)`, `.on_link(..)`.
- Builder: `rich_text(spans)`, `markdown(src)` in `viui::prelude` with the phase 03 modifiers.
- `.vi`: `RichText { spans: ...; }` and `Markdown { text: root.doc; }`, added to the phase 04 parity table and
  snapshot fixtures.
- Each new file stays under 200 lines: split parser, layout and paint into submodules.

## Architecture
- `node_widgets/text/` holds `span.rs` (`TextSpan`), `wrap.rs` (line breaking with a per-block cache) and
  `rich_text.rs`.
- `node_widgets/markdown/` holds `parse.rs` (ported, pure), `block_layout.rs` and `markdown.rs`.
- Text measuring goes through `font_context`, as other v2 text does. Nothing new in `ostd`.

## Related Code Files
- New: `gui/libs/viui/src/node_widgets/text/*`, `gui/libs/viui/src/node_widgets/markdown/*`
- Edit: `gui/libs/viui/src/{prelude.rs, build/widgets_fn.rs}`, `gui/tools/vi-compiler/src/` (element mapping and
  fixtures)

## Implementation Steps
1. Port the pure parsers and their tests from the recorded commit (tests first, red to green).
2. `RichText`: layout with cached wrap, paint, link hit-test; tests for wrapping, theme colours and link callback.
3. `Markdown` on `RichText`: block layout, culling; tests that changing one block relays out only that block.
4. Builder functions, then `.vi` elements, plus parity and snapshot entries.
5. Add a bench row to the phase 02 bench: a 5 000-line markdown document with one block edited, and scrolling.
6. Checkpoint.

## Todo List
- [x] port parsers + tests
- [x] RichText node
- [x] Markdown node
- [x] builder + `.vi`
- [x] bench row
- [x] checkpoint

## Success Criteria
- Host tests:
  - the ported v1 parser tests pass unchanged in meaning;
  - new tests for wrapping, links, per-block relayout and culling;
  - `.vi` snapshot and parity tests include both elements.
- Bench: editing one block in a 5 000-line document does not re-wrap the other blocks (layout call count via test
  hook); scrolling stays within the phase 02 S4 budget.
- **Checkpoint:**
  - host tests for viui + vi-compiler;
  - clippy for the gui workspace on rv64;
  - lane `viui-managed-surface`;
  - an independent review of phase 05.

## Risk Assessment
- Medium-low. These are new widgets with no existing consumers, so nothing can regress for the apps.
- Risk: the wrap cache gets stale when the width or font scale changes. Mitigation: key the cache by width,
  font scale and theme; add a test that changes the width.
- Rollback: revert. No other phase depends on 05.

## Security Considerations
- Markdown is untrusted input when an app renders a document. The parser must be bounded:
  - no recursion without a depth limit (nested lists or quotes);
  - no quadratic scans on long lines.
  Add tests with deep nesting and a 1 MB single line. Links are only reported to `.on_link`; the widget never opens
  anything.

## Next Steps
Next plan: split viUI out of Cellos (see `.agents/reports/research-261208-1738-viui-standalone-cross-platform.md`).

## Results (2026-12-09)
- `node_widgets/text/`:
  - `span.rs`: `TextSpan`; modifiers renamed to the phase 03 style: `.color`, `.background`, `.size`.
  - `wrap.rs`: linear word wrapping. Words refer to their span by byte range instead of copying text. Every font
    size goes through `font_px`, which keeps it in (0, 128]. Paint culls words, chips included, against the clip.
  - `link.rs`: link hit-test and click handling.
  - `rich_text.rs`: `RichText`, with a wrap cache keyed by width and font size. A `Measure` probe re-wraps
    changed spans: when the size is the same it is a repaint, otherwise a relayout.
- `node_widgets/markdown/`:
  - `parse.rs`: the ported v1 parser. Single pass, no recursion; list indent capped at 16; empty inline markers
    make no span.
  - `block_layout.rs`: each block is laid out relative to itself; after an edit the unchanged head and tail
    blocks are reused, not laid out again.
  - `paint.rs`: culls whole blocks, and code-block lines, against the clip.
  - `view.rs`: `Markdown`, with `.font_scale` and `.on_link`.
- Builder `rich_text(spans)` / `markdown(source)` and `TextSpan` are in `viui::prelude`. New constant
  `Value<Vec<TextSpan>>`, new `Rect::offset`.
- `.vi`: `RichText { spans: f; line_spacing; color; }` emits `ui::rich_text(super::f())`.
  `Markdown { text: self.doc; font_scale; }` emits `ui::markdown(&doc)`. Both are in the parity table, and both are
  in the `widgets.vi` snapshot that viui compiles.
- Bench `app_runner_bench_markdown.rs`: 5 000 blocks in a `ScrollArea`, 1280×800, release build. The machine was
  shared with other jobs (load around 7), so times vary:

  | scenario | median µs | layouts/tick | blocks laid out/tick |
  |---|---|---|---|
  | M1 edit one block (same height) | 2 693 – 4 825 | 0 | 1 |
  | M2 scroll | 828 – 1 249 | 1 | 0 |

  M1 is spent re-parsing and comparing 5 000 blocks; no other block is re-wrapped. M2 relays out with every block
  reused and repaints the viewport.
- Review (independent `haily-reviewer`): verdict BLOCKED on one High, fixed here together with the Medium and Low
  findings:
  - High: a link handler that changed the text panicked (RefCell borrow held across `on_link`). Fixed: the URL is
    copied out before the handler runs. Tests `a_link_handler_may_replace_the_spans` and
    `a_link_handler_may_replace_the_document`.
  - Medium: code-block lines are culled per line (`a_long_code_block_paints_only_visible_lines`). Empty inline
    markers make no spans. The builder doc no longer calls untrusted sources "safe"; it says memory grows with the
    document.
  - Low:
    - links fire on a left release over the pressed link (pressing a link and releasing elsewhere cancels);
    - chip culling uses the inflated rect;
    - a row grows only for words placed on it;
    - `.vi` `RichText` reports a missing `spans` or a property used as `spans`.
- Checks after the last edit:
  - host tests viui + compositor + activator: 107 + 90 + 12 passed (2 ignored: the benches);
  - vi-compiler: 18 + 22 + 15 + 12 + 5 passed;
  - clippy gui workspace rv64 `-D warnings`: clean; clippy `-p viui --features gles2`: clean;
  - lane `viui-managed-surface` on the final tree: passed. It ran in a clean worktree of `origin/main` with this gui
    copied in, `CELLOS_PYTHON=off`.

### Deviations
- File layout: the parser keeps one file. `text/link.rs` and `markdown/paint.rs` exist to keep each file under 200
  lines. There is no `build/widgets_fn.rs`; the functions live in `build.rs` like the other builders.
- Bold and italic draw like plain text, as in v1: the bundled font has one weight.
- A heading does not wrap (v1 behaviour).
- `.vi` has no span type, so `RichText` takes its spans from a Rust function.
- `on_link` is not available from `.vi` (no callback for it); set it in Rust.
- No source-size cap in `Markdown`: callers cap untrusted documents (documented in the builder and the guide).
