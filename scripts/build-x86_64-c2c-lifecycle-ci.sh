#!/usr/bin/env bash
# Build an isolated x86_64 QEMU C2C consumer image. The default workload is
# `bench local-service-lifecycle`; C2C_WORKLOAD=render packages the 3D renderer.
#
# WHAT IT PRODUCES
#   target/x86-c2c-${WORKLOAD}/x86_64-unknown-none/release/cellos-kernel
#   target/x86-c2c-${WORKLOAD}-embedded/{init,kernel_fs.img}
#   build/vicell-x86-c2c-${WORKLOAD}.iso
#
# WHY IT IS ITS OWN LANE
#   * the committed `kernel/src/embedded-x86_64/**` artifact every other x86 lane
#     ships is never written: the ramdisk goes to an override directory
#     (`EMBEDDED_OVERRIDE`), the kernel and cells to an isolated
#     `CARGO_TARGET_DIR`, and the ISO to its own root;
#   * it packages only the selected consumer cells (bench/bench-probe or
#     c2c-render plus trusted/domain workers), not unrelated application fixtures;
#   * it is a **production-feature** kernel (no `test-hooks`). Consumer spawn
#     authority is restricted by exact launch edges. The render workload also
#     bakes the signed operator policy; the default lifecycle image is unchanged.
#   * X86_KERNEL_FEATURES (default empty) adds measurement-only kernel features,
#     e.g. `bench-counters`; the test-hooks refusal below still applies.
#
# WHAT IT DOES NOT CHANGE
#   No public ABI, no syscall, no kernel source, no cell source. It only adds
#   cells to an image. The witness proves current behaviour; it fixes nothing.
#
# Bash only.

set -euo pipefail

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

PYTHON_BIN="${PYTHON_BIN:-python3}"
TARGET="x86_64-unknown-none"
WORKLOAD="${C2C_WORKLOAD:-lifecycle}"
case "$WORKLOAD" in
    lifecycle)
        WORKLOAD_PACKAGE="app-bench"
        # bench-peer-t2 is the Tier-2 (private-root domain) echo peer of
        # `bench`'s ipc_send_recv_domain scenario.
        WORKLOAD_CELLS=(bench bench-probe bench-peer-t2)
        # `bench nonreceiving-client` needs the supervisor, config and
        # compositor running. The boot config launches them for the
        # `supervisor`, `ai` (config; /bin/ai is not packaged) and `ui` features.
        SERVICE_PACKAGES=(supervisor service-compositor)
        SERVICE_CELLS=(supervisor:/bin/supervisor service-compositor:/bin/compositor)
        CONFIG_FEATURES="input,supervisor,ai,ui"
        ;;
    render)
        WORKLOAD_PACKAGE="app-c2c-render"
        WORKLOAD_CELLS=(c2c-render c2c-render-worker c2c-render-domain-worker)
        SERVICE_PACKAGES=()
        SERVICE_CELLS=()
        CONFIG_FEATURES="input"
        ;;
    *)
        echo "FAIL: unknown C2C_WORKLOAD=$WORKLOAD (expected lifecycle or render)" >&2
        exit 1
        ;;
esac
TARGET_DIR="target/x86-c2c-$WORKLOAD"
REL="$TARGET_DIR/$TARGET/release"
TH_DIR="target/x86-c2c-$WORKLOAD-embedded"
ISO_OUT="build/vicell-x86-c2c-$WORKLOAD.iso"
ISO_ROOT="build/x86-c2c-$WORKLOAD-iso-root"
KERNEL="$REL/cellos-kernel"
X86_KERNEL_FEATURES="${X86_KERNEL_FEATURES:-}"
KERNEL_FEATURE_ARGS=()
if [[ -n "$X86_KERNEL_FEATURES" ]]; then
    KERNEL_FEATURE_ARGS=(--features "$X86_KERNEL_FEATURES")
fi

export CARGO_TARGET_DIR="$TARGET_DIR"
# x86_64 CELLS build with relocation-model=pic (the kernel profile in
# .cargo/config.toml keeps relocation-model=static). Freestanding CFLAGS keep host
# builtins out of the bare-metal link — byte-for-byte the CI x86 cell build.
export CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="-C relocation-model=pic"
export CC_x86_64_unknown_none="${CC_x86_64_unknown_none:-cc}"
export CFLAGS_x86_64_unknown_none="${CFLAGS_x86_64_unknown_none:--ffreestanding -fno-stack-protector -mno-red-zone -mno-sse -mno-mmx -DLFS_NO_INTRINSICS -I$REPO_ROOT/third_party/freestanding-include}"
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_none="${BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_none:---target=x86_64-linux-gnu}"

mkdir -p "$TH_DIR"
# Invalidate every final/staged output before invoking Cargo: a failed rebuild must
# never leave a bootable kernel or ISO embedding the previous run's cells.
rm -f "$TH_DIR/kernel_fs.img" "$TH_DIR/init" "$KERNEL" "$ISO_OUT"

echo "==> Building base cells (init, shell, vfs, config, platform, drivers, sys tools)..."
cargo build --release --target "$TARGET" -Z build-std=core,alloc -p app-init
cargo build --release --target "$TARGET" -Z build-std=core,alloc \
    -p app-cellbox -p service-vfs -p service-machine-pin -p service-config -p service-input -p service-platform
cargo build --release --target "$TARGET" -Z build-std=core,alloc \
    -p driver-nvme -p driver-e1000 -p app-sys-tools

echo "==> Building the $WORKLOAD workload cells..."
cargo build --release --target "$TARGET" -Z build-std=core,alloc -p "$WORKLOAD_PACKAGE"
for package in "${SERVICE_PACKAGES[@]}"; do
    # The compositor is a member of the graphical-stack workspace (gui/Cargo.toml),
    # built into the same target directory.
    workspace=()
    if [[ "$package" == service-compositor ]]; then
        # `bench nonreceiving-client` needs a live compositor: refuse a CLI-only clone
        # rather than fail later inside cargo.
        [[ -f gui/Cargo.toml ]] || {
            echo "FAIL: C2C_WORKLOAD=$WORKLOAD needs the gui/ submodule (git submodule update --init gui)" >&2
            exit 1
        }
        workspace=(--manifest-path gui/Cargo.toml --target-dir "$CARGO_TARGET_DIR")
    fi
    cargo build --release --target "$TARGET" -Z build-std=core,alloc "${workspace[@]}" -p "$package"
done

CELL_BINARIES=(
    "$REL/cellbox"
    "$REL/service-vfs"
    "$REL/service-machine-pin"
    "$REL/service-config"
    "$REL/service-input"
    "$REL/platform"
    "$REL/driver-nvme"
    "$REL/driver-e1000"
    "$REL/ls"
    "$REL/cat"
    "$REL/echo"
    "$REL/ps"
)
CELL_IMAGE_PATHS=(
    /bin/cellbox
    /bin/vfs
    /bin/machine-pin
    /bin/config
    /bin/input
    /bin/platform
    /bin/nvme
    /bin/e1000
    /bin/ls
    /bin/cat
    /bin/echo
    /bin/ps
)
for cell in "${WORKLOAD_CELLS[@]}"; do
    CELL_BINARIES+=("$REL/$cell")
    CELL_IMAGE_PATHS+=("/bin/$cell")
done
for entry in "${SERVICE_CELLS[@]}"; do
    CELL_BINARIES+=("$REL/${entry%%:*}")
    CELL_IMAGE_PATHS+=("${entry#*:}")
done

echo "==> Verifying ${#CELL_BINARIES[@]} cell binaries..."
FAT_CELL_ARGS=()
for index in "${!CELL_BINARIES[@]}"; do
    if [[ ! -s "${CELL_BINARIES[$index]}" ]]; then
        echo "FAIL: expected nonempty cell binary not found: ${CELL_BINARIES[$index]}" >&2
        exit 1
    fi
    FAT_CELL_ARGS+=("${CELL_BINARIES[$index]}" "${CELL_IMAGE_PATHS[$index]}")
done

# The witness spawns `/bin/bench-probe` (and the Tier-2 `/bin/bench-peer-t2`)
# from `/bin/bench`, so the peer paths are load-bearing: assert they are the
# strings the scenarios actually use.
if [[ "$WORKLOAD" == lifecycle ]]; then
    for peer in /bin/bench-probe /bin/bench-peer-t2; do
        if ! grep -qa -- "$peer" "$REL/bench"; then
            echo "FAIL: $REL/bench does not carry the $peer spawn path" >&2
            exit 1
        fi
    done
fi

# shellcheck source=scripts/lib-sign-cells.sh
source scripts/lib-sign-cells.sh

echo "==> Signing cells + init (F1/F5) with the dev key..."
# Test images trust the dev key: it signs every cell, cellbox included.
sign_cells "${CELL_BINARIES[@]}" "$REL/app-init"

if [[ "$WORKLOAD" == render ]]; then
    echo "==> Baking signed operator policy for the render consumer..."
    "$PYTHON_BIN" scripts/sign-policy.py --out "$TH_DIR/POLICY.BIN"
    FAT_CELL_ARGS+=("$TH_DIR/POLICY.BIN" /POLICY.BIN)
fi

echo "==> Assembling kernel_fs.img (VIFS1 ramdisk)..."
# `cellbox sh` opens an authenticated serial session owned by the input
# service; without it the shell exits (NotFound) and no prompt appears.
"$PYTHON_BIN" tools/mkfat32.py --config-features "$CONFIG_FEATURES" "$TH_DIR/kernel_fs.img" "${FAT_CELL_ARGS[@]}"
if [[ ! -s "$TH_DIR/kernel_fs.img" ]]; then
    echo "FAIL: mkfat32.py did not produce a nonempty kernel_fs.img" >&2
    exit 1
fi

TMPDIR_KFS=$(mktemp -d)
trap 'rm -rf "$TMPDIR_KFS"' EXIT
"$PYTHON_BIN" tools/inspect_fat.py "$TH_DIR/kernel_fs.img" > "$TMPDIR_KFS/fat-layout.txt"
for image_name in "${WORKLOAD_CELLS[@]}"; do
    if ! grep -Fq -- "LFN '$image_name'" "$TMPDIR_KFS/fat-layout.txt"; then
        echo "FAIL: kernel_fs.img is missing /bin/$image_name:" >&2
        cat "$TMPDIR_KFS/fat-layout.txt" >&2
        exit 1
    fi
done
if [[ "$WORKLOAD" == render ]] && ! grep -Fq -- "SFN POLICY.BIN" "$TMPDIR_KFS/fat-layout.txt"; then
    echo "FAIL: render kernel_fs.img is missing root /POLICY.BIN" >&2
    exit 1
fi
echo "    kernel_fs.img: $(du -sh "$TH_DIR/kernel_fs.img" | cut -f1)"

# INIT_ELF is embedded separately from kernel_fs.img.
cp "$REL/app-init" "$TH_DIR/init"

echo "==> Building the production-feature kernel (no test-hooks; extra features: ${X86_KERNEL_FEATURES:-none})..."
# RUSTFLAGS carries the kernel profile: the target-config default is not applied
# to this package when RUSTFLAGS is set, so the two must agree.
EMBEDDED_OVERRIDE="$TH_DIR" \
RUSTFLAGS="-C code-model=kernel -C no-redzone=yes -Z cf-protection=full -C relocation-model=static" \
cargo build --release \
    -p cellos-kernel \
    --target "$TARGET" \
    -Z build-std=core,alloc \
    "${KERNEL_FEATURE_ARGS[@]}"

if [[ ! -s "$KERNEL" ]]; then
    echo "FAIL: kernel not produced at $KERNEL" >&2
    exit 1
fi

# Assert the posture structurally rather than by reading the command line: a
# test-hooks kernel boots a different cell set and would not be this witness.
if grep -qa "S22-X86-DOMAIN-LIVE" "$KERNEL"; then
    echo "FAIL: $KERNEL carries test-hooks fixtures — it is not a production image" >&2
    exit 1
fi

echo "==> Building the bootable ISO..."
X86_KERNEL="$KERNEL" X86_ISO_ROOT="$ISO_ROOT" \
    bash "$SCRIPT_DIR/x86/make-iso-ci.sh" "$ISO_OUT"

if [[ ! -s "$ISO_OUT" ]]; then
    echo "FAIL: ISO not produced at $ISO_OUT" >&2
    exit 1
fi

echo "X86_C2C_WORKLOAD=$WORKLOAD"
echo "X86_C2C_KERNEL_FEATURES=$X86_KERNEL_FEATURES"
echo "X86_C2C_LIFECYCLE_KERNEL=$KERNEL"
echo "X86_C2C_LIFECYCLE_EMBEDDED=$TH_DIR"
echo "X86_C2C_LIFECYCLE_ISO=$ISO_OUT"
echo "==> Done"
