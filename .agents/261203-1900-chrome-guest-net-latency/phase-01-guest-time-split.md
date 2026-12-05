---
phase: 1
title: "Guest busy vs idle per packet"
status: completed
priority: P1
effort: "0.5-1d"
dependencies: []
tier: medium
checkpoint: false
---

# Phase 1: Guest busy vs idle per packet

## Context Links
- [plan.md](plan.md), [research/measurements.md](research/measurements.md) §2-3

## Overview
The guest takes 1-5 ms from receiving frames to sending the next. Exits explain 0.6-0.8 ms per
interrupt; the rest is unattributed because HLT stays in the guest and counts as guest time.
This phase splits the turnaround into guest CPU, exits and guest idle, with temporary counters.

## Key Insights
- `vcpu1_hlt=0`: the kernel keeps a halted guest in the guest (phase 04 of the previous plan),
  so `guest_ms` cannot tell busy from idle.
- The bench's network tests run while Chromium renders the page on the guest's only vCPU.

## Requirements
- Temporary kernel counter (not committed): time the guest spends halted, read from the
  VMX guest activity state at every exit (HLT state) plus the deadline at which it was entered.
- Temporary Cell counters as in measurements.md §3, plus the guest RX-to-TX turnaround histogram.
- Result table: per RX frame and per interrupt, guest busy µs, guest idle µs, exit µs.

## Architecture
No product change. Counters print every 8192 runs to the serial log; the bench lane runs one
round; deltas over the network-test window are computed by hand into measurements.md §4.

## Related Code Files
- Read/instrument (temporary): `kernel/src/arch/x86_64/hypervisor/svm_registry.rs` (`run_once`),
  `hal/arch/x86/src/x86_64/vmx_vcpu.rs` (activity state), `cells/services/hypervisor/src/exit_counts.rs`,
  `x86-irq-dispatch.rs`, `virtio_net.rs`.

## Implementation Steps
1. Add the halted-time counter and the Cell counters (TEMP markers).
2. One bench round; extract the window; write measurements.md §4.
3. Remove every TEMP line; `git status` shows only the held directed-yield files.

## Todo List
- [x] halted-time counter
- [x] bench round and table
- [x] instrumentation removed

## Success Criteria
- measurements.md §4 attributes at least 80 % of the median turnaround to busy, idle or exits.

## Risk Assessment
Reading the activity state on every exit adds a VMREAD per exit; acceptable for one run.

## Security Considerations
Counters hold counts and times only, no guest data.

## Next Steps
Phase 02 if exits or guest CPU per packet dominate; otherwise re-plan.
