# Scout report: Lipos theming & lipos-winit

Tất cả đường dẫn tương đối với `gui/`.

## Theme hiện tại

- `libs/lipos/src/theme.rs` (600 dòng): `pub trait Theme: 'static` gồm 12 màu bắt buộc
  (`bg`, `surface`, `border`, `text_primary`, `text_secondary`, `accent`, `button_*`, `input_*`),
  padding (`padding_sm/md/lg` = 4/8/16), `font_size_body/heading` (0 = kế thừa), và các token có
  default suy từ màu gốc (`progress_fill`, `slider_track`, `list_selected_bg`, `check_color`,
  `divider`, `focus_ring`, `badge_*`, `link`).
- Theme dựng sẵn: `DarkTheme`, `LightTheme`, `KioskTheme`, `RobotTheme`, `PaperTheme` +
  static `*_THEME`. Light/Dark/Paper override `focus_ring` và `link` (quan trọng cho accent override).
- Test WCAG: `theme.rs` `test_wcag_contrast_ratios_across_all_palettes` (text ≥4.5, link ≥5.0,
  badge_success ≥3.0) cho Light/Dark/Paper.
- `SystemPalette { Light, Dark, Paper }` (`#[non_exhaustive]`, `repr(u8)`).
- `libs/lipos/src/theme/system.rs`: một `AtomicU32` gói palette (8 bit thấp) + serial (24 bit cao);
  `set_system(palette, serial)`, `system()`, `system_palette()`, `serial()`.
- `libs/lipos/src/app_theme.rs`: `PaletteFollow`, `App::follow_palette(Value<SystemPalette>)`.
- `libs/lipos/src/app_runner.rs`: `theme: Option<Box<dyn Theme>>` (`set_theme`,
  `follow_system_theme`); `theme_serial` so với `system_serial()` mỗi tick → relayout/repaint.
  Nền: `canvas.fill_rect(repaint, theme.bg().with_alpha(255))` (~dòng 574).
  Focus ring: `stroke_round_rect(b, Radii::ZERO, 2.0, accent)` (~dòng 604) — không theo radius control.
- `libs/lipos/src/widgets/style.rs`: `HOVER_TINT = 36`, `PRESSED_TINT = 72`, `tint()`, `text_on()`.

## Hằng số hình dạng hard-code

- `libs/lipos-raster/src/lib.rs:46-49`: `CONTROL_RADIUS = 4`, `PANEL_RADIUS = 6` (u32).
- Trong `lipos`: `surface.rs` (re-export + 163/194/221), `widgets/{button, card, checkbox, dialog,
  dropdown, text_edit, toast}.rs`, `widgets/markdown/paint.rs`.
- Ngoài `lipos` (giữ nguyên trong plan): compositor `window_decoration{,/menu,/raster,/panel}.rs`,
  `cells/apps/{desktop,files,ocel}`, `libs/lipos-cellos/src/chrome.rs`.
- 58 hằng `const X: f32` trong `libs/lipos/src/widgets`; nhóm liên quan design system:
  button `PAD 6`, checkbox `HEIGHT 24 / BOX_SIZE 16 / CHECK_WIDTH 2 / LABEL_GAP 6`,
  radio_group `ROW 24 / DOT 16 / LABEL_GAP 6`, switch `HEIGHT 24`, slider `THICKNESS 24 / TRACK_H 4 /
  THUMB_R 8`, scroll_area `SCROLLBAR_W 6 / THUMB_MIN_H 24`, list_view `DEFAULT_ITEM_H 28`,
  dropdown `ITEM_H 32`, menu_popup `PAD 4`. Các hằng còn lại (calendar cell, markdown indent,
  scroll speed, splitter key step) không phải token design.
- Popup (`dialog`, `dropdown`, `toast`, `menu_popup`) không vẽ bóng; `Canvas::draw_shadow` +
  `BoxShadow { color, blur, offset_x, offset_y }` có sẵn (`canvas/shadow.rs`), dùng bởi `Decoration`.

## lipos-winit (std, workspace riêng)

- Deps: `winit 0.30`, `softbuffer 0.4`, `arboard 3`. MSRV 1.88.
- `src/embedded.rs`: `Embedded::new` tạo `App`, `set_scale`, `set_platform(WinitPlatform)`,
  `set_waker`; `set_theme(window.theme())` → `lipos::theme::set_system(Light|Dark, serial)` với
  `THEME_SERIAL: AtomicU32` toàn process; `WindowEvent::ThemeChanged` gọi lại.
- `src/present.rs`: `Presenter` copy BGRA → softbuffer `0RGB` (byte alpha bị bỏ = 0), có damage.
- `src/app.rs`: `Handler`, `EventLoopProxy<()>` → `user_event` → `Embedded::wake()`.
- `src/platform.rs`: `WinitPlatform` (clipboard, IME, cursor) cài `lipos::Platform`.
- `src/lib.rs`: `TEXT_PX = 16.0`; `run`, `run_app`, `Window`, `Embedded`. Examples: counter,
  quick_start, smoke, todo, two_windows.

## Font

- `libs/lipos-text/src/fonts.rs`: `Fonts::new()`, `with_faces(&[(FontId, &'static [u8])])`,
  `register(name, &[u8])` (copy bytes), `register_static`.
- `App::with_font(bytes, px)`, `App::with_fonts(root, renderer, fonts)`.
- Không có GSUB/GPOS; chưa rõ hỗ trợ variable font / `.ttc` (xem phase 5).

## Cellos adapter

- `libs/lipos-cellos/src/appearance.rs`: `sync()` → `set_system(from_appearance(palette), serial)`;
  round-trip `AppearancePalette` ↔ `SystemPalette`. Caller duy nhất khác của `set_system` là
  lipos-winit `embedded.rs`.

## Gates

- `~/lipos/scripts/check.sh` (upstream; bản Cellos: `scripts/check-lipos-standalone.sh`): fmt, clippy -D warnings (host + riscv64gc none),
  test + doctest, rustdoc -D warnings, `publish --dry-run --workspace`, MSRV.
- `cargo test --manifest-path gui/libs/lipos-winit/Cargo.toml`.
- `testing::Harness::new(root, size)` + `frame() -> Vec<u8>` cho test so ảnh.
