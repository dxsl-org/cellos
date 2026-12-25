#!/usr/bin/env python3
"""P9 acceptance driver: one developer day on the Cellos CLI (scripts/qemu-cli-dev-day.sh).

Boots a dev sshd image in QEMU (riscv64 or x86_64) and works in it the way a
developer would: two interactive `ssh -tt` sessions side by side (A edits and
commits, B watches a log), plus exec and sftp connections. On x86_64, also
verifies the default-off security lifecycle on the local serial console before
and after the 24 developer-day steps. Each step prints PASS or FAIL; the exit
status is 0 only when every step passes.
"""
import argparse
import http.server
import os
import pty
import re
import secrets
import select
import shutil
import socket
import subprocess
import sys
import threading
import time

ANSI = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]|\x1b[78=>]|\r")
USER_PREFIX = re.compile(r"^USER[:+] ", re.M)
PROMPT = r"Cellos > $"
results = []


def check(name, ok, detail=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + ("" if ok else f"  :: {detail[-700:]!r}"), flush=True)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class HostGitHttpServer:
    """Loopback/SLIRP-reachable Smart HTTP Git server backed by real git-http-backend."""

    def __init__(self, work):
        self.root = os.path.join(work, "git-http-root")
        os.makedirs(self.root, exist_ok=True)
        self.bare = os.path.join(self.root, "net-upstream.git")
        self.seed = os.path.join(work, "git-http-seed")
        exec_path = subprocess.check_output(["git", "--exec-path"], text=True).strip()
        self.backend = os.path.join(exec_path, "git-http-backend")
        subprocess.check_call(["git", "init", "-q", "--bare", "-b", "main", self.bare])
        subprocess.check_call(["git", "-C", self.bare, "config", "http.receivepack", "true"])
        subprocess.check_call(["git", "init", "-q", "-b", "main", self.seed])
        subprocess.check_call(["git", "-C", self.seed, "config", "user.name", "HostCI"])
        subprocess.check_call(["git", "-C", self.seed, "config", "user.email", "ci@host"])
        with open(os.path.join(self.seed, "hello.txt"), "w", encoding="utf-8") as fh:
            fh.write("from host upstream\n")
        subprocess.check_call(["git", "-C", self.seed, "add", "hello.txt"])
        subprocess.check_call(["git", "-C", self.seed, "commit", "-qm", "host seed"])
        subprocess.check_call(["git", "-C", self.seed, "push", "-q", self.bare, "main"])

        project_root = self.root
        backend_bin = self.backend

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, fmt, *a):
                pass

            def _handle(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length) if length > 0 else b""
                path_info, _, query = self.path.partition("?")
                env = os.environ.copy()
                env.update({
                    "GIT_PROJECT_ROOT": project_root,
                    "GIT_HTTP_EXPORT_ALL": "1",
                    "REQUEST_METHOD": self.command,
                    "PATH_INFO": path_info,
                    "QUERY_STRING": query,
                    "CONTENT_TYPE": self.headers.get("Content-Type", ""),
                    "CONTENT_LENGTH": str(len(body)),
                    "REMOTE_USER": "dev",
                })
                proc = subprocess.run([backend_bin], input=body, capture_output=True, env=env)
                raw = proc.stdout
                sep = raw.find(b"\r\n\r\n")
                step = 4
                if sep == -1:
                    sep = raw.find(b"\n\n")
                    step = 2
                hdr_raw = raw[:sep].decode("iso-8859-1", "replace") if sep != -1 else ""
                resp_body = raw[sep + step:] if sep != -1 else raw
                status = 200
                headers = []
                for line in hdr_raw.splitlines():
                    if line.lower().startswith("status:"):
                        try:
                            status = int(line.split(":", 1)[1].strip().split()[0])
                        except ValueError:
                            status = 200
                    elif ":" in line:
                        k, v = line.split(":", 1)
                        headers.append((k.strip(), v.strip()))
                self.send_response(status)
                for k, v in headers:
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(resp_body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(resp_body)

            def do_GET(self):
                self._handle()

            def do_POST(self):
                self._handle()

        self.httpd = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    def push_host_commit(self, filename, content, message):
        subprocess.check_call(["git", "-C", self.seed, "pull", "-q", self.bare, "main"])
        with open(os.path.join(self.seed, filename), "w", encoding="utf-8") as fh:
            fh.write(content)
        subprocess.check_call(["git", "-C", self.seed, "add", filename])
        subprocess.check_call(["git", "-C", self.seed, "commit", "-qm", message])
        subprocess.check_call(["git", "-C", self.seed, "push", "-q", self.bare, "main"])

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


class Ssh:
    def __init__(self, port, key):
        self.opts = ["-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                     "-o", "LogLevel=ERROR", "-o", "IdentitiesOnly=yes",
                     "-o", "ConnectTimeout=15", "-i", key]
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


class SerialConsole:
    """Drive the x86_64 local serial console via QEMU's stdin and log file."""

    def __init__(self, qemu, log_path):
        self.qemu = qemu
        self.log_path = log_path
        self.nonce = secrets.token_hex(6)

    def raw(self):
        with open(self.log_path, "rb") as f:
            return f.read()

    def clean(self):
        data = self.raw().replace(b"\x00", b"")
        text = ANSI.sub(b"", data).decode("utf-8", "replace")
        return USER_PREFIX.sub("", text)

    def wait_raw(self, needle, secs=180):
        end = time.time() + secs
        while time.time() < end:
            if needle in self.raw():
                return True
            if self.qemu.poll() is not None:
                return False
            time.sleep(0.5)
        return False

    def wait_clean(self, pattern, secs=180):
        end = time.time() + secs
        while time.time() < end:
            if re.search(pattern, self.clean(), re.M):
                return True
            if self.qemu.poll() is not None:
                return False
            time.sleep(0.5)
        return False

    def run(self, command, secs=90):
        """Run one shell command on the local serial console; return (rc, output_slice)."""
        before = self.clean()
        marker = f"SERIAL-RC-{self.nonce}-"
        before_count = len(re.findall(rf"^{re.escape(marker)}[0-9]+$", before, re.M))
        sep = "\n" if command.rstrip().endswith("&") else " ; "
        payload = f"{command}{sep}echo {marker}$?\n".encode("utf-8")
        self.qemu.stdin.write(payload)
        self.qemu.stdin.flush()
        end = time.time() + secs
        while time.time() < end:
            now = self.clean()
            matches = re.findall(rf"^{re.escape(marker)}([0-9]+)$", now, re.M)
            if len(matches) > before_count:
                return int(matches[-1]), now[len(before):]
            if self.qemu.poll() is not None:
                return None, now[len(before):]
            time.sleep(0.25)
        return None, self.clean()[len(before):]


def resolve_qemu(default_bin, firmware_file=None):
    override = os.environ.get("QEMU_BIN", "").strip()
    if override:
        return override
    found = shutil.which(default_bin)
    if firmware_file and found and found != f"/usr/bin/{default_bin}":
        prefix = os.path.dirname(os.path.dirname(os.path.realpath(found)))
        sys_bin = f"/usr/bin/{default_bin}"
        if (not os.path.exists(os.path.join(prefix, "share", "qemu", firmware_file))
                and os.path.isfile(sys_bin) and os.access(sys_bin, os.X_OK)):
            return sys_bin
    return default_bin


def x86_accel_args():
    accel = os.environ.get("X86_ACCEL", "")
    cpu = os.environ.get("X86_CPU_MODEL", "")
    if not accel:
        accel = "kvm" if os.access("/dev/kvm", os.W_OK) else ""
    if not cpu:
        cpu = "host" if accel == "kvm" else "qemu64,+pdpe1gb,+smep,+smap,+umip"
    args = []
    if accel:
        args += ["-accel", accel]
    args += ["-cpu", cpu]
    return args


def boot_riscv64(args, port):
    log = open(os.path.join(args.work, "qemu.log"), "wb")
    qemu = subprocess.Popen([
        resolve_qemu("qemu-system-riscv64"), "-machine", "virt", "-m", "512M", "-bios", "default", "-nographic",
        "-kernel", args.kernel,
        "-drive", f"file={args.disk},format=raw,id=hd0,if=none", "-device", "virtio-blk-device,drive=hd0",
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{port}-:22", "-device", "virtio-net-device,netdev=n0",
    ], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    end = time.time() + 300
    while time.time() < end:
        if b"TCP listener active on 0.0.0.0:22" in open(log.name, "rb").read():
            time.sleep(2)
            return qemu, None
        if qemu.poll() is not None:
            break
        time.sleep(1)
    check("sshd up", False, open(log.name, "rb").read()[-800:].decode("utf-8", "replace"))
    qemu.kill()
    qemu.wait()
    return None, None


def boot_x86_64(args, port):
    log_path = os.path.join(args.work, "qemu.log")
    log = open(log_path, "wb")
    qemu = subprocess.Popen([
        resolve_qemu("qemu-system-x86_64", "bios-256k.bin"), "-machine", "q35", *x86_accel_args(),
        "-m", "512M", "-nographic", "-no-reboot",
        "-cdrom", args.iso, "-boot", "d",
        "-drive", f"file={args.disk},format=raw,id=hd0,if=none",
        "-device", "virtio-blk-pci,drive=hd0",
        "-nic", "none",
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{port}-:22",
        "-device", "virtio-net-pci,netdev=n0",
    ], stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT, bufsize=0)
    console = SerialConsole(qemu, log_path)
    if not console.wait_clean(r"Cellos > ", 240):
        check("x86 serial shell prompt", False, console.clean()[-800:])
        qemu.kill()
        qemu.wait()
        return None, None
    time.sleep(1)
    return qemu, console


def x86_enable_lifecycle(console, ssh, pubkey_path):
    """Verify default-off boot posture, explicit local enable, and remote-tamper refusal."""
    boot_raw = console.raw()
    check(
        "x86 default-off at boot (no sshd listener)",
        b"TCP listener active on 0.0.0.0:22" not in boot_raw,
        console.clean()[-600:],
    )

    rc, out = console.run("sshd status")
    check(
        "x86 sshd status reports disabled and inactive",
        rc == 0 and "state: disabled" in out and "listener: inactive" in out,
        f"rc={rc} out={out}",
    )

    rc, out = console.run("sshd")
    check(
        "x86 daemon refused while disabled",
        rc == 1 and "disabled by default" in out and b"TCP listener active on 0.0.0.0:22" not in console.raw(),
        f"rc={rc} out={out}",
    )

    rc_clr, out_clr = console.run("sshd key clear")
    rc_en, out_en = console.run("sshd enable")
    check(
        "x86 enable refused without an authorized key",
        rc_clr == 0 and rc_en == 1 and "cannot enable without an authorized key" in out_en,
        f"clr=({rc_clr},{out_clr}) en=({rc_en},{out_en})",
    )

    pubkey_line = ""
    with open(pubkey_path, "r", encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("ssh-ed25519 "):
                pubkey_line = line.strip()
                break
    check("pubkey file has ssh-ed25519 line", bool(pubkey_line), pubkey_path)
    if not pubkey_line:
        return False

    rc, out = console.run(f'sshd enable --key "{pubkey_line}"')
    check(
        "x86 local console enables sshd with key",
        rc == 0 and "sshd: enabled (1 authorized key(s))" in out,
        f"rc={rc} out={out}",
    )

    rc, out = console.run("sshd &")
    up = rc == 0 and console.wait_raw(b"TCP listener active on 0.0.0.0:22", 60)
    check("x86 local console starts sshd listener", up, f"rc={rc} tail={console.clean()[-500:]}")
    if not up:
        return False
    time.sleep(2)

    rc, out = console.run("sshd status")
    check(
        "x86 sshd status reports enabled and active listener",
        rc == 0 and "state: enabled" in out and "listener: active on 0.0.0.0:22" in out,
        f"rc={rc} out={out}",
    )

    rc, so, se = ssh.exec("sshd disable")
    check(
        "x86 remote ssh refused from administering sshd",
        rc == 126 and "local" in (so + se).lower(),
        f"rc={rc} out={so!r} err={se!r}",
    )
    rc, so, se = ssh.exec("echo still-up")
    check("x86 ssh still serves after refused remote disable", rc == 0 and "still-up" in so, so + se)
    return True


def x86_disable_lifecycle(console, ssh):
    rc, out = console.run("sshd disable")
    check("x86 local console disables sshd", rc == 0 and "sshd: disabled" in out, f"rc={rc} out={out}")
    rc, so, se = ssh.exec("echo after-disable", timeout=30)
    check(
        "x86 ssh rejects new connections after disable",
        rc != 0 and "after-disable" not in so,
        f"rc={rc} out={so!r} err={se!r}",
    )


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

    # Networked git over Smart HTTP to the host's real git-http-backend (10.0.2.2).
    git_srv = HostGitHttpServer(work)
    try:
        net_url = f"http://10.0.2.2:{git_srv.port}/net-upstream.git"
        ok, out = a.run(
            f"rm -r /data/netrepo; git clone {net_url} /data/netrepo && "
            "cd /data/netrepo && ls .git/objects/pack && cat hello.txt && echo net-clone-ok\r",
            r"^net-clone-ok$",
            120,
        )
        check("git clone over Smart HTTP (10.0.2.2) indexes pack and checks out",
              ok and "from host upstream" in out and ".idx" in out, out)

        ok, out = a.run(
            "git config user.name Dev; git config user.email dev@cellos; "
            "echo cellos-net > from_cellos.txt; git add from_cellos.txt; "
            "git commit -qm 'cellos net push' && git push && echo net-push-ok\r",
            r"^net-push-ok$",
            120,
        )
        check("git push over Smart HTTP to host git-http-backend", ok, out)
        r = subprocess.run(["git", "-C", git_srv.bare, "fsck", "--strict"], capture_output=True, text=True)
        check("host bare repo fsck --strict after Cellos git push", r.returncode == 0, r.stdout + r.stderr)

        git_srv.push_host_commit("host_update.txt", "concurrent host edit\n", "host concurrent")
        ok, out = a.run(
            "echo local-edit > local_rebase.txt; git add local_rebase.txt; "
            "git commit -qm 'cellos rebased' && git pull --rebase && "
            "git tag v1.0 && git push && git push --tags && cat host_update.txt && echo net-pull-ok\r",
            r"^net-pull-ok$",
            120,
        )
        check("git pull --rebase + tag + push over Smart HTTP",
              ok and "concurrent host edit" in out, out)

        r = subprocess.run(["git", "-C", git_srv.bare, "log", "--format=%s", "main"], capture_output=True, text=True)
        check("host bare repo log matches rebased history",
              r.stdout == "cellos rebased\nhost concurrent\ncellos net push\nhost seed\n",
              r.stdout + r.stderr)
        r = subprocess.run(["git", "-C", git_srv.bare, "tag"], capture_output=True, text=True)
        check("host bare repo received pushed tag v1.0", "v1.0" in r.stdout.splitlines(), r.stdout + r.stderr)
        r = subprocess.run(["git", "-C", git_srv.bare, "fsck", "--strict"], capture_output=True, text=True)
        check("host bare repo fsck --strict after pull --rebase + push", r.returncode == 0, r.stdout + r.stderr)

        rc, so, se = ssh.exec("rm -r /data/netrepo; echo net-cleaned")
        check("netrepo cleanup over exec", rc == 0 and "net-cleaned" in so, so + se)
    finally:
        git_srv.close()

    b.close()
    ok, out = a.run("echo a-alive\r", r"^a-alive$")
    check("A alive after B left", ok, out)
    a.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--arch", default="riscv64", choices=("riscv64", "x86_64"))
    parser.add_argument("--kernel")
    parser.add_argument("--iso")
    parser.add_argument("--disk", required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--pubkey")
    parser.add_argument("--work", required=True)
    args = parser.parse_args()

    if args.arch == "riscv64" and not args.kernel:
        parser.error("--kernel is required for --arch riscv64")
    if args.arch == "x86_64" and (not args.iso or not args.pubkey):
        parser.error("--iso and --pubkey are required for --arch x86_64")

    port = free_port()
    qemu, console = boot_x86_64(args, port) if args.arch == "x86_64" else boot_riscv64(args, port)
    if qemu is None:
        return 1
    ssh = Ssh(port, args.key)
    try:
        if args.arch == "x86_64":
            if x86_enable_lifecycle(console, ssh, args.pubkey):
                day(ssh, args.work)
                x86_disable_lifecycle(console, ssh)
        else:
            day(ssh, args.work)
    finally:
        qemu.kill()
        qemu.wait()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if results and all(results) else 1


sys.exit(main())
