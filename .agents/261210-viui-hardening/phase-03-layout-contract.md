# Phase 03: Layout contract

## Context Links
- [plan.md](plan.md) · [review-correctness](reports/review-correctness.md) High §Unbounded, Med §FlexBox cost, §Scroll relayout

## Overview
Define what an unbounded constraint means, stop FlexBox layout cost from growing as 3^depth, and make scrolling cheap.

## Key Insights
- `ScrollArea` passes `f32::MAX` down, and six widgets return `max` as their own size. `Canvas::offered()` already does the right thing locally.
- `layout` both measures and has side effects (VirtualListView, TabNav), so FlexBox calls it 3–4× per child at a fake origin.

## Requirements
- `f32::INFINITY` is the documented "unbounded" value. `Constraints::{bounded_w, bounded_h}` and a fill-or-natural helper are used by every widget that returns `max`.
- `ViNode::measure(&mut self, &mut LayoutCx, Constraints) -> Size` has no side effects. Its default calls `layout` at a scratch origin, which is enough for leaves; containers and widgets with side effects (VirtualListView, TabNav) override it. FlexBox measures, then lays out exactly once at the real origin. `LayoutCx` (from phase 04's surface) is introduced here.
- ScrollArea and ListView apply the offset at paint and hit-test time, with no relayout per wheel notch, and clamp `scroll_y` in layout.
- `Length` sizes (`width`/`height`) on widgets replace the hard-coded 200 px / 160 px.

## Architecture
Layout protocol: measure (pure), then layout (positions, once), then paint. `LayoutCx` carries the font, scale and theme.

## Related Code Files
`gui/libs/viui/src/{layout.rs,node.rs,node_widgets/{flex_box,scroll_area,list_view,divider,progress_bar,dropdown,dialog}.rs,navigation/tab_nav.rs}`

## Implementation Steps
1. Introduce `LayoutCx` and the `measure` default.
2. Define unbounded and update the six widgets.
3. Rework FlexBox to measure, then lay out once.
4. Move scroll to paint and hit-test time.
5. Add `Length` sizing.
6. Measure with `bench_retained` and the markdown bench before and after.

## Todo List
- [x] LayoutCx + measure
- [x] unbounded contract
- [x] FlexBox single layout
- [x] scroll without relayout
- [x] Length sizing
- [x] bench

## Success Criteria
- A flex column inside a ScrollArea has its natural height.
- Nested FlexBox layout cost is linear in depth (bench).
- A wheel notch triggers no layout (test counts layouts).
- The bench shows no regression > 5 %.

## Risk Assessment
Medium: layout changes move pixels. Pixel-exact lanes (phase04 GUI) and the viui frame tests are the guard, and intended changes are reviewed with screenshots.

## Security Considerations
Unbounded sizes must never reach a `usize` cast (overflow class from phase 01).

## Next Steps
Phase 04 settles the names of what phases 02–03 added.

## Results (2026-12-10)

### Layout API
- **`LayoutCx { font, theme }`** (`layout_cx.rs`, re-exported as `viui::layout::LayoutCx`) replaces the `&mut FontContext` parameter of `layout`. Each `LayoutCx` is a new pass (`pass()` id), so per-pass caches cannot go stale.
- **`ViNode::measure`** defaults to `layout`, which is enough for leaves. The containers override it to measure their children: Column, Row, Card (via the shared `arrange`), FlexBox, ScrollArea, TouchArea, StackNavigator, TabNavigator, VirtualListView.

### Unbounded constraints
- `layout::UNBOUNDED = f32::INFINITY` is documented on `Constraints`, along with `Constraints::{fill_w, fill_h}` and `Length::resolve(available, natural)`.
- ScrollArea gives its content `UNBOUNDED` height.
- These widgets now take a finite natural size when unbounded: TextEdit, Slider, CheckBox, Divider, ProgressBar, ListView, VirtualListView, FlexBox (main axis), ScrollArea, TabNavigator, Canvas.

### FlexBox
- New `flex_layout.rs`: children are measured (cached per child, per pass, two entries), then each is laid out once at its final origin. The dummy-origin re-layouts and the cross-offset re-layout are gone.
- When unbounded, there is no free space: flex children take their natural size, and Justify/AlignContent add nothing.

### Scrolling
- ScrollArea and VirtualListView scroll through `EventCx::relayout_in_place()`: only the node and its subtree are laid out again (`ViNode::layout_in_place`, walked by `tree::layout_in_place`), and only the viewport is repainted. `ViApp` then refreshes the focus list and subscriptions.
- `scroll_y` is clamped on every layout.
- **Deviation from "offset at paint time":** bounds stay screen-space. Popups, the focus ring, hit-testing and dirty rects all rely on that, and a paint-time translation would have broken each of them.

### `Length` sizing
| Widget | `width` default | `height` default |
|---|---|---|
| ListView | `Fill` | `Fixed(200)` (was a hard cap) |
| DropDown | `Fixed(200)` | — |
| Dialog | `Fixed(320)` | `Fixed(160)` |
| TextEdit | `Fill` | — |
| Slider | `Fill` | — |
| VirtualListView | `Fill` | `Fill` |
| Canvas | `Fill` | `Fill` |

- Canvas `width`/`height` are now `impl Into<Length>`; `f32` still works through `From<f32> for Length`.
- The defaults keep every old size.

### Tests
- `every_filling_widget_takes_a_finite_size_when_unbounded`
- `a_centred_flex_column_in_a_scroll_area_has_its_natural_height` (it was 3.4e38 tall, with centred children at y ≈ 1.7e38)
- `nested_flex_boxes_size_each_leaf_a_bounded_number_of_times` (≤ 3·depth+1; the old algorithm grew as ~3^depth)
- `length_resolves_against_bounded_and_unbounded_space`
- `a_wheel_notch_lays_out_only_the_scrolled_content` (root layouts stay at 1; the content moves 30 px)
- `the_offset_is_clamped_when_the_content_shrinks`

### Bench
`bench_retained` and `bench_markdown`, release, `--test-threads=1`; HEAD before vs after, medians of 3 vs 5 runs:

| Scenario | Size | Before (µs) | After (µs) | Change |
|---|---:|---:|---:|---:|
| M1 edit one block | 5000 | 2691 | 2609 | −3.0 % |
| M2 scroll | 5000 | 841 | 830 | −1.3 % |
| S1 progress value | 100 | 33 | 33 | 0.0 % |
| S1 progress value | 1000 | 36 | 34 | −5.6 % |
| S1 progress value | 5000 | 41 | 41 | 0.0 % |
| S2 text, same width | 100 | 4 | 4 | 0.0 % |
| S2 text, same width | 1000 | 5 | 5 | 0.0 % |
| S2 text, same width | 5000 | 11 | 11 | 0.0 % |
| S3 text, new width | 100 | 1219 | 1207 | −1.0 % |
| S3 text, new width | 1000 | 1838 | 1809 | −1.6 % |
| S3 text, new width | 5000 | 4653 | 4514 | −3.0 % |
| S4 hover between buttons | 100 | 5 | 5 | 0.0 % |
| S4 hover between buttons | 1000 | 13 | 12 | −7.7 % |
| S4 hover between buttons | 5000 | 51 | 49 | −3.9 % |
| S5 click (press+release) | 100 | 6 | 6 | 0.0 % |
| S5 click (press+release) | 1000 | 17 | 16 | −5.9 % |
| S5 click (press+release) | 5000 | 70 | 66 | −5.7 % |

No scenario regresses. M2's ScrollArea is the whole screen, so repainting only the viewport saves nothing there.

### Checks
- clippy: the gui workspace for rv64 and `-p viui --features gles2`, both with `-D warnings`, are clean. doom, tetris-c and tetris-lua build.
- Host tests pass:

  | Crate | Passed | Ignored |
  |---|---:|---:|
  | viui | 129 | 2 |
  | viui-cellos | 8 | 0 |
  | viui-raster | 9 | 0 |
  | viui-text | 8 | 0 |
  | compositor | 90 | 0 |
  | activator | 12 | 0 |

- viui-winit: tests and clippy pass; the Windows and macOS cross checks pass.
- vi-compiler tests and the standalone script pass.
- Lanes:
  - `viui-managed-surface` passes;
  - phase04 GUI passes all 268 checks, pixel-exact;
  - the Xvfb desktop screenshots, before and after the clicks, are pixel-identical to phase 02's.
