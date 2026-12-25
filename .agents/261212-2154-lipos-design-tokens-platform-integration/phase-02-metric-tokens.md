---
phase: 2
title: "Metric tokens + Kiosk touch sizing"
status: completed
priority: P1
effort: "1d"
dependencies: [1]
tier: medium
checkpoint: true
---

# Phase 2: Metric tokens + Kiosk touch sizing

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

Đưa kích thước control (ảnh hưởng layout, không chỉ paint) vào token, và chứng minh token có giá
trị thật: `KioskTheme` có control cỡ chạm (≥ 44px). Kết thúc slice A.

## Requirements

- Functional:
  - `fn metrics(&self) -> Metrics` trên `Theme`, `Metrics` (`Copy`, `#[non_exhaustive]`, `DEFAULT`,
    builder) gồm đúng các số mà Fluent/macOS/Material khác nhau:
    | Field | Thay hằng | Default |
    |---|---|---|
    | `control_pad_x`, `control_pad_y` | button `PAD` | 6, 6 |
    | `control_min_height` | (mới; 0 = không ép) | 0 |
    | `row_height` | checkbox `HEIGHT`, radio `ROW`, switch `HEIGHT`, slider `THICKNESS` | 24 |
    | `indicator_size` | checkbox `BOX_SIZE`, radio `DOT` | 16 |
    | `indicator_stroke` | checkbox `CHECK_WIDTH` | 2 |
    | `label_gap` | checkbox/radio `LABEL_GAP` | 6 |
    | `track_thickness`, `thumb_radius` | slider `TRACK_H`, `THUMB_R` | 4, 8 |
    | `scrollbar_width`, `scroll_thumb_min` | scroll_area `SCROLLBAR_W`, `THUMB_MIN_H` | 6, 24 |
    | `list_row_height` | list_view `DEFAULT_ITEM_H` | 28 |
    | `menu_row_height` | dropdown `ITEM_H` | 32 |
    | `popup_pad` | menu_popup `PAD` | 4 |
  - Widget đọc `cx.theme.metrics()` trong cả `layout` và `paint` (đều có `cx.theme`:
    `LayoutCx::with_theme` ở `app_runner.rs`).
  - `KioskTheme::metrics()` override: `control_min_height 48`, `row_height 48`, `indicator_size 28`,
    `list_row_height 56`, `menu_row_height 48`, `scrollbar_width 12`, `thumb_radius 14`.
  - Hằng không phải design token (calendar `CELL`, markdown indent, `SCROLL_SPEED`, splitter
    `KEY_STEP`) giữ nguyên.
- Non-functional: list_view virtualisation vẫn đúng khi `list_row_height` đổi lúc chạy (đổi theme
  → `layout_dirty`, đã có qua theme serial).

## Architecture

`Metrics` đặt cạnh `Shape` trong `theme/tokens.rs`. Widget nào API cho phép đặt kích thước riêng
(`ListView::item_height`, …) thì giá trị app đặt thắng token; token chỉ thay default.

## Assumptions

- **Claim:** `LayoutCx` luôn mang theme ở mọi đường layout (kể cả popup/overlay).
  **Confidence:** medium. **How to verify:** `rg -n "LayoutCx::(new|with_theme)" gui/libs/lipos/src`.
- **Claim:** `ListView` có setter chiều cao item do app đặt. **Confidence:** medium.
  **How to verify:** đọc `widgets/list_view.rs` quanh `DEFAULT_ITEM_H`.

## Related Files

- Modify: `gui/libs/lipos/src/theme/tokens.rs`, `theme.rs` (KioskTheme), `widgets/{button,checkbox,
  radio_group,switch,slider,scroll_area,list_view,dropdown,menu_popup}.rs`,
  `~/lipos/examples/tests/themes.frames` (ghi lại **chỉ** dòng Kiosk bằng `UPDATE_FRAMES=1` sau khi nhìn frame — đổi giao diện có chủ đích).
- Modify: `docs/guides/lipos-guide.md` § Theming (token mới, ví dụ theme custom).

## Implementation Steps

1. Thêm `Metrics` + `Theme::metrics()`.
2. Migrate từng widget trong bảng: xoá hằng, đọc token trong `layout` và `paint`. Button: chiều cao =
   `max(text + 2*pad_y, control_min_height)`.
3. Chạy `cargo test -p lipos-examples`: Light/Dark/Paper/Robot **phải** giữ hash; Kiosk sẽ đổi.
4. Override `KioskTheme::metrics()`; cập nhật hash Kiosk, ghi Decision vào Deviation Log kèm lý do.
5. Test hành vi:
   - Kiosk: `Harness` layout một `Button::new("OK")` → `bounds().h >= 48`;
   - Kiosk: `Checkbox` hit-test trúng tại toạ độ (y = 40) mà Light trượt (vùng chạm thật sự lớn hơn);
   - `ListView` 100 dòng trong Kiosk: cuộn tới cuối hiển thị đúng dòng 99 (virtualisation dùng token).
6. Cập nhật `docs/guides/lipos-guide.md` § Theming.
7. Checkpoint: `~/lipos/scripts/check.sh`; build `desktop`, `robot-dashboard`, `viui-demo`
   (`cargo build --release --manifest-path gui/Cargo.toml --target-dir target -p <pkg>`);
   chạy `cargo run --manifest-path gui/libs/lipos-winit/Cargo.toml --example todo` và nhìn bằng mắt.

## Success Criteria

- [x] Golden Light/Dark/Paper/Robot và các file `.frames` khác không đổi so với phase 1.
- [x] 3 test Kiosk bước 5 xanh.
- [x] Checkpoint bước 7 xanh; ảnh chụp example `todo` không khác trước (theme Light). (thay bằng frame golden `themes.frames`: Light không đổi; không chụp riêng example `todo`)

## Security Considerations

N/A.

## Risk Notes

- App Cellos dùng `KioskTheme` (nếu có) sẽ đổi layout → `rg -n "KioskTheme|KIOSK_THEME" gui cells`
  trước bước 4; nếu có app phụ thuộc kích thước cố định, ghi Deviation và hỏi owner.
- Rollback: revert phase; phase 1 vẫn đứng riêng được.

## Deviation Log

- Deviation: switch keeps its own `LABEL_GAP` (8, not 6) and track/knob sizes; only its height reads `row_height`.
  Why: pixel identity of the default look. Impact: Kiosk switch is taller, not wider.
- Deviation: slider thickness = `max(row_height, 2 * thumb_radius)` (no separate token).
- Decision: widgets that need a token outside `layout`/`paint` (slider track, scroll area bar, list rows)
  cache the value at layout; `ListView::item_height` set by the app still wins (`fixed_height`).
- Decision: Kiosk metrics: pad 16/12, min height 48, rows 48, indicator 28/3, gap 12, slider 8/14,
  scroll bar 12/48, list 56, menu 48, popup pad 8. Only `kiosk.*` lines of `themes.frames` re-recorded,
  after viewing the frames.
- Surprise: no app in `~/lipos` or `cellos/gui` uses `KioskTheme`.
- Evidence: 3 kiosk tests in `tokens_tests.rs::kiosk`; `cargo test -p lipos-examples` 48 passed.
