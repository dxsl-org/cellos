---
phase: 4
title: "Counting allocator and Monty resource limits"
status: completed
priority: P1
effort: "1d"
dependencies: [1]
tier: medium
checkpoint: false
---

# Phase 4: Counting allocator and Monty resource limits

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Make Monty's `max_memory` real on cellos and pick the default limits the python cell runs with. Monty enforces memory only through
`monty_types::resource::LIVE_MEMORY`, which only a counting global allocator updates.

## Requirements

- Functional: the python cell's `#[global_allocator]` wraps `std::alloc::System` (the PAL heap) and keeps `LIVE_MEMORY` exact for alloc,
  dealloc, realloc and alloc_zeroed. A hard limit ends the cell with a reason (`MemoryError` is not reachable below the interpreter).
  The reason goes to the session's stderr stream when the cell has one (phase 5's output module), else `sys_log`; `println!`
  alone reaches only the UART (`kernel/src/task/syscall/ipc.rs:1194-1235`), not the Terminal window.
- Functional: defaults are set in one table: `max_memory` (soft; heap − 4 MiB headroom from `memory_limit_with_headroom`),
  `max_feed_duration` (default 60 s per script/`-c` run or REPL line; `--timeout SECS`, 0 = none), `max_recursion_depth` (1000)
  and `max_total_sleep_secs`. Flags never raise anything past the hard limit.
- Functional: the hard-limit path writes its reason to session stderr and ends with `ostd::syscall::sys_exit(137)`; it never calls
  `abort` (the PAL's `abort_internal` is a trapping instruction, reported as `[fault] Cell`, `kernel/src/sched/scheduler.rs:1483`).
- Non-functional: a hand-written counting wrapper (~60 lines) in the cell. `monty-alloc` is ruled out: its `out_of_memory` writes
  `io::stderr()` (UART only in the PAL) and calls `process::exit`/`abort` (`monty-alloc/src/lib.rs:126-140`).

## Architecture

```mermaid
flowchart LR
  A[python cell #global_allocator Counting] --> S[std System -> PAL heap]
  A --> L[LIVE_MEMORY atomic]
  M[Monty ResourceTracker] -->|probe at checkpoints| L
  A -->|over hard limit| X[stderr reason + sys_exit 137: domain released, no fault]
```

## Assumptions

- **Claim:** `GlobalAlloc` code may call `sys_exit` directly (no allocation on that path; the stderr write uses a static buffer).
  **Confidence:** medium. **How to verify:** the hard-limit witness case.
- **Claim:** `LIVE_MEMORY` counting excludes nothing Monty allocates (everything goes through the global allocator in a std cell).
  **Confidence:** high (no other allocator exists in the cell).

## Related Files

- Create: `limits.rs` and `counting_alloc.rs` (defaults table and wrapper). Phase 5 moves them into `cells/runtimes/python`; in
  this phase they live in `cells/demos/monty-smoke`.
- Modify: `cells/demos/monty-smoke/{Cargo.toml,src/main.rs}` (memory cases).

## Implementation Steps

1. Write the counting wrapper; host tests: alloc/realloc/dealloc balance, alloc_zeroed, zero-size, counter never underflows.
2. Add witness cases: `[0] * 100_000_000` → `MemoryError` (soft limit); a hard-limit case → exit 137 with the reason on stderr,
   domain released, no `[fault] Cell`; `while True: pass` with `--timeout 1` → `TimeoutError`.

## Success Criteria

- [x] The witness `memory-soft` case prints `MemoryError`; the hard-limit case exits 137 with a released domain and no fault line.
- [x] Wrapper host tests pass.

## Evidence

- `cargo test --target x86_64-unknown-linux-gnu --bin monty-smoke`: 4/4 (count balance over alloc, alloc_zeroed, realloc
  grow/shrink, dealloc; soft limit = heap − headroom; timeout plumbing).
- `X86_ACCEL=kvm MONTY_SMOKE_RUNS=2 scripts/x86/qemu-monty-smoke.sh`: `MONTY-SMOKE: PASS`, all 10 cases ×2 incl. `defaults-run`,
  `memory-soft`, `feed-timeout` (defaults table); each run then logs `[monty] hard memory limit: the PAL heap is exhausted;
  exiting 137`, `Syscall::Exit: task N exited with code 137`, `DOMAIN-FRAME-RELEASE: PASS ... leaked=0`, no `[fault] Cell`.
- `--link-only riscv64` and `aarch64` link; `cellos-sign --check --strict` OK (70 allowlisted files); code metrics current.

## Security Considerations

The soft limit is the sandbox's main defence against memory bombs. The link-time PAL heap is the hard ceiling inside the cell, and
phase 2's live-instance limit bounds how many such heaps exist at once.

## Risk Notes

- Wall-clock limits count time blocked on a slow terminal; a huge `print` to a slow Terminal could hit the feed limit. Phase 5
  treats a stream-write timeout separately (its own exit code), and the hostile suite checks it.

## Deviation Log

- **Decision:** the hard limit is PAL heap exhaustion itself, not a separate byte ceiling. The wrapper turns `System`'s null into
  the reason line + `sys_exit(137)`. A separate ceiling below the heap could still be overtaken by fragmentation (null before the
  ceiling, then the alloc-error handler faults the cell); intercepting null covers both. Soft limit = heap − 4 MiB
  (`limits::max_memory`, heap size from `build.rs` via `CELLOS_PAL_HEAP_BYTES`).
- **Surprise:** Monty measures `LIVE_MEMORY − BASELINE_MEMORY`, and an unset baseline (`usize::MAX`) makes that 0, so `max_memory`
  never fires. `limits::arm()` stores the start-up live count as the baseline; the python cell must call it before its first run.
- **Deviation:** no zero-size host test: `GlobalAlloc` callers never pass size 0 and `System` with size 0 is UB. Underflow cannot
  occur because the wrapper is the global allocator from the first allocation. `--timeout 1` is phase 5's flag; the witness
  exercises the same `limits::defaults(Some(..))` path with 500 ms.
- **Deviation:** the reason goes to `sys_log` (UART) for now; phase 5 routes it to session stderr. New unsafe file allowlisted as
  `legacy-raw-ptr` (no allocator class exists), approver per approved plan — owner to confirm at commit.
