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
- [ ] LayoutCx + measure
- [ ] unbounded contract
- [ ] FlexBox single layout
- [ ] scroll without relayout
- [ ] Length sizing
- [ ] bench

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
