#!/usr/bin/env bash
# qemu-cellproof-dev-day.sh — Phase 06 End-to-End Qualification for CellProof on QEMU x86-64.
#
#   bash scripts/qemu-cellproof-dev-day.sh
#   bash scripts/qemu-cellproof-dev-day.sh --no-build --iso I --disk D --key K
#
# Builds an isolated x86-64 dev-sshd Cellos image (never touching canonical build/vicell-x86.iso
# or kernel/src/embedded-x86_64), starts cellproof-daemon alongside QEMU, verifies Spec-Guard
# host & in-shell gates, exercises live multi-language verification (Rust, C, Zig, Monty-Python
# + off-by-one counterexample), C++ out-of-subset manual Lean 4 proof (<100% PartialVerified),
# and V4 Intel x86-64 ELF binary verification + `pkg install` + execution from `/data/bin`.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

export PATH="$HOME/.elan/bin:$HOME/.local/bin:$HOME/.local/cellproof-venv/bin:$HOME/.cargo/bin:$PATH"
export CELLPROOF_REQUIRE_SOLVERS=1

BUILD=1
DISK=""
ISO=""
KEY=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-build) BUILD=0; shift ;;
        --disk) DISK="${2:?--disk needs a path}"; shift 2 ;;
        --iso) ISO="${2:?--iso needs a path}"; shift 2 ;;
        --key) KEY="${2:?--key needs a private key file}"; shift 2 ;;
        -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

echo "==> [1/3] Spec-Guard & Hypha workspace mutation gate check..."
cargo test --target x86_64-unknown-linux-gnu -p hypha-tool-fs -p hypha-tool-spec --quiet

W=$(mktemp -d /tmp/cellproof-dev-day.XXXXXX)
trap 'rm -rf "$W"' EXIT
DISK="${DISK:-$W/cellproof-dev-day.img}"
ISO="${ISO:-$W/cellproof-dev-day.iso}"

if [[ "$BUILD" == 0 ]]; then
    [[ -n "$KEY" && -f "$KEY" && -f "$KEY.pub" ]] || { echo "FAIL: --no-build needs --key with .pub" >&2; exit 2; }
    [[ -f "$DISK" && -f "$ISO" ]] || { echo "FAIL: --no-build needs existing --disk and --iso" >&2; exit 2; }
else
    if [[ -z "$KEY" ]]; then
        KEY="$W/key"
        ssh-keygen -q -t ed25519 -N '' -C cellproof-dev-day -f "$KEY"
    fi
    echo "==> [2/3] Building isolated x86_64 dev-sshd Cellos image..."
    start=$(date +%s)
    CELLOS_PYTHON=off bash scripts/build-dev-sshd-image.sh \
        --arch x86_64 --pubkey "$KEY.pub" --disk "$DISK" --iso "$ISO" > "$W/build.log" 2>&1 \
        || { tail -50 "$W/build.log"; echo "FAIL: x86_64 dev image build" >&2; exit 1; }
    echo "build (x86_64): $(( $(date +%s) - start )) s"
fi

echo "==> [3/3] Booting QEMU x86_64 + cellproof-daemon and driving CellProof E2E flows..."
start=$(date +%s)
rc=0
python3 scripts/cellproof_dev_day.py \
    --iso "$ISO" --disk "$DISK" --key "$KEY" --pubkey "$KEY.pub" --work "$W" || rc=$?
echo "drive (x86_64): $(( $(date +%s) - start )) s"
if [[ $rc != 0 && -f "$W/qemu.log" ]]; then
    cp "$W/qemu.log" /tmp/cellproof-dev-day-qemu.log
    echo "serial log saved to /tmp/cellproof-dev-day-qemu.log" >&2
fi
exit "$rc"
