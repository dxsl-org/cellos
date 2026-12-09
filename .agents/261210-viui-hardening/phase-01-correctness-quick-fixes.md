# Phase 01: Correctness quick fixes

## Context Links
- [plan.md](plan.md) · [review-correctness](reports/review-correctness.md) (High: panics, overlay; Med: signals, animations, clipping)

## Overview
Fix the bugs a user hits today that need no API change. Every item is small and has a verified repro in the review.

## Key Insights
- Every panic here can be reached from public API or from untrusted input: an empty list, a font file, the order of events in one tick.
- `has_timers()`, added for viui-winit, is wrong until finished animations are pruned. The winit loop then never goes idle.

## Requirements
1. `VirtualListView`:
   - no `build_item(0)` placeholder for an empty provider;
   - the slot count is computed with float `ceil` and saturates, so a ScrollArea's `f32::MAX` and an `item_height` that is < 1 or NaN cannot overflow.
2. `TextEdit`: the cursor snaps to a char boundary at every use (lines 190/222/240/252).
3. `viui-text` `GlyphAtlas`:
   - clamp the size with `font_px` instead of asserting;
   - a glyph over the 64 KiB budget is skipped, not an `expect`.
4. `Constraints::constrain`: `max(min).min(max)` instead of `clamp`, so NaN or `min > max` cannot panic.
5. Animations:
   - `retain(|a| a.is_active())` after each tick;
   - `has_timers()` is false once they finish;
   - `AnimatedSignal` becomes a cloneable handle, so `animate_to` still works after `add_animation`.
6. Overlay: an outside-press dismiss is applied *before* the press is dispatched, so A open + click on B's trigger opens B.
7. Signals: a `set` from inside a subscriber re-runs notification (bounded generation loop), so `Computed` is never stale.
8. Clipping:
   - `draw_line` clips segments to the clip rect before stepping (Liang–Barsky), so the LineChart outlier at 542 ms drops to µs;
   - `Label` pushes a clip of its bounds;
   - clip stack overflow keeps a counter.
9. The Cellos `(0,0)` pointer rewrite moves out of `app_runner` into a stateful converter in `viui-cellos::input`.
10. The theme palette and serial go into one atomic.

## Architecture
Local fixes. No public type changes except `AnimatedSignal` becoming `Clone`.

## Related Code Files
`gui/libs/viui/src/{node_widgets/list_view.rs,node_widgets/text_edit.rs,layout.rs,animation.rs,app_runner.rs,signal.rs,canvas.rs,node_widgets/label.rs,node_widgets/line_chart.rs,theme/system.rs}`, `gui/libs/viui-text/src/font_atlas.rs`, `gui/libs/viui-raster/src/canvas.rs`, `gui/libs/viui-cellos/src/input.rs`

## Implementation Steps
1. For each item, first write the review's repro as a failing host test, then fix it.
2. Run the gates listed in plan.md, then the `viui-managed-surface` lane (Cellos input path).

## Todo List
- [ ] list_view panics
- [ ] text_edit cursor
- [ ] glyph atlas limits
- [ ] constrain
- [ ] animations + has_timers
- [ ] overlay dismiss order
- [ ] re-entrant set
- [ ] line/label clipping, clip stack
- [ ] (0,0) rewrite → viui-cellos
- [ ] theme atomic

## Success Criteria
Every repro from the review is a passing test. Host tests and the gates are green. An idle viui-winit window uses 0 CPU after an animation ends.

## Risk Assessment
- Low.
- The Label clip and the line clipping could shift pixels at widget edges; the phase04 glyph lane and the viui frame tests guard this.
- Moving the `(0,0)` rewrite out of core changes Cellos input; the managed-surface lane clicks a real button.

## Security Considerations
A font file (`set_font`) and list data are untrusted input. Neither may crash the process after this phase.

## Next Steps
Phase 02 (focus) builds on a crash-free base.
