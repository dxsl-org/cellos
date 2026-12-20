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

**Over SSH (dev builds only).** A kernel built with `dev-sshd-shell` and an sshd built with
`dev-sshd-sftp` (both refused in canonical and release images; `docs/security-model.md`, known
limitation 5) accept:

```bash
python3 scripts/cellos-pkg-build.py push target/riscv64gc-unknown-none-elf/release/hello-pkg \
    --port 2222 -i ~/.ssh/id_ed25519
```

`push` copies the file to `/data/NAME.pkg` with `scp` (SFTP), then runs
`pkg install /data/NAME.pkg NAME; rm /data/NAME.pkg` through `ssh` exec. The key must be in
`/srv/sshd/authorized_keys`.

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

Such an image is built by `scripts/build-dev-sshd-image.sh --pubkey ~/.ssh/id_ed25519.pub`
(default `disk_dev_sshd.img`; it refuses `disk_v3.img`). It builds sshd with `dev-sshd-sftp`
into VIFS1, the kernel with `dev-sshd-shell`, selects the `sshd` boot row (packaging feature
`dev-sshd`) and seeds `/srv/sshd/authorized_keys` with the key. Boot it with
`-netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22`. The kernel lands on the production
path, so run `bash scripts/gen-disk-ci.sh` (or `gen_disk.ps1`) again before other lanes.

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

## Version control: local `git`

`git` is a shell builtin that reads and writes git's own repository format, so one repository
works on both sides. It runs `init config add rm mv restore status diff log show commit branch
switch checkout merge rebase reset tag stash rev-parse cat-file ls-files hash-object` (`man git`). There is no
network: copy a repository instead of cloning it.

```sh
# on the host: copy the repository to Cellos
scp -P 2222 -r myproj dev@CELLOS:/data/
# on Cellos
cd /data/myproj
git config --global user.name "Me"; git config --global user.email me@example.com
git switch -c fix; edit src/main.rs; git commit -am "fix the parser"
# on the host: fetch the branch back, then merge or push from there
scp -P 2222 -r dev@CELLOS:/data/myproj/.git /tmp/cellos-myproj.git
git -C myproj fetch /tmp/cellos-myproj.git fix
```

Cellos writes loose objects only, which the host's `git gc` packs later. It reads packs, deltas and
`packed-refs` a host wrote, so a packed repository copies over as it is (CellosFS names go up to
255 bytes, `pack-<sha>.idx` included). No editor starts, so `commit` and `tag -a` need `-m` (or `commit -F
FILE`; `commit --no-edit` concludes a merge using `MERGE_MSG`). Interactive rebase, cherry-pick, hooks, submodules and `blame` stay on the host. Cellos keeps no
execute bit: a file committed as `100755` keeps that mode, new files are `100644`. A blob is at
most 2 MiB and a work tree walk stops at 20,000 entries.

## Acceptance: one developer day

`scripts/qemu-cli-dev-day.sh` checks this page end to end on QEMU (riscv64). It builds a dev sshd
image with a throw-away key, then works in it over two interactive `ssh -tt` sessions plus exec
and sftp connections:
- `git init`, code written with a heredoc, `sed -i`, `grep -rn`, `find -newer`, `git diff` replayed
  with `patch -p1`, commits and `git log`;
- a `sh` script with arguments and `set -e`, and a `#!` python script;
- a background job's log followed with `tail -f` from the other session, Tab completion, Ctrl-R;
- `sftp get -r` of the repository, then `git fsck --strict` on the host.

It exits 0 only when all 24 steps pass. CI runs it as the `cli-dev-day` job (a QEMU lane: the
self-hosted runner, or a manual `heavy` dispatch). On an image that is already built, run
`--no-build --disk IMG --key KEY`; the drive takes about 90 s.

## Not covered yet

A compiler on Cellos itself, packages with rights (network, file writes: needs path
capabilities, ADR-0024), C/Zig packages through this script (the Tier 1b lanes have their own
builders, [tier1b-c-zig.md](tier1b-c-zig.md)), and a Linux dev box under the Tier 3 hypervisor
([tier3b-linux-vm.md](tier3b-linux-vm.md)).
