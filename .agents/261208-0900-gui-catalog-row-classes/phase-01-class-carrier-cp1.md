# Phase 01 — Class carrier (Law 1 CP1)

checkpoint: true

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
Fix the exact `libs/abi` delta shared by kernel and signer; owner CP1 before any edit.

## Key Insights
- Mirrors `abi::launch_role` (ADR-0038 §34): ASCII value, closed enum, exact match.

## Requirements
New `libs/abi/src/row-class.rs` (module `row_class`):
```rust
pub const ROW_CLASS_SECTION: &str = "__ViCell_class";
pub enum RowClass { BootApp, BootService, App, NetClientApp, DemandEngine, BrowserEngine, EngineActivatorService }
impl RowClass { pub const ALL: [Self; 7]; pub const fn from_bytes(&[u8]) -> Option<Self>; pub const fn as_str(self) -> &'static str }
```
Wire values: `boot-app`, `boot-service`, `app`, `net-client-app`, `demand-engine`, `browser-engine`, `engine-activator-service`. The rows themselves (CapSets) stay kernel constants.

## Architecture
Signer table -> `__ViCell_class` -> signature -> kernel `measured_class` -> task -> `row_for`.

## Related Code Files
- Create `libs/abi/src/row-class.rs`, `row-class-tests.rs`; modify `libs/abi/src/lib.rs`

## Implementation Steps
1. CP1 on the text above.
2. Module, tests, boundary record section 35.

## Todo List
- [ ] CP1 on the text above.
- [ ] Module, tests, boundary record section 35.

## Success Criteria
`cargo test -p abi row_class`: round trip; near misses (case, NUL, padding, role values) are None.

## Risk Assessment
Low: additive. Re-pin of `libs/abi/src/lib.rs` under PAL condition 6 needed at commit.

## Security Considerations
Closed set; a new class is a Law 1 change.

## Next Steps
Phases 02 and 04.
