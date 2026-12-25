---
title: "Lipos: close the library gaps the design showcases exposed"
status: completed
priority: P2
branch: per phase, feat/<slug> in dxsl-org/lipos
created: 2026-12-15
---

# Lipos library gaps

Source: the "Thư viện chưa hỗ trợ" list from the showcase work (PR #30). Each phase = one Lipos PR + Cellos sync; the showcase pages drop their workarounds/notes in the same PR.

## Decisions
- D1 `Node::activate` takes the `EventCx` (only Lipos implements it; Cellos has no implementors). `Button` keeps one action `Fn(&EventCx, Rect)`; `on_clicked(Fn())` wraps it.
- D2 Toasts get a `ToastId`; `duration_ms: 0` stays until `dismiss_toast(id)`.
- D3 Scoped shortcuts: `ShortcutArea` binds window shortcuts while it is in the tree (the MenuBar mechanism, `collect_dirty_handles`).
- D4 `StackNavigator` is driven by a cloneable `Navigator<K>` handle and its own `Clock`; no `tick_animation`, embeddable anywhere.
- D5 Bidi: UAX#9 via `unicode-bidi` (no_std), levels on runs, visual reorder per line.
- D6 Footnotes in the in-house GFM parser.
- D7 Native message box through rfd (`lipos_winit::dialog::MessageDialog`); window backdrop is a spike (softbuffer has no alpha on Windows).

## Phases

| # | Phase | Branch | Status |
|---|---|---|---|
| 1 | Event-context actions, toast dismiss, ShortcutArea, embeddable StackNavigator, Lipos-design checkbox contrast | feat/widget-actions | merged (PR #31) |
| 2 | Markdown footnotes | feat/md-footnotes | merged (PR #32) |
| 3 | Bidirectional text (UAX#9) | feat/bidi | merged (PR #33) |
| 4 | Native message box + window backdrop/transparency | feat/window-backdrop | merged (PR #34) |
