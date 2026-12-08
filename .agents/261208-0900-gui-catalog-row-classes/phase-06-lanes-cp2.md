# Phase 06 — Lanes and CP2

checkpoint: true

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
Prove the cutover on images and present CP2.

## Key Insights
- Lanes from ADR-0038: Tier 3 Chrome x86 (desktop, terminal, chrome), rv64 Ocel QuickJS (activator, engines), plus the browser-engine profile domain lane if present.

## Requirements
- All kernel host tests, clippy (rv64, core, x86, aarch64), lint-stage checks, rust-std re-pin, lanes, independent review.

## Architecture
-

## Related Code Files
-

## Implementation Steps
1. Run checks and lanes.
2. Independent review.
3. CP2 package; commit and push after approval.

## Todo List
- [ ] Run checks and lanes.
- [ ] Independent review.
- [ ] CP2 package; commit and push after approval.

## Success Criteria
CI green on main.

## Risk Assessment
Guest Chromium segfault (pre-existing) may flake the Chrome lane; rerun once.

## Security Considerations
Review focuses on unresolved ceilings and shadowing of core rows.

## Next Steps
Close ADR-0039.
