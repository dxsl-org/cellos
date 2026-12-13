# Lipos on Cellos

> Lipos is Cellos's native UI toolkit: a `no_std + alloc` retained `Node` tree driven by `Signal<T>` values, drawn on the CPU.

Lipos is developed in [dxsl-org/lipos](https://github.com/dxsl-org/lipos) and vendored here under `gui/libs/lipos*` and `gui/tools/lipos-*`, kept identical to a Lipos commit. The toolkit itself is documented there:

- [README](https://github.com/dxsl-org/lipos/blob/main/README.md): crates, licenses, quick start;
- [`docs/lipos-language.md`](https://github.com/dxsl-org/lipos/blob/main/docs/lipos-language.md) and [`docs/lipos-syntax.md`](https://github.com/dxsl-org/lipos/blob/main/docs/lipos-syntax.md): the `.lipos` language ([Spec 29](../specs/29-lipos-language.md) points there);
- [`llms.txt`](https://github.com/dxsl-org/lipos/blob/main/llms.txt): the API index for code assistants;
- the vendored rustdoc: `cargo doc --manifest-path gui/Cargo.toml -p lipos --target x86_64-unknown-linux-gnu --open`.

This guide covers what is specific to Cellos: running an `App` on a compositor surface.

## Availability and boundaries

The library surface is implemented. Product or platform qualification is separate: it still requires the supported build lane, signed App Cell, input-to-render integration, compositor damage validation, and target-hardware evidence. This guide makes no performance, compositor-availability, or deployment guarantee.

Lipos creates no hidden event loop. The App Cell owns its surface, collects input, and calls `App::tick` or `App::tick_with_dt`. Both return `true` exactly when a frame was rendered; `tick` does not advance animations.

## A minimal tree

```rust
use lipos::prelude::*;

fn counter() -> impl IntoNode {
    let count = Signal::new(0i32);
    let label = count.map(|n| alloc::format!("Count: {n}"));
    let bump = count.clone();
    lipos::column![
        Text::new(label),
        Button::new("Increment").on_clicked(move || bump.update(|n| *n += 1)),
    ]
    .gap(8.0)
}
```

`Signal::set` and `Signal::update` notify subscribers before returning; clones share one value. A derived `Computed` handed to a widget lives as long as the widget. Widgets repaint their own bounds when a signal they read changes; a text change also re-lays out, since its width may change.

The same tree can come from a `.lipos` file compiled in `build.rs` with `lipos-build` (see `gui/cells/demos/viui-demo`), or inline with `lipos::lipos!`. Both generate ordinary builder code; neither adds a runtime or a compositor protocol.

## The Cellos adapter (`lipos-cellos`)

`lipos` has no Cellos dependency (CI checks that `ostd`, `wire`, `display-proto` and `abi` stay out of its build graph). The glue is in `lipos-cellos`:

- `Surface` wraps a `ViSurface` as a `PixelTarget`;
- `window_lifecycle` handles resize, minimize and close;
- `managed_surface::ManagedSurfaceApp` runs one `App` on one surface;
- `input::collect_input_events` collects input events;
- `appearance::sync` feeds the compositor's palette into `lipos::theme`.

`ManagedSurfaceApp::new(root, surface)` shows a tree; `from_app(surface, |renderer| App::new(..))` builds the `App` itself, the same maker `lipos_winit::Window::run_app` takes. Each `tick_with_dt(events, dt_ms)` processes lifecycle events, then ticks the app, and returns a `ManagedTick`:

- `Rendered` / `Idle`: whether a frame was drawn;
- `Closed`: the compositor closed the window (after `accept_close_requests(true)`), or UI code called `close()` on an `App::close_handle()`. Call `shutdown()` to release the surface, then exit.

`lipos-cellos` calls `appearance::sync` on its own receive paths. A loop that polls ostd directly calls it before reading `lipos::theme::system_serial`.

`gui/cells/apps/robot-dashboard/src/main.rs` is a complete Cell: heap setup, surface creation, input collection, frame pacing, signals written from a simulation, and gauges that ease to each reading (`Animated` + `Animate`).

## Text

Text is drawn from bundled TTFs (`lipos-fonts`: Inter, JetBrains Mono) through `lipos_text::fonts::Fonts`, which composes NFC, falls back across registered faces and kerns. Code drawing into its own pixels shapes a run and draws it:

```rust,ignore
let fonts = Fonts::new();
let run = fonts.shape("Tiếng Việt", FontId::UI, 14.0);
fonts.draw_run(pixels, (width, height, stride), (x, y), &run, bgra, clip);
```

`Fonts::new` links all six bundled faces (about 2.2 MB). A Cell names the faces it draws instead, so the rest are not linked: `Fonts::with_faces(&[(FontId::MONO, lipos_fonts::JETBRAINS_MONO_REGULAR)])` for its own drawing, `App::with_fonts(root, renderer, fonts)` for a widget tree (absent faces draw with the first one given). Layout code that places characters one by one (Ocel) uses `Fonts::advance` and `Fonts::kerning`. There is no OpenType GSUB/GPOS shaping or bidi layout. Cells need heap space for the widget tree and glyph caches; the desktop, console, dashboard and managed demo set up a 4 MiB heap before allocating.

## Theming

`lipos::theme::system()` is the session theme, set from the compositor's palette (`SystemPalette`: Light, Dark, Paper) by `appearance::sync`. On Cellos apps draw in Lipos's own design (`lipos_designs::LIPOS`): `ManagedSurfaceApp` sets it on every app that picked no design, and apps that paint their own pixels take colours from `lipos_cellos::design::theme()` (the session palette in that design). An app can still call `App::set_design` (Fluent, Material, Cupertino, Classic from `lipos-designs`) or `App::set_theme`. Widgets read semantic colours from it, so an app that sets no colour follows the session. The palettes' contrast ratios are checked by tests in `gui/libs/lipos/src/theme.rs`.

Besides colours, a `Theme` carries design tokens that widgets read in layout and paint: `shape()` (control and panel corner radii, outline width), `metrics()` (button padding and minimum height, checkbox/radio/switch row height, indicator size, slider, scroll bar, list and menu row sizes), `state_layer()` (hover and pressed tint), `focus_ring()` and `elevation()` (popup and dialog shadows). The defaults reproduce the compact desktop look; `KioskTheme` overrides `metrics()` for touch-sized controls. The compositor and the shell apps still draw with `lipos_raster::CONTROL_RADIUS` / `PANEL_RADIUS`: the compositor clips window corners to the panel radius.

## Running on the desktop

The same tree runs in a desktop window through `lipos-winit` (winit + softbuffer, std):

```sh
cargo run --manifest-path gui/libs/lipos-winit/Cargo.toml --example counter
```

Lengths are logical pixels there; the window's DPI scale is applied for you. On Cellos surfaces the scale is 1.

On the desktop, `lipos-winit` also follows the OS's light or dark mode, accent colour, contrast, reduced motion and text size, and `run` draws with the OS's UI font (see `gui/libs/lipos-winit/README.md`). On Cellos only the palette comes from the compositor.

## Further reading

- [Lipos contract](../specs/28-viui.md): architecture, non-goals and verification gates as they apply to Cellos.
- [The `.lipos` language](../specs/29-lipos-language.md).
