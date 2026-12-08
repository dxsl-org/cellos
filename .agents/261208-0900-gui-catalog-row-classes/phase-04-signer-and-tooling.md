# Phase 04 — Signer and tooling

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
`config/launch-classes.toml` drives `__ViCell_class`; export and checks learn the table.

## Key Insights
- Same mechanics as `config/launch-roles.toml`.

## Requirements
- Signer strips then writes the section; table validated (unknown class, bad name refused).
- `catalog.generated.json`: GUI rows leave the kernel export; `check-catalog.py` accepts a `/bin` path covered by a kernel row or a class row; `sign-policy.py` `kernel_request` takes the class request (ocel NET_CLIENT).

## Architecture
Python mirrors of the class values with a sync test against `row-class.rs`.

## Related Code Files
`scripts/sign-cell.py`, `scripts/test_cellos_sign.py`, `config/launch-classes.toml`, `scripts/check-catalog.py`, `scripts/sign-policy.py`, `kernel/src/catalog_export.rs`, `scripts/catalog.generated.json`

## Implementation Steps
1. Table + signer.
2. check-catalog and sign-policy.
3. Tests.

## Todo List
- [ ] Table + signer.
- [ ] check-catalog and sign-policy.
- [ ] Tests.

## Success Criteria
`python3 scripts/test_cellos_sign.py`, `check-catalog.py`, `sign-policy.py` round trip, `catalog_export` host test.

## Risk Assessment
Low-medium.

## Security Considerations
The class table is authority; review like kernel rows.

## Next Steps
Phase 06.
