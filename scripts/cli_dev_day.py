#!/usr/bin/env python3
"""P9 acceptance driver: one developer day on the Cellos CLI (scripts/qemu-cli-dev-day.sh).

Boots a dev sshd image in QEMU and works in it the way a developer would: two
interactive `ssh -tt` sessions side by side (A edits and commits, B watches a log),
plus exec and sftp connections. Each step prints PASS or FAIL; the exit status is 0
only when every step passes.
"""
import argparse
import os
import pty
import re
import select
import socket
import subprocess
import sys
import time

ANSI = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]|\x1b[78=>]|\r")
PROMPT = r"Cellos > $"
results = []


def check(name, ok, detail=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + ("" if ok else f"  :: {detail[-700:]!r}"), flush=True)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Ssh:
    def __init__(self, port, key):
        self.opts = ["-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                     "-o", "LogLevel=ERROR", "-o", "IdentitiesOnly=yes", "-i", key]
        self.port = str(port)

    def tty(self):
        return ["ssh", "-tt", *self.opts, "-p", self.port, "dev@127.0.0.1"]

    def exec(self, command, timeout=120, stdin=None):
        r = subprocess.run(["ssh", *self.opts, "-p", self.port, "dev@127.0.0.1", command],
                           capture_output=True, text=True, timeout=timeout, input=stdin)
        return r.returncode, r.stdout, r.stderr

    def sftp(self, batch, timeout=300):
        r = subprocess.run(["sftp", *self.opts, "-P", self.port, "-b", "-", "dev@127.0.0.1"],
                           capture_output=True, text=True, timeout=timeout, input=batch)
        return r.returncode, r.stdout + r.stderr


class Term:
    """One interactive session; keys are written one at a time, as a terminal sends them."""

    def __init__(self, argv):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvp(argv[0], argv)
        self.buf = b""

    def read(self, secs):
        end = time.time() + secs
        while time.time() < end:
            ready, _, _ = select.select([self.fd], [], [], 0.1)
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    return
                if not data:
                    return
                self.buf += data

    def text(self):
        return ANSI.sub(b"", self.buf).decode("utf-8", "replace")

    def wait(self, pattern, secs=30):
        end = time.time() + secs
        while time.time() < end:
            if re.search(pattern, self.text(), re.M):
                return True
            self.read(0.3)
        return False

    def send(self, data, pause=0.15):
        for key in re.findall(r"\x1b\[[0-9;]*[A-Za-z~]|.", data, re.S):
            os.write(self.fd, key.encode())
            time.sleep(0.03)
        time.sleep(pause)

    def run(self, keys, expect=PROMPT, secs=60):
        """Type `keys`; wait for `expect` in what the session prints after them."""
        self.buf = b""
        self.send(keys)
        return self.wait(expect, secs), self.text()

    def lines(self, lines, expect=PROMPT, secs=60):
        """Type several lines (a heredoc body, a multi-line command) as one step."""
        self.buf = b""
        for line in lines:
            self.send(line + "\r", 0.3)
        return self.wait(expect, secs), self.text()

    def close(self):
        try:
            self.send("exit\r", 0.5)
            os.kill(self.pid, 9)
        except OSError:
            pass
        os.waitpid(self.pid, 0)


def boot(args, port):
    log = open(os.path.join(args.work, "qemu.log"), "wb")
    qemu = subprocess.Popen([
        "qemu-system-riscv64", "-machine", "virt", "-m", "512M", "-bios", "default", "-nographic",
        "-kernel", args.kernel,
        "-drive", f"file={args.disk},format=raw,id=hd0,if=none", "-device", "virtio-blk-device,drive=hd0",
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{port}-:22", "-device", "virtio-net-device,netdev=n0",
    ], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    end = time.time() + 300
    while time.time() < end:
        if b"TCP listener active on 0.0.0.0:22" in open(log.name, "rb").read():
            time.sleep(2)
            return qemu
        if qemu.poll() is not None:
            break
        time.sleep(1)
    check("sshd up", False, open(log.name, "rb").read()[-800:].decode("utf-8", "replace"))
    qemu.kill()
    qemu.wait()
    return None


def day(ssh, work):
    a = Term(ssh.tty())
    check("session A prompt", a.wait(PROMPT, 90), a.text())
    b = Term(ssh.tty())
    check("session B prompt beside A", b.wait(PROMPT, 90), b.text())

    # Morning: a repository and the first code, written with a heredoc.
    ok, out = a.run("rm -r /data/proj; mkdir /data/proj; cd /data/proj; git init -q -b main; "
                    "git config user.name Dev; git config user.email dev@cellos; echo rc=$?\r", r"^rc=0$")
    check("git init in /data/proj", ok, out)
    ok, out = a.lines(["cat > calc.py <<'EOF'", "def add(a, b):", "    return a + b",
                       "", "print(add(2, 3))", "EOF", "wc -l calc.py"], r"^\s*4 calc.py$")
    check("heredoc writes calc.py", ok, out)
    ok, out = a.run("git add .; git commit -qm 'add calc'; git log --oneline | wc -l\r", r"^\s*1$")
    check("first commit", ok, out)

    # Editing with sed, searching with grep and find.
    ok, out = a.run("sed -i 's/a, b/a, b=0/' calc.py; git status -s; grep -rn 'b=0' .\r",
                    r"^ M calc.py$[\s\S]*calc.py:1:def add\(a, b=0\):$")
    check("sed -i edits, git status sees it, grep -rn finds it", ok, out)
    ok, out = a.run("touch stamp; sleep 2; echo notes > notes.txt; find . -newer stamp -name '*.txt'; echo end\r",
                    r"notes\.txt$\s*^end$")
    check("find -newer lists only the file written after the stamp", ok, out)

    # A change moved as a diff: git diff > file, restore, patch it back.
    ok, out = a.run("git diff > /data/fix.diff; git restore calc.py; git status -s calc.py; "
                    "patch -p1 -i /data/fix.diff; git diff --stat | tail -1\r",
                    r"1 file changed, 1 insertion\(\+\), 1 deletion\(-\)")
    check("git diff | restore | patch -p1 reapplies the change", ok, out)
    ok, out = a.run("git commit -qam 'default b'; git log --oneline | cut -d' ' -f2-\r", r"^default b$\s*^add calc$")
    check("second commit and git log", ok, out)

    # A build script with arguments and set -e.
    ok, out = a.lines(["cat > build.sh <<'EOF'", "set -e", 'echo "build $1 ($# args)"',
                       "python calc.py > out.txt", "false", "echo unreachable", "EOF",
                       "sh build.sh release fast; echo rc=$?; cat out.txt"], r"^rc=1$\s*^5$")
    check("sh build.sh ARGS: $1/$#, python runs, set -e stops at false",
          ok and "build release (2 args)" in out and not re.search(r"^unreachable$", out, re.M), out)

    # A #! python tool next to the code.
    ok, out = a.lines(["cat > stats.py <<'EOF'", "#!/usr/bin/env python3", "import sys", "from pathlib import Path",
                       "for name in sys.argv[1:]:",
                       "    print(name, len(Path(name).read_text().splitlines()))", "EOF",
                       "./stats.py calc.py build.sh; echo rc=$?"], r"^calc.py 4$\s*^build.sh 5$\s*^rc=0$")
    check("#! python script with arguments", ok, out)

    # A background job writes a log; session B follows it.
    a.lines(["cat > job.py <<'EOF'", "import time", "for i in range(1, 6):",
             "    print('tick', i)", "    time.sleep(1)", "EOF"])
    # `[N] TID` goes to stderr: over ssh it may land after the next prompt on the same line.
    ok, out = a.run("python job.py > job.log &\r", r"\[\d+\] \d+$")
    check("background job starts", ok, out)
    ok, out = b.run("tail -f /data/proj/job.log\r", r"^tick 5$", 90)
    check("B: tail -f follows A's background job to its end", ok, out)
    ok, out = b.run("\x03", PROMPT, 15)
    check("B: Ctrl-C ends tail -f", ok, out)
    ok, out = a.run("jobs; echo jobs-done\r", r"^jobs-done$")
    check("A: jobs after the job ended", ok, out)

    # Interactive comforts: Tab completion and Ctrl-R.
    ok, out = a.run("ech\ttab-cmd\r", r"^tab-cmd$")
    check("Tab completes a command name", ok, out)
    ok, out = a.run("wc -l stat\t\r", r"^\s*5 stats\.py$")
    check("Tab completes a file name", ok, out)
    a.run("echo ctrlr-marker-7\r", r"^ctrlr-marker-7$")
    a.run("echo something-else\r", r"^something-else$")
    a.buf = b""
    a.send("\x12ctrlr-ma", 0.5)
    ok, out = a.run("\r", r"^ctrlr-marker-7$")
    check("Ctrl-R finds an earlier line and runs it", ok, out)

    # Evening: fetch the repository with sftp, check it with the host's git.
    local = os.path.join(work, "proj")
    rc, out = ssh.sftp(f"get -r /data/proj {local}\n")
    check("sftp get -r the repository", rc == 0 and os.path.isdir(os.path.join(local, ".git")), out)
    r = subprocess.run(["git", "-C", local, "fsck", "--strict"], capture_output=True, text=True)
    check("host git fsck --strict", r.returncode == 0, r.stdout + r.stderr)
    r = subprocess.run(["git", "-C", local, "log", "--format=%s"], capture_output=True, text=True)
    check("host git log matches", r.stdout == "default b\nadd calc\n", r.stdout + r.stderr)
    r = subprocess.run(["git", "-C", local, "diff", "--quiet", "HEAD", "--", "calc.py"], capture_output=True, text=True)
    check("host sees calc.py as committed", r.returncode == 0, r.stdout + r.stderr)

    rc, so, se = ssh.exec("rm -r /data/proj; rm /data/fix.diff; echo cleaned")
    check("cleanup over exec", rc == 0 and "cleaned" in so, so + se)
    b.close()
    ok, out = a.run("echo a-alive\r", r"^a-alive$")
    check("A alive after B left", ok, out)
    a.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--disk", required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--work", required=True)
    args = parser.parse_args()
    port = free_port()
    qemu = boot(args, port)
    if qemu is None:
        return 1
    try:
        day(Ssh(port, args.key), args.work)
    finally:
        qemu.kill()
        qemu.wait()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if results and all(results) else 1


sys.exit(main())
