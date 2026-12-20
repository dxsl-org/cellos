#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Hostile suite for /bin/python on the kernels the regular images ship.
#
#   --target rv64     the RV64 default kernel (gen-disk-ci.sh, CELLOS_PYTHON=require)
#   --target desktop  the x86 desktop kernel (gui/run-desktop.sh features), -smp 2,
#                     X86_ACCEL=kvm|tcg
# The image is the default one plus tests/python-hostile/ at /hostile in VIFS1;
# the kernel is rebuilt with the same features around that VIFS1, nothing else
# changes. The session itself is scripts/python_hostile_session.py.
#
# Usage: bash scripts/qemu-python-hostile.sh --target rv64|desktop [WORK]
# Env: HOSTILE_REUSE_DISK=1 (rv64: keep the current disk_v3.img and VIFS1),
#      X86_ACCEL (desktop, default kvm), QEMU_X86_BIN
# Exit 0 PASS, 1 FAIL, 2 environment blocked.

set -euo pipefail
cd "$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

[[ "${1:-}" == "--target" && -n "${2:-}" ]] || { echo "usage: $0 --target rv64|desktop [WORK]" >&2; exit 1; }
TARGET="$2"
WORK="$(realpath -m "${3:-/tmp/cellos-python-hostile-$TARGET}")"
mkdir -p "$WORK"
[[ -f third_party/monty-src/crates/monty/Cargo.toml ]] \
    || { echo "BLOCKED_ENVIRONMENT: run: bash scripts/fetch-monty.sh" >&2; exit 2; }

# HOST /hostile/NAME pairs for every corpus file.
mapfile -t CORPUS < <(cd scripts && python3 -c '
import python_hostile_corpus as c
for host, image in c.image_files():
    print(host); print(image)')

case "$TARGET" in
rv64)
    if [[ "${HOSTILE_REUSE_DISK:-0}" != "1" ]]; then
        CELLOS_PYTHON=require bash scripts/gen-disk-ci.sh
    fi
    echo "==> [hostile] VIFS1 + corpus"
    rm -rf "$WORK/embedded" "$WORK/kfs" && mkdir -p "$WORK/embedded" "$WORK/kfs"
    mapfile -t SHIPPED < <(python3 - kernel/src/embedded/kernel_fs.img "$WORK/kfs" <<'PY'
import importlib.util, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location("bootcfg", "scripts/generate-boot-config.py")
reader = importlib.util.module_from_spec(spec); spec.loader.exec_module(reader)
for path, data in sorted(reader.image_files(sys.argv[1]).items()):
    host = Path(sys.argv[2]) / path.lstrip("/")
    host.parent.mkdir(parents=True, exist_ok=True)
    host.write_bytes(bytes(data))
    print(host); print(path)
PY
)
    [[ " ${SHIPPED[*]} " == *" /bin/python "* ]] || { echo "FAIL: VIFS1 carries no /bin/python" >&2; exit 1; }
    python3 tools/mkfat32.py "$WORK/embedded/kernel_fs.img" "${SHIPPED[@]}" "${CORPUS[@]}"
    cp kernel/src/embedded/init "$WORK/embedded/init"
    echo "==> [hostile] kernel (default features) around that VIFS1"
    RUSTFLAGS="-C relocation-model=pic" EMBEDDED_OVERRIDE="$WORK/embedded" CARGO_TARGET_DIR="$WORK/kernel-target" \
        cargo build --release -p cellos-kernel --target riscv64gc-unknown-none-elf -Z build-std=core,alloc
    python3 scripts/python_hostile_rv64.py --kernel "$WORK/kernel-target/riscv64gc-unknown-none-elf/release/cellos-kernel" \
        --disk disk_v3.img --work "$WORK"
    ;;
desktop)
    QEMU_X86_BIN="${QEMU_X86_BIN:-qemu-system-x86_64}"
    # shellcheck source=scripts/lib-tier3-desktop-iso.sh
    source scripts/lib-tier3-desktop-iso.sh
    command -v "$QEMU_X86_BIN" >/dev/null || blocked "$QEMU_X86_BIN not found"
    [[ "${X86_ACCEL:-kvm}" != kvm || -w /dev/kvm ]] || blocked "needs a writable /dev/kvm (or X86_ACCEL=tcg)"
    CELLOS_PYTHON=require tier3_build_iso "$WORK" python-hostile "${CORPUS[@]}"
    PYTHONPATH=scripts python3 scripts/python_hostile_desktop.py --qemu "$QEMU_X86_BIN" \
        --iso "$WORK/cellos.iso" --work "$WORK" --accel "${X86_ACCEL:-kvm}"
    ;;
*) echo "usage: $0 --target rv64|desktop [WORK]" >&2; exit 1 ;;
esac
