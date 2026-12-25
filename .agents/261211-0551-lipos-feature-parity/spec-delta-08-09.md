# Spec delta 08–09: changes from the AI kit and dogfooding

Under owner answer `d4: proceed`, each item took the recommended option and was implemented; all are listed
for the pre-release review. Evidence: [reports/dogfooding-findings.md](reports/dogfooding-findings.md),
[reports/porting-evaluation.md](reports/porting-evaluation.md), [reports/api-review-0.3.0.md](reports/api-review-0.3.0.md).

| # | Change | Options considered | Chosen |
|---|---|---|---|
| 1 | `if c { } else if d { } else { }` statements in handlers | (a) statements; (b) ternaries only | (a); `return` stays last and outside `if` (one exit, simple lowering) |
| 2 | `round`/`floor`/`ceil` → int | (a) built-ins via `lipos::math` (libm, no_std); (b) `as int` cast syntax | (a) |
| 3 | `padding` on every element | (a) `Decoration::padding`, fixed; (b) `Text`-only padding | (a); a widget's own `padding` (Column, Card…) wins |
| 4 | `Button.text`, `Text.color` follow values | (a) value slots; (b) keep fixed | (a); a new label re-lays out |
| 5 | `align_items` on `Column`/`Row` | — | added (FlexBox already had it) |
| 6 | Fixed flex width/height bounds the children; one line spans the box | bug fix | — |
| 7 | `Animated` snaps to targets set before its first paint | (a) snap until painted; (b) document | (a) |
| 8 | Theme switch from UI code | (a) `App::follow_palette(Value<SystemPalette>)`; (b) reactive `Theme` object | (a): small, covers dark mode |
| 9 | Timer and long ticks — **revises spec delta 07** ("at most once per tick") | (a) once per covered interval, cap 100; (b) once per tick | (a): counters keep time |
| 10 | `redraw: list` follows row edits | `ModelRc::revision_of` | — |
| 11 | `rust { }` values in handlers capture properties | bug fix | — |
| 12 | `Signal::keep` public | — | — |
| 13 | Remove `AnimatedSignal`/`Tween`/`Animatable`/`App::add_animation` | (a) remove: one animation API; (b) keep both | (a); Cellos robot-dashboard ports at the switch |
| 14 | Slint spellings diagnosed (visibility, `global`, `inherits`, kebab-case, `:` bodies, `x++`, `@` functions, CSS colours, element and handler renames) | — | — |

Open findings (additive, none blocks the API): see the "Open" table in the findings log.
