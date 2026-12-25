# Scout report: Lipos widgets vs iced 0.14 and Slint (latest docs)

Sources (checked 2026-12-11):
- iced 0.14.0 `iced::widget` index: https://docs.rs/iced/0.14.0/iced/widget/index.html
- Slint std-widgets and elements: https://docs.slint.dev/latest/docs/slint/reference/ (Switch, SpinBox, Spinner,
  GroupBox, StandardTableView, DatePickerPopup, TimePickerPopup, ContextMenuArea pages confirmed by search;
  MenuBar/Menu, PopupWindow, GridLayout, Flickable, SwipeGestureHandler, StandardButton from the reference index
  [assumption: still current, not re-read page by page])
- Lipos at `a16c8b4` (`~/lipos`): `libs/lipos/src/widgets.rs`, `docs/lipos-language.md` §6.2,
  `docs/slint-to-lipos.md` ("Not supported (0.3)").

## What Lipos has (Rust type → `.lipos` element)
Text, RichText, Markdown, Button, Checkbox, Slider (0–1, horizontal), ProgressBar (horizontal/vertical, label),
TextEdit (single/multi line, password, IME, undo), Dropdown, ListView / VirtualListView, ScrollArea, Card,
Decoration (background, border, radius, opacity, clip, enabled), Divider, Space, Image (`Bitmap` from Rust), Drawing
(Canvas), TouchArea (tapped, dragged), KeyArea, TabWidget, Timer, Animate, When, FlexBox (Column/Row/FlexRow/FlexColumn),
Dialog, Toast, LineChart, BarChart (Rust only); StackNavigator, Router (navigation, Rust).
Overlays: `EventCx::push_modal`, `push_popup`, `pop_overlay` (`overlay.rs`); each popup places itself
(`DropdownPopup` computes below/above from the trigger rect).

## Gap matrix

| Missing in Lipos | iced 0.14 | Slint | Value for Lipos users | Plan phase |
|---|---|---|---|---|
| Hover state on any element (`has_hover`), pointer cursor | `hover`, `mouse_area` | `TouchArea.has-hover`, `mouse-cursor` | High: tooltips, menus, row highlight; open dogfooding finding | 01 |
| Anchored popup placement (shared) | overlay | `PopupWindow` | Infra for tooltip/menu/pickers | 01 |
| Right click / context press, double click, wheel on `TouchArea` | `mouse_area` | `TouchArea.pointer-event` | High (context menus) | 01 |
| `PopupWindow` element in `.lipos` | — | `PopupWindow` | Medium | 01 |
| Switch / toggler | `toggler` | `Switch` | High | 02 |
| Radio buttons | `radio` | — | High | 02 |
| SpinBox | — | `SpinBox` | High (settings) | 02 |
| Slider range/step, vertical slider | `slider` (range, step), `vertical_slider` | `Slider` (minimum, maximum, step, orientation) | Medium | 02 |
| Spinner (busy indicator) | — | `Spinner` | Medium | 02 |
| Tooltip | `tooltip` | — (Slint has none built in) | High | 03 |
| Context menu | — | `ContextMenuArea`, `Menu`, `MenuItem` | High (desktop) | 03 |
| Menu bar | — | `MenuBar` | Medium (desktop) | 03 |
| Grid layout | `grid` | `GridLayout` | High; listed "not supported" | 04 |
| Z-stack / float / pin | `stack`, `float`, `pin` | children of `Rectangle` overlap; `x`/`y` | Medium | 04 |
| GroupBox | — | `GroupBox` | Low (Card + Text today) | 04 |
| Splitter / pane grid | `pane_grid` | — | Medium (file managers, editors) | 04 |
| Responsive (content by width) | `responsive` | — (layouts + `if`) | Low | 04 |
| Table with columns | `table` | `StandardTableView` | High (data apps) | 05 |
| Horizontal scrolling (`ScrollArea` is vertical only) | `scrollable` | `ScrollView`, `Flickable` | Needed by wide tables | 05 |
| Searchable combo box | `combo_box` | `ComboBox` (not editable) | Medium | 05 |
| Date / time pickers | — | `DatePickerPopup`, `TimePickerPopup` | Medium | 06 |
| SVG | `svg` | `Image` (SVG) | Medium | 07 |
| Image decoding (PNG/JPEG) | `image` | `Image { source: @image-url(..) }` | Medium; listed "not supported" | 07 |
| QR code | `qr_code` | — | Low | 07 |

## Deliberately not planned
| Item | Where | Why |
|---|---|---|
| `shader` | iced | GPU-only; Lipos renders on the CPU everywhere (`docs/canvas-gpu-mapping.md` keeps the GPU door open). |
| `lazy`, `keyed_column` | iced | Elm-model rebuild optimisations; Lipos' retained Signal tree updates in place and `for` over a model already keeps rows. |
| `themer` | iced | Subtree themes: no demand yet; `App::set_theme` is global. Revisit with dogfooding. |
| `sensor`, `opaque` | iced | `sensor` (visibility events) has no user; modal overlays already block input. |
| `StandardButton`, `AboutSlint` | Slint | Localised stock buttons need translations, which Lipos lacks (separate topic). |
| `Flickable` kinetic scroll, `SwipeGestureHandler`, drag-and-drop | Slint | Touch/gesture work; needs a touch target to test on (Cellos touch) — separate plan. |
| Accessibility, translations, radial gradients, per-side padding | both | Not widgets; tracked in `dogfooding-findings.md` / slint-to-lipos "Not supported". |

## Contracts every new widget follows (from TabWidget, phase 03 of desktop readiness)
- One name per widget: the Rust type is the `.lipos` element (`widget_table.rs` + a `lower/<widget>.rs` when
  it has children rules); `Value<T>` for value properties, `Signal<T>` (`@=`) for edited values, handlers
  `on_<past-tense>` in Rust / `<past-tense>(args) =>` in `.lipos`.
- Tests: unit tests next to the widget, a compiler fixture + one-error-per-misuse test, and a twin test in
  `tools/lipos-eject-tests/tests/twins/` (Rust tree vs `.lipos` tree: same frames and state).
- Docs in the same change: `docs/lipos-language.md` §6.2, `docs/lipos-syntax.md`, `docs/slint-to-lipos.md`,
  `llms.txt`, `docs/ai/AGENTS.md`; `CHANGELOG.md`.
- Theme colours from `theme::system()` tokens only; keyboard focus and Tab order like `Checkbox`/`Slider`.
- Files ≤ ~200 lines where feasible (split `*_tests.rs`); `no_std + alloc`; gate `scripts/check.sh` + `cargo deny`.
