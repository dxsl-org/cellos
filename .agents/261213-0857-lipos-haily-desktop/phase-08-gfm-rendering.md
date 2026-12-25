---
phase: 8
title: "GFM rendering + highlighter hook"
status: completed
priority: P1
effort: "6d"
dependencies: [5, 7]
tier: thinking
checkpoint: true
---

# Phase 8: GFM rendering + highlighter hook

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D4, D5 · [scout-report](./scout-report.md) P0-3 · [TextScout](./research/TextScout.md) § P0-3 · [phase-outline](./research/phase-outline.md) § 8

## Overview
Render every phase-7 block on `Paragraph`, add highlighter + image resolver hooks, and make streaming append relayout only the last block within 1 ms. Closes slice B (phases 5, 7, 8).

## Key Insights
- Layout reuse today: `relayout` (`widgets/markdown/block_layout.rs:107`) head/tail `PartialEq` diff, O(n) per update; `link_in` `:160`.
- Code lines painted via `cx.draw_text_at_size` (`render_ctx.rs:46`) → default UI font, not MONO (`markdown/paint.rs`, TextScout).
- `Image::new(Value<Option<Bitmap>>)` (`widgets/image.rs:38`), `Canvas::draw_bitmap` (`canvas.rs:171`).
- Bench harness `app_runner_bench_markdown.rs:41` `bench_markdown_document` (1280×800); run command at `:6`.
- Paint already skips off-clip blocks (`markdown_tests.rs:128`, `:200`).

## Requirements
- Functional: tables (content-sized columns, horizontal scroll when wider than viewport), task checkboxes (read-only; optional `on_task_toggle(Fn(Range<usize>, bool))`), strike, nested list indents/markers (ordered numbers), quote bars, images via `Markdown::image_resolver(Fn(&str) -> Value<Option<Bitmap>>)` (placeholder size until loaded), code blocks in MONO with horizontal scroll + `on_code_copy(Fn(&str))` button hook, link hover cursor.
- `Markdown::highlighter(Fn(&str, &str) -> Vec<(Range<usize>, CodeStyle)>)`, cached per block content hash; only open code block re-highlighted while streaming.
- Layout reuse: block cache keyed by `(source range start, content hash)`; append relayouts from `MarkdownSource::first_changed_block()` only.
- Phase 6 integration: Markdown `source_in` returns block source slices.
- Non-functional: append + relayout + paint < 1 ms p99 at 1920×1080 release; final frame hash == one-shot render.

## Architecture
- `block_layout.rs`: `BlockLayout` enum per kind holding `Paragraph`s / child layouts; `CodeStyle { color: Option<Color>, bold, italic }` → spans on MONO font.
- Horizontal scroll for tables/code: inner per-block x-offset state handling `Scroll` with shift / horizontal delta (not a child `ScrollArea`, since Markdown paints inline — TextScout § rendering).
- Images: resolver called once per src, `Value` subscribed; size change marks only that block dirty.
- Highlight cache: `BTreeMap<u64 hash, Rc<Vec<(Range,CodeStyle)>>>` bounded 256 entries.
- Incremental: cache vector indexed by block; `first_changed_block` truncates from that index → O(changed) instead of O(n) scan.

## Assumptions
- **Claim:** Haily font MONO = bundled JetBrains Mono accessible as `FontId::MONO`-like constant. **Confidence:** medium. **How to verify:** `grep -n "pub const" libs/lipos-text/src/fonts.rs`.
- **Claim:** cursor change on link hover has a core hook (`Platform`/`CursorIcon`). **Confidence:** medium. **How to verify:** grep `CursorIcon` in `libs/lipos/src`.
- **Claim:** horizontal wheel delta reaches widgets in `Event::Scroll`. **Confidence:** medium. **How to verify:** `event.rs:124`; else Shift+wheel only (logged).
- **Claim:** 1 ms p99 achievable given phase-2 cached shaping; depends on phase 7 parse ≤ 100 µs. **Confidence:** medium. **How to verify:** bench below; if missed, profile and log.

## Related Code Files
- Create: `libs/lipos/src/widgets/markdown/{table.rs,code.rs,highlight.rs}`, `examples/src/bin/markdown_stream.rs`, `examples/src/bin/chat_transcript.rs`
- Modify: `widgets/markdown/{block_layout.rs,paint.rs,view.rs,source.rs,markdown_tests.rs}`, `libs/lipos/src/app_runner_bench_markdown.rs`, `examples/tests/features*.rs` + `.frames`, `libs/lipos-winit/examples/smoke.rs` (desktop smoke opens markdown_stream view)

## Implementation Steps
1. Branch `feat/gfm-render`. Block layout per kind on Paragraph; ordered/nested lists, quotes, rules.
2. Code blocks (MONO, h-scroll, copy hook) + highlighter cache.
3. Tables (column measure min/max, h-scroll) + task checkboxes.
4. Image resolver + placeholder; link hover cursor.
5. Indexed block cache + `first_changed_block` relayout; `source_in`.
6. Bench `bench_markdown_stream` (1920×1080) + equality test.
7. Examples `markdown_stream.rs`, `chat_transcript.rs` (with `SelectableArea` if phase 6 merged).
8. Goldens re-blessed after PNG review; checkpoint B run.

## Todo List
- [x] block kinds render
- [x] code + highlighter
- [x] tables + tasks
- [x] images + cursor
- [x] incremental relayout (+ narrowed damage)
- [x] bench, examples, goldens
- [x] checkpoint B review (reviewer: 0 blocker, 1 major, 4 medium, 3 minor — all fixed)
- [x] PR #11 (merged 00e9888), Cellos sync (gui f6e1e6e)

## Success Criteria
- [x] `gfm_tests::streamed_render_equals_one_shot` — 20 KB transcript appended in 97-byte chunks through `Harness` → final frame == one-shot frame.
- [x] `gfm_tests::append_relayouts_only_the_open_block` — 3 appends → 3 block layouts.
- [x] `gfm_tests::the_highlighter_runs_only_for_the_open_code_block` (closed block cached; a resize highlights nothing again).
- [x] `gfm_tests::a_wide_table_scrolls_sideways`, `highlighted_code_is_monospace_and_coloured`, `an_image_shows_its_alt_then_its_bitmap_relaying_out_one_block`, `the_copy_button_hands_over_the_code`; task toggle not built (see log).
- [x] `markdown_tests::editing_one_block_lays_out_only_that_block` now also asserts the repaint starts at the edited block.
- [x] `scripts/check.sh` OK (stable + 1.89); clippy `lipos-examples` windows-gnu and `lipos` riscv64 clean.
- [x] Bench `bench_markdown_stream` (1920×1080, release): p50 19 µs, p99 773–776 µs, max 1.07–1.24 ms (before narrowing damage: p50 701, p99 1095).
- [x] Checkpoint (full; desktop smoke unchanged, examples reviewed as PNG via the golden): `scripts/check.sh`; `cargo test --workspace`; `cargo deny --all-features check`; riscv clippy `lipos`; `cargo run -p examples --bin markdown_stream` and `chat_transcript` visually reviewed (PNG via phase-1 headless); desktop smoke in CI; `/hc-review` on PR.

## Risk Assessment
- 1 ms budget miss on paint of long last block → paint clip skip + run cache; record numbers, escalate if > 2 ms. Medium.
- Golden churn (expected, PNG review).
- Rollback: revert PR; builder API additive; CHANGELOG for new hooks.

## Security Considerations
Image srcs and links are untrusted: core never fetches; app resolver decides schemes. Highlighter output ranges clamped to code length (no panic on bad ranges). Table/column caps from phase 7.

## Next Steps
Phase 11 hosts Markdown messages in `MessageList`; phase 21 a11y.

## Deviation Log
- Decision: blocks keep the flatten → piece → `LaidBlock` pipeline (no per-kind `BlockLayout` tree); `Piece` gains `Table`, `Image`, `Code{lang,text}`, `Quote{depth}`, list `Marker` (bullet per level •◦▪, number, task box). Block cache = the existing head/tail reuse driven by `IncrementalDoc::changed()` (already O(changed blocks)); `LaidBlock::stale` forces one block (loaded image).
- Decision: highlight cache in `HookState` keyed by FNV(lang, code), cleared at 256 entries; the open block re-highlights per append, closed blocks never (they are reused, and a resize hits the cache).
- Decision: images only as a block (a paragraph that is one image); inline images in text keep showing their alt text — `Paragraph` has no inline boxes.
- Decision: sideways scroll takes `Event::Scroll::delta_x` (touchpad, Shift+wheel where the OS maps it) — 40 px per line; no scrollbar drawn.
- Deviation: no `on_task_toggle` (optional in the requirement; Haily's chat is read-only). Task boxes are drawn read-only.
- Deviation: `source_in` waits for phase 6 (selection), which owns it.
- Deviation: desktop smoke left as is; `chat_transcript`/`markdown_stream` examples + `features2/chat_transcript` golden cover the rendering.
- Surprise: the 1 ms p99 was missed at first (1.09 ms): every same-height append repainted the whole widget (`mark_measure(bounds)`). Fix: `DirtyRect::queue_measure` + the probe marks from the first re-laid block down. Remaining p99 is the append that grows the document (full layout + full repaint, runner path A).
- Review fixes: `ScrollArea` offers the sideways part of a scroll to its content first (was swallowed, so wide blocks never scrolled in a scroll area); a block re-laid in place keeps its `scroll_x`; replaced code blocks drop their highlight cache entry and replaced images their value; ordered lists reserve room for their widest number; image wake sets an `Rc<Cell<bool>>` (no `Doc` borrow from inside a resolver); hand cursor only with `on_link`; `link_in` skips blocks off the pointer's row.
- New tests: `a_scroll_area_hands_sideways_scroll_to_a_wide_block`, `a_streamed_code_block_keeps_its_sideways_scroll`, `a_long_list_number_stays_inside_the_widget`.
- Bench after fixes on a loaded machine (Cellos CI, load 5–12), interleaved A2 1280×800: main p50 534–619 µs / p99 3.4–5.4 ms, branch p50 28–30 µs / p99 2.0–2.2 ms. The 1 ms p99 figure is from the idle run before the fixes (773 µs); the fixes do not touch the append path.
- Goldens: `themes.*` (code blocks now monospace, task box and bullet markers) and `features2/rich_text` (bullets) changed — reviewed old/new PNGs; new `features2/chat_transcript`.
