# Spec delta 06: text input, keyboard handling, focus, enabled

Status: **implemented with the recommended options; owner review at the pre-release review** (owner
instruction 2026-12-11). Target: `lipos`, `lipos-winit`, `docs/lps-language.md`.

## 1. Rust API
- `lipos::Platform` trait (services an adapter provides): `clipboard_text() -> Option<String>`,
  `set_clipboard_text(&str)`, `set_text_input(Option<Rect>)` (show the input method's window at the caret
  rectangle; `None`: no text field focused). `App::set_platform(Box<dyn Platform>)`; default
  `LocalPlatform` (an in-app clipboard, no IME). `EventCx::platform()` reaches it.
- Events (`Event` is `non_exhaustive`): `ImePreedit { text, cursor: Option<(usize, usize)> }`,
  `ImeCommit(String)`, `DoubleClick { pos }` (App sends it after a second left press within 500 ms and
  4 px of the first, after the press itself).
- `Node::text_input_area(&self) -> Option<Rect>`: a focused editor's caret rectangle; App reports it to
  the platform after each frame in which it changed.
- `Node::children_focusable(&self) -> bool` (default `true`): a disabled or non-focusable subtree is
  skipped by Tab order and click focus.
- `TextEdit`: caret movement by character (grapheme: a base and its marks), word (`Ctrl`+arrow), line
  start/end (`Home`/`End`), document start/end (`Ctrl+Home`/`End`), lines (`Up`/`Down` in multiline);
  selection with `Shift`+movement, mouse drag, double-click (word), `Ctrl+A`; `Ctrl+C`/`X`/`V`;
  `Ctrl+Z` undo, `Ctrl+Shift+Z`/`Ctrl+Y` redo (100 steps; typed runs coalesce). `Ctrl` is `Ctrl` or the
  logo key (Command). Builder: `.multiline(bool)`, `.password(bool)` (shown as `•`, copy/cut disabled),
  `.read_only(bool)`, `.max_length(usize)` (characters), `.font_size(f32)`, `.font_family(..)`,
  `.height(..)`, `.on_edited(Fn(&str))` (every user edit), existing `.on_submitted` (Enter; in multiline
  `Ctrl+Enter`). A single line scrolls horizontally to keep the caret visible; multiline wraps at words
  and scrolls vertically inside a set `height`. IME preedit text is drawn underlined at the caret.
- `KeyArea::new(child)`: focusable; `.on_key_pressed(Fn(&KeyEvent) -> bool)`, `.on_key_released(..)`
  (`true`: handled, so Enter/Escape/Tab defaults do not run). `KeyEvent { text, key, shift, ctrl, alt,
  logo }`: `text` is what the key types (empty for named keys), `key` its name (`"Enter"`, `"Left"`,
  `"a"`, `"F5"`, …).
- `FocusHandle`: `FocusHandle::new()`, `.focus()`; widgets that take focus accept `.focus_handle(&h)`
  (`TextEdit`, `KeyArea`, `Button`, `Checkbox`, `Slider`). The request is served at the next
  tick.
- Common properties on every element: `enabled` (value bool; `false` greys the element to 50 %, drops its
  input and takes it out of focus) and `focusable` (value bool; `false` takes the subtree out of focus).
  `Decoration::enabled`, `Decoration::focusable`.

## 2. Language
- `TextEdit`: `multiline`, `password`, `read_only` (fixed bools), `max_length` (fixed int), `font_size`,
  `font_family`, `height`; handler `edited(text)`.
- `KeyArea { key_pressed(event) => { … return true; } key_released(event) => { … } <child> }`; `event`
  has type `KeyEvent` (a built-in struct: `text`, `key` strings; `shift`, `ctrl`, `alt`, `logo` bools).
  A handler without `return` returns `false`.
- `name.focus();` in a handler or action focuses a named element that takes focus.
- `enabled`, `focusable` on every element.

## 3. Options chosen (owner to confirm)
1. `KeyArea` as the Lipos name for Slint's `FocusScope` (it reads like `TouchArea`).
2. Default platform keeps an in-app clipboard (copy/paste work headless and in tests).
3. `enabled`/`focusable` live on the same wrapper as the box properties (`Decoration`), not on each widget.
4. Double-click is an `App`-level event (timing from `tick_with_dt`), not a click count in `MousePress`.
