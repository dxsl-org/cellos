# Phase 01 — Role carrier (Law 1 CP1)

checkpoint: true

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md) §2–3, §"unsafe"
- ADR-0038 "Decision"; `docs/code-standards.md` Law 1; `docs/abi-boundary-records.md`

## Overview
Fix the exact `libs/abi` delta the kernel and the signer share, and get the owner's CP1 on it
before any edit.

## Key Insights
- `__ViCell_image` already gives the pattern: a signer-written section, covered by the signature,
  believed only when verified (`kernel/src/loader/image-name-section.rs:16-45`).
- The role need not appear in any syscall record: it is consumed only by `launch_profile` and
  `register_service`.

## Requirements
Proposed delta, new file `libs/abi/src/launch-role.rs` (module `launch_role`):
```rust
/// ELF section holding the launch role. Only the signing tool writes it.
pub const LAUNCH_ROLE_SECTION: &str = "__ViCell_role";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchRole { AppLauncher, ShellHost, GuestLauncher, EngineActivator }
impl LaunchRole {
    /// Exact ASCII match; anything else (case, padding, NUL, unknown) is `None`.
    pub const fn from_bytes(raw: &[u8]) -> Option<Self>;
    pub const fn as_str(self) -> &'static str;
}
```
Wire values: `app-launcher`, `shell-host`, `guest-launcher`, `engine-activator`.

## Architecture
Signer table → `__ViCell_role` bytes → signature → kernel `declared_role` (verified + launch_named)
→ task field → `CallerLaunchState::role` → role arm. Fail closed at every arrow.

## Related Code Files
- Create: `libs/abi/src/launch-role.rs`, tests in `libs/abi/src/launch-role-tests.rs`
- Modify: `libs/abi/src/lib.rs` (module), `docs/abi-boundary-records.md` (record)

## Implementation Steps
1. Present the delta above to the owner (CP1). Stop until approved.
2. After CP1: add the module and its tests; add the boundary record.

## Todo List
- [ ] CP1 approval of the exact text above
- [ ] module + tests + boundary record

## Success Criteria
- `cargo test -p abi launch_role`: round trip of the four values; rejection of `""`,
  `App-launcher`, `app-launcher\0`, `app-launcher ` and a 25-byte value.

## Risk Assessment
Low: additive module, no existing byte reinterpreted. Rollback: delete the module.

## Security Considerations
The enum is the closed ceiling set; adding a variant is itself a Law 1 change.

## Next Steps
Phases 02 and 03 in parallel.
