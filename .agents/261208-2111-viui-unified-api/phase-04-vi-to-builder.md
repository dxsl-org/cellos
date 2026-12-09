# Phase 04: `.vi` compiles to builder code (way 2) (checkpoint: slice B)

## Context Links
- [plan.md](plan.md) D3, D4 · [scout-report.md](scout-report.md) "Codegen output today"
- `gui/tools/vi-compiler/src/codegen.rs`

## Overview
The codegen emits the phase 03 builder code, readable and formatted, so that a `.vi` file and its hand-written Rust
equivalent are the same program. `vi-compiler --emit rust` lets a user eject. `.vi` gains a `Canvas` element bound to
a Rust paint callback (way 3a from DSL). Slint has no equivalent.

## Key Insights
- Every DSL construct must have exactly one builder target: element → function, property → modifier,
  `\{expr}` → `Signal::map`/`Computed`, `clicked =>` → `.on_click`.
- A parity table (the DSL construct and its builder call) is the contract; a test enforces it.
- The `vi-compiler` tests are not in CI today, so a codegen regression would land silently.

## Requirements
- Generated code:
  - only `use viui::prelude::*`;
  - only the imports it needs;
  - names derived from the element id or kind (`count_label`, not `w_label_0`);
  - `column![..]` and no casts;
  - passes `rustfmt` (formatted on the codegen side, or the emitter is designed to be stable).
- Component API: `Counter::new() -> Counter` with `pub` signals for its properties, plus `impl IntoNode for Counter`.
  The old `build() -> (Self, Column)` goes away and every caller is migrated.
- `vi-compiler --emit rust <file.vi>` writes the generated module to stdout or a file.
- `.vi` `Canvas { paint: root.<callback>; }` maps to `canvas(...)` with a callback the user supplies in Rust.
- Remove the duplicate build helper: keep `viui-build` and delete `vi-build` (+ `vi-build-test`), after confirming
  that nothing else uses them.
- CI: add `cargo test --manifest-path gui/tools/vi-compiler/Cargo.toml --target x86_64-unknown-linux-gnu` to the host
  test step.

## Architecture
- `codegen.rs` gets split by concern (each file under 200 lines): `emit_component.rs`, `emit_element.rs`,
  `emit_binding.rs`, `names.rs`.
- Snapshot tests compare `counter.vi` and one fixture per widget with the expected builder code.

## Related Code Files
- `gui/tools/vi-compiler/src/{codegen.rs, main.rs, widget-properties.rs}`, plus `tests/`
- `gui/libs/viui-macros/src/lib.rs`, `gui/tools/viui-build/src/lib.rs`
- Delete: `gui/tools/vi-build/`, `gui/tools/vi-build-test/` (if unused)
- `gui/cells/demos/viui-demo/{counter.vi, src/main.rs}`
- `.github/workflows/ci.yml` (host test step)

## Implementation Steps
1. Write the parity table and snapshot fixtures (tests first; they fail against the current output).
2. Rewrite the emitters against the builder.
3. `--emit rust` and the `Canvas` element.
4. Migrate `viui-demo`; delete `vi-build*`; add the CI step.
5. Checkpoint.

## Todo List
- [x] parity table + snapshots
- [x] emitter rewrite
- [x] `--emit rust`, `Canvas`
- [x] demo migrate, dedupe, CI
- [x] checkpoint + review

## Success Criteria
- The `vi-compiler` tests (snapshots plus the existing `syn` validity tests) pass on the host, and the CI step runs
  them.
- Ejecting `counter.vi` gives Rust that compiles as-is in `viui-demo` and renders the same pixels as the `.vi` build
  (a host test with a captured renderer).
- **Checkpoint:**
  - host tests for viui + compositor + activator;
  - clippy for the gui workspace on rv64;
  - lane `viui-managed-surface`;
  - Tier 3 Chrome x86;
  - an independent `haily-reviewer` pass over phases 01–04.

## Risk Assessment
- Medium. A component API change breaks callers of `build()`: only `viui-demo` and `vi-build-test` (to be deleted).
- Generated names can collide. Mitigation: dedupe suffixes, plus a test.
- Rollback: revert. Eject output is user-owned and nothing persistent changes.

## Security Considerations
- The codegen runs at build time on the host. Generated code must not interpolate DSL strings into Rust tokens
  unescaped; string literals go through `{:?}`. Add a test with quotes and `\` in `.vi` text.

## Next Steps
Phase 05 (`rich_text` and `markdown` on v2). After that, the next plan splits viUI out of Cellos (`PixelTarget`,
`viui-cellos`, `viui-winit`; way 3b onto `PixelTarget`), per the research report.

## Results (2026-12-09)
- `src/codegen.rs` (1410 lines) is replaced by `src/codegen/` (each file under 200 lines): `mod.rs` (component,
  property defaults), `element.rs` (element → builder call, `if`/`for`, diagnostics), `binding.rs` (values, modifiers,
  `clicked`), `text.rs` (text bindings), `flex.rs`, `canvas.rs`, `emit.rs` (layout, escaping).
- Component API: `pub struct X { pub <prop>: Signal<T>, root }`, `X::new()`, `Default`, `impl IntoNode for X`.
  Private properties stay locals. `build() -> (Self, Root)`, `SubscriptionHandle` fields and `into_parts` are gone.
- Output is nested builder expressions (`ui::text(count.map(|count| alloc::format!("Count: {count}")))`,
  `ui::column![..].padding(16.0)`, `.on_click({ let count = count.clone(); move || .. })`). The two snapshots
  pass `rustfmt --check` except for raw Rust expressions, which keep the lexer's token spacing (`[ 1 , 2 ]`).
- `vi-compiler [--emit rust] <file.vi> [-o out.rs]`. `.vi` `Canvas { paint: f; width; height; redraw: self.x; }`
  → `ui::canvas(super::f).width(..).height(..).redraw_on(&x)`.
- Parity: `tests/codegen_tests.rs` `every_element_maps_to_its_builder_call` (one row per element) and
  `modifiers_are_builder_methods`; snapshots `tests/snapshots/{counter,widgets}.rs` (`UPDATE_SNAPSHOTS=1` rewrites).
  `libs/viui/src/vi_eject_tests.rs` compiles both snapshots inside viui and checks that the ejected counter renders
  the same pixels as the hand-written builder (before and after `count.set(7)`).
- `.vi` strings are unescaped once (`\"`, `\\`, `\n`, `\t`, `\r`), then emitted through `{:?}`; an injection test
  (`"); evil(); ("`) and an escaped-backslash test (`\\{b}` is not interpolation) cover it.
- `viui-demo` uses `Counter::new()` + `into_node()`. `tools/vi-build` and `tools/vi-build-test` are deleted (only
  the latter used the former). CI runs the vi-compiler tests in the host test step.
- Review fixes (independent `haily-reviewer` over phases 01–04, verdict PASS_WITH_RISK, no Critical/High):
  - leak: `Label`/`TextEdit` measure probes held a strong clone of their own text signal inside its subscriptions;
    they now hold `WeakSignal` (new `Signal::downgrade`), `Signal::map` uses a weak source, and `subscribe` prunes
    dropped handles (not during `notify`). Test `a_dropped_label_frees_its_text_signal`.
  - `for` loop variables are formatted once (`alloc::format!("Item {item}")`), not mapped as signals.
  - non-literal property defaults and unsupported types (`duration`) fail with `compile_error!` instead of a silent
    zero value; negative literals are accepted.
  - `Dialog`/`DropDown` fail with `compile_error!` (they need the app's overlay queue; the private queue never
    showed them and leaked dropdown popups).
  - `level += 1` on a float emits `1.0`; a raw `clicked` body gets clones of the properties it names; callbacks
    other than `Button.clicked` fail the build.
- Checks after the last edit:
  - vi-compiler tests (`--target x86_64-unknown-linux-gnu`): 18 + 22 + 15 + 12 + 5 passed;
  - host tests viui + compositor + activator: 87 + 90 + 12 passed (1 ignored);
  - clippy gui workspace rv64 `-D warnings` and `-p viui --features gles2`: clean;
  - lane `viui-managed-surface` (disk rebuilt after the review fixes): passed;
  - Tier 3 Chrome x86: 39/39 passed on the final tree. Two earlier runs failed in checks this change cannot reach
    (the Chromium path uses only `viui::{theme, canvas, surface, window_lifecycle}`): one while another agent's
    uncommitted `service-input` edits were in the tree, one on `https-page-rendered`; an A/B run on the committed
    gui (`9050525`) failed `relaunch-shows-chromium`. The lane is flaky; not fixed here.

### Deviations
- No generated names (`count_label`): the output is nested expressions, so there are no locals to name.
- Generated modules import `use alloc::string::String; use viui::build as ui; use viui::prelude::*;` under
  `#[allow(unused_imports)]`. The `ui::` prefix keeps property names such as `text` or `progress` from shadowing the
  builder functions.
- `#=` (computed) compiles like `:`; it never had behaviour of its own.
- `if`/`for` are evaluated once in `new()` (unchanged semantics, now documented in `codegen/mod.rs` and the guide).
- `vi-compiler` has its own pre-existing clippy findings (`parser.rs` manual `strip_prefix`, `3.14` in a moved test);
  its clippy is not in CI and they are left as they were.
- Culling (reviewer Low): content drawn outside a widget's bounds is not repainted on partial damage and does not
  receive presses. Accepted for now and recorded here.
