#!/usr/bin/env bash
# build-dev-sshd-image.sh — a disposable RV64 or x86_64 DEV image with inbound sshd.
#
#   bash scripts/build-dev-sshd-image.sh --pubkey ~/.ssh/id_ed25519.pub [--disk PATH] [--no-cells]
#   bash scripts/build-dev-sshd-image.sh --arch x86_64 [--pubkey FILE] [--disk PATH] [--iso PATH] [--autostart] [--no-cells]
#
# RV64 (default): wraps scripts/gen-disk-ci.sh with:
#   CELLOS_DEV_SSHD=1                      service-sshd --features dev-sshd-sftp in VIFS1
#   CELLOS_INIT_FEATURES=input,dev-sshd    selects the `sshd` row of config/services.toml
#   CELLOS_KERNEL_FEATURES=dev-sshd-shell  the `sshd -> /bin/cellbox` launch edge
#   CELLOS_SRV_SEED=DIR                    /srv/sshd/{authorized_keys,enabled}
#   Note: RV64 writes the production kernel path; rebuild with `bash scripts/gen-disk-ci.sh`
#   before other RV64 lanes.
#
# x86_64: builds completely isolated artifacts under target/x86-dev-sshd* (never touches
#   kernel/src/embedded-x86_64 or the canonical build/vicell-x86.iso):
#   - ISO (default build/vicell-x86-dev-sshd.iso): dev-sshd-shell kernel (Tier 2 open for
#     /bin/python and /data/bin packages), service-sshd (--features dev-sshd-sftp),
#     service-net (--features dev-netstat-all), /bin/python (CELLOS_PYTHON=auto|require|off).
#   - Disk (default disk_dev_sshd_x86.img): MBR + P1 FAT32 + P4 /data + P5 /srv + P6 FAT32.
#   - OFF BY DEFAULT: services.toml does NOT autostart sshd and /srv/sshd/enabled is NOT
#     written unless `--autostart` is explicitly passed. At the local console, enable with:
#       sshd enable [--key "ssh-ed25519 ..." | <pubkey-file>]
#       sshd &
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

ARCH="riscv64"
DISK=""
ISO=""
PUBKEY=""
AUTOSTART=0
NO_CELLS=0
PASS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch) ARCH="${2:?--arch needs riscv64 or x86_64}"; shift 2 ;;
        --pubkey) PUBKEY="${2:?--pubkey needs a file}"; shift 2 ;;
        --disk) DISK="${2:?--disk needs a path}"; shift 2 ;;
        --iso) ISO="${2:?--iso needs a path}"; shift 2 ;;
        --autostart) AUTOSTART=1; shift ;;
        --no-cells) NO_CELLS=1; PASS+=(--no-cells); shift ;;
        -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

case "$ARCH" in
    riscv64|x86_64) ;;
    *) echo "FAIL: --arch must be riscv64 or x86_64 (got: $ARCH)" >&2; exit 2 ;;
esac

validate_pubkey() {
    local file="$1"
    [[ -f "$file" ]] || { echo "FAIL: --pubkey file not found: $file" >&2; exit 2; }
    # sshd honours only plain `ssh-ed25519 <base64> [comment]` lines (authorized_keys.rs).
    if ! grep -qE '^ssh-ed25519 [A-Za-z0-9+/=]+( .*)?$' "$file"; then
        echo "FAIL: $file holds no plain ssh-ed25519 line (no options, no other key type)" >&2
        exit 2
    fi
}

if [[ "$ARCH" == "riscv64" ]]; then
    DISK="${DISK:-disk_dev_sshd.img}"
    [[ -n "$PUBKEY" ]] || { echo "FAIL: --pubkey FILE is required on riscv64 (an ssh-ed25519 public key)" >&2; exit 2; }
    validate_pubkey "$PUBKEY"
    if [[ "$DISK" == disk_v3.img || "$DISK" == */disk_v3.img ]]; then
        echo "FAIL: refusing to write the canonical disk_v3.img with a dev sshd" >&2
        exit 2
    fi

    SEED=$(mktemp -d)
    trap 'rm -rf "$SEED"' EXIT
    mkdir "$SEED/sshd"
    grep -E '^ssh-ed25519 ' "$PUBKEY" > "$SEED/sshd/authorized_keys"
    printf '1\n' > "$SEED/sshd/enabled"

    CELLOS_DEV_SSHD=1 \
    CELLOS_INIT_FEATURES="${CELLOS_INIT_FEATURES:-input},dev-sshd" \
    CELLOS_KERNEL_FEATURES="${CELLOS_KERNEL_FEATURES:+$CELLOS_KERNEL_FEATURES,}dev-sshd-shell" \
    CELLOS_SRV_SEED="$SEED" \
        bash scripts/gen-disk-ci.sh --disk "$DISK" "${PASS[@]}"

    cat <<EOF

==> dev sshd image (riscv64): $DISK
    NOT a canonical image: dev-sshd-shell kernel + dev-sshd-sftp sshd.
    Rebuild the production pair afterwards: bash scripts/gen-disk-ci.sh
EOF
    exit 0
fi

# ── x86_64 isolated dev-sshd ISO + provisioned disk ──────────────────────────
DISK="${DISK:-disk_dev_sshd_x86.img}"
ISO="${ISO:-build/vicell-x86-dev-sshd.iso}"
if [[ "$DISK" == disk_v3.img || "$DISK" == */disk_v3.img ]]; then
    echo "FAIL: refusing to write the canonical disk_v3.img with a dev sshd" >&2
    exit 2
fi
if [[ "$ISO" == build/vicell-x86.iso || "$ISO" == */build/vicell-x86.iso ]]; then
    echo "FAIL: refusing to write the canonical build/vicell-x86.iso with a dev sshd image" >&2
    exit 2
fi
if [[ -n "$PUBKEY" ]]; then
    validate_pubkey "$PUBKEY"
elif [[ "$AUTOSTART" == 1 ]]; then
    echo "FAIL: --autostart on x86_64 requires --pubkey FILE" >&2
    exit 2
fi

REPO_ROOT="$(pwd)"
PYTHON_BIN="${PYTHON_BIN:-python3}"
TARGET="x86_64-unknown-none"
TARGET_DIR="target/x86-dev-sshd"
REL="$TARGET_DIR/$TARGET/release"
EMBED_DIR="target/x86-dev-sshd-embedded"
ISO_ROOT="build/x86-dev-sshd-iso-root"
KERNEL="$REL/cellos-kernel"
INIT_FEATURES="input,supervisor"
if [[ "$AUTOSTART" == 1 ]]; then
    INIT_FEATURES="input,supervisor,dev-sshd"
fi

CELLOS_PYTHON="${CELLOS_PYTHON:-auto}"
case "$CELLOS_PYTHON" in
    off|auto|require) ;;
    *) echo "FAIL: CELLOS_PYTHON must be off, auto, or require (got: $CELLOS_PYTHON)" >&2; exit 2 ;;
esac
INCLUDE_PYTHON=0
if [[ "$CELLOS_PYTHON" == "require" ]]; then
    INCLUDE_PYTHON=1
elif [[ "$CELLOS_PYTHON" == "auto" ]]; then
    if [[ -f third_party/monty-src/crates/monty/Cargo.toml && -d third_party/monty-deps ]]; then
        INCLUDE_PYTHON=1
    else
        echo "==> CELLOS_PYTHON=auto: Monty sources missing (run scripts/fetch-monty.sh); building without /bin/python"
    fi
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/cellos-x86-dev-sshd.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="-C relocation-model=pic"
export CC_x86_64_unknown_none="${CC_x86_64_unknown_none:-cc}"
export CFLAGS_x86_64_unknown_none="${CFLAGS_x86_64_unknown_none:--ffreestanding -fno-stack-protector -mno-red-zone -mno-sse -mno-mmx -DLFS_NO_INTRINSICS -I$REPO_ROOT/third_party/freestanding-include}"
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_none="${BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_none:---target=x86_64-linux-gnu}"

mkdir -p "$EMBED_DIR"
rm -f "$EMBED_DIR/kernel_fs.img" "$EMBED_DIR/init" "$KERNEL" "$ISO"

if [[ "$NO_CELLS" == 0 ]]; then
    echo "==> Building x86_64 dev-sshd cells (isolated target: $TARGET_DIR)..."
    cargo build --release --locked --target "$TARGET" -Z build-std=core,alloc \
        -p app-cellbox -p service-vfs -p service-machine-pin -p service-config \
        -p service-input -p service-platform -p supervisor -p service-kms \
        -p driver-nvme -p driver-ahci -p driver-virtio-blk -p driver-virtio-scsi \
        -p driver-pvscsi -p driver-e1000 -p driver-e1000e -p driver-igb \
        -p driver-vmxnet3 -p driver-virtio-net -p driver-xhci -p driver-serial-x86 \
        -p app-sys-tools -p app-net-tools
    cargo build --release --locked --target "$TARGET" -Z build-std=core,alloc \
        -p service-net --features dev-netstat-all
    cargo build --release --locked --target "$TARGET" -Z build-std=core,alloc \
        -p service-sshd --features dev-sshd-sftp
    cargo build --release --locked --target "$TARGET" -Z build-std=core,alloc \
        -p app-init --features "$INIT_FEATURES"
fi

PYTHON_ELF=""
if [[ "$INCLUDE_PYTHON" == 1 ]]; then
    if [[ "$NO_CELLS" == 0 || ! -f cells/runtimes/python/target/x86_64-unknown-cellos/release/python ]]; then
        echo "==> Building x86_64 /bin/python (Monty rust-std cell)..."
        env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u CARGO_TARGET_DIR \
            -u CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS \
            bash scripts/build-python-cell.sh x86_64
    fi
    PYTHON_ELF="cells/runtimes/python/target/x86_64-unknown-cellos/release/python"
    [[ -s "$PYTHON_ELF" ]] || { echo "FAIL: python ELF missing at $PYTHON_ELF" >&2; exit 1; }
fi

CELLS=(
    cellbox:/bin/cellbox
    service-vfs:/bin/vfs
    service-machine-pin:/bin/machine-pin
    service-config:/bin/config
    service-input:/bin/input
    service-net:/bin/net
    service-sshd:/bin/sshd
    platform:/bin/platform
    supervisor:/bin/supervisor
    service-kms:/bin/kms
    driver-nvme:/bin/nvme
    driver-ahci:/bin/ahci
    driver-virtio-blk:/bin/block
    driver-virtio-scsi:/bin/virtio-scsi
    driver-pvscsi:/bin/pvscsi
    driver-e1000:/bin/e1000
    driver-e1000e:/bin/e1000e
    driver-igb:/bin/igb
    driver-vmxnet3:/bin/vmxnet3
    driver-virtio-net:/bin/virtio-net
    driver-xhci:/bin/xhci
    driver-serial-x86:/bin/serial
    ls:/bin/ls
    cat:/bin/cat
    echo:/bin/echo
    ps:/bin/ps
    kill:/bin/kill
    shutdown:/bin/shutdown
    hotswap:/bin/hotswap
    nc:/bin/nc
    curl:/bin/curl
    wget:/bin/wget
    httpd:/bin/httpd
    mqtt:/bin/mqtt
)

STAGE="$WORK/stage"
mkdir -p "$STAGE"
SIGN_LIST=()
FAT_ARGS=()
for entry in "${CELLS[@]}"; do
    bin="${entry%%:*}"
    dst="${entry#*:}"
    src="$REL/$bin"
    [[ -s "$src" ]] || { echo "FAIL: expected nonempty cell binary not found: $src" >&2; exit 1; }
    cp "$src" "$STAGE/$bin"
    SIGN_LIST+=("$STAGE/$bin")
    FAT_ARGS+=("$STAGE/$bin" "$dst")
done
# D10-5: /bin/cellbox-ssh is byte-equal to /bin/cellbox.
FAT_ARGS+=("$STAGE/cellbox" "/bin/cellbox-ssh")
if [[ -n "$PYTHON_ELF" ]]; then
    cp "$PYTHON_ELF" "$STAGE/python"
    SIGN_LIST+=("$STAGE/python")
    FAT_ARGS+=("$STAGE/python" "/bin/python")
fi
cp "$REL/app-init" "$STAGE/app-init"
SIGN_LIST+=("$STAGE/app-init")

# shellcheck source=scripts/lib-sign-cells.sh
source scripts/lib-sign-cells.sh
echo "==> Signing x86_64 dev-sshd cells + init (F1/F5) with the dev key..."
sign_cells "${SIGN_LIST[@]}"

POLICY="$WORK/POLICY.BIN"
"$PYTHON_BIN" scripts/sign-policy.py --out "$POLICY"
FAT_ARGS+=("$POLICY" "/POLICY.BIN")

echo "==> Assembling $EMBED_DIR/kernel_fs.img (boot config features: $INIT_FEATURES)..."
CONFIG_DIR="$EMBED_DIR/boot-config"
rm -rf "$CONFIG_DIR"
"$PYTHON_BIN" tools/mkfat32.py \
    --config-features "$INIT_FEATURES" \
    --config-output-dir "$CONFIG_DIR" \
    "$EMBED_DIR/kernel_fs.img" "${FAT_ARGS[@]}"
cp "$STAGE/app-init" "$EMBED_DIR/init"

if [[ "$AUTOSTART" == 0 ]] && grep -Fq 'path = "/bin/sshd"' "$CONFIG_DIR/services.toml"; then
    echo "FAIL: generated services.toml autostarts /bin/sshd without --autostart" >&2
    exit 1
fi

echo "==> Building x86_64 dev-sshd kernel (features: dev-sshd-shell)..."
EMBEDDED_OVERRIDE="$EMBED_DIR" \
RUSTFLAGS="-C code-model=kernel -C no-redzone=yes -Z cf-protection=full -C relocation-model=static" \
cargo build --release --locked -p cellos-kernel --target "$TARGET" -Z build-std=core,alloc \
    --features dev-sshd-shell
[[ -s "$KERNEL" ]] || { echo "FAIL: kernel not produced at $KERNEL" >&2; exit 1; }

echo "==> Building bootable Limine ISO: $ISO"
X86_KERNEL="$KERNEL" X86_ISO_ROOT="$ISO_ROOT" \
    bash scripts/x86/make-iso-ci.sh "$ISO"

echo "==> Provisioning x86_64 disk image: $DISK"
read -r DISK_SECTORS FAT_BASE FAT_SECTORS CELLSTORE_BASE CELLSTORE_SECTORS < <("$PYTHON_BIN" -c '
import json
d = json.load(open("scripts/disk-layout.json"))
print(d["TOTAL"], d["PART_FAT32_BASE_LBA"], d["PART_FAT32_SECTORS"],
      d["PART_CELLSTORE_BASE_LBA"], d["PART_CELLSTORE_SECTORS"])
')
mkdir -p "$(dirname -- "$DISK")"
NEW_DISK="$DISK.new"
rm -f "$NEW_DISK"
truncate -s $((DISK_SECTORS * 512)) "$NEW_DISK"
"$PYTHON_BIN" tools/write-mbr.py "$NEW_DISK"
"$PYTHON_BIN" tools/mkfat32_inplace.py "$NEW_DISK" "$FAT_SECTORS" "$FAT_BASE"

CELLSTORE="$WORK/cell_store.img"
"$PYTHON_BIN" tools/mkfat32.py --sectors "$CELLSTORE_SECTORS" "$CELLSTORE"
dd if="$CELLSTORE" of="$NEW_DISK" bs=512 seek="$CELLSTORE_BASE" conv=notrunc status=none

SEED_ENV=()
if [[ -n "$PUBKEY" ]]; then
    SEED="$WORK/srv-seed"
    mkdir -p "$SEED/sshd"
    grep -E '^ssh-ed25519 ' "$PUBKEY" > "$SEED/sshd/authorized_keys"
    if [[ "$AUTOSTART" == 1 ]]; then
        printf '1\n' > "$SEED/sshd/enabled"
    fi
    SEED_ENV=(CELLOS_SRV_SEED="$SEED")
fi
env "${SEED_ENV[@]}" bash tools/cellos-fs-provision/provision.sh "$NEW_DISK" fresh-blank
mv "$NEW_DISK" "$DISK"

cat <<EOF

==> dev sshd image (x86_64):
    ISO : $ISO
    Disk: $DISK
    Canonical kernel/src/embedded-x86_64 and build/vicell-x86.iso were NOT modified.
    Default posture: sshd is OFF at boot ($([[ "$AUTOSTART" == 1 ]] && echo "OVERRIDDEN by --autostart" || echo "enable on local console: sshd enable && sshd &")).
EOF
