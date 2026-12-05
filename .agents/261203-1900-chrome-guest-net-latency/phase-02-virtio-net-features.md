---
phase: 2
title: "virtio-net event index and checksum offload"
status: pending
priority: P1
effort: "2-3d"
dependencies: [1]
tier: thinking
checkpoint: true
---

# Phase 2: virtio-net event index and checksum offload

## Context Links
- [plan.md](plan.md), [research/measurements.md](research/measurements.md) §3
- virtio 1.x specification: 2.7.10 (used buffer notification suppression, `VIRTIO_F_EVENT_IDX`),
  5.1.3 (net feature bits), 5.1.6.2 / 5.1.6.4 (checksum fields in `virtio_net_hdr`)

## Overview
The device offers only `VIRTIO_NET_F_MAC`. Every received batch raises an interrupt and every
transmitted frame is a notify; each interrupt costs ~7 exits to the Cell. With `EVENT_IDX` the
guest tells the device when it wants the next interrupt or notify, so a burst costs one of each.
With checksum offload the guest stops computing TCP/UDP checksums in software.

## Key Insights
- 1767 RX frames came in 153 batches with 544 interrupts and 398 TX notifies (one frame each).
- RX checksums: frames arrive from the NIC with full checksums; setting `DATA_VALID` requires the
  host to have verified them, so `GUEST_CSUM` is only offered if the net service or the Cell verifies
  (cost measured before deciding). TX `CSUM`: the Cell completes the partial checksum before the frame
  leaves (one pass over the payload it already copies).

## Requirements
- Functional: `VIRTIO_F_EVENT_IDX` on both net queues (used_event / avail_event honoured; notify and
  interrupt suppressed when the guest asks).
- Functional: `VIRTIO_NET_F_CSUM` with the Cell completing `NEEDS_CSUM` frames before `OP_SEND`;
  `VIRTIO_NET_F_GUEST_CSUM` only if step 1 shows verification is cheaper than the guest's.
- Non-functional: no wire change; the guest-visible device changes only in offered features.

## Architecture
Cell only: `virtqueue.rs` (event index read/write), `virtio_net.rs` (features, header handling, TX
checksum completion), `x86-irq-dispatch.rs` (raise only when the guest's used_event is passed).

## Related Code Files
- Modify: `cells/services/hypervisor/src/virtqueue.rs`, `virtio_net.rs`, `virtio_mmio.rs`
  (feature negotiation), `x86-irq-dispatch.rs`
- Tests: host tests in the hypervisor crate for event-index arithmetic (wraparound) and checksum completion.

## Implementation Steps
1. Measure the cost of verifying RX checksums in the Cell (decides `GUEST_CSUM`).
2. Event index for the RX and TX queues; host tests for wraparound.
3. TX checksum completion; host test against a known TCP/UDP frame.
4. Bench and exit table before/after; Chrome lane (24 checks); tier3-virtio-e2e, tier3-hostile.

## Todo List
- [ ] RX checksum verification cost
- [ ] EVENT_IDX
- [ ] TX CSUM
- [ ] bench, exit table, lanes

## Success Criteria
- Interrupts per RX frame and notifies per TX frame fall by at least half under the download.
- Bench: fetchN and download improve beyond the run-to-run spread (3 rounds), no new failures.

## Risk Assessment
A wrong event-index comparison loses an interrupt and stalls the guest's network; the hostile lane
and the wraparound tests are the guard. Checksum mistakes drop traffic silently: tests on real frames.

## Security Considerations
Header fields come from the guest: `csum_start`/`csum_offset` are bounds-checked against the frame
before any write; a bad header drops the frame.

## Next Steps
Phase 03 decision with the new exit table.
