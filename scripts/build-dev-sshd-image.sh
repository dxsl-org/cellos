#!/usr/bin/env bash
# build-dev-sshd-image.sh — a disposable RV64 DEV image with the inbound sshd.
#
#   bash scripts/build-dev-sshd-image.sh --pubkey ~/.ssh/id_ed25519.pub [--disk PATH] [--no-cells]
#
# Wraps scripts/gen-disk-ci.sh with:
#   CELLOS_DEV_SSHD=1                 build service-sshd --features dev-sshd-sftp, sign it
#                                     and put it in VIFS1 as /bin/sshd (its NET_LISTENER
#                                     edge needs the kernel loader, like /bin/httpd)
#   CELLOS_INIT_FEATURES=input,dev-sshd  the generator selects the `sshd` row of
#                                     config/services.toml (after net)
#   CELLOS_KERNEL_FEATURES=dev-sshd-shell  the `sshd -> /bin/cellbox` launch edge
#   CELLOS_SRV_SEED=DIR               /srv/sshd/authorized_keys = the given public key
#
# Dev only (docs/security-model.md, known limitation 5): the dev signing seed is
# public, so anyone can sign an image named `sshd`. The kernel lands on the
# production path target/riscv64gc-unknown-none-elf/release/cellos-kernel and
# kernel/src/embedded/ is rewritten: run `bash scripts/gen-disk-ci.sh` again
# before any other lane. Boot with a host forward to port 22, e.g.
#   qemu-system-riscv64 ... -netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22
# then `ssh -p 2222 -i KEY dev@127.0.0.1` (shell, exec) and `sftp`/`scp -P 2222`.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

DISK="disk_dev_sshd.img"
PUBKEY=""
PASS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --pubkey) PUBKEY="${2:?--pubkey needs a file}"; shift 2 ;;
        --disk) DISK="${2:?--disk needs a path}"; shift 2 ;;
        --no-cells) PASS+=(--no-cells); shift ;;
        -h|--help) sed -n '2,21p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$PUBKEY" ]] || { echo "FAIL: --pubkey FILE is required (an ssh-ed25519 public key)" >&2; exit 2; }
# sshd honours only plain `ssh-ed25519 <base64> [comment]` lines (authorized_keys.rs).
if ! grep -qE '^ssh-ed25519 [A-Za-z0-9+/=]+( .*)?$' "$PUBKEY"; then
    echo "FAIL: $PUBKEY holds no plain ssh-ed25519 line (no options, no other key type)" >&2
    exit 2
fi
if [[ "$DISK" == disk_v3.img || "$DISK" == */disk_v3.img ]]; then
    echo "FAIL: refusing to write the canonical disk_v3.img with a dev sshd" >&2
    exit 2
fi

SEED=$(mktemp -d)
trap 'rm -rf "$SEED"' EXIT
mkdir "$SEED/sshd"
grep -E '^ssh-ed25519 ' "$PUBKEY" > "$SEED/sshd/authorized_keys"

CELLOS_DEV_SSHD=1 \
CELLOS_INIT_FEATURES="${CELLOS_INIT_FEATURES:-input},dev-sshd" \
CELLOS_KERNEL_FEATURES="${CELLOS_KERNEL_FEATURES:+$CELLOS_KERNEL_FEATURES,}dev-sshd-shell" \
CELLOS_SRV_SEED="$SEED" \
    bash scripts/gen-disk-ci.sh --disk "$DISK" "${PASS[@]}"

cat <<EOF

==> dev sshd image: $DISK
    NOT a canonical image: dev-sshd-shell kernel + dev-sshd-sftp sshd.
    Rebuild the production pair afterwards: bash scripts/gen-disk-ci.sh
EOF
