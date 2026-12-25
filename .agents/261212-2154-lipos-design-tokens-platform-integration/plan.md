---
title: "Lipos design tokens + lipos-winit platform integration"
description: "Mở rộng Theme thành bộ design token (shape, metrics, state layer, focus, elevation) và cho lipos-winit đọc giao diện hệ thống (accent, contrast, motion, text scale, font, backdrop)."
status: completed
priority: P2
effort: 9d
branch: main (dxsl-org/lipos, ~/lipos); Cellos re-syncs gui/libs/lipos* at checkpoints
tags: [feature, frontend, refactor]
blockedBy: []
blocks: []
created: 2026-12-12
---

# Lipos design tokens + platform integration

## Overview

Bước 1 của lộ trình design system: mọi số đo hình dạng/kích thước mà widget Lipos đang hard-code
chuyển thành token đọc qua `cx.theme`, với giá trị mặc định cho ra **đúng từng pixel như hiện tại**.
Sau đó lipos-winit đọc cài đặt giao diện của OS (Windows / macOS / Linux) và đưa vào token.
Lớp `Look`/`DesignSystem` (bước 2) và giao thức compositor Cellos KHÔNG nằm trong plan này.

Codebase map: [Scout report](./scout-report.md).

## Phases

| Phase | Name | Status | Checkpoint | Effort |
|-------|------|--------|------------|--------|
| 1 | [Shape, state & focus tokens](./phase-01-shape-state-focus-tokens.md) | completed | | 1.5d |
| 2 | [Metric tokens + Kiosk touch sizing](./phase-02-metric-tokens.md) | completed | ✓ | 1d |
| 3 | [SystemAppearance in lipos core](./phase-03-system-appearance-core.md) | completed | | 1.5d |
| 4 | [lipos-winit appearance reader](./phase-04-winit-appearance-reader.md) | completed | ✓ | 2d |
| 5 | [System UI font](./phase-05-system-ui-font.md) | completed | ✓ | 1d |
| 6 | [Window backdrop (spike-gated)](./phase-06-window-backdrop.md) | completed | ✓ | 2d |

Slices: A = 1–2 (token, thuần `no_std`, đổi được độc lập), B = 3–4 (appearance từ OS),
C = 5 (font), D = 6 (Mica/Acrylic/vibrancy, có cổng go/no-go sau spike).

## Dependencies

- 2 ← 1 (dùng chung kiểu token và test ảnh chụp gallery).
- 3 ← 1 (accent override phải đi qua các token accent-family).
- 4 ← 3. 5 ← 3 (text scale). 6 ← 4 (cần biết OS có hỗ trợ backdrop không).
- Slice C và D độc lập với nhau, có thể làm song song sau phase 4.

## Global constraints

- `lipos`, `lipos-raster`, `lipos-text` giữ `no_std + alloc`; không phụ thuộc Cellos
  (`scripts/check-gui-boundary.py`).
- Mọi phase phải qua `~/lipos/scripts/check.sh` (rustfmt, clippy `-D warnings` host +
  riscv64 bare-metal, test, rustdoc `-D warnings`, `publish --dry-run`, MSRV 1.88).
- `#![deny(missing_docs)]`: mọi API public mới phải có doc.
- Phase 3 đổi API public (`set_system`) → bump `lipos` 0.3 → 0.4 cùng các crate lipos-*.

## Out of scope (plan riêng sau)

- Lớp `Look`/`DesignSystem` tách paint khỏi widget (bước 2).
- `AppearanceChanged` của compositor Cellos mang accent/contrast (đổi `display-proto`).
- Shell Cellos (compositor `window_decoration`, desktop, files, ocel, `lipos-cellos/chrome.rs`)
  tiếp tục dùng `CONTROL_RADIUS`/`PANEL_RADIUS`: compositor clip góc cửa sổ theo hằng số này.
- Menu native (`muda`), hộp thoại file (`rfd`), AccessKit: mỗi thứ cần API mới trong `lipos`.

## Repo workflow (đã xác minh)

- Code được sửa trong `~/lipos` (dxsl-org/lipos, nhánh `main`), giống hai plan
  `261211-2235-lipos-gpu-backend` và `261212-0628-lipos-cpu-smooth-rendering`. Đường dẫn
  `gui/libs/X` trong các phase tương ứng với `~/lipos/libs/X`.
- Gate mỗi phase: `~/lipos/scripts/check.sh`, `cargo deny --all-features check`, frame goldens chỉ
  ghi lại sau khi đã nhìn frame. Tại checkpoint: sync sang `cellos/gui/libs` rồi chạy gui fmt,
  riscv64 clippy, host tests, tier1 closure, `cargo metadata --locked`, `cargo deny check`.
- Không publish lên crates.io khi owner chưa đồng ý (bump 0.4 ở phase 3 chỉ đổi version trong repo).

## Order vs GPU plan

Làm plan này trước; `261211-2235-lipos-gpu-backend` tiếp tục tạm dừng. Phase 6 (backdrop) nên xét lại
cùng GPU plan, vì surface wgpu có chế độ alpha còn softbuffer 0.4 thì không.
