#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Build the python cell for one architecture and hold it to its size budget.
#
# Prints the ELF size and the PT_LOAD total (image + PAL heap), and fails when
#   * the ELF exceeds SPAWN_BUDGET: Cellbox's spawn holds one copy of the signed
#     ELF in its 16 MiB quota beside its own use (11.16 MB measured spawning in
#     Monty P1 phase 3), so the budget keeps a margin under that;
#   * the PT_LOAD total exceeds SLOT_BUDGET: cell-build's 30 MiB image slot
#     less 2 MiB headroom (the link itself fails at 30 MiB).
# Trim (opt-level "z", dropped stubs) before raising either.
#
# Usage: bash scripts/build-python-cell.sh riscv64|aarch64|x86_64
# Prints PYTHON_ELF=<path> last.

set -euo pipefail

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

SPAWN_BUDGET=$((10 * 1024 * 1024))
SLOT_BUDGET=$((28 * 1024 * 1024))

case "${1:-}" in
    riscv64) target=riscv64gc-unknown-cellos ;;
    aarch64) target=aarch64-unknown-cellos ;;
    x86_64) target=x86_64-unknown-cellos ;;
    *) echo "usage: $0 riscv64|aarch64|x86_64" >&2; exit 64 ;;
esac

bash scripts/build-x86_64-monty-smoke-ci.sh --link-only "$1" >&2
elf="cells/runtimes/python/target/$target/release/python"
size="$(stat -c %s "$elf")"
loaded=0
for memsz in $(readelf -lW "$elf" | awk '$1 == "LOAD" { print $6 }'); do
    loaded=$((loaded + memsz))
done
echo "python ($1): ELF $size bytes (budget $SPAWN_BUDGET), PT_LOAD $loaded bytes (budget $SLOT_BUDGET)"
[[ "$size" -le "$SPAWN_BUDGET" ]] || { echo "FAIL: python ELF over the spawn budget" >&2; exit 1; }
[[ "$loaded" -le "$SLOT_BUDGET" ]] || { echo "FAIL: python image + heap over the slot budget" >&2; exit 1; }
echo "PYTHON_ELF=$elf"
