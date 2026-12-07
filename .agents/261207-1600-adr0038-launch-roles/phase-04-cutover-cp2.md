# Phase 04 — Cutover (Law 1 CP2)

checkpoint: true

## Context Links
- [plan.md](plan.md); phases 01–03; ADR-0038; `launch_profile/tests.rs:1946-2033`

## Overview
Remove the four GUI name arms and the `"activator"` string compare; the kernel names no GUI
caller. Owner reviews the exact diff and evidence (CP2) before commit.

## Key Insights
- `tests.rs:1946` already scans source literals for caller names; extend it to fail on the four
  GUI caller names anywhere under `kernel/src` (catalog target paths excepted).

## Requirements
- `authorize` has no `"desktop"|"terminal"|"chrome"|"activator"` arm.
- `authority.rs` publish check uses `EngineActivator` only.
- ADR-0038 status records B1 done; `docs/abi-boundary-records.md` and launch-profile docs updated.

## Architecture
Role arms only, behind `gui-apps`. Target lists in `gui.rs` remain (catalog amendment).

## Related Code Files
- `kernel/src/loader/launch_profile/{mod.rs,gui.rs,tests.rs}`, `kernel/src/task/syscall/authority.rs`
- `docs/decisions/0038-manifest-declared-launch-roles.md`, `docs/abi-boundary-records.md`

## Implementation Steps
1. Delete name arms and string compare; update tests that used names to use roles.
2. Extend the source scan test.
3. Lanes: x86 Tier 3 Chrome lane, desktop/terminal lane, Ocel activator lane; full CI run.
4. CP2 package: exact diff, test list, lane logs. Commit only after approval.

## Todo List
- [ ] remove arms  - [ ] scan test  - [ ] lanes  - [ ] CI  - [ ] CP2  - [ ] commit + docs

## Success Criteria
Kernel host tests in both feature sets; Chrome, terminal and Ocel lanes pass on images signed
by phase 03; GitHub CI green including `cli-only`.

## Risk Assessment
Medium: an image signed without the role loses its launcher edges (fails closed, visible in lanes).
Rollback: revert this phase's commit; phases 02–03 keep working with names.

## Security Considerations
Net authority unchanged: each role ceiling equals the removed name edge (phase 02 equivalence test).

## Next Steps
Separate policy-semantics amendment for the catalog rows (ADR-0038 Decision 2).
