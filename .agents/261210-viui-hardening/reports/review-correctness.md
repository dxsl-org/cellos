**VERDICT:** BLOCKED — the library isn't ready to split out as is. I found six problems a normal user will hit: keyboard focus is broken, the public API panics, "unbounded" layout has no defined meaning, overlay actions run in the wrong order, and finished animations stop the event loop from ever going idle.

I confirmed the findings marked **[verified]** with a throwaway test crate against `viui` (host target, now deleted). The rest come from reading the code. All paths are under `gui/libs/viui/src` unless they say otherwise.

## High

**[HIGH] Keyboard focus — `app_runner.rs:379-393`, `text_edit.rs:208-224,284,300-307`, `node.rs:690-705`**
- **Problem:** `Event::Focus`/`Blur` are never sent; nothing else in the repo uses them. A `TextEdit` gives itself focus on click and never loses it. `Char` and `KeyPress` go to every child, last child first, so the last focused field in tree order takes all typing.
- **[verified] Repro:** `column![TextEdit(a), TextEdit(b)]`; click b, click a, type `x` → `a=""`, `b="x"`.
- **[verified]** The runner swallows every Enter (`continue`), so `TextEdit::on_submit` never fires through `ViApp`.
- Tab focus (the ring in `FocusState`) is separate from `TextEdit.focused`, so after Tab-ing to a field you still can't type in it.
- **Fix (L):** one focus owner in `ViApp`, keyed by a path or id rather than a `Rect`. Send `Focus`/`Blur` on change. Send `KeyPress`/`Char` only to the focused node. Enter goes to the focused node's `event` first, then falls back to `activate`.

**[HIGH] Focus traversal stops at most containers — `node.rs:626-669`, `scroll_area.rs:156`, `card.rs:108`, `list_view.rs:839`**
- **Problem:** each container has to hand-write four recursive methods (`collect_focusable_bounds`, `activate_at`, `collect_dirty_handles`, events). Only Column, Row, FlexBox and the navigators write the focus ones. Anything inside a ScrollArea, Card or VirtualListView can't be reached by Tab or Enter.
- **[verified] Repro:** Tab then Enter on a Button inside a `ScrollArea` or a `Card` → 0 activations.
- `activate_at` finds its target by matching `Rect` exactly, so two focusable widgets with the same bounds (or bounds gone stale after a scroll) activate the wrong one.
- **Fix (M):** add `children()`/`children_mut()` to `ViNode` and implement the tree walks once, generically. Containers then only do layout and paint.

**[HIGH] Panics reachable from the public API**
- **[verified]** `VirtualListView` with an empty `VecProvider` → `index out of bounds` at `list_view.rs:512`. `ensure_slots` (`list_view.rs:626`) builds placeholder rows with `build_item(0)`.
- **[verified]** `VirtualListView` inside a `ScrollArea` → `attempt to add with overflow` at `list_view.rs:610`. The cause is `f32::MAX as usize + item_h`. In release it wraps instead. An `item_height` between 0 and 1, or NaN, makes `item_h as usize == 0`, which is a divide-by-zero panic.
- **[verified]** `TextEdit` with a stale cursor: a "Clear" button sets the text to `""`, then a `Char` arrives in the same `tick` batch → `is_char_boundary` panic at `text_edit.rs:222`. The cursor is only corrected in `remeasure()` at the start of a tick. Lines 190, 240 and 252 have the same hazard.
- **[verified]** `GlyphAtlas::measure`/`rasterize` assert that the size is in (0, 128] (`viui-text/src/font_atlas.rs:54-60`). That is reachable through `RenderCtx::draw_text_at_size` from any `Canvas` widget. A crafted font, or an extremely wide glyph at 128 px, hits the `expect("glyph exceeds the 64KiB…")` at `font_atlas.rs:156-160`. Since `ViApp::set_font` accepts arbitrary bytes, a bad font file can crash the app.
- `Constraints::constrain` uses `f32::clamp` (`layout.rs` around line 200), which panics if `min > max` or either is NaN; `Constraints` has public fields.
- **Fixes (S each):**
  - Placeholders become `bound_idx: None` with no widget.
  - Compute the slot count with float `ceil` (libm) and saturate.
  - Snap the cursor to a char boundary at every use.
  - Clamp with the existing `font_px` helper (`node_widgets/text/wrap.rs:37`) instead of asserting.
  - Skip, don't panic on, glyphs over budget.
  - `constrain` becomes `max(min).min(max)`.

**[HIGH] "Unbounded" has no defined meaning — `scroll_area.rs:85`, `flex_box.rs:837-840`**
- **Problem:** `ScrollArea` hands its child `h: f32::MAX`. Several widgets return `max.h` as their own size: FlexBox column, TabNavigator (`navigation/tab_nav.rs:76`), vertical Divider, vertical ProgressBar, VirtualListView, and a nested ScrollArea.
- **[verified]** A FlexBox column given unbounded height returns `h = 3.4e38`. Inside a ScrollArea that means it scrolls into empty space forever, and with `Justify::Center` the children are placed at y ≈ 1.7e38.
- `Canvas` already solved this locally with `offered()` (`canvas.rs:74-80`).
- **Fix (M):** make `f32::INFINITY` the documented "unbounded" value. Add `Constraints::{is_bounded_w,is_bounded_h}` and a "fill or natural size" helper, then check every place that returns `max` as a size against it.

**[HIGH] Overlay dismiss runs in the wrong order — `app_runner.rs:465-483,655-685`**
- **Problem:** when you click outside an open popup, the runner queues `Pop` *after* the click has been handled. Clicking another dropdown's trigger therefore queues `[Push(B), Pop]`: B's popup is pushed and immediately popped, and A's stays open.
- **[verified] Repro:** open dropdown A, click B's trigger, then click A's second row → A's selection changes to `"a2"` and B never opened.
- Also:
  - Only the topmost overlay gets events (`app_runner.rs:694-701`).
  - `OverlayEntry::anchor_bounds` is never read; overlays are laid out against the whole screen (`app_runner.rs:546-548`).
  - The dropdown popup is capped at 200 px (`dropdown.rs:210`) but still paints every item with no clip (`dropdown.rs:234`). Items past 200 px show up but can't be clicked.
- **Fix (S/M):** handle the outside-dismiss before dispatching the click, or give `Pop` a target entry id. Clip or scroll the popup.

## Medium

**[MED] Re-entrant `set` leaves `Computed` values stale — `signal.rs:145-148`**
- **[verified] Repro:** a subscriber clamps the signal (`if v > 10 { w.set(10) }`) and `s.set(50)` → `s=10` but `doubled=100`, permanently.
- **Fix (S):** if the value changed during a notify pass, run the pass again (a generation counter with a bounded loop).

**[MED] Finished animations keep timers alive forever — `app_runner.rs:243-245,348-352`**
- `animations` is never pruned, so `has_timers()` stays true. `viui-winit/src/app.rs:215` then keeps requesting frames and never idles.
- **[verified]:** `has_timers()` is true after the tween has finished.
- **Fix (S):** `retain(|a| a.is_active())`.

**[MED] Widgets paint outside their bounds, which breaks dirty-rect repaint — `node_widgets/label.rs:85-89`, `node_widgets/line_chart.rs:123-212`, `canvas.rs` `draw_line`, `viui-raster/src/canvas.rs:65-86`**
- **Label:** layout shrinks its bounds to fit, but paint draws the whole string. When an overflowing label changes text without changing width, only the clipped rect is repainted and the old ink beyond it stays on screen.
- **LineChart:** it has no clip, and Bresenham walks every pixel before clipping. **[verified]** `y_range(0,10)` with one point at `1e7` → **542 ms per paint** in a release build. An outlier of `3e8` scales to tens of seconds.
- **Fix (S/M):** clip line segments to the active clip rectangle before stepping (Liang–Barsky). Have leaf widgets that can overflow, or `paint_children` itself, push a clip of their bounds.

**[MED] FlexBox layout cost multiplies with nesting depth — `flex_box.rs:366/371,617,671,685,875/880`**
- Each child is laid out at least 3 times per pass: `measure_line`, Pass A and Pass B. A cross-axis offset adds one more, and wrapping adds `compute_lines`. Nested FlexBoxes therefore cost about 3^depth.
- Side effects in `layout` (VirtualListView rebuilding rows, TabNav `ensure_page`) repeat at the fake origin 99,999.
- **Fix (M/L):** split a side-effect-free `measure(constraints) -> Size` from `layout`, or cache results by constraints.

**[MED] Each scroll notch triggers a full relayout — `scroll_area.rs:143-149`, `list_view.rs:832-835`, `app_runner.rs:537-585`**
- One wheel notch means layout of the whole tree, a full-surface repaint, and rebuilding every signal subscription.
- `scroll_y` is not clamped again during layout (`scroll_area.rs:75`), so if the content shrinks the viewport stays blank until the user scrolls.
- **Fix (M):** apply the scroll offset at paint and hit-test time instead of relaying out, and clamp in `layout`.

**[MED] VirtualListView rows are inert — `list_view.rs:757-845`**
- Row widgets never receive events (`_ => false`) and never subscribe to dirty marks; only `selected` is subscribed. The provider's items signal isn't watched, so changing the items leaves stale rows until you scroll.
- Fling momentum only advances when an input event arrives, not with time (also in ListView, `list_view.rs:347-357`).
- **Fix (M):** forward events and dirty subscriptions to the bound slots, subscribe to provider changes, and drive fling with an `Animatable`.

**[MED] Glyph cache clears everything when full — `viui-text/src/font_atlas.rs:126-131`**
- At 512 glyphs or 256 KiB the whole cache is dropped. A screen with more distinct glyphs than that (CJK, a long markdown document) re-rasterizes every frame.
- **Fix (S/M):** LRU or clock eviction, with a configurable budget.

## Low

**[LOW] Cellos input quirk in core — `app_runner.rs:407-431`**
- Presses at (0,0) are rewritten to the last mouse position. That is a Cellos input workaround living in core, and it corrupts genuine corner clicks under winit.
- **Fix (S):** move it into `viui-cellos::input`.

**[LOW] Clip stack overflow — `canvas.rs:594-613`**
- Past 16 levels, `clip_push` is silently ignored but `clip_pop` still decrements, so the stack ends up unbalanced.
- **Fix (S):** keep an overflow counter.

**[LOW] Allocations every frame**
- `prefix_sum` runs on every paint *and* every `MouseMove` (`list_view.rs:171,258`).
- LineChart calls `format!` and `downsample` on every paint.
- Each container allocates a `Vec` in every `collect_*` call.
- **Fix (S):** cache the prefix sums in layout, and pass a `&mut Vec` for the collectors to fill.

**[LOW] Theme serial race — `theme/system.rs:27-34`**
- Palette and serial are stored separately with `Relaxed` ordering. On multi-core hardware a reader can record the new serial with the old palette and keep it for good — the comment says this "delays one frame", which is wrong.
- **Fix (S):** pack both into one `AtomicU32`, or use Release/Acquire.

**[LOW] Hard-coded sizes**
- ListView is capped at 200 px tall (`list_view.rs:190`), DropDown at 200 px wide, Dialog is a fixed 160 px.
- `layout::Length` exists but no widget uses it.
- **Fix (M):** standardize on a `Length` width/height for every widget.

**[LOW] Modal dialogs ignore the keyboard**
- A blocking Dialog has no focusable children, and Enter is skipped while a blocking overlay is up (`app_runner.rs:384-385`).
- `PopAll` and Escape aren't wired to anything.

## Keep as is
- **`PixelTarget` contract:** `FramebufferCanvas::new` and `viui-raster` `Canvas::new` clamp to the real buffer and stride, so a wrong buffer loses pixels instead of breaking memory safety. Also keep `forbid(unsafe_code)` and the finite checks in `clipped_damage`.
- **`BufferTarget` damage union** is computed in i64, so it can't overflow.
- **Repaint split:** `DirtyRect` plus `Measure` probes let text be re-measured without a layout pass, and `EventCx::repaint`/`relayout` separate the two kinds of request clearly. Culling in `paint_children` is right once widgets stay inside their bounds.
- **Signals:** subscriptions are pruned when their handle is dropped, so the list stays bounded, and `WeakSignal` probes avoid self-reference cycles.
- **`font_px` clamping** in text wrapping and markdown is the right pattern to use across the whole API.
- **`no_std`:** `ab_glyph` uses `libm` and other dependencies have `default-features = false`. The core and text crates have no hidden `std` use.