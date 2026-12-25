# Review toàn bộ C2C (Varlink-inspired evolution) — 2026-12-21

Phạm vi: toàn bộ thay đổi chưa commit của plan `261221-0825-varlink-inspired-c2c-evolution` (khoảng 16k LOC, 5 pha). Review được chia thành 6 lát cắt chạy song song, rồi tự kiểm lại các phát hiện chính bằng cách đọc mã và chạy test.

**Kết luận: KHÔNG DUYỆT.** Hồ sơ cũ `reports/harness/review-decision.json` (APPROVE, 0 phát hiện) không còn đúng với cây mã hiện tại.

## Kiểm chứng đã chạy

| Lệnh | Kết quả |
|---|---|
| `cargo test -p wire` | 115 pass |
| `cargo test -p ostd` | 147 pass |
| `cargo test -p app-cellbox` | 435 pass |
| `cargo test --manifest-path tools/cellos-guest-bridge/Cargo.toml` | 7 pass |
| `cargo test -p service-hypervisor` (giống CI, không feature) | **SIGSEGV** ở 3 test `virtio_mmio::tests::*` (xem C-2) |
| `cargo build/test -p service-hypervisor --features guest-c2c-bridge-dev` | **Không biên dịch được** (E0063) |
| `cargo test --test c2c-varlink-x86` | pass, nhưng chạy trên ISO cũ (`--skip-build`) |

Kernel diff khoảng 936 dòng (`anon_extent`, policy v9) thuộc workstream CP1 D-M4, **không** thuộc C2C, nên không vi phạm Law 1 của plan này.

## Critical

| ID | File | Vấn đề | Khắc phục |
|---|---|---|---|
| C-1 | [c2c_bridge_gate.rs:1477-1482](../../../cells/services/hypervisor/src/c2c_bridge_gate.rs), :1522, :1749 | Struct `InflightSlot` có thêm trường `submitted_at_ticks`, nhưng 2 chỗ khởi tạo không gán trường này. Bật feature `guest-c2c-bridge-dev` thì **không build được**. File sửa lúc 16:17, còn ISO E2E build lúc 11:11, nên bằng chứng PASS là của mã cũ. | Làm nốt phần timeout (H-6) hoặc gỡ trường này; rebuild ISO và chạy lại smoke. Rollback: bỏ trường, không có tác động không đảo ngược. |
| C-2 | [virtio_mmio.rs:220](../../../cells/services/hypervisor/src/virtio_mmio.rs) → [io.rs:88](../../../libs/ostd/src/io.rs) | 3 test có reset bị SIGSEGV trong job host-test mà CI có chạy. **Ở HEAD (worktree sạch) cả 11/11 test pass**, nên đây là hồi quy do cây hiện tại. Nguyên nhân gốc tiềm ẩn: `println("[hv-virtio-host] reset")` gọi `sys_log`, tức là phát lệnh `syscall` thô với số hiệu CellOS ngay trên host Linux. Hậu quả phụ thuộc layout bộ nhớ, và việc link thêm mã mới (C2C/serde `alloc`) đã làm lỗi lộ ra. Đây không phải lỗi logic của C2C, nhưng sẽ làm CI đỏ. | Dưới `cfg(test)`, chuyển `println` trong `virtio_mmio` sang dạng no-op (hoặc có ostd host shim), rồi chạy lại `cargo test -p service-hypervisor`. Rollback: chỉ sửa mã test/log, không có tác động không đảo ngược. |

## High

| ID | File | Vấn đề |
|---|---|---|
| H-1 | [c2c_contract.rs:250, 355-370](../../../libs/ostd/src/c2c_contract.rs) | Với lời gọi `FLAG_GUEST_PROXIED`, chỉ `origin` được gán `GuestBridge`; `VerifiedCall.caller` vẫn giữ nguyên danh tính và flag của hypervisor. `diag_responder` gán chủ sở hữu stream/bulk theo `Owner::of(&call.caller)`, nên mọi guest dùng chung một owner (là hypervisor). Đây là nguy cơ confused deputy: guest này có thể pull/cancel stream của guest khác nếu đoán được id. Trái với boundary record §589 ("strip caller.flags"). |
| H-2 | [c2c_upgrade.rs:220-262](../../../libs/ostd/src/c2c_upgrade.rs) | Provider nhận bất kỳ `peer_end_raw` nào caller đưa ra mà không có bằng chứng handle đó được share từ chính caller. Ở các nhánh từ chối, RAII guard còn `sys_pipe_close` một handle không liên quan. Phía cellbox cũng không đối chiếu CRC/độ dài với `UpgradeAccepted`. |
| H-3 | [mux.rs:495, 628, 652, 958](../../../tools/cellos-guest-bridge/src/mux.rs) | Client bị đánh dấu `dead` trong khi TX còn dữ liệu: không flush (`!dead`) mà cũng không reap (`dead && tx_is_empty`). Khoảng 32 message quá cỡ là đầy `MAX_CLIENT_CONNS`, khiến bridge guest chết hẳn. |
| H-4 | wire `c2c_guest_bridge.rs:295`, mux.rs:284/338 | Decoder C2CB gặp lỗi thì xoá buffer mà không tìm lại magic để đồng bộ, và reset có thể cắt cụt frame đang ghi dở. Một byte hỏng đủ làm hai đầu mất đồng bộ kéo dài. |
| H-5 | [cmd_c2c.rs:344](../../../cells/tools/cellbox/src/cmd_c2c.rs), typed.rs:354, executor.rs:6821 | `ssh:// --auth password` (hoặc user/identity mà vissh từ chối) không được phân loại là ssh stage. Khi đó lệnh rơi xuống `ssh` tìm theo PATH (`/data/bin/ssh`), bỏ qua bước xoá env `CELLBOX_*`, và payload RPC đi vào một binary tuỳ ý. |
| H-6 | c2c_bridge_gate.rs:400, 549; 12 chỗ `deadline_ms: 0` | Deadline của guest không bao giờ được thực thi; `submitted_at_ticks` không được đọc ở đâu. Một provider treo chiếm hết 16 slot inflight, và bridge kẹt cho tới khi reset. |
| H-7 | [ssh_rpc.rs:400-406](../../../cells/tools/cellbox/src/cmd_c2c/ssh_rpc.rs) | Server `--stdio-rpc` không kiểm cặp `(mode, more, oneway)`, nên client từ xa có thể làm rò slot stream hoặc chặn provider. |
| H-8 | ci.yml:2498, main.rs:157 | CI test `service-hypervisor` không bật `guest-c2c-bridge-dev`, nên test của cổng AC-24 bị loại khỏi build trong **mọi** lần chạy CI (đó cũng là lý do C-1 lọt qua). Lane smoke/guest-bridge chỉ chạy trên self-hosted/heavy, dù khai `tier = "pr"`. |

## Medium (tóm tắt)

- **Schema:** digest không bao gồm các named type khai báo ngoài macro ([c2c_schema.rs:458](../../../libs/wire/src/c2c_schema.rs)). `verify_schema.rs` là interface "ma", không có server 0xC2 nào phục vụ. Thiếu golden digest và vector SHA-256 cho input > 64B.
- **Stream/upgrade:** `peer_end` bị rò khi từ chối trước `admit_local_pipe` (diag_responder.rs:368-393). Pump "non-blocking" thực ra chặn khoảng 1 tick cho mỗi slot. Khi tail `AppErr` tràn frame thì mất cả item hợp lệ (c2c_stream.rs:134). `C2cStreamReader` không có ai gọi.
- **CLI:** chế độ `--stdio-rpc` gom toàn bộ stream vào bộ nhớ, không giới hạn (cmd_c2c.rs:946). Lỗi khi flush oneway bị bỏ qua mà vẫn trả 0 (cmd_c2c.rs:1099). Không đối chiếu `remote_status` với trailer. Test ssh không chạm vào đường chạy thật.
- **Guest bridge:** pipeline `upgrade` phát hiện bằng tìm chuỗi thô. `tx_buf`/`transport_tx` không có backpressure (có thể OOM). Không kiểm `guest_exportable` theo từng method (transcode.rs:170, main.rs:139). Test lấp chỗ `assert_eq!(mux_empty.active_clients(), 0)`.
- **VMM gate:** guest dùng lại `request_id` làm lẫn trạng thái stream/bulk (không có generation). Stream của interface không builtin bị rò. TX batch > 32 KiB bị bỏ âm thầm (c2c_bridge_port.rs:333). Reset khi đang mở stream không gửi `StreamCancel`.
- **Qualification:** negative control không xác định được tầng nào từ chối. Kiểm tra "không đóng băng vCPU" không thể fail. Leg `ssh://` loopback không hề được chạy E2E. Khớp chuỗi `nonce` có thể trúng chính dòng lệnh được echo lại.

## Low (chọn lọc)

Mã lỗi stream bị cắt về `u8` (transcode.rs:546). Khoá JSON trùng lấy giá trị đầu. Xử lý NaN không đối xứng. `true || flag_continues` (guest transcode.rs:311). Có cửa sổ umask khi bind socket (main.rs:101-106). Binary musl < 1 MiB chưa được chứng minh (bản gnu là 1.3 MB). Build không dùng `--locked`. Diff lẫn opentick/hypha-spec.

## Phần đã ổn

Codec header `0xC2`/C2CB chặt (magic, cờ, reserved, độ dài, CRC). CRC32 đúng. Deny tầng 1 (`sid<=31`, `<0x100`) chạy trước IPC. Lock discipline ngoài `Mutex<Machine>` đúng. termios2 raw đúng. E2E là round-trip thật guest→host→cell (trên ISO cũ). Tài liệu boundary §43 / Spec 17 khớp mã.

## Thứ tự sửa đề xuất

1. C-1 + H-6 (build và deadline), H-8 (bật feature trong CI), rebuild ISO, chạy lại smoke.
2. H-1, H-2 (danh tính guest, provenance của pipe): sửa phía ostd/diag_responder. H-2 cần boundary record nếu chạm kernel.
3. H-3, H-4, H-5, H-7 (độ bền bridge và CLI), kèm test hồi quy.
4. Medium/Low theo lát cắt.

---

## Cập nhật khắc phục & tái kiểm định độc lập — 2026-12-25

**Kết luận sau khắc phục: DUYỆT (`APPROVE`).**

- Toàn bộ **2 Critical (C-1, C-2)**, **8 High (H-1..H-8)**, **Medium** (Schema, Stream/Upgrade, CLI, Guest Bridge, VMM Gate, Qualification) và **Low** (kể cả build `--locked` bản static `x86_64-unknown-linux-musl` đạt **537,280 B / 525 KiB < 1 MiB**) đã được khắc phục và kiểm chứng.
- **Tái review độc lập vòng 2 (`hc-review`, 2 reviewer song song)** phát hiện thêm 5 lỗi Important + 8 Minor mới (`ssh://` Oneway/BulkUpgrade schema mismatch, kiểm slot `inflight` trước `submit_raw_bound`, chặn VirtIO TX chain > 32 KiB trong `Mutex<Machine>`, rò slot `UpgradedBulk` khi client ghi upload ở `credit=0`, rate-limit log `gate-deny`, `StreamError <= 4`, `OnewayReaper::submit_and_flush_checked`, track `tools/cellos-guest-bridge/Cargo.lock`, musl target + log archiving trong CI) — toàn bộ đã được sửa và kiểm chứng lại.
- **Tồn lưu kiến trúc đã ghi nhận:** dưới khóa Law 1 (không sửa `libs/abi`/`libs/types`/`kernel`), nhánh từ chối `LocalPipe` trước `admit_local_pipe` cố ý không `sys_pipe_close` handle chưa chứng minh nguồn gốc (đã ghi chú trong `libs/ostd/src/c2c_upgrade.rs`, chờ boundary record `PipeShare` provenance ở pha sau).
- **Kiểm chứng mới nhất (2026-12-25):** `wire` 116 pass, `ostd` 148 pass, `service-hypervisor` 73 pass (0 SIGSEGV) + `guest-c2c-bridge-dev` 76 pass, `app-cellbox` 438 pass, `vm-runner --features c2c-diag-responder` 3 pass, `cellos-guest-bridge` 8 pass, `clippy -D warnings` (guest-bridge + `x86_64-unknown-none` + `riscv64gc-unknown-none-elf`), `cellos-sign --check` / `check-lanes.py` / `check-service-wire-literals.py` OK, rebuild mới cả 2 ISO x86_64 + `qemu-c2c-varlink-smoke.py` + `c2c-varlink-x86` **PASS** (9.76s, KVM).
