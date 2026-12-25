---
phase: 4
title: "lipos-winit appearance reader"
status: completed
priority: P1
effort: "2d"
dependencies: [3]
tier: medium
checkpoint: true
---

# Phase 4: lipos-winit appearance reader

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

lipos-winit đọc cài đặt giao diện thật của OS (accent, sáng/tối, contrast, reduced motion, text scale),
cập nhật khi người dùng đổi, và báo vào `set_system_appearance`. Kết thúc slice B.

## Requirements

- Functional:
  - Module `src/system_appearance.rs` (private): một luồng nền đọc tuỳ chọn hệ thống, mỗi lần đổi
    gọi `lipos::theme::set_system_appearance` (atomic, an toàn đa luồng) rồi đánh thức event loop.
  - Nguồn dữ liệu (quyết định ở bước 1): crate **`mundy` 0.2** (features `color-scheme`,
    `accent-color`, `contrast`, `reduced-motion`) — đã xác minh tồn tại, MSRV 1.80, có `Preferences::stream`.
    Text scale không có trong mundy → đọc riêng: Windows `UISettings::TextScaleFactor` (crate
    `windows`), macOS không có (1.0), Linux `org.gnome.desktop.interface text-scaling-factor` qua portal
    `org.freedesktop.portal.Settings` (zbus, mundy đã kéo theo).
  - Thay cơ chế hiện có: `set_theme(window.theme())` + `WindowEvent::ThemeChanged` trong
    `embedded.rs` và `THEME_SERIAL` gộp vào module mới (một đường duy nhất báo appearance). `ThemeChanged`
    vẫn dùng làm nguồn dự phòng khi mundy không đọc được color scheme.
  - Một luồng cho cả process (palette là toàn cục), khởi động lười ở `Embedded::new` đầu tiên, dừng
    khi event loop kết thúc (`Drop` của handle trong `Handler`).
  - Đánh thức: dùng lại đường `wake` → `EventLoopProxy` sẵn có; `App` thấy serial đổi và relayout.
  - `Window::follow_system_appearance(bool)` (mặc định `true`); `false` = chỉ sáng/tối như hiện nay.
  - Cargo feature `system-appearance` (default on) để app nhúng có thể tắt dependency.
- Non-functional: không chặn luồng UI; lỗi đọc (portal không có, sandbox) → giữ giá trị trước, không panic.

## Architecture

```mermaid
sequenceDiagram
  participant OS
  participant T as appearance thread (mundy stream)
  participant L as lipos::theme atomics
  participant EL as winit loop / Embedded
  OS->>T: preference changed
  T->>L: set_system_appearance(a, serial+1)
  T->>EL: proxy.send_event(())
  EL->>EL: user_event → Embedded::wake → App tick sees serial → relayout
```

Hàm thuần `fn to_appearance(prefs: &Prefs, text_scale: f32) -> SystemAppearance` tách khỏi I/O để test.

## Assumptions

- **Claim:** `mundy::Preferences::stream` chạy được không cần async runtime của app (dùng executor
  nhỏ như `futures-lite::block_on` trên luồng riêng). **Confidence:** medium.
  **How to verify:** đọc docs.rs/mundy ví dụ `stream`.
- **Claim:** license mundy qua `deny.toml` của repo. **Confidence:** medium.
  **How to verify:** `cargo deny check licenses` sau khi thêm dep.
- **Claim:** mundy accent trên Windows trả accent gốc (không phải AccentLight/Dark).
  **Confidence:** low. **How to verify:** chạy example trên Windows 11, so với Settings → Personalization.
- **Claim:** MSRV 1.88 của lipos-winit đủ cho mundy + windows crate. **Confidence:** high.

## Related Files

- Create: `gui/libs/lipos-winit/src/system_appearance.rs`, `src/system_appearance_tests.rs`,
  `examples/appearance.rs` (hiện accent, contrast, motion, scale đang đọc được).
- Modify: `gui/libs/lipos-winit/Cargo.toml` (mundy, windows [cfg windows], feature),
  `src/embedded.rs` (bỏ `set_theme`/`THEME_SERIAL`), `src/window.rs`, `src/app.rs` (giữ handle luồng),
  `src/lib.rs` (doc), `gui/libs/lipos-winit/README.md`.

## Implementation Steps

1. Spike 2h: thêm mundy vào một nhánh nháp, in `Preferences` trên Linux (WSLg/GNOME) và cross-check
   `cargo check --target x86_64-pc-windows-msvc` và `--target aarch64-apple-darwin`. Nếu mundy hỏng
   (license, MSRV, không check được cho mac/win) → Deviation: tự viết 3 backend (`windows` UISettings,
   `objc2-app-kit` NSColor/NSWorkspace, `zbus` portal) cùng chữ ký `to_appearance`.
2. Viết `to_appearance` + test bảng: dark+accent đỏ+more contrast+reduce motion+scale 1.25 →
   `SystemAppearance` đúng từng field; `Contrast::Less/Custom` → `Normal`; scale 3.0 → kẹp 2.0.
3. Luồng nền + handle dừng; gộp `ThemeChanged` làm fallback.
4. `Window::follow_system_appearance`, feature `system-appearance`.
5. Example `appearance`; README.
6. Checkpoint:
   - `cargo test --manifest-path gui/libs/lipos-winit/Cargo.toml`;
   - `cargo check` cho windows-msvc và apple-darwin (cần `rustup target add`);
   - `~/lipos/scripts/check.sh`;
   - smoke thật: chạy example trên Linux desktop, đổi dark mode / accent trong GNOME Settings → cửa sổ
     đổi theo trong < 1s; ghi kết quả Windows 11 / macOS nếu có máy, không có thì ghi rõ "chưa kiểm".

## Success Criteria

- [x] Test bảng `to_appearance` xanh.
- [x] `cargo check` xanh cho 3 OS; standalone gate xanh.
- [x] Smoke Linux: đổi dark mode và accent lúc chạy → example đổi theo, không khởi động lại.
- [x] `rg -n "THEME_SERIAL|fn set_theme" gui/libs/lipos-winit/src` rỗng.

## Security Considerations

Đọc D-Bus session bus (portal) chỉ đọc; không nhận dữ liệu từ mạng. Giá trị accent/scale từ OS được
kẹp/guard ở phase 3 trước khi dùng.

## Risk Notes

- Không có máy Windows/macOS trong môi trường hiện tại (WSL2) → kiểm tra hành vi thật trên 2 OS này
  là rủi ro mở; cần người có máy chạy example.
- Luồng nền + D-Bus làm tăng thời gian khởi động: đo `Embedded::new` trước/sau, ngưỡng +20ms.
- Rollback: tắt feature `system-appearance` mặc định; revert phase.

## Deviation Log

- Decision: mundy 0.2.3 (Apache-2.0, MSRV 1.80) with `callback`; `Preferences::subscribe` is called
  on the main thread from `Embedded::new` (first window), outside the state lock.
- Deviation: no `Window::follow_system_appearance(bool)`; the appearance is process-wide, so the
  switch is the `system-appearance` cargo feature (default on).
- Decision: text size: Windows `UISettings::TextScaleFactor` read on a worker thread at start and on
  `Focused(true)`; Linux reads the portal (`ReadOne`, falling back to `Read`) at start and follows
  `SettingChanged` on its own thread (focus alone proved unreliable on WSLg); macOS none.
- Surprise: zbus 5 sub-crates carry unmaintained advisories RUSTSEC-2026-0370/0371/0372; zbus 6 needs
  Rust 1.89 > MSRV 1.88. Added three `ignore` entries with reasons to `~/lipos/deny.toml`.
  Needs owner review. Revert: drop the feature from defaults or remove mundy/zbus.
- Evidence: 3 mapping tests; clippy `-D warnings` on x86_64-linux, x86_64-pc-windows-gnu,
  aarch64-apple-darwin and `--no-default-features`; live smoke on WSLg with a fake settings portal
  (`dbus-run-session`, python Gio): palette, accent, contrast, reduced motion and text scale (1.25 at
  start, 1.5 on change) all followed without restart; without a session bus the app starts on defaults.
  Windows and macOS not run (no machines).
- Follow-up (2026-12-13): MSRV 1.88 → 1.89 (all Lipos crates, Lipos CI, Cellos standalone job) so
  Linux can use zbus 6. Linux no longer uses mundy: `portal.rs` (zbus 6, `zbus::block_on` on the
  `lipos-appearance` thread) reads and watches `org.freedesktop.appearance` color-scheme,
  accent-color, contrast, reduced-motion plus GNOME enable-animations, text-scaling-factor and
  Ubuntu's Yaru gtk-theme accent (`portal_appearance.rs`, same precedence as mundy). Text scale on
  Linux now follows portal signals (no focus re-read). mundy stays on Windows/macOS.
- Residual: mundy's Linux backend depends on zbus 5 unconditionally, so zbus 5 stays in
  Cargo.lock and cargo-deny (which checks target edges independently; `[graph] targets` did not
  prune it) still reports RUSTSEC-2026-0370/0371/0372. No target compiles zbus 5
  (`cargo tree --target {linux,windows,macos}` shows none); ignores kept with that reason.
  Removing them needs mundy replaced on Windows/macOS too.
- Evidence: `scripts/check.sh` OK (stable and 1.89); clippy lipos-winit clean on linux, windows-gnu,
  aarch64-darwin, no-default-features; 4 new mapping tests; live smoke on WSLg with fake portal:
  initial text scale 1.25 + DejaVu font, then dark, accent, contrast and text scale 1.5 followed by
  signal alone (no focus change); no session bus → defaults.
- Follow-up 2 (2026-12-13): mundy removed on every platform (its Linux backend kept zbus 5 in the
  lockfile). `system_appearance/{linux,windows,macos}.rs`:
  - Windows: `UISettings` (foreground-luminance dark test, `UIColorType::Accent`,
    `AnimationsEnabled`, `TextScaleFactor`) + `AccessibilitySettings::HighContrast` on the
    `lipos-appearance` thread; re-read on ColorValuesChanged / TextScaleFactorChanged /
    AnimationsEnabledChanged / HighContrastChanged and on focus or window theme change.
  - macOS: AppKit on the main thread (effective appearance, `controlAccentColor` in sRGB,
    `NSWorkspace` increase-contrast / reduce-motion), read on attach, focus and theme change, and
    on `NSSystemColorsDidChangeNotification` (default centre) and
    `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` (workspace centre) via block
    observers on the main queue, kept in a main-thread `thread_local`. Selector probes for macOS < 10.14 (class method probed on the metaclass;
    Slint 1.19's probe checks instances and so never succeeds).
  - RUSTSEC-2026-0370/0371/0372 ignores removed from both deny.toml files.
- Not run: Windows and macOS (clippy `-D warnings` only on x86_64-pc-windows-gnu,
  aarch64/x86_64-apple-darwin).
