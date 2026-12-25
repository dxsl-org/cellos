---
phase: 4
title: "Tier-3 Linux Guest Varlink Daemon (cellos-guest-bridge) and Binary C2CB Wire"
status: completed
priority: P1
effort: "8h"
dependencies: [1, 2]
tier: thinking
---

# Phase 04: Tier-3 Linux Guest Varlink Daemon (`cellos-guest-bridge`) and Binary `C2CB` Wire

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Biến **Varlink (`UTF-8 JSON + 0x00`)** trên `/run/cellos/c2c.sock` thành giao thức chuẩn bên trong **Tier-3 Linux MicroVM**, được phục vụ bởi daemon tĩnh siêu nhẹ `cellos-guest-bridge` (không cần `dbus-daemon`) tự động dò cổng VirtIO-MMIO `0xd0000e00` (`/dev/hvc0` hoặc `/dev/hvc1`), đặt chế độ raw termios và ghép kênh nhị phân `C2CB` v1 xuống Host VMM.

## Requirements

- **Functional:**
  - **Giao thức nhị phân biên VM `C2CB` v1 (`libs/wire/src/c2c_guest_bridge.rs` & bản ghi Class `G` trong `docs/abi-boundary-records.md`):**
    - Header cố định 36 byte little-endian: `magic = *b"C2CB"`, `version = 1`, `kind: u8` (`Hello=1`, `Introspect=2`, `Call=3`, `Oneway=4`, `StreamOpen=5`, `StreamPull=6`, `StreamCancel=7`, `BulkOpen=8`, `BulkChunk=9`, `ReplyOk=10`, `ReplyAppErr=11`, `ReplyRefused=12`, `ReplyUncertain=13`, `BulkCredit=14`, `BulkAbort=15`), `flags: u16` (`CONTINUES = 1 << 0`, `UPGRADED = 1 << 1`, `FIN_TX = 1 << 2`; từ chối mọi bit lạ), `request_id: u64`, `service_id: u16`, `export_id: u16`, `credit: u16`, `payload_len: u16` (`<= 3_712`), `deadline_ms: u32`, `crc32: u32`.
    - Bổ sung đầy đủ vòng đời ghép kênh cho `"upgrade": true` trên kết nối `/dev/hvc*` mở cố định:
      - `BulkCredit (14)`: cấp lại tín dụng đọc độc lập cho luồng một chiều (tránh deadlock khi chiều ngược lại không có dữ liệu).
      - `FIN_TX (1 << 2)`: báo đóng nửa chiều ghi (`shutdown(SHUT_WR)`), chỉ giải phóng `request_id` khi cả hai chiều `guest_fin_tx && host_fin_tx` hoàn tất.
      - `BulkAbort (15)`: phân biệt rạch ròi tiến trình khách crash (`SIGKILL`) hoặc chạm trần quota với EOF sạch!
  - **Daemon Linux Guest `tools/cellos-guest-bridge` (thêm vào `[workspace] exclude` của `Cargo.toml`):**
    - **Tự động định vị cổng & Raw Termios:** Trên profile `Console`/`Fixture` (không có slot 2), Slot 7 (`0xd0000e00`) tạo **`/dev/hvc0`**, còn trên `Chrome` (có slot 2) tạo **`/dev/hvc1`**. Daemon tự động quét `/sys/class/tty/hvc*/device` khớp địa chỉ MMIO `d0000e00` (hỗ trợ `--device <path>` và `--transport unix-pair:<path>` cho host test), giữ mở fd suốt vòng đời daemon và gọi trực tiếp Linux `ioctl(TCGETS2/TCSETS2)` trên x86_64 để tắt sạch `N_TTY` (`raw -echo -icanon -icrnl -onlcr -ixon -isig -opost`) trước khi truyền khung nhị phân `C2CB`!
    - Mở `/run/cellos/c2c.sock` (`AF_UNIX`, mặc định `0600`, hỗ trợ `--socket-mode`), tuân thủ 100% chuẩn Varlink:
      1. Framing `UTF-8 JSON + 0x00`, giữ thứ tự FIFO trên từng kết nối client riêng lẻ nhưng **ghép kênh song song tối đa 32 client** qua `request_id: u64`.
      2. Phục vụ `org.varlink.service.GetInfo` và `org.varlink.service.GetInterfaceDescription` từ danh mục schema đã được Host VMM cho phép.
      3. Dịch `JSON <-> postcard` theo `InterfaceDescriptor`; điều tiết cửa sổ `credit = 4` cho `"more": true` (chỉ phát `StreamPull` khi socket khách đã rút vơi buffer); hỗ trợ `"oneway": true` và `"upgrade": true` (`BulkChunk`/`BulkCredit`/`FIN_TX`/`BulkAbort`).
      4. Ánh xạ lỗi sang chuẩn Varlink: `org.varlink.service.{InterfaceNotFound, MethodNotFound, InvalidParameter}`, `<iface>.<AppError>`, `org.cellos.c2c.Refused`, `org.cellos.c2c.Uncertain`.
- **Non-functional:** Binary tĩnh `x86_64-unknown-linux-musl` < 1 MiB, không cần crate C ngoài hay `dbus-daemon`, giới hạn cứng `MAX_CLIENT_CONNS = 32`, `MAX_VARLINK_MSG_BYTES = 16 KiB` và độ sâu JSON ≤ 16 tầng.

## Architecture

```mermaid
flowchart LR
    VC["Linux Guest Apps / varlinkctl"] -->|"JSON + NUL (FIFO/conn)"| SOCK["/run/cellos/c2c.sock"]
    SOCK --> DAEMON["cellos-guest-bridge<br/>Sysfs d0000e00 Probe + Raw TCSETS2"]
    DAEMON -->|"Multiplexed C2CB v1 + BulkCredit/FIN_TX/BulkAbort"| HVC["/dev/hvc0 or /dev/hvc1 (Slot 7)"]
```

## Assumptions

- **Claim:** Các hằng số Linux x86_64 `TCGETS2` (`0x802c542a`) và `TCSETS2` (`0x402c542b`) với cấu trúc `termios2` 44 byte là ABI nhân Linux cố định, gọi được trực tiếp bằng inline `syscall` / libc của `std` trên target `x86_64-unknown-linux-{gnu,musl}` mà không cần kéo crate ngoài.
  **Confidence:** high
  **How to verify:** Kiểm thử trực tiếp trên PTY (`openpty` / `/dev/ptmx`) trong `cargo test --manifest-path tools/cellos-guest-bridge/Cargo.toml` xác nhận byte `0x03`, `0x0a`, `0x0d`, `0x11`, `0x13` đi qua nguyên vẹn không echo.

## Related Files

- Create: `libs/wire/src/c2c_guest_bridge.rs`
- Modify: `libs/wire/src/lib.rs`
- Modify: `docs/abi-boundary-records.md`
- Modify: `Cargo.toml`
- Create: `tools/cellos-guest-bridge/Cargo.toml`
- Create: `tools/cellos-guest-bridge/src/main.rs`
- Create: `tools/cellos-guest-bridge/src/sysfs_port.rs`
- Create: `tools/cellos-guest-bridge/src/varlink.rs`
- Create: `tools/cellos-guest-bridge/src/transcode.rs`
- Create: `tools/cellos-guest-bridge/src/mux.rs`

## Implementation Steps

1. Ghi bản ghi biên Class `G` cho `C2CB` v1 vào `docs/abi-boundary-records.md` và cài đặt `C2cbHeader`, `C2cbFrame` (đủ `BulkCredit`, `BulkAbort`, `FIN_TX`), CRC32 cùng `C2cbStreamDecoder` trong `libs/wire/src/c2c_guest_bridge.rs`.
2. Thêm `"tools/cellos-guest-bridge"` vào `[workspace] exclude` của `Cargo.toml` gốc; cài đặt `sysfs_port.rs` (dò `d0000e00` → `/dev/hvcN` + cấu hình raw `termios2`).
3. Cài đặt parser/emitter Varlink `JSON + \0` giới hạn 16 KiB/16 tầng (`varlink.rs`) và bộ dịch `JSON <-> postcard` theo `InterfaceDescriptor` (`transcode.rs`).
4. Cài đặt bộ ghép kênh `mux.rs`: quản lý 32 kết nối, điều tiết `credit` cho `"more": true`, phát `StreamCancel` / `BulkAbort` khi client đóng đột ngột, và xử lý đóng nửa chiều `SHUT_WR` ↔ `FIN_TX` cho `"upgrade": true`.
5. Viết integration tests trên host (kèm test PTY thực kiểm chứng tắt `N_TTY` echo/newline translation, test dò sysfs giả lập `/dev/hvc0` vs `/dev/hvc1`, 8 client chạy song song không HOL blocking, unidirectional `BulkRead` 64 KiB cấp lại `BulkCredit`, half-close `FIN_TX`, và client crash phát `BulkAbort`).

## Success Criteria

- [x] `cargo test --locked -p wire` và `cargo test --manifest-path tools/cellos-guest-bridge/Cargo.toml` PASS 100% (bao gồm PTY test truyền trọn dải byte `0x00..=0xFF` không bị `N_TTY` biến đổi hay echo).
- [x] `cargo check --locked --workspace --target x86_64-unknown-none` PASS sạch.
- [x] Truyền tải `"upgrade": true` một chiều 64 KiB và đóng nửa chiều `SHUT_WR` hoàn tất chính xác; client `SIGKILL` giữa chừng sinh `BulkAbort` thay vì EOF giả.

## Security Considerations

Lưu ý mô hình đe dọa thực tế: quyền `0600` trên `/run/cellos/c2c.sock` chỉ ngăn người dùng thường trong Linux guest; Host VMM ở Pha 5 **không tin tưởng `cellos-guest-bridge`** và xem toàn bộ byte trên `/dev/hvc*` là đầu vào thù địch có thể do root trong guest ghi thẳng.

## Risk Notes

- Khi thiết bị VirtIO bị reset, `C2cbStreamDecoder` xóa sạch trạng thái dở dang và `mux.rs` trả `org.cellos.c2c.Uncertain` cho mọi yêu cầu đang bay, không treo client.

## Deviation Log

- **Surprise / Deviation (Real Linux `hvc_console` sysfs topology):** On Linux 6.x inside the Tier-3 PVH MicroVM, `drivers/tty/hvc/hvc_console.c` registers `hvc0`/`hvc1` via `tty_port_register_device(..., NULL)`, so `/sys/class/tty/hvcN/device` is not created.
- **Decision:** Extended `sysfs_port::discover_slot7_hvc_in` to keep checking `/sys/class/tty/hvc*/device` first and fall back to enumerating `/sys/bus/virtio/devices/virtio*` (`device == "0x0003"`, sorted by `virtio<M>` probe index) matched against `d0000e00` / `virtio-mmio.7` / `/proc/iomem`.
- **Impact:** Reversible 40-line fallback in `tools/cellos-guest-bridge/src/sysfs_port.rs`; resolves `/dev/hvc0` on `Console`/`Fixture` and `/dev/hvc1` on `Chrome` deterministically on real Linux kernels.
- **Verification:** Unit-tested (`sysfs_discovery_selects_hvc0_on_console_and_hvc1_on_chrome`) and verified live inside Alpine Linux on QEMU x86-64.
