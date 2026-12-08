# Phase 02: retained hot paths (checkpoint: slice A)

## Context Links
- [scout-report.md](scout-report.md) "Retained hot paths"
- gui-bench (iced numbers): https://blog.zortax.de/posts/benchmarking-gui-frameworks

## Overview
Make the retained cost proportional to what changed. Today a label text change or a focus click re-lays out the
whole tree, rebuilds every subscription and repaints the whole surface. That is the same cost as iced's message
path, plus a full CPU repaint.

## Key Insights
- Path A (`app_runner.rs:533`) is the expensive one; path B is already clipped to the damage rect.
- The rebuild of `collect_dirty_handles` is the retained "mount cost" that gui-bench measured. It should only run
  when the **structure** changes, not when a size changes.
- iced avoids `view` for hover and scroll. viUI already handles those inside widgets; the gap is text and focus.

## Requirements
1. **Host micro-bench** (`#[test] #[ignore]`, release, `CapturedRenderer`-like in-memory renderer, 1280×800):
   - N ∈ {100, 1 000, 5 000} rows;
   - scenarios:
     - S1 `Signal<f32>` change (progress);
     - S2 label text change, same width;
     - S3 label text change, new width;
     - S4 mouse move/hover;
     - S5 focus click;
     - S6 replace the whole list;
   - record the median `tick` time. Numbers before and after go into this file.
2. **Text change:** a label re-measures itself. If its size is unchanged, mark paint only. If it changed, mark the
   layout dirty only along its ancestors (relayout from the nearest ancestor whose size is fixed, or from the root as
   a fallback), and do not rebuild subscriptions.
3. **Subscriptions:** rebuild them only on a structural change (children added or removed, overlay push/pop). Give
   widgets a stable subscription so that bounds changes reach the closure (shared cell for bounds) instead of
   resubscribing.
4. **Focus:** moving focus repaints the old and new focus rects; it causes no layout.
5. **Paint/event culling:** containers skip children whose bounds do not intersect the clip (paint) or the pointer
   (event). `ListView` keeps its virtualization.

## Architecture
- `DirtyRect` gains `mark_relayout(node_path or rect)`. `ViNode` gains a default `measure_changed() -> bool`; this
  must be approved inside this phase if it changes `ViNode`.
- No public API removed. The new trait methods have defaults so out-of-tree `ViNode` implementations keep compiling.

## Related Code Files
- `gui/libs/viui/src/{app_runner.rs, dirty.rs, node.rs}`
- `gui/libs/viui/src/node_widgets/{label.rs, text_edit.rs, column.rs, row.rs, flex_box.rs, card.rs, scroll_area.rs}`
- New: `gui/libs/viui/src/bench_tests.rs` (`#[cfg(test)]`)

## Implementation Steps
1. Write the bench and record the baseline (before any change).
2. Focus path, then culling (smallest diffs).
3. Text re-measure, plus incremental relayout.
4. Stable subscriptions (structural-only rebuild).
5. Re-run the bench and add assertions that catch regressions:
   - S1, S2 and S4 must not rise with N beyond paint-of-damage;
   - S2 must not call layout (count calls through a test hook).

## Todo List
- [ ] bench + baseline
- [ ] focus without layout
- [ ] paint/event culling
- [ ] label/text_edit re-measure + incremental relayout
- [ ] structural-only resubscribe
- [ ] bench after; assertions

## Success Criteria
- Bench: at N = 5 000, S1/S2/S4 median under 1 ms plus the cost of painting the damage. S5 has no layout call.
  S3/S6 numbers are recorded; S6 is expected to stay linear.
- Tests: `cargo test -p viui` on the host; the existing widget tests still pass.
- **Checkpoint:**
  - lane `viui-managed-surface` (robot-dashboard/viui-demo behaviour);
  - Tier 3 Chrome x86 (desktop/compositor unaffected);
  - clippy on the gui workspace for rv64.

## Risk Assessment
- Medium. Incremental relayout can leave stale bounds, which show up as misplaced siblings after a text change.
  Mitigation: a test that changes the width of a label in a `Row` and asserts the sibling bounds.
- Lost subscription: a widget stops repainting. Mitigation: per-widget tests that `set()` a signal after a structural
  change.
- Rollback: revert the phase commits. There is no persistent state.

## Security Considerations
None. Rendering only within the app's own surface.

## Next Steps
Phase 03. If S3/S6 still matter after this, record a follow-up for keyed reuse when a list is replaced.

## Results (2026-12-08)

Bench: `cargo test --release -p viui --target x86_64-unknown-linux-gnu -- --ignored --nocapture bench_retained`
(`gui/libs/viui/src/app_runner_bench.rs`). The tree has `n` rows of label + button + progress bar on a 1280×800
surface. Each figure is the median of 31 ticks, in µs, and is followed by the layout passes per tick.

| Scenario | n=100 before | after | n=1000 before | after | n=5000 before | after |
|---|---|---|---|---|---|---|
| S1 progress value | 61 / 0 | 0 / 0 | 626 / 0 | 1 / 0 | 3 262 / 0 | 4 / 0 |
| S2 text, same width | 819 / 1 | 0 / 0 | 2 283 / 1 | 1 / 0 | 8 545 / 1 | 5 / 0 |
| S3 text, new width | 823 / 1 | 761 / 1 | 2 226 / 1 | 1 427 / 1 | 8 540 / 1 | 4 662 / 1 |
| S4 hover between buttons | 827 / 1 | 2 / 0 | 2 226 / 1 | 9 / 0 | 8 846 / 1 | 51 / 0 |
| S5 click (press + release) | 819 / 1 | 2 / 0 | 2 216 / 1 | 11 / 0 | 8 820 / 1 | 55 / 0 |

### What changed
- `ViNode::event(&mut self, &Event, &EventCx)`:
  - consuming an event only stops propagation;
  - widgets call `cx.repaint(rect)` or `cx.relayout()`;
  - every widget was audited:
    - button, dialog, dropdown and its popup, slider (drag state), list view (scroll and hover) and text edit repaint
      their own bounds;
    - scroll area, virtual list (scroll) and tab switch relayout.
- Text signals queue a `Measure` probe (`DirtyRect::mark_measure`):
  - `Label` lays out only when the measured size changes;
  - `TextEdit` refreshes its caret and never lays out.
- A focus change (click or Tab) and Enter activation repaint the focus rects and cause no layout.
- Containers (column, row, flex box) use `node::paint_children` (skip children outside the clip) and
  `node::event_children`, which delivers press/touch-begin/scroll only to children containing the point.
- Two bugs fixed as a side effect:
  - Button and dropdown hover consumed the move, so the sibling the pointer left kept its hover.
  - Dropdown popup and list view hover never repainted.

### Deviations
- **Incremental relayout along ancestors (requirement 2) was not built.** A size change still lays out the whole
  tree. S3 is the only remaining linear path: 4.7 ms at 15 000 widgets, already under one 60 Hz frame. Keyed partial
  layout stays a follow-up for when a real app needs it.
- **Structural-only resubscribe (requirement 3) was deferred for the same reason.** Resubscribing now happens only
  on a relayout, which only size changes, scrolling of the scroll area / virtual list, tab switches and overlays
  cause. It was not measured separately from layout.
- **S6 (replace a whole list) was not benchmarked.** `ListView` is virtualized and its items signal repaints its
  bounds without layout.
- **Regression checks are normal host tests instead of bench assertions:**
  - `text_change_of_the_same_size_repaints_without_layout`;
  - `a_signal_change_paints_only_the_children_it_damaged`;
  - `clicking_and_hovering_buttons_never_lays_out`;
  - `consuming_an_event_requests_no_work_by_itself`;
  - `event_requests_repaint_or_relayout_exactly_as_asked`.
