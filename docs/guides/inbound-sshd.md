# Inbound SSH (`sshd`) on Cellos

`sshd` (`/bin/sshd`) is Cellos's SSH-2.0 server Cell: Curve25519 key exchange, ChaCha20-Poly1305
transport encryption, Ed25519 host identity, and `ssh-ed25519` public-key login against
`/srv/sshd/authorized_keys`. A logged-in session runs `cellbox sh` (interactive PTY shell or
`exec` with raw stdin streaming) and, with `dev-sshd-sftp`, the SFTP v3 subsystem (`scp`/`sftp`)
with up to 4 concurrent connections.

On `x86_64`, `sshd` is **off by default**: it never autostarts at boot and refuses to listen on
TCP port 22 until a developer explicitly authorizes an Ed25519 key and enables it from a **local
console or GUI Terminal**.

## Where it ships

| Image | `/bin/sshd` | SFTP & 4 sessions | Kernel `dev-sshd-shell` | Boot state |
|---|---|---|---|---|
| `x86_64` headless (`assemble-x86-image.py --profile headless`, `build/vicell-x86.iso`) | yes | yes | yes | **OFF** (needs a disk with `/srv` to enable) |
| `x86_64` desktop (`assemble-x86-image.py --profile desktop`, `gui/run-desktop.sh`) | yes | yes | yes | **OFF** (enable from local Terminal) |
| `x86_64` dev image (`scripts/build-dev-sshd-image.sh --arch x86_64`) | yes | yes | yes | **OFF** (unless `--autostart` is passed) |
| `riscv64` dev image (`scripts/build-dev-sshd-image.sh`) | yes | yes | yes | ON (seeded `/srv/sshd/{authorized_keys,enabled}`) |
| Any `release-posture` kernel | — | — | **forbidden** | Compile-time error (`FORBIDDEN_IN_RELEASE`) |

## Command reference

Run `sshd` from a **local serial console or GUI Terminal** (invoking `/bin/sshd` from inside a
remote SSH session is refused with exit status `126`):

```text
sshd [daemon]                        run the port-22 SSH-2.0 daemon (requires enabled state)
sshd status                          show enabled/disabled state, key count and port-22 listener
sshd enable [<file> | --key LINE]    authorize a key (optional) and enable sshd
sshd disable                         disable sshd immediately (new logins refused; persists on reboot)
sshd key list                        list fingerprints of authorized ssh-ed25519 keys
sshd key add (<file> | --key LINE)   append an ssh-ed25519 public key (deduplicated)
sshd key clear                       remove all authorized keys and disable sshd
sshd -h | --help                     show usage
```

Exit codes:
- `0` — command succeeded.
- `1` — refused or failed (disabled by default, no valid authorized key, invalid key syntax,
  protected `/srv/sshd/**` path, missing `/srv` volume, or port 22 already in use).
- `2` — usage error (unknown subcommand or flag).
- `126` — refused by `cellbox` because the caller is a remote SSH session (`CELLBOX_REMOTE=ssh`).

## Step-by-step usage on `x86_64`

### 1. Prepare an `ssh-ed25519` key on the host

```bash
ssh-keygen -t ed25519 -C "dev@host" -f ~/.ssh/cellos_ed25519
cat ~/.ssh/cellos_ed25519.pub
```

`sshd` accepts only plain `ssh-ed25519 <base64> [comment]` lines. RSA/ECDSA keys and OpenSSH
`authorized_keys` options (such as `command="..."` or `from="..."`) are rejected.

### 2. Boot `x86_64` with a writable `/srv` disk and port 22 reachable

**Option A — Isolated dev image + provisioned disk (recommended for CLI development; includes `/bin/python`):**

```bash
bash scripts/build-dev-sshd-image.sh --arch x86_64 --pubkey ~/.ssh/cellos_ed25519.pub

# With KVM:
qemu-system-x86_64 -machine q35 -enable-kvm -cpu host -m 512M -nographic -no-reboot \
    -cdrom build/vicell-x86-dev-sshd.iso -boot d \
    -drive file=disk_dev_sshd_x86.img,format=raw,id=hd0,if=none \
    -device virtio-blk-pci,drive=hd0 \
    -nic none -netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22 \
    -device virtio-net-pci,netdev=n0
```

Without KVM (TCG software emulation), replace `-enable-kvm -cpu host` with
`-cpu qemu64,+pdpe1gb,+smep,+smap,+umip`. The isolated builder writes only under
`target/x86-dev-sshd*`, `build/vicell-x86-dev-sshd.iso` and `disk_dev_sshd_x86.img`; it never
modifies `kernel/src/embedded-x86_64` or `build/vicell-x86.iso`.

**Option B — Canonical headless ISO or Desktop:**

Boot `build/vicell-x86.iso` (or `gui/run-desktop.sh`) with a provisioned Cellos disk (providing
P4 `/data` and P5 `/srv`) and QEMU port forwarding `-netdev user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22`
(or reach the guest's DHCP IP directly on bridged/NAT libvirt or VMware; see
[running-on-kvm-and-vmware.md](running-on-kvm-and-vmware.md)).

### 3. Enable and start `sshd` from the local console or GUI Terminal

At boot, `sshd` is off and nothing listens on port 22:

```sh
sshd status
# state: disabled (default)
# authorized_keys: 0
# listener: inactive

# Authorize a key inline (or stage the .pub file on /mnt/sd and run: sshd enable /mnt/sd/cellos_ed25519.pub):
sshd enable --key "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA... dev@host"
# sshd: enabled (1 authorized key(s))

# Start the daemon in the background:
sshd &

# Confirm the listener is up:
sshd status
# state: enabled
# authorized_keys: 1
# listener: active on 0.0.0.0:22 (cell <id>)
```

If `--pubkey` was already seeded into the disk image by `build-dev-sshd-image.sh`, `sshd enable`
with no arguments reuses the seeded `/srv/sshd/authorized_keys` and writes `/srv/sshd/enabled`.
On a subsequent reboot of the same disk, `/srv/sshd/enabled` and `/srv/sshd/authorized_keys`
persist, so only `sshd &` is needed to start listening again (it still never autostarts).

### 4. Connect, transfer files, and push packages from the host

Wait for the guest to acquire DHCP (or use QEMU `hostfwd=tcp:127.0.0.1:2222-:22`), then connect
with OpenSSH (any username works; auth is strictly by Ed25519 public key):

```bash
# Interactive shell (open up to 4 parallel sessions)
ssh -p 2222 -i ~/.ssh/cellos_ed25519 dev@127.0.0.1

# One-shot command and raw stdin streaming (no PTY)
ssh -p 2222 -i ~/.ssh/cellos_ed25519 dev@127.0.0.1 'uname -a; ls /data'
tar c -C ./myproj . | ssh -p 2222 -i ~/.ssh/cellos_ed25519 dev@127.0.0.1 'mkdir /data/myproj && tar x -f - -C /data/myproj'

# Copy files with scp (preserving timestamps with -p) or interactive sftp
scp -P 2222 -p -i ~/.ssh/cellos_ed25519 local.txt dev@127.0.0.1:/data/
sftp -P 2222 -i ~/.ssh/cellos_ed25519 dev@127.0.0.1

# Cross-build and install a sandboxed Cell package directly over SSH
python3 scripts/cellos-pkg-build.py build -p hello-pkg --arch x86_64
python3 scripts/cellos-pkg-build.py push target/x86_64-unknown-none/release/hello-pkg \
    --port 2222 -i ~/.ssh/cellos_ed25519
```

See [cli-dev-workflow.md](cli-dev-workflow.md) for the full `pkg` and `git` workflow (both
direct networked `git clone/fetch/pull/push` over SSH/HTTP/HTTPS/`git://` from inside Cellos and
host-driven `scp -r` / `sftp get -r` verified by host `git fsck --strict`).

### 5. Manage keys and turn `sshd` off

From the **local console or GUI Terminal**:

```sh
# Inspect or add keys (changes take effect on the next incoming SSH connection)
sshd key list
sshd key add --key "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA... teammate@host"

# Turn sshd off: refuses new logins immediately and stays off after reboot
sshd disable

# Optional: stop the background listener job in the current local shell
jobs
kill %1

# Revoke all keys and disable sshd in one step
sshd key clear
```

## Security model and guardrails

- **Off by default on `x86_64`:** `scripts/assemble-x86-image.py` and
  `scripts/x86/check_default_kernel.py` refuse any canonical `services.toml` or `autoload.toml`
  entry that starts `/bin/sshd`. Even when started manually, `sshd` checks `/srv/sshd/enabled`
  and at least one valid `ssh-ed25519` key before binding port 22.
- **Local-only administration:** Every shell or `exec` launched by `sshd` carries
  `CELLBOX_REMOTE=ssh` in its kernel-committed `ChildContext`. `cellbox` latches this flag once
  at startup and refuses to run `/bin/sshd` (foreground, pipeline, or background) with exit `126`,
  so a remote SSH session cannot disable, re-enable, or tamper with keys.
- **Immediate revocation on `sshd disable`:** The reactor re-checks `/srv/sshd/enabled` on every
  `TcpAccept` and closes new connections immediately once disabled.
- **Isolated `/srv/sshd/**` storage:** VFS `srv-owner` grants `/srv/sshd/**` access exclusively to
  a signature-verified image with `__ViCell_image` name `"sshd"`. Neither SFTP nor
  `sshd enable <file>` / `sshd key add <file>` can read `/srv/sshd/**` (including the Ed25519 host
  key seed at `/srv/sshd/host_ed25519.seed`).
- **Listen-only kernel ceiling:** Launching `/bin/sshd` from `cellbox` uses the exact
  `LaunchRoute::Path` ceiling from `catalog::boot("/bin/sshd")` (listen-only TCP; no outbound
  network, no device access).
- **Release posture protection:** `dev-sshd-shell` is listed in `FORBIDDEN_IN_RELEASE`
  (`kernel/src/posture.rs`) and fails to compile in `release-posture` builds. See
  [security-model.md](../security-model.md) (known limitation 5).

## Troubleshooting and E2E verification

| Symptom | Cause and fix |
|---|---|
| `refusing to start: sshd is disabled by default` | Run `sshd enable --key "ssh-ed25519 ..."` (or `sshd enable <file>`) on the local console first, then `sshd &`. |
| `sshd: cannot enable without an authorized key` | Pass `--key "ssh-ed25519 ..."` or a readable `.pub` file path to `sshd enable`, or add one with `sshd key add`. |
| `sshd: /srv is not mounted` / write error on `/srv/sshd` | Booted from an ISO without a provisioned disk. Attach a Cellos disk image containing P5 `/srv` (e.g. from `scripts/build-dev-sshd-image.sh --arch x86_64`). |
| `shell: sshd administration requires a local console or GUI Terminal` (exit `126`) | You ran `sshd` inside a remote SSH session. Switch to the local serial console or GUI Terminal. |
| `[sshd] port 22 already in use (another sshd is running)` (exit `1`) | An `sshd` listener is already active (`sshd status`). |
| OpenSSH warns `REMOTE HOST IDENTIFICATION HAS CHANGED` | A newly provisioned disk generates a fresh `/srv/sshd/host_ed25519.seed`. Run `ssh-keygen -R '[127.0.0.1]:2222'` or use `-o UserKnownHostsFile=/dev/null` for disposable dev images. |

To run the full automated `x86_64` acceptance test (default-off check, local enable, remote-tamper
refusal, developer-day steps across parallel `ssh -tt`, `exec`, `sftp`, local + networked Smart
HTTP `git clone/pull/push`, and `python`, followed by local disable):

```bash
CELLOS_PYTHON=require bash scripts/x86/qemu-cli-dev-day.sh
```
