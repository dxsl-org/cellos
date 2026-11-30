"""Judge /bin/python in the desktop Terminal (see scripts/x86/qemu-python-desktop.sh).

One boot of the desktop image built with CELLOS_PYTHON=require. Commands are typed
into the Terminal window (its shell starts at `/`). Every python run is read from
the kernel log: its Tier 2 admission line and the `Syscall::Exit ... with code N`
that follows it. File contents are checked by a second run that asserts them (exit
0 or 1), so nothing is read from pixels as text and the serial console is not
typed into (with the compositor up, the input service routes keys by focus).
Checks:
  * `python -c` prints into the Terminal window (rows appear) and never into the
    kernel log: the printed token is absent from the serial log;
  * a file written below the Terminal's cwd, a REPL session (state kept between
    lines) ended with Ctrl-D, `/` read-only without `--write` and writable with it;
  * every run is admitted to its own Tier 2 domain and exits; nothing faults.
Screenshots and the serial log stay in the work directory. Exit 0 PASS, 1 FAIL.
"""
import argparse
import re
import sys
import time
from pathlib import Path

from tier3_chrome_clipboard import TERMINAL_TASKBAR, text_rows
from tier3_vm import Vm

FAULT = re.compile(r"KERNEL PANIC|panicked at|\[fault\] Cell")
ADMITTED = "admitted cell 'python'"
EXIT = re.compile(r"Syscall::Exit: task \d+ exited with code (\d+)")
# Printed by python into the Terminal only; the typed command spells it differently.
TOKEN = "pyterm42"


def exit_codes(log: str) -> list:
    """The exit code of each python run, in order (None while one still runs)."""
    codes = []
    for part in log.split(ADMITTED)[1:]:
        found = EXIT.search(part)
        codes.append(int(found.group(1)) if found else None)
    return codes


def python_run(vm: Vm, line: str, seconds: float) -> int | None:
    """Type `line` (one python invocation) into the Terminal; its exit code."""
    runs = len(exit_codes(vm.log()))
    vm.type_text(line + "\n")
    if not vm.wait_for(lambda log: len(exit_codes(log)) > runs
                       and exit_codes(log)[runs] is not None, seconds):
        return None
    return exit_codes(vm.log())[runs]


def run(vm: Vm, slow: float) -> list:
    checks = []
    ready = vm.wait_for(lambda log: "Init: desktop launched" in log, 300 * slow)
    checks.append(("desktop-up", ready))
    if not ready:
        return checks
    time.sleep(20 * slow)
    vm.click(*TERMINAL_TASKBAR)
    surface = vm.wait_for(lambda log: "[terminal] Terminal surface ready" in log, 60 * slow)
    checks.append(("terminal-opened", surface))
    time.sleep(8 * slow)
    rows_before = len(text_rows(vm.screendump("before")))
    budget = 120 * slow

    code = python_run(vm, "python -c \"print('pyterm'+str(6*7))\"", budget)
    rows_after = len(text_rows(vm.screendump("printed")))
    print(f"[python-desktop] terminal rows {rows_before} -> {rows_after}", flush=True)
    checks.append(("c-runs", code == 0))
    checks.append(("output-in-terminal", rows_after >= rows_before + 2))
    checks.append(("output-not-in-kernel-log", TOKEN not in vm.log()))

    vm.type_text("cd /tmp\n")
    time.sleep(2 * slow)
    wrote = python_run(vm, "python -c \"open('d1.txt','w').write('pyfile'+str(6*7))\"", budget)
    kept = python_run(vm, "python -c \"assert open('d1.txt').read()=='pyfile42'\"", budget)
    checks.append(("write-below-cwd", (wrote, kept) == (0, 0)))

    runs = len(exit_codes(vm.log()))
    vm.type_text("python\n")
    vm.wait_for(lambda log: len(exit_codes(log)) > runs, 60 * slow)
    time.sleep(10 * slow)
    vm.type_text("x = 6\n")
    vm.type_text("open('d2.txt','w').write('repl'+str(x*7))\n")
    time.sleep(5 * slow)
    vm.press("ctrl", "d")
    vm.wait_for(lambda log: exit_codes(log)[runs:runs + 1] not in ([], [None]), budget)
    repl = exit_codes(vm.log())[runs:runs + 1]
    kept = python_run(vm, "python -c \"assert open('d2.txt').read()=='repl42'\"", budget)
    checks.append(("repl-state-and-ctrl-d", (repl, kept) == ([0], 0)))

    vm.type_text("cd /\n")
    time.sleep(2 * slow)
    refused = python_run(vm, "python -c \"open('/tmp/d3.txt','w')\"", budget)
    checks.append(("root-read-only", refused == 1))
    allowed = python_run(vm, "python --write -c \"open('/tmp/d4.txt','w').write('w')\"", budget)
    checks.append(("root-write-flag", allowed == 0))

    log = vm.log()
    codes = exit_codes(log)
    print(f"[python-desktop] runs {len(codes)}, exit codes {codes}", flush=True)
    checks.append(("every-run-admitted-and-exited", len(codes) == 7 and None not in codes))
    checks.append(("no-fault", not FAULT.search(log)))
    return checks


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--iso", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--accel", choices=("kvm", "tcg"), default="kvm")
    args = parser.parse_args()
    accel = Vm.KVM if args.accel == "kvm" else Vm.TCG
    slow = 1 if args.accel == "kvm" else 6
    vm = Vm(args.qemu, args.iso, args.work, f"python-{args.accel}", memory="2048M",
            extra=("-smp", "2"), accel=accel)
    try:
        checks = run(vm, slow)
    finally:
        vm.stop()
    for name, ok in checks:
        print(f"[python-desktop] {name}: {'PASS' if ok else 'FAIL'}", flush=True)
    passed = all(ok for _, ok in checks)
    print(f"PYTHON-DESKTOP: {'PASS' if passed else 'FAIL'} ({args.accel}; log: {vm.serial_log})")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
