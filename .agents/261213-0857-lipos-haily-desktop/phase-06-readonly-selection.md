---
phase: 6
title: "Read-only selection + copy"
status: completed
priority: P1
effort: "5d"
dependencies: [5]
tier: thinking
checkpoint: false
---

# Phase 6: Read-only selection + copy

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) D5 · [scout-report](./scout-report.md) P0-2 · [TextScout](./research/TextScout.md) § P0-2 · [phase-outline](./research/phase-outline.md) § 6

## Overview
Cross-widget selection over read-only text (RichText, Markdown, Text) inside a `SelectableArea`, with click-count, keyboard extension and copy hook.

## Key Insights
- Selection logic is crate-private `Editor` (`widgets/editor.rs:47`; `Motion` `:17`; `select_all` `:109`; `select_word_at` `:115`), word = `is_alphanumeric`.
- TextEdit geometry `text_edit_view.rs`: `hit` `:103`, `caret` `:125`, `spans` `:132`; mouse in `text_edit_keys.rs:24` (`MouseMove` while dragging `:62`, `DoubleClick` `:71`).
- Click detection: `app_input.rs` `press` `:33`, `after_press` emits `Event::DoubleClick{pos}` (`:54-61`, `event.rs:183`); events enum `#[non_exhaustive]` (`event.rs:16`).
- Clipboard: `Platform::set_clipboard_text` (`platform.rs:20`), arboard host. Test pattern `text_edit_tests.rs:96` uses `ui.app().platform_clipboard()`.

## Requirements
- Functional: click count (1/2/3) on press; `Harness::triple_click`; `SelectableArea` with anchor/focus `(child order, TextPos)`; `Node::selectable_text() -> Option<&dyn SelectableText>` with `hit`, `selection_rects`, `text_in`, `source_in`; drag across children with capture; double = UAX#29 word; triple = block; Shift+arrows/Home/End; Ctrl+A in focused area; Esc clears; Ctrl+C plain text joined with `\n` between children; `on_copy(Fn(&Selection) -> Option<String>)`; context menu Copy via `ContextMenuArea`.
- Shared primitives promoted from `editor.rs` into `widgets/text/selection.rs`; TextEdit uses them (no duplicate logic).
- Non-functional: no_std; selection paint only in visible rects.

## Architecture
- Event: add `Event::TripleClick{pos}` (consistent with existing `DoubleClick`; non_exhaustive enum → additive) emitted by `Clicks` count 3. Refinement of outline's `Click{pos,count}` to avoid migrating handlers; logged.
- `selection.rs`: `Selection { anchor: SelPoint, focus: SelPoint }`, `word_at(text, pos)` (unicode-segmentation `split_word_bound_indices`), `motion` moved from Editor.
- `SelectableArea`: on press → hit children in order (pre-order index of selectable descendants collected at layout), sets anchor; `MouseMove` while dragging extends; paints highlight via each child's `selection_rects` before child paint (theme `selection` colour). Focusable for keys.
- `SelectableText` impls: Paragraph-backed RichText, Markdown (blocks concatenated with `\n`; `source_in` maps to block source ranges — returns `None` until phase 7 adds ranges), `Text`.

## Assumptions
- **Claim:** non-hovered nodes receive `MouseMove` (TextEdit `dragging` relies on it), so capture can be the area's own flag. **Confidence:** medium (TextScout [INFERENCE]). **How to verify:** test drag leaving bounds in `text_edit_tests`; else add pointer capture in `app_input.rs`.
- **Claim:** `unicode-segmentation` from phase 2 is reachable from core `lipos` (dep or re-export via lipos-text). **Confidence:** high. **How to verify:** `Cargo.toml`.
- **Claim:** `ContextMenuArea` (`widgets/menu_context.rs`) accepts custom items with callbacks. **Confidence:** high (CoreScout). **How to verify:** read file.
- **Claim:** `Text` (plain_text.rs) has a layout accessible for hit testing. **Confidence:** medium. **How to verify:** read `widgets/plain_text.rs`.

## Related Code Files
- Create: `libs/lipos/src/widgets/text/selection.rs`, `libs/lipos/src/widgets/selectable_area.rs`, `selectable_area_tests.rs`
- Modify: `libs/lipos/src/{event.rs,app_input.rs,node.rs,testing.rs}`, `widgets/{editor.rs,text_edit_keys.rs,plain_text.rs,mod.rs}`, `widgets/text/rich_text.rs`, `widgets/markdown/view.rs`, `lipos-winit` (no change expected; event mapping is core)

## Implementation Steps
1. Branch `feat/selection`. Click count in `Clicks` + `Event::TripleClick`; `Harness::triple_click`.
2. Extract `selection.rs` from `editor.rs`; switch Editor word logic to UAX#29; TextEdit tests green.
3. `SelectableText` trait + `Node::selectable_text` default `None`; impls for RichText/Markdown/Text.
4. `SelectableArea`: pointer, keys, paint, copy, `on_copy`, context menu.
5. Tests; example: add selectable chat column to `examples/src/bin/feature.rs` or new `selection.rs` bin; checks; Cellos sync (Node trait default method = additive).

## Todo List
- [x] click count + triple click
- [x] promote selection primitives (`widgets/text/selection.rs`: `word_at` UAX #29, `step`; Editor uses `word_at`)
- [x] SelectableText impls (RichText, Markdown; Text deferred, see log)
- [x] SelectableArea + copy hook (context menu deferred, see log)
- [x] tests
- [x] PR #12 (merged 5f4e4ce), Cellos sync (gui 5966e62)

## Success Criteria
- [x] `selectable_area_tests::drag_across_two_markdown_children_copies_exact_text` ("eta gamma\nDelta e").
- [x] `triple_click_selects_a_block`, `double_click_selects_a_uax29_word` ("chào"; "日本" → "日": UAX #29 makes each ideograph a word — logged).
- [x] `shift_arrows_extend_and_escape_clears` (crosses into the next widget), `ctrl_a_selects_everything_in_the_focused_area`.
- [x] `the_copy_hook_chooses_the_text` (hook gets text "Some bold text" and source "Some **bold** text", returns the source).
- [x] `a_press_on_a_link_follows_it_and_selects_nothing`.
- [x] Existing `text_edit_tests::selection_clipboard_and_undo_through_the_app` passes; `cargo test --workspace` green, no golden changed.
- [x] Visual: `chat_transcript` (now in a `SelectableArea`) dragged from the first paragraph into the table, PNG reviewed — highlight follows lines, table cells, list items; code/table clipping respected.

## Risk Assessment
- Drag outside area loses events → add capture in `app_input.rs` (logged). Medium.
- Rollback: revert PR; additive event variant + trait method; CHANGELOG entry.

## Security Considerations
Clipboard write only on explicit user Ctrl+C / menu; `on_copy` app-controlled. N/A otherwise.

## Next Steps
Phase 8 makes Markdown `source_in` return markdown source; phase 21 a11y reads `SelectableText`.

## Deviation Log
- Decision: `Event::TripleClick{pos}` (additive, like `DoubleClick`); `Clicks::press` counts 1–3, a fourth press starts a new run (before: the third press started a new run).
- Decision: `SelectableText` is public (positions = byte offsets of the widget's plain text; window coordinates): `text_len`, `text_bounds`, `hit`, `selection_rects`, `text_in`, defaults `source_in` (None), `word_at`, `block_at`, `step`. `Node::selectable_text()` default `None`; the area does not descend into a widget that has text.
- Decision: Markdown text = blocks in order, table cells joined by `\t` within a row, `\n` otherwise; markers/images/rules are not text. `source_in` returns the Markdown source of the top-level blocks the range touches (phase 7 ranges exist now). Triple click = one paragraph/cell/code block.
- Decision: `CopiedText { text, source }` passed to `on_copy` (instead of a `Selection` type) — Haily can copy plain text or Markdown.
- Decision: the area is focusable (for Ctrl+C/A, Esc, Shift+arrows) but draws no focus ring: new `Node::draws_focus_ring()` (default true).
- Decision: highlight painted over the content (accent at alpha 90, as `TextEdit`), clipped to the area; a code block's fill would hide a highlight painted under it.
- Deviation: plain `Text` is not selectable (chrome labels; its `TextLayout` path is separate). Content uses `RichText`/`Markdown`.
- Deviation: no built-in context menu "Copy": a menu item's callback has no access to the platform clipboard; apps wrap the area in `ContextMenuArea` (phase 17 interaction can add a hook). Ctrl+C works.
- Deviation: shift-click extension not built (`MousePress` carries no modifiers).
- Surprise: none of the existing tests or goldens changed with UAX #29 words in `TextEdit`.
