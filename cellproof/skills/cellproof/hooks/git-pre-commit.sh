#!/usr/bin/env bash
# Git `pre-commit` Hard Gate for CellProof-verified repositories.
# Verifies signed `spec.lock` against `.cellproof/maintainer.pub` and checks that every
# committed `*.proof.json` receipt is fresh (0 StaleSource / StaleSpec / PartialNotAdmitted).
set -euo pipefail

CELLPROOF_BIN="${CELLPROOF_BIN:-cellproof}"
LOCK_FILE=".agents/specs/spec.lock"
PUBKEY_FILE=".cellproof/maintainer.pub"

if [ -f "$LOCK_FILE" ]; then
  if [ ! -f "$PUBKEY_FILE" ]; then
    echo "pre-commit REFUSED: $LOCK_FILE exists without trusted $PUBKEY_FILE" >&2
    exit 1
  fi
  "$CELLPROOF_BIN" verify-lock "$LOCK_FILE" --pubkey "$PUBKEY_FILE" --root "."
fi

while IFS= read -r receipt; do
  [ -n "$receipt" ] || continue
  "$CELLPROOF_BIN" receipt "$receipt" --root "." --require "${CELLPROOF_MIN_ASSURANCE:-V2}"
done < <(find . -maxdepth 4 -path './target' -prune -o -name '*.proof.json' -print 2>/dev/null | sort)
