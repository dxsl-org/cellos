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
- [ ] parity table + snapshots
- [ ] emitter rewrite
- [ ] `--emit rust`, `Canvas`
- [ ] demo migrate, dedupe, CI
- [ ] checkpoint + review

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
