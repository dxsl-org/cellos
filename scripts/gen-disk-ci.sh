#!/usr/bin/env bash
# gen-disk-ci.sh — assemble the RV64 QEMU images on Linux, the way gen_disk.ps1
# does on a Windows dev box.
#
# Produces (gitignored build artifacts unless noted):
#   kernel/src/embedded/kernel_fs.img   VIFS1 — the bootstrap ramdisk embedded in
#                                       the kernel via include_bytes! (FAT16)
#   kernel/src/embedded/init            signed app-init; with kernel_fs.img the
#                                       pair the RV64 scripts/qemu-*.sh lanes
#                                       embed via EMBEDDED_OVERRIDE
#   target/$TARGET/release/cellos-kernel  production kernel with the fresh VIFS1
#   disk_v3.img                         MBR disk: P1 FAT32, P2 cell table,
#                                       P6 FAT cell-store (VirtIO-BLK)
#
# WHY THIS EXISTS
# ---------------
# The RV64 integration lanes in tests/integration boot these two images:
#
#   tests/integration/tests/launch-profile.rs     (`vfs-test`, snapshot authority)
#   tests/integration/tests/tier2_fault_isolation.rs (`tier2-*`, `posix-shim-test`)
#
# They fail on Linux for image reasons, not code reasons, when the disk is built
# by hand:
#
#   * `service-vfs` and `app-vfs-test` have a `test-hooks` flavour (1.1 KiB quota
#     plus in-service selftests). It exists for scripts/build-test-hooks-ci.sh and
#     its `vfs-quota` lane. A test-hooks `/bin/vfs-test` on the *production* disk
#     fails its quota scenarios against the production `/bin/vfs` (32 MB quota) and
#     prints `[vfs-test] FAILURES DETECTED` — which is exactly what
#     launch-profile.rs then reports, because it waits for `ALL TESTS PASSED`.
#     This script builds both cells with their DEFAULT (production) features and
#     asserts the test-hooks marker is absent before assembling the image.
#   * `/bin/tier2-smoke` must be rebuilt from the current tree: at HEAD it takes
#     the phase-03 branch (the private-root grant lifecycle is open on RV64 =>
#     `[tier2-smoke] Grant unregistered and the id refused`). A binary from the
#     phase-01 era instead prints the fail-closed sentinel
#     (`... Grant registration denied fail-closed (phase-01 gate)`) and the lane
#     times out on a marker that no current build emits.
#
# FLAVOUR RULE: only build-test-hooks-ci.sh may build service-vfs / app-vfs-test
# with `--features test-hooks`, and only build-shell-test-ci.sh may build
# cellbox with `--features shell_test`; every image assembled here uses the
# production flavour. The assertions below turn a violation into a build failure
# instead of a mysterious lane failure.
#
# OPTIONAL CELLS (omit, never ship a stale binary)
# -----------------------------------------------
# gen_disk.ps1 attempts doom / tetris / tetris-c / tetris-lua and ships whatever
# built. On Linux the picolibc/newlib-linked cells (lua, tetris-lua) and the
# doomgeneric C objects are not available — the same reason CI passes
# `--exclude doom,lua,tetris-lua` (see .github/workflows/ci.yml). Those builds are
# attempted, and a failure omits the cell exactly like gen_disk.ps1 does.
#
# Usage:
#   bash scripts/gen-disk-ci.sh [--disk <path>] [--no-cells] [--help]
#
# Requirements (all present on this workstation): python3, cargo + nightly
# toolchain, riscv64-unknown-elf-gcc/ar/objcopy, libclang (littlefs bindgen),
# python `cryptography` (policy signing).

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

DISK="disk_v3.img"
BUILD_CELLS=1

usage() {
    cat <<'EOF'
Assemble the RV64 QEMU images on Linux, the way gen_disk.ps1 does on Windows:
kernel_fs.img (VIFS1), target/riscv64gc-unknown-none-elf/release/cellos-kernel
and disk_v3.img (P1 FAT32 + P2 cell table + P6 FAT cell-store).

Usage: bash scripts/gen-disk-ci.sh [--disk <path>] [--no-cells] [--help]

  --disk <path>   disk image to (re)write (default: disk_v3.img)
  --no-cells      skip the cargo cell builds; assemble from the current target/
  --help          this text

service-vfs and app-vfs-test are always built with their DEFAULT (production)
features; the `test-hooks` flavour belongs to scripts/build-test-hooks-ci.sh and
is asserted absent before the image is assembled. The picolibc/newlib-linked
cells (lua, tetris-lua) and doomgeneric (doom) do not build on Linux and are
omitted exactly as gen_disk.ps1 omits a failed optional cell.
EOF
    exit "${1:-0}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --disk)     DISK="${2:?--disk needs a path}"; shift 2 ;;
        --no-cells) BUILD_CELLS=0; shift ;;
        -h|--help)  usage 0 ;;
        *) echo "unknown argument: $1" >&2; usage 1 ;;
    esac
done

TARGET=riscv64gc-unknown-none-elf
REL="target/$TARGET/release"

# ── Toolchain probe ───────────────────────────────────────────────────────────
# `python3` is not universal and on Windows the bare name is a Store alias stub;
# the shared libs consume $PYTHON_BIN.
if command -v python3 >/dev/null 2>&1 && python3 -c 'import sys' >/dev/null 2>&1; then
    PYTHON_BIN=python3
elif command -v python >/dev/null 2>&1 && python -c 'import sys' >/dev/null 2>&1; then
    PYTHON_BIN=python
else
    echo "FAIL: a working Python 3 interpreter is required" >&2
    exit 1
fi

# The littlefs C core inside service-vfs compiles through cc-rs, which probes
# <target>-gcc. Ubuntu ships `riscv64-unknown-elf-*`, the xpack distribution
# `riscv-none-elf-*`; probe instead of hard-coding either (gen_disk.ps1 does the
# same). CFLAGS carries the vendored freestanding headers the bare-elf gcc lacks.
probe_tool() {
    local what=$1; shift
    local c
    for c in "$@"; do
        if command -v "$c" >/dev/null 2>&1; then echo "$c"; return 0; fi
    done
    echo "FAIL: no $what found (tried: $*)" >&2
    return 1
}

export CC_riscv64gc_unknown_none_elf="${CC_riscv64gc_unknown_none_elf:-$(probe_tool 'riscv cross gcc' riscv64-unknown-elf-gcc riscv-none-elf-gcc)}"
export AR_riscv64gc_unknown_none_elf="${AR_riscv64gc_unknown_none_elf:-$(probe_tool 'riscv cross ar' riscv64-unknown-elf-ar riscv-none-elf-ar)}"
export CFLAGS_riscv64gc_unknown_none_elf="${CFLAGS_riscv64gc_unknown_none_elf:--march=rv64gc -mabi=lp64d -mcmodel=medany -ffreestanding -DLFS_NO_INTRINSICS -I$(pwd)/third_party/freestanding-include}"
export OBJCOPY="${OBJCOPY:-$(probe_tool 'riscv cross objcopy' riscv64-unknown-elf-objcopy riscv-none-elf-objcopy)}"

echo "==> toolchain: python=$PYTHON_BIN cc=$CC_riscv64gc_unknown_none_elf objcopy=$OBJCOPY"

# ── 1. Build the cells ────────────────────────────────────────────────────────
# Package groups mirror gen_disk.ps1's Build-Cargo calls one-for-one (same
# packages, same order, same fail-fast semantics): a core failure aborts before a
# stale target/ artifact can be signed and shipped.
build_cells() {
    local what=$1; shift
    echo "==> building $what"
    cargo build --release --target "$TARGET" "$@"
}

# The graphical stack is its own workspace (gui/Cargo.toml) in the gui/ git
# submodule. It builds into the same target directory, so its artifacts land in
# $REL beside the core cells. Without the submodule (a CLI-only clone) the image
# is CLI-only: no GUI cell is built, required or shipped.
GUI_CARGO=(--manifest-path gui/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}")
HAVE_GUI=0
if [[ -f gui/Cargo.toml ]]; then
    HAVE_GUI=1
else
    echo "==> gui/ not checked out (git submodule update --init --recursive): CLI-only image"
    # Drop GUI artifacts of an earlier full run: the presence-guarded rows below
    # would otherwise ship stale graphical cells into a CLI-only image.
    for gui_bin in service-compositor robot-dashboard fb-console desktop ocel service-activator \
                   ocel-quickjs ocel-pdf window-policy-probe viui-demo tetris tetris-c \
                   tetris-lua doom files terminal chrome ocel-js; do
        rm -f "$REL/$gui_bin"
    done
fi
build_gui() {
    if (( HAVE_GUI )); then
        build_cells "$@"
    fi
}

FAILED_OPTIONAL=()
build_optional() {
    local what=$1; shift
    echo "==> building $what (optional)"
    if ! cargo build --release --target "$TARGET" "$@"; then
        FAILED_OPTIONAL+=("$what")
        echo "  WARN: optional '$what' failed — cell omitted, no stale artifact shipped" >&2
    fi
    return 0
}

if [[ $BUILD_CELLS -eq 1 ]]; then
    build_cells "core services + drivers" -p app-init -p app-cellbox -p service-platform \
        -p service-vfs -p service-config -p service-input -p service-net \
        -p service-kms -p service-net-broker -p supervisor \
        -p driver-nvme -p driver-e1000 -p driver-virtio-net -p driver-virtio-blk \
        -p driver-virtio-gpu
    build_gui "compositor" "${GUI_CARGO[@]}" -p service-compositor
    build_cells "ai inference service + oracle" -p service-ai -p ai-test
    build_cells "httpd" -p service-httpd
    # Dev sshd image only (scripts/build-dev-sshd-image.sh): the SFTP flavour. Any other
    # image drops the artifact so the presence guards below cannot ship it.
    rm -f "$REL/service-sshd"
    if [[ "${CELLOS_DEV_SSHD:-0}" == "1" ]]; then
        build_cells "sshd (dev, sftp)" -p service-sshd --features dev-sshd-sftp
        # Dev image only: `netstat`/`ss` list every Cell's sockets (ABI record 41).
        build_cells "net (dev, netstat-all)" -p service-net --features dev-netstat-all
    fi
    build_cells "app-bench" -p app-bench
    build_cells "app-net-tools" -p app-net-tools
    build_cells "app-sys-tools" -p app-sys-tools
    build_cells "robot-demo" -p robot-demo
    build_gui "robot-dashboard" "${GUI_CARGO[@]}" -p robot-dashboard
    build_gui "fb-console + desktop + Ocel viewer + engine activator" "${GUI_CARGO[@]}" \
        -p fb-console -p desktop -p ocel -p service-activator
    if [[ "${CELLOS_NO_OCEL_QUICKJS:-0}" != "1" ]]; then
        build_gui "Ocel optional QuickJS engine" "${GUI_CARGO[@]}" -p ocel-quickjs
    fi
    if [[ "${CELLOS_NO_OCEL_PDF:-0}" != "1" ]]; then
        build_gui "Ocel optional PDF renderer" "${GUI_CARGO[@]}" -p ocel-pdf
    fi
    build_cells "hypha cells" -p hypha-llm-gateway -p hypha-core -p hypha-tool-fs -p hypha-tool-sys -p hypha-tool-spawn
    build_cells "input-test" -p input-test
    build_gui "window-policy-probe" "${GUI_CARGO[@]}" -p window-policy-probe
    build_gui "viui-demo" "${GUI_CARGO[@]}" -p viui-demo
    build_cells "app-https-demo" -p app-https-demo
    build_cells "app-http-smoke" -p app-http-smoke
    build_cells "cfi-test" -p cfi-test
    build_cells "wx-test" -p wx-test
    build_cells "vfs-test" -p app-vfs-test
    # Launches /bin/vfs-test and /bin/ai-test from the boot plan (init no longer does).
    build_cells "fixture-launcher" -p fixture-launcher
    build_cells "hotswap demos" -p hotswap-demo-v1 -p hotswap-demo-v2
    build_cells "posix-shim-test" -p app-posix-shim-test
    build_cells "tier2 test cells" -p tier2-smoke -p tier2-exploit
    build_cells "backend supervisor witness" -p app-backend
    # Phase 09B witness (packaging feature `recovery-demo` only): fault-inject
    # cells plus the `recovery-fixture` VFS. Any other image ships neither, and the
    # previous run's artifacts are dropped so presence guards cannot ship them.
    rm -f "$REL/recovery-authority" "$REL/recovery-worker" "$REL/recovery-client"
    if [[ ",${CELLOS_INIT_FEATURES:-input}," == *",recovery-demo,"* ]]; then
        build_cells "recovery demo (fault-inject)" -p recovery-demo --features fault-inject
        build_cells "service-vfs (recovery-fixture)" -p service-vfs --features recovery-fixture
    fi

    # Optional demo cells. Drop the previous artifact first: a failed build must
    # omit the cell rather than let the presence-guarded image steps below ship the
    # binary from an earlier run (gen_disk.ps1's Remove-Item, same reason).
    rm -f "$REL/tetris" "$REL/tetris-c" "$REL/tetris-lua" "$REL/doom"
    if (( HAVE_GUI )); then
        build_optional "tetris" "${GUI_CARGO[@]}" -p tetris
        if [[ -f gui/cells/demos/tetris-c/src/c/tetris-os/src/tetris.c ]]; then
            build_optional "tetris-c" "${GUI_CARGO[@]}" -p tetris-c
        fi
        build_optional "tetris-lua" "${GUI_CARGO[@]}" -p tetris-lua
        if [[ -d gui/cells/demos/doom/src/c/doomgeneric/doomgeneric ]]; then
            build_optional "doom" "${GUI_CARGO[@]}" -p doom -Z build-std=core,alloc
        fi
    fi
fi

# /bin/python, a Tier 2 rust-std cell, behind CELLOS_PYTHON (off | auto | require,
# default require). It has its own build (sysroot overlay, json target) and is
# never part of the `cargo build --target $TARGET` groups above; it needs
# `bash scripts/fetch-monty.sh` first. The previous artifact goes first in every
# mode, so `off` can never ship one.
rm -f "$REL/python"
case "${CELLOS_PYTHON:=require}" in
    off) ;;
    auto|require)
        if [[ "${CELLOS_PYTHON}" == auto && ! -f third_party/monty-src/crates/monty/Cargo.toml ]]; then
            echo "==> CELLOS_PYTHON=auto: Monty sources missing (run scripts/fetch-monty.sh); no /bin/python"
        else
            echo "==> building python (rust-std, riscv64)"
            # The job-wide CARGO_BUILD_TARGET / RUSTFLAGS would override the cell's own
            # target and backend selection.
            python_out=$(env -u CARGO_BUILD_TARGET -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u CARGO_TARGET_DIR \
                bash scripts/build-python-cell.sh riscv64)
            python_elf=$(sed -n 's/^PYTHON_ELF=//p' <<<"$python_out")
            [[ -s "$python_elf" ]] || { echo "FAIL: build-python-cell.sh produced no ELF" >&2; exit 1; }
            cp "$python_elf" "$REL/python"
        fi
        ;;
    *) echo "FAIL: CELLOS_PYTHON must be off, auto or require" >&2; exit 1 ;;
esac

# ── 2. Flavour assertions (see the header) ───────────────────────────────────
# `strings` markers, not sizes: the test-hooks flavour adds `access/selftest.rs`
# to service-vfs and the `rdir-quota` / `quota:` scenarios to vfs-test, and both
# are absent from the production binaries.
#
# NB: never pipe `strings` into `grep -q` here. Under `set -o pipefail`, `grep -q`
# exits at its first match, `strings` then dies on SIGPIPE (status 141), and the
# pipeline's non-zero status makes the `if` false — the guard silently passes with
# the marker present. Capture the dump first. (Measured 2026-10-02 while adding
# the cellbox guard: it reported a clean shell on a `--no-cells` run that had
# embedded the shell_test harness, and the two test-hooks guards above it were
# disabled by the same flaw.)
assert_absent_marker() {
    local bin=$1 marker=$2 guidance=$3
    if [[ ! -f $bin ]]; then
        echo "FAIL: required cell missing: $bin" >&2
        exit 1
    fi
    local dump
    dump=$(strings -n 8 "$bin" || true)
    if grep -qF -- "$marker" <<<"$dump"; then
        echo "FAIL: $bin carries the marker '$marker'." >&2
        echo "      $guidance" >&2
        exit 1
    fi
}

assert_absent_marker "$REL/service-vfs" "access/selftest.rs" \
    "service-vfs must be built WITHOUT --features test-hooks for a production disk (scripts/build-test-hooks-ci.sh owns that flavour)."
assert_absent_marker "$REL/vfs-test" "rdir-quota" \
    "app-vfs-test must be built WITHOUT --features test-hooks for a production disk (scripts/build-test-hooks-ci.sh owns that flavour)."
# The recovery-fixture VFS withholds a grant lease on purpose; only the
# recovery-demo evidence image may carry it.
if [[ ",${CELLOS_INIT_FEATURES:-input}," != *",recovery-demo,"* ]]; then
    assert_absent_marker "$REL/service-vfs" "recovery-fixture: holding grant lease" \
        "service-vfs must be built WITHOUT --features recovery-fixture unless CELLOS_INIT_FEATURES contains recovery-demo."
fi

# cellbox's `shell_test` flavour replaces the REPL with a deterministic scenario
# harness. scripts/build-shell-test-ci.sh builds it at $REL/cellbox and copies
# only the KERNEL to cellos-kernel-shell-test, so the harness binary outlives that
# lane: a later `--no-cells` run embeds it as /bin/cellbox, the guest never prints
# `Cellos >`, and every boot lane fails on a phantom cause.
assert_absent_marker "$REL/cellbox" "[shell-test] COMPLETE" \
    "cellbox must be built WITHOUT --features shell_test for a production disk (scripts/build-shell-test-ci.sh owns that flavour); re-run a full 'bash scripts/gen-disk-ci.sh' without --no-cells."

# tier2-smoke must be a current build: the phase-01 sentinel only exists in the
# closed-lifecycle branch, which RV64 no longer compiles in (dead-code eliminated).
assert_absent_marker "$REL/tier2-smoke" "Grant registration denied fail-closed (phase-01 gate)" \
    "tier2-smoke is a phase-01-era binary (closed-lifecycle branch present)."

# Required artifacts: gen_disk.ps1's Add-RequiredCellToSign list. viui-demo and
# the engine activator are graphical cells: required only with the gui/ submodule.
REQUIRED=(app-init cellbox service-vfs service-config service-kms supervisor \
          bench backend-supervisor backend-worker hotswap-demo-v1 \
          hotswap-demo-v2 free hotswap fixture-launcher)
if (( HAVE_GUI )); then
    REQUIRED+=(viui-demo service-activator)
fi
for required in "${REQUIRED[@]}"; do
    if [[ ! -f "$REL/$required" ]]; then
        echo "FAIL: required artifact missing: $REL/$required — refusing to sign a partial image." >&2
        exit 1
    fi
done

# ── 3. Sign every cell (Ed25519 dev key) ─────────────────────────────────────
# One cellos-sign invocation for the whole set: the signature attests that F1/F5
# held for the tree, which is a per-tree claim, not a per-binary one. Under the
# `signing-required` feature (a kernel default) an unsigned cell is DENIED at
# spawn and the guest never reaches a shell.
echo "==> signing cells"
# shellcheck source=scripts/lib-sign-cells.sh
source scripts/lib-sign-cells.sh

SIGNABLE=()
add_signable() { [[ -f $1 ]] && SIGNABLE+=("$1"); return 0; }

for cell in app-init cellbox platform service-vfs service-config service-net service-kms \
            service-net-broker service-compositor supervisor driver-nvme driver-e1000 \
            driver-virtio-net driver-virtio-blk driver-virtio-gpu service-ai service-httpd \
            ai-test service-input bench bench-probe capacity-probe heavy-probe curl wget nc mqtt ping app-sys-tools \
            robot-demo robot-dashboard fb-console desktop ocel service-activator hypha-llm-gateway \
            hypha-core hypha-tool-fs hypha-tool-sys hypha-tool-spawn input-test \
            window-policy-probe viui-demo app-https-demo http-smoke cfi-test wx-test \
            vfs-test fixture-launcher backend-supervisor backend-worker hotswap-demo-v1 hotswap-demo-v2 \
            recovery-authority recovery-worker recovery-client ls cat \
            echo ps kill shutdown free hotswap posix-shim-test tier2-smoke tier2-exploit tetris \
            tetris-c tetris-lua doom lua python; do
    add_signable "$REL/$cell"
done
[[ "${CELLOS_NO_OCEL_QUICKJS:-0}" == "1" ]] || add_signable "$REL/ocel-quickjs"
[[ "${CELLOS_NO_OCEL_PDF:-0}" == "1" ]] || add_signable "$REL/ocel-pdf"
[[ "${CELLOS_DEV_SSHD:-0}" != "1" ]] || add_signable "$REL/service-sshd"

sign_cells "${SIGNABLE[@]}"

# ── 4. VIFS1 (kernel_fs.img) ─────────────────────────────────────────────────
# VIFS1 carries ONLY what must resolve before/without VFS: the bootstrap chain
# (loader::early::BOOTSTRAP_CELLS + init), kernel-FD data, and the cells whose
# launch edge needs the kernel loader (capability-bearing ELFs and VIFS1-only path
# readers). Everything else lives in the P2 table + P6 FAT cell-store below.
# Keep this list byte-for-byte in sync with gen_disk.ps1's $kfs_args.
echo "==> assembling kernel_fs.img (VIFS1)"
KFS_TMP="target/ViCell_kfs"
EMBED_DIR="target/ViCell_embedded"
rm -rf "$KFS_TMP" "$EMBED_DIR"
mkdir -p "$KFS_TMP" "$EMBED_DIR"

printf 'ViCell' > "$KFS_TMP/hostname"
printf 'Welcome to ViCell!' > "$KFS_TMP/readme"

# shellcheck source=scripts/lib-bake-policy.sh
source scripts/lib-bake-policy.sh
bake_policy "$KFS_TMP/POLICY.BIN"

KFS="$EMBED_DIR/kernel_fs.img"
kfs_args=(
    "$KFS"
    "$REL/app-init"       "/bin/init"
    "$REL/cellbox"      "/bin/cellbox"
    "$REL/cellbox"      "/bin/cellbox-ssh"
    "$REL/service-vfs"    "/bin/vfs"
    "$REL/service-config" "/bin/config"
    "$KFS_TMP/hostname"   "/etc/hostname"
    "$KFS_TMP/readme"     "/readme.txt"
    # Root-level 8.3-uppercase: kernel/src/policy.rs reads exactly /POLICY.BIN.
    "$KFS_TMP/POLICY.BIN" "/POLICY.BIN"
)
add_kfs() { [[ -f $1 ]] && kfs_args+=("$1" "$2"); return 0; }

add_kfs "$REL/platform"             "/bin/platform"
add_kfs "$REL/driver-virtio-blk"    "/bin/block"
add_kfs "$(pwd)/doom1.wad"          "/doom1.wad"
# Document fixture for the Ocel browser lane: a VIFS1 data file, not a cell, so
# the viewer can load a document with an inline script without any image-side
# tooling. Keep in sync with gen_disk.ps1's $kfs_args.
add_kfs "$(pwd)/tests/fixtures/ocel-js-demo.html" "/data/ocel-js-demo.html"
add_kfs "$(pwd)/tests/fixtures/ocel-static-demo.html" "/data/ocel-static-demo.html"
add_kfs "$(pwd)/tests/fixtures/ocel-pdf-demo.pdf" "/data/ocel-pdf-demo.pdf"
for extension in html css js; do
    add_kfs "$(pwd)/tests/fixtures/ocel-native-web.$extension" "/data/ocel-native-web.$extension"
done
add_kfs "$REL/ocel" "/bin/ocel"
if [[ "${CELLOS_NO_OCEL_PDF:-0}" != "1" ]]; then
    add_kfs "$REL/ocel-pdf" "/bin/ocel-pdf"
fi
# Optional Tier 2 engines are disk-resident, never boot-resident. /bin/activator
# activates only the requested engine, using its kernel-loader route before the VFS route.
if [[ "${CELLOS_NO_OCEL_QUICKJS:-0}" != "1" ]]; then
    add_kfs "$REL/ocel-quickjs"     "/bin/ocel-quickjs"
fi
add_kfs "$REL/hotswap-demo-v1"      "/bin/hotswap-demo-v1"
add_kfs "$REL/hotswap-demo-v2"      "/bin/hotswap-demo-v2"
# The cellbox foreground launch reads the boot ramdisk; the hotswap CLI must be
# there, next to the demos it drives (a cell-table-only copy fails with Io).
add_kfs "$REL/hotswap"              "/bin/hotswap"
# Phase 09B witness: the authority (SpawnCap, init autoload), the worker it
# launches through the kernel path route, and the shell-launched client.
add_kfs "$REL/recovery-authority"   "/bin/recovery-authority"
add_kfs "$REL/recovery-worker"      "/bin/recovery-worker"
add_kfs "$REL/recovery-client"      "/bin/recovery-client"
add_kfs "$REL/backend-supervisor"   "/bin/backend-supervisor"
add_kfs "$REL/free"                 "/bin/free"
add_kfs "$REL/bench"                "/bin/bench"
add_kfs "$REL/bench-probe"          "/bin/bench-probe"
add_kfs "$REL/hypha-core"           "/bin/hypha"
add_kfs "$REL/hypha-tool-spawn"     "/bin/tool-spawn"
# Hypha's llm-gateway child edge carries NET_CLIENT, so the ELF-route fallback refuses it.
add_kfs "$REL/hypha-llm-gateway"    "/bin/llm-gateway"
# The cellbox foreground launch (`PrepareChild`, path route) resolves only
# through the kernel loader: VIFS1 and the P2 cell table, which the kernel cannot
# read on QEMU (no kernel block device). A disk-only program therefore fails with
# "foreground preparation failed: Io". `shutdown` is the persistence lanes' power
# step, `posix-shim-test` is the POSIX ledger's behavioural witness, and the
# network tools are the shell's own network commands. httpd's edge carries
# NET_LISTENER, so the caller-owned ELF-route fallback refuses it
# (`launch_profile::authorize`) and VIFS1 is its only source. `http-smoke` is a
# NET_CLIENT edge for the same reason.
add_kfs "$REL/shutdown"             "/bin/shutdown"
add_kfs "$REL/posix-shim-test"      "/bin/posix-shim-test"
add_kfs "$REL/http-smoke"           "/bin/http-smoke"
add_kfs "$REL/nc"                   "/bin/nc"
add_kfs "$REL/curl"                 "/bin/curl"
add_kfs "$REL/wget"                 "/bin/wget"
add_kfs "$REL/mqtt"                 "/bin/mqtt"
add_kfs "$REL/service-httpd"        "/bin/httpd"
# Dev sshd image only: its edge carries NET_LISTENER, so like httpd VIFS1 is its only
# source. Never present otherwise (removed in step 1 unless CELLOS_DEV_SSHD=1).
if [[ "${CELLOS_DEV_SSHD:-0}" == "1" ]]; then
    add_kfs "$REL/service-sshd"     "/bin/sshd"
fi
# Tier-2 witnesses (tests/integration/tests/tier2_fault_isolation.rs), launched
# from the shell as session domain children (ADR-0019 §2.1 amendment).
add_kfs "$REL/tier2-smoke"          "/bin/tier2-smoke"
add_kfs "$REL/tier2-exploit"        "/bin/tier2-exploit"
# Same signed file as /bin/lua at a second path: its reviewed edge carries
# NET_CLIENT while /bin/lua keeps none (D-N3; user decision 2026-11-10). Like
# httpd, the ELF-route fallback refuses a network edge, so VIFS1 is its only
# source. Omitted with /bin/lua when the optional Lua cell did not build.
add_kfs "$REL/lua"                  "/bin/lua-net"
# The shell's foreground launch resolves only through the kernel loader (see above).
add_kfs "$REL/python"               "/bin/python"
if [[ "${CELLOS_INCLUDE_CAPACITY_PROBE:-0}" == "1" ]]; then
    add_kfs "$REL/capacity-probe"   "/bin/capacity-probe"
    # Heavy cells for the D5 gate's M-resident baselines; same guard as the probe
    # because only that lane spawns them.
    add_kfs "$REL/heavy-probe"      "/bin/heavy-probe"
fi

table_args=(
    "$DISK.new"
    "/bin/vfs=$REL/service-vfs"
    "/bin/config=$REL/service-config"
    "/bin/cellbox=$REL/cellbox"
    "/bin/cellbox-ssh=$REL/cellbox"
)
add_row() { [[ -f $1 ]] && table_args+=("$2=$1"); return 0; }

add_row "$REL/lua"                    "/bin/lua"
add_row "$REL/doom"                   "/bin/doom"
add_row "$REL/tetris"                 "/bin/tetris"
add_row "$REL/tetris-c"               "/bin/tetris-c"
add_row "$REL/tetris-lua"             "/bin/tetris-lua"
add_row "$REL/bench"                  "/bin/bench"
add_row "$REL/bench-probe"            "/bin/bench-probe"
if [[ "${CELLOS_INCLUDE_CAPACITY_PROBE:-0}" == "1" ]]; then
    add_row "$REL/capacity-probe"     "/bin/capacity-probe"
    add_row "$REL/heavy-probe"        "/bin/heavy-probe"
fi
add_row "$REL/service-input"          "/bin/input"
add_row "$REL/service-net"            "/bin/net"
add_row "$REL/service-kms"            "/bin/kms"
add_row "$REL/service-net-broker"     "/bin/net-broker"
add_row "$REL/supervisor"             "/bin/supervisor"
add_row "$REL/platform"               "/bin/platform"
add_row "$REL/driver-nvme"            "/bin/nvme"
add_row "$REL/driver-e1000"           "/bin/e1000"
add_row "$REL/driver-virtio-net"      "/bin/virtio-net"
add_row "$REL/driver-virtio-blk"      "/bin/block"
add_row "$REL/driver-virtio-gpu"      "/bin/virtio-gpu"
add_row "$REL/service-compositor"     "/bin/compositor"
add_row "$REL/fb-console"             "/bin/fb-console"
add_row "$REL/desktop"                "/bin/desktop"
add_row "$REL/ocel"                   "/bin/ocel"
# The Ocel engine activator ships with the viewer, engines or not: a static-viewer
# image (no QuickJS, no PDF) still answers "engine unavailable" through it.
add_row "$REL/service-activator"      "/bin/activator"
if [[ "${CELLOS_NO_OCEL_PDF:-0}" != "1" ]]; then
    add_row "$REL/ocel-pdf" "/bin/ocel-pdf"
fi
# Images without QuickJS remain static viewers; there is no statement-matcher
# fallback. An attempted script load reports that the optional engine is absent.
if [[ "${CELLOS_NO_OCEL_QUICKJS:-0}" == "1" ]]; then
    echo "==> CELLOS_NO_OCEL_QUICKJS=1: assembling without the QuickJS engine cell"
else
    add_row "$REL/ocel-quickjs"       "/bin/ocel-quickjs"
fi
add_row "$REL/robot-demo"             "/bin/robot-demo"
add_row "$REL/robot-dashboard"        "/bin/robot-dashboard"
add_row "$REL/hypha-llm-gateway"      "/bin/llm-gateway"
add_row "$REL/hypha-core"             "/bin/hypha"
add_row "$REL/hypha-tool-fs"          "/bin/tool-fs"
add_row "$REL/hypha-tool-sys"         "/bin/tool-sys"
add_row "$REL/hypha-tool-spawn"       "/bin/tool-spawn"
add_row "$REL/nc"                     "/bin/nc"
add_row "$REL/curl"                   "/bin/curl"
add_row "$REL/wget"                   "/bin/wget"
add_row "$REL/service-httpd"          "/bin/httpd"
add_row "$REL/mqtt"                   "/bin/mqtt"
add_row "$REL/posix-shim-test"        "/bin/posix-shim-test"
add_row "$REL/service-ai"             "/bin/ai"
add_row "$REL/ai-test"                "/bin/ai-test"
add_row "$(pwd)/models/tiny-llama-64.gguf" "/bin/ai-model.gguf"
add_row "$REL/input-test"             "/bin/input-test"
add_row "$REL/window-policy-probe"    "/bin/window-policy-probe"
if (( HAVE_GUI )); then
    table_args+=("/bin/viui-demo=$REL/viui-demo")
fi
add_row "$REL/app-https-demo"         "/bin/https-demo"
add_row "$REL/http-smoke"             "/bin/http-smoke"
add_row "$REL/cfi-test"               "/bin/cfi-test"
add_row "$REL/wx-test"                "/bin/wx-test"
add_row "$REL/vfs-test"               "/bin/vfs-test"
add_row "$REL/fixture-launcher"       "/bin/fixture-launcher"
add_row "$REL/hotswap-demo-v1"        "/bin/hotswap-demo-v1"
add_row "$REL/hotswap-demo-v2"        "/bin/hotswap-demo-v2"
# The recovery witness cells are VIFS1-only: the P2 table is capped at 64 rows and
# every path that launches them (init autoload, the authority's path route, the
# shell's foreground launch) resolves VIFS1.
add_row "$REL/tier2-smoke"            "/bin/tier2-smoke"
add_row "$REL/tier2-exploit"          "/bin/tier2-exploit"
add_row "$REL/backend-supervisor"     "/bin/backend-supervisor"
add_row "$REL/backend-worker"         "/bin/backend-worker"
add_row "$REL/ls"                     "/bin/ls"
add_row "$REL/cat"                    "/bin/cat"
add_row "$REL/echo"                   "/bin/echo"
add_row "$REL/ps"                     "/bin/ps"
add_row "$REL/kill"                   "/bin/kill"
add_row "$REL/shutdown"                   "/bin/shutdown"
add_row "$REL/free"                   "/bin/free"
add_row "$REL/hotswap"                "/bin/hotswap"
config_args=()
for row in "${table_args[@]:1}"; do
    config_args+=(--config-artifact "$row")
done
# `cellbox sh` opens an authenticated serial session owned by the input service;
# without `input` in the autoload plan the shell exits (NotFound) and no prompt appears.
"$PYTHON_BIN" tools/mkfat32.py \
    --config-features "${CELLOS_INIT_FEATURES:-input}" \
    --config-output-dir "$EMBED_DIR/boot-config" \
    "${config_args[@]}" "${kfs_args[@]}"

# Prove the layout rather than trusting the exit code: mkfat32.py exits 0 for an
# image whose destination paths went astray, and a missing /POLICY.BIN degrades
# silently to the dev-permissive branch (an image that looks provisioned and
# enforces nothing).
"$PYTHON_BIN" tools/inspect_fat.py "$KFS" > "$KFS_TMP/fat-layout.txt"
if ! grep -q -- '--- /bin ---' "$KFS_TMP/fat-layout.txt" ||
   ! grep -q -- "LFN 'vfs'" "$KFS_TMP/fat-layout.txt" ||
   ! grep -q -- "LFN 'cellbox'" "$KFS_TMP/fat-layout.txt" ||
   ! grep -q -- "LFN 'bench-probe'" "$KFS_TMP/fat-layout.txt"; then
    echo "FAIL: kernel_fs.img lacks a required bootstrap cell" >&2
    cat "$KFS_TMP/fat-layout.txt" >&2
    exit 1
fi
assert_policy_in_image "$KFS_TMP/fat-layout.txt"
# verify_row covers P2 table rows only; /bin/python is VIFS1-resident, so its
# bytes are read back from the image and must be the ELF signed above.
if [[ -f "$REL/python" ]]; then
    "$PYTHON_BIN" - "$KFS" "$REL/python" <<'PY' || exit 1
import hashlib, importlib.util, sys
spec = importlib.util.spec_from_file_location("bootcfg", "scripts/generate-boot-config.py")
reader = importlib.util.module_from_spec(spec); spec.loader.exec_module(reader)
image, elf = sys.argv[1], sys.argv[2]
got = reader.image_files(image, wanted={"/bin/python"}).get("/bin/python")
want = open(elf, "rb").read()
if got is None or hashlib.sha256(got).digest() != hashlib.sha256(want).digest():
    sys.exit("FAIL: VIFS1 /bin/python is not the signed python ELF")
print(f"==> VIFS1 /bin/python verified ({len(want)} bytes)")
PY
fi

# ── 5. Kernel (embeds VIFS1 via include_bytes!) ───────────────────────────────
# EMBEDDED_OVERRIDE points the build script at our staging dir. The copies below
# keep kernel/src/embedded/{init,kernel_fs.img} current for the RV64
# scripts/qemu-*.sh lanes that embed or inspect that pair, so a stale init there
# never boots an init the kernel's launch profile refuses.
echo "==> building kernel (PIC, VIFS1 embedded; extra features: ${CELLOS_KERNEL_FEATURES:-none})"
cp "$REL/app-init" "$EMBED_DIR/init"
# CELLOS_KERNEL_FEATURES (default empty) adds measurement-only kernel features,
# e.g. `bench-counters` for the Phase 03 hotswap latency milestones. Such a
# kernel lands on the production path: rebuild without it afterwards.
KERNEL_FEATURE_ARGS=()
if [[ -n "${CELLOS_KERNEL_FEATURES:-}" ]]; then
    KERNEL_FEATURE_ARGS=(--features "$CELLOS_KERNEL_FEATURES")
fi
RUSTFLAGS="-C relocation-model=pic" EMBEDDED_OVERRIDE="$EMBED_DIR" \
    cargo build --release -p cellos-kernel --target "$TARGET" -Z build-std=core,alloc \
    "${KERNEL_FEATURE_ARGS[@]}"

# A concurrent test-hooks build clobbers the production kernel path. Both
# build-test-hooks-ci.sh and build-aarch64-test-hooks-ci.sh build the test-hooks
# kernel at $REL/cellos-kernel and only THEN copy it to `cellos-kernel-test-hooks`,
# and lanes that shell out to them (build-native-domain-test-ci.sh,
# qemu-native-domain-test.sh) inherit the clobber. The integration lanes boot
# $REL/cellos-kernel, so a clobber makes them fail on phantom causes: the
# test-hooks VIFS1 carries the test-hooks /bin/vfs, whose FAT /bin mount fails
# against a production disk, so every cell-store cell becomes "command not found".
# Catching it here costs nothing; booting it costs an hour of misdirected debugging.
if [[ -f "$REL/cellos-kernel-test-hooks" ]] && cmp -s "$REL/cellos-kernel" "$REL/cellos-kernel-test-hooks"; then
    echo "FAIL: $REL/cellos-kernel is byte-identical to cellos-kernel-test-hooks — the" >&2
    echo "      TEST-HOOKS kernel is sitting on the production path. Re-run once no" >&2
    echo "      build-*-test-hooks-ci.sh lane is running." >&2
    exit 1
fi

INIT_STATE="unchanged"
if ! cmp -s "$EMBED_DIR/init" kernel/src/embedded/init; then
    INIT_STATE="updated"
fi
# Gitignored build outputs only: absent from a fresh checkout.
mkdir -p kernel/src/embedded
cp "$KFS" kernel/src/embedded/kernel_fs.img
cp "$EMBED_DIR/init" kernel/src/embedded/init

# ── 6. disk_v3.img ───────────────────────────────────────────────────────────
# MBR layout (tools/write-mbr.py, kernel/src/loader/disk_layout.rs):
#   P1 FAT32 @2048+524288 · P2 cell table @526336+73664 · P3 snapshot @600000
#   P4 CellosFS @800000 · P5 CellosFS @931072 · P6 FAT cell-store @1062144 +65536
echo "==> assembling $DISK"
DISK_SECTORS=1127680                       # P6 end: 1062144 + 65536
CELLSTORE_BASE_LBA=1062144                 # MUST match abi::disk::PART_CELLSTORE_BASE_LBA
CELLSTORE_SECTORS=65536                    # MUST match abi::disk::PART_CELLSTORE_SECTORS

# Keep operator runtime overrides across disk recreation; even empty/invalid
# files remain authoritative for init rather than silently becoming defaults.
"$PYTHON_BIN" scripts/generate-boot-config.py --preserve-persistent "$DISK" \
    --output-dir "$EMBED_DIR/boot-config"
NEW_DISK="$DISK.new"
rm -f "$NEW_DISK"
truncate -s $((DISK_SECTORS * 512)) "$NEW_DISK"
"$PYTHON_BIN" tools/write-mbr.py "$NEW_DISK"
"$PYTHON_BIN" tools/mkfat32_inplace.py --config-dir "$EMBED_DIR/boot-config" \
    "$NEW_DISK" 524288 2048

# P2 bootstrap table. Paths and order mirror gen_disk.ps1's $table_args; the
# presence guards are what make a partially-built target/ still produce a bootable
# disk (as gen_disk.ps1 does), while the required artifacts above stop the
# dangerous cases.

"$PYTHON_BIN" tools/write-cell-table.py "${table_args[@]}"

# P6: standalone FAT volume with every cell at the FAT root by basename, written
# into the constant-addressed window. VFS's /bin BinOverlay reads it after a VIFS1
# miss, so the raw P2 table can be retired later without losing reachability.
echo "==> assembling P6 FAT cell-store (LBA $CELLSTORE_BASE_LBA)"
CELLSTORE="$KFS_TMP/cell_store.img"
store_args=("$CELLSTORE")
for row in "${table_args[@]:1}"; do
    src="${row#*=}"
    name="${row%%=*}"
    store_args+=("$src" "/${name#/bin/}")
done
"$PYTHON_BIN" tools/mkfat32.py --sectors "$CELLSTORE_SECTORS" "${store_args[@]}"

store_bytes=$(stat -c%s "$CELLSTORE")
if (( store_bytes > CELLSTORE_SECTORS * 512 )); then
    echo "FAIL: cell_store.img ($((store_bytes / 1024 / 1024)) MB) exceeds the $((CELLSTORE_SECTORS / 2048)) MB P6 window" >&2
    exit 1
fi
dd if="$CELLSTORE" of="$NEW_DISK" bs=512 seek="$CELLSTORE_BASE_LBA" conv=notrunc status=none
bash tools/cellos-fs-provision/provision.sh "$NEW_DISK" fresh-blank

# ── 7. Verify the disk, then publish it ──────────────────────────────────────
# Capture the listing once: `read-cell-table.py | grep -q` would SIGPIPE the
# producer, and with `set -o pipefail` that non-zero status reads as a missing
# cell. Grepping a file keeps the exit status about the match.
"$PYTHON_BIN" tools/read-cell-table.py "$NEW_DISK" > "$KFS_TMP/cell-table.txt"
cat "$KFS_TMP/cell-table.txt"

expected_rows=$(( ${#table_args[@]} - 1 ))
actual_rows=$(sed -n '1s/^Cell table: \([0-9]*\) entries$/\1/p' "$KFS_TMP/cell-table.txt")
if [[ "$expected_rows" != "$actual_rows" ]]; then
    echo "FAIL: cell table has $actual_rows entries, expected $expected_rows" >&2
    exit 1
fi

# The lane-critical cells must be present AND be the binaries signed above (a
# presence-only check would pass for a stale table).
verify_row() {
    local path=$1 src=$2
    if ! grep -qF -- "$path" "$KFS_TMP/cell-table.txt"; then
        echo "FAIL: $path is missing from the cell table" >&2
        exit 1
    fi
    local on_disk source
    on_disk=$("$PYTHON_BIN" - "$NEW_DISK" "$path" <<'PY'
import struct, sys
SECTOR=512; BASE=526_336; MAGIC=0x5649_4F53_5F43_454C; LEN=64
import hashlib
disk, want = sys.argv[1], sys.argv[2]
with open(disk, "rb") as f:
    f.seek(BASE * SECTOR)
    magic, count = struct.unpack_from("<QI", f.read(512))
    assert magic == MAGIC, "bad cell-table magic"
    for _ in range(count):
        e = f.read(512)
        p = e[:LEN].split(b"\x00", 1)[0].decode()
        lba, size = struct.unpack_from("<QQ", e, LEN)
        if p == want:
            f.seek(lba * SECTOR)
            print(hashlib.sha256(f.read(size)).hexdigest())
            sys.exit(0)
sys.exit(f"{want} not in table")
PY
)
    source=$(sha256sum "$src" | cut -d' ' -f1)
    if [[ "$on_disk" != "$source" ]]; then
        echo "FAIL: $path on disk is not $src (stale cell in the table)" >&2
        exit 1
    fi
}
verify_row "/bin/vfs"        "$REL/service-vfs"
verify_row "/bin/vfs-test"   "$REL/vfs-test"
verify_row "/bin/fixture-launcher" "$REL/fixture-launcher"
if (( HAVE_GUI )); then
    verify_row "/bin/activator"  "$REL/service-activator"
fi
verify_row "/bin/tier2-smoke" "$REL/tier2-smoke"
verify_row "/bin/tier2-exploit" "$REL/tier2-exploit"
verify_row "/bin/posix-shim-test" "$REL/posix-shim-test"
verify_row "/bin/bench"      "$REL/bench"

rm -rf "$KFS_TMP"
mv -f "$NEW_DISK" "$DISK"

if (( ${#FAILED_OPTIONAL[@]} > 0 )); then
    echo "WARN: ${#FAILED_OPTIONAL[@]} optional cell(s) omitted: ${FAILED_OPTIONAL[*]}" >&2
fi

cat <<EOF

==> done
    disk:    $DISK  ($(stat -c%s "$DISK") bytes, sha256 $(sha256sum "$DISK" | cut -c1-16))
    kernel:  target/$TARGET/release/cellos-kernel
             sha256 $(sha256sum "target/$TARGET/release/cellos-kernel" | cut -c1-16) — the lanes boot this path, so
             re-check it if another lane builds a test-hooks kernel concurrently
    VIFS1:   kernel/src/embedded/kernel_fs.img  (sha256 $(sha256sum kernel/src/embedded/kernel_fs.img | cut -c1-16))
    init:    kernel/src/embedded/init  ($INIT_STATE)

Run the RV64 integration lanes with:
    CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu cargo test \\
        --manifest-path tests/integration/Cargo.toml --test launch-profile -- --test-threads=1
    CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu cargo test \\
        --manifest-path tests/integration/Cargo.toml --test tier2-fault-isolation -- --test-threads=1
EOF
