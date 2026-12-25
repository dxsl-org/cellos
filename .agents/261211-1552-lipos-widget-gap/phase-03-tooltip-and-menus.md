---
phase: 3
title: "Overlays: Tooltip, ContextMenuArea + Menu, MenuBar"
status: completed
priority: P1
effort: "3.5d"
dependencies: [1]
tier: high
checkpoint: true
---

# Phase 3: Tooltip and menus

## Context Links
- [phase-01](phase-01-pointer-and-popup-infrastructure.md) (hover, `secondary_tapped`, `overlay::place`, `push_popup_at`)
- Slint: `ContextMenuArea`, `Menu`, `MenuItem`, `MenuSeparator`, `MenuBar`; iced: `tooltip` (Position, delay)
- `~/lipos/libs/lipos/src/widgets/dropdown.rs` (popup list with keyboard selection — reuse its list painter)

## Overview
Desktop applications need hints on hover, a right-click menu and a menu bar. Lipos has none.

## Key Insights
- A menu is a popup list of items with keyboard navigation — the same mechanics as `DropdownPopup`. One
  `MenuPopup` node serves the context menu, menu bar menus and (later) the combo box.
- Menu definitions are data, not a widget tree: Rust `Menu::new().item("Copy", "Ctrl+C", f).separator().submenu(..)`;
  `.lipos` `Menu { MenuItem { title: ".."; activated => {..} } MenuSeparator { } Menu { title: ".."; … } }`
  as in Slint. Items take `enabled` and `checked` (value bools).
- Tooltip timing needs time: use the App's `dt` (as `Timer`), 500 ms show delay, hide on leave/press.

## Requirements
- `Tooltip::new(child, text: impl Into<Value<String>>)` `.side(Side)`; `.lipos` `tooltip: "..";` on any element
  (box property like `opacity`, lowers to a `Tooltip` wrapper) — one property, no extra element.
- `ContextMenuArea::new(child, menu)`: opens on `secondary_tapped` (and the Menu key / Shift+F10 when focus is
  inside) at the pointer; `.lipos` `ContextMenuArea { Menu { … } child }`.
- `MenuBar::new(menus)` at the top of a window: Alt or F10 focuses it, arrows move between menus and items,
  Escape closes; `.lipos` `MenuBar { Menu { title: "File"; MenuItem { … } } }`. Not native menus (macOS global
  menu bar is out of scope; noted in docs).
- Submenus one level deep minimum; nested deeper works by the same code [assumption: no fixed limit needed].
- Shortcut text is shown only; binding the shortcut is the app's job (a `KeyArea`) — documented.

## Architecture
`widgets/menu/{model.rs, popup.rs, bar.rs, context_area.rs}` + `widgets/tooltip.rs`. `MenuPopup` places with
`overlay::place(anchor, size, window, Side::Below|Right|At)`; a submenu opens to the right (flips left).
The compiler lowers `Menu`/`MenuItem`/`MenuSeparator` children into a `Menu` value (like `Tab` in `lower/tabs.rs`).

## Related Code Files
- Create: files above, `lower/menus.rs` (children rules like `tabs.rs`), fixtures `menus.lipos`,
  twin `menus_twin.rs`, example `examples/ui/app_editor_menu.lipos` + golden
- Modify: `widgets/dropdown.rs` (share list painting with `MenuPopup` if it removes code), `lower/widget_table.rs`,
  `lower/element.rs` (the `tooltip` box property)

## Implementation Steps
1. Menu model + `MenuPopup` (keyboard, mouse, disabled/checked items, separators, submenus).
2. `ContextMenuArea`.
3. `MenuBar`.
4. `Tooltip` + the `tooltip` box property.
5. Compiler (`lower/menus.rs`) + misuse errors (`MenuItem` outside `Menu`; `Menu` without title inside `MenuBar`).
6. Docs (language, syntax, slint-to-lipos rows for ContextMenuArea/MenuBar/Menu), CHANGELOG, example + golden.

## Todo List
- [x] Menu model + MenuPopup
- [x] ContextMenuArea
- [x] MenuBar
- [x] Tooltip + box property
- [x] Compiler + misuse tests
- [x] Docs, example, golden

## Success Criteria
- MenuPopup tests: Down skips separators and disabled items, Right opens a submenu, Left/Escape closes one level,
  Enter activates once and closes all; click outside closes; placement flips at window edges.
- ContextMenuArea: right click at (x, y) opens at (x, y) clamped; Shift+F10 opens at the focused element.
- MenuBar: Alt focuses, Left/Right wrap across menus, hover switches the open menu while one is open.
- Tooltip: shows after 500 ms of hover (driven by `tick_with_dt`), hides on leave and on press; never on touch.
- Twin test equal; gate + deny green; desktop smoke still green.

## Risk Assessment
- Alt handling conflicts with IME/AltGr: MenuBar takes Alt only on release without another key in between; test
  with AltGr characters in a TextEdit (they must still type).
- Overlay stacking: submenu + tooltip at once — tooltips close when any popup opens.
- Rollback: Tooltip and menus are independent commits.

## Security Considerations
None.

## Next Steps
Phase 5 reuses `MenuPopup` for the searchable combo box.

## Deviation Log
- **Decision — keys to menus:** a new overlay kind (`OverlayEntry::menu`, `EventCx::push_menu_at`) gets
  key presses before the focused widget while it is on top; other popups keep the old routing.
- **Decision — `tooltip` is a box property** lowered to `Decoration::tooltip(..)` (last in the chain,
  returns `Tooltip`); Rust also has `Tooltip::new(child, text)`. It reuses `PopupAnchor`/`PopupHandle`
  and a clock for the 500 ms rest.
- **Decision — menu model is Rust data** (`Menu`, `MenuItem` builders); `.lipos` `Menu`/`MenuItem` are
  table entries lowered only inside `ContextMenuArea`, `MenuBar` or `Menu` (stray use is an error).
- **Deviation — no Alt/F10 focusing of the bar:** Lipos has no app-wide key hook and `Alt` alone
  arrives only as a modifier. The bar is a Tab stop instead (Left/Right pick, Down/Enter open);
  Shift+F10 works for context menus through key bubbling. Hover-switching between open bar menus is
  not done (the bar under an open menu gets no pointer moves).
- **Surprise:** a submenu that does not fit either side is pulled inside the window and can cover the
  parent row's `›` mark (narrow windows).

## Evidence
- `scripts/check.sh` OK; `cargo deny check` OK.
- Unit `menu_tests.rs` (6: keys skip separators/disabled, submenu Right/Left, Escape, click and press
  outside, Shift+F10, bar click/keys/switch/second-click-closes, tooltip timing); compiler
  `menus_tests.rs` (4); twin `menus_twin.rs` equal; example `menu_editor` frames looked at (bar menu,
  submenu, tooltip) before recording; example behaviour test.
