# Porting evaluation (phase 08)

A fresh agent, limited to `llms.txt`, `docs/lps-syntax.md`, `docs/slint-to-lipos.md`, `docs/ai/AGENTS.md` and
`docs/lps-language.md` (no compiler sources, fixtures or examples), ported three Slint-style files written for
the test (login form; task list with struct, row component, ListView, callbacks; status panel with global,
Timer, FocusScope, gradient, animate). Inputs: `/tmp/port-eval/*.slint` (not kept).

| File | Compile attempts | Errors hit (message told the fix?) |
|---|---|---|
| login | 2 | `Checkbox has no property text; it takes checked, label` (yes) |
| tasks | 1 | — |
| status | 3 | `color` cannot be animated (why, not how); `busy` reads properties in a default (why, not how); one self-inflicted |

The generated Rust of all three built in a throwaway crate through `lipos-build`.

Not ported (listed as unsupported in `slint-to-lipos.md` after the run): hover state, per-side padding, absolute
`x`/`y`, sizes following properties, globals (became a property + pure fn), animation of fixed widget properties.

Doc fixes made from the run: Checkbox `text`→`label`, LineEdit property renames, numeric font weights,
computed properties → pure `fn`, `return` rule and key names for KeyArea, animate only value properties,
ProgressBar fixed properties wording, callbacks in handler `if` statements are allowed, window size row.

Success criterion ("compiles after at most a few compiler round trips for all three files") met.
