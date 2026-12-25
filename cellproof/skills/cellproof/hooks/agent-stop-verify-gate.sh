#!/usr/bin/env bash
# Independent Agent `Stop` / `TaskCompleted` Hard Gate.
# Invoked automatically by the agent harness (NOT by the AI) with fixed policy flags so
# AI attempts to pass `--allow-partial`, spoof `/tmp/fake.lock`, or skip verification during
# its `bash` turns are caught and blocked before the task can finish.
set -euo pipefail

CELLPROOF_BIN="${CELLPROOF_BIN:-cellproof}"
ROOT="${CELLPROOF_PROJECT_ROOT:-.}"
LOCK_FILE="${CELLPROOF_SPEC_LOCK:-$ROOT/.agents/specs/spec.lock}"
PUBKEY_FILE="${CELLPROOF_PUBKEY:-$ROOT/.cellproof/maintainer.pub}"
RECEIPTS_DIR="${CELLPROOF_RECEIPTS_DIR:-$ROOT/.agents/receipts}"
MIN_ASSURANCE="${CELLPROOF_MIN_ASSURANCE:-V2}"

if [ ! -f "$LOCK_FILE" ]; then
  # No locked formal-verification specs in this project -> gate inactive.
  exit 0
fi

if [ ! -f "$PUBKEY_FILE" ]; then
  echo "STOP GATE REFUSED: $LOCK_FILE exists but trusted maintainer pubkey $PUBKEY_FILE is missing" >&2
  exit 1
fi

# 1. Verify cryptographic Ed25519 signature & live SHA-256 of every locked spec.
"$CELLPROOF_BIN" verify-lock "$LOCK_FILE" --pubkey "$PUBKEY_FILE" --root "$ROOT"

# 2. Verify every ProofReceipt under .agents/receipts/ is fresh, >= MIN_ASSURANCE,
#    and NOT PartialVerified (no `--allow-partial` flag!).
FOUND=0
if [ -d "$RECEIPTS_DIR" ]; then
  while IFS= read -r receipt; do
    FOUND=$((FOUND + 1))
    "$CELLPROOF_BIN" receipt "$receipt" \
      --root "$ROOT" \
      --lock "$LOCK_FILE" \
      --pubkey "$PUBKEY_FILE" \
      --require "$MIN_ASSURANCE"
  done < <(find "$RECEIPTS_DIR" -type f -name '*.proof.json' | sort)
fi

if [ "$FOUND" -eq 0 ]; then
  echo "STOP GATE REFUSED: signed $LOCK_FILE exists but zero *.proof.json receipts found in $RECEIPTS_DIR" >&2
  exit 1
fi

echo "CellProof Stop Gate: OK ($FOUND fresh $MIN_ASSURANCE+ receipt(s) verified against $PUBKEY_FILE)"
