---
phase: 7
title: "GFM parser + incremental append"
status: completed
priority: P1
effort: "6d"
dependencies: []
tier: thinking
checkpoint: false
---

# Phase 7: GFM parser + incremental append

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D4 · [scout-report](./scout-report.md) P0-3 · [TextScout](./research/TextScout.md) § P0-3 · [phase-outline](./research/phase-outline.md) § 7

## Overview
Rewrite the in-house markdown parser to GFM with per-block source ranges and an append API that reparses only the open tail. Parser-only; rendering is phase 8.

## Key Insights
- `widgets/markdown/parse.rs`: `MarkdownBlock` (`:19`), `parse_inlines` (`:44`), `parse` (`:104`, line-based), `parse_line` (`:131`), `MAX_LIST_INDENT=16` (`:15`). No ranges, no paragraph joins, headings plain `String`.
- `Doc::update` reparses whole source each change (`markdown/view.rs:43`); `Markdown::new(impl Into<Value<String>>)` (`:108`).
- Tests to keep green/adapt: `markdown_tests.rs` `inline_parsing` `:40`, `block_parsing` `:52`, `hostile_input_stays_bounded` `:151`, `empty_inline_markers_make_no_spans` `:222`.
- pulldown-cmark 0.13.6 in registry, std-only → dev-dependency oracle only.

## Requirements
- Functional blocks: paragraphs (continuation joins), ATX + setext headings with inlines, ordered/unordered nested lists with continuation, task items, block quotes with nested blocks, fenced (``` / ~~~) + indented code, tables with alignment, thematic breaks, HTML blocks as text. Inlines: CommonMark emphasis (simplified delimiter algorithm, documented), `~~strike~~`, code spans, links, autolinks (`<url>`, bare `www.`/`http(s)://`), images `![alt](src)`, hard breaks, escapes.
- Every block carries `source: Range<usize>`.
- `IncrementalDoc { closed: Vec<Block>, open_from: usize }`: `append(&str)` reparses `source[open_from..]`; `set(source)` full parse. `MarkdownSource` (`Rc` handle): `append(token)`, `set`, version signal; `Markdown::from_source(handle)` without cloning the String.
- Non-functional: no_std; hostile-input bounds (nesting depth, list indent, table columns ≤ 64) preserved.

## Architecture
- Module `widgets/markdown/parse/{mod.rs,block.rs,inline.rs,table.rs}`. Block tree: `Block { kind: BlockKind, source: Range<usize>, children: Vec<Block> }`; `BlockKind::{Paragraph(Vec<TextSpan>), Heading{level, spans}, List{ordered, start, tight}, Item{task: Option<bool>}, Quote, Code{lang, text}, Table{align, rows}, Rule, Html(String)}`. Old `MarkdownBlock` replaced (clean cutover; view adapted minimally to keep rendering same subset until phase 8).
- Inline spans gain `strike` (phase 5) and `image: Option<String>` (refined: `TextSpan::image` alt-text span; renderer in phase 8).
- Incremental: after a parse, `open_from` = start of last top-level block that is not provably closed (closed = followed by blank line outside code fence/list, or a closed fence). `append` concatenates into the handle's `String`, reparses from `open_from`, truncates `closed` to blocks ending ≤ `open_from`, extends. Invariant: result == `parse(full)`.
- `MarkdownSource` exposes `first_changed_block()` for phase 8 relayout.

## Assumptions
- **Claim:** top-level blocks before a blank line outside lists/fences never change on append (CommonMark: lazy continuation & list looseness can reach back). **Confidence:** medium. **How to verify:** property test; if lists break it, `open_from` stays at start of the enclosing top-level list.
- **Claim:** `TextSpan` from phase 5 has `strike`; this phase can run in parallel (no plan dep) — if phase 5 not merged, add `strike` here and rebase. **Confidence:** high. **How to verify:** git log at branch time.
- **Claim:** proptest (or quickcheck) acceptable as dev-dependency under deny policy. **Confidence:** medium. **How to verify:** `cargo deny check`; else hand-rolled xorshift chunker.
- **Claim:** CommonMark spec JSON subset can be vendored as test data (CC-BY-SA spec text). **Confidence:** low. **How to verify:** licence check; else hand-written corpus + Haily transcripts.

## Related Code Files
- Create: `libs/lipos/src/widgets/markdown/parse/{mod.rs,block.rs,inline.rs,table.rs}`, `widgets/markdown/source.rs`, `parse_tests.rs`, `libs/lipos/tests/markdown_oracle.rs` (std, pulldown-cmark), `libs/lipos/tests/data/markdown/*.md`
- Modify: `widgets/markdown/{view.rs,block_layout.rs,paint.rs,markdown_tests.rs}`, `libs/lipos/Cargo.toml` (dev-deps), `libs/lipos/src/app_runner_bench_markdown.rs`
- Delete: `widgets/markdown/parse.rs`

## Implementation Steps
1. Branch `feat/gfm-parser`. Block parser (container stack per CommonMark) with ranges.
2. Inline parser (delimiter stack, strike, autolinks, images, escapes, hard breaks).
3. Tables (GFM delimiter row, alignment).
4. `IncrementalDoc` + `MarkdownSource` + `Markdown::from_source`; `Markdown::new` builds a source internally.
5. Adapt view to new blocks (render subset as today; table/tasks shown as text until phase 8).
6. Oracle test, property test, bench; checks; Cellos sync (`MarkdownBlock` public enum replaced → CHANGELOG).

## Todo List
- [x] block parser + ranges
- [x] inlines
- [x] tables
- [x] incremental doc + source handle
- [x] view adapt, oracle, property, bench
- [x] PR #5 (merged eff6940), Cellos sync (gui 14272a6)

## Success Criteria
- [x] `cargo test -p lipos --test markdown_oracle` — block kinds + flattened text equal pulldown-cmark (GFM options) on corpus (spec subset + Haily transcripts); known divergences listed in test with reason. (404 examples; 3 listed divergences.)
- [x] `parse_tests::append_in_random_chunks_equals_one_shot` — 500 seeds, chunk sizes 1–40 bytes, on corpus → identical `Vec<Block>` incl. ranges. (Also checks intermediate states against `parse(prefix)`.)
- [x] `parse_tests::block_ranges_slice_source` — every `source` range round-trips to its markdown.
- [x] `parse_tests::append_reparses_only_tail` — counter: bytes reparsed per append ≤ open block length (bound: from the block open at the start of the last line); total reparsed < 5 % of full re-parses.
- [x] `markdown_tests::hostile_input_stays_bounded` extended with 10 000-deep quotes/lists and 1 000-column table.
- [x] Bench `cargo test --release -p lipos -- --ignored --nocapture bench_markdown_append`: 21 114-byte doc, 5 206 appends of 1–7 bytes: append + parse p50 0.6 µs, **p99 3.3–3.4 µs**, max 28–52 µs; one-shot parse of the whole doc 184–245 µs. Append + full tick (layout + paint, 1280×800, `Markdown::from_source` in a `ScrollArea`): p50 ~410–430 µs, p99 ~565 µs (phase 8 budget input).
- [x] riscv clippy (`lipos lipos-raster lipos-text lipos-fonts lipos-designs`); `cargo deny --all-features check` (ok). `scripts/check.sh` not run (worker contract); its parts were run individually: fmt, workspace clippy (x86_64, all targets), stable + 1.89 tests, rustdoc `-D warnings`.

## Risk Assessment
- CommonMark edge cases (lazy continuation, emphasis rules) diverge → documented subset, oracle divergence list. Medium.
- Rollback: revert PR (restores parse.rs). Public enum change → CHANGELOG + Cellos sync.

## Security Considerations
Untrusted LLM/remote markdown: depth/width caps, linear-time inline scan (delimiter stack bounded), no URL fetching in core (images resolved by app in phase 8); `javascript:` links passed to `on_link` unchanged — app decides (documented).

## Next Steps
Phase 8 renders blocks, uses `first_changed_block` and source ranges (phase 6 `source_in`).

## Deviation Log
**Decisions**
- Module layout follows the repo convention (`parse.rs` + `parse/`, no `mod.rs`): `parse/{block,tree,starts,line,html,table,inline,emphasis,link,build,incremental}.rs`; view adaptation in `markdown/flatten.rs`; handle in `markdown/source.rs`.
- Public API: `lipos::markdown::{parse, Block, BlockKind (#[non_exhaustive]), ColumnAlign, IncrementalDoc, MAX_NESTING (32), MAX_TABLE_COLUMNS (64), MarkdownSource}`; `widgets::MarkdownSource` (so in the prelude); `Markdown::from_source(&MarkdownSource)`; `TextSpan::{strike, image}` fields + `TextSpan::strike(text)`, `TextSpan::image(alt, src)`.
- `BlockKind` shapes: `List { ordered, start: u32, tight }`, `Item { task }`, `Code { lang, text }` (every line ends in `\n`), `Table { align, rows: Vec<Vec<Vec<TextSpan>>> }` (header first, rows padded/cut to header width), `Html(String)`. Soft breaks are spaces, hard breaks `\n` in span text.
- `IncrementalDoc` owns the source: `new`, `append`, `set`, lazy `update`, `blocks`, `changed()` (re-parsed block range), `replaced()`, `generation`, `open_from`. `MarkdownSource` = `Rc<RefCell<IncrementalDoc>>` + `Signal<u64>`: `append`, `set`, `text`, `version`, `subscribe`, `blocks`, `first_changed_block`. The version signal is not handed out (apps could set it); `subscribe` + `version()` instead. Parsing is lazy (one parse per frame for a burst of appends).
- `Markdown::new(Value<String>)` keeps its API and now feeds an internal `MarkdownSource` via `set`, so a caller re-setting the whole string per token is incremental too.
- View (until phase 8): pieces flattened from blocks — ordered items get a `1. ` text prefix, tasks `[ ] `/`[x] `, table rows become text rows joined by ` | `, HTML blocks draw as code, nested blocks in quotes/items keep their own look; strike draws a line in `wrap.rs`; image spans draw their alt text. Existing goldens unchanged (`lipos-examples` features2/themes pass, no re-bless).
- Property test uses a hand-rolled xorshift (no proptest dependency). Corpus is hand-written spec-style examples (`tests/data/markdown/spec.txt`, examples split by `@@@@`) plus three Haily-like chat transcripts (English/Vietnamese, emoji); the CommonMark spec JSON is not vendored (CC-BY-SA), and the few distinctive spec prose examples were reworded.

**Deviations**
- Incremental parsing goes beyond "append only": the parser records every checkpoint (fresh = no open block at the line start; non-fresh = closed by the line itself, valid only while that line is unchanged), so `update` restarts at the last valid checkpoint before the first changed byte and, after an edit inside the text, stops at the first old checkpoint in the unchanged tail and reuses the old blocks (ranges shifted). Needed because the first version made bench M1 (edit one block of 5 000 via `Signal::set`) 3× slower than main (2 607 → 7 513 µs); now 442–460 µs.
- Unlike CommonMark/pulldown-cmark, an unclosed fenced code block and an HTML block drop trailing blank lines, so a block's source range always reproduces it (listed in the oracle with reason).
- `MarkdownBlock` was crate-private (`widgets::markdown` is `pub(crate)`), so there is no public enum removal; CHANGELOG records the new API, the `TextSpan` struct-literal break and the rendering changes.
- `TextSpan::strike` added here (phase 5 not merged), with the `image` field the phase calls for; phase 5 owns the paragraph renderer and should keep both fields.
- Not done per worker contract: PR, Cellos sync, `scripts/check.sh` as one script.

**Surprises**
- pulldown-cmark quirks matched for oracle parity: tables only start at a paragraph's first line or under text when the header starts with `|` (≤ 3 spaces), end at any block start including an empty list item and at a lone `|` row, and indented lines continue them; `~~` opens before any non-space. Remaining known differences (seen only by an uncommitted random fuzz, 20 000 docs): bare `www.`/`http` autolinks (pulldown has none; text equal), inline HTML spanning lines (stays text here), tab-only hard breaks (CommonMark needs two spaces), one indented-line-after-table quirk.
- A table that a line does *not* continue must not suppress indented code, or a non-fresh checkpoint stops being equivalent to a fresh parse (found by edit fuzzing).
- The inline pass dominated parse time (~0.65 µs per short paragraph); a text arena + per-style counters instead of per-piece `String`s/`Vec`s cut it ~30 %.
- Uncommitted fuzzing (release): 300 000 random-token documents with random inserts/deletes/appends — `IncrementalDoc` equals `parse` after every update and every top-level range re-parses to the same block.
