# C2C Full Review Continuation

Date: 2026-12-21
Scope: Cellos C2C wire, OSTD contract/stream/upgrade, cellbox C2C, Slot-7 guest bridge, guest bridge host tool.

## Evidence

- `cargo test --config 'build.target="x86_64-pc-windows-msvc"' -p wire --lib` -> 115 passed.
- `cargo test --config 'build.target="x86_64-pc-windows-msvc"' -p ostd --lib` -> 123 passed.
- `cargo check --config 'build.target="x86_64-unknown-none"' -p wire -p ostd` -> passed.
- `cargo fmt -p wire -p ostd -- --check` -> passed.
- The default Cargo configuration cannot run host tests directly because the repository default target is bare-metal RISC-V and the workspace runner config is invalid on this Windows host; using an isolated target directory and explicit Windows host target avoids that environment issue.
- `tools/cellos-guest-bridge` was intentionally checked against Windows only as an unsupported target probe; it fails because the crate is Unix/Linux-specific (`std::os::unix`, Unix sockets, termios/ioctl). This is not a Linux production failure, but the manifest currently does not declare a target restriction or an explicit compile_error for non-Unix targets.

## Confirmed findings

### C2C-RVW-001 — High — guest bridge deadline is admission-only, not an execution deadline

Evidence: `cells/services/hypervisor/src/c2c_bridge_gate.rs:545` only rejects a frame when `frame.header.deadline_ms > rule.max_deadline_ms`. `GuestBridgeRuntime::drive_ipc_unlocked` submits `PendingRawCall` and polls it, but no per-submission deadline timestamp is stored or checked before/while polling. Therefore a request with an accepted deadline can remain in `inflight` until the provider settles or the VM teardown path; the advertised `deadline_ms` does not bound execution.

Impact: a guest can occupy one of the 16 inflight slots with many accepted calls whose provider never replies. This is a bounded resource DoS and violates the meaning of a request deadline. The 16-slot cap limits blast radius but does not implement deadline semantics.

Required remediation: store an absolute monotonic expiry per `InflightSlot`, reject/settle expired calls as `ReplyUncertain` (or the project’s explicit pre-dispatch refusal if acceptance is provably not begun), cancel the pending call, release the RX reservation, and add tests for: expiry before dispatch, expiry after dispatch, tick wraparound, and slot reuse after expiry. Do not infer expiry from the frame's relative `deadline_ms` without recording submission time.

### C2C-RVW-002 — Medium — guest bridge tool has no declared non-Linux build boundary

Evidence: `tools/cellos-guest-bridge/src/sysfs_port.rs`, `src/mux.rs`, `src/main.rs`, and `src/bin/c2c_guest_e2e_driver.rs` directly import Unix-only APIs. A Windows-target compile fails with unresolved `std::os::unix` symbols. The crate is excluded from the main workspace, so this does not affect Cellos' Linux guest image build, but it makes the supported platform contract implicit and causes a confusing failure on other hosts.

Required remediation: either add an explicit `compile_error!` for non-Unix/non-Linux targets with a clear message, or gate the package/binaries in Cargo metadata and document the supported target. Add a CI check for the declared Linux target rather than treating an accidental Windows failure as the only boundary.

## Rejected false positives

- CRC32 incremental use is correct: randomized compositional checks agree with `crc32(a || b) == crc32(crc32(a), b)` for 1,000 generated pairs; the implementation's complement-at-entry/complement-at-exit convention is intentional.
- `libs/wire` and `libs/ostd` C2C tests pass on the explicit host target, and their bare-metal compilation passes; no wire framing, schema-digest, stream, upgrade-trailer, or caller-origin defect was reproduced in this pass.
- Transcoders explicitly reject trailing bytes, unknown fields, over-depth values, oversized collections, and non-finite floats.

## Status

The C2C review is **not production-clean** until C2C-RVW-001 is fixed and tested. C2C-RVW-002 is a portability/governance fix, not a runtime security blocker for the Linux guest target.
