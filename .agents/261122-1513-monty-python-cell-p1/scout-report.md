# Scout report: Monty P1

Recon 2026-11-22 at `943552a03d`.

| Topic | Fact | Source |
|---|---|---|
| PAL heap | Fixed `HEAP_SIZE = 4 MiB` static array (`HEAP_MEM`) with a first-fit free list behind `HEAP_LOCK` | `patches/rust-std-cellos.patch` (`pal/cellos/alloc.rs`) |
| Cell quota | `DEFAULT_QUOTA_BYTES = 16 MiB`, which is both the default and the ceiling; there is no per-path quota (the catalog has only `guest_memory`) | `kernel/src/memory/cell_quota.rs:34-46`; `kernel/src/loader/governed_spawn.rs:226`; `kernel/src/catalog.rs:39` |
| Large stack | `task::user_stack_pages_for(path, kernel_resolved, name)` matches only `/bin/monty-smoke` | `kernel/src/task.rs:711-725` |
| Monty memory hook | `max_memory` reads `monty_types::resource::LIVE_MEMORY`, which only a counting global allocator updates. Without one the limit is "silently not enforced" | `third_party/monty-src/crates/monty-types/src/resource.rs:31,386` |
| monty-alloc | A `GlobalAlloc` wrapper over `System`; a hard limit ends the process through `std::process` | `third_party/monty-src/crates/monty-alloc/src/lib.rs` |
| Monty OS calls | `Path.{exists,is_file,is_dir,is_symlink,read_text,read_bytes,stat,iterdir,scan,resolve,absolute,write_text,append_text,write_bytes,append_bytes,write_bytes_at,create_exclusive,mkdir,unlink,rmdir,rename}`, `open`, `os.getenv`, `os.environ`, `date.today`, `datetime.now`, `os.urandom`, `time.time`, `time.sleep`, `asyncio.sleep`, `import`, `import_stubs`, `typing.get_type_hints` | `monty-types/src/os.rs:54+` |
| Imports | `OsFunctionCall::Import` carries candidate paths; the host answers `ExtFunctionResult::ModuleFile` with the `.py` source | `crates/monty/README.md` |
| VFS client | `ostd::clients::vfs`: `read_file`, `read_file_bounded`, `read_chunk`, `write_file`, `stat`, `mkdir`, … | `libs/ostd/src/clients/vfs.rs:48-176` |
| REPL | `ostd::repl::Repl` (Read fd 0 + RecvTimeout); the Lua cell uses it. **Superseded 2026-11-30:** fd 0 carries no keys in a canonical session; see below | `libs/ostd/src/repl.rs:83,143-160`; `cells/runtimes/lua/src/main.rs:21-28` |
| Net split precedent | `/bin/lua` is `target()` (no network); `/bin/lua-net` is `net_client()`, the same signed binary, right chosen by the resolved path | `kernel/src/catalog.rs:544-562`; `docs/guides/tier1b-lua.md` |
| P0 witness | `cells/demos/monty-smoke` (entropy shim, case runner); `scripts/{build-x86_64-monty-smoke-ci.sh,x86/qemu-monty-smoke.sh}` | P0 plan phase 6 |
| Signed-ELF limit | The kernel copies the ELF minus its signature into its heap to verify it; 12.9 MB failed and 8.2 MB passed | `kernel/src/signing.rs:237-255` |
| PAL governance tool | `scripts/rust_std_promotion/regen_pal_inventory.py` (`--write`, then `--bind-records` after signing) | P0 phase 3 |

## Recon 2026-11-30 (regular images, at `f14ad50f7d` + 16)

P0 witness re-run on HEAD: `MONTY-SMOKE: PASS (runs: 2)` under KVM, Tier 2 admission line present.

| Topic | Fact | Source |
|---|---|---|
| Tier 2 per image | Open: x86 desktop (dev features, `native-domains`, no `policy-required`), RV64 default. Closed: x86 canonical/headless and cloud (`policy-required`), release posture, aarch64 (qualified only with test-hooks) | `run-desktop.sh:44`; `kernel/Cargo.toml:81,119`; `kernel/src/main.rs:442-450`; `kernel/src/loader/domain_admission.rs:149,351-386` |
| x86 packaging | Cell lists `HEADLESS_CELLS`/`DESKTOP_CELLS`; one `cargo build -Z build-std=core,alloc` for `x86_64-unknown-none`, no rust-std hook | `scripts/assemble-x86-image.py:126-188,329-335` |
| x86 signing route | Per-profile binary sets + pinned assembler digest; any assembler edit re-pins | `scripts/cellos_sign/signing.py:58-90` |
| RV64 packaging | VIFS1 `add_kfs`, P2 table `add_row`; stale `add_row micropython → /bin/python` (MicroPython removed in `07eb7d2d9a`); VIFS1 ~9.9 MB free | `scripts/gen-disk-ci.sh:330-440,418`; `gen_disk.ps1:327,369,457-459,610` |
| Path route | Cellbox foreground: Path route (VIFS1/table) first, else VFS read + Elf route (not kernel-resolved → 256 KiB stack) | `libs/terminal/src/stream.rs:177-193`; `cells/tools/cellbox/src/executor.rs:2929-2933` |
| Catalog | `target("/bin/python")` already exists (LEGACY), tests pin it; no policy row needed | `kernel/src/catalog.rs:544`; `kernel/src/loader/launch_profile/tests.rs:276-284` |
| argv | Structured `\0argv1\0…`, 512 B, consumed once; only `ostd::args()` decodes it; PAL `std::env::args` splits on whitespace | `libs/ostd/src/args.rs:16-95`; `patches/rust-std-cellos.patch` |
| stdout | `sys_log`/`println!` → UART `USER:` lines, not the session; session stdout via `ProcessOutput` | `kernel/src/task/syscall/ipc.rs:1194-1235`; `libs/ostd/src/io.rs:153,218-243`; `cells/tools/sys-tools/src/bin/cat.rs` |
| stdin | Canonical session keys arrive as events: `TerminalSession::from_own_context` + `next_event`; Ctrl+C cancels the child (exit 130) | `libs/terminal/src/session.rs:272,467`; `cells/services/input/src/session.rs:2606-2735`; `cells/tests/input-test/src/main.rs:36-99` |
| Files | Shell children are VFS-sealed: path requests refused, handle requests below the cwd grant allowed; wget/posix-shim walk | `cells/services/vfs/src/dirs/bind.rs:127`; `libs/wire/src/ipc.rs:413-455`; `cells/tools/net-tools/src/bin/wget.rs:268-341`; `libs/posix-shim/src/vfs_at.rs:74-140` |
| Lua precedent | Its file read (`OpenRootDir("/")`), REPL (fd 0) and output (`sys_log`) do not work for a sealed session child; copy only its argv dispatch | `cells/runtimes/lua/src/bindings_vfs_handle_read.rs:41` |
| Signing copy | ELF read buffer (S) + `PAYLOAD_SCRATCH` (S−64, never shrunk) in a 32 MiB heap with a quarter reserve; `ed25519-compact` 2.6 has `verify_incremental` | `kernel/src/signing.rs:19-29,237-253`; `kernel/src/main.rs:148-151`; `kernel/src/memory/heap.rs:160-171` |
| Monty host API | `run()` refuses all OS calls; use `start()` + resume; `MontyRepl::feed_start`; no `input()` builtin; wall clock via `sys_get_wall_time` | `crates/monty/src/run.rs:824-840`; `crates/monty/src/repl.rs`; `libs/ostd/src/syscall.rs:2026` |
| Desktop GUI driver | Chrome lane drives the desktop Terminal under nested KVM | `scripts/qemu-tier3-chrome-x86.sh`; `scripts/tier3_chrome_check.py` |
