#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# /bin/python in the x86 desktop's Terminal: builds the desktop image with
# CELLOS_PYTHON=require (assemble-x86-image.py, the dev fixture kernel features of
# gui/run-desktop.sh) and judges it with scripts/python_desktop_check.py.
#
# Usage: X86_ACCEL=kvm|tcg bash scripts/x86/qemu-python-desktop.sh [work-dir]
# Needs: bash scripts/fetch-monty.sh; /dev/kvm for kvm; python3 with Pillow.
# Exit 0 PASS, 1 FAIL, 2 BLOCKED_ENVIRONMENT.

set -euo pipefail

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/../.."

QEMU_X86_BIN="${QEMU_X86_BIN:-qemu-system-x86_64}"
X86_ACCEL="${X86_ACCEL:-kvm}"
WORK="${1:-${TMPDIR:-/tmp}/cellos-python-desktop}"
# shellcheck source=scripts/lib-tier3-desktop-iso.sh
source scripts/lib-tier3-desktop-iso.sh

case "$X86_ACCEL" in
    kvm) [[ -w /dev/kvm ]] || blocked "X86_ACCEL=kvm needs a writable /dev/kvm" ;;
    tcg) ;;
    *) echo "FAIL: X86_ACCEL must be kvm or tcg" >&2; exit 1 ;;
esac
for tool in "$QEMU_X86_BIN" python3 cargo; do
    command -v "$tool" >/dev/null || blocked "$tool not found"
done
python3 -c "import PIL" 2>/dev/null || blocked "python3 Pillow not installed"
[[ -f third_party/monty-src/crates/monty/Cargo.toml ]] || blocked "run: bash scripts/fetch-monty.sh"
[[ -f .alpine-cache-x86/vmlinux && -f .alpine-cache-x86/initramfs-virt ]] \
    || bash scripts/fetch-alpine-x86.sh .alpine-cache-x86

mkdir -p "$WORK"
CELLOS_PYTHON=require tier3_build_iso "$WORK" python-desktop
PYTHONPATH=scripts python3 scripts/python_desktop_check.py \
    --qemu "$QEMU_X86_BIN" --iso "$WORK/cellos.iso" --work "$WORK" --accel "$X86_ACCEL"
