---
phase: 3
title: "System font fallback"
status: completed
priority: P1
effort: "4d"
dependencies: [2]
tier: medium
checkpoint: false
---

# Phase 3: System font fallback

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D2 · [scout-report](./scout-report.md) P0-1 · [TextScout](./research/TextScout.md) § Fallback · [phase-outline](./research/phase-outline.md) § 3

## Overview
Lazy, coverage-driven fallback: core asks a host-provided `FallbackSource` once per missing char; host resolves via fontdb on every OS, with TTC face indexes. Fixes CJK/emoji tofu.

## Key Insights
- Fallback today: ordered list `Fonts::add_fallback` (`libs/lipos-text/src/fonts.rs:178`), `resolve` (`:205`). Host: `system_fonts()` (`libs/lipos-winit/src/system_font.rs:24`) loads UI face + Inter only; candidates per OS `:81,95,103`.
- TTC: `GlyphAtlas::new/from_static` (`font_atlas.rs:97,104`) use ab_glyph index 0; Linux skips TTC (TextScout `system_font.rs:157-160`).
- fontdb 0.24 is a lipos-winit dep only on Linux behind `system-appearance` (`libs/lipos-winit/Cargo.toml:32,42`, features `std,fs,fontconfig`).
- Core must stay no_std, `RefCell` interior mutability (as `Entry.atlas`).

## Requirements
- Functional: `trait FallbackSource { fn font_for(&self, ch: char, script: Script) -> Option<FontData> }`, `FontData { bytes: Arc<[u8]>, index: u32 }`; `Fonts::set_fallback_source(Box<dyn FallbackSource>)`; miss → ask once, register, negative-cache char; TTC index honoured by atlas and shaper.
- Host: `lipos-winit` feature `system-fonts` (default) with fontdb on all targets; preference lists: Windows Segoe UI Emoji, Segoe UI Symbol, Microsoft YaHei/JhengHei, Yu Gothic/Meiryo, Malgun Gothic; macOS Apple Color Emoji, PingFang, Hiragino, Apple SD Gothic Neo; Linux fontconfig family substitutes + coverage check.
- Non-functional: no mmap in core; host reads file on demand, keeps only faces used; lookup off hot path after first miss.

## Architecture
- `lipos-text/src/fallback.rs`: trait, `FontData`, `Script` (small enum from `char` ranges: Latin, Cjk, Hangul, Emoji, Symbol, Other).
- `Fonts`: `source: Option<Box<dyn FallbackSource>>`, `asked: RefCell<BTreeMap<char, Option<FontId>>>` (bounded 4096, cleared on overflow), `by_data: BTreeMap<(ptr-hash, index), FontId>` dedupe. `resolve` → fixed list → asked cache → source → register via `RefCell` (fonts vec becomes `RefCell<Vec<Entry>>`, or registration deferred into a side table read by `with`).
- `GlyphAtlas::from_shared_index(Arc<[u8]>, u32)`; ab_glyph `FontRef::try_from_slice_and_index`; rustybuzz `Face::from_slice(data, index)`.
- Host `system_font.rs`: `SystemFallback { db: fontdb::Database (load_system_fonts once, lazily), prefs: &'static [&str], loaded: Mutex<HashMap<ID, Arc<[u8]>>> }`; `font_for`: for family in prefs filtered by script → `db.query` → `with_face_data` coverage check via ttf-parser `glyph_index` → read file → `FontData`.

## Assumptions
- **Claim:** `Fonts` methods take `&self` on the shaping path so lazy registration needs interior mutability of the face list. **Confidence:** high (TextScout: `RefCell` atlas). **How to verify:** `lsp` references on `Fonts::with` (`fonts.rs:~195`).
- **Claim:** ab_glyph 0.2.32 exposes `FontRef::try_from_slice_and_index`/`FontVec::try_from_vec_and_index`. **Confidence:** medium. **How to verify:** grep `~/.cargo/registry/src/*/ab_glyph-0.2.32/src`.
- **Claim:** making fontdb non-optional on Windows/macOS adds no licence/duplicate issue (two fontdb versions 0.23/0.24 in registry). **Confidence:** medium. **How to verify:** `cargo deny --all-features check`, `cargo tree -d -p lipos-winit`.
- **Claim:** a bundled OFL TTC test asset can be produced (two Inter faces packed). **Confidence:** medium. **How to verify:** `fonttools ttLib` `TTCollection` save; size check.

## Related Code Files
- Create: `libs/lipos-text/src/fallback.rs`, `libs/lipos-text/tests/fonts/pair.ttc`, `libs/lipos-winit/examples/text_fallback.rs`
- Modify: `libs/lipos-text/src/{fonts.rs,font_atlas.rs,shape.rs,lib.rs,run_tests.rs}`, `libs/lipos-winit/src/system_font.rs`, `libs/lipos-winit/Cargo.toml`, `libs/lipos/src/text.rs` (re-export)

## Implementation Steps
1. Branch `feat/font-fallback`. Add `fallback.rs` + re-exports.
2. TTC index in `GlyphAtlas` and shaper face construction.
3. Lazy resolve + negative cache in `Fonts`; keep `add_fallback` order first.
4. Host: feature `system-fonts` (default) → `dep:fontdb` on all targets; `SystemFallback`; `system_fonts()` installs it; Linux TTC skip removed.
5. Example `text_fallback.rs`: Vietnamese NFC + NFD, CJK (中文 日本語 한국어), emoji line (monochrome until phase 4).
6. Tests; checks; riscv clippy `lipos-text`; Cellos sync (core API additive).

## Todo List
- [x] trait + FontData (no Script enum: see log)
- [x] TTC index
- [x] lazy resolve + negative cache
- [x] host fontdb source + prefs
- [x] tests; smoke example prints fallback coverage
- [x] PR #8 (merged 75d9ac6), Cellos sync (gui 5393626, cellos b845f53); CI smoke: windows 0, macOS 0, ubuntu 8 characters without font

## Success Criteria
- [x] `fallback::tests::a_character_no_font_has_is_asked_for_once` — source returning `None`; "中中中" shaped twice (run cache cleared) → 1 call, notdef of UI (covers both planned once/negative tests).
- [x] `fallback::tests::a_found_face_draws_later_characters_without_asking_again` — one ask for "│─┼"; found face draws all.
- [x] `fallback::tests::a_face_of_a_collection_is_read_at_its_index` — TTC built in the test from Inter + Mono; index 1 glyphs/positions equal Mono.
- [x] `system_fallback::tests::system_fallback_resolves_cjk_and_emoji_when_installed` (skips per char when none; WSL: emoji via Noto Color Emoji).
- [x] smoke example prints `smoke: N characters of "中文 日本語 한국어 🔥" have no font` (CI runs it on 3 OS). Local with Windows' msyh/YuGoth/malgun copied into ~/.local/share/fonts: 0 missing, PNG shows CJK + Hangul drawn.
- [x] `cargo clippy -p lipos-text --target riscv64gc-unknown-none-elf`; `cargo deny --all-features check`; `scripts/check.sh`.

## Risk Assessment
- `fontdb::load_system_fonts` startup cost (hundreds of ms on Windows) → load lazily on first miss, on the UI thread once; measure in example. Medium.
- Machine-dependent rendering → goldens use bundled fonts only.
- Rollback: revert PR; additive core API; host default feature flip noted in CHANGELOG.

## Security Considerations
System font files are parsed by safe ttf-parser; file size cap (64 MiB) before read; no paths from apps.

## Next Steps
Phase 4 colour glyphs from emoji faces this source returns.

## Deviation Log
- Decision: `FontData.bytes` is `&'static [u8]` (not `Arc<[u8]>`); the host keeps one leaked copy per font file per process.
  Why: fallback fonts are process-lifetime and shared by every window; static bytes reuse the zero-copy `register_static` path for both ab_glyph and HarfRust (no double copy). Impact: `fallback.rs`, `system_fallback.rs`. Revert: revert PR.
- Deviation: no `Script` enum in the trait (`font_for(c)` only); the host classifies characters itself.
  Why: YAGNI; core does not need it. Impact: trait shape.
- Decision: `Fonts.entries` is `RefCell<Vec<Entry>>` so the source can add faces during `&self` shaping; found faces are tried after `add_fallback` faces and before asking again; misses kept in a set bounded at 4096.
- Deviation: no separate `system-fonts` feature; fontdb moved to all targets under the existing `system-appearance` feature (Linux keeps `fontconfig`).
  Why: same "draw with the machine's fonts" scope; one switch. Impact: `lipos-winit/Cargo.toml`.
- Deviation: no `text_fallback` example; `smoke` (already run by CI on 3 OS) draws with `system_fonts()`, shows the CJK/emoji line and prints the missing count.
- Decision: no full-database coverage scan (would read every font file); preference lists per character kind + wide-coverage families.
- Decision: font list read on a background thread started by `system_fonts()` (`warm_up`); file size cap 192 MiB (PingFang.ttc ~80 MB).
- Surprise: emoji resolve (Noto Color Emoji, CBDT) but draw nothing: no outlines until phase 4.
- Surprise (found in phase 4 CI screenshots): the Windows smoke window was still blank at 2 s — the first CJK/emoji character waited for fontdb to scan every installed font. Fixed in PR #9 (`a1e59ac`): known font files read directly on Windows/macOS, fontdb only for the rest; the next run painted within 2 s.
