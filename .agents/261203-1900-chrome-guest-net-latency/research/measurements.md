# Measurements — Chrome guest network latency (2026-12-03)

Machine: i7-14700, WSL2 (Hyper-V -> KVM -> CellOS -> guest), QEMU 8.2.2, `-smp 4 -m 6G`,
Chrome guest 1 vCPU / 3072 MiB. Lane: `scripts/qemu-tier3-chrome-bench-x86.sh`. All
instrumentation was temporary and is removed; patches kept outside the tree
(`/tmp/rxlat-instrumentation.patch`, `/tmp/wakelat-kernel-instrumentation.patch`).

## 1. Head (net batching, 4de4b19638) against plain QEMU/KVM, 2 rounds each

| metric | CellOS | QEMU/KVM |
|---|---|---|
| rtt p50 / p95 (ms, incl. ~40 ms server delayed ACK) | 72.2 / 143.4 | 44.4 / 50.1 |
| fetchN, 100 x 8 KiB (ms) | 3469 | 121 |
| 8 MiB download (MiB/s) | 9.1 | 294 |

Packet capture at the CellOS machine's e1000 (`filter-dump`): no retransmission; server answers
0.6 ms after a request; from server data at the NIC to the guest's next frame: p50 5.5 ms,
p90 10 ms, p99 20 ms.

## 2. Where a round trip waits (rdtsc in net service, e1000 driver, kernel)

| span | before | with directed yield (uncommitted) |
|---|---|---|
| net -> e1000 command, TX | 1-5 ms (85 %) | < 250 µs |
| net -> e1000 command, RX | 1-2 ms (~45 %) | < 100 µs |
| inside the driver | < 250 µs (TDT write ~80 µs, RDT ~10 µs) | same |
| frame waits in the guest's port | mostly < 100 µs (masked: the hypervisor's own poll drained the NIC) | 1-5 ms |
| guest: RX delivered -> next TX notify | — | 1-5 ms (p50 bucket 1-2 ms) |
| TX notify served (exit + OP_SEND) | — | 100-250 µs |

Kernel trace: the slow driver wakes all had `/bin/hypervisor` (the vCPU thread) ahead in the
hart's ready queue; a reply put the caller behind it the same way. Directed yield (peer runs
next when a task blocks on it; a replied caller runs next) removed both. Bench unchanged
(3 rounds A/B: rtt p50 60.3 vs 56.3 ms, fetchN 3.76 vs 3.84 s, 8.7 vs 8.8 MiB/s, 0/3 failures each).

A helper thread that busy-polled the port and injected the IRQ at once (experiment, removed):
bench unchanged (fetchN 3.59 vs 4.19 s, 9.5 vs 8.8 MiB/s, within noise).

## 3. Exits per packet (5.9 s window covering the page's network tests)

Cumulative snapshots every 8192 runs; window t=44.06 s -> 49.93 s.

| item | count | per RX frame (1767) | per net IRQ (544) | Cell time |
|---|---|---|---|---|
| RX frames / batches | 1767 / 153 | | | |
| TX notifies (1 frame each) | 398 | 0.23 | | |
| net IRQs injected | 544 | 0.31 | | |
| 8259 port exits (EOI out 0x20, IMR in 0x21, IMR out 0x21 x2) | 2194 | 1.24 | 4.0 | 14 ms (6 µs each) |
| virtio-net MMIO exits (ISR, ACK, notify) | 1529 | 0.87 | 2.8 | 62 ms (41 µs each) |
| idle/preemption boundaries (`deadline` 4135, eager 1 ms poll) | 4425 | 2.5 | | 440 ms (99 µs each) |
| all `RunVcpu` runs | 8192 | 4.6 | | |

Kernel: run 5318 ms, in guest 4557 ms (HLT stays in the guest, so this includes idle);
761 ms around the guest = 93 µs per run. MSR (TSC deadline) 2960, EPT 2219, I/O 2194, host IRQ 518.

Reading: each guest interrupt costs ~7 exits to the Cell (4 PIC + ~3 virtio-mmio), about
0.6-0.8 ms at ~93 µs per run, plus the 1 ms boundary cadence. That is a large share of the
1-5 ms guest turnaround; the rest is inside the guest (one vCPU running Chromium) and is not
measured yet. The device offers only `VIRTIO_NET_F_MAC`: no checksum offload, no TSO/GSO, no
`MRG_RXBUF`, no `EVENT_IDX` (QEMU's virtio-net offers all of them to the reference guest).

## 4. Phase 01: guest busy vs idle, and where a round trip goes (2026-12-03)

Temporary counters (removed): at every run-deadline or host-interrupt exit the kernel read the
guest activity state (halted or active) and, when active, CPL and RIP; the Cell timed RX delivered
-> first virtio-net register access (the guest's ISR read) -> next TX notify.

**Guest state during the page's network tests** (kernel samples, t=44.9 -> 56.2 s): halted 348,
active 6045, i.e. **the vCPU was busy 95 % of the time**; of the active samples 72 % in user mode
(Chromium), 28 % in the kernel. One-second RIP windows are diffuse: user pages spread over three
Chromium executables mappings and several libraries, kernel samples spread over entry code and
scattered functions. No single spin loop. The vmlinux in `.alpine-cache-x86` is stripped, so kernel
RIPs are not symbolized.

**vCPU thread time over the same window** (wall 11.3 s): in the guest 68 %, kernel exit handling
around the guest 16 %, outside `RunVcpu` (Cell work, waiting for a CPU) 16 %.

**One receive -> transmit turn** (277 turns):

| span | <250 µs | 250-500 µs | 0.5-1 ms | 1-2 ms | 2-5 ms | 5-10 ms | >= 10 ms |
|---|---|---|---|---|---|---|---|
| RX delivered -> guest reads ISR (interrupt latency) | 4 | 24 | 232 | 15 | 2 | 0 | 0 |
| ISR read -> TX notify (guest processing) | 0 | 0 | 97 | 105 | 37 | 18 | 20 |

Cell exits per turn: 10.6, of them 4.2 to the 8259. The PIC accesses come before the ISR read
(mask/ack), which is why the interrupt latency sits at 0.5-1 ms.

**Same page, CellOS head vs plain QEMU/KVM, 2 rounds** (temporary `mem` step on the page: 128 MiB
written one byte per 4 KiB page, fresh then again):

| metric | CellOS | QEMU/KVM |
|---|---|---|
| js1 (ms) | 351 | 288 |
| first touch of fresh pages (ms) | 58.6 | 44.4 |
| same pages again (ms) | 2.1 | 0.8 |
| fetchN (ms) | 4120 | 127 |

Plain compute and page faults are 1.2-1.3x slower; the network tests are 30x slower.

**Four guest vCPUs** (`/chrome-guest-vcpus` = 4, 8-CPU machine, head4 2 runs vs head1 1 run):
fetchN 3803 -> 1901 ms, download 9.2 -> 11.1 MiB/s, rtt p50 59 -> 65 ms (unchanged), scroll
frames 282 -> 165 (as in phase 05 of the previous plan).

**Reading.** During the network tests the guest is CPU-saturated by Chromium work, not idle
waiting on the network. Exits take about a third of the vCPU thread's time, so removing all of
them could give back at most ~1.4-1.5x, far from the 30x gap. Doubling CPU (4 vCPUs) halves the
parallel-fetch time; sequential round trips (rtt) do not improve at all, so ~15 ms per request is
latency in a chain of guest wakeups, not throughput. Why Chromium needs so much more CPU and time
per request here than on QEMU/KVM is not visible from outside the guest; finding it needs an
in-guest profile (perf, sched timing), which needs a guest image rebuild (Docker, absent here).

## 5. Phase 02: `VIRTIO_F_EVENT_IDX` on the x86 virtio-net (2026-12-03)

Implemented (Cell only): the device offers bit 29 on x86; the transport hands the accepted
features to the device at FEATURES_OK; RX and TX interrupts are raised only when the used index
passes the guest's `used_event`; after a TX notify the device writes `avail_event` and re-reads
the ring so a frame added meanwhile is not left waiting. Host tests for the ring offsets and
`vring_need_event` arithmetic (wraparound) pass (75/75 in `service-hypervisor`). The guest
accepted it (`features=0x120000020`).

Bench, head (directed yield + event index) vs `directed-yield.iso`, 3 rounds, 0 failures:

| metric | event index | without |
|---|---|---|
| rtt p50 (ms) | 60.2 | 59.0 |
| fetchN (ms) | 4059 | 3832 |
| download (MiB/s) | 9.3 | 9.1 |
| Cell exits: net / 8259 / preempted | 3671 / 23308 / 14422 | 3837 / 23280 / 14265 |

No change. Reading: the RX batches reach the guest at idle/preemption boundaries while it is busy
in user mode (§4), so it is not polling its ring and asks for every batch's interrupt; Linux's TX
path asks for completions too. The interrupt count stays at about one per batch.

Decision: the change is not applied (no measured benefit); the diff is kept in
`phase02-event-idx.patch` (it still carries a `TEMP` feature log line). Checksum offload was not
started: with the guest CPU-bound in Chromium user code (§4), guest TCP checksums are a small
share, and moving them to the Cell costs host CPU per byte.

## 6. In-guest perf profile, CellOS vs QEMU/KVM (2026-12-04)

Temporary build (reverted): Alpine `perf=6.11.3-r0` in the guest image (Python stdlib
removed to fit), a probe started next to cage sampling all CPUs (`cpu-clock`, 499 Hz, `-g`)
until the bench's network burst ends, and a report on the last busy stretch of `rx_packets`.
Same guest image on both sides; CellOS ISO `directed-yield.iso`. Raw output:
`perf-profile-head.txt`, `perf-profile-reference.txt`, `perf-profile-bench.json`.

Network-test stretch (CellOS ~10.2 s, KVM ~4.0 s), share of guest CPU samples:

| | CellOS | QEMU/KVM |
|---|---|---|
| idle (`pv_native_safe_halt`) | 4.0 % | 62.4 % |
| `vm_notify` (virtio-mmio queue notify, i.e. the exit) | 16.6 % | below 0.4 % |
| of which virtio-gpu `primary_plane_update` / `cursor_ping` | 8.3 % / 4.6 % | - |
| chromium main thread, user code | 29.8 % | 25.2 % |
| `Chrome_ChildIOThread` (user + kernel) | 19.2 % | 2.0 % |

Reading:
- The guest clock charges a vCPU's time away during an exit to the instruction that exited, so
  `vm_notify` is the guest-visible stall per queue notify. On KVM notifies are ioeventfd (the
  vCPU continues at once); here the vCPU waits until the hypervisor Cell has run the device
  model and the vCPU is resumed. In the network stretch that is a sixth of all guest time, 3/4
  of it from virtio-gpu frame commits (wlroots commits the cursor plane every frame, so each
  frame costs two notifies), not from the network devices.
- Whole run: `cell_gpu` 3568 exits, 948 ms of Cell time (266 us each); `cell_blk` 13188 exits,
  3653 ms (squashfs reads at boot and Chromium start; `kworker/0:0H-kblockd` 13 % of all samples).
- The bench is in launcher (client presenter) mode: cursor commands do no drawing there
  (`handle_client_cursor`), so a `cursor_ping` is a pure exit round trip.
- KVM's guest is idle 62 % of the stretch; CellOS's never is. Chromium main-thread user code is
  ~3.0 s of the CellOS stretch vs ~1.0 s on KVM (share x length), and the network IO thread
  ~2.0 s vs ~0.08 s: the same work runs about 3x slower on CellOS's vCPU (EPT/TLB, exits) and
  the IO thread, which handles every socket event, spends half of it in the kernel.
- Found on the way: a 271212544-byte `chrome-guest.sqfs` on the bench disk failed at the end
  (`[vfs] read error path=chrome-guest.sqfs offset=271208448 got=0 want=4096`, then a guest
  SQUASHFS error); the offset is past 2^28 bytes. Not investigated (CellOS FAT32 read path).

## 7. virtio-gpu copy path, Cell only (2026-12-04)

`copy_rect` copied a damaged rectangle row by row, and each row walked the resource's backing
list from its head (`copy_from_backing`). Now a full-width rectangle is one span, and narrower
rows resume the walk where the previous row ended (`BackingCursor`). 3 rounds vs
`directed-yield.iso` (one head round failed with the known intermittent `Empty()`):

| | gpu copy | baseline |
|---|---|---|
| `cell_gpu` exits | 4194 | 3994 |
| `cell_gpu_ms` | 530 | 1040 |
| rtt p50 / fetchN / download | 59 ms / 3.86 s / 8.3 MiB/s | 56 ms / 4.02 s / 8.9 MiB/s |

Cell time per GPU exit halves (260 -> 126 us); end to end unchanged. ISO:
`~/.cache/cellos-chrome-bench/gpu-copy.iso`.

## 8. Where an exit's time goes: the bench is nested three deep (2026-12-04)

WSL2 (Hyper-V) runs Linux/KVM, KVM runs CellOS, CellOS runs the guest; `kvm_intel
enable_shadow_vmcs=N`, so every VMX instruction, MSR write and XSETBV CellOS executes traps
out. Temporary counters (reverted) over one bench run (69 642 runs of the vCPU, 110 735 exits):

| op | count | per run | per exit |
|---|---|---|---|
| vmread | 778 703 | 11.2 | 7.0 |
| vmwrite | 265 393 | 3.8 | 2.4 |
| vmptrld / vmclear | 69 643 / 69 644 | 1 / 1 | |
| MSR write (guest/host SYSCALL MSRs, KERNEL_GS_BASE) | 433 060 | 6.2 | |
| xsetbv | 139 290 | 2 | |

Kernel time between entries: 7 525 ms (`run_ms - guest_ms`), about 4.3 us per trapped op and
about 108 us per run. On bare metal these ops cost tens to hundreds of cycles [INFERENCE: not
measured here], so the 30x fetchN gap to QEMU/KVM is mostly this nesting.

What the counts say:
- Per exit, the reads are mostly the EPT path (exit qualification, GPA, IDT vectoring, RIP,
  CR0/CR3/CR4/EFER for the instruction fetch, interruptibility): ~9 per MMIO exit, 35.7k such
  exits. CR0.PE/PG and most CR4 bits are guest-owned (unrestricted guest), so CR0/CR4/EFER cannot
  be cached without a rule that the CPU updates the IA-32e entry control on exit (not verified).
- The per-run fixed cost (VMCS load/clear, SYSCALL MSR swap, XCR0 swap: ~10 traps) is paid on
  every return to the Cell. 27.7k of the 69.6k runs are 8259 port accesses (`cell_pic`), whose
  Cell work is ~1 us each: an in-kernel 8259 (phase 03) removes 40 % of the runs.
- Safe local savings found (interruptibility read once per exit, skipping the VM-entry
  interruption-info read when no fault was queued): well under 100k reads per run, <1 %.

## 9. Phase 03: the 8259 pair in the kernel (2026-12-04)

`hal/arch/x86/src/x86_64/vpic.rs` (one atomic word per pair, the Cell's former model plus a
latch for masked lines); VMX serves ports 0x20/0x21/0xA0/0xA1/0x4D0/0x4D1 inside the run, SVM
between entries; the Cell raises ISA lines (`InjectIrq` 0..=15) and keeps the returned mask for
its PIT budget. 3 rounds vs `gpu-copy.iso` (head round 2 failed with the intermittent `Empty()`;
6 more head rounds afterwards on `vpic.iso`: 0 failures):

| | 8259 in kernel | baseline |
|---|---|---|
| `cell_pic` exits | 0 | 23 472 |
| vCPU runs (returns to the Cell) | 47 307 | 70 541 |
| vCPU `run_ms` / `guest_ms` | 43 413 / 36 939 | 45 483 / 37 874 |
| ui_s / report_s | 17.4 / 25.8 | 18.4 / 26.4 |
| rtt p50 / fetchN / download | 61 ms / 3.63 s / 10.0 MiB/s | 57 ms / 3.99 s / 8.7 MiB/s |

A third fewer returns to the Cell; 2 s less vCPU time per run. UI start 1 s faster, fetchN 9 %
faster, download 15 % faster; rtt within its spread. ISO: `~/.cache/cellos-chrome-bench/vpic.iso`.
Lanes: lint, x86_64-lint, qemu-x86-hypervisor-boot, qemu-x86-tier3-virtio-e2e and
qemu-x86-tier3-hostile (all SVM under TCG) pass.

On `f6d62daf9d` (2026-12-04, nested VMX): `scripts/qemu-tier3-chrome-x86.sh` PASS (38 checks);
soak `BENCH_SOAK=600 BENCH_ROUNDS=1 BENCH_REFERENCE=0`: 627 s, 20 reload rounds, slowest report
28.9 s, ui_s 18.4, no trouble in the serial log, `cell_pic` absent (0 exits) over 589 519 vCPU runs.
