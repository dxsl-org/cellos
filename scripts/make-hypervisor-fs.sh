#!/usr/bin/env bash
# Build a hypervisor-specific kernel_fs.img that embeds Alpine Linux artifacts.
#
# The ViCell hypervisor cell reads /vmlinuz and /initrd.gz from VIFS1 (the kernel's
# embedded FAT image).  This script:
#   1. Fetches Alpine aarch64 netboot artifacts (via fetch-alpine-artifacts.sh).
#   2. Builds the aarch64 cells (including service-hypervisor).
#   3. Creates kernel/src/embedded-hv/kernel_fs.img with:
#        - Regular boot cells (init, cellbox, vfs, config) from existing embedded img
#        - /vmlinuz   (Alpine vmlinuz-virt)
#        - /initrd.gz (Alpine initramfs-virt plus the guest profile's rdinit,
#          /bin/pi-guest-init, and the ext4 modules it loads from modloop-virt)
#   4. Prints the EMBEDDED_OVERRIDE instruction for the kernel build.
#
# After running this script, rebuild the kernel with:
#   RUSTFLAGS="-C relocation-model=pic" \
#   EMBEDDED_OVERRIDE="kernel/src/embedded-hv" \
#   cargo build --release -p cellos-kernel --target aarch64-unknown-none-softfloat
#
# Usage: bash scripts/make-hypervisor-fs.sh [--skip-fetch] [--gpu-test]

set -euo pipefail

SKIP_FETCH=0
GPU_TEST=0
for arg in "$@"; do
    case "$arg" in
        --skip-fetch) SKIP_FETCH=1 ;;
        --gpu-test) GPU_TEST=1 ;;
        *) echo "ERROR: unknown argument: $arg" >&2; exit 1 ;;
    esac
done
TARGET="aarch64-unknown-none-softfloat"
PROFILE="release"
BIN_DIR="target/$TARGET/$PROFILE"
ALPINE_CACHE=".alpine-cache"
EMBEDDED_SRC="kernel/src/embedded-aarch64"
EMBEDDED_HV="kernel/src/embedded-hv"
STAGING=$(mktemp -d)

cleanup() { rm -rf "$STAGING"; }
trap cleanup EXIT

# ── Step 1: Fetch Alpine artifacts ──────────────────────────────────────────
if [[ "$SKIP_FETCH" -eq 0 ]]; then
    echo "[make-hv-fs] Fetching Alpine artifacts..."
    bash scripts/fetch-alpine-artifacts.sh "$ALPINE_CACHE"
fi

if [[ ! -f "$ALPINE_CACHE/vmlinuz-virt" || ! -f "$ALPINE_CACHE/initramfs-virt" ]]; then
    echo "ERROR: Alpine artifacts missing from $ALPINE_CACHE/" >&2
    echo "  Run: bash scripts/fetch-alpine-artifacts.sh" >&2
    exit 1
fi

# ── Step 2: Build aarch64 cells (including service-hypervisor) ──────────────
# RUSTFLAGS replaces target rustflags, so keep every AArch64 codegen requirement
# together. Bindgen needs a Clang-compatible triple because Rust's "softfloat"
# suffix is not accepted by Clang.
REPO_ROOT_WIN=$(pwd -W 2>/dev/null || pwd)
export RUSTFLAGS="-C relocation-model=pic -C target-feature=+bti,+paca,+pacg"
export CC_aarch64_unknown_none_softfloat="${CC_aarch64_unknown_none_softfloat:-C:/Program Files/LLVM/bin/clang.exe}"
export CFLAGS_aarch64_unknown_none_softfloat="${CFLAGS_aarch64_unknown_none_softfloat:---target=aarch64-unknown-none-elf -ffreestanding -mgeneral-regs-only -DLFS_NO_INTRINSICS -I${REPO_ROOT_WIN}/third_party/freestanding-include}"
export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat="${BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat:---target=aarch64-unknown-none-elf -I${REPO_ROOT_WIN}/third_party/freestanding-include}"
if [[ -z "${LIBCLANG_PATH:-}" ]]; then
    VS_LLVM="C:/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/Llvm/x64/bin"
    [[ -f "$VS_LLVM/libclang.dll" ]] && export LIBCLANG_PATH="$VS_LLVM"
fi
echo "[make-hv-fs] Building aarch64 cells (service-hypervisor + core cells)..."
# These images exist to exercise the hypervisor, so the VM is preloaded
# (`hv-autostart`). Cellos itself defaults to the other shape: prompt first, guest
# on demand (`hv`), which is what `make-hypervisor-fs-rpi3.sh` builds unless it is
# asked for `--autostart`.
INIT_FEATURES="--features app-init/input,app-init/ui,app-init/ai,app-init/supervisor,app-init/tier3,app-init/tier3-autostart"
if [[ -n "${HV_INIT_MIN:-}" ]]; then
    INIT_FEATURES="--features app-init/input,app-init/tier3,app-init/tier3-autostart"
fi

cargo build --release \
    --target "$TARGET" \
    --no-default-features \
    -p service-vfs

cargo build --release \
    --target "$TARGET" \
    $INIT_FEATURES \
    -p app-init -p app-cellbox -p service-config \
    -p service-net -p service-input -p supervisor \
    -p driver-virtio-blk -p driver-virtio-gpu -p service-hypervisor

# The compositor is a member of the graphical-stack workspace (gui/Cargo.toml, the
# gui/ submodule). A CLI-only clone has none; the image loop below skips the cell.
if [[ -f gui/Cargo.toml ]]; then
    cargo build --release --target "$TARGET" --manifest-path gui/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}" -p service-compositor
else
    echo "[make-hv-fs] gui/ submodule absent: no /bin/compositor in this image"
fi

# shellcheck source=scripts/lib-sign-cells.sh
source "$(dirname "$0")/lib-sign-cells.sh"
echo "[make-hv-fs] Signing aarch64 cells..."
SIGN_TARGETS=()
for b in app-init cellbox service-vfs service-config service-net service-input service-compositor supervisor driver-virtio-blk driver-virtio-gpu hypervisor; do
    if [[ -f "$BIN_DIR/$b" ]]; then
        SIGN_TARGETS+=("$BIN_DIR/$b")
    fi
done
sign_cells "${SIGN_TARGETS[@]}"

# ── Step 3: Build hypervisor kernel_fs.img ──────────────────────────────────
mkdir -p "$EMBEDDED_HV"

echo "[make-hv-fs] Building hypervisor kernel_fs.img..."

# Collect args for mkfat32.py: (src, dst) pairs
MKFAT_ARGS=()

# Copy embedded cells from existing aarch64 embedded dir or fresh build.
# Bootstrap lookup expects the standard VIFS1 layout (/bin/<cell>) — cells at
# the FAT root are invisible to it ("bootstrap /bin/cellbox not in VIFS1").
for cell in init cellbox vfs config net input compositor supervisor block virtio-gpu; do
    src="$BIN_DIR/app-$cell"
    [[ ! -f "$src" ]] && src="$BIN_DIR/service-$cell"
    # The app-cellbox package builds the binary `cellbox` (its [[bin]] name).
    [[ "$cell" == "cellbox" ]] && src="$BIN_DIR/cellbox"
    [[ "$cell" == "supervisor" ]] && src="$BIN_DIR/supervisor"
    [[ "$cell" == "block" ]] && src="$BIN_DIR/driver-virtio-blk"
    [[ "$cell" == "virtio-gpu" ]] && src="$BIN_DIR/driver-virtio-gpu"
    [[ ! -f "$src" ]] && src="$EMBEDDED_SRC/$cell"
    if [[ -f "$src" ]]; then
        echo "  /bin/$cell <- $src"
        MKFAT_ARGS+=("$src" "bin/$cell")
    else
        echo "  WARNING: $cell not found — skipping"
    fi
done

# Hypervisor and block-driver cells MUST ride in VIFS1. The block driver has to
# start before VFS can mount the external FAT disk containing guest_disk.img;
# the hypervisor itself must remain reachable even if that mount fails.
if [[ -f "$BIN_DIR/hypervisor" ]]; then
    echo "  /bin/hypervisor <- $BIN_DIR/hypervisor"
    MKFAT_ARGS+=("$BIN_DIR/hypervisor" "bin/hypervisor")
else
    echo "ERROR: $BIN_DIR/hypervisor not built — the smoke test cannot pass without it" >&2
    exit 1
fi

PYTHON_BIN="${PYTHON_BIN:-}"
if [[ -z "$PYTHON_BIN" ]]; then
    if command -v python3 >/dev/null 2>&1 && python3 -c 'import sys' >/dev/null 2>&1; then
        PYTHON_BIN=python3
    else
        PYTHON_BIN=python
    fi
fi

# Alpine kernel and initrd (FAT16 paths are uppercased by the kernel; store as-is).
VMLINUZ="$ALPINE_CACHE/vmlinuz-virt"
if [[ "$GPU_TEST" -eq 1 ]]; then
    bash scripts/prepare-tier3b-gpu-initramfs.sh "$ALPINE_CACHE"
    INITRD="$ALPINE_CACHE/initramfs-tier3b-gpu"
elif [[ -n "${INITRD_OVERRIDE:-}" ]]; then
    INITRD="$INITRD_OVERRIDE"
else
    # The guest profile (boot_arm_profile.rs RDINIT) boots `rdinit=/bin/pi-guest-init`,
    # which the stock initramfs-virt lacks: the guest would panic with "Unable to
    # mount root fs". Pack the same init and ext4 modules the Pi persistent
    # profile uses; the repack is deterministic (fixed inode order, gzip mtime 0).
    [[ -s "$ALPINE_CACHE/modloop-virt" ]] || {
        echo "ERROR: guest init needs Alpine modloop-virt for ext4: $ALPINE_CACHE/modloop-virt" >&2
        echo "  Run: bash scripts/fetch-alpine-artifacts.sh" >&2
        exit 1
    }
    command -v unsquashfs >/dev/null || {
        echo "ERROR: packing the guest init needs unsquashfs (squashfs-tools)" >&2
        exit 1
    }
    INITRD="$STAGING/initrd-hv-guest.gz"
    "$PYTHON_BIN" tools/prepare-guest-initramfs.py \
        "$ALPINE_CACHE/initramfs-virt" "$ALPINE_CACHE/modloop-virt" \
        scripts/pi-guest-init "$INITRD"
fi

# Alpine ≥3.20 ships vmlinuz-virt as an EFI zboot wrapper ("MZ" + "zimg" +
# gzip payload), NOT the raw ARM64 Image the VMM boot protocol needs (magic
# "ARM\x64" at 0x38). Extract the gzip payload (u32-LE offset at 0x08, size at
# 0x0C) into a raw Image. The initrd stays gzipped — Linux inflates initramfs
# itself; nobody inflates the kernel for us at this boot level.
if [[ "$(dd if="$VMLINUZ" bs=1 skip=4 count=4 2>/dev/null)" == "zimg" ]]; then
    IMAGE="$ALPINE_CACHE/Image-virt"
    if [[ ! -f "$IMAGE" || "$VMLINUZ" -nt "$IMAGE" ]]; then
        echo "[make-hv-fs] vmlinuz-virt is EFI zboot — extracting raw ARM64 Image..."
        off=$(od -An -tu4 -j8 -N4 "$VMLINUZ" | tr -d ' ')
        size=$(od -An -tu4 -j12 -N4 "$VMLINUZ" | tr -d ' ')
        tail -c +$((off + 1)) "$VMLINUZ" | head -c "$size" | gunzip > "$IMAGE"
    fi
    if [[ "$(dd if="$IMAGE" bs=1 skip=56 count=4 2>/dev/null)" != $'ARMd' ]]; then
        echo "ERROR: extracted Image lacks the ARM64 magic — zboot layout changed?" >&2
        exit 1
    fi
    VMLINUZ="$IMAGE"
fi

echo "  /vmlinuz   <- $VMLINUZ ($(du -sh "$VMLINUZ" | cut -f1))"
MKFAT_ARGS+=("$VMLINUZ" "vmlinuz")

echo "  /initrd.gz <- $INITRD ($(du -sh "$INITRD" | cut -f1))"
MKFAT_ARGS+=("$INITRD" "initrd.gz")

# Signed operator policy. Without /POLICY.BIN the kernel takes the `Absent` branch,
# which is dev-permissive: the whole policy layer runs and changes nothing. Destination
# has no leading slash, matching the bin/<cell> entries above — Git Bash rewrites a
# leading-slash argument into a Windows path before Python sees it.
# shellcheck source=scripts/lib-bake-policy.sh
source scripts/lib-bake-policy.sh
POLICY_TMP=$(mktemp -d "target/hv-policy-tmp.XXXXXX")
trap 'rm -rf "$STAGING" "$POLICY_TMP"' EXIT
bake_policy "$POLICY_TMP/POLICY.BIN"
echo "  /POLICY.BIN <- signed operator policy"
MKFAT_ARGS+=("$POLICY_TMP/POLICY.BIN" "POLICY.BIN")

"$PYTHON_BIN" tools/mkfat32.py \
    --config-features "${INIT_FEATURES#--features }" \
    --config-output-dir "$EMBEDDED_HV/boot-config" \
    "$EMBEDDED_HV/kernel_fs.img" "${MKFAT_ARGS[@]}"

# Prove the layout rather than trusting the exit code: mkfat32 exits 0 for an image
# whose destinations were mangled, and a missing /POLICY.BIN degrades silently.
"$PYTHON_BIN" tools/inspect_fat.py "$EMBEDDED_HV/kernel_fs.img" > "$POLICY_TMP/fat-layout.txt"
assert_policy_in_image "$POLICY_TMP/fat-layout.txt" || exit 1

# INIT_ELF (include_bytes! in kernel main.rs) is embedded separately from
# kernel_fs.img — the EMBEDDED_OVERRIDE dir must also carry the init binary.
cp "$BIN_DIR/app-init" "$EMBEDDED_HV/init"
echo "[make-hv-fs] init <- $BIN_DIR/app-init"

echo ""
echo "[make-hv-fs] kernel_fs.img created at $EMBEDDED_HV/kernel_fs.img"
ls -lh "$EMBEDDED_HV/kernel_fs.img"
echo ""
echo "Next — build the hypervisor kernel:"
echo "  export RUSTFLAGS='-C relocation-model=pic -C target-feature=+bti,+paca,+pacg'"
echo "  export EMBEDDED_OVERRIDE='$EMBEDDED_HV'"
echo "  cargo build --release -p cellos-kernel --features qemu-virt-1g --target $TARGET"
echo "  unset RUSTFLAGS EMBEDDED_OVERRIDE"
echo ""
echo "Then build the hypervisor disk:"
echo "  bash scripts/format-disk-hv-arm.sh"
