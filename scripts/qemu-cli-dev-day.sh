#!/usr/bin/env bash
# qemu-cli-dev-day.sh — P9 acceptance: one developer day on the Cellos CLI, over ssh.
#
#   bash scripts/qemu-cli-dev-day.sh                       build a dev image, then drive it
#   bash scripts/qemu-cli-dev-day.sh --no-build --disk D --key K   drive an image built with K.pub
#
# Builds the DEV image of scripts/build-dev-sshd-image.sh (dev-sshd-shell kernel,
# dev-sshd-sftp sshd: never a canonical image) with a throw-away ed25519 key, boots it
# in QEMU (riscv64 virt, user net, the guest's port 22 forwarded to a free loopback
# port) and runs scripts/cli_dev_day.py: two interactive `ssh -tt` sessions side by
# side plus exec and sftp connections. The day: git init, code written with heredoc
# and sed, grep -rn, find -newer, git diff | patch, commits; a `sh` script with
# arguments and `set -e`; a #! python script; a background job's log followed with
# `tail -f` from the other session; Tab completion and Ctrl-R; the repository fetched
# with `sftp get -r` and checked by the host's `git fsck --strict`.
#
# Needs: the riscv64 build environment of gen-disk-ci.sh, qemu-system-riscv64, ssh,
# sftp, ssh-keygen, git and python3 on the host. Exit 0 only when every check passes.
# After a build, run `bash scripts/gen-disk-ci.sh` before any other lane (the kernel
# on the production path is the dev-sshd-shell one).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

BUILD=1
DISK=""
KEY=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-build) BUILD=0; shift ;;
        --disk) DISK="${2:?--disk needs a path}"; shift 2 ;;
        --key) KEY="${2:?--key needs a private key file}"; shift 2 ;;
        -h|--help) sed -n '2,21p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

W=$(mktemp -d /tmp/cli-dev-day.XXXXXX)
trap 'rm -rf "$W"' EXIT
DISK="${DISK:-$W/dev-day.img}"
if [[ "$BUILD" == 0 ]]; then
    [[ -n "$KEY" && -f "$KEY" ]] || { echo "FAIL: --no-build needs --key, the private key the image trusts" >&2; exit 2; }
    [[ -f "$DISK" ]] || { echo "FAIL: --no-build needs --disk, an existing dev sshd image" >&2; exit 2; }
else
    if [[ -z "$KEY" ]]; then
        KEY="$W/key"
        ssh-keygen -q -t ed25519 -N '' -C cli-dev-day -f "$KEY"
    fi
    [[ -f "$KEY.pub" ]] || { echo "FAIL: $KEY.pub missing" >&2; exit 2; }
    start=$(date +%s)
    bash scripts/build-dev-sshd-image.sh --pubkey "$KEY.pub" --disk "$DISK" > "$W/build.log" 2>&1 \
        || { tail -20 "$W/build.log"; echo "FAIL: dev image build" >&2; exit 1; }
    echo "build: $(( $(date +%s) - start )) s"
fi

start=$(date +%s)
rc=0
python3 scripts/cli_dev_day.py \
    --kernel target/riscv64gc-unknown-none-elf/release/cellos-kernel \
    --disk "$DISK" --key "$KEY" --work "$W" || rc=$?
echo "drive: $(( $(date +%s) - start )) s"
if [[ $rc != 0 && -f "$W/qemu.log" ]]; then
    cp "$W/qemu.log" /tmp/cli-dev-day-qemu.log
    echo "serial log: /tmp/cli-dev-day-qemu.log" >&2
fi
exit "$rc"
