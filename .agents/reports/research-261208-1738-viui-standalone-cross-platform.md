# Research: tách viUI thành thư viện độc lập, hỗ trợ cross-platform

Type: arch/migration · Date: 2026-12-08 · Scope: `gui/libs/viui`, `gui/libs/viui-macros`, `gui/tools/{vi-compiler,viui-build}`, các phần của `libs/ostd` mà viUI dùng.

## Verdict

Khả thi, rủi ro trung bình, nên làm theo mô hình "core thuần + platform adapter" (giống Slint `Platform`/`WindowAdapter` và egui `egui` ↔ `egui-winit`/`eframe`).
- 43/73 file viUI đã thuần (không đụng `ostd`/`display_proto`/`wire`).
- Phần lớn coupling còn lại là **phụ thuộc kiểu thuần** (`ostd::display::linear`, `font_atlas`, `typography`, enum input/palette). Chúng chỉ cần chuyển chỗ, không cần thiết kế lại.
- Coupling OS thật chỉ nằm ở 6 file: `elm.rs`, `window.rs`, `window_lifecycle.rs`, `managed_surface.rs`, `input_bridge.rs`, cộng `ViSurface` dùng làm pixel target cụ thể.

Khuyến nghị: tách 3 lớp crate (core no_std · cellos adapter · desktop adapter winit+softbuffer). Giữ software rendering làm đường chính và để GPU sau. Một quyết định bắt buộc trước khi code là **license** (xem §Quyết định).

## Hiện trạng (bằng chứng)

| Phụ thuộc | Dùng ở | Bản chất | Cách xử lý |
|---|---|---|---|
| `ostd::display::linear` (`Canvas`, `Bgra`, `RoundRect`, `Radii`, `CONTROL_RADIUS`, `PANEL_RADIUS`) | 16 file (`canvas.rs`, `surface.rs`, node_widgets/*, widgets/*) | rasterizer CPU thuần, 0 syscall (`libs/ostd/src/display/linear*.rs`) | chuyển vào core |
| `ostd::font_atlas::GlyphAtlas`, `ostd::typography` (`TextFonts`, `FontFace`, `INTER_REGULAR`, `normalized_chars`) | `font_context.rs`, `surface.rs`, `components.rs`, `markdown.rs` | `ab_glyph` + `unicode-normalization`, 0 syscall; font Inter/JetBrains Mono kèm OFL.txt | chuyển vào core (hoặc crate `viui-text`); font tách thành crate riêng |
| `ostd::font::FONT8X8` | `canvas.rs` | bitmap font thuần | chuyển vào core |
| `ostd::display::ViSurface` | `renderer.rs`, `executor.rs`, `surface.rs`, `components.rs`, `icons.rs`, `elm.rs`, `window*.rs`, `managed_surface.rs` | buffer cấp từ compositor + damage/move/raise qua IPC (`libs/ostd/src/display/surface.rs`, có syscall) | thay bằng trait pixel target trong core; `ViSurface` impl trait đó ở adapter |
| `ostd::input::{poll_events, request_focus}`, `sys_recv`, `wait_for_compositor`, `poll_surface_events`, `appearance::note_frame` | `elm.rs:439-494`, `window.rs:411-470`, `input_bridge.rs`, `window_lifecycle.rs`, `managed_surface.rs` | event loop/OS | chuyển sang `viui-cellos` |
| `wire::input::{InputEvent, KeyEvent, KeyState, MouseButton, Modifiers}` | `input_bridge.rs`, `window.rs` | kiểu dữ liệu | core có `event::Event` riêng; chỉ adapter dịch từ `wire` sang |
| `display_proto::{PixelFormat, Rect, AppearancePalette, WindowConfigure, WindowCloseRequest, WindowState}` | `renderer.rs`, `theme/system.rs`, `window_lifecycle*.rs`, `managed_surface.rs` | kiểu protocol | core định nghĩa `PixelFormat`/`Palette` riêng; lifecycle về adapter |

Các seam đã có sẵn, dùng lại được:
- `renderer::ViRenderer` (`render(damage, draw: &mut dyn FnMut(&mut dyn ViCanvas))`, `size()`).
- `canvas::ViCanvas` và `FramebufferCanvas::new(pixels, stride, w, h)`. Đây là core render CPU, không biết OS.
- `app_runner::ViApp::tick(&[Event]) -> bool` và `tick_with_dt`. Nó tương đương `MinimalSoftwareWindow::dispatch_event` + `draw_if_needed` của Slint: event vào, cờ cần vẽ ra.
- `executor::CommandExecutor` cùng `gpu_cmd`. Đây là command list, là chỗ cắm GPU về sau.
- `viui-macros` → `vi-compiler` (Apache-2.0 OR MIT, 0 dependency, host std) đã độc lập.

Consumer (7 cell: chrome, desktop, files, ocel, robot-dashboard, terminal, viui-demo) chủ yếu dùng `viui::theme`, `viui::surface` (+`components`), `viui::canvas::Color`, `viui::window_lifecycle`. Elm `run_app`/`WindowManager` gần như không được dùng. Vậy lõi cần giữ ổn định cho consumer là lớp vẽ pixel + theme, không phải event loop.

Test: 85 `#[test]` trong viui, chạy CI bằng `cargo test --manifest-path gui/Cargo.toml -p viui --target x86_64-unknown-linux-gnu` (`.github/workflows/ci.yml:2413`). Như vậy core đã build được trên host, nhưng vẫn kéo `ostd` theo.

## Kiến trúc đích

```mermaid
flowchart TD
  apps["Cellos apps (desktop, files, ocel, ...)"] --> cellos
  hostapp["App desktop/web"] --> desk
  cellos["viui-cellos: ViSurface, compositor IPC, wire input, appearance, WindowLifecycle"] --> core
  desk["viui-winit: winit 0.30 ApplicationHandler + softbuffer"] --> core
  embedded["(sau) viui-embedded: render theo dòng / DrawTarget"] --> core
  core["viui (no_std + alloc): layout, widgets, theme, Event, ViCanvas, linear raster, text"] --> fonts["viui-fonts (OFL)"]
  core --> macros["viui-macros → vi-compiler"]
  cellos --> ostd["ostd (MPL-2.0, syscalls)"]
```

Hợp đồng của core (phác thảo, tên theo code hiện có):
- `trait PixelTarget { fn pixels_mut(&mut self) -> &mut [u8]; fn stride(&self) -> usize; fn size(&self) -> (u32, u32); fn format(&self) -> PixelFormat; fn damage(&mut self, r: Rect); }`. `ViSurface` impl trait này trong `viui-cellos`; desktop impl nó bằng buffer `softbuffer`.
- `trait Platform { fn now_ms(&self) -> u64; fn clipboard(...)...; fn palette(&self) -> Palette; }`. Mô hình này lấy theo Slint: `create_window_adapter` + `duration_since_start` là tối thiểu ([Slint MCU docs](https://docs.rs/slint/latest/slint/docs/mcu/index.html)).
- Event loop **không** nằm trong core. Core chỉ có `ViApp::tick(events, dt) -> bool` + `render(&mut dyn PixelTarget)`. Mỗi adapter tự sở hữu loop: `sys_recv` trên Cellos, `ApplicationHandler` trên winit 0.30 ([winit ApplicationHandler](https://rust-windowing.github.io/winit/winit/application/trait.ApplicationHandler.html)), super-loop trên MCU. Đây là cách cả Slint ("drive the event loop yourself") và egui (`egui` không phụ thuộc platform, `egui-winit` dịch event, `eframe` giữ loop; [egui ARCHITECTURE.md](https://github.com/emilk/egui/blob/main/ARCHITECTURE.md)) làm.
- `run_app(...) -> !` trong `elm.rs` chuyển sang `viui-cellos::run_app`. Core chỉ giữ phần dựng layout/paint/dispatch của Elm.

Backend desktop: `softbuffer` ghi thẳng buffer CPU lên cửa sổ qua `raw-window-handle`, chạy trên Windows/macOS/X11/Wayland/Web ([softbuffer](https://docs.rs/softbuffer/latest/softbuffer)). Nó khớp với mô hình `FramebufferCanvas` hiện có, nên không cần GPU ở bước đầu. Pixel format của softbuffer là `0RGB u32`. Core hiện vẽ `Bgra8888` (`elm.rs:449`), nên adapter phải chuyển đổi hoặc core thêm format `Xrgb8888`.

Raster: giữ rasterizer `linear` hiện có, vì nó no_std, đã kiểm chứng trong lane và nhỏ. Thay sang `tiny-skia`/`vello_cpu` là quyết định riêng, không cần cho việc tách. iced đang chuyển từ tiny-skia sang vello_cpu nhưng còn lỗi parity ([iced#3306](https://github.com/iced-rs/iced/pull/3306), [iced#3554](https://github.com/iced-rs/iced/issues/3554)). Đây là `CONTESTED` cho production, đừng gộp vào việc tách.

## Thứ tự thực hiện

1. **Gom kiểu thuần vào core**, chưa đổi hành vi:
   - Chuyển `display::linear`, `font`, `font_atlas`, `typography` của `ostd` sang **crate riêng** (`viui-raster` + `viui-text`), không nhét vào `viui`. Lý do: 33 file ngoài viUI cũng dùng chúng. Compositor có 11 file (`window_decoration/*`, `render.rs`, `framebuffer.rs`); ngoài ra desktop, files, ocel, terminal, fb-console, tetris*, `libs/display-proto/src/icon.rs` và `scripts/phase04-gui-glyphs`. Compositor sẽ phụ thuộc thẳng crate mới.
   - Migrate mọi caller trong cùng một lượt, rồi xoá khỏi `ostd`, không để re-export lâu dài. `display-proto/src/icon.rs` cần xem kỹ: nếu protocol phụ thuộc raster thì phải tách phần icon ra.
   - Fonts thành `viui-fonts` (OFL tách license, giống `epaint_default_fonts`).
2. **Định nghĩa `PixelFormat`/`Rect`/`Palette`/`Event` trong core** và bỏ `display_proto`/`wire` khỏi `viui/Cargo.toml`. `theme/system.rs` nhận palette qua `Platform` thay vì `AppearancePalette`.
3. **Trait `PixelTarget`**, đổi `ViSurface` → `&mut dyn PixelTarget` ở `renderer.rs`, `executor.rs`, `surface.rs`, `components.rs`, `icons.rs`.
4. **Tạo `viui-cellos`**:
   - chuyển `elm::run_app`, `window::WindowManager`, `window_lifecycle`, `managed_surface`, `input_bridge` vào đây;
   - consumer đổi import `viui::window_lifecycle` → `viui_cellos::...`. Có 4 app: chrome, files, ocel, robot-dashboard.
   - Sau bước này `viui` không còn phụ thuộc `ostd`. Kiểm tra bằng `cargo tree -p viui`.
5. **Tạo `viui-winit`** (std, ngoài workspace no_std như `vi-compiler`): winit 0.30 + softbuffer, ví dụ `viui-demo` chạy trên Linux/Windows/macOS, và CI host chạy headless snapshot. Đây là bằng chứng cross-platform đầu tiên.
6. **Tách repo/xuất bản**:
   - Chuyển `viui`, `viui-fonts`, `viui-macros`, `vi-compiler`, `viui-build`, `viui-winit` ra repo riêng (hoặc giữ ở `gui/` nhưng không path-dep vào `../../../libs`).
   - Cellos dùng qua git/crates.io version pin; `viui-cellos` ở lại Cellos.
7. (Sau) Web qua softbuffer wasm; embedded render theo dòng; GPU qua `CommandExecutor`/`gles2` hoặc wgpu.

Mỗi bước phải giữ xanh: 85 test viui, lane `viui-managed-surface` (`ci.yml:2978`), Tier 3 Chrome x86 và desktop.

## Gotchas

- **License:**
  - viui khai MIT.
  - `ostd` là MPL-2.0. Code `linear`/`font_atlas`/`typography` chuyển sang crate MIT cần chủ sở hữu bản quyền đồng ý relicense; nếu không, crate đó giữ MPL-2.0. MPL là copyleft cấp file, vẫn dùng được trong lib độc lập nhưng ràng buộc người fork.
  - `display-proto` là MPL-2.0 AND Apache-2.0, `wire` là Apache-2.0. Sau bước 2 core không còn phụ thuộc hai crate này.
  - `viui-build`/`vi-compiler` là Apache-2.0 OR MIT. Nên thống nhất một license cho cả bộ.
- **`#![forbid(unsafe_code)]`** của core giữ được, vì winit/softbuffer có unsafe nằm trong crate của họ.
- **Pixel format:** Cellos dùng `Bgra8888`, softbuffer dùng `0RGB u32`, web/canvas dùng RGBA. Hoặc thêm format vào raster, hoặc adapter chuyển đổi (tốn 1 pass/frame).
- **DPI/scale factor:** core hiện tính theo pixel vật lý cố định (640×480, chrome 28px trong `elm.rs`). Desktop cần `scale_factor` từ winit, nên layout phải nhận scale.
- **Thời gian/animation:** `tick_with_dt` đã nhận dt. Chỉ cần nguồn thời gian từ `Platform`, không dùng tick hệ thống.
- **Global state:** `theme::system()`/`system_serial()` đọc atomic toàn cục do `appearance::note_frame` set. Trong core nên đổi thành giá trị inject, để nhiều cửa sổ/nhiều platform không đụng nhau.
- **Ba mô hình app song song:**
  - Elm `run_app`;
  - retained `ViApp`/`ViNode`;
  - immediate `surface::*` mà consumer thực dùng.
  - Tách lib độc lập mà công bố cả ba sẽ đóng băng nợ API. Nên chọn API công khai trước khi xuất bản crate.
- **`gles2` feature** đang là skeleton, chưa có ai dùng. Đừng xuất bản nó.
- **Rủi ro lane:** đổi `ViSurface` → trait đụng mọi app GUI. Phải chạy desktop/Chrome/Ocel lane sau bước 3–4.

## Quyết định cần owner

1. License đích cho bộ viUI độc lập: MIT/Apache dual (cần relicense phần code lấy từ ostd) hay giữ MPL-2.0.
2. Repo: tách repo riêng ngay hay để trong `gui/` đến khi API ổn định.
3. API công khai: giữ cả Elm + retained + surface, hay chỉ retained `ViApp` + `surface` (đúng với cách consumer đang dùng).
4. Có cần web/embedded ở đợt đầu không. Nếu không cần, chỉ làm desktop winit+softbuffer.

## Unresolved

- Chưa đo chi phí chuyển đổi pixel format/frame trên desktop.
- Codegen của `vi-compiler` sinh đường dẫn cứng `viui::canvas::Color`, `viui::signal`, `viui::node_widgets::*` (`gui/tools/vi-compiler/src/codegen.rs:146-242`). Phải giữ tên crate core là `viui` và giữ các module này, hoặc thêm tham số crate path cho codegen.
