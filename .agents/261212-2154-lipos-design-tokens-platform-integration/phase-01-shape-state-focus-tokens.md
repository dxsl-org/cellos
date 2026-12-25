---
phase: 1
title: "Shape, state & focus tokens"
status: completed
priority: P1
effort: "1.5d"
dependencies: []
tier: thinking
checkpoint: false
---

# Phase 1: Shape, state & focus tokens

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

Thêm token hình dạng (bo góc, nét viền), lớp trạng thái (hover/pressed) và focus ring vào `Theme`,
rồi chuyển mọi widget trong `lipos` sang đọc chúng. Mặc định giữ nguyên pixel hiện tại. Đây là
refactor thuần: không theme dựng sẵn nào đổi giao diện.

## Requirements

- Functional:
  - `Theme` có thêm (đều có default, nên không theme nào phải sửa):
    - `fn shape(&self) -> Shape` — `Shape { control_radius: f32, panel_radius: f32, border_width: f32 }`;
      default `{ CONTROL_RADIUS as f32, PANEL_RADIUS as f32, 1.0 }` (lấy từ `lipos-raster`, một nguồn).
    - `fn state_layer(&self) -> StateLayer` — `StateLayer { hover: u8, pressed: u8 }`; default
      `{ 36, 72 }` (= `HOVER_TINT`/`PRESSED_TINT` hiện tại, hai const này bị xoá).
    - `fn focus_ring(&self) -> FocusRing` — gom token màu `focus_ring()` hiện có thành
      `FocusRing { color, width: 2.0, offset: 0.0, follows_shape: false }`. `follows_shape=false`
      giữ `Radii::ZERO` như hiện tại.
    - `fn elevation(&self, level: Elevation) -> Option<BoxShadow>` — `Elevation { Card, Popup,
      Dialog }`; default `None` (hiện không popup nào có bóng).
  - Các struct token là `Copy`, `#[non_exhaustive]`, có `pub const DEFAULT` và builder `with_*`
    để theme bên ngoài crate dựng được (non_exhaustive chặn struct literal ngoài crate).
  - Widget dùng token: `button`, `card`, `checkbox`, `dialog`, `dropdown`, `text_edit`, `toast`,
    `markdown/paint`, `style.rs::tint` callers (5 chỗ), focus ring trong `app_runner.rs`; các helper
    trong `surface.rs` **có** tham số theme thì đọc token, helper không có theme giữ hằng raster.
  - `dialog`, `dropdown` popup, `toast`, `menu_popup`, `card` gọi `cx.canvas.draw_shadow` khi
    `elevation(..)` trả `Some`.
- Non-functional: `no_std`; không thêm cấp phát trong paint (token trả theo giá trị).

## Architecture

```text
Theme ── shape() ──────► Radii::all(shape.control_radius) ở widget
      ── state_layer() ─► style::tint(theme, fill, sl.hover|sl.pressed)
      ── focus_ring() ──► app_runner post-paint ring
      ── elevation(lv) ─► canvas.draw_shadow trước fill panel
```

- Đổi `focus_ring() -> Color` thành `focus_ring() -> FocusRing` là breaking cho theme override
  (`LightTheme`, `DarkTheme`, `PaperTheme` đang override) → migrate cả ba trong cùng phase.
  Giữ tên method để một khái niệm có một chỗ.
- Token kiểu f32 vì canvas dùng `Radii` f32; `lipos-raster` giữ u32 cho shell Cellos.

## Assumptions

- Fact (đã grep 2026-12-12): ngoài `gui/libs/lipos/src/theme.rs`, không crate nào trong `gui/`
  `impl Theme` hay override `focus_ring`. Đổi kiểu trả về chỉ phải sửa trong crate `lipos`.
- **Claim:** `Harness::frame()` là deterministic giữa các lần chạy (không phụ thuộc thời gian).
  **Confidence:** high. **How to verify:** chạy test gallery 2 lần.

## Related Files

- Create: `gui/libs/lipos/src/theme/tokens.rs` (Shape, StateLayer, FocusRing, Elevation),
  `~/lipos/examples/tests/themes.rs` + `themes.frames` (golden, dùng `tests/common/mod.rs` sẵn có).
- Modify: `gui/libs/lipos/src/theme.rs`, `widgets/style.rs`, `widgets/{button,card,checkbox,dialog,
  dropdown,text_edit,toast,menu_popup}.rs`, `widgets/markdown/paint.rs`, `surface.rs`,
  `app_runner.rs`, `prelude` / `lib.rs` re-export.

## Implementation Steps

1. **Snapshot trước khi sửa:** dùng cơ chế frame golden có sẵn (`~/lipos/examples/tests/common/mod.rs`:
   hash FNV của frame, `UPDATE_FRAMES=1` ghi lại, `script_frames` chạy Tab → focus ring, hover, modal).
   Thêm `examples/tests/themes.rs`: một cây chứa mọi widget bị đụng (button, checkbox checked,
   text_edit, dropdown, dialog, toast, card, markdown code block) dựng dưới Light/Dark/Paper/Kiosk/Robot
   qua `App::set_theme`. Ghi `themes.frames` trên code cũ, commit riêng ("test: theme frame goldens").
   Các golden hiện có (`apps`, `features`, `features2`, `gui7`, `robot`) cũng phải giữ nguyên.
2. Tạo `theme/tokens.rs` với 4 kiểu + `DEFAULT` + builder; doc cho từng field (đơn vị: logical px).
3. Thêm 4 method vào `Theme`; đổi `focus_ring` sang `FocusRing`, migrate Light/Dark/Paper.
4. Xoá `HOVER_TINT`/`PRESSED_TINT`; `tint` callers đọc `cx.theme.state_layer()`.
5. Thay mọi `CONTROL_RADIUS`/`PANEL_RADIUS` trong `lipos/src/widgets` + `app_runner` bằng token;
   nét viền `1.0` hard-code trong các widget trên → `shape.border_width`.
6. Focus ring đọc `FocusRing` (width, offset; `follows_shape` → `Radii::all(control_radius)`).
7. Thêm nhánh `draw_shadow` theo `elevation` cho 5 widget nổi.
8. Test hành vi mới (mỗi cái bắt một bug thật có thể xảy ra):
   - theme custom với `control_radius = 0` → góc pixel (0,0) của button là màu fill, không phải nền;
   - `elevation(Popup) = Some(..)` → pixel ngay dưới mép dropdown popup khác frame không bóng;
   - `FocusRing { width: 4 }` → vòng dày 4px quanh text_edit focus.
9. Chạy `~/lipos/scripts/check.sh`.

## Success Criteria

- [x] Mọi file `.frames` trong `~/lipos/examples/tests` (kể cả `themes.frames` mới) không đổi sau refactor.
- [x] 3 test hành vi bước 8 xanh.
- [x] `rg "CONTROL_RADIUS|PANEL_RADIUS|HOVER_TINT|PRESSED_TINT" gui/libs/lipos/src/widgets gui/libs/lipos/src/app_runner.rs` rỗng.
- [x] `~/lipos/scripts/check.sh` xanh; `cargo build --manifest-path gui/Cargo.toml -p desktop` xanh.

## Security Considerations

N/A (thuần render, không I/O).

## Risk Notes

- Hash snapshot có thể khác giữa host và riscv64 nếu raster dùng float khác nhau → chỉ chạy test
  trên host (`#[cfg(test)]` chạy host là mặc định).
- Đổi kiểu trả về `focus_ring` là breaking API; gộp vào bump 0.4 ở phase 3.
- Rollback: revert commit phase; snapshot test vẫn giữ giá trị.

## Deviation Log

- Surprise: `Theme::focus_ring()` existed but nothing called it; `app_runner` drew the ring with `accent()`.
  Light/Dark/Paper overrode it with their accent value.
  Why: grep while migrating. Impact: overrides deleted (default `FocusRing::new(accent)`), ring now reads the token; pixels unchanged.
  Revert: restore the three overrides.
- Deviation: `Elevation` has `Popup` and `Dialog` only; `Card` gets no theme shadow.
  Why: a shadow outside a tree node needs `paint_overflow`, which has no theme access; overlays repaint whole on open/close.
  Impact: dialog, dropdown popup, menu popup, toast. Revert: n/a (additive).
- Decision: frame goldens live in `~/lipos/examples/tests/themes.rs` + `themes.frames` (5 themes × 5 script steps),
  recorded on the old code first; all `.frames` files unchanged after the refactor.
- Decision: token tests in `libs/lipos/src/theme/tokens_tests.rs` (square corner, ring width, popup shadow).
- Evidence: `cargo test -p lipos -p lipos-examples` 347 passed, 0 failed, goldens unchanged.
