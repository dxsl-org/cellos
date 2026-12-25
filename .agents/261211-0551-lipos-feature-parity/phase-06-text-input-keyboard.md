# Phase 06: Text input and keyboard

## Context Links
- [plan.md](plan.md) · [phase-01](phase-01-ids-callbacks-functions.md), [phase-05](phase-05-text-styling.md) ·
  `libs/lipos/src/widgets/text_edit.rs`, `app_focus.rs`, `event.rs`

## Overview
A text field good enough for real forms, and keyboard handling available in `.lps`.

## Key Insights
- `TextEdit` today: single line, `placeholder`, `width`, `on_submit`; no selection or clipboard.
- Clipboard and IME belong to the platform: lipos needs a small platform trait that adapters implement
  (`lipos-winit` with `arboard`-style clipboard or winit's IME events; Cellos later).

## Requirements
- `TextEdit`: caret movement (char/word/line, Home/End), selection (shift+keys, mouse drag, double-click word),
  copy/cut/paste, undo/redo (bounded), `multiline`, `password` (masked), `read-only`, `max-length`,
  `edited(text)` callback, `enabled`.
- Platform services trait: `clipboard_get/set`, IME start/stop with composition events; `lipos-winit` implements
  both; a no-op implementation for headless.
- Key handlers in `.lps`: a `KeyScope`-style element (Lipos name to be decided) with `key-pressed(event) -> bool`
  and `key-released`; `focus()` callable via element ids (phase 01).
- `enabled` and `focusable` as common properties.
- IME: the focused editor reports its caret rectangle to the platform every frame it changes, so the
  composition window sits at the caret; preedit text is drawn underlined in place. `lipos-winit` implements it
  with winit's IME API.

## Architecture
- Editing logic in a `TextBuffer` (grapheme-aware, using `TextRun` caret positions from phase 05), separate
  from the widget so it can be unit-tested.
- Platform services passed through `EventCx` (`cx.platform()`), installed by the adapter.

## Related Code Files
- `libs/lipos/src/widgets/text_edit.rs`, new `widgets/text_buffer.rs`, new `platform.rs`
- `libs/lipos/src/{event.rs,app_focus.rs,app_runner.rs}`
- `libs/lipos-winit/src/{input.rs,app.rs}`
- compiler `widget_table.rs`, handler parameter types (`KeyEvent` struct from phase 02)

## Implementation Steps
1. `TextBuffer` with tests (graphemes, Vietnamese combining marks, undo).
2. Platform trait + winit implementation (clipboard, IME).
3. `TextEdit` rewrite on `TextBuffer`; multiline and password.
4. Key scope element and `.lps` handlers.
5. Docs, AI kit entries.

## Todo List
- [x] TextBuffer (`widgets/editor.rs`: caret, selection, words, bounded undo/redo) + TextEdit rebuilt on it
- [x] Platform trait (`lipos::Platform`, `LocalPlatform`), clipboard and IME in lipos-winit (arboard, winit IME)
- [x] KeyArea + KeyEvent, `FocusHandle` + `name.focus()`, `enabled`/`focusable` common properties
- [x] tests + docs (`input.lps` + twin, editor/text_edit/key_area tests, diagnostics, spec merged)

Notes (2026-12-11): `Dropdown` takes no focus today, so it has no `focus_handle`. `deny.toml` allows
BSL-1.0 for `clipboard-win` and `error-code` (Windows clipboard under arboard) — owner to confirm.

## Success Criteria
- `TextBuffer` unit tests cover selection, word movement, grapheme deletion of decomposed Vietnamese, undo.
- `lipos-winit` headless test: paste from a fake clipboard inserts text.
- A `.lps` fixture handles Escape through a key handler.
- `scripts/check.sh` green.

## Risk Assessment
- Medium: IME differs per platform; ship clipboard first, IME behind the platform trait with winit only.
- Rollback: revert (unpublished).

## Security Considerations
Password fields never expose text through `copy`/`cut`, debug output or accessibility; clipboard reads happen
only on an explicit paste.

## Next Steps
Phase 07 adds time-based behaviour.
