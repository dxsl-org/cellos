---
phase: 2
title: "OpenType shaping + line breaking"
status: completed
priority: P1
effort: "6d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 2: OpenType shaping + line breaking

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D1 · [scout-report](./scout-report.md) P0-1 · [TextScout](./research/TextScout.md) § P0-1 · [phase-outline](./research/phase-outline.md) § 2

## Overview
Replace per-char glyph lookup with itemize → rustybuzz shape (GSUB/GPOS), add a shaped-run cache, and UAX#14 line breaking. Foundation for fallback, emoji, paragraph layout.

## Key Insights
- `Fonts::each_glyph` (`libs/lipos-text/src/run.rs:91`, `pub(crate)`) does NFC + `resolve` per char + legacy `kern`; `shape`/`shape_spaced` (`:71,77`) and `measure` (`fonts.rs:250`) go through it. `ShapedGlyph` (`run.rs:19`) / `TextRun` (`:36`) already carry glyph/font/x/y/cluster → keep the struct.
- `Fonts::resolve` is `pub(crate)` (`fonts.rs:205`): first face with glyph ≠ 0 among `font` then `fallback` list.
- Public per-char `Fonts::advance`/`kerning` (`fonts.rs:232,240`) have no callers outside `lipos-text` (grep on `libs/**/*.rs`); test `advances_and_kerning_add_up_to_the_measured_width` (`run_tests.rs:141`) pins them.
- Break points: `layout.rs:117` (`ends_with(' ')`) and `widgets/text/wrap.rs:71-81` (ASCII `b' '`).
- No run cache: `wrap.rs` shapes per word per paint; `Text::paint` relayouts each paint (TextScout).
- `rustybuzz 0.20.1` (no_std, `ttf-parser 0.25.1` = ab_glyph's), `unicode-linebreak 0.1.5`, `unicode-segmentation` are in the registry.

## Requirements
- Functional: kerning, ligatures, marks via GSUB/GPOS; NFC kept, clusters map to **source** byte offsets; CJK breaks per char; shaped-run cache.
- Non-functional: lipos-text stays `no_std` + `forbid(unsafe)` (`lib.rs:8-9`); builds for riscv64gc-unknown-none-elf; bidi out of scope (level 0).

## Architecture
```
text ─NFC(+offset map)─▶ graphemes (unicode-segmentation) ─▶ font runs (resolve on cluster's base char, whole cluster same font)
     ─▶ rustybuzz::shape(face(font), run) ─▶ ShapedGlyph{glyph,font,x,y(GPOS),cluster=src offset}
```
- `Entry` gains a lazily built `rustybuzz::Face` borrowing the same bytes as `GlyphAtlas` (static or owned `Arc<[u8]>`).
- `RunCache` in `Fonts`: `RefCell<BTreeMap<(FontId, u32 px_bits, u64 fnv(text), u32 spacing_bits), Rc<TextRun>>>` + byte budget (default 256 KiB), clock-sweep eviction; counters `hits/misses` (`#[cfg(test)]` or `pub fn cache_stats`). `shape` returns `Rc<TextRun>`-backed or clones; refine API to `shape_cached(..) -> Rc<TextRun>` keeping `shape` signature.
- `lipos-text::breaks(text) -> impl Iterator<(usize, BreakOpportunity)>` over `unicode_linebreak::linebreaks`; used by `layout.rs` and `wrap.rs` (wrap.rs deleted in phase 5).
- `advance/kerning`: reimplement as single-char shape; `#[deprecated]` with note.

## Assumptions
- **Claim:** rustybuzz `Face::from_slice` borrows; storing it next to owned bytes needs self-referential avoidance (rebuild per shape call is cheap). **Confidence:** medium. **How to verify:** micro-bench `Face::from_slice` cost on Inter; if > 2 µs cache per `Entry` with `'static` bytes or `ouroboros`-free owned wrapper (`rustybuzz::OwnedFace`? check docs.rs 0.20).
- **Claim:** a bundled font lacking precomposed Vietnamese glyphs with GPOS mark anchors can be subset (OFL) as a test asset ≤ 50 KB. **Confidence:** medium. **How to verify:** `hb-subset`/`pyftsubset` Noto Sans with `--no-layout-closure` off; confirm `GPOS mark` table present.
- **Claim:** `unicode-linebreak` builds no_std on riscv. **Confidence:** high (scout-report). **How to verify:** `cargo build -p lipos-text --target riscv64gc-unknown-none-elf`.
- **Claim:** Inter contains `fi` ligature in `liga`/`calt`. **Confidence:** medium. **How to verify:** shape "fi" in test; else use "ffi"/JetBrains Mono `calt` arrow `->`.

## Related Code Files
- Modify: `libs/lipos-text/src/{run.rs,fonts.rs,font_atlas.rs,layout.rs,lib.rs,run_tests.rs,layout_tests.rs}`, `libs/lipos-text/Cargo.toml`, `libs/lipos/src/widgets/text/wrap.rs`, `libs/lipos/src/widgets/plain_text.rs` (cache use), `deny.toml` (if needed)
- Create: `libs/lipos-text/src/{shape.rs,cache.rs,breaks.rs}`, test asset `libs/lipos-text/tests/fonts/marks-subset.ttf` (+ OFL text)

## Implementation Steps
1. Branch `feat/shaping`. Add deps `rustybuzz = { version = "0.20", default-features = false }`, `unicode-linebreak`, `unicode-segmentation` (no default features).
2. `shape.rs`: NFC with offset map (normalized idx → source byte), grapheme iteration, font-run itemization, rustybuzz per run, fill `ShapedGlyph` (scale by `px / units_per_em`, y from `y_offset`). Replace `each_glyph` body; keep fn name for callers.
3. `cache.rs`: bounded run cache; wire into `shape`/`measure`; `Text::paint` and `wrap.rs` call cached path.
4. `breaks.rs`; swap `layout.rs:107-141` space logic and `wrap.rs:71-81` to UAX#14 opportunities (mandatory breaks for `\n`).
5. Deprecate `advance`/`kerning`; update `run_tests.rs:141`.
6. Bench `lipos-text/src/shape_bench.rs` (`#[ignore]`): per-word shape, cold vs cached, before/after numbers in PR.
7. Re-bless goldens after PNG review (phase 1 tooling); checks; Cellos sync adds rustybuzz to tier1 closure + Cellos `deny.toml`.

## Todo List
- [x] deps + no_std build
- [x] itemize + shape + cluster map
- [x] run cache
- [x] UAX#14 breaks in layout.rs/wrap.rs
- [x] tests, bench, goldens (no deprecations: see log)
- [x] PR #7 (merged 1e012ba), Cellos sync (gui 1ca74ac, cellos 1976a15)

## Success Criteria
- [x] ~~`inter_ligates_fi`~~ Inter has no default `fi` ligature → `run_tests::opentype_features_substitute_and_kern` (Mono `->` calt substitution + Inter GPOS `AV` kerning).
- [x] `run_tests::decomposed_vietnamese_shapes_measures_and_paints_identically` (`:42`) still passes with shaper.
- [x] `run_tests::a_combining_mark_without_a_precomposed_form_sits_on_its_base` — "q\u{0323}" in Inter (no precomposed form, so no test font subset needed): mark x < q advance, y > 0, one cluster.
- [x] cluster/source offsets: covered by `clusters_keep_combining_marks_with_their_base` (NFD source offsets) and the mark test (shared cluster 0).
- [x] `layout_tests::wrapping_follows_unicode_line_breaks` — CJK ≥4 lines all fitting, text preserved; "well-known" breaks after the hyphen.
- [x] `run_tests::shaping_the_same_text_again_comes_from_the_cache` — second `shape_cached` is the same `Rc`, no new miss.
- [x] Bench `cargo test --release -p lipos-text -- --ignored --nocapture bench_shape`: cached word ≤ 1 µs, cold word recorded (budget input for phase 8).
- [x] `cargo clippy -p lipos-text --target riscv64gc-unknown-none-elf`; `cargo deny --all-features check`; `scripts/check.sh` green.

## Risk Assessment
- Shaping cost too high for streaming → cache mandatory; bench gate. Medium.
- Golden churn across all suites (expected; PNG review).
- `ttf-parser` advisory ignore in `deny.toml` stays required.
- Rollback: revert PR. API: `advance/kerning` deprecated (CHANGELOG); Cellos sync must revert tier1 closure addition.

## Security Considerations
Fonts are untrusted input (system fonts from phase 3): rustybuzz/ttf-parser are bounds-checked safe Rust; cache bounded by bytes; text length per shape call unbounded → cap run length (split at 4 KiB clusters) to bound time.

## Next Steps
Phase 3 (fallback through itemizer), phase 5 (Paragraph on shaped runs).

## Deviation Log
- Deviation: shaper is HarfRust 0.16 (`harfrust`, MIT, no_std via `libm`, MSRV 1.85) instead of rustybuzz 0.20.
  Why: `cargo deny` fails on RUSTSEC-2026-0206 (rustybuzz unmaintained, no safe upgrade); HarfRust is its maintained successor (read-fonts based). Impact: plan D1, `lipos-text` deps (+harfrust, read-fonts, font-types, yoke, spin; no new duplicates). Revert: revert PR.
- Decision: one `harfrust::Font` per font entry, built on first shaping and kept (it caches layout tables); shape plans cached per (entry, script). A font registered by copy (`Fonts::register`) holds a second copy of its bytes for the shaper (ab_glyph still rasterizes from its own copy).
  Why: building a face per run cost ~12 µs, more than shaping. Impact: `fonts.rs`. Revert: revert PR.
- Decision: no deprecation of `Fonts::advance`/`kerning`; both are now measured by shaping.
  Why: Cellos `ocel` calls `advance`; keeping them avoids an API break. Impact: `fonts.rs`.
- Decision: grapheme clusters (unicode-segmentation) are the cluster unit; letter spacing is added per cluster (was per glyph). Fallback font per cluster from its first character; whitespace/ASCII punctuation stay in the current run's font.
- Decision: run cache = two generations, 512 KiB total, texts > 1 KiB not cached; cleared on `register`/`add_fallback`.
- Surprise: Inter's legacy `kern` table gave no kerning; GPOS kerning narrows text, so all goldens changed. Reviewed old/new PNG pairs (rich_text, styled_text, app_notes, text_fields, people_table, app_dashboard): kerning-only differences; re-blessed.
- Surprise: `owned_ttf_parser 0.25.1` is yanked; updated to 0.25.3, which needs `ab_glyph 0.2.33` (lock only).
- Deviation: `rich_text_tests::a_same_size_edit_repaints_and_a_longer_one_relays_out` uses code (monospaced) spans: with kerning "Ready"/"Reday" differ in width.

## Evidence (after last edit)
- `cargo test -p lipos-text`: 21 passed (new: `opentype_features_substitute_and_kern`, `a_combining_mark_without_a_precomposed_form_sits_on_its_base`, `shaping_the_same_text_again_comes_from_the_cache`, `layout_tests::wrapping_follows_unicode_line_breaks`).
- Bench `bench_shape` (release): cold 1.84 µs/word, cached 0.05 µs/word.
- `bench_markdown` (release, 1280×800): M1 449 µs, M2 280 µs, A2 append+tick p50 406 µs — same as before phase 2 (463/283/411).
- `cargo deny --all-features check`: ok; riscv clippy `lipos-text`, `lipos`: clean.
