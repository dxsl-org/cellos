# Phase 02 — Kernel measures and dispatches roles

## Context Links
- [plan.md](plan.md); [scout-report.md](scout-report.md) §1, §5; phase 01 delta

## Overview
The kernel reads `__ViCell_role` from a verified image, keeps it write-once on the Cell root,
and `authorize` / `register_service` accept the role next to the existing names.

## Key Insights
- Identity is read in two places: `authorize_launch_edge` (`spawn.rs:319-354`) and
  `SessionPublication::current` (`launch.rs:654-668`); both go through `launch_identity_in`
  (`spawn.rs:300-317`), so the role is added there once.
- `launch_named` already blocks laundering via ELF/Mem bytes and aliases.

## Requirements
- Role believed only when `verified` and the root is `launch_named`; else `None`.
- Role is immutable for the incarnation (bound with the image in `bind_image`, `tcb.rs:627-640`).
- Role arms under `gui-apps`, map 1:1: `AppLauncher`→`desktop_profile`, `ShellHost`→
  `terminal_profile`, `GuestLauncher`→`chrome_profile`, `EngineActivator`→`activator_profile`
  (with `has_spawn`, as the name arm). `OCEL_JS`/`OCEL_PDF` publish accepts `EngineActivator`.
- Name arms stay until phase 04.

## Architecture
`image-name-section.rs` gains `declared_role` (same duplicate/`NOBITS` rules) → `StagedMeasurement`
(`launch.rs:23-31`) → task `launch_role: Option<LaunchRole>` → `CallerLaunchState.role` →
`authorize` matches `caller.role` first, then `caller.name`.

## Related Code Files
- `kernel/src/loader/image-name-section.rs`, `governed_spawn.rs:97,229-235`
- `kernel/src/task/{launch.rs,tcb.rs}`, `kernel/src/task/syscall/spawn.rs:119-125,300-361`
- `kernel/src/loader/launch_profile/{mod.rs,gui.rs,tests.rs}`
- `kernel/src/task/syscall/authority.rs:617-637`, `kernel/src/task/syscall/tests.rs:1400-1600`

## Implementation Steps
1. `declared_role` + host tests (absent, duplicate, `NOBITS`, unknown, unsigned image claiming a role).
2. Carry role through staging to the task; expose in `CallerLaunchState`.
3. Role arms in `authorize`; role check in `register_service`.
4. Tests: for each role, `authorize(role)` equals `authorize(old name)` over every route × every
   catalog path × has_spawn/has_supervisor; a role without `launch_named` or without
   verification gets nothing; core build (`--no-default-features` set used by CI) gives no role edge.

## Todo List
- [ ] declared_role  - [ ] task field  - [ ] dispatch  - [ ] register_service  - [ ] tests both feature sets

## Success Criteria
Kernel host tests for `launch_profile`, `image-name-section`, `task::syscall` pass with and
without `gui-apps`; `cargo check` of the shipping kernel targets.

## Risk Assessment
Medium: authority path. Coexistence means no image changes behaviour yet. Rollback: revert.

## Security Considerations
Role from an unverified section must never reach `CallerLaunchState`: covered by step 1/4 tests.

## Next Steps
Phase 04 after phase 03.
