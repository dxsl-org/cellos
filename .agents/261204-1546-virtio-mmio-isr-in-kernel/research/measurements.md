# Measurements — virtio-mmio ISR/ACK in the kernel

Machine and nesting as `.agents/261203-1900-chrome-guest-net-latency/research/measurements.md`
(i7-14700, WSL2 -> KVM -> CellOS -> guest). HEAD `f6d62daf9d` plus temporary per-register
counters in `exit_counts.rs` (reverted). Raw: `phase01-bench.json`, `phase01-soak.json`.

## 1. Phase 01: virtio exits to the Cell by register (2026-12-04)

`BENCH_ROUNDS=1 BENCH_REFERENCE=0`, then `BENCH_SOAK=600` (a first soak failed with the known
intermittent `Empty()`; the rerun passed: 20 rounds).

Soak (548 023 vCPU runs):

| slot (line) | ISR read | ACK write | notify | other |
|---|---|---|---|---|
| 0 blk (5) | 3 172 | 3 172 | 3 172 | 39 |
| 1 net (6) | 19 695 | 19 695 | 16 014 | 53 |
| 2 console (3) | 21 732 | 21 732 | 257 | 45 |
| 3 gpu (3) | 21 732 | 21 732 | 20 751 | 50 |
| 4 input (3) | 21 726 | 21 726 | 976 | 181 |
| 5 9p (3) | 21 726 | 21 726 | 3 | 46 |
| 6 snd (3) | 21 726 | 21 726 | 2 | 70 |
| total | 131 509 | 131 509 | 41 175 | 484 |

ISR + ACK = 263 018 = **48.0 %** of all returns to the Cell (bench run: 22 706 of 47 181,
48.1 %). Threshold for phase 02 (20 %) met.

Reading:
- Every ISR read is followed by an ACK write, also when the status is 0: the guest's handler
  writes back what it read unconditionally. The kernel must accept an ACK of 0 as a no-op.
- Line 3 carries five devices: each of its ~21.7 k interrupts (mostly virtio-gpu completions,
  20.7 k gpu notifies) costs 10 exits, 217 k in all, 40 % of every return to the Cell. Four of
  those five handlers find nothing pending.
- Notify (41 k, 7.5 %) stays a Cell exit after phase 02; gpu and net are 90 % of it.
- Expected after phase 02: about 548 k -> 285 k vCPU runs in a soak of the same length
  [ASSUMPTION: the guest's interrupt rate does not change when its handlers get faster].

## 2. Phase 02: ISR/ACK served in the kernel (2026-12-04)

Bench, 3 rounds, head (working tree on `f6d62daf9d`) vs `~/.cache/cellos-chrome-bench/vpic.iso`
(raw: `phase02-bench.json`), medians:

| | ISR/ACK in kernel | baseline |
|---|---|---|
| vCPU runs (returns to the Cell) | 24 929 | 47 116 |
| vCPU `run_ms` / `guest_ms` | 42 376 / 36 877 | 43 615 / 37 135 |
| Cell exits blk / net / gpu / input / other-mmio | 3 128 / 1 067 / 1 453 / 234 / 423 | 9 312 / 3 865 / 4 180 / 3 014 / 8 775 |
| ui_s / report_s | 16.4 / 25.9 | 17.4 / 26.1 |
| rtt p50 / fetchN / download | 59.6 ms / 3.78 s / 9.3 MiB/s | 60.0 ms / 3.98 s / 10.0 MiB/s |

Returns to the Cell fall by 22.2 k, the 22.7 k ISR + ACK of §1 within 3 %. The remaining virtio
exits per slot are its notifies plus configuration (blk 3 128 = 3 091 notifies + 37). UI start
1 s sooner, fetchN 5 % faster; rtt and download within their spread.

Lanes: Chrome lane 38/38; qemu-x86-hypervisor-boot, qemu-x86-tier3-virtio-e2e,
qemu-x86-tier3-hostile (SVM under TCG) pass; x86_64/aarch64/riscv64 kernel clippy, host tests
(`hal-x86` 72 incl. 6 `virtio_isr`, `service-hypervisor` 73), `cellos-sign --check --strict`,
`gen-syscall-headers.py --check` pass.

### Soak: a pre-existing guest crash, not this change

600-900 s soaks failed often on both images. A/B, 900 s, interleaved (`phase02-soak-ab.json`):
head 1 of 3 passed, baseline (`vpic.iso`, before this change) 0 of 3. Earlier 600 s soaks:
head 0 of 4, baseline (HEAD plus counters, phase 01, and phase 03's run) 2 of 3.

A temporary guest probe (stage1 printing `/proc/interrupts` and `dmesg` every 10 s; reverted)
shows what fails: `chromium[...]: segfault ... in chromium[81346c5/81346cb]` at ~240 s uptime,
error 4 or 6, in a 16-byte vector copy (`movups`) running onto a page-aligned unmapped address,
then the guest idles with no display interrupts; or cage exits with status 139 (baseline, twice),
or Chromium's GPU process exits with signal 11. The guest kernel stays up and logs no other
error. Not investigated further here: a separate defect in the Chrome guest's graphics path
(Chromium software output into the Wayland buffers, or the virtio-gpu model under it).
