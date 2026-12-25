---
phase: 6
title: "Window backdrop (spike-gated)"
status: completed
priority: P3
effort: "2d"
dependencies: [4]
tier: thinking
checkpoint: true
---

# Phase 6: Window backdrop (Mica / Acrylic / vibrancy)

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

Cho cửa sổ lipos-winit dùng nền thật của OS: Mica/Acrylic trên Windows 11, vibrancy trên macOS.
Phase có **cổng go/no-go**: phần trình chiếu hiện tại không có kênh alpha nên có thể chưa làm được.

## Key fact (đã xác minh)

- `present.rs` ghi pixel `0RGB` qua softbuffer 0.4: byte alpha luôn 0, nền luôn đục.
- softbuffer 0.4.x không hỗ trợ trong suốt (issue rust-windowing/softbuffer#17, milestone v0.5).
  `AlphaMode` + `Surface::configure` chỉ có ở mục **Unreleased** của CHANGELOG master (12/2026).
- `app_runner.rs` (~dòng 574) tô nền `theme.bg().with_alpha(255)`: luôn đục.

## Requirements

- Functional (nếu GO):
  - Token mới `Theme::window_backdrop() -> Backdrop { None, Mica, Acrylic, Vibrancy }`, mặc định `None`.
  - `Window::backdrop(Backdrop)`: bật `WindowAttributes::with_transparent(true)` + crate
    `window-vibrancy` (`apply_mica` / `apply_acrylic` / `apply_vibrancy`).
  - Khi backdrop bật, `App` tô nền bằng `bg` với alpha từ token (vd. 0 cho Mica), surface/card vẫn đục;
    `Presenter` xuất premultiplied alpha theo `AlphaMode` của softbuffer.
  - Tự rơi về `None` khi: OS không hỗ trợ (Win10, Linux), người dùng tắt hiệu ứng trong suốt (mundy
    `reduced-transparency`), hoặc `Contrast::High`.
- Functional (nếu NO-GO): chỉ thêm token `Backdrop` + màu nền dự phòng giống Mica
  (Light `#F3F3F3`, Dark `#202020`) dùng khi app chọn; ghi lại điều kiện để mở lại phase.

## Architecture

```text
Theme::window_backdrop ─► Window: transparent + window-vibrancy apply_*
App paint: fill bg alpha=a ─► BufferTarget BGRA (alpha giữ) ─► Presenter: premultiply → softbuffer AlphaMode::PreMultiplied
```

## Assumptions

- **Claim:** `window-vibrancy` (Tauri) nhận handle `raw-window-handle 0.6` của winit 0.30.
  **Confidence:** medium. **How to verify:** docs.rs/window-vibrancy, `cargo check` với winit 0.30.
- **Claim:** `BufferTarget` giữ đúng kênh alpha khi tô nền alpha < 255 và vẽ đè (blend_over).
  **Confidence:** low. **How to verify:** đọc `gui/libs/lipos/src/canvas/framebuffer.rs` + test.
- **Claim:** softbuffer 0.5 được phát hành với `AlphaMode` trước khi bắt đầu phase.
  **Confidence:** low. **How to verify:** crates.io/crates/softbuffer/versions.

## Related Files

- Modify (GO): `gui/libs/lipos/src/theme/tokens.rs`, `app_runner.rs` (nền), `canvas/framebuffer.rs`
  (nếu alpha sai), `gui/libs/lipos-winit/{Cargo.toml, src/present.rs, src/window.rs, src/embedded.rs}`.
- Modify (NO-GO): `gui/libs/lipos/src/theme/tokens.rs`, docs.

## Implementation Steps

1. **Spike (≤ 0.5d), quyết định GO/NO-GO:**
   - softbuffer 0.5 đã lên crates.io và `supports_alpha_mode(PreMultiplied)` = true trên Windows và macOS?
     (git dependency không được: `publish --dry-run` trong gate sẽ hỏng.)
   - `window-vibrancy` build với winit 0.30?
   - Có máy Windows 11 / macOS để nhìn kết quả?
   Thiếu bất kỳ điều nào → NO-GO, ghi Decision, làm nhánh NO-GO rồi đóng phase.
2. (GO) Đổi `present.rs` sang API softbuffer 0.5 (`next_buffer`, `Pixel`, `configure(AlphaMode)`);
   cập nhật 2 test `copy_rect` hiện có cho định dạng mới.
3. (GO) Token + nền có alpha trong `App`; test: frame với `Backdrop::Mica` có alpha nền = 0 ở vùng
   trống và = 255 trên card.
4. (GO) `Window::backdrop`, fallback theo OS/reduced transparency/high contrast; test bảng cho hàm
   quyết định fallback.
5. Checkpoint: test lipos + lipos-winit, standalone gate, `cargo check` 3 OS, smoke trên Windows 11
   (Mica thấy được hình nền qua cửa sổ) và macOS nếu có máy; Linux phải giữ nguyên nền đục.

## Success Criteria

- [x] Quyết định GO/NO-GO được ghi trong Deviation Log kèm bằng chứng (phiên bản softbuffer, kết quả check).
- [x] (GO) Test alpha nền + test fallback xanh; smoke Windows 11 cho thấy Mica. (không áp dụng: NO-GO)
- [x] (NO-GO) Token `Backdrop` + màu dự phòng có doc; gate xanh.

## Security Considerations

N/A (chỉ thuộc tính cửa sổ).

## Risk Notes

- Lên softbuffer 0.5 là breaking (`Buffer` API, pixel format theo target) → ảnh hưởng toàn bộ
  `present.rs`; giữ trong phase này, không trộn vào phase khác.
- Vùng trong suốt làm hỏng giả định "repaint vùng dirty là đủ" nếu OS đổi nền phía sau → OS tự
  composite, app không cần vẽ lại (cần xác nhận ở smoke).
- Rollback: `Window::backdrop` mặc định `None`; revert lên softbuffer 0.4.

## Deviation Log

- Decision: NO-GO (spike 2026-12-12). `cargo info softbuffer`: latest 0.4.8; `AlphaMode` exists only
  under "Unreleased" on master. Git dependency would fail `publish --dry-run`. No Windows 11 or macOS
  machine to check the result. `window-vibrancy` 0.8.1 exists (not added).
- Done (NO-GO branch): `theme::Backdrop { None, Mica, Acrylic, Vibrancy }`, `Theme::window_backdrop()`
  (default `None`), `Backdrop::solid(bg)` = the system's solid fallback (Mica F3F3F3/202020, Acrylic
  FCFCFC/2C2C2C, vibrancy ECECEC/1E1E1E by light/dark bg); the app fills the window with it.
- Reopen when: softbuffer ≥ 0.5 is on crates.io with `supports_alpha_mode(PreMultiplied)` on
  Windows/macOS, or the GPU backend (`261211-2235-lipos-gpu-backend`) lands with an alpha surface.
