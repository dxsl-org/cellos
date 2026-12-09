**VERDICT:** BLOCKED for a first crates.io publish. The core rendering contract is sound, but the public surface still exposes an unfinished GPU path, two features that can't currently be used as shipped (navigation and dropdown/dialog under Cellos), Cellos-specific shell helpers, and no `#[non_exhaustive]` anything. Everything below can be fixed before 0.3. Once published, an item can only be yanked, never removed, so the surface has to be settled first.

I only read code. Paths are relative to `gui/libs/`. The one command I ran was `cargo rustdoc -p viui -- -W missing_docs`, which reports about 340 public items with no docs.

## High

**[HIGH] Overlay widgets don't compose with app construction.**
- **Evidence:** `viui/src/build.rs` `dropdown(.., queue: OverlayActionQueue)`, `node_widgets/dropdown.rs:55`, and `Dialog::alert/confirm` (`dialog.rs:60,89`) all need the app's queue before the tree exists. `ViApp::with_action_queue` (`app_runner.rs:236`) takes `self` by value. `viui-cellos/src/managed_surface.rs:43` builds the `ViApp` itself and only exposes `app_mut()`.
- **Problem:** on Cellos, a tree that contains a dropdown or dialog can't be connected to the app at all. On winit it only works through `run_app`.
- **Fix:** give `EventCx` an overlay handle (`cx.push_overlay`, `cx.pop_overlay`, `cx.toast`). Remove the queue parameter from every constructor and make `OverlayActionQueue`, `new_action_queue` and `with_action_queue` `pub(crate)`. **M.**
- **Rollback:** a plain revert today. Not reversible once published.

**[HIGH] The GPU skeleton is public and placed at the crate root.**
- **Evidence:** `viui/src/lib.rs:37-43` and `:59-60` re-export `GpuRenderer`, `CpuExecutor` and `CommandExecutor` at the root, while `ViApp` and `TargetRenderer` are not. Nothing outside `viui` uses these types.
- **Problems:**
  - `GpuRenderer` fixes its size at `new` (`gpu_renderer.rs:31`), so it can't follow a resize.
  - `CpuExecutor` owns its target instead of using `SharedTarget`, so it can't be used with the lifecycle runners.
  - It replays text with its own default Inter (`executor.rs:40,101`), yet `gpu_renderer.rs:20` calls it a "drop-in replacement". With `ViApp::set_font` (which viui-winit always calls), text is measured in one font and drawn in another.
  - `gles2` is stubs only.
- **Fix:** delete these modules, or make them `pub(crate)` behind an `unstable-gpu` feature. `ViRenderer` remains the extension seam. **S.**
- **Rollback:** revert.

**[HIGH] Animations never end, so the desktop adapter busy-ticks forever.**
- **Evidence:**
  - `app_runner.rs:349` ticks every animation and never removes one.
  - `Animatable::is_active` (`animation.rs:40`) is never called.
  - `has_timers` (`app_runner.rs:244`) stays `true` once anything has been added.
  - `viui-winit/src/app.rs:215` then schedules a redraw at 60 Hz for the life of the window.
  - `AnimatedSignal` is moved into a `Box`, so `animate_to` can't be called after `add_animation`. `robot-dashboard/src/main.rs:25-29` documents a workaround for this.
- **Fix:** prune inactive animations and have `has_timers` check `is_active`. Make `AnimatedSignal` a shared handle (Rc inside, `Clone`) or have `add_animation` return a handle. **S–M.**
- **Rollback:** revert.

## Med

**[MED] `navigation` is scaffolding that doesn't work.** `StackNavigator::push(&mut self)` (`navigation/stack_nav.rs:58`) can't be reached once the navigator is the root, because `ViApp` keeps the root as an opaque `Box<dyn ViNode>`. Nothing drives `tick_animation`, and `event` returns `true` while animating (`:134`), so the first `push` would block input permanently. Nothing outside `viui` uses `StackNavigator` or `TabNavigator`. **Fix:** remove or hide the module until it is driven by a `Signal<K>` route. **S.**

**[MED] Cellos input workaround lives in core.** `app_runner.rs:395-430` replaces the position of any press, release or scroll at `(0,0)` with the last cursor position, because `viui-cellos/src/input.rs:108,117` sends `(0,0)`. A real event at the origin, or a synthetic one from tests or automation, gets rewritten. viui-winit already tracks the cursor itself. **Fix:** do the tracking in a stateful viui-cellos converter and make `pos` authoritative. **S.**

**[MED] Cellos app chrome is in core `surface`.**
- **Evidence:** `surface/components.rs` contains `PlacesSidebar` (`:158`), `AddressBar` (`:805`), `NavigationButtons` (`:842`), `GridView` and `Toolbar`. Only the Cellos files and ocel apps use them.
- **Problems:**
  - `pub use components::*` (`surface.rs:11`) creates `surface::ListView` alongside `node_widgets::ListView`.
  - It introduces a third text stack (`viui_text::typography::TextFonts`) and integer coordinates.
  - The API is unit structs with `render` functions taking 7–9 positional arguments.
- **Fix:** move these into a `viui-cellos::chrome` module (or a separate crate). Keep only the primitive helpers (`fill_rect`, `draw_icon`, …) in core. **M.**

**[MED] `ViTheme` carries Cellos shell tokens and duplicate API.**
- `taskbar_*` and `spotlight_*` (`theme.rs:120-140`), session `tab_*`, `reader_*` and `badge_dirty` are Cellos shell concepts.
- `KioskTheme` and `RobotTheme` have no consumers.
- `theme_for_palette` (`:664`) duplicates `SystemPalette::theme()` (`theme/system.rs:18`).
- `ThemePreferenceState` (`:674`, `update_from_raw` "from IPC") is used only by the Cellos desktop.
- `font_size_*` return `u16` (`:43`) while every other size is `f32`.
- **Fix:** keep only widget tokens in core, put the shell tokens in an extension trait in viui-cellos, and move `ThemePreferenceState` there. **M.**

**[MED] Widget constructors and names are inconsistent.**
- **Inconsistencies:**
  - `node_widgets.rs:33-48` re-exports some widgets but not `Button`, `Label`, `Slider`, `ProgressBar`, `TouchArea`, `Column`, `Row` or `Canvas`.
  - `BarChart`, `LineChart`, `Image` and `DropDown` take `Signal<T>` rather than `Value<T>` (`bar_chart.rs:34`, `image.rs:35`).
  - Container `new` takes `Box<dyn ViNode>` while the builders take `impl IntoNode`. `ViApp::new` and `ManagedSurfaceApp::new` also take `Box`.
  - `Button::new` requires a closure; `button()` does not.
  - The same concept is called `spacing` on `Column`/`Row` and `gap` on `FlexBox`.
  - `padding` is an `f32` even though `layout::Padding` exists. `Length` and `Padding` are in the prelude (`prelude.rs:14`) but no widget uses them.
  - There are two stacking systems: `column!`/`row!` and `flex_column()`/`flex_row()`.
  - There are no builders for charts, `Dialog` or `VirtualListView`.
  - vi-compiler generates deep paths (`codegen/element.rs:41` `viui::node_widgets::column::Column::new(`, `codegen/flex.rs:10`), so module paths are effectively public API.
- **Fix:** one flat `widgets` module; `Value<T>` and `impl IntoNode` everywhere; settle on one spacing name; make `Column`/`Row` thin presets over `FlexBox` or drop them; route generated code only through `build::`. **M.**

**[MED] Runner internals and fields are public.**
- `Column.children/spacing/padding` (`column.rs:18-21`) and `Button.label/on_click`. There are 115 undocumented `pub` fields in total.
- `ToastEntry` (`toast.rs:53`) and `OverlayEntry` fields.
- `FontContext.atlas` (`font_context.rs:7`) exposes `viui_text::GlyphAtlas`.
- `DirtyRegion = Rc<RefCell<DirtyRect>>` (`dirty.rs:18`) with `take_measures` and `take_layout_dirty`.
- The `markdown::parse` AST (`node_widgets/markdown.rs:6-9`).
- **Fix:** make fields private behind builder methods, wrap `DirtyRegion` in a newtype exposing only `mark`/`mark_measure`, and make the rest `pub(crate)` or `#[doc(hidden)]`. **M.**

**[MED] The canvas trait leaks dependencies and CPU details.**
- `ViCanvas::draw_text_scaled` takes `&mut viui_text::font_atlas::GlyphAtlas` (`canvas.rs:~141`). The `surface` helpers take `TextFonts` and re-export `viui_raster` items. As a result, a major version bump in viui-text or viui-raster (both MPL) forces a major bump of viui.
- `ViCanvas::stride` (`:164`) is a CPU-buffer detail on what is meant to be an abstract trait.
- There are two text paths: bitmap `draw_text(TextStyle{size_px:u16})` and `draw_text_scaled(f32)`.
- `Color(pub u32)` exposes its representation, and its doc mentions "VirtIO GPU wire format" (`:11-13`).
- **Fix:** an opaque viui font handle, drop `stride`, keep one text method, make the `Color` field private. **M.**

**[MED] The `ViNode` signature will be hard to extend.** `layout` takes a bare `&mut FontContext` (`node.rs:29-33`), while `paint` and `event` take context structs. Adding scale, theme or locale to layout later would be a breaking change. **Fix:** introduce `LayoutCx` now. **S.**

**[MED] Nothing is `#[non_exhaustive]`.** That includes `Event` (`event.rs:44`), `KeyCode` (`:16`), `Modifiers` (public fields, `:34`), `PixelFormat` (`target.rs:13`), `SystemPalette`, `OverlayAction`, `ToastKind`, `Length` and `MarkdownBlock`. Gaps that will need new variants already exist:
- `KeyCode` has no `Space` or letter keys, and both adapters drop `Char` while Ctrl is held (`viui-cellos/src/input.rs:84`, `viui-winit/src/events.rs:42`). Ctrl+S/C/V can't be seen by any widget.
- `Scroll` has only `delta_y`.
- `Modifiers` has no logo key.
- `PixelFormat` has no RGBA.

**Fix:** add `#[non_exhaustive]`, a `Modifiers` constructor, a `KeyCode` variant for characters, and `delta_x`. **S–M.**

**[MED] The two adapters have different shapes.**

| | viui-cellos | viui-winit |
|---|---|---|
| Entry point | `ManagedSurfaceApp::new(Box<dyn ViNode>, ViSurface)` | `run(title, size, FnOnce()->Box<dyn ViNode>)` / `run_app(.., FnOnce(Box<dyn ViRenderer>, f32)->ViApp)` |
| Who owns the loop | The caller (`tick → ManagedTick`) | The adapter |
| Errors | — | `Result<(), String>` |
| Modules | `input`, `appearance`, `window_lifecycle` | `events`, `present` |

- viui-winit's public `present::Presenter` exposes softbuffer and winit types.
- viui-cellos has no way to supply a ready-made `ViApp`.
- `ClosePolicy::Ask` is silently changed to `Reject` (`managed_surface.rs:55-61`).

**Fix:** both adapters accept the same `FnOnce(Box<dyn ViRenderer>, f32) -> ViApp` maker; add a typed `Error`; rename winit `events` to `input`; `#[doc(hidden)]` or a stable contract for `present`/`events`; reject `Ask` at the type level. **M.**

## Low

- **[LOW] Prefixes and naming.** `ViNode`, `ViCanvas`, `ViTheme`, `ViRenderer` and `ViApp` sit next to unprefixed `Signal`, `Value`, `Label` and `FlexBox`. Builder and type names also disagree (`checkbox`/`CheckBox`, `dropdown`/`DropDown`, `text`/`Label`, `progress`/`ProgressBar`). Recommendation: drop the `Vi` prefix since the crate name already namespaces things, re-export `App`, `Node`, `Theme`, `Renderer`, `TargetRenderer` and `BufferTarget` at the root, and do it in one mechanical rename that includes vi-compiler's generated code. **M.**
- **[LOW] Prelude.** It mixes app-facing items with widget-author items (`FramebufferCanvas`, `Constraints`, `ViNode`), leaves out `ViApp`, and glob-imports generic names (`text`, `image`, `list`, `space`, `scroll`, `canvas`). Split it into `prelude` and `prelude::widget`. **S.**
- **[LOW] Signals.** `Computed` has no `map` or `Clone`, so it can't be chained. `Value`'s `Deref` exposes `set` on computed outputs. Calling `set` on a signal from inside its own subscriber silently skips notification (`signal.rs:11-13`); add a `debug_assert`. **S.**
- **[LOW] Docs and manifest.**
  - Stale terms: "Path A/B", "G1/G2", "v2 widget trait" (`node.rs:19`), "cell's main loop" (`app_runner.rs:164`).
  - The manifest has no `repository`, `readme`, `keywords`, `categories` or `rust-version`.
  - No crate uses `#![feature]`, but the stable toolchain is never checked.
  - **S.**
- **[LOW] Macro versioning.** Code generated by `vi_design!` hard-codes `viui::` paths, so viui-macros and vi-compiler need an exact-version (`=`) requirement or a route through `viui::__private`. **S.**
- **[LOW] Global theme.** The process-global system theme statics (`theme/system.rs:13-14`) can't express a different theme per window on the desktop. Document it.

## Proposed 0.x surface

- **Crate root:** `App`, `Node`, `IntoNode`, `Signal`, `Computed`, `Value`, `Theme`, `PixelTarget`, `BufferTarget`, `TargetRenderer`, plus the `column!`, `row!` and `vi_design!` macros.
- **Public modules:** `build`, `widgets` (flat), `node` (`LayoutCx`/`RenderCtx`/`EventCx`), `render` (`Renderer`, `Canvas` trait), `layout`, `event`, `theme`, `animation`, `signal`.
- **Crate-private or hidden:** `dirty`, `font_context` internals, the overlay queue, `gpu_*`, the markdown parser, `ToastEntry`.
- **Moved out of core:** `surface::components`, the shell theme tokens, `ThemePreferenceState`.

## Keep as is

- The `PixelTarget` contract (`target.rs:42`): small, safe-clamping, with an explicit damage model. `BufferTarget` covers headless use.
- `TargetRenderer` and `SharedTarget`, which let a renderer and a lifecycle runner share one target (`renderer.rs:55-92`).
- `#![no_std]`, `#![forbid(unsafe_code)]`, no OS dependencies, and the standalone gate script.
- The `build` design: one function per widget returning the concrete type, the blanket `IntoNode` impl, and macro hygiene through `$crate::__private`.
- The `Value<T>` `From` impls that unify constants, `Signal`, `&Signal` and `Computed`.
- `EventCx`'s separate `repaint`/`relayout`, where consuming an event does not imply a repaint.
- `WeakSignal` breaking cycles in `map`, and the pruning of dead subscriptions.
- The viui-cellos `Surface` newtype with `Deref`, the `appearance::sync` mapping, and the viui-winit presenter that copies only damaged rows depending on buffer age.