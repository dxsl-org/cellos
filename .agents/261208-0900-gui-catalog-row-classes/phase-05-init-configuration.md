# Phase 05 — Init configuration

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
Init no longer hard-codes the activator or the engine paths.

## Key Insights
- `cells/tools/init/src/service_table.rs:88-102` fixed activator; `libs/boot-config/src/lib.rs:283-310` reserved names/paths and `OCEL_ACTIVATOR`.

## Requirements
- Activator becomes a configured row (`config/services.toml` or autoload) with `service_id = OCEL_ACTIVATOR`, optional, restart always.
- boot-config: drop `activator` and engine paths from the reserved lists; keep `OCEL_ACTIVATOR` registrable by configuration only once.
- The kernel still refuses init -> engines (no engine class accepts init).

## Architecture
Config-driven fixed rows, same readiness and registration.

## Related Code Files
`cells/tools/init/src/service_table.rs`, `libs/boot-config/src/lib.rs`, `config/services.toml`, `scripts/generate-boot-config.py`

## Implementation Steps
1. Config row.
2. Remove fixed row and reservations.
3. boot-config tests.

## Todo List
- [ ] Config row.
- [ ] Remove fixed row and reservations.
- [ ] boot-config tests.

## Success Criteria
`cargo test -p cellos-boot-config`, `-p app-init`; Ocel lane.

## Risk Assessment
Medium: init boot ordering.

## Security Considerations
A configured row cannot claim a reserved core id.

## Next Steps
Phase 06.
