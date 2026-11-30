---
phase: 5
title: "`python` runtime cell: session I/O, cwd files, script/-c/REPL"
status: completed
priority: P1
effort: "4.5d"
dependencies: [2, 3, 4]
tier: thinking
checkpoint: true
---

# Phase 5: `python` runtime cell: session I/O, cwd files, script/-c/REPL

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Ship `cells/runtimes/python` (`/bin/python`), an `UNTRUSTED` Tier 2 rust-std cell that behaves like a shell command: argv from
Cellbox, output in the caller's terminal (serial session or desktop Terminal), files below the shell's cwd, an exit code. The Lua
runtime is not a precedent for I/O (its file read, REPL input and output do not work for a sealed session child); this phase
follows wget, `sys-tools` and `input-test`. The phase ends by signing the PAL re-decision opened in phase 1.

## Requirements

- Modes, argv from `ostd::args()` only (the PAL's `std::env::args` splits on whitespace and ignores the `\0argv1\0` framing,
  `libs/ostd/src/args.rs:16-95`): `python FILE.py`, `python -c CODE` (≤ ~500 bytes, argv transport limit), `python` (REPL).
  Flags: `--write`, `--timeout SECS`. Extra script arguments are refused (exit 2): Monty's `sys.argv` is only the script name and host
  args are not wired (`crates/monty/src/modules/sys.rs:218-229`). Exit: 0 ok, 1 uncaught exception, 2 usage/environment, 130 Ctrl+C
  (Cellbox), 137 hard memory limit, 141 output stream timeout.
- Output: `PrintWriter::Callback` (`monty-types/src/io.rs:58,83,302`) → session stdout via `ostd::io::ProcessOutput` (`libs/ostd/src/io.rs:153,218-243`);
  tracebacks → stderr. If `read_own()` yields the `Legacy` target (no session, `io.rs:158-169`), print one `sys_log` reason and exit 2:
  no UART fallback. One fixed per-write deadline; a timeout ends the cell with 141.
- Input (REPL): `TerminalSession::from_own_context` + `next_event` (`libs/terminal/src/session.rs:272,467`) through a new
  `libs/terminal/src/line_reader.rs` (prompt, echo, backspace, Enter, Ctrl-D; pasted line capped at 64 KiB), modelled on Cellbox's
  `terminal_read_line` (`cells/tools/cellbox/src/executor.rs:770-830`). `MontyRepl::feed_start` keeps state; `:`/open brackets continue.
- Files below the cwd grant (`ChildContext::read_own()?.cwd_grant()`, `libs/ostd/src/child_context.rs:296,313`), handle requests only
  (the VFS seals the child, `libs/wire/src/ipc.rs:413-455`):
  - path policy `below(cwd, path)` (wget `cells/tools/net-tools/src/bin/wget.rs:268-341`; `libs/posix-shim/src/vfs_at.rs:74-140`): not below → `PermissionError` before any VFS call;
  - **cwd = `/` is read-only unless `--write`** (user decision 2026-11-30; the shell starts at `/`, `cells/tools/cellbox/src/context_session.rs:97`, and the VFS access table is path-only, so `/` would expose `/data`, `/srv/*`, `/etc/cellos/*`); write attempts raise `PermissionError` naming `--write`;
  - reads: `OpenDir` walk + `OpenFileAt` + `ReadFileHandle`; writes ≤ 4 KiB whole-file: `WriteAt` (create/overwrite, `ipc.rs:133-138`);
    larger, append and offset writes: `WriteHandleGrant` (`ipc.rs:191`) if its syscalls fit the pinned list, else `OSError`;
  - every walk holds its handles in an RAII guard that `CloseDir`s the first derived handle on every exit path; depth limit 16 leaves
    headroom under `MAX_HANDLES_PER_CELL = 32` (`cells/services/vfs/src/dirs.rs:37,193`) and raises `OSError` beyond it;
  - add `VfsClient::open_dir(dir, name)` to `libs/ostd/src/clients/vfs.rs`.
- Other OS calls: `os.environ`/`getenv` → empty; `time.time`/`datetime.now`/`date.today` → `sys_get_wall_time` (`libs/ostd/src/syscall.rs:2026`), UTC;
  `os.urandom` → `entropy::fill`; `time.sleep` → yield to deadline; `import` → `ModuleFile` from the script's directory; else
  `no_handler_result`. Driven by `MontyRun::start` + resume loop (plain `run()` refuses every OS call, `crates/monty/src/run.rs:824-840`).
- Entropy at start-up: probe `GetRandom` once before Monty runs; on failure print "no entropy source (needs RDRAND or virtio-rng)" and
  exit 2, instead of the ahash/PAL panic (`ahash random_state.rs:77`; PAL-019).
- Authority: a new catalog constructor for `/bin/python` with only `vfs_mutate` (replacing the LEGACY `target()` ceiling,
  `kernel/src/catalog.rs:152-157,544`, which adds `observe_tasks`/`observe_memory`); update its pinned tests
  (`launch_profile/tests.rs:276-284,1253,1625,1654`, `task/cap.rs:752,1019`). `spawn = false`, `network = false`. The syscall list is
  fixed in the plan's Deviation Log once known and pinned by a host test that fails if it grows.
- Workspace: `cells/runtimes/python` is one out-of-root workspace with two bins, `python` and `monty-smoke`; `cells/demos/monty-smoke`
  is deleted and every reference moved (`.cargo/config.toml` getrandom/sha settings, `[patch.crates-io] jiter`, `[profile.release]`,
  `.gitignore:10,84-85`, `ci.yml:589,2858-2861`, `scripts/unsafe-allowlist.toml:637-660`, `scripts/lanes.toml:76,410`, `deny.toml`,
  `build-x86_64-monty-smoke-ci.sh`, `catalog.rs:503-504`).
- Size: `scripts/build-python-cell.sh ARCH` prints the ELF size and the PT_LOAD total, and fails above budget = min(phase 3 spawn
  limit, VA slot − heap − 2 MiB). Pick the PAL heap per arch here (phase 1 helper) so that 4 instances (phase 2 limit) fit the
  smallest target's RAM beside the rest of the image.

## Architecture

```mermaid
sequenceDiagram
  participant S as Cellbox / Terminal
  participant P as python (Tier 2)
  participant M as Monty
  participant V as VFS (sealed)
  S->>P: PrepareChild /bin/python [x.py], cwd grant, streams
  P->>P: Legacy output? exit 2. GetRandom ok? else exit 2
  P->>V: OpenDir/OpenFileAt/ReadFileHandle (below grant)
  P->>M: MontyRun::start(source, limits)
  M-->>P: OsCall(write_text "out.txt")
  P->>P: below(cwd) and (cwd != "/" or --write), else PermissionError
  P->>V: WriteAt / WriteHandleGrant, RAII CloseDir
  M-->>P: print → Callback → ProcessOutput
  P-->>S: sys_exit(code)
```

Modules (< 200 lines each): `main.rs`, `args.rs`, `output.rs`, `repl.rs`, `oscall.rs`, `cwd_fs.rs`, `imports.rs`, `limits.rs`,
`counting_alloc.rs`, `entropy.rs`; `src/bin/monty-smoke.rs`.

## Assumptions

- **Claim:** `WriteHandleGrant` is usable from an `UNTRUSTED` cell with a small syscall addition. **Confidence:** low.
  **How to verify:** step 3; if not, writes > 4 KiB raise `OSError` and the guide says so (logged).
- **Claim:** a rust-std cell uses `ProcessOutput`/`TerminalSession`/`VfsClient` across the Tier 2 domain (monty-smoke already links ostd;
  `libs/terminal` builds on ostd). **Confidence:** medium. **How to verify:** step 2.

## Related Files

- Create: `cells/runtimes/python/{Cargo.toml,Cargo.lock,.cargo/config.toml,build.rs,src/**}`, `libs/terminal/src/line_reader.rs`,
  `scripts/build-python-cell.sh`, `scripts/qemu-python-smoke.sh`
- Delete: `cells/demos/monty-smoke/` (moved)
- Modify: `libs/ostd/src/clients/vfs.rs`, `libs/terminal/src/lib.rs`, `kernel/src/catalog.rs` (+export), launch-profile/cap tests,
  root `Cargo.toml` exclude, `.gitignore`, `scripts/unsafe-allowlist.toml`, `scripts/lanes.toml`, `deny.toml`, `.github/workflows/ci.yml`
  (rust-std-lane, security cargo-deny), `scripts/build-x86_64-monty-smoke-ci.sh`

## Implementation Steps

1. Move monty-smoke into the new workspace; witness still PASS. Scaffold `python`; host tests for `below`, the `/`-read-only rule,
   argv/flag parsing, the dispatch table (every `OsFunctionCall` variant mapped or unhandled), the line reader, the syscall-list pin.
2. Output + `-c`; refusal paths (no session → 2, no entropy → 2) on the test-hooks image.
3. Script mode and file I/O: read/write (4 KiB and 64 KiB)/append/stat/iterdir/mkdir/unlink/rename; escapes and `/` without `--write`
   → `PermissionError`; 1 000 failing opens leave the handle count at baseline; a 40-deep tree → `OSError`.
4. Imports; REPL (state, multi-line, Ctrl-D 0, Ctrl-C 130).
5. `scripts/qemu-python-smoke.sh` asserts all of the above via Cellbox exit statuses and kernel lines anchored at line start with a
   per-run nonce (a script cannot print them), plus one domain release per run.
6. Sign the PAL re-decision (phase 1): add `patches/rust-std-cellos.patch` and `libs/cell-build/src/cell.ld.in` to the approval
   inputs, regen tool `--write`, independent review of the PAL diff (`hole_list.rs`, `alloc.rs`, the linker heap), both
   COMPILER-INTEGRATION signatures, `--bind-records`; `tests/rust-std-promotion` 33/33.
7. Checkpoint: `--link-only` riscv64/aarch64; `rust-std-lane`, `lint`, `security`, `qemu-x86_64-boot`.

## Success Criteria

- [x] Host tests (path policy, args, clock, line reader, syscall pin, allocator, entropy) pass.
- [x] `qemu-python-smoke.sh` PASS with every step 2–4 case. The "no `USER:` lines" half moved to phase 7 (see Deviation Log).
- [x] ELF within budget on x86_64, riscv64 and aarch64 (`build-python-cell.sh`).
- [x] `tests/rust-std-promotion` 33/33 after signing: COMPILER-INTEGRATION re-decision signed 2026-11-30 by dmin (both roles,
  over `PalHeapReview`); `patches/rust-std-cellos.patch`, `libs/cell-build/src/cell.ld.in` and `libs/cell-build/src/lib.rs`
  added as approval inputs (114); manifest `c1c2f037…` → `d445a5ed…`, bound with `--bind-records`.
- [x] Checkpoint ci-local jobs pass: `lint`, `qemu-x86_64-boot`, `rust-std-lane`; `security` fails only on two new RustSec
  advisories in the root `Cargo.lock` (curve25519-dalek RUSTSEC-2026-0620, RUSTSEC-2026-0253), unchanged by this phase; the
  Monty workspace's own cargo-deny passes.

## Evidence

- Host tests: `cells/runtimes/python` 13/13 (lib 4, bin 9), `libs/terminal` line reader 5/5, kernel 789/789 (catalog row
  narrowed to `vfs_mutate`; `catalog.generated.json` regenerated; `check-catalog.py` OK).
- `X86_ACCEL=kvm scripts/x86/qemu-python-smoke.sh`: `PYTHON-SMOKE: PASS (runs: 27)`, 25 cases: help, `-c` stdout/stderr,
  uncaught 1, script args 2, `MemoryError`, `TimeoutError`, clock, urandom; write ≤4 KB, write 5000 B → `OSError [Errno 27]`,
  append, mkdir/listdir/stat/unlink/rmdir, rename refused on `/tmp`, escapes (write and `..` read) → `PermissionError`, 1 000
  failing opens then a read, 40-deep → `OSError`, script file, import, 1 MB+ read, `/` read-only and `--write`; REPL state,
  block, value echo, Ctrl-D 0, Ctrl-C 130; every run released its domain. `MONTY-SMOKE: PASS` ×2 from the new workspace.
- Sizes (`build-python-cell.sh`): x86_64 ELF 8 327 080 B, PT_LOAD 24 084 347 B (16 MiB heap); riscv64 9 077 736 / 15 231 030
  (8 MiB); aarch64 8 831 960 / 15 610 576 (8 MiB). Budgets 10 MiB ELF, 28 MiB PT_LOAD.
- PAL review (`PalHeapReview`, independent): no blocking findings. Should-fix: no host test for `alloc.rs` (lock, setup from
  linker symbols, abort on bad free). Notes: `realloc` never resizes in place (one growing object reaches ~half the heap, now
  documented in `limits.rs`); a misaligned `__cellos_heap_start` leaves the heap silently empty; the 30 MiB ASSERT covers only
  sections before it.

## Security Considerations

Three walls: the VFS seal (handles only below the grant), the cell's own `below` + `/`-read-only check, and the narrowed catalog
ceiling (`vfs_mutate` only). Environment and Cellbox state are never exposed. RNG quality differs per image (phase 7 guide).

## Risk Notes

- ELF growth may break the budget; trim (`opt-level="z"`, drop `typing` stubs) before raising it.
- The PAL signing needs both roles available at the end of this phase; until then the PAL change stays on dev images.

## Deviation Log

- **Surprise → fallback taken:** a Tier 2 cell cannot share a grant with the VFS (`[grant] GrantShare denied: caller N or target
  3 is not a live private root`), so `WriteHandleGrant`/`WriteGrant` are unusable (Assumption 1 was low confidence). Every write
  is one whole-file `WriteAt`; the limit is the encoded request (~4 KB). Larger results raise `OSError [Errno 27] File too
  large`. **Broader than the 2026-11-30 fallback:** append and offset writes on small files work by read-modify-write of the
  whole file (still one `WriteAt`, not atomic against a concurrent writer) instead of raising. Grant syscalls are not declared.
- **Surprise:** the VFS renames only under `/srv/` and `/mnt/disk/` (`cells/services/vfs/src/dir_ops.rs:88-95`); on `/tmp` and
  other areas `RenameAt` answers `Denied`, which python raises as `PermissionError`. Not a cell limit; the runner asserts the
  refusal on `/tmp`.
- **Decision:** the clock is `DateTimeSource::CallHost`: the PAL has no `SystemTime` (`unsupported::SystemTime`, jiff's
  `Timestamp::now` would panic). The cell answers from the RTC sampled once at start plus the monotonic timer (`clock.rs`), so
  reads never go backwards and keep sub-second resolution with a whole-second or absent RTC. Sleep stays `SleepMode::System`
  (the host still receives `SystemSleep`; PAL `thread::sleep` exists).
- **Decision:** Monty's `set_cwd` gets the shell's cwd, so every path reaches the cell absolute; `policy` normalizes and checks
  `below(cwd)`. `os.getcwd()` reports the real cwd.
- **Deviation:** imports search the cwd (Monty's `SEARCH_PATH` is the working directory), not the script's directory.
- **Deviation:** `os.walk`/`os.scandir`/`glob` (`Path.scan`) raise `NotImplementedError` naming `os.listdir`; Monty's default
  answer for a path call would be a misleading `PermissionError`. No exhaustive dispatch-table test: unhandled calls get Monty's
  own `no_handler_result`, and the runner exercises every handled family.
- **Decision:** the hard-limit reason goes to the session stderr through `counting_alloc::set_reporter` (a non-allocating
  `fn(&str)` writing a static string with `OutputStream::write_all`, stack buffers only); `monty-smoke` keeps the UART line.
- **Deviation:** the runner is `scripts/x86/qemu-python-smoke.sh` (x86 runners live there) on the existing test-hooks image
  (`build-x86_64-monty-smoke-ci.sh` now ships `/bin/python` too). On this serial image the session frontend is the UART, so
  "no python output in the kernel log" cannot be told apart there (both carry `USER: `); it moves to phase 7 (desktop Terminal).
  The no-session and no-entropy refusals are not reachable on this image (the shell always passes a session; the kernel has
  dev-weak-rng); phase 7's TCG desktop without `+rdrand` covers no-entropy.
- **Decision:** the shared code is a lib target `pycell` (`counting_alloc`, `entropy`, `limits`, `compile_options`) used by both
  bins; `ostd::clients::vfs` gained `handle_ops.rs` (`open_dir`, `stat_at`, `write_at`, `unlink_at`, `mkdir_at`, `rmdir_at`,
  `rename_at`) instead of growing `vfs.rs` (already > 200 lines).
