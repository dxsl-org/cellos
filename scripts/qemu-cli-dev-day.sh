#!/usr/bin/env bash
# qemu-cli-dev-day.sh — P9 acceptance: one developer day on the Cellos CLI, over ssh.
#
#   bash scripts/qemu-cli-dev-day.sh [--arch riscv64|x86_64]
#   bash scripts/qemu-cli-dev-day.sh --no-build --arch riscv64 --disk D --key K
#   bash scripts/qemu-cli-dev-day.sh --no-build --arch x86_64 --iso I --disk D --key K
#
# Builds the DEV image of scripts/build-dev-sshd-image.sh (dev-sshd-shell kernel,
# dev-sshd-sftp sshd) with a throw-away ed25519 key, boots it in QEMU (user net,
# guest port 22 forwarded to a free loopback port) and runs scripts/cli_dev_day.py:
#   - On x86_64: also verifies the default-off security lifecycle before and after
#     the 24 steps (no sshd at boot, daemon refused while disabled, enable refused
#     without a key, local console `sshd enable --key ...` + `sshd &`, remote SSH
#     refused from administering sshd, and `sshd disable` rejecting new logins).
#   - All 24 developer-day steps over two interactive `ssh -tt` sessions plus exec
#     and sftp: git init, heredoc, sed, grep -rn, find -newer, git diff | patch,
#     commits; `sh` script with args and `set -e`; `#!` python script; background
#     job's log followed with `tail -f`; Tab completion and Ctrl-R; `sftp get -r`
#     checked by the host's `git fsck --strict`.
#
# Exit 0 only when every check passes. On riscv64, rebuild the canonical pair with
# `bash scripts/gen-disk-ci.sh` afterwards (x86_64 builds in an isolated target dir).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

ARCH="riscv64"
BUILD=1
DISK=""
ISO=""
KEY=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch) ARCH="${2:?--arch needs riscv64 or x86_64}"; shift 2 ;;
        --no-build) BUILD=0; shift ;;
        --disk) DISK="${2:?--disk needs a path}"; shift 2 ;;
        --iso) ISO="${2:?--iso needs a path}"; shift 2 ;;
        --key) KEY="${2:?--key needs a private key file}"; shift 2 ;;
        -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

case "$ARCH" in
    riscv64|x86_64) ;;
    *) echo "FAIL: --arch must be riscv64 or x86_64 (got: $ARCH)" >&2; exit 2 ;;
esac

W=$(mktemp -d /tmp/cli-dev-day.XXXXXX)
trap 'rm -rf "$W"' EXIT
DISK="${DISK:-$W/dev-day.img}"
if [[ "$ARCH" == "x86_64" ]]; then
    ISO="${ISO:-$W/dev-day.iso}"
fi

if [[ "$BUILD" == 0 ]]; then
    [[ -n "$KEY" && -f "$KEY" ]] || { echo "FAIL: --no-build needs --key, the private key the image trusts" >&2; exit 2; }
    [[ -f "$DISK" ]] || { echo "FAIL: --no-build needs --disk, an existing dev sshd image" >&2; exit 2; }
    if [[ "$ARCH" == "x86_64" ]]; then
        [[ -f "$ISO" ]] || { echo "FAIL: --no-build on x86_64 needs --iso, an existing dev sshd ISO" >&2; exit 2; }
        [[ -f "$KEY.pub" ]] || { echo "FAIL: $KEY.pub missing" >&2; exit 2; }
    fi
else
    if [[ -z "$KEY" ]]; then
        KEY="$W/key"
        ssh-keygen -q -t ed25519 -N '' -C cli-dev-day -f "$KEY"
    fi
    [[ -f "$KEY.pub" ]] || { echo "FAIL: $KEY.pub missing" >&2; exit 2; }
    start=$(date +%s)
    BUILD_ARGS=(--arch "$ARCH" --pubkey "$KEY.pub" --disk "$DISK")
    if [[ "$ARCH" == "x86_64" ]]; then
        BUILD_ARGS+=(--iso "$ISO")
    fi
    bash scripts/build-dev-sshd-image.sh "${BUILD_ARGS[@]}" > "$W/build.log" 2>&1 \
        || { tail -40 "$W/build.log"; echo "FAIL: dev image build ($ARCH)" >&2; exit 1; }
    echo "build ($ARCH): $(( $(date +%s) - start )) s"
fi

start=$(date +%s)
rc=0
if [[ "$ARCH" == "x86_64" ]]; then
    python3 scripts/cli_dev_day.py \
        --arch x86_64 --iso "$ISO" --disk "$DISK" --key "$KEY" --pubkey "$KEY.pub" --work "$W" || rc=$?
else
    python3 scripts/cli_dev_day.py \
        --arch riscv64 --kernel target/riscv64gc-unknown-none-elf/release/cellos-kernel \
        --disk "$DISK" --key "$KEY" --work "$W" || rc=$?
fi
echo "drive ($ARCH): $(( $(date +%s) - start )) s"
if [[ $rc != 0 && -f "$W/qemu.log" ]]; then
    cp "$W/qemu.log" /tmp/cli-dev-day-qemu.log
    echo "serial log: /tmp/cli-dev-day-qemu.log" >&2
fi
exit "$rc"
