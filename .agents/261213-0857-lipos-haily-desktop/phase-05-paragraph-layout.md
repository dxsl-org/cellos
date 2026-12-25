---
phase: 5
title: "Paragraph layout + content font size"
status: completed
priority: P1
effort: "6d"
dependencies: [2]
tier: thinking
checkpoint: false
---

# Phase 5: Paragraph layout + content font size

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D5 · [scout-report](./scout-report.md) P0-2, P1-11 · [TextScout](./research/TextScout.md) § Architecture facts, P1-11 · [CoreScout](./research/CoreScout.md) § P1-11 · [phase-outline](./research/phase-outline.md) § 5

## Overview
One shaped, multi-style paragraph layout (`lipos::text::Paragraph`) shared by RichText, Markdown and selection; reactive content font size scoped away from chrome.

## Key Insights
- RichText/Markdown wrap per word: `widgets/text/wrap.rs:21` `Word`, `:32` `Wrapped`, `:50` `wrap()` splits on ASCII space (`:71-81`), shaping per word per paint.
- `TextSpan` (`widgets/text/span.rs:16`): text, color, bg_color, bold, italic, code, size_px, link — no `strike`.
- `RichText` uses `cx.font.size_px()` (`rich_text.rs:120`); `Markdown::font_scale(f32)` (`markdown/view.rs:123`) not reactive; `Doc::update(source,width,px,..)` (`view.rs:43`).
- `Theme::font_size_body/heading` (`theme.rs:83,87`) are overridden by themes (`theme.rs:351,441`, `theme/system.rs:236`) but never read by widgets.
- `App::set_font_size` (`app_runner.rs:287`) is global.

## Requirements
- Functional: `Paragraph::new(&[StyledSpan], width, &Fonts, scale)` → shaped runs per style run → UAX#14 lines → positions; `hit(Point) -> TextPos`, `caret(TextPos) -> Rect`, `selection_rects(Range<TextPos>) -> Vec<Rect>`, `text_in(Range<TextPos>) -> String`; cached by `(width bits, scale bits, content version)`.
- RichText + Markdown layout/paint via `Paragraph`; `wrap.rs` deleted; `TextSpan::strike` (+ `TextSpan::strike()` builder).
- `RichText::font_size(Value<f32>)`; `Markdown::font_scale(impl Into<Value<f32>>)`; `TypographyScope` node overriding body size for a subtree in `LayoutCx`/`RenderCtx`.
- Decision: `Theme::font_size_body/heading` → read as default body/heading size by `TypographyScope`-less RichText/Markdown when non-zero (keeps tokens meaningful); delete is the fallback if lsp refs show conflicts.
- Non-functional: no_std; paint does not reshape (uses cached runs).

## Architecture
- `libs/lipos/src/text/paragraph.rs` (core, `text` module re-export): `TextPos = usize` (byte offset into concatenated span text); `Line { runs: Range<usize>, y, ascent, height, range }`; `PRun { span: u32, font, px, x, run: Rc<TextRun> }`. Line fill: walk break opportunities, accumulate shaped segments (shape per style run, then slice glyphs at cluster boundaries for breaks; reshape only the split segment).
- Kerning across words kept (style run shaped whole); CJK/emoji from phase 2/4.
- Paint: background/code chips, glyph runs, link underline, strike line.
- `TypographyScope { body: Value<f32>, child }`: pushes size into `LayoutCx.font`/`RenderCtx.font` via a saved/restored `FontContext::size_px` (no_std).
- Markdown `block_layout.rs` stores `Paragraph` per block instead of `Wrapped`.

## Assumptions
- **Claim:** `LayoutCx`/`RenderCtx` expose `font: &mut FontContext` so a scope can set/restore size. **Confidence:** medium. **How to verify:** read `libs/lipos/src/render_ctx.rs`, `layout_cx` definitions; `lsp` hover on `cx.font`.
- **Claim:** existing link press logic (`widgets/text/link.rs`, `block_layout.rs:160` `link_in`) can switch from word rects to `Paragraph` hit. **Confidence:** high. **How to verify:** `markdown_tests.rs:174` and `rich_text_tests.rs` still pass.
- **Claim:** `rich_text_tests.rs` covers wrap behaviour to rewrite onto Paragraph. **Confidence:** medium. **How to verify:** read file.
- **Refinement:** `TextPos` = flat byte offset (simplest for selection/source mapping); logged.

## Related Code Files
- Create: `libs/lipos/src/text/paragraph.rs`, `paragraph_tests.rs`, `libs/lipos/src/widgets/typography_scope.rs`
- Modify: `libs/lipos/src/text.rs`, `widgets/text/{rich_text.rs,span.rs,link.rs,rich_text_tests.rs}`, `widgets/markdown/{block_layout.rs,paint.rs,view.rs,markdown_tests.rs}`, `widgets/mod.rs`, `theme.rs` (doc), golden `.frames`
- Delete: `libs/lipos/src/widgets/text/wrap.rs`

## Implementation Steps
1. Branch `feat/paragraph`. Implement `Paragraph` + cache key + tests.
2. Port RichText layout/paint/link hit; add `strike`; `font_size(Value<f32>)` subscribes so change relayouts.
3. Port Markdown blocks (headings, paragraphs, list items, quotes; code lines stay as-is until phase 8) to Paragraph; reactive `font_scale`.
4. `TypographyScope`; Theme body/heading read (or delete; lsp refs first).
5. Delete `wrap.rs`; run `lsp` references to clear usages.
6. Re-bless markdown/richtext goldens after PNG review; checks; Cellos sync (`TextSpan` field add = struct literal break → CHANGELOG).

## Todo List
- [x] Paragraph (hit/caret/rects/text_in moved to phase 6, see log)
- [x] RichText port + strike + font_size
- [x] Markdown port + reactive font_scale
- [x] TypographyScope + theme tokens decision (not built, see log)
- [x] delete wrap.rs, goldens
- [x] PR #10 (merged 69c7afa), Cellos sync

## Success Criteria
- [x] hit/caret round trip, selection rects, text_in → phase 6 (where they are used).
- [x] `paragraph_tests::a_line_is_shaped_whole_so_kerning_crosses_words`.
- [x] `paragraph_tests::ideographs_break_inside_a_run_and_every_line_fits`, `a_word_wider_than_the_line_breaks_between_characters`, `a_hyphenated_word_breaks_after_the_hyphen`, `a_line_is_as_tall_as_its_tallest_span`.
- [x] `rich_text_tests::a_font_size_signal_lays_the_text_out_again` (asks for a layout; spans with their own size keep it).
- [x] `rich_text_tests::struck_text_draws_a_line_in_its_colour`.
- [x] `markdown_tests::editing_one_block_lays_out_only_that_block` still passes.
- [x] Goldens: only `features2/rich_text` and `themes` changed (code chips now on the text baseline), reviewed old/new PNG; `scripts/check.sh` OK.

## Risk Assessment
- Layout perf regression for long docs → per-block cache keeps work local; existing `bench_markdown` compared before/after (≤ +10%). Medium.
- Rollback: revert PR (restores wrap.rs). Breaks: `TextSpan` new field, `font_scale` signature → CHANGELOG + Cellos sync.

## Security Considerations
Hostile long spans: cap per-paragraph glyph count via existing hostile-input bounds (`markdown_tests.rs:151`).

## Next Steps
Phase 6 selection on Paragraph; phase 8 GFM rendering.

## Deviation Log
- Deviation: `Paragraph` is crate-private in `widgets/text/paragraph.rs` (+ `paragraph_paint.rs`), not `lipos::text::Paragraph`.
  Why: only RichText/Markdown/selection use it; no public API until needed. Impact: none public.
- Deviation: `hit`/`caret`/`selection_rects`/`text_in` written but moved to phase 6 (kept in `/tmp/paragraph_paint_full.rs` draft) — unused code fails `-D warnings` and has no caller yet.
- Deviation: no `TypographyScope` and `Theme::font_size_body/heading` left as is: `RichText::font_size(Value<f32>)` and reactive `Markdown::font_scale` cover the requirement (chat font size without touching chrome) with no new node type.
- Decision: lines break on UAX #14 over the spans' text taken end to end; each line's text is shaped once per span (cached runs; paint never shapes); runs share a baseline; a word wider than the line breaks between grapheme clusters; trailing spaces hang.
- Decision: `Markdown::font_scale(impl Into<Value<f32>>)` (an `f32` still works); a scale or size change asks for a layout.
- Surprise: run-text based tests (`unstyled_spans_resolve_colours_from_the_theme`, `paint_skips_blocks_outside_the_clip`) now see one run per span per line ("plain ", whole lines) instead of words.

## Evidence (after last edit)
- `cargo test -p lipos --lib`: all pass (5 new paragraph tests, 2 new rich text tests).
- `bench_markdown` interleaved (release, 1280×800): main 419–425 / 246–250 µs (edit one block / scroll), this branch 444 / 252 µs; append+tick p50 387 µs both — within the ±10 % budget.
- `scripts/check.sh` → OK (stable + 1.89).
