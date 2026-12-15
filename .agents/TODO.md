# TODO

Việc **chưa xong** và con trỏ tới bằng chứng. Trạng thái thật do source/test quyết định,
không phải bởi dòng chữ ở đây.

Mục nào đã đóng thì **xoá khỏi file này** — không để lại dòng "đã đóng": lịch sử ở
`CHANGELOG.md` / `docs/project-changelog.md`, quyết định ở `docs/decisions/`, kế hoạch +
báo cáo ở `.agents/<plan>/`, cách làm ở `docs/guides/`. Chuỗi tiền lệ: các mục đã đóng
2026-09-19 → 2026-09-27 và đợt dọn 2026-11-02 đã được gỡ, nội dung của chúng nằm ở bốn chỗ trên.

## Current queue — Intel x86-64 C2C Anywhere only (cập nhật 2026-11-02)

[ADR-0022](../docs/decisions/0022-intel-x86-64-c2c-only-direction.md) supersedes
earlier queue ordering. Use the [portfolio](plan-portfolio.md) and
[current focus](../docs/roadmap/current-focus.md) before selecting any task.
Every task must name a direct dependency or measured defect of this direction,
its acceptance scenario and evidence ceiling. Other work is **parked**.

Vừa đóng (không mở lại; chi tiết ở portfolio/CHANGELOG): Ginux lessons đóng 2026-11-01
([plan](261030-1945-ginux-lessons-hardening/plan.md)); x86 runtime board selection và aarch64
core/backend split xong 2026-11-02 ([x86](261031-1241-x86-runtime-board-selection/plan.md),
[aarch64](261031-1241-aarch64-core-backend-split/plan.md)); hv vGIC fix `287377e5d` (guest
AArch64 QEMU virt nhận interrupt, lane hypervisor-machinery tới guest shell); **C2C Phase 03 done
2026-11-02** ở trần x86 QEMU/TCG (slice e CP2,
[record](260927-1100-c2c-anywhere-tier-aware/phase-03e-closure-cp2-approval.md)).

**Ứng viên kế tiếp** (chưa admit; chọn trong portfolio theo promotion rule):
- [ ] **C2C slice tiếp theo** (Phases 03 & 08 done) — Phase 01 đã sign-off 2026-10-09, Phase 02 slice A+B xong, Phase 03e closure xong, Phase 08 fastpath xong (`885525b20`). Toàn bộ execution còn lại bị khoá bởi `CELL-CONTRACT-0024`: cần owner handoff theo slice ([plan](260927-1100-c2c-anywhere-tier-aware/plan.md), [locks](cell-contract-0024-locks.md)).
- [ ] **VFS/storage/search research** — parked; chỉ tiếp tục khi owner yêu cầu
  ([plan](261019-1534-vfs-storage-search-research/plan.md)).
- [ ] **Cellbox physical/production gates** — blocked (Intel vật lý, production). Deferred trong
  [plan](261020-1750-cellbox-cli/plan.md): F-GP-1 (`Bad packet length` 512 KiB), OSD boot proof,
  Tier-3 lane re-pin, D60-3 clock-unit; CBX-24 partial (KSSH).
- [ ] **Ginux Phase 02 debt #23 (owner admission)** — blocked bởi
  [tier1-baseline-admission](260821-1700-tier1-baseline-admission/plan.md) Phase 03
  ([phase-02](261030-1945-ginux-lessons-hardening/phase-02-mutable-global-inventory.md)).

**C2C program (mở, có gate):**
- [ ] Reconcile one exact Intel machine against the HCL: khảo sát và chọn máy Dell OptiPlex 7080 Micro đã hoàn tất (`docs/roadmap/intel-x86-hcl-procurement-survey.md`); physical bring-up và acquisition gated riêng (chờ máy thật). Kiểm thử đã đạt trên cả 3 môi trường ảo hoá (QEMU TCG, QEMU/KVM, VMware). Kèm: Ginux Phase 03 KVM baseline cần máy vật lý có governor/timer metadata. No AMD/new ARM/RISC-V program.
- [ ] **Intel VMX/EPT:** VMX vCPU backend đã verified chạy thật dưới KVM hardware acceleration (`VMXON` active, `X86-VMM-SMOKE: PASS (api-path PortOut+Hlt)` qua VMLAUNCH/VMRESUME và VMCS decode). Còn: qualify full guest lifecycle/storage/network trên Intel ([tier3b-x86-vtx P09](260711-1917-tier3b-x86-vtx/plan.md)); C2C Phase 09 guest bridge phụ thuộc mục này.
- [ ] Qualify two independently verified Intel nodes for LAN C2C: kịch bản ảo hoá 2 node qua bus multicast và peer departure / restart reconnection PASS trên QEMU TCG với bằng chứng phía peer (ARP link-local RFC 3927 announce/reply, `C2C_NEGATIVE=1` FAIL đúng) — review 2026-11-10; PASS cũ của `72a0aa4a3` không có giá trị vì check "first e1000 RX" pass nhờ multicast tự echo. Còn: chạy lại trên KVM, đo kiểm trên 2 node vật lý sau khi mua máy.
- [ ] Close explicit all-tier adapters and relay identity/time/persistence gates;
  measure a bounded workload against Linux on identical hardware/semantics.

## CLI-first: core đủ để dev làm việc trên Cellos (rà 2026-12-08)

GUI đã tách sang `dxsl-org/cellos-gui` (submodule `gui/`); `scripts/check-gui-boundary.py` OK (194 core
package, không crate nào với vào `gui/`). Mục dưới là những gì core còn thiếu, xếp theo mức chặn dev.

**A. Phần GUI còn sót trong core**
- [ ] `libs/wire/src/mime/registry.rs` gắn MIME → `/bin/ocel`, `/bin/terminal`, `/bin/files`; người dùng duy nhất là
  `gui/cells/apps/{files,desktop}`. Chuyển registry sang `gui/` (cần commit cả hai repo).
- [ ] `cells/apps/hypha/tools/spawn/src/spawn-policy.rs`: `SPAWN_ALLOWLIST` chỉ có `/bin/tetris` (cell GUI) ⇒ trên
  cây CLI-only `spawn_cell` không khởi chạy được gì. Chọn một cell CLI không quyền thay thế.
- [ ] `.github/workflows/ci.yml`: các bước/job GUI (clippy/test/build `gui/Cargo.toml`, phase04 GUI lane) chuyển
  sang CI của `cellos-gui`; core giữ job `cli-only` và bước kiểm tra gitlink.
- [ ] Script dựng image có GUI (`run-desktop.sh`, `run-gui.ps1`, `qemu-phase04-gui-test.sh`,
  `qemu-tetris-c-port.sh`, `package-ocel-profile.py`) nên chuyển sang repo GUI khi repo đó có tooling image riêng.
- Ghi chú: `kernel/src/embedded/boot-config/*.toml` (còn dòng `fb-console`/`desktop`) là file sinh, bị gitignore;
  `generate-boot-config.py` chỉ chọn cell có artifact thật nên image CLI-only không có các dòng đó.

**B. Thiếu để dev làm việc (thứ tự ưu tiên)**
- [x] **B1 sshd chạy `cellbox sh` thật (2026-12-09, chỉ khi kernel bật `dev-sshd-shell`):** kernel edge
  `sshd → /bin/cellbox` (Path, `SHELL_EDGE`); input nhận frontend kind Ssh (không bao giờ trả lời trust
  prompt); `FrontendHost::open_ssh`; `cellbox sh -c LINE` dưới frontend trả `$?` thật; sshd `remote.rs` +
  `connection.rs`: `pty-req`/`window-change` (kẹp kích thước), `shell`/`exec` (≤480 B), stderr = extended
  data, flow control hai chiều, `exit-status`/`exit-signal`, `onlcr` khi có pty. Docs: security-model KL5.
  Smoke QEMU RV64 (2026-12-09, `scripts/build-dev-sshd-image.sh`): `ssh exec` (echo, `false`→1, pipe builtin,
  stderr + mã lỗi, redirect lệnh ngoài), `ssh -tt` shell có pty, key lạ bị từ chối (255) đều PASS.
  Còn mở: assembler x86 vẫn cấm `/bin/sshd`. (`env`: P2.6/B6; nhiều kết nối: P5, chỉ bản dev.)
  Đã sửa (2026-12-10): `ssh host cmd < /dev/null` với lệnh ngoài không còn `BrokenPipe` (input cho launch sau
  EndInput, stdin của con đọc EOF ngay, shell giữ EOF khi lấy lại foreground); `exec` ngắn không còn thỉnh thoảng
  `exec request failed` (sshd coi frontend `Closed` trong lúc chờ attach là shell đã chạy xong, lấy output + status).
  Smoke 90 lượt exec liên tiếp PASS; `ssh … 'httpd 8080' < /dev/null` phục vụ được.
- [x] **B2 cài chương trình — pkg v0 (2026-12-09, thiết kế anh duyệt:
  `260712-1000-cell-package-distribution/pkg-v0-sandbox.md`):** `pkg install FILE [NAME] | remove | list | info`
  cài vào sandbox `/data/bin/` (ceiling rỗng: không mạng/thiết bị/ghi file), kiểm cấu trúc ELF/manifest/arch
  trước khi ghi, giữ `.prev`; tìm lệnh `/bin/NAME` trước rồi mới `/data/bin/NAME`. Không đổi kernel/ABI/VFS.
  Còn mở (vẫn lock 0024): ghi `/bin`, gói có quyền, upgrade service, nguồn HTTP. Smoke QEMU: xem B8.
- [x] **B3 chép file vào/ra (2026-12-09, sshd feature dev `dev-sshd-sftp`):** subsystem SFTP v3
  (`sftp.rs` pure protocol + `sftp_vfs.rs`), OpenSSH `sftp`/`scp` chạy được: open/read/write tuần tự/close,
  stat, ls, mkdir, rm, rmdir, rename. Danh tính sshd + luật VFS; `/srv/sshd` bị chặn trước VFS. Docs: KL5.
  Smoke QEMU RV64: `get /srv/sshd/authorized_keys` bị từ chối, `scp` upload PASS.
  Đã sửa (2026-12-09): file ghi qua SFTP từng dừng ở 104 448 B vì mỗi `sync` cấp block inode-table ngay sau block
  data cuối (first-fit) → mỗi block 4 KiB là một extent, tối đa 26. Nay block inode-table cấp từ cuối volume và data
  ưu tiên block liền sau extent cuối (`allocator.rs`); format trên đĩa không đổi. Smoke: put/get 200 KiB, 1 MiB,
  scp 300 000 B khớp từng byte.
  Đã sửa (2026-12-09, anh duyệt đổi format): thư mục quá 7 entry chuyển sang block (`INODE_FLAG_DIR_BLOCKS`, 73
  entry/block, ghi COW, block cũ trả sau khi lật superblock; `engine/dirs.rs`), trần mới = bảng inode 256.
  Volume cũ mở bình thường; engine cũ từ chối volume có thư mục block (`Corrupted`).
  Đã sửa (2026-12-09): bảng inode 32 → 256 slot = 2048 inode/volume; slot 32..255 nằm ở byte 344..2136 của
  superblock (trước là `reserved` = 0), không tăng `FORMAT_VERSION`. Engine cũ từ chối volume đã vượt inode 256.
  Đã sửa (2026-12-10, anh duyệt đổi format): file quá 26 extent chuyển danh sách extent sang block index
  (`INODE_FLAG_EXTENT_BLOCKS`, 256 extent/block, tối đa 53 block = 13 568 extent; `engine/extents.rs`). Block index
  ghi COW từ cuối volume, block cũ trả sau khi lật superblock như thư mục block. Volume cũ mở bình thường; engine cũ
  từ chối file đã index (`Corrupted`). Lane g2-cow giữ trần 26.
  Đã sửa (2026-12-09): SFTP `SETSTAT`/`FSETSTAT` áp size (cắt ngắn, giữ, nới thêm số 0 ≤ 1 MiB), nhận mode/time
  nhưng không lưu → `scp`/`scp -p` hết cảnh báo `fsetstat`.
  Đã sửa (2026-12-10, anh duyệt đổi ABI): VFS có request `Truncate { path, len }` (`0x2f`, cần quyền mutate, quota
  tính như ghi thay cả file); CellosFS `set_len` giải phóng block đuôi/về inline, FAT `File::truncate`, RamFS `/tmp`.
  SFTP `SETSTAT`/`FSETSTAT` size = một lần truncate, bỏ đường vòng `<name>.~t` và trần 1 MiB khi nới.
  Xong a1 (2026-12-12): symlink chỉ lưu link (CellosFS mode 3, VFS `Symlink`/`ReadLink`, SFTP SYMLINK/READLINK/LSTAT;
  không đi theo link), ABI §36.
  Đã sửa (2026-12-10): httpd `/api/files` khi chạy từ shell (bị seal, có cwd grant) đi `OpenDir` từ grant rồi `ListAt`,
  thay vì `ListDir` theo path (bị từ chối sau seal → luôn rỗng); path ngoài cwd trả 404.
  Đã sửa (2026-12-10): VFS path `Rename` nhận cả `/data/` (trước đó `Denied` → SFTP rename trên `/data` hỏng cả với file);
  CellosFS `rename` đổi tên/chuyển thư mục kèm cây con (một lần lật superblock, từ chối chuyển vào chính nó), `mv` trong
  `/data` dùng rename thay copy+xóa. `/srv` vẫn chỉ đổi tên file (ledger chỉ khóa 2 tên, không khóa cây con).
- [x] **B4 lệnh còn thiếu trong cellbox:** đợt 1 xong (`cmd_text.rs`, 12 lệnh có host test): `diff -u`, `cut`, `tr`,
  `stat`, `printf`, `seq`, `true`/`false`, `basename`/`dirname`, `which`, `hexdump -C`. Đợt 2 xong: `df`/`du`
  (`cmd_disk.rs`, VFS có request `StatFs` mới), `xargs` (`xargs.rs`, chạy lệnh con qua dispatch của shell; one-shot
  từ chối như `exec`). Ghi ở `docs/cellbox-cli.md`.
  Đợt 3 xong (2026-12-12, `cmd_files.rs`): `ln -s`/`readlink` (link chỉ lưu, ABI §36), `chmod` (kiểm mode, không đổi gì:
  Cellos không có mode bit), `tar` ustar c/x/t (không nén, ≤ 2 MiB, chặn `..`). `nosuchcmd` giờ trả 127 (lệnh bị
  launch từ chối mà VFS báo không có file).
  Đợt 4 xong (2026-12-13): `gzip`/`gunzip`/`zcat` + `tar -z` (`deflate.rs` tự viết: LZ77 + Huffman cố định khi nén,
  đọc đủ stored/fixed/dynamic, kiểm CRC, ≤ 2 MiB); `less`/`more` (`pager.rs`, TUI vitui ở terminal tương tác, chép
  thẳng khi bị pipe/redirect/one-shot; `cmd | less` chạy được); `man`/`man -k` (`man.rs`, trang nhúng, test ép
  phủ đúng mọi builtin).
  Bổ sung (2026-12-13): builtin đọc được output của một chuỗi lệnh ngoài (`/bin/echo x | grep x | wc`,
  `ext | less`): output gom tối đa 4 MiB rồi chạy builtin như stage capture; chuỗi lệnh ngoài thứ hai sau đó bị từ
  chối (2). Build `--features shell_test` không còn lỗi E0425 (`BUILTINS` có trong test).
  `head`/`tail` không có file thì đọc pipe (`seq 1 20 | tail -n 3`), nhận `-n N`/`-nN`/`-N`, số sai → lỗi 1.
  `/bin/cat` (sys-tools) đọc boot image rồi VFS qua handle từ cwd grant (`/data`, path tương đối, `..`), không path
  hoặc `-` thì đọc stdin; path ngoài cwd báo "outside the working directory". Smoke QEMU 19 ca PASS.
  Từ 2026-12-13 in lần lượt mọi đối số (`cat a b c`, `-` xen giữa), path lỗi báo rồi in tiếp, status cao nhất.
- [x] **B5 chạy nền `&` lệnh ngoài:** xong phần lõi (`cells/tools/cellbox/src/bgjobs.rs`): `cmd &` trên shell có
  session chạy lệnh ngoài thành Cell riêng qua `Pipeline` một stage (stdin rỗng, stdout/stderr là stream shell đọc,
  không `authorize_input` → không bao giờ giữ terminal; đúng CBX-09 spec §3). Prompt thức mỗi 50 ms để relay
  output, báo `[N] Done/Exit S`; `$!`, `jobs`, `kill %N` (huỷ Operation của job), tối đa 8 job; hết session thì
  huỷ + reap. `fg`/`bg` trả 2 (không có session để chuyển). Bổ sung 2026-12-13: pipeline `&` toàn lệnh ngoài
  (`a | b &`, mỗi job là một `Pipeline` nhiều stage) và `> FILE`/`>> FILE` ở stage cuối (shell ghi nối dần vào
  file khi relay); vẫn từ chối `<`, `2>`, redirect ở stage giữa, builtin/typed/ssh trong job. Chú thích "refuses
  `&`" trong `aarch64-boot.rs` và `qemu-phase03-pipeline-test.sh` đã sửa (các ca đó vẫn chạy foreground có chủ
  đích). Output job giờ cũng relay trong lúc lệnh foreground chờ
  Ctrl-C (`job_latch` → `bgjobs::relay_during_foreground`, tối đa 1 lượt/50 ms); TUI (`less`/`edit`/`top`) giữ
  output vào bộ đệm ≤64 KiB, in ở prompt sau (P1.6); `fg` xong ở P8. Chốt 2026-12-15; phần còn lại ở "Nợ CLI còn lại".
- [x] **B6 `PATH`:** giữ `PATH`/`OS` là key hệ thống bất biến của Config (D-Q2). Shell có biến `PATH` riêng
  (`pkg::resolve_in`): `/bin` luôn trước, rồi các thư mục tuyệt đối trong `PATH` (mặc định `/data/bin`, ≤16, bỏ `.`/tương
  đối); `env`, `which` và mọi launch ngoài dùng chung. `export PATH` vẫn 1 nhưng gợi ý cách gán. Ghi ở
  `docs/cellbox-cli.md` (Command lookup and `PATH`).
- [x] **B7 ghi file:** mô tả cũ sai. Đúng là: wire không có giới hạn u16, giới hạn thật là khung IPC 4 KiB;
  `/data` là CellosFs (littlefs, `manager/disks.rs`), FAT16 chỉ là VIFS1 boot, `/mnt/sd` FAT32; backend đã có
  `write_at`, ghi theo offset có sẵn qua handle (`WriteHandleGrant`, ≤64 KiB/lần, có quota).
  Xong (2026-12-09): `cmd_fs::vfs_write_chunked` (cp, redirect `>`/`>>`, tee, pkg) dùng chunk ≤3 KiB vừa khung
  4 KiB thay vì 400 byte (ít IPC hơn ~8 lần), có test encode. `ostd::fs::File` cũng ≤3 KiB (P8);
  chmod xong (2026-12-15, ABI §40); symlink xong (a1). setstat size đã có (`Truncate`).
  Xong B7-A (2026-12-09): SFTP ghi theo offset bất kỳ (ghi đè, nối, lỗ ≤1 MiB điền 0) và handle read-write, qua
  `VfsClient::write_handle` (`WriteHandleGrant`). Grant syscalls chỉ khai báo trong build `dev-sshd-sftp`,
  có test pin `sshd/src/syscall_pin.rs` cho cả hai build; ghi ở security-model.md. Smoke QEMU: `sftp reput`
  (nối theo offset) PASS.
- [x] **B8 toolchain (2026-12-09, anh chọn build chéo trên host):** `scripts/cellos-pkg-build.py`
  `build` (cargo với cờ codegen của lane image, riscv64/aarch64/x86_64, `--sign` qua `cellos-sign`), `check` (lặp lại đúng
  luật từ chối của `pkg install`, test `scripts/test_cellos_pkg_build.py` ghim vào `pkg.rs`/`libs/abi`), `stage` (mcopy vào
  P1 FAT32 = `/mnt/sd` của disk đang tắt, không cần mạng) và `push` (scp/SFTP + `ssh` exec `pkg install`, chỉ build
  dev). Mẫu `cells/demos/hello-pkg` (manifest rỗng, 5 syscall). Hướng dẫn `docs/guides/cli-dev-workflow.md`.
  Smoke QEMU RV64 (disk dựng lại từ HEAD): stage → `pkg install /mnt/sd/hello-pkg` → chạy từ `/data/bin` (Tier 2,
  sandbox), `&`, `which`, `export PATH` gợi ý, `pkg remove`, `pkg install` từ chối file không phải ELF.
  Smoke bắt được lỗi có từ trước và đã sửa: `wc`/`head`/`tail`/`sort`/`uniq`/`awk` đọc file qua BootFS nên không mở
  được file trong `/data`; nay đọc qua VFS trước (≤1 MiB), BootFS chỉ là fallback.
  Smoke cũng bắt được lỗi có từ trước: trên shell legacy (image headless, không có terminal session), lệnh ngoài ghi thẳng
  console. Vì vậy `/bin/echo zz > /data/e.txt` tạo file rỗng và `ext | tr` bỏ qua builtin mà không báo gì. Đã sửa
  theo hướng từ chối rõ ràng: `typed::admit` (`externals=false`) từ chối `>`/`>>` của lệnh ngoài và mọi pipeline có
  stage ngoài, status 2, trước khi chạy. Sau đó (cùng ngày, anh duyệt) mở hẳn: shell legacy tự tạo một root
  Operation riêng (`executor::pipeline_parent`) và chạy pipeline ngoài qua `ExtRun` như khi có session; smoke QEMU
  `/bin/echo zz > /data/e.txt`, `>>`, `a | b | hello-pkg w > FILE`, `echo xyz | hello-pkg` đều đúng. Đã sửa
  (2026-12-10): Ctrl-C dừng pipeline/redirect ngoài trên shell legacy (`executor::poll_legacy_interrupt` poll không chặn
  key event của input service + UART ring, scrub phím khác); smoke QEMU `nc -l 5556 > /data/nc.out` + `^C` → 130.
  Lệnh ngoài trần (2026-12-11): shell giữ focus, `NotifyOnExit` + poll console, ^C → `ForceExit` → 130; kernel cho
  ForceExit/NotifyOnExit trên root do chính cell gọi launch (hẹp hơn cấp SpawnCap, ghi security-model).
  2026-12-12: theo quyết định chủ dự án, `/bin/cellbox` giữ SpawnCap trên mọi image (catalog row, SHELL_EDGE,
  DEV_POLICY, selftest; security-model "Shell SpawnCap").
  Đã sửa (2026-12-12): lệnh không tồn tại trả 127 (launch `Denied` + VFS báo không có file → "command not found").
  Builtin đọc output lệnh ngoài (`ext | tr`): xong 2026-12-13 (xem B4).
  `push` đã smoke trên image dev (`scripts/build-dev-sshd-image.sh`): push hello-pkg rồi `ssh … hello-pkg` PASS;
  `gen_disk.ps1` fail khi có zig trong PATH (`zig-mlibc-smoke` lỗi build → `cellos-sign` từ chối cả bộ); compiler
  trên Cellos, hộp dev Linux Tier 3.

### Plan CLI dev-parity (`.agents/261213-1200-cli-dev-parity/plan.md`, duyệt 2026-12-13)
- [x] **P1 dòng lệnh:** `line_edit.rs` (con trỏ, phím readline, Ctrl-R, Tab lệnh/path), lịch sử bền
  `/data/.cellbox_history` + `HISTFILE` (D5), `PS1` (mặc định vẫn `Cellos > `), `cd`/`cd -`/`~` → `/data`,
  `/data/.cellboxrc` (D6), biến shell 64 × 1023 B, output job giữ lại khi đang mở `less`/`edit`/`top`.
- [x] **P2 ngôn ngữ shell:** xong P2.1 glob, P2.2 redirect fd, P2.3 heredoc, P2.4 `$(( ))`/`${VAR…}`/`$()` lồng,
  P2.5 script (parser đệ quy: `if/elif/while/until/for/case/{}`/hàm lồng nhiều dòng, prompt `> ` đọc tiếp;
  `sh FILE`/`sh -c`/`./FILE` ngữ cảnh riêng, `$0 ${10} "$@" shift set -e/-x/-- local return`), P2.6 env
  (`export`/`export -n`/`unset`, `NAME=V cmd`, ≤64 biến/4 KiB vào `ChildContext`, PATH/OS bất biến), P2.7 nhiều chuỗi lệnh ngoài
  xen builtin trong một pipeline (`a | tr | b | sort`). Đã smoke QEMU + push (`137f608c66`).
- [x] **P3 lệnh + cờ:** xong `sha256sum md5sum cmp nl rev tac paste fold column comm join od strings yes split`.
  Xong `realpath mktemp expr patch file tree hostname whoami id nproc type command time timeout watch`.
  Xong cờ grep (`-A/-B/-C/-o/-w/-l/-L/-m/-h/-H --include/--exclude/--exclude-dir`).
  Xong sed nhiều lệnh (`-e -f -i -s`, `;`, `{}`, range, `a/i/c y q h/g/x n =`).
  Xong find biểu thức (`-type -maxdepth -mindepth -size -empty -path -prune -delete -exec ;/+ -print0`, `! -o ( )`); `-newer`/`-mtime` chờ P4.
  Xong head/tail (`-c`, nhiều file, `-n -N`/`+N`, `tail -f -s`) và sort (`-k -t -h -V -f -b -s -c -z -o`).
  Xong cp/mv (`-n -i -f -v -a`), ls (`-S -r -h -d -1`, nhiều path). Chờ P4 (mtime): `ls -t`, `cp -p`, `find -newer/-mtime`.
  Đã smoke QEMU + push (`df57656f2a`); `find -newer`, `ls -t`, `cp -p` chuyển sang P4.
  `netstat`/`ss`: xong 2026-12-15 (raw `0x42`, ABI §41, phạm vi A).
- [x] **P4 mtime (D1):** xong server: VFS `StatEx` (0x32 → `StatEx{size,kind,mtime_ns}` 0x11) và
  `SetTimes` (0x33, cần quyền mutate); CellosFS đóng dấu `mtime/ctime` mỗi inode staged từ RTC
  (`set_now`, không đổi format), RamFS `/tmp`, FAT `WallClock` thay `NullTimeProvider`; ostd
  `stat_ex`/`set_times`; ghi ABI §38. Xong cellbox: `ls -l` có ngày giờ UTC, `ls -t`, `stat` có
  `Modify:`, `touch -c -d -t -r` (SetTimes), `find -mtime/-mmin/-newer`, `cp -p/-a` và `mv` qua
  copy giữ mtime. Xong SFTP: ATTRS trả `ACMODTIME`, `SETSTAT`/`FSETSTAT` lưu mtime qua `SetTimes`
  (backend không giữ time thì bỏ qua, vẫn OK), `ls -l` của sftp có ngày. Xong parser hiểu `\X` giữa
  dòng (`expr 6 \* 7`, `-exec … \;`, `\$`, trong `"…"` chỉ `\$ \` \" \\`). Đã smoke QEMU + push (`3453cc6292`).
- [x] **P5 sshd nhiều phiên (D3):** xong reactor bảng client ≤4 (`MAX_CLIENTS`, chỉ bản `dev-sshd-sftp`;
  bản thường 1), input giữ riêng phím từng frontend Ssh (test âm, trần 8 frontend/holder có sẵn),
  `exec` > 480 B (≤32 KiB, chỉ bản dev) chạy `cellbox sh -s`, dòng lệnh vào như paste đầu tiên.
  Ghi security-model KL5, cli-dev-workflow. Smoke QEMU 15/15 (`.agents/.tmp-p5-smoke.py`): 2 shell ssh song song +
  exec thứ 3 + scp, `tail -f` ở phiên A thấy dòng phiên B ghi, exec 762 B qua `sh -s` (status đúng).
  Xong nợ stdin của `exec` không pty: sshd gửi byte thô (`SubmitRaw`, `ShellAction::Start{pty}`) và launch
  với `CELLBOX_STDIN=stream`; shell bật raw, lệnh đầu tiên không có stdin riêng đọc nó (lệnh `/bin` đứng
  đầu stream qua `ExtRun`, builtin đọc tới EOF ≤4 MiB); `rm` chỉ đọc stdin khi `-i`.
- [x] **P6 git local (D2):** builtin `git` (`cells/tools/cellbox/src/git/`): zlib (`deflate::zlib/unzlib`),
  SHA-1, loose object, đọc pack/idx v2 + delta + `packed-refs`, index DIRC v2/v3, `.gitignore`. Lệnh: init config
  add rm mv restore status diff log show commit branch switch checkout reset tag stash rev-parse cat-file
  ls-files hash-object. Không mạng, không merge/rebase, không mở editor (`-m`/`-F`). Host test chéo với git 2.43:
  `git fsck --strict` pass trên repo Cellos ghi; Cellos đọc repo host sau `git gc --aggressive`; output
  status/diff/log/show/ls-files giống hệt từng byte. Smoke 34/34: repo host đã pack chép thẳng vào `/data`
  (tên dài, bên dưới); đọc pack cần giữ dir handle tới khi đọc xong (`VfsClient::read_range`, 2026-12-15).
- [x] **Tên CellosFS dài tới 255 B** (`INODE_FLAG_LONG_NAMES`, slot tiếp nối; anh duyệt đổi format 2026-12-15):
  repo host đã pack chép thẳng vào `/data`. `docs/abi-boundary-records.md` §39; test `libs/cellos-fs/tests/long_names.rs`.
- [x] **P7 shebang:** `#!/bin/python[3]`/`env python[3]` chạy `python --name F - ARG…`, script qua stdin (Here),
  đầu pipe/redirect/PATH như lệnh ngoài (không `&`, không đứng sau `|`: stdin là chương trình); interpreter khác 126. Monty patch 0002 `set_argv` → `sys.argv[1:]`.
  Tập con Monty ghi ở `docs/guides/tier2-python.md`. Lua không có trong image dev (build lỗi newlib).
- [x] **P8 nợ nhỏ:** `wc` stdin rỗng in 0; `ostd::fs::File::write_all` chunk ≤3 KiB (đóng B7 phần ostd);
  `fg [%N]` chờ job, relay output, Ctrl-C huỷ (130), không trao phím; `bg` vẫn 2; gỡ ghi chú cũ ở cli-dev-workflow.
- [x] **P9 smoke một ngày dev:** `scripts/qemu-cli-dev-day.sh` + `scripts/cli_dev_day.py`, 24 bước qua 2 phiên
  `ssh -tt` + exec + sftp (git, heredoc, sed, grep -rn, find -newer, patch, `sh` + `set -e`, `#!` python,
  job nền + `tail -f`, Tab, Ctrl-R, `sftp get -r` + host `git fsck --strict`). Lỗi bắt được: `grep -r` dừng
  ở object git (giờ bỏ qua file nhị phân), `wc` thừa dấu cách cuối. CI: job `cli-dev-day` (QEMU lane, chạy trên
  runner self-hosted hoặc workflow_dispatch `heavy`). Lần chạy CI đầu (run 49309792234) 23/24: dòng `[N] TID`
  (stderr) có thể đến sau prompt qua ssh; driver không còn neo `^` (`e8681f1062`).
  Cùng đợt: "Host unit tests" đỏ từ `1912c18c3f` (`entry symbol main declared multiple times`, chỉ với
  `CARGO_INCREMENTAL=0 --features display`): `ostd/startup.rs` khai `extern "C" fn main` cả ở build host; nay chỉ
  bare metal (`271b943a70`).

**Nợ CLI còn lại (ngoài plan, chốt 2026-12-15; làm khi anh chọn)**
- `bg`, Ctrl-Z (không có stop/continue cho Cell); lệnh ngoài trần tự đọc console thì shell không relay job nền.
  Xong (2026-12-15, c): `netstat`/`ss [-tulanp]` qua raw net `0x42` (ABI §41): thấy socket của mình + mọi listener;
  socket Cell khác chỉ trong image dev-sshd (`dev-netstat-all`). Cột `Cell` = `id/tên` Cell chủ (record 28 B, ABI §41 sửa).
  Xong (2026-12-15, b): clippy `--features shell_test` sạch (cfg-gate hàm chỉ REPL dùng, ssh.rs allow dead_code).
  Xong (2026-12-15, c): `chmod` thật: VFS `SetMode`/`GetMode` (ABI §40), CellosFS `perm` byte 500..502, RamFS `/tmp`;
  `ls -l` in `-rwxr-xr-x`, `stat` thêm `Access:`, SFTP SETSTAT lưu mode và STAT báo lại. Mode chỉ là nhãn.
- `git` qua mạng, merge/rebase; compiler trên Cellos; gói có quyền + ghi `/bin` (lock 0024).
- Image: `cell_store.img` vừa cửa sổ 32 MB P6 (xong, `254ac163ef`); assembler x86 cấm `/bin/sshd` (có chủ đích: image
  x86 canonical không có sshd; dev sshd chỉ có bản RV64).
  Xong (2026-12-16): `gen_disk.ps1` không còn lỗi khi có zig trong PATH. Zig cell giờ opt-in (`CELLOS_ZIG_CELLS=1`):
  `cellos-sign` từ chối zig-hello (Tier 1, không phải crate `cells/` nên không quy được), zig-mlibc-smoke link lỗi
  với zig 0.13 (`libc not available`, thiếu `puts`/`printf` dù `third_party/mlibc/build/libc.a` có) hoặc bỏ qua khi
  không có `libc.a`. Path dùng `Join-Path` (trước ghép `\` hỏng trên Linux).

## Desktop Ecosystem & GUI Roadmap

[Unified desktop](261019-1310-unified-desktop/plan.md) ghi 11/11 pha completed (2026-10-19); theme,
session tabs, taskbar/Spotlight, snap/F11, Files, Quick Look, GUI Terminal và đóng gói desktop x86
(`scripts/assemble-x86-image.py --profile desktop`, promote S10-5 `8d9c8165c`) đã có trong code.
Còn mở:
- [ ] **Tier 3 app thật trong VM:** IPC contract `vmm_session` (`VmmLaunchRequest`, `VmmLaunchReply`, `VmmInputForwardRequest`), `ScanoutBridge` `SurfaceRole::Interactive`, client wiring trong `chrome` và `vm-runner` (`c47ccafae`), và server-side dispatcher trong `hypervisor` (`run_loop_x86.rs:service_app_session_ipc`, `b31d55dba`) đã hoàn tất; smoke test x86 VMM PVH guest boot đạt PASS trên QEMU 10.2.0 (`scripts/qemu-hypervisor-smoke-x86.sh`). Còn: đo kiểm GUI tương tác trực tiếp qua desktop compositor khi chạy full image.

## Kiến trúc & nợ kỹ thuật tồn đọng
**Kiến trúc (không có fix đơn lẻ, ghi để không quên):** `syscall.rs` 11 863 dòng / `snapshot.rs` 234 KB (x86
`kernel_image()` trả `None`) / `cell_session.rs` 132 KB; CI đã bổ sung bước build-check kernel với
`--no-default-features --features production-relay-image` trong job `kms-ssh-dev-posture`;
provenance `kernel/src/embedded-*/kernel_fs.img` đã làm rõ: canonical `embedded-x86_64` được commit có `manifest.json` bảo vệ, các lane khác tạo động qua `EMBEDDED_OVERRIDE` (build script), `build.rs` đã cập nhật mô tả.

## Parked / deferred backlog — subject to the current queue

Chỉ còn việc chưa xong. Old `[in-progress]`/`next` wording is not permission to resume; preserve
source/tests/evidence and do not rerun recorded failures just to reconfirm them.

- [ ] **Tier 3 application evidence:** Python gate (`scripts/qemu-x86-python-gate.sh`, Alpine 256 MiB) PASS trên
  QEMU-TCG; job CI `qemu-x86-tier3-python` chưa có kết quả hosted quan sát được **(verify)**; lần lỗi apk kế tiếp cần
  `QEMU_NET_CAPTURE` để tách CDN/SLIRP/guest. Cổng **browser** còn mở: RAM, virtio-gpu scanout, virtio-input và tương
  tác thật qua compositor. Boot-to-shell ARM64 nghiêm ngặt cần KVM/phần cứng thật (QEMU-TCG chỉ là machinery evidence).
- [ ] **D5 scale profiles (parked, portfolio "Parked candidates"):** đo 2026-10-03 được 295 cell với boot heap 4 MiB;
  heap 64-bit nay 32 MiB (`1d791550d`, `kernel/src/main.rs` `HEAP_FRAMES`) ⇒ baseline N=64/128/256/512 với M heavy
  phải đo lại (`scripts/qemu-cell-scale.sh --heavy M`,
  [report](reports/d5-cell-scale-remeasure-261003.md), `docs/roadmap/beam-parity-backend-roadmap.md` §2.2–2.3). Đòn bẩy/nợ liên quan:
  - chi phí heap ≈9,7 KB/cell, phần lớn là `CellSegments.pages`: đã tối ưu hoá dung lượng Vec (shrink_to_fit, reserve chính xác writable_count, binary_search); tiếp tục nghiên cứu nén segment list hoặc chia sẻ trang immutable;
  - heap phía cell là arena tĩnh (`ostd::heap`, `declare_custom_heap!`), chưa có syscall grow (`brk`/`mmap`-style);
- allocation infallible còn lại trên đường spawn/exit: `BTreeMap::insert`, `queue.clone()` trong `scheduler::exit_task` đã loại bỏ hoàn toàn bằng `task.completion.take()`, `cell_owners` đã chuyển thành sparse `BTreeMap` (commit `3d6a31617`), `Box::new` trong `spawn_with_stacks_configured` đã chuyển sang `try_box` fallible (trả `Result<usize, ViError>`), `to_vec`/`clone` nhỏ trong test-hooks;
  - cell không load khi khách có ≥4 GiB RAM: đã nâng `CELL_VA_START` lên 64 GiB (`0x10_0000_0000`), loại bỏ triệt để va chạm identity-map với RAM vật lý cao.
- [ ] **Beam-parity B1/B2** (B0 done): B1 concurrency trong cell + cancellation (cần ADR cancellation); B2 cost/scale
  per-request (WIP-limited cùng D5).
- [ ] **Cell-native portability residual:** port bên thứ ba cần `fork`/`exec` (process tree) vẫn class D; C TLS xem mục std thread.
- [ ] **mlibc** chưa hoàn tất: `third_party/mlibc` chỉ có `sysdeps`, không có `build*/libc.a`; thiếu
  `malloc`, `printf`, `free`, `clock_gettime`.
- [ ] **Manifest & tooling (item 18):** Manifest v2 + tooling done (`85df7fc0f`); đổi field vật lý blocked chờ Manifest v3
  + phê duyệt ABI riêng (tách `execution_tier`, `runtime_profile`, `protection_class`, `capabilities`, `admission evidence`).
- [ ] **Cổng hoàn tất App tiers (item 20):** bỏ Tier 1b/3b/SDK L1/L2 ngoài compatibility; Tier 1 production admission;
  Tier 3 ít nhất một lane hardware-qualified; Tier 2 chỉ công bố khi private-domain containment có negative evidence;
  SDK module/profile matrix + examples khớp code. Ledger: `docs/app-tier-acceptance-ledger.json`.
- [ ] **Floor backend + production admission (items 1, 2, 7, 8, 9):** chọn floor backend & hardware; security review
  floor/A-B; production-admission authenticated runner (Phase 07 mới software-only); hostile + physical power-loss matrix;
  evidence bundle bất biến.
- [ ] **RPi3 (parked 2026-10-08, ADR-0022 "Explicitly deferred"):** SD, HDMI, I2C/SPI, EL2 monitor, USB DWC2, bàn phím
  và guest Alpine tới `~ #` đã chạy trên board; IPC/routing/MAC/data-toggle/Tx-FIFO của đường LAN9514 đã sửa. Blocker
  còn lại: **thiết bị LAN9514 tự rời bus** (`GINTSTS.DISCONNINT`, `HPRT0=0x400`, `HFNUM` đóng băng, `GINTMSK` còn đúng)
  trong cửa sổ không có transfer USB. Ảnh cuối `cellos.uimg` `7389e532…` (lượt 56). Ba luồng mở:
  (1) recovery re-enumeration khi mất port (`reset_port` → re-enumerate hub/bàn phím/LAN9514 → `init()` → reset
  toggle/FIFO → đăng ký lại front-end); (2) thử nguồn 5 V ≥2,5 A và một boot không cắm bàn phím (brownout);
  (3) ảnh chẩn đoán `no-hid-poll`. Còn: MAC placeholder `02:00:00:00:00:01` phải duy nhất theo board; `--app`
  (stage app + `rdinit=/bin/<app>`, init guest `scripts/pi-guest-init`, initramfs qua `tools/prepare-guest-initramfs.py`)
  và lớp base 512 MiB cho browser; surface virtio-gpu của guest vào compositor; trim driver cho board khác. RPi3 không là
  đích Tier 3 (vào EL2 rồi `eret` xuống EL1). Plan: [phase-05-lan9514](260823-rpi3-hardware-completion/phase-05-lan9514-ethernet.md).
- [ ] **RISC-V board bring-up** (StarFive VisionFive 2, Pioneer) — parked theo ADR-0022.

## Blocked (chờ phần cứng hoặc governance)
- [blocked] **`cohort.dirty_bundle` còn worktree-sensitive** (`scripts/app_tier_acceptance/cohort.py`): so bytes của
  `patch.path` với `git diff --binary <revision>` của *worktree hiện tại*, nên một claim `dirty: true` sẽ đỏ ngay khi
  có commit sau đó. Ledger thật hiện chỉ có 1 claim không có `dirty`/`dirty_bundle`; đổi ngữ nghĩa là quyết định
  thiết kế của owner.
- [blocked] **SDK relay client mutual TLS**: đường relay hai real-broker bị chặn bởi các entry gate
  protected-persistence, authenticated-time và reviewed pending-key-binding dưới KMS opcodes 9–14 đã freeze trong
  `.agents/260825-1726-kms-silo-production-root/phase-04-service-net-mutual-tls-integration.md`;
  chỉ mở lại khi DEV_REFERENCE Phase 8 phát ra đúng `GO: PHASE4_ENTRY_GATES_SATISFIED`. Không phải blocker toàn
  cục cho single-guest hay việc local khác.
- [blocked] **Phase 04 two-node/direct-LAN** theo authority mTLS; không chặn single-guest gate.
- [blocked] **Phase 06 trên ARM64**: synchronous TCG fault xảy ra trước guest probe; không hạ gate và không suy diễn
  PASS từ kết quả x86. `287377e5d` cho ARM64 hostile runner chạy mọi probe stimulus **(verify)**.
- [blocked] **App Tiers completion** (item 17): cần phần cứng (RPi4b + secure controller riêng, hoặc secure boot +
  remote CAS service). Tier 1 baseline và Tier 1 rust std done (ledger Phase 06 `IMPLEMENTED` 2026-09-29;
  promotion/approvals vẫn blocked); Tier 3 blocked.
- [blocked] **AI inference server demo = G2 Level A** (item 21): đường CPU done (`/bin/ai`, `service::AI = 15`);
  NPU RK3588 + P99 bound + front HTTP chờ board; **[owed]** Law 1 xác nhận 2 lần cho interface AI trước khi coi ABI frozen.
- [blocked] **Port Drivers phase 06**: cần board RK3588 (Radxa ROCK 5B) để boot và giữ UART log; chốt phiên bản/giấy
  phép/quyền phân phối RKNN SDK; chưa chạy inference thật (load → input → run → output → cleanup và các đường lỗi);
  chưa chứng minh buffer/DMA/cache lifecycle và quyền sở hữu IOMMU/SMMU của NPU; chưa có P50/P95/P99,
  memory-pressure, restart/fault-injection, stale DMA; chưa có X390 cho implementation thứ hai.
- [blocked] **Hardware + AWS cho KMS Silo**: StarFive VisionFive 2 v1.3B, STM32H573I-DK,
  Infineon OPTIGA TPM 2.0 SLB9672, và AWS DEV account/region.
- [blocked] **Production trust keys**: test/release key separation đã landed (`a88658288`, `release-posture`,
  `CELLOS_RELEASE_CELL_PUBLIC_KEY`); còn provisioning release key thật (CI secret) và đường public-key fleet
  (`docs/security-model.md` dòng 45) **(verify)**.
- [blocked] **Ginux physical:** Intel vật lý, KVM và durable (CellosFS-owner) recovery không được claim; xem
  [plan](261030-1945-ginux-lessons-hardening/plan.md).
