#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Boot the x86_64 Monty test-hooks image and drive /bin/python from the shell.
#
# Each case types `python ... ; echo RC-<nonce>-$?` and asserts the exit status
# and an output line. The nonce is random per run, so a script cannot print a
# status line. Also asserts:
#   * no "KERNEL PANIC", "panicked at" or "[fault] Cell" line;
#   * every python run releases its Tier-2 domain (DOMAIN-FRAME-RELEASE: PASS
#     rises by one per run).
# On this serial image the shell session's frontend is the UART, so session
# output and the kernel log share it and its "USER: " prefix (stripped below);
# that python writes only to the session is checked on the desktop Terminal.
#
# Usage: bash scripts/x86/qemu-python-smoke.sh [kernel-elf] [iso-out]
# Env: BOOT_WINDOW (default 600), X86_ACCEL (kvm|tcg), X86_CPU_MODEL, LOG_DIR
# Requires the image from scripts/build-x86_64-monty-smoke-ci.sh.

set -euo pipefail

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd)"
cd "$REPO_ROOT"

KERNEL="${1:-target/x86-monty-smoke/x86_64-unknown-none/release/cellos-kernel-monty-smoke}"
ISO="${2:-build/vicell-x86-monty-smoke.iso}"
ISO_ROOT="build/x86-monty-smoke-iso-root"
BOOT_WINDOW="${BOOT_WINDOW:-600}"
LOG_DIR="${LOG_DIR:-$REPO_ROOT}"
X86_ACCEL="${X86_ACCEL:-}"
X86_CPU_MODEL="${X86_CPU_MODEL:-}"
if [[ -z "$X86_CPU_MODEL" ]]; then
    if [[ "$X86_ACCEL" == "kvm" ]]; then X86_CPU_MODEL=host; else X86_CPU_MODEL="qemu64,+pdpe1gb,+smep,+smap,+umip"; fi
fi
case "$X86_ACCEL" in ""|kvm|tcg) ;; *) echo "FAIL: X86_ACCEL must be empty, kvm or tcg" >&2; exit 1 ;; esac
[[ -f "$KERNEL" ]] || { echo "FAIL: kernel not found: $KERNEL (run scripts/build-x86_64-monty-smoke-ci.sh)" >&2; exit 1; }

LABEL="x86-python-smoke${X86_ACCEL:+-$X86_ACCEL}"
RAW_LOG="$LOG_DIR/qemu-$LABEL.raw.log"
FIFO="$(mktemp -u "${TMPDIR:-/tmp}/cellos-python-smoke-XXXXXX.fifo")"
mkfifo -m 600 "$FIFO"
QEMU_PID=""
cleanup() {
    [[ -n "$QEMU_PID" ]] && kill "$QEMU_PID" 2>/dev/null || true
    rm -f "$FIFO"
}
trap cleanup EXIT

X86_KERNEL="$KERNEL" X86_ISO_ROOT="$ISO_ROOT" bash scripts/x86/make-iso-ci.sh "$ISO" >/dev/null
ACCEL_ARGS=()
[[ -n "$X86_ACCEL" ]] && ACCEL_ARGS=(-accel "$X86_ACCEL")
echo "[python-smoke] Booting $ISO (window ${BOOT_WINDOW}s, cpu=$X86_CPU_MODEL${X86_ACCEL:+, accel=$X86_ACCEL})"
timeout "$BOOT_WINDOW" qemu-system-x86_64 \
    -machine q35 "${ACCEL_ARGS[@]}" -cpu "$X86_CPU_MODEL" -smp 1 -m 256M \
    -nographic -cdrom "$ISO" -boot d -no-reboot \
    < "$FIFO" > "$RAW_LOG" 2>&1 &
QEMU_PID=$!
exec 9> "$FIFO"

clean_log() { tr -d '\000\r' < "$RAW_LOG" | sed -e 's/\x1b\[[0-9;]*[A-Za-z]//g' -e 's/^USER[:+] //'; }
count() { clean_log | grep -acE "$1" || true; }
fail() {
    echo "FAIL: $1" >&2
    clean_log | tail -40 >&2
    exit 1
}
# wait_more <pattern> <before> <seconds>: until more than <before> lines match.
wait_more() {
    local i
    for ((i = 0; i < $3 * 4; i++)); do
        [[ "$(count "$1")" -gt "$2" ]] && return 0
        kill -0 "$QEMU_PID" 2>/dev/null || return 1
        sleep 0.25
    done
    return 1
}

NONCE="$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
RUNS=0
# expect <name> <rc> <output-regex> <command>: run one shell line.
# <output-regex> must match one more line after the command than before it;
# it is anchored to a whole line, so the typed command echo cannot match it.
expect() {
    local name="$1" rc="$2" pattern="^$3\$" command="$4"
    local before_rc before_out status
    before_rc="$(count "^RC-$NONCE-[0-9]+$")"
    before_out="$(count "$pattern")"
    printf '%s ; echo RC-%s-$?\n' "$command" "$NONCE" >&9
    RUNS=$((RUNS + $(printf '%s' "$command" | grep -oE '(^|; )python ' | wc -l)))
    wait_more "^RC-$NONCE-[0-9]+$" "$before_rc" 120 || fail "$name: no status line"
    status="$(clean_log | grep -aoE "^RC-$NONCE-[0-9]+$" | tail -1)"
    status="${status##*-}"
    [[ "$status" == "$rc" ]] || fail "$name: exit status $status, expected $rc"
    [[ "$(count "$pattern")" -gt "$before_out" ]] || fail "$name: no output line matching $pattern"
    [[ "$(count "$FAULT")" -eq 0 ]] || fail "$name: kernel or Cell fault"
    echo "[python-smoke] $name PASS (exit $status)"
}
# status <name> <rc>: the status of the program that just ended.
status() {
    local before_rc found
    before_rc="$(count "^RC-$NONCE-[0-9]+$")"
    printf 'echo RC-%s-$?\n' "$NONCE" >&9
    wait_more "^RC-$NONCE-[0-9]+$" "$before_rc" 60 || fail "$1: no status line"
    found="$(clean_log | grep -aoE "^RC-$NONCE-[0-9]+$" | tail -1)"
    [[ "${found##*-}" == "$2" ]] || fail "$1: exit status ${found##*-}, expected $2"
    echo "[python-smoke] $1 PASS (exit $2)"
}
py() { printf 'python %s' "$*"; }
# send <text>: type into the foreground program.
send() { printf '%s' "$1" >&9; }

FAULT="KERNEL PANIC|panicked at|\[fault\] Cell"
wait_more "Cellos > " 0 120 || fail "shell prompt not reached"
sleep 1
released_before="$(count "DOMAIN-FRAME-RELEASE: PASS")"

# ── Step 2: output, -c, refusals ────────────────────────────────────────────
expect help 0 "usage: python .*" "$(py --help)"
expect c-output 0 "hello 42" "$(py -c "\"print('hello', 6 * 7)\"")"
expect c-stderr 0 "to stderr" "$(py -c "\"import sys; print('to', 'stderr', file=sys.stderr)\"")"
expect uncaught 1 "ZeroDivisionError: .*" "$(py -c "\"1 / 0\"")"
# Arguments after the program are its sys.argv[1:] (CLI dev-parity P7).
expect script-args 0 "argv 2 beta" "$(py -c "\"import sys; print('argv', len(sys.argv) - 1, sys.argv[-1])\"" alpha beta)"
expect bad-option 2 "python: unknown option .*" "$(py --bogus)"
expect memory-soft 1 "MemoryError: .*" "$(py -c "\"x = [0] * 100_000_000\"")"
expect timeout 1 "TimeoutError: .*" "$(py --timeout 1 -c "\"while True: pass\"")"
expect clock 0 "clock ok" "$(py -c "\"import time, datetime; t = time.time(); d = datetime.datetime.now(); print('clock', 'ok' if t > 0 and d.year >= 1970 else 'bad')\"")"
expect urandom 0 "16 random bytes" "$(py -c "\"import os; print(len(os.urandom(16)), 'random', 'bytes')\"")"

# ── Step 3: files below the cwd ─────────────────────────────────────────────
send "cd /tmp
"
expect write-small 0 "3000 True" "$(py -c "\"open('a.txt', 'w').write('x' * 3000); s = open('a.txt').read(); print(len(s), s == 'x' * 3000)\"")"
expect write-large 1 "OSError: \\[Errno 27\\] File too large.*" "$(py -c "\"open('b.bin', 'wb').write(bytes(5000))\"")"
expect append 0 "xz 3001" "$(py -c "\"open('a.txt', 'a').write('z'); s = open('a.txt').read(); print(s[-2:], len(s))\"")"
expect dir-ops 0 "\\['f'\\] 1 False" "$(py -c "\"import os; from pathlib import Path; os.mkdir('d'); Path('d/f').write_text('1'); print(sorted(os.listdir('d')), Path('d/f').stat().st_size, end=' '); os.unlink('d/f'); os.rmdir('d'); print(Path('d').exists())\"")"
# The VFS renames only under /srv and /mnt/disk; elsewhere it refuses.
expect rename-refused 1 "PermissionError: .*" "$(py -c "\"open('r.txt', 'w').write('r'); import os; os.rename('r.txt', 's.txt')\"")"
expect escape-write 1 "PermissionError: .*outside the working directory.*" "$(py -c "\"open('/etc/x', 'w')\"")"
expect escape-read 1 "PermissionError: .*outside the working directory.*" "$(py -c "\"open('../bin/cellbox', 'rb').read()\"")"
# Python escapes (`\n`) inside the shell's double quotes; strings the code
# needs are bound to names first, so no quote is nested.
expect handles 0 "handles ok 3001" "$(py -c "\"p = 'missing/x'; w = 'handles'; k = 'ok'; f = 'a.txt'; exec('n = 0\nfor i in range(1000):\n    try:\n        open(p)\n    except FileNotFoundError:\n        n += 1\nprint(w, k if n == 1000 else n, len(open(f).read()))')\"")"
expect too-deep 1 "OSError: Path too deep.*" "$(py -c "\"from pathlib import Path; Path('/'.join(['d'] * 40)).mkdir(parents=True)\"")"
expect script 0 "3007" "$(py -c "\"open('s.py', 'w').write('x = 1 + 2\nprint(x * 1000 + 7)\n')\"") ; $(py s.py)"
expect import 0 "imported 42" "$(py -c "\"open('helper.py', 'w').write('def f():\n    return 41\n')\"") ; $(py -c "\"import helper; print('imported', helper.f() + 1)\"")"
send "cd /
"
expect read-large 0 "large read True" "$(py -c "\"print('large', 'read', len(open('/bin/cellbox', 'rb').read()) > 100000)\"")"
expect root-read-only 1 "PermissionError: .*python --write.*" "$(py -c "\"open('/tmp/q.txt', 'w')\"")"
expect root-write-flag 0 "written 1" "$(py --write -c "\"open('/tmp/q.txt', 'w').write('q'); print('written', len(open('/tmp/q.txt').read()))\"")"

# ── Step 4: the interactive prompt ──────────────────────────────────────────
before_prompt="$(count ">>> ")"
RUNS=$((RUNS + 1))
send "python
"
wait_more ">>> " "$before_prompt" 60 || fail "repl: no prompt"
send "x = 5
def f():
    return x * 2

f() + 100
"
wait_more "^(>>> )?110$" 0 30 || fail "repl: state and multi-line block"
# Ctrl-D (byte 0x04) on an empty line exits 0. Input typed before the shell
# prompt returns would reach the exiting reader, so wait for the prompt.
shell_prompts="$(count "Cellos > ")"
send $'\x04'
wait_more "Cellos > " "$shell_prompts" 30 || fail "repl: Ctrl-D did not end python"
status repl-eof 0
RUNS=$((RUNS + 1))
send "python
"
wait_more ">>> " "$(count ">>> ")" 60 || fail "repl: no second prompt"
# Ctrl-C cancels the foreground child (the input owner's canonical rule).
shell_prompts="$(count "Cellos > ")"
send $'\x03'
wait_more "Cellos > " "$shell_prompts" 30 || fail "repl: Ctrl-C did not end python"
status repl-interrupt 130

# ── Every run: one domain each ──────────────────────────────────────────────
for ((i = 0; i < 40; i++)); do
    [[ "$(count "DOMAIN-FRAME-RELEASE: PASS")" -ge $((released_before + RUNS)) ]] && break
    sleep 0.25
done
released=$(($(count "DOMAIN-FRAME-RELEASE: PASS") - released_before))
[[ "$released" -ge "$RUNS" ]] || fail "$released of $RUNS python domains released"
echo "PYTHON-SMOKE: PASS (runs: $RUNS; log: $RAW_LOG)"
