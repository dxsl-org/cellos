# CLI developer workflow: build on the host, install on Cellos

Cellos has no compiler of its own (B8, 2026-12-09). A program is written and cross-built on a
Linux/WSL host, then installed into the running system with the shell builtin `pkg`. This page
is that loop end to end. The design limits come from `pkg` v0
(`.agents/260712-1000-cell-package-distribution/pkg-v0-sandbox.md`) and the kernel launch profile.

## What a package can do

`pkg install` writes to `/data/bin/NAME`. `/data/bin/` is a kernel sandbox prefix
(`catalog::SANDBOX_PREFIXES`): a Cell started from there has an **empty ceiling**: no network,
no device, no VFS mutation, no spawn. It reads its arguments and writes the caller's stdout and
stderr. A program that needs any of those rights belongs in `/bin`, which is built into the image and is never written at runtime
(CELL-CONTRACT-0024).

`pkg` refuses, before writing anything: a file that is not an ELF64 LE image for this kernel's
architecture, an image without a valid `__ViCell_manifest`, a manifest that requests any
capability, an image above 2 MiB, and a name outside `[a-z0-9._-]{1,32}` or ending in `.prev`.
These checks only fail early; the kernel spawn gate decides when the program runs. A dev-posture
kernel runs an unsigned image; a release kernel runs signed images only.

Lookup: a command name resolves to `/bin/NAME` first, then to the directories of the shell
variable `PATH` (default `/data/bin`), so a package never shadows a system program
([cellbox-cli.md](../cellbox-cli.md), "Command lookup and `PATH`").

## 1. Start from the template

`cells/demos/hello-pkg` is the smallest installable program: an empty manifest
(`tier = PROTECTION_CLASS_UNTRUSTED`), a five-entry syscall list (`Log, Yield, GetTime,
StateRestore, CellSessionV1`) and session output through `ostd::io::ProcessOutput`. Copy it to a
new directory under `cells/`, rename the package, and add the path to `members` in the root
`Cargo.toml`.

Keep the syscall list minimal: a Cell that declares `__ViCell_syscalls` is denied every syscall
it did not list (except the always-permitted ones such as `Exit` and `Yield`). `ostd::args()` needs `StateRestore`; `ProcessOutput` and session writes need
`CellSessionV1`; `ostd::session::monotonic_ns` needs `GetTime`.

## 2. Build and check

```bash
python3 scripts/cellos-pkg-build.py build -p hello-pkg            # riscv64, unsigned
python3 scripts/cellos-pkg-build.py build -p hello-pkg --sign     # dev key (scripts/cellos-sign)
python3 scripts/cellos-pkg-build.py build -p hello-pkg --arch x86_64
python3 scripts/cellos-pkg-build.py build -p hello-pkg --arch aarch64
```

`build` runs cargo with the image lanes' codegen flags (`relocation-model=pic`; on aarch64 also
`+bti,+paca,+pacg`; x86_64 adds `-Z build-std=core,alloc`), then `check`, which applies the same
refusals as `pkg install` on the host (`scripts/test_cellos_pkg_build.py` pins them to
`cells/tools/cellbox/src/pkg.rs` and `libs/abi`). The ELF is
`target/<target>/release/<package>`; `check FILE` re-checks any file.

## 3. Get it onto Cellos

**Disk image, no network (any kernel).** With QEMU stopped:

```bash
python3 scripts/cellos-pkg-build.py stage target/riscv64gc-unknown-none-elf/release/hello-pkg
```

copies the image to the FAT32 interop partition P1 of `disk_v3.img` (`--disk` for another
image), which Cellos mounts as `/mnt/sd`. Boot (`./run.ps1`), then in the shell:

```text
pkg install /mnt/sd/hello-pkg
hello-pkg a b
```

**Over SSH (`sshd` — off by default on x86_64, dev builds on RV64).** With a kernel
carrying `dev-sshd-shell` (forbidden in `release-posture`; `docs/security-model.md`,
known limitation 5) and `service-sshd` built with `dev-sshd-sftp`, the host can copy
packages and work remotely:

```bash
python3 scripts/cellos-pkg-build.py push target/riscv64gc-unknown-none-elf/release/hello-pkg \
    --port 2222 -i ~/.ssh/id_ed25519
```

`push` copies the file to `/data/NAME.pkg` with `scp` (SFTP), then runs
`pkg install /data/NAME.pkg NAME; rm /data/NAME.pkg` through `ssh` exec. The key must be in
`/srv/sshd/authorized_keys`.

**Enabling `sshd` on x86_64 (off by default).** Canonical `x86_64` images (`headless` and
`desktop`) and `scripts/build-dev-sshd-image.sh --arch x86_64` package `/bin/sshd`, but
never autostart it and keep `/srv/sshd/enabled` absent so port 22 stays closed on boot.
To turn it on from a **local console or GUI Terminal** (remote SSH sessions are refused
`sshd` administration with exit 126):

```sh
sshd status                                       # state: disabled (default), listener: inactive
sshd enable --key "ssh-ed25519 AAAA... dev@host"  # or: sshd enable /mnt/sd/id_ed25519.pub
sshd &                                            # starts TCP listener on 0.0.0.0:22
sshd disable                                      # refuses new logins at once and stays off on reboot
```

`sshd key list`, `sshd key add <file | --key ...>` and `sshd key clear` (which also
disables `sshd`) manage `/srv/sshd/authorized_keys`. For full CLI subcommands,
QEMU/KVM/VMware port-forwarding examples, and troubleshooting, see
[inbound-sshd.md](inbound-sshd.md).

The dev sshd serves up to 4 connections at once, each with its own `cellbox sh`, so one
terminal can `tail -f` a log or run `scp` while another works (a canonical sshd serves one).
An `exec` line longer than 480 bytes (up to 32 KiB) starts `cellbox sh -s` and reaches the
shell as the first paste of its input, ahead of anything the client sends on stdin.

An `exec` without a pty (`ssh host CMD < FILE`, `tar c . | ssh host tar x -f -`) passes the
client's bytes unchanged to the command line's stdin: sshd submits them raw and launches the
shell with `CELLBOX_STDIN=stream`, which switches the session to raw input. The first command
without a stdin of its own (no pipe, no `<`) reads it: a leading `/bin` program streams it, a
built-in (`cat`, `wc`, `sort`, `tar -f -`…) reads it to EOF (at most 4 MiB). With `ssh -t` the
input stays keystrokes, as in an interactive shell.

Disposable dev images are built by:
- **RV64:** `scripts/build-dev-sshd-image.sh --pubkey ~/.ssh/id_ed25519.pub` (default
  `disk_dev_sshd.img`; refuses `disk_v3.img`). Builds sshd with `dev-sshd-sftp` into VIFS1,
  the kernel with `dev-sshd-shell`, selects the `sshd` boot row (`dev-sshd`) and seeds
  `/srv/sshd/{authorized_keys,enabled}`. Rebuild the canonical pair afterwards with
  `bash scripts/gen-disk-ci.sh`.
- **x86_64:** `scripts/build-dev-sshd-image.sh --arch x86_64 [--pubkey ~/.ssh/id_ed25519.pub]`
  (default ISO `build/vicell-x86-dev-sshd.iso` and disk `disk_dev_sshd_x86.img`; completely
  isolated under `target/x86-dev-sshd*`, never modifying `kernel/src/embedded-x86_64` or
  `build/vicell-x86.iso`). Includes `/bin/python`, `dev-netstat-all` and Tier-2 admission,
  with `sshd` **disabled by default** (pass `--autostart` only when unattended boot is
  explicitly wanted). Boot with `-netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22`.

`scp` and `scp -p` copy without warnings: `SETSTAT`/`FSETSTAT` apply a size (one VFS
`Truncate`: cut, keep, grow with zeros) and the modification time (VFS `SetTimes`; kept on `/srv`,
`/data`, `/tmp` and FAT files, so `scp -p` keeps it), and accept modes without keeping them; files always list as
`0644`, directories as `0755`, with their modification time. A CellosFS volume (`/srv`) holds 2048 inodes in total; one directory may hold all of
them. A volume that has grown past inode 256 no longer opens on a kernel built before that
limit (it reports the volume as corrupted).

On CellosFS mounts (`/srv`, `/data`), `sftp` `ln -s TARGET LINK`, `ls -l` and readlink all work.
A link only keeps its target text. Nothing follows a link, so `get` or `open` on one fails.
On other mounts (`/tmp`, FAT), `ln -s` reports "not supported". A volume that holds a link no longer
opens on a kernel built before links existed.

## 4. Iterate

`pkg install` over an existing name keeps the old image as `NAME.prev`; `pkg list`, `pkg info
NAME` and `pkg remove NAME` manage the rest. `which NAME` shows which file a name runs.

On the serial shell of a headless image there is no terminal session; the shell runs external
stages under its own root Operation instead, so `mytool > FILE`, `mytool >> FILE` and pipelines
made of external commands (`a | b | mytool > FILE`, `echo x | mytool`) work there as under a
terminal session. A built-in may consume an external stage's output there too (`mytool | grep x`,
`mytool | less`; the output is collected, at most 4 MiB). There an unknown program in a pipeline or
redirect reports
`cannot start …: Denied`, status 126, not 127.

## Version control: local and networked `git`

`git` is a shell builtin that reads and writes git's own repository format, so one repository
works identically on Cellos and the host. It runs `init [--bare] config remote clone fetch pull
push add rm mv restore status diff log show commit branch [-r|-a] switch checkout merge rebase
reset tag stash rev-parse cat-file ls-files hash-object` (`man git`).

Networked `clone`, `fetch`, `pull` (`--ff`, `--ff-only`, `--no-ff`, `-r`/`--rebase`) and `push`
(`-u`, `-f`, `--tags`, `-d`/`--delete`) work directly from Cellos over **SSH**
(`ssh://[user@]host[:port]/path`, `[user@]host:path` via `vissh` + KMS host-key trust and KMS
Ed25519 key signing), **Smart HTTP / HTTPS** (`http://`, `https://`), **`git://`** (read-only),
and local paths / `file://`. `/bin/cellbox` itself remains zero-network (D79-9): networked git
commands automatically delegate to the `/bin/cellbox-ssh` foreground worker (`CELLBOX_GIT_NET=1`).

```sh
# on Cellos: clone directly from a Smart HTTP or SSH remote
git config --global user.name "Me"; git config --global user.email me@example.com
git clone http://10.0.2.2:8080/myproj.git /data/myproj
# or over SSH (uses KMS identity 'default', or set GIT_SSH_IDENTITY / GIT_SSH_AUTH=password):
# git clone git@myserver.lan:team/myproj.git /data/myproj

cd /data/myproj
git switch -c fix; edit src/main.rs; git commit -am "fix the parser"
git pull --rebase
git push -u origin fix
```

HTTP authentication supports URL userinfo (`https://user:token@host/repo.git`),
`GIT_HTTP_TOKEN` (Bearer, or Basic when `GIT_HTTP_AUTH=basic`), `GIT_HTTP_USER` +
`GIT_HTTP_PASSWORD`, or `git config http.extraHeader "Authorization: ..."`. On canonical images
whose `service-net` TLS roots require authenticated time, `https://` fails closed until
authenticated time or a dev-TLS `service-net` build is present; `ssh://` and `http://` work out of
the box. For air-gapped workflows, copying `.git` with `scp -r` / `sftp` continues to work.

Received packs are indexed directly into `.git/objects/pack/pack-<sha1>.{pack,idx}` (v2 pack + v2
index, with thin-pack external `REF_DELTA` base fixing) rather than exploding into thousands of
loose files, preserving CellosFS's 2048-inode budget (CellosFS names go up to 255 bytes). Local
commits write loose objects and `git push` packs only missing reachable objects into a v2
packfile (`PACK_WIRE_MAX = 3 MiB`). No editor starts, so `commit` and `tag -a` need `-m` (or
`commit -F FILE`; `commit --no-edit` concludes a merge using `MERGE_MSG`). Interactive rebase,
cherry-pick, hooks, submodules and `blame` stay on the host. Cellos keeps no execute bit: a file
committed as `100755` keeps that mode, new files are `100644`. A blob is at most 2 MiB and a work
tree walk stops at 20,000 entries.

## Formal verification and proof-carrying packages (`CellProof`)

For security-critical logic written with AI assistance across Cellos's five supported developer
languages (**Rust**, **C**, **C++**, **Zig**, and **Monty-Python**), `cellbox` provides the
`verify` builtin backed by an off-device or C2C worker daemon (`tools/cellproof-daemon/server.py`,
`wire::verify` `CPW1` v1 protocol) and host package gates in `scripts/cellos-pkg-build.py` and
`scripts/cellos-sign`:

```sh
# on Cellos (cellbox sh): scaffold, pin the spec, scan for cheats, and verify on a CPW1 worker
verify init c /data/debit
verify lock-spec /data/debit/spec.toml
verify scan /data/debit/verified.c
# one-step check (or split into pack-job + submit):
verify check /data/debit/verified.c --spec /data/debit/spec.toml \
    --worker 10.0.2.2:9477 -o /data/debit/rep.cpw1 --json
verify inspect-reply --records /data/debit/rep.cpw1 | where status == "Proved"
```

`/bin/cellbox` retains zero network authority (`D79-9`): `init`, `lock-spec`, `scan`, `pack-job`,
`inspect-reply` and `receipt` run locally in-process, while `verify check` and `verify submit`
delegate only the TCP `CPW1` exchange to `/bin/cellbox-ssh` (`CELLBOX_VERIFY_NET=1`). Under
`/data/hypha/specs`, `hypha-tool-fs` refuses AI file mutations (`ProtectedSpecNamespace`); updating
a pinned specification requires operator confirmation through `hypha-tool-spec` (`Spec-Guard`).

On the host, attach a verified `ProofReceipt` (embedding a 64-byte `.note.cellproof` `CPRF` v1
section before Ed25519 `.vicell.sig` signing) and enforce a minimum assurance floor:

```bash
python3 scripts/cellos-pkg-build.py build -p hello-pkg --arch x86_64 \
    --attach-proof hello-pkg.v4.proof.json --require-proof V4 --sign
```

On Cellos, inspect an installed binary or `CPW1` reply at any time:

```sh
verify receipt /data/bin/hello-pkg --require V4 --json
```

**Honest assurance ceilings (`V0..V4` and `PartialVerified`):**
- **`V1`–`V3` (source/IR proofs within Verifiable Subsets, 100% of checked obligations):** `V1`
  CrossHair + Z3 symbolic contracts on Monty-Python; `V2` Verus + Z3 contracts on Rust and
  CN/ESBMC bounded contracts on C/C++; `V3` foundational Lean 4 (`--trust=0`, `0 sorryAx`) theorems
  on Zig/Zean models. Every tier runs two-layer anti-cheat scanning plus Z3 precondition
  satisfiability (`Non-Vacuity`) checks so vacuous `requires(false)` specs are rejected.
- **`V4` (Intel x86-64 ELF `.text` machine-code equivalence):** lifts the compiled `x86_64` ELF64
  symbol's `.text` instructions into `tools/proofs/x86-elf-lean` (`CellProofX86`) and proves
  bit-exact System V AMD64 equivalence in Lean 4 (`--trust=0`, `bv_decide`, `0 sorryAx`). Any
  unmodeled opcode decodes to `Instr.unsupported` and fails closed. `V4` removes compiler
  optimization bugs on the proved pure function from the TCB; it does not prove whole-Cell IPC or
  hardware timing properties.
- **Out-of-subset code and `PartialVerified (< 100%)`:** constructs outside a language's automated
  subset ([cellproof-verifiable-subsets.md](cellproof-verifiable-subsets.md), such as C++
  `try`/`catch`/`throw`, `goto`, raw FFI inline assembly, or dynamic `eval`) are refused automatic
  certification (`SubsetRefused`). A developer may supply a machine-checked `.manual.lean` proof
  (`0 sorryAx`) plus a `residuals.toml` boundary ledger covering every non-automated span; the
  resulting receipt is stamped **`PartialVerified`** with `proved_count < total_count` (`< 100%`)
  and is refused by `verify receipt`, `cellos-pkg-build.py` and `cellos-sign` unless
  `--allow-partial` is explicitly passed.

## Acceptance: one developer day

`scripts/qemu-cli-dev-day.sh` (RV64 / `x86_64`) and `scripts/qemu-cellproof-dev-day.sh` (`x86_64`
CellProof formal-verification qualification)
check this page end to end on QEMU. Each builds a dev sshd image with a throw-away key
(on `x86_64` it first verifies that `sshd` is off at boot, refuses to start while disabled,
enables and starts it from the local serial console, verifies remote SSH cannot run `sshd`,
and disables it again at the end), then works in it over two interactive `ssh -tt` sessions
plus exec and sftp connections:
- `git init`, code written with a heredoc, `sed -i`, `grep -rn`, `find -newer`, `git diff` replayed
  with `patch -p1`, commits and `git log`;
- a `sh` script with arguments and `set -e`, and a `#!` python script;
- a background job's log followed with `tail -f` from the other session, Tab completion, Ctrl-R;
- `sftp get -r` of the local repository, then `git fsck --strict` on the host;
- networked `git clone`, `git push`, concurrent host commit + `git pull --rebase`, `git tag v1.0`,
  and `git push --tags` over Smart HTTP (`http://10.0.2.2:<port>/net-upstream.git`) against the
  host's real `git-http-backend`, verified with `.pack`/`.idx` presence and host `git fsck --strict`.

It exits 0 only when all steps pass. CI runs them as the `cli-dev-day` and
`cli-dev-day-x86` jobs (QEMU lanes: self-hosted runner, or manual `heavy` dispatch). On an
image that is already built, run `--no-build --disk IMG --key KEY` (plus `--iso ISO` on
`x86_64`).

## Not covered yet

A compiler on Cellos itself, packages with rights (network, file writes: needs path
capabilities, ADR-0024), C/Zig packages through this script (the Tier 1b lanes have their own
builders, [tier1b-c-zig.md](tier1b-c-zig.md)), and a Linux dev box under the Tier 3 hypervisor
([tier3b-linux-vm.md](tier3b-linux-vm.md)).
