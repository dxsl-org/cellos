"""Drive the hostile session on RV64 over the serial console (QEMU virt).

The shell session and the kernel log share the UART here. A run's status is
the `RC-<nonce>-N` line the runner's own `echo` prints after it; the nonce is
random per boot, so a script cannot forge it. Program output is every line
between the typed command and that status line.
Usage: python_hostile_rv64.py --kernel ELF --disk IMG --work DIR [--qemu BIN]
Exit 0 PASS, 1 FAIL.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

import python_hostile_session as session

PROMPT = "Cellos > "
PREFIX = re.compile(r"^(USER[:+] )")
FREE = re.compile(r"^(USER[:+] )?Mem \(KiB\):\s+(\d+)\s+(\d+)\s+(\d+)$", re.M)


class Serial:
    target = "rv64"
    types_slowly = False
    parallel_shells = False

    def __init__(self, qemu: str, kernel: Path, disk: Path, log: Path):
        self.nonce = os.urandom(6).hex()
        self.unfinished = 0
        self.buffer = ""
        self.lock = threading.Lock()
        self.log_file = log.open("w", encoding="utf-8", errors="replace")
        self.proc = subprocess.Popen(
            [qemu, "-machine", "virt", "-m", "256M", "-smp", "1", "-display", "none",
             "-bios", "default", "-kernel", str(kernel),
             "-drive", f"file={disk},format=raw,id=hd0,if=none", "-device", "virtio-blk-device,drive=hd0",
             "-netdev", "user,id=net0,restrict=on", "-device", "virtio-net-device,netdev=net0",
             "-object", "rng-builtin,id=rng0", "-device", "virtio-rng-device,rng=rng0",
             "-serial", "stdio", "-monitor", "none"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        while chunk := self.proc.stdout.read1(4096):
            text = chunk.decode("utf-8", "replace").replace("\r", "").replace("\0", "")
            with self.lock:
                self.buffer += text
            self.log_file.write(text)
            self.log_file.flush()

    def text(self, start: int = 0) -> str:
        with self.lock:
            return self.buffer[start:]

    def send(self, data: str, chunk: int = 64):
        raw = data.encode()
        for at in range(0, len(raw), chunk):
            self.proc.stdin.write(raw[at:at + chunk])
            self.proc.stdin.flush()
            time.sleep(0.02)

    def wait(self, pattern: str, start: int, seconds: float) -> re.Match | None:
        regex = re.compile(pattern, re.M)
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if match := regex.search(self.text(start)):
                return match
            time.sleep(0.1)
        return None

    def await_status(self, start: int, seconds: float) -> tuple:
        """(status, program lines) once the nonce status line follows `start`."""
        match = self.wait(rf"^(USER[:+] )?RC-{self.nonce}-(\d+)$", start, seconds)
        if match is None:
            return None, []
        # The first line is the typed command's echo.
        lines = self.text(start)[:match.start()].splitlines()[1:]
        return int(match.group(2)), [PREFIX.sub("", line) for line in lines]

    # ── console interface (python_hostile_session) ──────────────────────────
    def shell(self, line: str):
        start = len(self.text())
        self.send(line + "\n")
        self.wait(re.escape(PROMPT), start + len(line), 60)

    def python(self, line: str, interrupt: float | None) -> tuple:
        """Without an interrupt the status request rides on the same line, so a
        script that prints a prompt cannot make the runner type into it."""
        start = len(self.text())
        if interrupt is None:
            self.send(f"{line}; echo RC-{self.nonce}-$?\n")
            result = self.await_status(start, 600)
        else:
            self.send(line + "\n")
            self.wait(session.ADMITTED.pattern, start, 120)
            time.sleep(interrupt)
            sent = len(self.text())
            self.send("\x03")
            self.wait(re.escape(PROMPT), sent, 60)
            mark = len(self.text())
            self.send(f"echo RC-{self.nonce}-$?\n")
            result = self.await_status(mark, 30)
        self.unfinished += result[0] is None
        return result

    def repl(self, lines: list, end: str, pause: float) -> int | None:
        start = len(self.text())
        self.send("python\n")
        if self.wait(r">>> ", start, 120) is None:
            return None
        for line in lines:
            # The echo of a 64 KiB line takes minutes at UART speed: wait for the
            # next prompt before the next key, not a fixed time.
            mark = len(self.text())
            self.send(line + "\n", chunk=512)
            self.wait(r"(>>> |\.\.\. )", mark + len(line), 300)
        time.sleep(pause)
        mark = len(self.text())
        self.send("\x04" if end == "eof" else "\x03")
        if self.wait(re.escape(PROMPT), mark, 60) is None:
            return None
        # Bytes typed while python's reader is still closing reach that reader,
        # not the shell (the 64 KiB case left only one byte of the next line).
        time.sleep(2)
        start = len(self.text())
        self.send(f"echo RC-{self.nonce}-$?\n")
        return self.await_status(start, 30)[0]

    def log(self) -> str:
        return "\n".join(line for line in self.text().splitlines() if not PREFIX.match(line))

    def all_exited(self) -> bool:
        """Every run returned a status (a hung run leaves none)."""
        return self.unfinished == 0

    def free_kib(self) -> int | None:
        start = len(self.text())
        self.send(f"free; echo RC-{self.nonce}-$?\n")
        self.await_status(start, 60)
        match = FREE.search(self.text(start))
        return int(match.group(4)) if match else None

    def listing(self, path: str) -> list | None:
        """Entry names `ls PATH` printed (session lines only: the kernel log
        interleaves its own); [] when the path does not exist."""
        start = len(self.text())
        self.send(f"ls {path}; echo RC-{self.nonce}-$?\n")
        status, _ = self.await_status(start, 60)
        if status is None:
            return None
        session = [PREFIX.sub("", line) for line in self.text(start).splitlines()[1:] if PREFIX.match(line)]
        names = []
        for line in session:
            if line.startswith(f"RC-{self.nonce}-") or line.startswith(PROMPT):
                break
            names += line.split()
        return names if status == 0 else []

    def stop(self):
        self.proc.kill()
        self.log_file.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--qemu", default="qemu-system-riscv64")
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    disk = args.work / "disk.img"
    shutil.copyfile(args.disk, disk)
    console = Serial(args.qemu, args.kernel, disk, args.work / "rv64-serial.log")
    try:
        if console.wait(re.escape(PROMPT), 0, 180) is None:
            print("[python-hostile] shell prompt not reached", flush=True)
            return 1
        time.sleep(1)
        results = session.run(console)
    finally:
        console.stop()
    passed = all(ok is not False for _, ok, _ in results)
    print(f"PYTHON-HOSTILE: {'PASS' if passed else 'FAIL'} (rv64; log: {args.work / 'rv64-serial.log'})")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
