---
phase: 3
title: "SystemAppearance in lipos core"
status: completed
priority: P1
effort: "1.5d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 3: SystemAppearance in lipos core

> **Required — deviation-log:** ghi mọi Decision / Deviation / Surprise vào § Deviation Log ngay khi xảy ra.

## Overview

Mở rộng "giao diện phiên" từ một `SystemPalette` thành `SystemAppearance` (palette + accent +
contrast + reduced motion + text scale) để mọi adapter (lipos-winit, lipos-cellos) báo cùng một
kiểu dữ liệu. Phần `no_std`, không biết gì về OS.

## Requirements

- Functional:
  - `#[non_exhaustive] pub struct SystemAppearance { palette: SystemPalette, accent: Option<Color>,
    contrast: Contrast, reduced_motion: bool, text_scale: f32 }` (`Copy`, `DEFAULT`, builder);
    `pub enum Contrast { Normal, High }`.
  - `set_system_appearance(&SystemAppearance, serial)` **thay** `set_system(palette, serial)` (clean
    cutover: migrate `lipos-cellos/src/appearance.rs` và `lipos-winit/src/embedded.rs`, xoá hàm cũ).
  - `system_appearance() -> SystemAppearance`; `system()` / `system_palette()` / `serial()` giữ nguyên.
  - Theme hệ thống áp accent: khi `accent = Some(c)`, mọi token họ accent (`accent`, `focus_ring().color`,
    `link`, `progress_fill`, `check_color`, `list_selected_bg`, `input_focused_border`,
    `button_*` nếu theme dùng accent) suy từ `c` — kể cả khi Light/Dark/Paper override chúng.
  - **Contrast guard:** accent áp vào chỉ khi `link` ≥ 5.0:1 trên `bg` (cùng ngưỡng test WCAG hiện có);
    nếu không đạt, làm tối/sáng `c` theo bước 5% luminance tới khi đạt (tối đa 20 bước), vẫn không
    đạt thì bỏ accent.
  - `Contrast::High`: theme hệ thống dùng `border` = `text_secondary`, `shape.border_width` = 2,
    `focus_ring.width` = 3.
  - `reduced_motion`: `widgets/animate.rs` (`Animated`) nhảy thẳng tới đích khi cờ bật.
  - `text_scale` (1.0 mặc định, kẹp 0.75–2.0): `App` nhân cỡ chữ font context với hệ số; đổi lúc chạy
    → relayout (đi qua serial).
  - `App::follow_palette` giữ hành vi: palette app chọn thắng palette hệ thống, accent/contrast vẫn theo hệ thống.
- Non-functional: lock-free, an toàn đa luồng (phase 4 ghi từ luồng khác).

## Architecture

```text
adapter ──set_system_appearance(a, serial)──► theme/system.rs
   storage: ACCENT: AtomicU32 (0 = None, else 0xFF<<24|rgb), FLAGS: AtomicU32 (contrast, motion,
            text_scale*100), SYSTEM: AtomicU32 (palette|serial<<8)  ← ghi CUỐI, Release
   reader: load SYSTEM (Acquire) → load ACCENT/FLAGS  ⇒ không bao giờ thấy serial mới + accent cũ
system() ──► &'static SystemTheme (delegate tới palette theme, ghi đè họ accent + contrast)
```

- `SystemTheme` là một struct static duy nhất; mọi method delegate tới `system_palette().theme()`,
  trừ nhóm accent/contrast. Accent đã qua guard được cache theo serial trong một `AtomicU32` thứ tư để
  không tính lại mỗi lần paint.
- Đổi API public → bump `lipos*` 0.3 → 0.4 (gộp breaking của phase 1).

## Assumptions

- **Claim:** `Animated` có một chỗ duy nhất tính giá trị theo thời gian để chèn cờ reduced motion.
  **Confidence:** medium. **How to verify:** đọc `gui/libs/lipos/src/widgets/animate.rs`.
- **Claim:** font context đổi cỡ chữ được lúc chạy (đường của `App::set_scale` dùng lại được).
  **Confidence:** medium. **How to verify:** đọc `gui/libs/lipos/src/app_scale.rs`.
- **Claim:** target riscv64gc có `AtomicU32` (đã dùng sẵn trong `theme/system.rs`). **Confidence:** high.

## Related Files

- Create: `gui/libs/lipos/src/theme/appearance.rs` (SystemAppearance, Contrast, accent guard),
  `gui/libs/lipos/src/theme/system_theme.rs` (SystemTheme).
- Modify: `theme.rs`, `theme/system.rs`, `app_runner.rs`/`app_scale.rs` (text scale),
  `widgets/animate.rs`, `gui/libs/lipos-cellos/src/appearance.rs`, `gui/libs/lipos-winit/src/embedded.rs`,
  `Cargo.toml` các crate lipos* (version 0.4), `docs/guides/lipos-guide.md` § Theming.

## Implementation Steps

1. `appearance.rs`: kiểu dữ liệu + `fn guard_accent(c, bg) -> Option<Color>` (dùng lại hàm luminance
   của test WCAG, chuyển thành `pub(crate)`).
2. `system.rs`: thêm 3 atomic, `set_system_appearance`, `system_appearance`; ghi SYSTEM cuối cùng.
3. `SystemTheme` + `system()` trả nó; `SystemPalette::theme()` vẫn trả theme gốc của palette.
4. Migrate 2 caller; xoá `set_system`.
5. Reduced motion trong `Animated`; text scale trong `App`.
6. Test:
   - accent `#FFEB3B` (vàng) trên Light: `link` sau guard ≥ 5.0:1 và khác màu gốc;
   - accent không bao giờ đạt (vd. trùng `bg`): `system().accent()` = accent của palette;
   - đặt accent trên Paper: `focus_ring().color` == accent đã guard (Paper override bị thay);
   - luồng phụ gọi `set_system_appearance` 10k lần với cặp (palette, accent) nhất quán, luồng chính đọc:
     không lần nào thấy accent của cặp khác serial (test std, `#[cfg(test)]`);
   - `reduced_motion`: `Animated` tới đích sau 1 tick;
   - `text_scale 1.5`: `Text` cao hơn ~1.5 lần so với 1.0 trong `Harness`;
   - frame goldens (`cargo test -p lipos-examples`) giữ nguyên với `SystemAppearance::DEFAULT`.
7. `~/lipos/scripts/check.sh` + `cargo test -p lipos-cellos` (gui workspace).

## Success Criteria

- [x] 7 test bước 6 xanh; frame goldens không đổi. (số test thực tế: xem Deviation Log)
- [x] `rg -n "set_system\(" gui` chỉ còn `set_system_appearance`.
- [x] `~/lipos/scripts/check.sh` xanh; `cargo build -p desktop` (gui workspace) xanh.

## Security Considerations

Không có input ngoài; accent là dữ liệu cục bộ. N/A.

## Risk Notes

- Delegation bỏ sót method mới thêm sau này → `SystemTheme` phải liệt kê đủ; thêm test so mọi token
  không thuộc họ accent bằng palette gốc (vòng qua danh sách method trong test).
- Rollback: revert phase; phase 1–2 độc lập.

## Deviation Log

- Deviation: no version bump. `CHANGELOG.md` shows 0.3.0 unreleased (never on crates.io), so the API
  change goes into 0.3.0; entries added there.
- Decision: guarded accent/link per palette are computed once in `set_system_appearance` (stored in
  atomics per palette), so `accent()` costs a load, not `powf`. Accent needs 3:1 on `bg`, link 5:1;
  the guard blends toward black (light bg) or white (dark bg) in 5 % steps.
- Decision: `SystemPalette::system_theme()` (new) is what `system()` and `App::follow_palette` use;
  `SystemPalette::theme()` stays the bare palette.
- Decision: text scale lives in `FontContext` (`set_text_scale`, `base_size_px`); `App::font_size`
  returns the size as set. Applied at `App` construction and on each serial change.
- Deviation: the race test asserts "accent read after serial s is at least as new as s" (the
  guarantee the Release/Acquire order gives); "never a different pair" cannot hold under concurrent writers.
- Decision: global-state tests are separate test binaries (`libs/lipos/tests/system_appearance.rs`,
  `system_appearance_race.rs`) so lib tests that render with the system theme are not disturbed.
- Evidence: `cargo test --workspace` 489 passed, 0 failed; frame goldens unchanged.
