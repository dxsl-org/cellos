---
phase: 1
title: "ISR/ACK share of Cell exits"
status: done
priority: P2
effort: "0.5d"
dependencies: []
tier: medium
checkpoint: false
---

# Phase 1: ISR/ACK share of Cell exits

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md)
- `.agents/261203-1900-chrome-guest-net-latency/research/measurements.md` §3, §9

## Overview
`exit_counts.rs` counts virtio exits per device, not per register. Split them once into
ISR read (0x060), ACK write (0x064), notify (0x050) and other, per slot, to decide phase 02.

## Key Insights
- The soak's 589 519 vCPU runs include 140 k virtio exits (`cell_net` + `cell_gpu` +
  `cell_blk`); the ISR/ACK share is not known. [ASSUMPTION] ~2 of every 3 net exits and a large
  part of line-3 exits are ISR/ACK (Linux reads every device's ISR on a shared line).

## Requirements
- Temporary counters only; reverted before phase 02 (no commit).
- One bench round and one 600 s soak on HEAD with the counters.

## Architecture
In `exit_counts.rs::record`, for `MmioRead/MmioWrite` in the virtio window, also count by
`(slot, offset class)`; print the table with the existing end-of-run stats line.

## Related Code Files
- Modify (temporary): `cells/services/hypervisor/src/exit_counts.rs`
- Read: `scripts/tier3_chrome_bench.py` (stat line parsing)

## Implementation Steps
1. Add the per-register split; build the bench image.
2. `BENCH_ROUNDS=1 BENCH_REFERENCE=0` run, then `BENCH_SOAK=600`.
3. Record the table in `research/measurements.md` §1; revert the counters.

## Todo List
- [ ] counters
- [ ] bench + soak
- [ ] table recorded, counters reverted

## Success Criteria
- Table with ISR, ACK, notify, other per slot and their share of all vCPU runs.
- Decision recorded: proceed to 02 if ISR + ACK >= 20 % of all returns to the Cell.

## Risk Assessment
None to the product (reverted). Rollback: `git checkout` the file.

## Security Considerations
None: counters in the Cell's own memory.

## Next Steps
Phase 02 if the threshold holds; otherwise stop and report the split.
