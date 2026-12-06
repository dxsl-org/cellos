#!/usr/bin/env bash
# ADR-0030: a copyleft (GPL/AGPL/LGPL) crate may exist in the workspace only as
# a leaf application Cell. Fails if any other crate depends on one, which would
# pull copyleft code into kernel/, hal/, libs/ or another Cell.
#
# The leaf list must match the copyleft [[licenses.exceptions]] in deny.toml;
# cargo-deny rejects any copyleft crate not listed there.
#
# Both copyleft leaves are members of the graphical-stack workspace
# (gui/Cargo.toml, the gui/ git submodule). The core workspace cannot depend on
# them at all: path dependencies into gui/ are refused by
# scripts/check-gui-boundary.py. A CLI-only checkout has no leaf to check.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

if [[ ! -f gui/Cargo.toml ]]; then
    echo "copyleft leaves: SKIP (gui/ not checked out: git submodule update --init --recursive)"
    exit 0
fi

LEAVES=(doom ocel-pdf)

status=0
for leaf in "${LEAVES[@]}"; do
    # Inverted tree, depth 1: the leaf itself plus its direct dependents.
    dependents=$(cargo tree --manifest-path gui/Cargo.toml --workspace --all-features --invert "$leaf" \
        --edges normal,build --depth 1 --prefix none \
        | sed -n '2,$p' | sort -u)
    if [[ -n "$dependents" ]]; then
        echo "error: copyleft leaf '$leaf' has dependents (ADR-0030):" >&2
        echo "$dependents" | sed 's/^/  /' >&2
        status=1
    fi
done

[[ $status -eq 0 ]] && echo "copyleft leaves OK: ${LEAVES[*]}"
exit $status
