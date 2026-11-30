"""Drive the hostile session in the x86 desktop Terminal (see qemu-python-hostile.sh).

Commands are typed into a Terminal window. With the compositor up the serial
console carries only the kernel log, so a run's status is the
`Syscall::Exit ... code N` line after its Tier 2 admission line, and program
output is not visible to the runner (output expectations are checked on RV64).
Usage: python_hostile_desktop.py --iso ISO --work DIR [--accel kvm|tcg] [--qemu BIN]
Exit 0 PASS, 1 FAIL.
"""
import argparse
import sys
import time
from pathlib import Path

import python_hostile_session as session
from python_desktop_check import exit_codes
from tier3_chrome_clipboard import TERMINAL_TASKBAR
from tier3_vm import Vm


class Desktop:
    target = "desktop"
    types_slowly = True
    parallel_shells = True

    def __init__(self, vm: Vm, slow: float):
        self.vm = vm
        self.slow = slow
        self.unfinished = 0

    def runs(self) -> list:
        return exit_codes(self.vm.log())

    def shell(self, line: str):
        self.vm.type_text(line + "\n")
        time.sleep(1.5 * self.slow)

    def await_run(self, before: int, seconds: float) -> int | None:
        done = lambda log: len(exit_codes(log)) > before and exit_codes(log)[before] is not None
        if not self.vm.wait_for(done, seconds):
            return None
        return self.runs()[before]

    def admitted(self, before: int, seconds: float) -> bool:
        return self.vm.wait_for(lambda log: len(exit_codes(log)) > before, seconds)

    def ended_by_interrupt(self, before: int) -> int | None:
        """After Ctrl-C: the exit status, or 130 when the run ended without one.
        The input owner cancels the foreground cell, and a cancelled cell logs
        no `Syscall::Exit` line (RV64 shows 130 for the same run); the corpus's
        write_stopped_check proves the writer is gone."""
        status = self.await_run(before, 20 * self.slow)
        return 130 if status is None else status

    def python(self, line: str, interrupt: float | None) -> tuple:
        before = len(self.runs())
        self.vm.type_text(line + "\n")
        if interrupt is None:
            status = self.await_run(before, 600 * self.slow)
        elif self.admitted(before, 120 * self.slow):
            time.sleep(interrupt * self.slow)
            self.vm.press("ctrl", "c")
            status = self.ended_by_interrupt(before)
        else:
            status = None
        self.unfinished += status is None
        return status, None

    def repl(self, lines: list, end: str, pause: float) -> int | None:
        before = len(self.runs())
        self.vm.type_text("python\n")
        if not self.admitted(before, 120 * self.slow):
            return None
        time.sleep(10 * self.slow)
        for line in lines:
            self.vm.type_text(line + "\n")
        time.sleep(pause * self.slow)
        if end == "eof":
            self.vm.press("ctrl", "d")
            return self.await_run(before, 60 * self.slow)
        self.vm.press("ctrl", "c")
        return self.ended_by_interrupt(before)

    def concurrent(self, count: int, setup: str, line: str):
        """`line` in this Terminal, then in `count - 1` new ones (each taskbar
        click spawns a Terminal, which takes the focus)."""
        surfaces = lambda log: log.count("[terminal] Terminal surface ready")
        self.vm.type_text(line + "\n")
        time.sleep(3 * self.slow)
        for _ in range(count - 1):
            before = surfaces(self.vm.log())
            self.vm.click(*TERMINAL_TASKBAR)
            self.vm.wait_for(lambda log: surfaces(log) > before, 60 * self.slow)
            time.sleep(8 * self.slow)
            self.shell(setup)
            self.vm.type_text(line + "\n")
            time.sleep(3 * self.slow)
        time.sleep(10 * self.slow)

    def log(self) -> str:
        return self.vm.log()

    def all_exited(self) -> bool:
        return self.unfinished == 0

    def free_kib(self):
        return None

    def listing(self, _path: str):
        return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--iso", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--accel", choices=("kvm", "tcg"), default="kvm")
    args = parser.parse_args()
    slow = 1 if args.accel == "kvm" else 6
    vm = Vm(args.qemu, args.iso, args.work, f"hostile-{args.accel}", memory="2048M",
            extra=("-smp", "2"), accel=Vm.KVM if args.accel == "kvm" else Vm.TCG)
    results = []
    try:
        if vm.wait_for(lambda log: "Init: desktop launched" in log, 300 * slow):
            time.sleep(20 * slow)
            vm.click(*TERMINAL_TASKBAR)
            if vm.wait_for(lambda log: "[terminal] Terminal surface ready" in log, 60 * slow):
                time.sleep(8 * slow)
                results = session.run(Desktop(vm, slow))
    finally:
        vm.stop()
    passed = bool(results) and all(ok is not False for _, ok, _ in results)
    print(f"PYTHON-HOSTILE: {'PASS' if passed else 'FAIL'} ({args.accel}; log: {vm.serial_log})")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
