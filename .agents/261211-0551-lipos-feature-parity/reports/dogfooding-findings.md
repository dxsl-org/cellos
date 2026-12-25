# Dogfooding findings (phases 08–09)

Sources: the four example slices' raw notes (features-a, features-b, gui7, apps), written while building
`examples/` (21 feature examples, 7 GUIs incl. Cells, 4 demo apps). Raw notes: session artifacts
`findings-{features-a,features-b,gui7,apps}.md`.

## Fixed during the phases

| Finding | Fix |
|---|---|
| `Button.text` fixed; labels could not follow state | `Button::new(impl Into<Value<String>>)`, relayout on change; `.lps` value slot |
| `Row`/`Column` had no cross alignment | `align_items` on `Column`/`Row` |
| No float→int (`round`) | `round`/`floor`/`ceil` built-ins → `lipos::math` (libm) |
| No `if` in handlers | `if c { } else if d { } else { }` statements; `return` stays last, outside `if` |
| `Text` had no padding (tags hug glyphs) | `padding` box property (`Decoration::padding`, fixed) on every element |
| FlexBox with set width/height aligned children to the widest child | fixed size is the children's room; a single line spans it (regression test) |
| Values set before the first frame animated | `Animated` snaps to targets until its `Animate` first paints |
| `Text.color` fixed, could not follow dark mode | value property |
| Theme could not be switched from UI code | `App::follow_palette(Value<SystemPalette>)` |
| `Harness::type_text` dropped `\n` | sends Enter |
| Timer fired once for a long tick (counters lost time) | fires once per covered interval, at most 100 |
| `rust { }` on the right of a handler assignment did not capture properties (E0382) | captures like a `rust { }` statement (fixture `motion.lps`) |
| `Drawing { redraw: list }` ignored row edits | `ModelRc::revision_of`; the compiler uses it for list properties |
| `Signal::keep` crate-private; subscriptions needed an owner | public |
| Docs: reserved words, Drawing/RichText value types, model reads from Rust, `rust { }` in defaults and handlers, `fill` meaning, Timer catch-up | `docs/lps-language.md` |

## Open (candidates for after 0.3; owner to prioritise)

| # | Finding | Workaround today |
|---|---|---|
| 1 | No list derivation in `.lps` (filter/map/sort) | Rust `Model` adapter from a `rust { }` default |
| 2 | `TouchArea.tapped` has no position; no right click; `TouchArea` swallows moves | `Drawing.event` in Rust |
| 3 | No number parsing / decimal formatting in `.lps` | Rust helper functions |
| 4 | `TextEdit` own fill hides `background`; focus ring hides border | a padded frame around the field |
| 5 | `ListView` paints over `background` | wrap it |
| 6 | `Slider` is 0–1 only | scale in bindings |
| 7 | `ScrollArea` vertical only | wider window |
| 8 | Loop items over `rust { }` lists are untyped | typed list properties |
| 9 | No dialog/popup/context menu in `.lps` | inline panel; Rust `Dialog` |
| 10 | No `let` in handlers | helper functions |
| 11 | Rows taller than `item_height` are clipped silently | size rows to `item_height` |
| 12 | `LineChart`/`BarChart`/`ProgressBar` have no width/height; chart labels overlap | size a wrapping `Column` |
| 13 | A Rust-built widget enters `.lps` only through `slot;` | Rust constructor fills the slot |
| 14 | ~~`run_app` ignores DPI changes~~ fixed after review (ratio rescale, `App::set_font_size`) | — |
| 15 | Damage is one bounding box (dashboard tick repaints 81 %) | — |
| 16 | No bundled CJK font; fallback needs `&mut App` and a system font | `App::register_font` + `add_fallback_font` |
| 17 | `Image` source cannot be per-instance from `.lps` (no `image` type) | shared signal from Rust |
| 18 | `Bitmap ==` is identity | compare `pixels()` |
| 19 | One namespace for all `.lps` files of a crate | unique names |

## Measurements (AppDashboard 640×400, headless, WSL2 x64, rustc 1.100)

| Run | release | debug |
|---|---|---|
| 100 ticks of 16 ms (timer 500 ms: 3 frames drawn) | 0.53 ms total | 40.6 ms |
| frame where the timer fires (81 % of the window repainted) | ≈105 µs | ≈11.5 ms |

- Release binary `app_dashboard`: 8,956,280 bytes (6,763,872 stripped); ≈2.2 MB are the bundled fonts.
- Idle: ticks with nothing due draw nothing; `lipos-winit` sleeps until `App::next_deadline` [INFERENCE: idle CPU ≈ 0; not measured, no display in this environment].
- RAM: not measured (headless only).
- no_std: the dashboard component and its Rust charts compiled for `riscv64gc-unknown-none-elf` (`lipos` without default features); running it needs a no_std adapter (lipos-winit is std).

## Port of Cellos robot-dashboard (after review, 2026-12-11)

- `examples/lps/robot_dashboard.lps` (≈90 lines) replaces `main.rs` layout + `sim.rs`; the simulation runs in
  `.lps`. Test `examples/tests/robot.rs` steps 1000 ticks and matches the original `sim.rs` arithmetic and log
  text exactly, incl. the 200-line bound; STOP/START and slider by pointer.
- Friction: a function parameter may not shadow a property (`t`): clear error, one rename. Slider values show
  `0.5` where the original printed `0.50` (open #3, no decimal formatting).
- Not ported (Cellos-specific runner): `ManagedSurfaceApp`, input-focus request, heartbeat, console prints. The
  Cellos switch wires the component through `ManagedSurfaceApp::from_app`.
- Fixed alongside: `run_app` DPI rescale (open #14 closed); `Signal::follow` documented as additive (a component
  property bound by its parent and shared with a child must follow both).
