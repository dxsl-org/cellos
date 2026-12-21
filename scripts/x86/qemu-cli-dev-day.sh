#!/usr/bin/env bash
# x86_64 P9 acceptance: default-off inbound sshd lifecycle + one developer day over ssh/sftp.
# Wrapper around scripts/qemu-cli-dev-day.sh --arch x86_64 (registered in scripts/lanes.toml).
set -euo pipefail
SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec bash "$SCRIPT_DIR/../qemu-cli-dev-day.sh" --arch x86_64 "$@"
