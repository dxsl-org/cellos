---
phase: 4
title: "Counting allocator and Monty resource limits"
status: pending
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

- [ ] The witness `memory-soft` case prints `MemoryError`; the hard-limit case exits 137 with a released domain and no fault line.
- [ ] Wrapper host tests pass.

## Security Considerations

The soft limit is the sandbox's main defence against memory bombs. The link-time PAL heap is the hard ceiling inside the cell, and
phase 2's child-charged quota bounds the frames behind it, so a bomb cannot take memory beyond the cell's quota.

## Risk Notes

- Wall-clock limits count time blocked on a slow terminal; a huge `print` to a slow Terminal could hit the feed limit. Phase 5
  treats a stream-write timeout separately (its own exit code), and the hostile suite checks it.

## Deviation Log

None.
