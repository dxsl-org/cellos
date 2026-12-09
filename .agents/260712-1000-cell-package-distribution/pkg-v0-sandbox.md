---
title: "pkg v0 — sandbox installer (/data/bin), scoped redesign under CELL-CONTRACT-0024"
status: implemented
created: 2026-12-09
parent: plan.md
---

# pkg v0: cài chương trình vào sandbox `/data/bin/`, không mở khoá `/bin`

## Vì sao không làm P01 (mở ghi `/bin`)
Theo `threat-model-bin-write-gate.md`, nếu mở quyền ghi cell-store thì A1 (gate theo tên giả mạo được), A2 (đổi vai
`net`/`supervisor`), A3 (rollback bản đã thu hồi) và A4 (header ELF không được ký) đều thành tấn công lúc
runtime. Lock CELL-CONTRACT-0024 cấm khôi phục quyền ghi theo tên. Vì vậy v0 **không ghi vào `/bin`**.

## Cơ chế đã có trong code (không cần đổi kernel/ABI/VFS)
- `kernel/src/catalog.rs::SANDBOX_PREFIXES = ["/apps/", "/data/bin/", "/home/"]`: cell chạy từ các đường dẫn
  này có boot/target ceiling **rỗng**, không có S2-T/S2-W. Cụ thể là không có X/M và không có W (VFS từ chối
  mọi thao tác ghi đã phân loại; `syscall/fs.rs::vfs_mutate_caller_flag`).
- `cellbox_profile` → `reviewed_target` → `catalog::user_target`: path sandbox được `Some(EMPTY)`, nên
  shell spawn được bằng Path route và Elf route. Đã có test: `launch_profile/tests.rs` 396, 1736.
- Chữ ký: posture release bắt buộc ký (`governed_spawn.rs`, `signing::unsigned_admitted`); posture dev
  cho chạy bản chưa ký ở Tier 2. Gate spawn không đổi.
- `/data` là FAT ghi được, và cellbox đã có `cp`.

## Phạm vi v0
1. Built-in `pkg` trong cellbox:
   - `pkg install SRC [NAME]`: kiểm tra cấu trúc trước khi ghi (ELF64 magic, đúng machine của kernel, có
     `__ViCell_manifest`; nếu có `__ViCell_sig` thì báo "signed"). Bước này chỉ để báo lỗi sớm, kernel vẫn là
     nơi quyết định. Sau đó chép sang `/data/bin/NAME.new` theo từng chunk, xoá bản cũ rồi ghi lại. Chưa có
     rename nên phải chép hai lần, và có giữ bản `.prev`.
   - `pkg remove NAME`, `pkg list`.
   - `pkg info NAME`: in quyền manifest yêu cầu, kèm ghi chú "sandbox: ceiling rỗng, các quyền này bị bỏ".
   - `NAME` chỉ gồm `[a-z0-9._-]`, tối đa 32 ký tự, không có `/`.
2. Phân giải lệnh: tên không có `/` thì tìm `/bin/NAME` trước, không thấy mới tìm `/data/bin/NAME`. Vì vậy
   gói cài thêm không bao giờ che được lệnh hệ thống, cũng không đổi được vai (A2 không áp dụng). Cùng một
   hàm `external_path` dùng cho cả foreground và pipeline.
3. Test host:
   - Validator ELF: nhận/từ chối theo magic, machine, manifest, tên.
   - Thứ tự phân giải.
   - Test âm: `pkg install x /bin/foo` và tên có `/` hoặc `..` đều bị từ chối.
   - Kernel: bỏ qua, vì không có thay đổi; các test sandbox hiện có vẫn phải PASS.

## Ngoài phạm vi (vẫn bị lock 0024 chặn)
Ghi `/bin` (cell-store), gói có quyền (net, spawn, ghi VFS), upgrade/hot-swap service, tải qua HTTP (sẽ làm
trong B3 hoặc sau), danh sách thu hồi.

## Giới hạn người dùng sẽ gặp
Chương trình trong `/data/bin` **không ghi file được** (không có W) và không có mạng. Nó hợp với tool kiểu
đọc → tính → in ra stdout/stderr, hoặc dùng trong pipe với shell. Muốn tool tự ghi file thì phải có
capability theo đường dẫn (ADR-0024), việc này để sau.

## Rủi ro
- B7: VFS `OP_WRITE` giới hạn u16, nên ELF lớn phải ghi chunk/append. Cần đo khi cài một ELF khoảng 1 MiB.
- Ghi dở dang khi mất điện: kernel kiểm chữ ký lúc spawn sẽ chặn ELF đã ký nhưng bị hỏng. Bản chưa ký ở
  posture dev có thể chạy ELF hỏng, nhưng chỉ trong sandbox rỗng quyền.
