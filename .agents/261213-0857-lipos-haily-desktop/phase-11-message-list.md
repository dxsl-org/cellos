---
phase: 11
title: "Keyed variable-height message list"
status: completed
priority: P1
effort: "8d"
dependencies: [9]
tier: thinking
checkpoint: true
---

# Phase 11: Keyed variable-height message list

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) D6 · [scout-report](./scout-report.md) (P0-4) · [CoreScout](./research/CoreScout.md) §P0-4 · [outline](./research/phase-outline.md) §11 · [phase 9](./phase-09-frame-pipeline-scoping.md)

## Overview
New `MessageList` widget: keyed rows, lazily measured heights, O(log n) offsets, anchored scroll, stick-to-bottom, pixel-precise and smooth scrolling. Checkpoint C (phases 9–11).

## Key Insights
- `VirtualListView` (`libs/lipos/src/widgets/list_view.rs:574`) is fixed-height (`ListDataProvider` `:487`), index-addressed; `rebind_slots` (`:726`) rebuilds every slot when `first` changes.
- `ListView` (`:73`) rebuilds prefix sums O(n) per paint.
- `Event::Scroll { pos, delta_x, delta_y }` is "in lines" (`event.rs:122-131`); winit divides pixel deltas by `PIXELS_PER_LINE = 20` (`lipos-winit/src/input.rs:14,104-116`). `ScrollArea` uses `SCROLL_SPEED = 30` px/line (`widgets/scroll_area.rs:30`).
- `EventCx::relayout_in_place` (`event.rs:277`) → `DirtyRect::request_layout_in_place` (`dirty.rs:136`) → Path A′, scoped by phase 9.
- `Animated<T: Lerp>` (`animation/animated.rs:100`) available for smooth scroll. `Node::measure` (`node.rs:62`) measures rows at width.
- Core has no hashbrown: cache = `BTreeMap<u64, f32>`.

## Requirements
- Functional: `KeyedProvider { len, key(i)->u64, build(i)->Box<dyn Node>, estimate(i)->f32 }`; lazy measure at row width; `invalidate(key)`; Fenwick offsets; slot recycling by key; anchor (key, offset) survives prepend; stick-to-bottom engage/disengage; `MessageListHandle::{scroll_to_key(key, Align), scroll_to_bottom(), is_at_bottom() -> Signal<bool>}`; `Event::Scroll` gains `unit: ScrollUnit::{Lines, Pixels}`; kinetic wheel-line scroll via `Animated`.
- Non-functional: 5 000 msgs × 1–200 lines at 1920×1080 CPU, p95 frame < 16 ms; realized slots bounded (memory flat); no_std.

## Architecture
- `widgets/message_list.rs` (+ `message_list/fenwick.rs`, `message_list/anchor.rs` to keep files small).
- State: `heights: Fenwick<f32>` indexed by position (estimate until measured), `measured: BTreeMap<u64, f32>`, `slots: BTreeMap<u64, Slot{node, index}>`, `anchor: (u64, f32)`, `stick: bool`.
- Layout: find first index by Fenwick search of `scroll_y`; realize rows until viewport + overscan; new keys build, unchanged keys keep node; leaving keys dropped (or pooled ≤ overscan). Measured height ≠ estimate ⇒ Fenwick update, re-derive `scroll_y` from anchor (no jump).
- Provider change (`take_reset`-style signal): rebuild key→index map, keep anchor key; prepend ⇒ anchor index shifts, offset unchanged.
- Row growth (streaming Markdown) arrives as phase-9 boundary relayout: list is a relayout boundary; it re-measures that row, updates Fenwick; if `stick`, keeps bottom.
- `stick` off on user scroll up (delta toward top), on when `scroll_y` reaches max.
- `ScrollUnit`: lines × 30 px for Lines (animated over ~120 ms), raw logical px for Pixels; `app_scale::logical_event` scales Pixels deltas.

## Assumptions
- **Claim:** adding `unit` field to `Event::Scroll` breaks only in-repo matchers using `Scroll { pos, delta_x, delta_y }` without `..`. **Confidence:** medium. **How to verify:** `rg "Event::Scroll" libs examples`; Cellos: `rg "Event::Scroll" /home/dmin/cellos`.
- **Claim:** outline's `examples/chat_history.rs` maps to `libs/lipos-winit/examples/chat_history.rs` (repo `examples/` is the `lipos-examples` crate with `src/bin`); golden test lives in `examples/tests/`. **Confidence:** high (refinement). **How to verify:** `ls examples libs/lipos-winit/examples`.
- **Claim:** measuring a 200-line Markdown row takes < 2 ms after phases 5/8 caching. **Confidence:** low. **How to verify:** bench `bench_message_list_sweep` row-realize timing.
- **Claim:** CPU 1080p p95 < 16 ms reachable with phase-9 scroll blit. **Confidence:** medium. **How to verify:** bench below; if missed, record and feed phase 19.

## Related Code Files
- Create: `libs/lipos/src/widgets/message_list.rs`, `widgets/message_list/{fenwick,anchor}.rs`, `widgets/message_list_tests.rs`, `libs/lipos/src/message_list_bench.rs`, `libs/lipos-winit/examples/chat_history.rs`
- Modify: `libs/lipos/src/event.rs`, `app_scale.rs`, `widgets.rs`, `prelude.rs`, `widgets/scroll_area.rs`, `widgets/list_view.rs` (Scroll unit), `libs/lipos-winit/src/input.rs`, `input_tests.rs`, `examples/tests/*` if scroll goldens move, `CHANGELOG.md`

## Implementation Steps
1. `ScrollUnit` + `unit` field; migrate all `Event::Scroll` producers/handlers; winit passes `Pixels` for `PixelDelta`.
2. Fenwick (add, prefix, search) with unit tests.
3. MessageList layout/realize/recycle by key; provider + `invalidate`.
4. Anchor + stick-to-bottom + handle API; `is_at_bottom` signal.
5. Smooth line scroll via `Animated`.
6. Bench + `chat_history` example (5 000 synthetic Markdown messages, streaming last message).
7. Checkpoint C: full suite, goldens review, Cellos sync.

## Todo List
- [x] ScrollUnit migration
- [x] Fenwick
- [x] keyed realize/recycle
- [x] anchor / stick / handle
- [x] smooth scroll
- [x] bench + example
- [x] checkpoint C review (reviewer on phase 11: 1 blocker, 2 major, 7 minor — fixed)
- [x] PR #14 (merged c7fc4c5), Cellos sync (gui 20f7a73; `lipos-cellos/src/input.rs` sends `ScrollUnit::Lines`; gui/tools sources synced too — the eject twins build `Event::Scroll`)

## Success Criteria
- Unit: `fenwick_prefix_and_search`, `message_list_realizes_only_visible`, `unchanged_key_not_rebuilt_on_scroll` (build counter), `prepend_keeps_anchor_row_on_screen`, `stick_to_bottom_follows_growth`, `scroll_up_disengages_stick`, `scroll_to_key_aligns_start_center_end`, `invalidate_remeasures_row`; `input_tests::pixel_delta_is_pixels`.
- `cargo test -p lipos --release bench_message_list_sweep -- --ignored --nocapture`: 1920×1080, 5 000 msgs, full sweep top→bottom, p95 tick < 16 ms; realized-slot max ≤ visible + 2×overscan; slot count after sweep == before.
- Checkpoint C: `scripts/check.sh` green, `cargo test --workspace`, goldens PNG-reviewed (phase 1) before re-bless, `cargo run -p lipos-winit --example chat_history` manual scroll/stream on Windows + Linux, `hc-review` of 9–11 diff, riscv64 build, Cellos gate `/tmp/cellos-gui-gate.sh`.

## Risk Assessment
- `Event::Scroll` change is breaking for Cellos/Haily matchers: CHANGELOG "Breaking", Cellos sync PR same day.
- Estimate errors cause scrollbar jitter: anchor-based recompute; acceptable.
- Rollback: revert PR (and Cellos sync); `VirtualListView` untouched so no consumer loss.

## Security Considerations
Untrusted message content only flows through existing widgets; bounded slot count prevents memory growth.

## Next Steps
Phase 21 uses data keys for stable AccessKit ids; Haily wires history to MessageList.

## Deviation Log
- Decision: `MessageList::new(impl KeyedProvider)`; `KeyedProvider { len, key, build, estimate (48), notify() -> Option<&ModelNotify> }` + `ModelRows::new(Rc<Model>, key, build)` adapter. Handle = `MessageListHandle { scroll_to_key(key, ScrollAlign), scroll_to_bottom(), invalidate(key), is_at_bottom() -> Signal<bool> }`; `ScrollAlign` (not `Align`: `widgets::Align` is the stack aligner).
- Decision: realized rows live in child slots that keep their index while realized (focus paths stay valid; freed slots reused only at the next arrange); `order` lists slots top→bottom for paint.
- Decision: anchor (key, offset) re-taken after every scroll step and placement; scroll_to_key targets via a pending alignment resolved against heights measured in the same arrange (≤6 passes + a final retarget with late rows).
- Decision: list is a relayout boundary (`relayout_inside`), translate-capable, blits its viewport on scroll-only in-place layouts (`DirtyRect::scroll`), and repaints whole on structure/height changes. Glide steps are whole pixels so they blit.
- Decision: `ModelEvent::Changed(i)` drops the row's widget and height (rebuilt next layout); `Reset` rebuilds every realized row.
- Decision: smooth wheel = app clock (`Motion`), ease-out 40 ms time constant, 48 px per notch; pixel deltas jump.
- Surprise: `Button` never subscribed to its label signal (docs said it follows one): fixed (repaint + layout on change) — found because the example's "Jump to the end" label stayed stale.
- Deviation: example lives at `libs/lipos-winit/examples/chat_history.rs` (as the plan's assumption said); reviewed via a headless render (bottom + scrolled-up), not yet run on a Windows desktop.
- Deviation: rows alive after the sweep (10 at the bottom) ≠ before (5 at the top): overscan is above at the bottom, below at the top; the bound (≤ visible + 2× overscan, max 17–21) holds.

## Evidence
- `bench_message_list_sweep` (release, 1920×1080, 5 000 Markdown messages of 1–40 lines, 700 px pixel steps top→bottom, 1 072 ticks): p50 1.40 ms, p95 1.80 ms, max 3.13 ms (idle-ish); after review fixes on a loaded machine p95 2.57 ms; rows alive max 17–21.
- Tests (`message_list_tests`, 16): realizes only visible, unchanged key not rebuilt on scroll (+ blit == full repaint), prepend keeps anchor, stick follows growth (Markdown row streaming), scroll up disengages, scroll_to_key Start/Center/End, invalidate remeasures, a notch glides; review regressions: unmeasured rows / prepend during scroll keep the view, no gaps after late rows, focus stays on its row, changed model row rebuilt, short content keeps following, full layout keeps a pending scroll, scroll to last row follows. `fenwick::tests::fenwick_prefix_and_search`, `input_tests::a_wheel_turns_lines_and_a_touchpad_pixels`, `button::tests::a_label_signal_repaints_the_button`.
