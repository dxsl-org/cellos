# Lipos Reactive-v2 Guide

> Lipos' canonical native UI API is a `no_std + alloc` retained `Node` tree driven by `Signal<T>` values.

## Availability and boundaries

The reactive-v2 library surface is implemented. Product or platform qualification is separate: it still requires the supported build lane, signed App Cell, input-to-render integration, compositor damage validation, and target-hardware evidence. This guide makes no performance, compositor-availability, or deployment guarantee.

Lipos builds a retained tree from `Signal<T>`, `Node`, `App`, and the widgets in `lipos::widgets`.

It creates no hidden event loop. The App Cell owns its surface, collects input, and explicitly calls `tick()` or `tick_with_dt()`.

## Reactive-v2 application

```rust

extern crate alloc;

use alloc::{boxed::Box, string::String, vec::Vec};
use lipos::{
    build::column_of,
    event::Event,
    signal::SubscriptionHandle,
    widgets::{Button, Label},
    App, BufferTarget, Node, Signal, TargetRenderer,
};

fn build_headless_ui() {
let count = Signal::new(0i32);
let increment = count.clone();
let (count_text, count_text_subscription): (Signal<String>, SubscriptionHandle) = count
    .map(|value| alloc::format!("Count: {value}"))
    .into_parts();

let mut children: Vec<Box<dyn Node>> = Vec::new();
children.push(Box::new(Label::new(count_text)));
children.push(Box::new(Button::new("Increment", move || {
    increment.update(|value| *value += 1);
})));

let root = column_of(children);
let mut app = App::new(Box::new(root), Box::new(TargetRenderer::new(BufferTarget::new(320, 120))));

// Keep this handle alive for as long as the derived signal must update.
let _subscriptions = [count_text_subscription];
let events: [Event; 0] = [];
app.tick(&events); // First tick lays out and renders the complete frame.
}
```

`TargetRenderer` draws into any `PixelTarget`: the platform's pixel buffer plus damage reporting. With `BufferTarget` (an in-process BGRA buffer) it is the headless/test renderer. A displayed App Cell instead creates its own `ostd::display::ViSurface`, which is a `PixelTarget`, and passes it to `TargetRenderer::new`. Lipos paints into that app-owned surface; the compositor does not own the widget tree or application state.

### Signals, derived values, and subscriptions

`Signal::set` and `Signal::update` synchronously notify live subscribers before returning. Clones share the same value. A subscription remains active only while its `SubscriptionHandle` is stored somewhere live:

```rust
use lipos::signal::Signal;

fn derived_signal_updates_synchronously() {
let temperature = Signal::new(20i32);
let alarm = temperature.map(|value| *value >= 80);

assert!(!*alarm.get());
temperature.set(90);
assert!(*alarm.get());
}
```

Use `Computed::into_parts()` when a widget needs the derived `Signal<T>` itself, and retain the returned handle as in the application example. Calling `set` from a subscriber updates the stored value but does not recursively start another notification pass; schedule dependent work through the App Cell's next frame when it needs a separate pass.

After layout, reactive widgets subscribe to their signals. Paint-only updates mark cached bounds dirty and repaint without layout. Text content updates also invalidate layout because proportional advances can change intrinsic size and sibling positions. A consumed input event and `App::mark_dirty()` request a full layout and repaint.

### Explicit input and frame driving

A Cell collects its own input and decides when to render. A typical loop buffers events until its frame deadline, then advances animations and renders.

`lipos` itself has no Cellos dependency. The Cellos glue is in the `lipos-cellos` crate:
- `Surface` wraps a `ViSurface` as a `PixelTarget`;
- `window_lifecycle` handles resize, minimize and close;
- `managed_surface::ManagedSurfaceApp` runs one `App` on one surface;
- `input` collects input events;
- `appearance::sync` feeds the compositor's palette into `lipos::theme`.

`lipos-cellos` calls `appearance::sync` on its own receive paths. A loop that polls ostd directly calls it before reading `lipos::theme::system_serial`.

```rust
extern crate alloc;

use alloc::vec::Vec;
use lipos::{event::Event, App};

fn tick_frame(app: &mut App, elapsed_ms: u32) {
    let mut pending_events: Vec<Event> = Vec::new();
    pending_events.extend(lipos_cellos::input::collect_input_events(32));
    app.tick_with_dt(&pending_events, elapsed_ms);
}
```

`tick()` is equivalent to `tick_with_dt(events, 0)`. It does not advance animations. Both methods return `true` exactly when a frame was rendered, so an application can use that result for any app-owned presentation bookkeeping.

## Nodes and widgets

`Node` implementations cache their final `Rect` in `layout()`. They use that same rectangle for `paint()`, hit testing, and signal dirty subscriptions. Node widgets include labels, buttons, checkboxes, sliders, progress bars, text editing, lists, charts, navigation, and overlays.

Buttons invoke their callback synchronously only after a left press followed by a left release inside their bounds. Signal-driven labels and other reactive widgets mark their cached bounds dirty when their source signals change.

GUI typography defaults to the bundled static Inter Regular font at 16px, rendered with grayscale coverage antialiasing. `Node::layout(constraints, &mut FontContext)` and the v1 `ViWidget` layout trait receive the same context used by paint; containers forward it to children. Widths include NFC normalization and kerning, and vertical alignment uses the font's line metrics. `App::with_font(bytes, size)` replaces both layout and framebuffer paint typography; invalid bytes retain Inter.

Low-level `FramebufferCanvas::draw_text` remains an explicit bitmap/debug primitive; GUI widgets use `draw_text_scaled`. GPU command recording is not hardware text rendering: `CpuExecutor` caches Inter and rasterizes recorded text at playback, while the GLES2 backend explicitly reports unsupported scalable text. Recorded commands do not carry custom font identities, so custom fonts require the framebuffer renderer.

Each repaint clears its damage clip to the theme's opaque background before replaying the intersecting content, so grayscale glyph coverage does not accumulate and replaced text does not leave stale ink. Elm/window full-frame paths clear their whole surface. Recorded text stores its exact `f32` pixel size (including fractional and subpixel sizes); CPU playback preserves the recording clip stack.

Bundled fonts borrow static TTF data and rasterize outlines on demand using
`ab_glyph` (`no_std` + `libm`); only requested glyph bitmaps are cached.
Each face's bitmap cache is bounded to 512 entries and a 256KiB reclamation
threshold; a miss at the threshold discards old entries. Missing glyphs
share one entry rather than growing with unsupported Unicode scalars.
Layout reads font metrics without rasterizing or allocating. Cells still
need heap space for their widget tree and glyph cache; the desktop, console,
dashboard and managed demo initialize a 4MiB custom heap before allocations.
Supported scalable sizes are finite values in `(0, 128]` pixels. Custom font
contexts reject unsupported sizes; direct atlas calls fail explicitly before
rasterization. Each glyph's coverage allocation is checked and limited to
64KiB, in addition to the cache reclamation threshold.
The rasterizer does not perform OpenType GPOS/GSUB shaping or bidi layout.

## Declarative `.lps` components

The `lps!` macro takes one string literal of `.lps` source and expands to Rust types. Use a raw string, since `\{..}` interpolation is not a Rust escape:

```rust
use lipos::lps;
use lipos::prelude::*;

lps!(r#"
component Counter {
    pub property <int> count: 0;
    Column {
        gap: 8px;
        Text { text: "Count: \{count}"; }
        Button { text: "Increment"; clicked => { count += 1; } }
        if count > 3 { Text { text: "That is a lot"; } }
    }
}
"#);

fn build_counter() -> Box<dyn lipos::Node> {
    let counter = Counter::new(); // `counter.count` is the shared `Signal<i32>`
    counter.into_node()
}
```

For standalone `.lps` files, use `lipos-build` from `build.rs`. Both paths emit the same builder code a person would write with `lipos::build` (`ui::text(..)`, `ui::column![..]`, `.on_click(..)`). `lipos-compiler --emit rust <file.lps>` prints it, so a crate can commit that Rust and drop the `.lps` file. Neither path adds a runtime or a compositor protocol.

What to know when writing `.lps` ([Spec 29](../specs/29-lps-language.md) has the details):
- **Bindings follow the properties they read.** `text: "\{a}/\{b}"` and `value: level * 2` update when `a`, `b` or `level` change. So does an `if` condition: `if`/`else` shows the matching branch, and a false `if` without `else` takes no space.
- **Fixed properties are computed once.** Reading a property in `padding`, `color` or `width` is an error, because the value would not follow it.
- **`@=` shares a property with a widget that edits it:** `TextEdit`, `Slider`, `Checkbox` and `Dropdown`. With `:`, the widget gets its own copy.
- **Handlers.** `changed(v)`, `toggled(on)`, `submitted(text)`, `selected(index)`, `tapped`, `dragged(dx, dy)`, `link(url)` and `clicked` assign properties (`=`, `+=`, `-=`) or run `rust { .. }`.
- **Rust functions.** `Drawing { paint: draw; }`, `RichText { spans: intro; }` and `Image { pixels: frame; }` name Rust functions in the including module.
- **Mistakes are errors, never wrong output.** Unsupported values, units and names are compile errors at the `.lps` line, with a suggestion where one exists (`VBox` → `Column`, `spacing` → `gap`).
- **Rust-only widgets.** `Dialog` and the charts are built in Rust.

Rich text and Markdown: `rich_text(spans)` wraps `TextSpan`s (`plain`, `bold`, `italic`, `code`, `link`; `.color`, `.background`, `.size`) and `markdown(source)` renders headings, paragraphs, lists, code blocks, quotes and rules. Both take a constant, a shared `Signal` or a `Computed`. `.on_link(|url| ..)` receives the URL of a clicked link (left release over the link it was pressed on); the widget never opens it, and the handler may replace the text. An edit re-wraps only the changed Markdown blocks and is a repaint when the document keeps its size. Parsing and layout are linear in the source, but memory grows with it, so cap untrusted documents before showing them.

## Linear theming, semantic tokens, and palettes

Lipos provides a unified `Theme` contract (`gui/libs/lipos/src/theme.rs`) defining semantic color tokens across the desktop shell and native applications. Palettes share identical layout geometry while providing distinct visual surfaces.

### Palettes and SystemPalette

The system defines three standard palettes via the `SystemPalette` enum:
- `SystemPalette::Light` (`LIGHT_THEME`): Clean light surface (`#FFFFFF` background, `#14141C` high-contrast primary text).
- `SystemPalette::Dark` (`DARK_THEME`): Low-glare dark surface (`#121216` background, `#F5F5FA` primary text).
- `SystemPalette::Paper` (`PAPER_THEME`): Warm sepia palette (`#F6F3EB` background, `#2B2B2A` ink text, `#9C5B28` terracotta accent) tailored for extended reading and writing.

Dynamic theme instantiation is provided by `theme_for_palette(palette: SystemPalette) -> Box<dyn Theme>`.

### Semantic token categories

`Theme` exposes semantic accessors rather than hardcoded hex colors:
- **Window and Tab Chrome:** `tab_active_bg()`, `tab_active_fg()`, `tab_inactive_bg()`, `tab_inactive_fg()`, `tab_border()`, `tab_close_hover()`.
- **Taskbar and Spotlight:** `taskbar_bg()`, `taskbar_fg()`, `taskbar_border()`, `spotlight_bg()`, `spotlight_border()`.
- **Focus and Status Badges:** `focus_ring()` (keyboard focus outline), `badge_dirty()` (unsaved changes), `badge_attention()` (notifications), `badge_error()` (errors and refusals).
- **Document Reader:** `reader_bg()`, `reader_text()`, `reader_subtext()`, and `reader_link()` (guaranteed strictly $\ge 5.0:1$ contrast against reader background).

### Preference state and revision monotonicity

`ThemePreferenceState` manages client-side preference tracking:
```rust
pub struct ThemePreferenceState {
    pub palette: SystemPalette,
    pub revision: u32,
}
```
`apply_update(new_palette, new_revision)` enforces monotonic revision sequencing and rejects duplicate or stale updates. `update_from_raw(raw_u8, new_revision)` converts untrusted input bytes, falling back safely to the documented default `Light` theme.

### WCAG 2.1 contrast compliance

All three standard palettes are verified by an automated mathematical relative luminance and contrast ratio test suite in `gui/libs/lipos/src/theme.rs`:
- Normal body text and secondary text on surface/background achieve $\ge 4.5:1$ contrast.
- Document hyperlinks (`reader_link`) achieve strictly $\ge 5.0:1$ contrast (Light 6.92:1, Dark 5.93:1, Paper 6.04:1).
- Active tabs, inactive tabs, and taskbar text achieve $\ge 4.5:1$ contrast.

### Window chrome geometry

`WindowChrome` (`gui/libs/lipos/src/window.rs`) provides client-side window decorations. To satisfy accessibility and pointer hit targets without compromising compact titlebar aesthetics, `close_btn_rect` defines a 20 DIP pointer hit area while `close_btn_icon_rect` centers a 16 DIP visual icon within that hit area.

## Running on the desktop

The same tree runs in a desktop window through `lipos-winit`, which uses winit for the window and softbuffer for
presentation:

```sh
cargo run --manifest-path gui/libs/lipos-winit/Cargo.toml --example counter
```

```rust,ignore
use lipos::prelude::*;

fn main() {
    lipos_winit::run("Hello", (480, 320), || text("Hello from Lipos").into_node()).unwrap();
}
```

Frames are drawn on the CPU into Lipos' own back buffer, and only the damaged region is copied to the window.
Keys, text, mouse and wheel arrive as the same `Event`s the Cellos adapter produces. Text typed with Ctrl alone is
treated as a shortcut; AltGr and macOS Option still type characters.

On Windows and macOS, a dark window theme selects the Dark palette. Linux reports no theme (X11), or only one the
app chose (Wayland), so it stays Light. Layout is in physical pixels; `run` sizes the default font from the DPI
scale, and again when the scale changes.

`lipos_winit::run_app(title, size, |renderer, scale| App::new(..))` builds the `App` itself, for an app that
needs:
- a `dropdown` sharing its action queue (`App::with_action_queue`);
- animations or toasts, which keep ticks coming while they run;
- its own theme or font.
`gui/libs/lipos/README.md` lists the crates and their licenses.

## Further reading

- [Lipos contract](../specs/28-viui.md) — normative architecture, non-goals, and verification gates.
- [`gui/cells/apps/robot-dashboard/src/main.rs`](../../gui/cells/apps/robot-dashboard/src/main.rs) — reactive-v2 Cell with an app-owned display surface, explicit input collection, signal ownership, and frame driving.
- `gui/libs/lipos/src/signal.rs` — signal and computed-value lifetime details.
