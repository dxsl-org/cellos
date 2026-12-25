---
phase: 5
title: "System UI font"
status: completed
priority: P2
effort: "1d"
dependencies: [3]
tier: medium
checkpoint: true
---

# Phase 5: System UI font

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

App chạy qua lipos-winit dùng font UI của OS (Segoe UI trên Windows, SF trên macOS, font sans của
desktop trên Linux), nạp lúc chạy từ máy người dùng nên không phải đóng gói font có bản quyền.
Inter vẫn làm font dự phòng cho glyph thiếu.

## Requirements

- Functional:
  - `Window::system_font(bool)` (mặc định `true`): khi bật, `run`/`run_app` đăng ký font hệ thống làm
    `FontId::UI` (regular + bold nếu tìm được), Inter đăng ký sau làm fallback.
  - Tìm font: crate `fontdb` (`Database::load_system_fonts` + query family) với danh sách ưu tiên:
    - Windows: `Segoe UI Variable Text` → `Segoe UI`;
    - macOS: `SF Pro`/`.SF NS` → `Helvetica Neue`;
    - Linux: family của `org.gnome.desktop.interface font-name` (đọc qua portal ở phase 4) →
      fontdb generic `SansSerif`.
  - Chỉ nhận face mà `lipos-text` đọc được (thử `Fonts::register`; trả `None` → thử ứng viên tiếp).
  - Không tìm được gì → giữ Inter, không lỗi.
  - Cỡ chữ mặc định `TEXT_PX` (16) giữ nguyên; text scale từ phase 3 áp lên trên.
- Non-functional: chi phí khởi động (quét font) đo được và < 50ms trên Linux; quét một lần mỗi process.

## Architecture

`src/system_font.rs` (private): `fn find_ui_faces() -> Option<UiFaces { regular: Vec<u8>, bold: Option<Vec<u8>> }>`;
`window.rs` dùng kết quả khi dựng `Fonts` cho `App::with_fonts`. App tự gọi `App::with_font(..)`
vẫn thắng (font app chọn > font hệ thống).

## Assumptions

- **Claim:** `lipos-text` đọc được TrueType variable font (Segoe UI Variable, SF Pro là variable) ở
  instance mặc định. **Confidence:** low. **How to verify:** test đăng ký `SegUIVar.ttf`/`SFNS.ttf`
  (copy cục bộ, không commit) qua `Fonts::register`, shape "Tiếng Việt".
- **Claim:** `lipos-text` không đọc `.ttc` (Helvetica Neue là `.ttc`). **Confidence:** medium.
  **How to verify:** đọc `gui/libs/lipos-text/src/font_atlas.rs` quanh `new(font_bytes)`.
- **Claim:** `fontdb` hỗ trợ MSRV 1.88 và license qua `deny.toml`. **Confidence:** high.
- **Claim:** font weight Bold của Segoe UI Variable cần trục `wght`, instance mặc định là Regular →
  bold dùng `segoeuib.ttf` tĩnh. **Confidence:** medium.

## Related Files

- Create: `gui/libs/lipos-winit/src/system_font.rs`.
- Modify: `gui/libs/lipos-winit/Cargo.toml` (fontdb), `src/window.rs`, `src/lib.rs`, README.
- Có thể modify: `gui/libs/lipos-text/src/font_atlas.rs` nếu cần đọc face thứ n trong `.ttc`
  (chỉ khi bước 1 cho thấy cần; ghi Deviation).

## Implementation Steps

1. Xác minh 2 assumption font (variable, ttc) bằng test tạm trên file font cục bộ.
2. `find_ui_faces` + danh sách ưu tiên theo `cfg(target_os)`.
3. Nối vào `Window`; `system_font(false)` giữ đúng hành vi hiện tại.
4. Test: hàm chọn ứng viên nhận danh sách face giả (tên family + bytes hỏng/được) → chọn đúng face đầu
   tiên đọc được; tất cả hỏng → `None`. (Không test việc quét ổ đĩa.)
5. Checkpoint: `cargo test` lipos-winit, `cargo check` 3 target, standalone gate; smoke Linux:
   example `counter` hiển thị font hệ thống (so ảnh chụp với `system_font(false)`); đo thời gian khởi động.

## Success Criteria

- [x] Test chọn ứng viên xanh.
- [x] Smoke Linux: chữ hiển thị bằng font desktop, dấu tiếng Việt đúng; khởi động +<50ms. (đo 45 ms; dấu tiếng Việt kiểm bằng Segoe UI, smoke DejaVu không có chữ có dấu)
- [x] Gate standalone + `cargo check` 3 OS xanh.

## Security Considerations

Đọc file font từ thư mục hệ thống: parser font của `lipos-text` nhận dữ liệu không do app kiểm soát
→ font hỏng phải trả lỗi, không panic (test bước 4 với bytes rác).

## Risk Notes

- Nếu `lipos-text` không đọc được variable font, Windows rơi về `segoeui.ttf` (OK), macOS có thể không
  có face tĩnh dùng được → Inter. Ghi rõ trong README thay vì hứa "font hệ thống" trên macOS.
- Metrics font khác Inter (ascent/line height) làm đổi layout app → nằm trong ý định của phase, nhưng
  example có kích thước cố định cần kiểm tra mắt.
- Rollback: đổi mặc định `system_font` thành `false`.

## Deviation Log

- Surprise (assumption resolved): `lipos-text` (ab_glyph) draws variable fonts at their default
  instance: Segoe UI Variable rendered Vietnamese correctly (probe against `/mnt/c/Windows/Fonts`).
  `.ttc` index 0 parses too, but Linux faces are taken only when `index == 0`.
- Decision: no fontdb on Windows/macOS (fixed paths: `SegUIVar.ttf`/`segoeui.ttf` + `seguisb.ttf`;
  macOS `SFNS.ttf` with Inter SemiBold for bold). Linux: GNOME `font-name` from the portal
  (500 ms method timeout) + fontdb; without a portal, Inter.
- Decision: bytes are owned by a `LazyLock` static (loaded once per process), not leaked per app.
- Decision: public `lipos_winit::system_fonts()` for `run_app`/`Embedded` users; `Window::system_font`
  affects `run` only. Portal reads shared with text size in `src/portal.rs`.
- Evidence: 3 tests (`system_font_tests.rs`); live smoke with fake portal `font-name 'DejaVu Sans 11'`
  showed DejaVu Sans; `system_fonts()` 45 ms (release, portal + fontdb scan), 1.5 ms without a bus.
  `scripts/check.sh` OK, `cargo deny` OK. Windows/macOS paths compile (clippy) but not run.
