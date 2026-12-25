---
phase: 9
title: "Frame pipeline scoping"
status: completed
priority: P1
effort: "5d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 9: Frame pipeline scoping

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) · [scout-report](./scout-report.md) (P0-4) · [CoreScout](./research/CoreScout.md) §Architecture facts 1–4 · [outline](./research/phase-outline.md) §9
- Req P0-4: `/mnt/d/haily/docs/lipos-gui/requirements.md`

## Overview
Make per-tick cost scale with what changed, not with tree size: scoped resubscribe/focus refresh, relayout boundaries, multi-rect damage, scroll blit. Prerequisite for phase 11 (5 000-message history at 60 fps).

## Key Insights
- Path A′ (`libs/lipos/src/app_runner.rs:532-548`) lays out only flagged nodes but still calls `refresh_focus()` (`app_focus.rs:210`) and `resubscribe()` (`app_runner.rs:698`) over the whole tree each scroll tick.
- `remeasure` (`app_runner.rs:736-743`) sets `layout_dirty` on any size change ⇒ Path A: full layout + `mark_all` (`:531`), i.e. streaming growth of one message repaints the window.
- `DirtyRect::mark` (`dirty.rs:122-127`) unions into one `Rect`; `take()` (`dirty.rs:174`) returns `Option<Rect>`.
- `Renderer::render(damage: Option<Rect>, …)` (`renderer.rs:40`); softbuffer `present_with_damage(&[Rect])` already takes a slice (`lipos-winit/src/present.rs:87`).
- `tree::subscribe_tree(node, region, out)` (`tree.rs:50`) recurses from the given node; scoping = calling it on a subtree and replacing only that subtree's handles.

## Requirements
- Functional: scoped resubscribe + focus refresh in Path A′; relayout boundary for Measure size changes; up to 4 disjoint damage rects; `Canvas::scroll_rect` used by ScrollArea/lists when content unchanged.
- Non-functional: no_std + forbid(unsafe) in core; pixel output identical (goldens unchanged unless a review shows only damage-shape differences); no public API break except additive `Canvas`/`Renderer` items with defaults.

## Architecture
- **Subscriptions per path**: store `BTreeMap<NodePath, Vec<SubscriptionHandle>>` (or a path-ordered Vec) instead of one flat Vec; `DirtyRect` records paths that ran `layout_in_place`; Path A′ resubscribes/refreshes focus only under those paths. Full Path A keeps the whole-tree walk.
- **Relayout boundary**: `Node::is_relayout_boundary() -> bool` (default false; true for ScrollArea, lists, fixed-size parents). Measure probe registers its node path; on size change, walk up to the nearest boundary, `layout` it with its last constraints, mark only its bounds. No boundary found ⇒ fall back to `layout_dirty`.
- **Damage list**: `DirtyRect` holds `ArrayVec`-like `[Rect; 4]` (alloc Vec capped at 4); a 5th rect merges into the pair with the smallest union-area growth. `Renderer::render_rects(&[Rect], draw)` default loops `render(Some(r))`; `TargetRenderer` clips per rect. Host presents the list.
- **Scroll blit**: `Canvas::scroll_rect(rect, dy) -> bool` default `false`; `FramebufferCanvas` memmoves rows (`copy_within`, safe). ScrollArea calls it when its child did not mark damage, then damages only the exposed strip.

## Assumptions
- **Claim:** focus refresh can be scoped without breaking Tab order (focusables cached per subtree). **Confidence:** medium. **How to verify:** `cargo test -p lipos app_focus` after change; read `app_focus.rs:210-260`.
- **Claim:** `ScaledCanvas` can forward `scroll_rect` with rounding to whole physical rows; fractional DPI may force fallback. **Confidence:** medium. **How to verify:** read `canvas/scaled.rs`; test at scale 1.25.
- **Claim:** buffer age ≠ 1 path in `present.rs` copes with multiple rects by full copy (unchanged). **Confidence:** high. **How to verify:** read `present.rs:54-90`.
- **Claim:** `NodePath` is stable across a Path A′ tick (no child insert/remove). **Confidence:** medium. **How to verify:** structural changes already force Path A (`layout_dirty`); grep `request_layout` callers.

## Related Code Files
- Modify: `libs/lipos/src/app_runner.rs`, `app_focus.rs`, `dirty.rs`, `tree.rs`, `node.rs`, `renderer.rs`, `canvas.rs`, `canvas/framebuffer.rs`, `canvas/scaled.rs`, `widgets/scroll_area.rs`, `widgets/list_view.rs`, `app_runner_bench.rs`, `app_runner_bench_markdown.rs`
- Modify: `libs/lipos-winit/src/present.rs`, `embedded.rs` (pass rect list)

## Implementation Steps
1. Bench first: add `bench_scroll_tick_5000` (5 000-node tree, scroll in ScrollArea) and `bench_markdown_block_growth` to the existing `#[ignore]` benches; record baseline numbers in PR.
2. Path-keyed subscriptions; `DirtyRect` collects in-place paths; scoped `resubscribe_under(paths)` + `refresh_focus_under(paths)` in Path A′.
3. Relayout boundary trait method + probe path; `remeasure` relayouts nearest boundary, marks its rect.
4. Damage list in `DirtyRect` + `Renderer::render_rects`; `TargetRenderer`/`present.rs` consume list.
5. `Canvas::scroll_rect` + framebuffer impl + ScaledCanvas forwarding; ScrollArea/VirtualListView use it.
6. Re-run benches, goldens; update CHANGELOG (additive API).

## Todo List
- [x] baseline benches (`bench_scroll_tick`)
- [x] scoped resubscribe/focus
- [x] relayout boundary
- [x] multi-rect damage + present
- [x] scroll blit
- [x] CHANGELOG
- [x] independent review (1 blocker, 3 major, 1 minor — all fixed)
- [x] PR #13 (merged 9b188ec), Cellos sync (gui b1b0f18)

## Success Criteria
- `cargo test -p lipos --release bench_scroll_tick_5000 -- --ignored --nocapture`: per-tick cost ≥ 5× lower than baseline and independent of node count (5 000 vs 500 within 1.5×).
- `bench_markdown_block_growth`: growth of last block does not call root `layout` (counter from layout pass counter) and damage ≤ block rect.
- New unit tests: `dirty_keeps_four_disjoint_rects`, `dirty_merges_fifth_rect_min_growth`, `scroll_rect_matches_full_repaint` (blit then strip paint == full repaint pixels), `measure_growth_relayouts_boundary_only`, `scoped_resubscribe_keeps_signal_updates`.
- `cargo test -p lipos` + `cargo test -p lipos-examples` goldens unchanged (`*.frames`); `cargo build -p lipos --target riscv64gc-unknown-none-elf`.

## Risk Assessment
- Stale subscriptions after scoped resubscribe ⇒ missed repaints: test via signal update after scroll; fallback flag forcing whole-tree resubscribe in debug asserts.
- Blit wrong under clips/overlays: only blit when no overlay intersects rect, else repaint.
- Rollback: revert the PR; API is additive (default methods), Cellos sync reverts with it.

## Security Considerations
None beyond memory safety: `copy_within` bounds-checked, no unsafe.

## Next Steps
Phase 11 MessageList relies on boundary relayout + scroll blit; phase 19 bench reuses scroll blit.

## Deviation Log
- Surprise: the 5 000-row scroll tick (28.5 ms baseline, 500 rows 0.66 ms) was 94 % `layout_in_place`: `ScrollArea` laid its whole content out again per scroll. Decision: `Node::translate(d) -> bool` (default false = lay out instead); implemented for Text, RichText, Markdown, Button, ProgressBar, Checkbox, Image, Divider, Card, Decoration, FlexBox, TouchArea, ScrollArea, SelectableArea. Result 1.59 ms.
- Decision: subscriptions kept per node path (`app_scoped::Subscriptions`); Path A′ resubscribes and refreshes tab stops only under the paths that laid out in place (overlay moves → full). `DirtyRect::add_clock` dedupes so a subtree re-subscribing does not double its clocks.
- Decision: relayout boundary = `Node::relayout_inside(cx) -> bool` (ScrollArea: re-lay with last constraints, true if its bounds kept). Probes report `Measure::node_path()` captured from `DirtyRect::subscribing_path()` at subscribe time (instead of bounds/area: content scrolled out of the viewport has no containing bounds). Walk up from the probe's path; none → full layout. With overlays up → full layout.
- Decision: multi-rect damage: DirtyRect keeps ≤4 rects (overlaps merge, a 5th merges into the min-growth pair); the runner paints each apart (no `Renderer` API change: `render` called per rect); `BufferTarget::take_damage_rects` (≤8, else bbox) and lipos-winit presents the list.
- Decision: scroll blit via `EventCx::repaint_scrolled(rect, dy)` recorded in DirtyRect; Path B blits (`Canvas::scroll_rect`, FramebufferCanvas `copy_within`) when no other damage touches the rect, no overlay/toast covers it and rect/dy are whole physical pixels, then repaints the strip; else repaints the rect. Ringless focus (`draws_focus_ring` false) no longer marks ring damage.
- Deviation: per-tick cost is not independent of node count (5 000 rows 1.6–2.0 ms vs 500 rows 0.28 ms): resubscribe + focus refresh of the moved subtree stay O(nodes in it) because subscriptions capture bounds. Phase 11's virtualized list keeps that subtree to the visible messages.
- Deviation: fractional scale factors (1.25) fall back to a full viewport repaint (dy·scale not whole pixels).
- Surprise: separate damage rects exposed a pre-existing bug: a damage rect with a fractional edge cleared a pixel row whose widget culling skipped (Classic bevel bottom rows; main already had incremental ≠ full frames at gallery steps 1–2). Fix: Path B snaps each rect outward to whole physical pixels. Classic now matches a full repaint; Cupertino still differs by one faint antialiased column (x=208, Δ≤9) at steps 1–3 — pre-existing (main differs at 1–2), left for a design fix.
- Goldens: `lipos-designs/tests/designs.frames` classic 1–2 (now equal to full repaint), cupertino 1–3 re-blessed; every other golden unchanged.

- Review fixes: the blit now runs only when everything drawn in the rect is the moved scroll content — no ancestor `paints_over_children()` (new `Node` hook, default true; false for FlexBox, TouchArea, SelectableArea), no later sibling on the path (bounds + cull margin) and no overlay/toast reaches it (was: a floating button or a Decoration border got dragged); the rect is clipped to the window and `scroll_rect` refuses clamped rects (stale rows at the bottom of an area running off the window); the old focus ring is erased by whether the *old* node drew one (`focused_draws_ring` before the move; Button → SelectableArea left the ring); scoped focus refresh adds nothing under a `children_focusable() == false` ancestor (a disabled subtree got tab stops after growth); `ScrollArea::translate` shifts its last constraints' origin.
- Review regression tests: `a_button_floating_over_a_list_is_not_dragged_by_its_scroll` (scale 1, 2), `a_border_around_a_scroll_area_stays_put`, `a_scroll_area_running_off_the_window_scrolls_cleanly`, `moving_focus_to_a_ringless_area_erases_the_old_ring`, `growth_inside_a_disabled_subtree_adds_no_tab_stops`.

## Evidence
- `bench_scroll_tick` (release): 500 rows 659 → 278 µs, 5 000 rows 28 504 → 1 590–1 971 µs; layouts/tick 0.
- `bench_markdown_document` M2 scroll 5 000 blocks: 280 → 120 µs, layouts 1.00 → 0.00. `bench_markdown_append` A2 p99 630 → 459 µs. `bench_markdown_stream` 1080p p99 732 µs.
- Tests `app_scoped_tests`: `dirty_keeps_four_disjoint_rects`, `dirty_merges_a_fifth_rect_where_the_union_grows_least`, `scroll_rect_moves_rows_inside_the_rect_only`, `a_blitted_scroll_draws_what_a_full_repaint_draws`, `a_signal_after_a_scroll_repaints_where_its_widget_is_now` (scoped resubscribe), `a_growing_message_lays_out_its_scroll_area_only` (root layouts unchanged by growth; frames equal a full layout).
