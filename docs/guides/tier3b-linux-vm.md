# Tier 3 `linux-guest` Profile — Full Kernel Guest

> Legacy name: Tier 3b. Run Linux workloads in a hypervisor-isolated VM.
> **Current direction:** [Intel x86-64 C2C Anywhere](../decisions/0022-intel-x86-64-c2c-only-direction.md).
> Intel VMX boots the Alpine console guest under nested KVM
> (`HV_ACCEL=kvm scripts/qemu-hypervisor-smoke-x86.sh`); it is not yet qualified on
> physical Intel hardware. SVM/QEMU and ARM evidence below remains reference
> material, not permission to resume those platform programs. Tier 3 C2C guest
> adapters are a required target; the Tier 3 Chrome desktop app is unparked
> (ADR-0017 §5d), other browser/GUI expansion stays parked.
>
> **Chrome guest:** the taskbar's Chrome runs Chromium under cage in an Alpine guest
> (one vCPU; the image file `/chrome-guest-vcpus` holding a number asks Intel/VMX guests for
> that many, capped at four and at half the machine's CPUs, each a thread of the hypervisor Cell;
> 3072 MiB guest RAM, falling back to 2048 or 1536 MiB when the kernel cannot carve 3072
> in one run). The desktop image carries the guest kernel (`/vmlinux`)
> and initramfs (`/chrome-initrd.gz`); the read-only root `chrome-guest.sqfs`
> (`scripts/build-chrome-guest-image.sh`) lives on `/mnt/sd`, which is a fixed 256 MiB
> partition. Chromium runs as an unprivileged guest user with its own sandbox on (user
> namespaces and seccomp); the VM boundary contains what gets past it, and the guest holds
> no credentials (user data lives in tmpfs and is gone at exit). The guest takes its own
> DHCP lease and loads real HTTPS pages (guest clock from the host RTC). Fonts: DejaVu, and
> WenQuanYi Zen Hei for CJK. Rendering is software only (`--disable-gpu`, cage on pixman):
> CellOS has no GPU graphics stack to give the guest ([ADR-0037](../decisions/0037-chrome-guest-gpu-path.md)).
>
> The window shows Chromium and nothing else of the guest. Until Chromium's first frame it
> shows the launcher's status line, not the guest's blank screen. Chromium draws no
> minimize, maximize and close buttons of its own (its "system title bar" preference); the
> window's controls are the CellOS window's. The pointer is the host's, wearing the guest's
> cursor image while it is over the window: the hypervisor reads cage's virtio-gpu cursor
> plane and the launcher hands each image to the compositor, so it becomes an I-beam over
> text and a hand over links.
> cage runs without VT switching, so Ctrl+Alt+Fn reaches no Linux console. When Chromium
> ends (its last window is closed from inside, or it crashes) the guest powers off through
> ACPI S5 and the window closes; a guest that stops before Chromium ever showed leaves
> "The Linux guest has stopped." in the window. Chromium's downloads go to
> `/home/chrome/Downloads`, a folder the hypervisor shares over virtio-9p: the `Chrome`
> folder of the first data disk (`/mnt/disk/<device>/Chrome`; `gui/run-desktop.sh` attaches
> `build/chrome-files.img`, made once by `scripts/make-chrome-files-disk.sh` and kept), so
> files outlast the window. Without a data disk the folder is `/tmp/Chrome` and downloads
> fail (`/tmp` cannot rename). Downloads over plain HTTP wait for Chromium's "Keep". The
> rest of the guest's file system, profile included, is temporary.
>
> Text copies between Chromium and CellOS apps through the desktop clipboard, which the
> compositor holds (UTF-8, up to 64 KiB). Only the window with keyboard focus may set or
> read it, so the guest sees the host's clipboard only when the Chrome window gains focus,
> and the guest's copies count only while it has focus. In the guest a small agent
> (`clipboard-agent`, `wl-clipboard` over wlr-data-control, which cage gets from the
> preloaded `data-control.c`) carries the text over a virtio console (`/dev/hvc0`) as
> base64 lines. In the Terminal, drag to select, Ctrl+Shift+C copies and Ctrl+Shift+V pastes.
>
> Chromium's sound plays through the machine's sound card when CellOS has a driver for it:
> today QEMU's `virtio-sound-pci` (`/bin/virtio-snd`, service `AUDIO`; one stream, 48 kHz
> 16-bit stereo). The guest sees a virtio sound card from the hypervisor and plays through
> ALSA (no sound server); the hypervisor forwards the samples to `AUDIO`. Without a driver,
> or on a physical machine (no HDA or USB-audio driver yet), the guest still plays at the
> right pace, into silence. `gui/run-desktop.sh` adds `virtio-sound-pci` with QEMU's default
> audio backend; QEMU builds without a host backend (as on WSL here) produce no audible
> sound.
>
> Chromium's UI appears 21-23 s after the taskbar click on a quiet host (nested KVM). The
> guest kernel logs at `loglevel=4`: every console byte is a VM exit to the hypervisor Cell,
> and the full boot log cost about 9 s of that start. Key repeat comes
> from the host input service only: the launcher sends each host repeat as a release and
> press, and cage runs with `no-key-repeat.c` preloaded, which tells Chromium not to
> repeat keys itself. The machine needs about 3 GiB.
>
> To run it: `bash scripts/make-chrome-guest-disk.sh build/chrome-guest-disk.img`, then
> `bash gui/run-desktop.sh --rebuild` (assembles the desktop image from source and boots it; later
> runs need no `--rebuild`). `gui/run-desktop.sh` attaches that disk (as the lowest-addressed disk,
> which VFS mounts as `/mnt/sd`) and gives the machine 3 GiB. By hand:
> `-m 3G -drive file=build/chrome-guest-disk.img,if=none,id=sd,format=raw
> -device nvme,drive=sd,serial=CELLOSSD` placed before the boot disk, plus a NIC.
> `scripts/qemu-tier3-chrome-x86.sh` is the KVM lane (not in CI: no nested VMX). Only init, the
> shell's `hv` and the Chrome launcher may start `/bin/hypervisor`.

---

## Overview

Tier 3 lets you run a full Linux kernel (e.g., Alpine, Busybox) inside a lightweight hypervisor. From the app's perspective, it's a normal Linux environment:

- Standard libc — **musl today** (Alpine guest, shipped). glibc (Debian) guest is **planned** (see roadmap: broadens binary compatibility for glibc-only software).
- Full POSIX (fork, mmap, signals, pthreads)
- Package manager — `apk` on the Alpine guest; `apt` applies to the **planned** Debian glibc guest, not the current Alpine one.
- Any unmodified Linux binary built for the guest's libc (musl-built today).

**Trade-off** *(estimates — not yet benchmarked; see Performance Characteristics)*: ~10–15% performance overhead vs Tier 1; ~2–10 second boot time.

---

## Platform Support

| Platform | Status | Hypervisor | Notes |
|----------|--------|-----------|-------|
| **ARM64** | ✅ Working (G2) | EL2 (non-VHE) | Cortex-A72+; boots Alpine (musl) to a shell; virtio-blk/net/console. The QEMU-TCG machinery lane asserts the guest's `~ #` shell prompt |
| **x86_64** | ✅ Working in QEMU (G2) | SVM (AMD, TCG-testable); VMX (Intel, nested KVM) | Boots Alpine to a shell under QEMU-TCG 10.2.0 (`scripts/qemu-hypervisor-smoke-x86.sh boot`) and, on an Intel host, under `-accel kvm -cpu host` in about 6 s (`HV_ACCEL=kvm`, same lane); the primary application gate `scripts/qemu-x86-python-gate.sh` installs CPython in a 256 MiB Alpine guest and processes JSON into CSV in separate Linux processes. Nginx remains a secondary regression in the same CI job. VMX has no physical-hardware evidence yet |
| **RISC-V** | ❌ Not implemented | H-ext (too new) | Deferred beyond G1 |

Tier 3 is an Intel C2C prerequisite, not gated behind a G2/G4 product release.
ARM/SVM guest paths do not qualify Intel. VMX now boots the console guest under
nested KVM; physical Intel hardware and its entry/authority gates are still
required before claiming Intel guest participation.

### Raspberry Pi 3 (Cortex-A53, QEMU-first)

`board-rpi3` now retains EL2 as a narrow monitor and runs the Cellos host
at EL1, Cells at EL0 and one 128 MiB ARM64 Linux guest at EL1 with Stage-2
isolation. BCM2836 has no GICH/GICV: the hypervisor cell models GICD/GICC in
software, delivers guest IRQs via `HCR_EL2.VI`, and the physical host timer
preempts a non-yielding guest. The boot-time capability gate runs a real
HVC/Stage-2 MMIO/virtual-IRQ/preemption smoke before admitting any VM.

```bash
# One front end for images: it resolves the board, checks the option combination
# and prints the gate. `--list` shows the boards and their options.
bash scripts/build-image.sh --list

# Default: prompt-first. Cellos boots to its shell and the guest is started on
# demand with `hv`; no VM exists until then.
bash scripts/build-image.sh --board raspberry-pi/3-model-b --skip-fetch --volatile-disk
RPI3_GATE=host BOOT_WINDOW=180 bash scripts/qemu-rpi3-tier3.sh \
  target/rpi3-hv-embedded/kernel8.img

# Server flavour: preload the VM at boot so the first Tier-3 app starts fast.
# The machinery/boot gates below need this build.
bash scripts/build-image.sh --board raspberry-pi/3-model-b --skip-fetch --volatile-disk --autostart
RPI3_GATE=machinery BOOT_WINDOW=90 bash scripts/qemu-rpi3-tier3.sh \
  target/rpi3-hv-embedded/kernel8.img

# Strict gate: only PASS when the Alpine guest reaches its own shell.
RPI3_GATE=boot BOOT_WINDOW=2400 bash scripts/qemu-rpi3-tier3.sh \
  target/rpi3-hv-embedded/kernel8.img

# Tier 3 off (a machine that must be safer than it is capable): the guest cell
# and the guest files are not packaged, so no VM can be started at all.
bash scripts/build-image.sh --board raspberry-pi/3-model-b --skip-fetch --volatile-disk --no-tier3
```

Use the **raw** `kernel8.img`, not the linked ELF: QEMU `raspi3b` loads
these at different exception levels. The mini UART is serial1, so the runner
uses `-serial null -serial stdio`. The volatile profile has no persistent SD
disk; guest writes disappear on restart. The default builder packages an
ext4 `guest_disk.img` on the first FAT partition of `disk_rpi3_hv.img`, adds
the pinned Alpine ext4 modules to the guest initramfs, and mounts `/dev/vda`
at `/mnt/disk` before launching the guest shell. Its strict SD-backed boot
gate requires that mount marker as well as the shell prompt. See
[the Pi board instructions](../baremetal/load-cellos.md#8-tier-3-direct-firmware-boot).

**Observed here:** QEMU `raspi3b` passed the monitor/machinery gate, and
Alpine Linux 6.12.13 reached its own `~ #` prompt. The volatile-profile
guest executed `echo PI_TIER3_EXEC_OK` through the emulated PL011 UART.
The SD-backed guest mounted `/dev/vda` as ext4 at `/mnt/disk`, wrote
`PI_DATA_123456` to `/mnt/disk/pi-proof`, synced, and read the same data
after a full QEMU restart with the same SD image. Host inspection of the
backing ext4 image also returned the marker. The earlier block-probe
stall came from using DTB SPI 17 as GIC INTID 17 rather than 49; the
direct `/bin/sh` initramfs had also skipped loading virtio/ext4 drivers.
QEMU TCG emitted a guest soft-lockup warning during early boot; the
shell and persistence checks subsequently succeeded. On the physical
board the coherent-EL2 build ran on 2026-10-01: the two EL2 `first-run`
lines agree field for field with what EL1 holds
(`entry=0x40000000 insn=0xd2800540 s2=[0x406e003,0x406f003,0x406b7ff]`,
`exit=[0x5a000000,0x40000008,irq=0]` on both sides), the smoke reports
`HVC/MMIO/VI/PREEMPT smoke PASS; HypervisorCap open`, `[hv] vCPU ready —
entering run loop` follows and Linux 6.12.13 starts on the physical
Cortex-A53 with the PL011 early console. The captured board trace ended
there, so that run recorded no hardware `~ #`, and it ended
with no keyboard: the trace shows the low-speed devices on hub ports
3/5 exhausting their complete-splits inside the start-split's own
microframe. The paced-split build (the one now served as `cellos.uimg`)
fixed that on the board: the halves are one microframe apart, the
low-speed device on hub port 3 enumerates as a HID boot keyboard
(`10c4:0005`, class 3 / subclass 1 / protocol 2) and the driver reports
`driving 1 HID interface(s)`, while the device on port 5 answers every
complete-split with NAK. What is still unproven is a **keystroke
reaching the guest** — no key was pressed on the board. See
[the Pi board instructions](../baremetal/load-cellos.md#8-tier-3-direct-firmware-boot)
for the exact lines a passing board trace must show.

**Board observation (2026-10-06, volatile profile over TFTP):** the physical
board reached the guest's own `~ #` prompt. The UART trace shows
`[hv] volatile disk selected by build policy — no persistent guest disk`,
`[hv] vCPU ready — entering run loop`, Linux 6.12.13 starting, and then the
guest's `ifconfig eth0 192.168.42.50 netmask 255.255.255.0 up` and
`ping -c 3 192.168.42.1` output at `~ #`, typed through the UART because the
USB keyboard still delivers no keystrokes to the guest. Guest networking is
**not** working: the first virtio-net receive poll reports
`[hv-net-rx] first L2Recv tid=5 result=send deadline`, the net cell reports
`[net-bridge] TX not accepted: no reply from tid 4 within the timeout`, and the
guest's ping loses every packet. Both messages name host cells, not guest
resources — this board runs Cellos single-hart (`BCM2836 has no SGI path in
this kernel`), the hypervisor models GICD/GICC in software, and the Ethernet
controller and the keyboard share one USB 2.0 hub behind the single-loop
`dwc2-usb` cell.

**Practical ceiling on this board:** memory is not the limit (~928 MiB usable
against a 128 MiB default guest); CPU time is. Every cell and the guest vCPU
share one 1.2 GHz Cortex-A53, so treat the Pi as the EL2 correctness and
evidence lane for the narrow musl Alpine guest. Wide guests, fast-clone/CoW and
snapshot performance work belong on a multi-core lane.

---

## Architecture

```
┌─────────────────────────────────┐
│ Cellos Kernel (S-mode / VMX host)
│                                 │
│  ┌──────────────────────────┐   │
│  │ Hypervisor (custom, ~2.9K LOC today; ~9K planned)
│  │                          │   │  Trap device MMIO
│  │  ┌────────────────────┐  │   │  Emulate PL011, clint, etc.
│  │  │ Linux Guest (HS-mode / VM) │
│  │  │  /bin/app          │  │   │
│  │  │  fork() / mmap()   │  │   │
│  │  └────────────────────┘  │   │
│  └──────────────────────────┘   │
│                                 │
│  VirtIO devices:                │
│    disk  → Cellos VFS           │
│    net   → Cellos Net           │
│    console → kernel log         │
└─────────────────────────────────┘
```

---

## Running a Linux VM

### Create a VM

```bash
# Start shell and ask for a Linux VM
vm_id = sys_create_vm(4, 0x4000000)
    # args: mode (4=ARM64 HS-mode), mem (64 MiB)
    # → vm_id (u64)

# Load Linux kernel ELF
sys_vm_load_elf(vm_id, kernel_elf_data)

# Boot it
sys_vm_run(vm_id)
    # Blocks until VM exits or you call sys_vm_exit()
```

### From Shell

The shell has built-in hypervisor commands (planned):

```bash
vm create --arch arm64 --mem 64M --kernel /vmlinuz
vm run <vm_id>
vm exit <vm_id>
```

---

## Guest Filesystem Access

The Alpine guest boots from initramfs. Its separate virtio-blk device is
backed by either a volatile in-memory image or, with the SD-backed Pi profile,
the ext4 file `/mnt/sd/guest_disk.img` opened by the hypervisor Cell through
VFS. The persistent Pi guest's initramfs loads the pinned virtio/ext4 modules
and mounts that device at `/mnt/disk` before launching `/bin/sh`. The volatile
image is discarded at VM restart. QEMU read-back after reboot proves the
SD-backed path there; physical-board durability is not yet established.

---

## Guest Network Access

The hypervisor exposes a VirtIO net device; the guest sees a standard Linux NIC and
takes its own DHCP lease from the upstream network:

```bash
# Inside guest
udhcpc -i eth0          # e.g. 10.0.2.16 under QEMU user networking
wget -O- http://example.com/
```

The CellOS net service bridges the guest beside its own stack on the same NIC. Each
hypervisor opens one bridge port (`NetRequest::L2Recv`, `L2` right, hypervisor only)
at the guest's MAC, `52:54:00:AA:BB:CC` plus the session index (the first free one,
so a new session reuses an ended session's address and lease). Frames for that MAC
go to that guest only, broadcast and multicast to the host stack and every guest,
everything else to the host stack. A guest cannot use the host's or another guest's
MAC (`NetError::AddrInUse`, frame not sent), and its port closes when its
hypervisor exits. The guest is a peer on the LAN, not behind NAT: it has no access
to the host stack's sockets.

Frames cross in batches (ABI record §30): each TX notify's frames go to the net
service in as few raw `l2_batch::OP_SEND` requests as they fit, and on x86 the
hypervisor takes inbound frames with `OP_RECV` into a 64 KiB Grant, as many as the
guest has receive buffers posted, at every idle or preemption boundary. The port
holds 256 inbound frames; the `[net-bridge] guest port released` line reports how
many a full port dropped and how many guest frames a full transmit queue refused.

> **Boot-time caveat (measured):** the guest kernel seeds its CRNG only after boot and `/dev/random`
> blocks until it does. A TLS client started immediately after the network comes up can sit inside its
> first handshake long enough — in host time — for the peer to close the connection: the capture shows
> the TCP handshake completing, then no ClientHello for ~60 s, then the peer's FIN, which the guest
> reports as `SSL routines::unexpected eof while reading`. The retry succeeds because the pool is then
> ready. Read from `/dev/random` once before the first TLS connection;
> `scripts/qemu-x86-nginx-gate.sh` does exactly that (marker `NGINX_IN_VM_CRNG_READY`).

---

## VirtIO Devices (What's Emulated)

| Device | Status | Notes |
|--------|--------|-------|
| Block (disk) | ✅ | In-memory buffer (volatile profile) or a persistent image the VFS serves at `/mnt/sd/guest_disk.img`; the `x86 VirtIO e2e + persistence` lane proves two-boot durability |
| Network | ✅ | Full NIC; routed via Cellos net cell |
| Console | ✅ | Serial output to kernel log |
| Entropy (RNG) | 🚧 Planned | No virtio-rng device model exists yet (`cells/services/hypervisor/src/`); planned in the glibc-guest track since glibc TLS blocks on entropy |
| Clock (virtual timer) | ✅ | armv8 CNTV register (not MMIO); `CNTVOFF_EL2=0` keeps guest counter matching host, so `clock_gettime()` is accurate; no wall-clock RTC device yet |

---

## Example: Boot Alpine Linux

```bash
# One-time: fetch the pinned Alpine artifacts, build the cells, assemble the
# guest filesystem the hypervisor cell boots (/vmlinuz + /initrd.gz inside it)
bash scripts/make-hypervisor-fs.sh

# Build the ARM64 hypervisor kernel with that filesystem embedded
RUSTFLAGS="-C relocation-model=pic -C target-feature=+bti,+paca,+pacg" \
  EMBEDDED_OVERRIDE=kernel/src/embedded-hv \
  cargo build --release -p cellos-kernel --features qemu-virt-1g \
  --target aarch64-unknown-none-softfloat -Z build-std=core,alloc

# Boot it. The guest is wired to the console, so interactively
# (Windows: .\run-hypervisor-arm.ps1) Alpine's own shell is what you type into.
# The smoke script checks the same boot and stops QEMU at the guest's "~ #":
HV_SMOKE_MODE=machinery bash scripts/qemu-hypervisor-smoke.sh   # QEMU-TCG
HV_SMOKE_MODE=boot bash scripts/qemu-hypervisor-smoke.sh        # KVM on real ARM64
```

The x86 walkthrough is the same shape with `scripts/make-hypervisor-fs-x86.sh` /
`scripts/qemu-hypervisor-smoke-x86.sh` and `--target x86_64-unknown-none`.

Inside the VM, you have a full Linux shell:

```bash
# Install packages
apk update
apk add curl vim

# Run C++ code
apk add g++ make
g++ -o myapp main.cpp
./myapp

# Fork works!
for i in {1..10}; do (sleep 1 & echo "background job $i") done

# exit to return to Cellos shell
exit
```

---

## Performance Characteristics

> ⚠️ **The numbers below are design estimates, not measured.** A real benchmark pass (throughput, trap latency, boot time on QEMU/TCG with its caveats) is planned; treat these as targets until then.

| Operation | Tier 1 Rust | Tier 1 + SDK | Tier 3 `linux-guest` *(est.)* |
|-----------|-------------|--------------|--------------|
| Syscall latency | ~1 μs | ~2 μs (IPC) | ~10–20 μs (trap) |
| App startup | <1 ms | <1 ms | 2–5 s (kernel boot) |
| I/O throughput | Native | ~90% native | ~80% native (VirtIO) |
| Memory overhead | ~10 KiB | ~50 KiB | ~128 MiB guest RAM (Alpine); more for glibc guest |

**Use Tier 3 `linux-guest` when**: boot time and startup latency don't matter, but compatibility and ease-of-deployment do.

### Measuring the Chrome guest

`bash scripts/qemu-tier3-chrome-bench-x86.sh` (Intel VMX through nested KVM, not a CI lane)
opens Chrome from the taskbar, loads `tests/guests/chrome-bench/bench.html` from the build
host and records what the page measures, the time from the click to Chromium's UI, and the
hypervisor's statistics. It is a measurement, not a gate: it fails only when a run reports
nothing.

| Row | What it is |
|---|---|
| `ui_s` | click on the taskbar's Chrome (or QEMU start, for `reference`) to Chromium's UI |
| `report_s` | Enter in the omnibox to the page's report: page load plus the tests below |
| `raf_*` | `requestAnimationFrame` for 5 s: frames, p50/p95/max interval (ms) |
| `timer_*` | 200 chained `setTimeout(4)`: p50/p95/max lateness (ms) |
| `js1_ms`, `jsN_ms` | one fixed integer loop; the same loop in four Web Workers at once |
| `scroll_*`, `paint_*` | frames and intervals while a long page scrolls, and while a full-window canvas is redrawn, for 5 s each |
| `rtt_p50`, `rtt_p95` | 50 sequential 64-byte GETs to the bench server (keep-alive): round trip (ms); includes the server's ~40 ms delayed ACK, the same for every target |
| `fetchN_ms` | 100 parallel 8 KiB GETs, total (ms) |
| `down_ms`, `down_mibs` | one 8 MiB GET (`/blob`): time and MiB/s |
| `host_ms` | a fixed loop on the build host, timed before the run |

The targets run in turns, one of each per round (`BENCH_ROUNDS`, default 3), and the table
prints the median of each:

- `head`: the desktop image of the working tree;
- `baseline`: `BENCH_BASELINE_ISO`, a desktop ISO kept from an earlier build, when set;
- `reference`: the same guest image straight under QEMU/KVM (microvm, virtio-mmio), one
  nesting level less and no CellOS. `BENCH_REFERENCE=0` skips it.

Only the columns of one table compare. The build host is rarely quiet, and a busy one moves
every number: `host_ms` doubles and `ui_s` triples. Keep the ISO of a build you want to
compare against and pass it as `baseline`; do not compare with a table from another hour.

Two lines in the serial log say where a session's time went. They are printed when the VM
ends, so close the Chrome window before reading them (`tier3_chrome_bench.py --launch-only`
closes it as soon as Chromium's UI is up, which gives the launch alone):

```text
[hv-x86] exits to the Cell: uart=2756 uart_ms=157 pic=20761 pic_ms=191 … blk=7823 blk_ms=27294 … hlt=3645 hlt_ms=2531 preempted=2631 preempted_ms=2618
[hv-x86] vm 1 vcpu 1 stats: runs=38441 run_ms=32187 guest_ms=27712 away_ms=33866 preempted_away_ms=3397 msr=1496 cpuid=1472 cr=2 hlt=4761 host-irq=2836 io=24721 ept=8829 other=0
```

- Kernel line (VMX only): `runs` is `RunVcpu` calls; `run_ms` the time inside them and
  `guest_ms` the part between VM entry and VM exit; `away_ms` the time between calls, which is
  the Cell's own work plus any wait for a CPU; `preempted_away_ms` the part of that after a
  host interrupt. Then VM exits by cause: `msr`, `cpuid` and `cr` are served in the kernel,
  the others end the call.
- Cell line: per device, how often the guest came back for it and how many milliseconds the
  Cell spent before running the guest again.

At boot the kernel also logs which optional VMX controls the CPU, or the hypervisor under
it, offers: `[hv-x86] VMX offers: preemption-timer=… tpr-shadow=… msr-bitmaps=… vpid=…
apic-access=… apic-registers=… virtual-interrupts=… vmcs-shadowing=…`.

---

## Limits & Constraints

❌ **No nested VMs** — guest cannot create sub-VMs.
❌ **No direct hardware access** — I/O goes through Cellos drivers.
❌ **No DMA to host memory** — disk/network buffers are copied.
⚠️ **Slow boot** — ~2–10 seconds for full Linux init *(estimate)*.
✅ **Full fork() / pthreads** — anything Unix-like works.
⚠️ **Package managers** — `apk` works on the Alpine guest; persistence across VM reboots needs writable-backing storage (**planned**, not yet shipped). `apt` requires the planned Debian glibc guest.

---

## Hypervisor Internals (Advanced)

The hypervisor is a custom minimal VMM (~2.9K lines of Rust shipped today, ~9K planned at full device coverage), not a fork of Crosvm or KVM. It:

1. **Boots the guest** — loads ELF, sets up Stage-2 page tables, enters guest mode
2. **Emulates MMIO** — traps device accesses (PL011 UART, GICv2, timer, etc.)
3. **Mediates VirtIO** — disk/net virtqueue buffers are copied through **kernel-bounds-checked** guest-memory wrappers (NOT direct DMA to host); every guest-physical address is validated against the guest RAM window
4. **Isolates faults** — guest page faults, invalid instructions trapped; host continues

For details, see [system-architecture.md](../system-architecture.md) § Tier 3 Hypervisor.

---

## Building a Custom Alpine Rootfs

```bash
# ARM64: fetch Alpine netboot artifacts + assemble kernel/src/embedded-hv/kernel_fs.img
bash scripts/make-hypervisor-fs.sh            # add --skip-fetch to reuse .alpine-cache/

# x86_64: same, into kernel/src/embedded-hv-x86 (HV_EMBEDDED_DIR moves the staging dir)
bash scripts/make-hypervisor-fs-x86.sh

# The image carries the guest kernel/initramfs plus the boot cells; the kernel
# build embeds it through EMBEDDED_OVERRIDE (see the example above).
```

---

## Evidence Lanes (what runs, and where)

Each lane builds its own guest image, boots it under the pinned QEMU-TCG 10.2.0
(`scripts/install-qemu-x86-ci.sh`), and asserts markers printed by the guest or by the
hypervisor cell. Passing is emulator evidence — it does not qualify physical hardware.

| Lane | Command | Asserts | CI job |
|------|---------|---------|--------|
| ARM64 machinery | `HV_SMOKE_MODE=machinery bash scripts/qemu-hypervisor-smoke.sh` | Alpine guest `~ #` prompt under QEMU-TCG (no panic, cell fault or `[hv]` error) | `qemu-hypervisor-machinery` |
| ARM64 boot-to-shell | `HV_SMOKE_MODE=boot bash scripts/qemu-hypervisor-smoke.sh` | Same `~ #` gate with `-enable-kvm -cpu host` (needs real hardware) | `qemu-hypervisor-boot-kvm` (gated on a self-hosted runner) |
| x86 boot-to-shell | `HV_SMOKE_MODE=boot bash scripts/qemu-hypervisor-smoke-x86.sh` | Alpine `/ #` prompt | `qemu-x86-hypervisor-boot` |
| x86 in-guest CPython (primary application) | `bash scripts/qemu-x86-python-gate.sh` | 256 MiB Alpine profile, `apk add python3` via HTTPS from Alpine v3.21, exact JSON→CSV aggregation and a separate Python consumer process | `qemu-x86-tier3-python` |
| x86 in-guest nginx (secondary regression) | `bash scripts/qemu-x86-nginx-gate.sh` | `apk add nginx`, forked master + worker and in-guest HTTP fetch | `qemu-x86-tier3-python` (second step) |
| x86 VirtIO e2e + persistence | `bash scripts/qemu-x86-virtio-e2e.sh` | block/network discovery, IRQ5/IRQ6 completion, and a two-boot persistent marker read back on the host | `qemu-x86-tier3-virtio-e2e` |
| x86 hostile corpus | `BUILD_HOSTILE_ISO=1 bash scripts/qemu-tier3-hostile-runner-x86.sh` | 27 bounded malformed-input scenarios plus a host-read post-reset recovery write | `qemu-x86-tier3-hostile` |
| x86 display + network (Intel VMX) | `bash scripts/qemu-tier3-display-x86.sh` | guest pattern on screen and in the Chrome window, virtio-input bound, guest DHCP lease beside the host stack, DNS, HTTP, Ocel fetch while the guest runs, Close ends the guest | none (local KVM only) |
| x86 Chrome (Intel VMX) | `bash scripts/qemu-tier3-chrome-x86.sh` | taskbar Chrome → guest lease → Chromium UI (prints `Chromium UI after N s`; 29–32 s on a quiet host on 2026-11-12, was ~132 s) → a URL typed into Chromium renders https://example.com/ → Maximize resizes Chromium → Close ends launcher and hypervisor | none (local KVM only) |
| x86 Chrome bench (Intel VMX) | `bash scripts/qemu-tier3-chrome-bench-x86.sh` | nothing: prints launch time, the bench page's frame pacing, timer lateness, JavaScript, scroll and paint figures, and the VM-exit statistics, for this tree beside a kept baseline ISO and plain QEMU/KVM (see "Measuring the Chrome guest") | none (local KVM only) |

CPython is the first useful application gate because its batch-processing result
can be checked without a display bridge. A browser is a separate, later gate:
the existing virtio-gpu/input device models do not by themselves prove usable
guest scanout, keyboard/mouse interaction, or enough RAM for Chromium/Firefox.
The Python gate runs on the volatile Alpine profile; its CSV is deliberately
not a persistence claim. Use the two-boot VirtIO lane for persistent block I/O.

The x86 persistence and hostile runners stage their embedded filesystem and ISO
root in their own work directories; a fresh evidence build does not replace
`kernel/src/embedded-hv-x86/init`. Ten fresh two-boot persistence runs passed
before `seg_max` was enabled. With `VIRTIO_BLK_F_SEG_MAX` advertising a maximum
of two data segments, the two-boot lane now checks the marker and a flushed
16 KiB payload and the adjacent unwritten region across reboot. Its fresh-build
run and 15 additional fresh-disk two-boot runs passed with `seg_max=2`, as did
all 27 hostile scenarios under QEMU-TCG 10.2.0. The persistent backend
previously handled a whole chain once *per data descriptor*, overwriting the
first read with bytes from the next offset. It now handles each whole chain
once. Physical boards remain unqualified; bounded emulator runs cannot rule out
unrelated intermittent short reads, flush failures or boot flakes.

On 2026-11-12 `seg_max` went to 16 (`virtio_blk.rs` `SEG_MAX`): with two, Linux
split the Chrome guest's reads into ~8 KiB requests, one VMM exit and VFS round
trip each. The two-boot lane passed once with it, run unpinned on QEMU 11.1.3
(TCG; the lane's 10.2.0 pin was patched out in a throwaway copy).

Where the Chrome guest's start goes (guest uptime markers `up=` in the serial
log, KVM on a WSL2 host): cage starts 5–9 s after the guest boots, then
Chromium reads ~130 MiB of its squashfs root. With multi-sector block reads
(`OP_READ_RUN`, ABI record §20) and per-file FAT extent maps, those reads kept
the vCPU busy for ~12–15 s in total. Since 2026-11-26 a read moves 64 KiB per
VFS→driver round trip and NVMe reads 64 KiB per command (`OP_READ_GRANT`, §29):
the hypervisor Cell's virtio-blk time per launch fell from ~7.0 to ~2.9 s and
the bench reports Chromium's UI after 20–21 s (24.5 s before, same rounds). On
a quiet host the lane reports the UI after 29–32 s (three runs before that
change; it polls every 10 s). The same build took 60–94 s
while the host was busy (parallel builds, or load on the Windows side), so
compare startup times only between runs made back to back. The squashfs stays
xz: the 254 MB root already fills the 256 MiB `/mnt/sd` partition.

The Python lane still depends on live HTTPS. One run with a shortened
`BOOT_WINDOW=1000` passed DNS but did not reach `PYTHON_IN_VM_APK_PASS` before
the outer deadline; four runs with a 1200-second window passed. The failure had no
packet trace, so its cause is undetermined. The guest now streams `apk` progress
to the serial log; set `QEMU_NET_CAPTURE=build/<workdir>/traffic.pcap` to record
QEMU's guest-network traffic when investigating another timeout. A successful
capture received about 20 MiB over TLS. Hosted CI remains unobserved.

---

## Dev-Only Tier-3 Varlink C2C Guest Bridge (`guest-c2c-bridge-dev`, 2026-12-21)

> **Evidence ceiling:** Qualified on **x86_64 QEMU (KVM/TCG) dev-preview images only** (`scripts/x86/qemu-c2c-varlink-smoke.py`, integration target `c2c-varlink-x86`). Disabled by default in canonical/release `service-hypervisor` builds and does **not** claim physical Intel VMX/EPT hardware qualification (`CELL-CONTRACT-0024` P09/P10).

Inside a Tier-3 Linux MicroVM built with `service-hypervisor/guest-c2c-bridge-dev`, Linux processes can invoke explicitly exported Cellos C2C contracts without `dbus-daemon` by speaking standard brokerless **Varlink (`UTF-8 JSON + 0x00`)** over `/run/cellos/c2c.sock` (`0600`):

1. **Guest daemon (`tools/cellos-guest-bridge`):** Discovers VirtIO-MMIO Slot 7 (`0xd000_0e00`, `DISPLAY_IRQ = 3`) dynamically via `/sys/class/tty/hvc*` + `/proc/iomem` (`/dev/hvc0` on `Console`/`Fixture` profiles without Slot 2, `/dev/hvc1` on `Chrome`), switches the tty descriptor into raw 8-bit transparent mode via Linux `ioctl(TCGETS2/TCSETS2)` while keeping the fd open for the daemon's lifetime, serves `org.varlink.service.{GetInfo, GetInterfaceDescription}`, multiplexes up to 32 concurrent Unix client sockets over binary `C2CB` v1 frames (`wire::c2c_guest_bridge`, 36 B header + IEEE CRC-32), credit-paces `"more": true` streams (`credit = 4`, `StreamCancel` on early client close), and drives `"upgrade": true` raw bulk streams (`BulkChunk`, `BulkCredit`, `shutdown(SHUT_WR)` ↔ `FIN_TX`, and `BulkAbort` on client crash).
2. **Host VMM `AC-24` gate (`cells/services/hypervisor/src/{c2c_bridge_gate,c2c_bridge_port}.rs`):** Fails closed unless `/etc/cellos/guest-c2c-bridge.cfg` (`version = 1`, Class `S` record in `docs/abi-boundary-records.md` §43) loads cleanly; **unconditionally hard-denies all system/driver services `service_id <= 31`** (and `< 0x0100`) in code regardless of policy contents; validates exact `(service_id, export_id, schema_digest8, mode, max_credit, max_deadline_ms)`; stamps `FLAG_GUEST_PROXIED` so `ContractServerDispatcher` strips VMM capability flags into `CallerOrigin::GuestBridge` (`effective_flags() == 0`) and checks `guest_exportable == true`; virtualizes stream/bulk IDs in `GuestStreamTable` (`MAX_GUEST_STREAMS = 4`, `MAX_GUEST_BULK = 2`); reserves from a static 16-frame RX ring (`< 64 KiB`) before submission; and drives 16-slot `PendingCall::{submit, try_take}` (`0`-wait) **outside `Mutex<Machine>`** on the BSP thread with `EAGER_POLLS`.

```bash
# Build isolated witness ISOs and run both the host `cellbox c2c` typed-pipeline leg
# and the Tier-3 Linux guest Varlink + 6 AC-24 negative-control leg on QEMU x86_64:
python3 scripts/x86/qemu-c2c-varlink-smoke.py
```

---

## When to Use Tier 3 `linux-guest`

✅ Existing Linux C/C++ code (no rewrite)
✅ Apps that fork() heavily (e.g., nginx, Java)
✅ Package managers essential (`apk add` today; `apt install opencv` once the Debian glibc guest ships)
✅ Untrusted code (isolated in VM)
✅ Learning Linux internals without rewriting

❌ Performance-critical (use Tier 1 Rust)
❌ Real-time (VM jitter unacceptable)
❌ Embedded systems with 4 MiB RAM (VM needs 64+ MiB)
❌ RISC-V (not implemented yet)

---

## Canonical Example

See [cells/guests/silo-guest/](../../cells/guests/silo-guest/) — the Silo guest firmware is also a micro-VM example (much smaller, ~5 KiB).

For a full Alpine Linux VM, use the lanes above: `scripts/make-hypervisor-fs.sh` (ARM64) or
`scripts/make-hypervisor-fs-x86.sh` (x86_64) build the guest image, and the matching smoke lane boots it.

---

## Troubleshooting

**VM boot hangs?**
→ Check guest ELF load address matches hypervisor's page table setup. Kernel messages usually print; check serial output.

**Disk writes don't persist?**
→ The guest's VirtIO block device is backed by an image on the Cellos side: x86 opens `/mnt/sd/guest_disk.img`
and the ARM64 lane uses a fixed persistent image. If writes vanish, check that the backing file exists and
mounted — the `x86 VirtIO e2e + persistence` lane above is the worked example (write + flush on the first
boot, read back on the second).

**Network unreachable?**
→ The serial log names each step once: `[hv-net] guest port open mac=…` (or `guest port not opened: …`),
`[net-bridge] first guest TX/RX …`, `[net-bridge] L2Send source refused: …` for a frame sent from an address
the guest may not use. Under QEMU user networking the host stack leases 10.0.2.15 and guests 10.0.2.16 and up;
10.0.2.2 is QEMU's gateway, not CellOS. A guest with a static 10.0.2.15 collides with the host stack.

**Slow network?**
→ VirtIO performance is ~90% native on QEMU. Real hardware faster. No tuning levers exposed yet.

---

## Next Steps

- See [system-architecture.md](../system-architecture.md) § Tier 3 for hypervisor design.
- For ARM64 EL2 MMU setup: `kernel/src/memory/stage2.rs` (Stage-2 builder) and `hal/arch/arm/src/aarch64/`.
- For x86: SVM and VMX world switches (stage-2 NPT/EPT) in `kernel/src/hypervisor/svm_registry.rs`,
  `hal/arch/x86/src/x86_64/svm_vcpu.rs` and `vmx_vcpu.rs` (MSR, CR0/CR4 and MMIO exit emulation in
  `vmx_vcpu/`), with the device models in `cells/services/hypervisor/`.
- Build the guest image: `bash scripts/make-hypervisor-fs.sh` (ARM64) or `bash scripts/make-hypervisor-fs-x86.sh` (x86_64);
  `scripts/fetch-alpine-artifacts.sh` / `scripts/fetch-alpine-x86.sh` pull the pinned netboot artifacts.
