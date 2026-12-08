#!/usr/bin/env bash
# Build the current Phase 04 boot set, VIFS1 ramdisk, kernel, and scratch disk.

set -euo pipefail

TARGET="${1:?usage: build-phase04-qemu-image.sh <target> [disk.img]}"
DISK_OUT="${2:-phase04-${TARGET}.img}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

case "$TARGET" in
  riscv64gc-unknown-none-elf)
    EMBEDDED="kernel/src/embedded"
    export CARGO_TARGET_RISCV64GC_UNKNOWN_NONE_ELF_RUSTFLAGS="-C relocation-model=pic"
    export CC_riscv64gc_unknown_none_elf="${CC_riscv64gc_unknown_none_elf:-riscv64-unknown-elf-gcc}"
    export CFLAGS_riscv64gc_unknown_none_elf="${CFLAGS_riscv64gc_unknown_none_elf:--march=rv64gc -mabi=lp64d -mcmodel=medany -ffreestanding -DLFS_NO_INTRINSICS -I$ROOT/third_party/freestanding-include}"
    ;;
  aarch64-unknown-none-softfloat)
    EMBEDDED="kernel/src/embedded-aarch64"
    export CARGO_TARGET_AARCH64_UNKNOWN_NONE_SOFTFLOAT_RUSTFLAGS="-C relocation-model=pic -C target-feature=+bti,+paca,+pacg"
    export CC_aarch64_unknown_none_softfloat="${CC_aarch64_unknown_none_softfloat:-clang}"
    export CFLAGS_aarch64_unknown_none_softfloat="${CFLAGS_aarch64_unknown_none_softfloat:---target=aarch64-unknown-none-elf -ffreestanding -mgeneral-regs-only -DLFS_NO_INTRINSICS -I$ROOT/third_party/freestanding-include}"
    export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat="${BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat:---target=aarch64-linux-gnu --sysroot=/usr/aarch64-linux-gnu}"
    ;;
  *)
    echo "FAIL: unsupported Phase 04 target: $TARGET" >&2
    exit 2
    ;;
esac

PACKAGES=(
  app-init app-cellbox service-platform service-vfs service-config
  driver-virtio-blk driver-virtio-net driver-virtio-gpu
  service-input service-net service-net-broker supervisor
  periph-demo sensor-demo spi-demo pwm-demo adc-demo can-demo robot-demo
)

PACKAGE_ARGS=()
for package in "${PACKAGES[@]}"; do
  PACKAGE_ARGS+=( -p "$package" )
done

echo "[phase04-image] building ${#PACKAGES[@]} cells for $TARGET"
cargo build --release --target "$TARGET" "${PACKAGE_ARGS[@]}"
# The compositor is a member of the graphical-stack workspace (gui/Cargo.toml, the
# gui/ submodule). A CLI-only clone has no gui/ and its image carries no compositor.
HAVE_GUI=0
if [[ -f gui/Cargo.toml ]]; then
  HAVE_GUI=1
  cargo build --release --target "$TARGET" --manifest-path gui/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}" -p service-compositor
else
  echo "[phase04-image] gui/ submodule absent: building a CLI-only image (no /bin/compositor)"
fi

REL="target/$TARGET/release"
PAIRS=(
  cellbox /bin/cellbox
  platform /bin/platform
  service-vfs /bin/vfs
  service-config /bin/config
  driver-virtio-blk /bin/block
  driver-virtio-net /bin/virtio-net
  driver-virtio-gpu /bin/virtio-gpu
  service-input /bin/input
  service-net /bin/net
  service-net-broker /bin/net-broker
  supervisor /bin/supervisor
  periph-demo /bin/periph-demo
  sensor-demo /bin/sensor-demo
  spi-demo /bin/spi-demo
  pwm-demo /bin/pwm-demo
  adc-demo /bin/adc-demo
  can-demo /bin/can-demo
  robot-demo /bin/robot-demo
)
if (( HAVE_GUI )); then
  PAIRS+=( service-compositor /bin/compositor )
fi

for ((index = 0; index < ${#PAIRS[@]}; index += 2)); do
  binary="${PAIRS[index]}"
  [[ -f "$REL/$binary" ]] || {
    echo "FAIL: required cell missing: $REL/$binary" >&2
    exit 1
  }
done
[[ -f "$REL/app-init" ]] || { echo "FAIL: app-init missing" >&2; exit 1; }

# shellcheck source=scripts/lib-sign-cells.sh
source scripts/lib-sign-cells.sh
CELLS_TO_SIGN=("$REL/app-init")
for ((index = 0; index < ${#PAIRS[@]}; index += 2)); do
  CELLS_TO_SIGN+=("$REL/${PAIRS[index]}")
done
sign_cells "${CELLS_TO_SIGN[@]}"

mkdir -p "$EMBEDDED"
cp "$REL/app-init" "$EMBEDDED/init"
TEMP_DIR="$(mktemp -d)"
trap 'rm -rf -- "$TEMP_DIR"' EXIT
python3 scripts/sign-policy.py --out "$TEMP_DIR/POLICY.BIN" >/dev/null
printf 'Cellos-Phase04\n' > "$TEMP_DIR/hostname"

IMAGE_ARGS=( "$EMBEDDED/kernel_fs.img" )
for ((index = 0; index < ${#PAIRS[@]}; index += 2)); do
  IMAGE_ARGS+=( "$REL/${PAIRS[index]}" "${PAIRS[index + 1]}" )
done
IMAGE_ARGS+=( "$TEMP_DIR/POLICY.BIN" /POLICY.BIN )
python3 tools/mkfat32.py "${IMAGE_ARGS[@]}"

LAYOUT="$TEMP_DIR/layout.txt"
python3 tools/inspect_fat.py "$EMBEDDED/kernel_fs.img" > "$LAYOUT"
for required in "LFN 'block'" "LFN 'input'" "LFN 'virtio-gpu'" "SFN POLICY.BIN"; do
  grep -q -- "$required" "$LAYOUT" || {
    echo "FAIL: VIFS1 missing $required" >&2
    exit 1
  }
done

python3 tools/mkfat32.py "$DISK_OUT" "$TEMP_DIR/hostname" /etc/hostname
echo "[phase04-image] building kernel for $TARGET"
EMBEDDED_OVERRIDE="$EMBEDDED" cargo build --release --target "$TARGET" -p cellos-kernel

echo "PHASE04_KERNEL=$REL/cellos-kernel"
echo "PHASE04_DISK=$DISK_OUT"
