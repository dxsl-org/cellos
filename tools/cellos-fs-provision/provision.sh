#!/usr/bin/env bash
# Called only by offline disposable/staged image producers. Never a guest fallback.
set -euo pipefail
[[ $# -eq 2 ]] || { echo "Usage: bash tools/cellos-fs-provision/provision.sh IMAGE fresh-blank|verify-existing" >&2; exit 1; }
IMAGE=$1
INTENT=$2
[[ "$INTENT" == fresh-blank || "$INTENT" == verify-existing ]] || { echo "Explicit provisioning intent required" >&2; exit 1; }
TOOL_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
HOST_TARGET="$(rustc -vV | sed -n 's/^host: //p')"
[[ -n "$HOST_TARGET" ]] || { echo "Cannot determine Rust host target" >&2; exit 1; }
# Receipts never overwrite historical records; image SHA-256 binds staging/published bytes.
RECEIPTS=$(mktemp -d "${IMAGE}.cellosfs-receipts.XXXXXX")
# CELLOS_SRV_SEED (fresh-blank only, disposable dev images): a host directory copied
# into the new /srv volume (P5), e.g. sshd/authorized_keys for a dev sshd image.
for BASE in 800000 931072; do
    SEED=()
    if [[ "$BASE" == 931072 && -n "${CELLOS_SRV_SEED:-}" ]]; then
        [[ "$INTENT" == fresh-blank ]] || { echo "CELLOS_SRV_SEED needs fresh-blank" >&2; exit 1; }
        SEED=(--seed "$CELLOS_SRV_SEED")
    fi
    env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo run --quiet --locked \
        --manifest-path "$TOOL_DIR/Cargo.toml" --target "$HOST_TARGET" -- \
        --image "$IMAGE" --base "$BASE" --sectors 131072 --intent "$INTENT" \
        --receipt "$RECEIPTS/$BASE.json" "${SEED[@]}"
done
# Bind both native partitions to the final image identity, after all formatting.
if [[ "$INTENT" == fresh-blank ]]; then
    for BASE in 800000 931072; do
        env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo run --quiet --locked \
            --manifest-path "$TOOL_DIR/Cargo.toml" --target "$HOST_TARGET" -- \
            --image "$IMAGE" --base "$BASE" --sectors 131072 --intent verify-existing \
            --receipt "$RECEIPTS/$BASE-final.json"
    done
fi
echo "[cellos-fs-provision] Receipts: $RECEIPTS"
