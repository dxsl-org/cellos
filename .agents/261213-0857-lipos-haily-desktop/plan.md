---
title: "Lipos for Haily: replace Tauri/WebView2"
description: "Close the gaps in /mnt/d/haily/docs/lipos-gui/requirements.md so haily-lipos can drop the resident WebView2"
status: pending
priority: P1
effort: ~105 dev-days (sum of phases); ~10-12w with 3 parallel tracks
branch: per phase, feat/<slug> in dxsl-org/lipos
tags: [lipos, text, desktop, haily]
blockedBy: []
blocks: []
created: 2026-12-13
---

# Lipos for Haily

Gap matrix and constraints: [scout-report](./scout-report.md). Each phase = one Lipos PR + Cellos sync.

## Decisions
- D1 Shaping: `rustybuzz` 0.20 (no_std, same `ttf-parser` 0.25.1 as ab_glyph); ab_glyph keeps rasterizing. UAX#14 via `unicode-linebreak`, graphemes/words via `unicode-segmentation`.
- D2 Fallback: lazy `FallbackSource` trait in `lipos-text`; host impl in `lipos-winit` via `fontdb` on all OSes; TTC face index.
- D3 Colour glyphs: CBDT/sbix PNG + COLR v0/v1 through ttf-parser, RGBA glyph cache, feature `color-glyphs`.
- D4 Markdown: extend the in-house parser (pulldown-cmark is std-only) with block source ranges + incremental reparse; pulldown-cmark as dev-only differential oracle.
- D5 Rich text: one shaped paragraph layout shared by `RichText`, `Markdown`, selection.
- D6 Lists: new keyed `MessageList` widget; `ListView`/`VirtualListView` stay.
- D7 Windows: `lipos_winit::Host` multi-window runner; window control via `Platform` default methods; Win11 snap via Win32 subclass in `lipos-winit`.
- D8 Webview: new crate `lipos-webview` (wry), always a separate top-level window.
- D9 GPU: wgpu *present* path first (feature `gpu`); a full wgpu `Canvas` is a later plan, gated on the 4K bench.

## Phases

| # | Phase | Req | Deps | Status | CP |
|---|---|---|---|---|---|
| 1 | [Headless PNG + harness input](./phase-01-headless-png-harness.md) | P2-15 | – | merged (PR #4) | |
| 2 | [OpenType shaping + line breaking](./phase-02-shaping-line-breaking.md) | P0-1 | 1 | merged (PR #7) | |
| 3 | [System font fallback](./phase-03-system-font-fallback.md) | P0-1 | 2 | merged (PR #8) | |
| 4 | [Colour emoji](./phase-04-colour-emoji.md) | P0-1 | 3 | merged (PR #9) | ✓ |
| 5 | [Paragraph layout + content font size](./phase-05-paragraph-layout.md) | P0-2, P1-11 | 2 | merged (PR #10) | |
| 6 | [Read-only selection + copy](./phase-06-readonly-selection.md) | P0-2 | 5 | merged (PR #12) | |
| 7 | [GFM parser + incremental append](./phase-07-gfm-parser-append.md) | P0-3 | – | merged (PR #5) | |
| 8 | [GFM rendering + highlighter hook](./phase-08-gfm-rendering.md) | P0-3 | 5, 7 | merged (PR #11) | ✓ |
| 9 | [Frame pipeline scoping](./phase-09-frame-pipeline-scoping.md) | P0-4 | 1 | merged (PR #13) | |
| 10 | [Bounded, coalescing channels](./phase-10-channels-backpressure.md) | P2-16 | – | merged (PR #17) | |
| 11 | [Keyed variable-height message list](./phase-11-message-list.md) | P0-4 | 9 | merged (PR #14) | ✓ |
| 12 | [Multi-window host + window control](./phase-12-multi-window-host.md) | P0-5 | – | merged (PR #6) | |
| 13 | [Frameless chrome + Win11 snap](./phase-13-frameless-chrome.md) | P0-5 | 12 | merged (PR #15; manual Win11 check pending) | |
| 14 | [OS services: dialogs, clipboard image, DnD, open](./phase-14-os-services.md) | P0-7 | 12 | merged (PR #16; manual desktop check pending) | ✓ |
| 15 | [Images: WebP/GIF, mipmaps, live textures](./phase-15-images-textures.md) | P0-6 | 1 | merged (PR #18) | |
| 16 | [Paint: radial gradient, layers, transforms](./phase-16-paint-transforms.md) | P1-9 | 1 | merged (PR #19) | |
| 17 | [Interaction: shortcuts, mnemonics, motion](./phase-17-interaction.md) | P1-10 | – | merged (PR #20) | ✓ |
| 18 | [Webview window (wry)](./phase-18-webview-window.md) | P0-8 | 12 | merged (PR #21) | ✓ |
| 19 | [GPU present](./phase-19-gpu-present.md) | P1-12 | 12 | merged (PR #22) | |
| 20 | [Platform parity: IME, Wayland, Intel mac](./phase-20-platform-parity.md) | P1-13 | 13, 14 | merged (PR #23) | ✓ |
| 21 | [AccessKit](./phase-21-accesskit.md) | P2-14 | 6, 11 | merged (PR #24) | ✓ |

## Order
Haily's critical path: 1 → 2 → 5 → 7 → 8 → 6 (chat readable + streamable), 9 → 11 (history), 12 → 13 → 14 (shell), then 15, 18. Tracks text (2–8), list (9–11), host (12–14) run in parallel; 16, 17, 19–21 after.

## Out of scope
Audio (`cpal`), porting Haily `src/lib/*.ts`, syntect itself (Haily supplies it through the hook), pdfium (daemon renders RGBA, Lipos shows it via phase 15).

## Licence note for Haily
`lipos-raster`/`lipos-text` are MPL-2.0 and fonts OFL; rustybuzz/fontdb/wry/rfd add MIT/Apache only (checked by `cargo deny` per phase).
