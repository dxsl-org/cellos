# Plan: dev làm việc trên Cellos terminal thay cho Linux terminal

Ngày lập: 2026-12-13. Trạng thái: **chờ chủ dự án duyệt một lần**.
Phạm vi: những việc trong core (cellbox, sshd, VFS, sys-tools). GUI nằm ngoài phạm vi.

## Định nghĩa "xong"

Một dev ssh vào Cellos (image dev) và làm trọn một ngày làm việc mà không phải mở terminal Linux. Ngoại lệ duy nhất là build chéo trên host (B8).

Trong ngày đó dev phải làm được:

1. Mở 2 phiên song song: một phiên sửa code, một phiên chạy chương trình.
2. Gõ lệnh với sự tiện như bash: sửa giữa dòng, Tab, Ctrl-R, glob, `2>&1`, heredoc.
3. Viết và chạy script `.sh` có tham số.
4. Tìm, sửa và so sánh file: `grep -rn`, `find`, `sed`, `diff`/`patch`, `ls -l` có ngày giờ.
5. Quản lý phiên bản bằng `git` ngay trên máy.
6. Chạy script Python/Lua, chạy chương trình đã cài, chạy nền, xem log.
7. Chép file vào và ra (đã có từ B3).

Kiểm chứng bằng một smoke "một ngày dev" trên QEMU (P9).

## Hiện trạng (rà 2026-12-13)

| Nhóm | Đã có | Thiếu (bằng chứng) |
|---|---|---|
| Sửa dòng lệnh | Gõ, Backspace, ↑/↓ lịch sử (`executor::terminal_read_line`) | ←/→/Home/End/Delete, Ctrl-A/E/K/U/W, Tab completion, Ctrl-R. Lịch sử mất khi thoát. Prompt cố định là `Cellos > `, không hiện cwd. |
| Ngôn ngữ shell | `;` `&&` `\|\|` `if` `while` `for` `case`, hàm, `$(…)` một tầng, `$1..$9`, `source` | glob `* ? [..]` (parser.rs: "no globs"). `2>&1`. Heredoc. `$((…))`. `$()` lồng. `$@ $# shift`. Chưa chạy được `sh FILE` hay `./x.sh`. Thiếu `set -e`, file rc, `cd -`, `~`. |
| Môi trường | Biến `PATH` riêng của shell (B6) | `export` bị từ chối. Lệnh con nhận `environment: &[]` (executor.rs:5140), dù `PipeSpec` đã cho phép tới 64 biến. |
| Redirect lệnh ngoài | `>` `>>` và pipeline lệnh ngoài | `<` và `2>` bị từ chối khi pipeline có lệnh ngoài (typed.rs:818, 824). Builtin chỉ đọc được một chuỗi lệnh ngoài. |
| Lệnh | 85 builtin cùng sys-tools/net-tools | Thiếu `sha256sum md5sum cmp realpath mktemp yes nl rev tac paste split fold column comm join od strings file patch time timeout watch expr tree type command hostname whoami id nproc netstat`. Với lệnh đã có: `find` chỉ nhận `-name`; `sed` chỉ một lệnh; `grep` không có `-A/-B/-C`; `sort` không có `-k/-t`; `ls -l` không có giờ. |
| Metadata file | Inode CellosFS đã có trường `mtime` (format.rs:332) | VFS `Stat` chỉ trả `{size, is_dir}` (wire ipc.rs:565). Vì vậy `ls -l`, `stat`, `find -newer` và SFTP attrs không có giờ. |
| Truy cập từ xa | ssh shell/exec, SFTP (dev feature) | sshd chỉ phục vụ **một kết nối một lúc** (reactor.rs:1). Lệnh `exec` tối đa 480 B. |
| Quản lý phiên bản | — | Không có `git`. |
| Chạy script | `python` (Monty, tập con), `lua` | Chưa có shebang. Chưa có smoke "script trong `/data` gọi qua PATH". |
| Chạy nền | `&`, pipeline `&`, redirect, `jobs`, `kill`, relay khi chạy foreground | Chưa relay khi đang mở TUI (`less`/`edit`/`top`). `fg`/`bg` trả 2. |
| Thư viện | — | `ostd::fs::File` ghi mỗi lần 400 B (fs.rs:237). Trần thật của khung IPC là ~3 KiB. |

## Các pha (làm theo thứ tự; mỗi mục một commit, mỗi pha một lần push)

Mỗi commit đều có host test. Trước mỗi push chạy clippy riscv và gate pre-push. Smoke QEMU chạy ở cuối mỗi pha. Docs cập nhật ở `docs/cellbox-cli.md` và `.agents/TODO.md`.

### P1. Sửa dòng lệnh và tiện nghi tương tác (cellbox, cỡ M)
1. Con trỏ trong dòng: ←/→, Home/End, Delete, Ctrl-A/E/K/U/W/L. Vẽ lại phần đuôi dòng theo độ rộng ký tự, dùng lại `cell_width` của edit.
2. Tab completion:
   - Từ đầu dòng: gợi ý builtin, rồi `/bin`, rồi các thư mục trong `PATH`.
   - Các từ sau: gợi ý path qua VFS.
   - Có một ứng viên thì điền luôn. Nhiều ứng viên thì điền phần chung; Tab lần hai liệt kê.
3. Ctrl-R tìm ngược trong lịch sử.
4. Lịch sử bền: lưu ở `/data/.cellbox_history`, giữ 1000 dòng. Dòng bắt đầu bằng dấu cách không được ghi. Có `HISTFILE=` để tắt (**D5**).
5. Prompt `PS1` mặc định là `cwd $ `, có `\w`/`\u`/`\$`.
   - *Lệch khi làm:* khi chưa đặt `PS1` thì prompt vẫn là `Cellos > `, vì hàng chục runner CI và smoke chờ đúng chuỗi này. Muốn `cwd $ ` thì đặt `PS1='\w \$ '` trong `.cellboxrc`.
   - `cd -`, `~` → `/data`.
   - File rc `/data/.cellboxrc` được source khi mở shell tương tác (**D6**).
6. Relay output job nền cả khi đang mở `less`/`edit`/`top` (đóng nốt B5).

### P2. Ngôn ngữ shell đủ để viết script (cellbox, cỡ L)
1. Glob `* ? [..]` theo VFS. Không khớp gì thì giữ nguyên chữ, như bash. Có trần 4096 kết quả.
2. `2>&1`, `>&2`, `&>`.
   - `2> FILE` và `< FILE` cho lệnh ngoài và pipeline: shell mở stream từ file hoặc vào file, giống cách đang làm với `>`.
   - Các lỗi từ chối hiện tại ở typed.rs được gỡ khi có đường đi tương ứng.
3. Heredoc `<<EOF`, `<<-EOF`, `<<'EOF'` (cả trong script).
4. `$((…))` số nguyên 64-bit, đủ `+ - * / % == != < > && || !`.
   - `$()` lồng nhiều tầng.
   - `${VAR:-x}`, `${#VAR}`, `${VAR%suf}`, `${VAR#pre}`.
5. Script:
   - `sh FILE [ARG…]` và `./FILE`: file text có `#!/bin/sh` hoặc `#!/bin/cellbox` chạy trong shell con. Shell con có bảng biến và hàm riêng, cwd chung.
   - `$0 $@ $# shift`, `"$@"`, `return`, `local`.
   - Khối nhiều dòng (`if/while/for/case/{}`) trong file.
   - `set -e`, `set -x`, `exit` trả status của script.
6. `export NAME=VALUE`, `NAME=VAL cmd`, `unset`: biến được truyền vào `environment` của lệnh con (tối đa 64 biến, 4 KiB).
   - `PATH` và `OS` vẫn là key hệ thống bất biến của Config, nên `export PATH` vẫn bị từ chối (**D4**).
   - Không đổi ABI: `PipeSpec.environment` đã có sẵn.
7. Builtin đọc được output của lệnh ngoài ở bất kỳ vị trí nào trong pipeline (`a | tr | b | sort`), không còn giới hạn "một chuỗi lệnh ngoài". Cách làm: mỗi đoạn builtin chạy như một stage stream.

### P3. Bộ lệnh đợt 5 (cellbox, cỡ M)
1. Lệnh mới: `sha256sum md5sum cmp realpath mktemp yes nl rev tac paste split fold column comm join od strings file patch expr tree type command hostname whoami id nproc`.
   - `patch` áp được output của `diff -u`.
   - `file` đoán loại file theo magic number: ELF, gzip, tar, text.
2. `time CMD`, `timeout N CMD`, `watch [-n S] CMD`.
3. Mở rộng lệnh có sẵn:
   - `grep -A/-B/-C/-l/-L/-o/-w/--include`.
   - `find -type f|d|l`, `-maxdepth`, `-mindepth`, `-newer`, `-size`, `-exec … {} \;` (chạy qua dispatch như `xargs`), `-print0`.
   - `sed -e` nhiều lần, `;`, `-i`, range `N,M`, `a/i/c`, `y`.
   - `sort -k/-t/-h/-V`.
   - `head -c`, `tail -f FILE` (theo dõi file).
   - `cp -p/-a`, `mv -i/-n`, `rm -i`, `ls -t/-S/-r/-h/-1`.
4. `netstat`/`ss` đọc bảng socket của service net, chỉ khi net đã có request liệt kê socket. Nếu chưa có, hoãn và ghi lại.

### P4. Giờ sửa file (VFS + sshd, **đổi ABI, D1**, cỡ M)
1. Thêm request VFS `StatEx` trả `{size, kind, mtime_ns}`. `Stat` cũ giữ nguyên để không vỡ client cũ. Ghi vào `abi-boundary-records.md`.
2. CellosFS đặt `mtime` khi ghi, truncate, rename hoặc tạo file. RamFS `/tmp` cũng vậy. FAT dùng giờ có sẵn của FAT.
3. `touch` cập nhật mtime của file đã có (thêm request `SetTimes`, cần quyền mutate).
4. Cập nhật `ls -l`, `stat`, `find -newer`, `ls -t`.
   - SFTP `ATTRS` trả mtime, `SETSTAT` lưu mtime, nên `scp -p` và `sftp ls -l` đúng.

### P5. Nhiều phiên ssh cùng lúc (sshd + input, chỉ khi bật feature dev `dev-sshd-shell`, **D3**, cỡ L)
1. sshd phục vụ tối đa 4 kết nối cùng lúc. Mỗi kết nối có frontend Ssh và `cellbox sh` riêng.
   - Bảng client thay cho `Option<Client>`.
   - Trần bộ nhớ của mỗi kết nối được ghi rõ.
2. Input service cho phép nhiều frontend Ssh song song (cần kiểm `session.rs` và trust prompt). Có test âm: phiên này không đọc được phím của phiên kia.
3. `exec` dài hơn 480 B: dòng lệnh đi qua stdin của `cellbox sh -s` khi quá trần argv. Không nới trần 512 B của launch context.
4. Ghi vào `security-model.md` (KL5).

### P6. `git` trên Cellos (cellbox hoặc cell riêng, **D2**, cỡ L)
1. Viết một `git` tối thiểu, đọc ghi đúng format object và index của git thật.
   - Dùng sha1 và zlib. `deflate.rs` đã có, cần thêm phần zlib wrapper.
   - Lệnh: `init add rm mv status diff log show commit checkout branch switch reset --hard tag stash(cơ bản) restore`, đủ `.gitignore`.
2. Không có mạng (clone/push/fetch). Đồng bộ với host bằng một bundle qua SFTP:
   - Từ host: `git clone`/`git pull` trên chính thư mục đã kéo về bằng `sftp`/`scp -r`.
   - Ghi cách làm ở `docs/guides/cli-dev-workflow.md`.
3. Test chéo: repo do git của host tạo thì git Cellos đọc được (log/status/diff), và ngược lại (`git fsck` trên host pass). Test chạy trên host bằng một fixture repo.

### P7. Script runtime (cỡ S)
1. Shebang `#!/bin/python` và `#!/bin/lua` (dùng đường của P2.5). Smoke: script trong `/data/bin` có tham số, đọc ghi file trong cwd.
2. Ghi rõ tập con Monty hỗ trợ những gì vào `docs/cellbox-cli.md`, kèm ví dụ chạy test bằng `python -c`/script.

### P8. Dọn nợ nhỏ (cỡ S)
1. `ostd::fs::File` ghi chunk ≤3 KiB như `vfs_write_chunked` (B7 còn mở).
2. `fg %N`: đưa output của job về foreground và chờ job xong. Ctrl-C sẽ huỷ job. Không trao input cho job vì grant không cấp lại được. `bg` vẫn trả 2.
3. Gỡ ghi chú lỗi thời trong `docs/guides/cli-dev-workflow.md` ("built-in cannot consume…").

### P9. Nghiệm thu "một ngày dev" (cỡ M)
1. `scripts/qemu-cli-dev-day.sh`: dựng image dev, rồi qua `ssh -tt` chạy hai phiên song song. Kịch bản:
   - `git init`, viết code bằng heredoc/sed, `grep -rn`, `find -newer`, `patch`, `git commit`, `git log`.
   - Chạy script `.sh` có tham số và `set -e`, chạy `python` qua shebang.
   - Chạy job nền ghi log rồi `tail -f`, Tab completion, Ctrl-R.
   - `sftp get` repo về host, rồi `git fsck` trên host.
2. Nếu thời gian chạy dưới 10 phút thì thêm vào CI job `cli-only`. Nếu lâu hơn, chạy tay trước mỗi push của pha.

## Ngoài phạm vi (ghi rõ để không kỳ vọng sai)
- Compiler/cargo chạy trên Cellos: vẫn build chéo trên host (B8). Nếu cần một hộp Linux đầy đủ thì dùng Tier 3 `linux-guest` (chỉ x86, `docs/guides/tier3b-linux-vm.md`).
- Gói có quyền (mạng, ghi file ngoài sandbox), ghi vào `/bin`: vẫn bị khoá bởi CELL-CONTRACT-0024.
- `fork`/`exec` POSIX, job control đầy đủ (Ctrl-Z, `bg`), terminal của lệnh con được trao lại.
- `git` qua mạng (clone/push), `ssh -L` port forwarding, chmod với mode bit thật.

## Quyết định cần duyệt (duyệt plan = duyệt cả 6 mục)
- **D1** đổi ABI VFS: thêm `StatEx` và `SetTimes`; SFTP trả và lưu mtime.
- **D2** `git` tự viết, local-only, đúng format git, đồng bộ với host qua SFTP.
- **D3** sshd nhiều kết nối (≤4) và `exec` dài hơn 480 B. Chỉ khi bật feature dev, không vào image canonical/release.
- **D4** `export` biến thường được truyền vào env của lệnh con. `PATH`/`OS` vẫn bất biến.
- **D5** lịch sử lệnh lưu ở `/data/.cellbox_history`. Dòng bắt đầu bằng dấu cách không được lưu. `HISTFILE=` để tắt.
- **D6** source `/data/.cellboxrc` khi mở shell tương tác.
