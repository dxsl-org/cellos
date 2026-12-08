# Phase 01: remove Elm and the v1 widget stack

## Context Links
- [plan.md](plan.md) D1, D2 · [scout-report.md](scout-report.md) "Three app models today"

## Overview
Delete the Elm facade and every v1 type so that `ViNode` is the only widget model. No consumer uses v1 today.

## Key Insights
- Elm wraps v1 `ViWidget`, not `ViNode` (`elm.rs:14,45`). Removing Elm without v1 would leave a dead widget system.
- `event::Event`, `KeyCode`, `Modifiers` and `MouseButton` are shared with v2 and stay. `EventCx` and `EventStatus`
  (`event.rs:123-180`), `response.rs` and `layout::LayoutNode` serve v1 only.

## Requirements
- Remove the modules `elm`, `widget`, `widgets`, `state_store` and `window`, plus `response` if nothing in v2 uses it.
- Remove the v1-only items from `event.rs` and `layout.rs`.
- `prelude.rs` re-exports only v2 types.
- Delete the v1 test in `font_context.rs` (`custom_size_and_v1_layout_share_font_metrics`). Keep the v2 metric tests.
- `lib.rs` module docs (`//! - P07: pub mod window ...`) describe the remaining modules.
- D2: `widgets/markdown.rs` and `widgets/rich_text.rs` are deleted here too. Write the SHA of the last commit that
  still has them into phase 05 ("Context Links"), because phase 05 ports their parsers and tests from that commit.

## Architecture
No new types. `app_runner::ViApp` keeps its name. Once `elm::ViApp` is gone the name clash ends.

## Related Code Files
- Delete:
  - `gui/libs/viui/src/{elm.rs, widget.rs, state_store.rs, window.rs, response.rs}`;
  - `gui/libs/viui/src/widgets/`;
  - `gui/libs/viui/src/widgets.rs` if it exists.
- Edit:
  - `gui/libs/viui/src/{lib.rs, prelude.rs, event.rs, layout.rs, font_context.rs, node.rs}` (the docs that mention v1).

## Implementation Steps
1. Grep `gui/` and `tests/` for every symbol to be removed. Expect hits only inside viui (assumption A1).
2. Delete the modules and fix `lib.rs`/`prelude.rs`.
3. Strip the v1 items from `event.rs`/`layout.rs`; fix compile errors only where v2 code referenced them.
4. Run `cargo fmt`, host tests and clippy on rv64 for the gui workspace.

## Todo List
- [ ] grep consumers
- [ ] delete modules
- [ ] trim `event.rs`/`layout.rs`/`prelude.rs`
- [ ] host tests + clippy

## Success Criteria
- Compiles: `cargo check --manifest-path gui/Cargo.toml --workspace --target riscv64gc-unknown-none-elf`.
- Tests: `cargo test --manifest-path gui/Cargo.toml -p viui --target x86_64-unknown-linux-gnu` is green. The test
  count drops by the v1 tests only.
- `rg "ViWidget|elm::|WidgetStateStore|EventCx" gui/` returns nothing.

## Risk Assessment
- Low. A hidden consumer would make it fail to compile; nothing breaks silently.
- Rollback: `git revert`. There is no irreversible effect.

## Security Considerations
None. No capability or IPC surface changes; `run_app` was the only extra `sys_recv` loop and it is removed.

## Next Steps
Phase 02.
