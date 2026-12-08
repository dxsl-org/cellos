# Phase 03 — Deferred edge ceilings and deletion of GUI paths

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
Edges to targets without a kernel row resolve their ceiling from the child's class after measurement; delete the GUI path tables.

## Key Insights
- `authorize` runs before the ELF is read (`spawn.rs` `spawn_from_path`).
- `governed_spawn` already intersects the edge ceiling after manifest parsing; that is where the class is known.

## Requirements
- `LaunchProfile.child_ceiling` becomes `ChildCeiling::{Fixed(CapSet), Class(ClassUse)}`; `ClassUse` = `Boot{init_fixed}` | `UserTarget` | `EngineBoot` with the classes it accepts.
- `init_profile`: class target -> `Class(Boot)` accepting boot-app, boot-service, engine-activator-service; user-target classes via `Class(UserTarget)`; engines never.
- `app_launcher`, cellbox, hypha, tool-spawn reviewed targets: `Class(UserTarget)` when no kernel row.
- engine activator: `Class(EngineBoot)` accepting demand-engine, browser-engine.
- `governed_spawn`: resolve, refuse when unresolved; re-apply the ELF-route rule; `with_path_caps` uses the class request.
- `SessionPublication::current`: resolve from `measurement.class`.
- domain admission: `BrowserEngine` class + policy `Permit` for the admitted path.
- Delete `catalog/gui.rs`, `INIT_BOOT_CELLS`, `DEMAND_ENGINES`, `GUI_ROW_PATHS`.

## Architecture
Edge decides *which* class field applies; admission decides the value.

## Related Code Files
`launch_profile/{mod,gui,profiles,targets,tests}.rs`, `loader/governed_spawn.rs`, `loader/spawn_request.rs`, `task/syscall/spawn.rs`, `task/launch.rs`, `loader/domain_admission.rs`, `catalog.rs`, `catalog/gui.rs` (delete), `boot_ceiling/selftest.rs`

## Implementation Steps
1. ChildCeiling and resolution.
2. Edge rewrites.
3. Admission and session re-check.
4. Delete path tables; source-scan test: no GUI install path literal under kernel/src outside tests.

## Todo List
- [ ] ChildCeiling and resolution.
- [ ] Edge rewrites.
- [ ] Admission and session re-check.
- [ ] Delete path tables; source-scan test: no GUI install path literal under kernel/src outside tests.

## Success Criteria
Host tests both feature sets; exhaustive test: every (caller, route, class) gives the old ceiling.

## Risk Assessment
High: authority path. Rollback: revert.

## Security Considerations
Unresolved ceiling must never reach task creation; covered by tests and lanes.

## Next Steps
Phase 06.
