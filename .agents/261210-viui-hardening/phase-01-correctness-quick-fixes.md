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
- [x] list_view panics
- [x] text_edit cursor
- [x] glyph atlas limits
- [x] constrain
- [x] animations + has_timers
- [x] overlay dismiss order
- [x] re-entrant set
- [x] line/label clipping, clip stack
- [x] (0,0) rewrite → viui-cellos
- [x] theme atomic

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

## Results (2026-12-10)
| # | Fix | Test |
|---|---|---|
| 1 | `VirtualListView`: a slot holds `Option<(index, widget)>`, so placeholders build no row. `visible_rows` computes the slot count with a float ceil, saturates, and is capped by the item count, so `f32::MAX`/`INFINITY` viewports and item heights < 1 or NaN are safe. | `an_empty_list_lays_out_and_paints_nothing`, `an_unbounded_or_degenerate_viewport_does_not_overflow` |
| 2 | `TextEdit`: `char_floor` and `snapped_cursor` at every use; the paint slice uses them too. | `typing_after_the_text_was_replaced_in_the_same_tick_does_not_panic` |
| 3 | `GlyphAtlas`: sizes are normalized by `usable_px` (clamped to 128; invalid → 0, which draws and measures nothing) instead of asserted. A glyph over 64 Ki px keeps its advance and draws nothing. | `invalid_sizes_draw_and_measure_nothing`, `oversized_requests_render_at_the_maximum_size` (the old panic test was replaced) |
| 4 | `Constraints::constrain` is now `min(max).max(min)`: min wins, and NaN is ignored. | `constrain_never_panics_on_nan_or_inverted_bounds` |
| 5 | `AnimatedSignal` is `Clone`; clones share the tween, and `animate_to` takes `&self`. `has_timers` counts only *active* animations. | `a_kept_clone_drives_the_registered_animation`, `timers_end_when_the_animation_does` |
| 6 | Overlay: an outside press pops the top dismissable overlay *before* dispatch. | `a_press_on_another_dropdown_opens_it_instead_of_reselecting_the_first`; its negative control (old order) fails |
| 7 | Signals: a re-entrant `set` triggers one more pass (at most `MAX_RENOTIFY` = 8). | `a_clamping_subscriber_leaves_every_reader_on_the_final_value`, `a_subscriber_that_always_writes_stops_after_the_pass_cap` (replaces the old "skipped" test) |
| 8 | Lines: `viui_raster::clip_segment` (Liang–Barsky), used by `Canvas::line` and `FramebufferCanvas::draw_line`. A segment already inside is unchanged; the i32 overflow is gone. `Label` clips to its bounds. Clip stack overflow is counted. | `a_line_with_a_far_endpoint_draws_only_its_visible_pixels_quickly`, `a_line_inside_the_canvas_is_unchanged_by_clipping`, `a_chart_outlier_line_is_clipped_before_it_is_walked`, `clip_pushes_past_the_stack_depth_stay_balanced` |
| 9 | The core `(0,0)` pointer patching (and `ViApp.mouse_pos`) is removed. `viui_cellos::input` gives buttons and wheel the last move position (the cursor is kept across batches). | `buttons_and_wheel_take_the_last_move_position_including_the_origin`, `the_cursor_survives_between_batches` |
| 10 | The theme palette and serial are packed into one `AtomicU32` (Release/Acquire); the serial keeps 24 bits. | covered by the viui-cellos appearance test |

Also changed: robot-dashboard docs now describe the shared `AnimatedSignal`.

### Checks
- clippy for the gui workspace (rv64) with `-D warnings`: clean; `-p viui --features gles2`: clean; doom, tetris-c and tetris-lua `cargo check`: clean.
- host tests:

  | crate | passed | ignored |
  |---|---|---|
  | viui | 118 | 2 |
  | viui-cellos | 8 | 0 |
  | viui-raster | 9 | 0 |
  | viui-text | 8 | 0 |
  | compositor | 90 | 0 |
  | activator | 12 | 0 |
  | viui-winit (`--locked`) | 7 + 1 | 0 |
  | vi-compiler | all pass | 0 |

- viui-winit clippy: clean.
- standalone script: OK.
- lanes: `viui-managed-surface` passed (a real click on Cellos goes through the new cursor tracking); phase04 GUI passed all 268 checks (pixel-exact); Tier 3 Chrome x86 39/39 (the compositor draws through `Canvas::line`).
