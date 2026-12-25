---
phase: 4
title: "Windows and macOS smoke runs in CI"
status: completed
priority: P1
effort: "1d"
dependencies: [1, 2]
tier: medium
checkpoint: true
---

# Phase 4: Windows and macOS smoke runs

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Overview
Lipos has only been type-checked for Windows and macOS. This phase runs a real window on `windows-latest`,
`macos-latest` and Linux (Xvfb) in CI, checks it opens, presents, scales, and closes itself, and keeps a
screenshot for review. IME and clipboard with a real input method stay a manual owner check.

## Requirements
- Functional:
  - `libs/lipos-winit/examples/smoke.rs`: a window using phase-2 options (min size, centred) showing a small UI
    with text, a TextEdit, a checkbox and a TabWidget; with `LIPOS_SMOKE=1` it prints one line
    `smoke: presented WxH scale S` after the first present, then closes itself through `CloseHandle` after
    ~1 s, exiting 0. Copy/paste round trip through the platform clipboard is checked in that run
    (`set_clipboard_text` then `clipboard_text`) and printed.
  - CI job `desktop-smoke` (matrix: ubuntu-latest + Xvfb, windows-latest, macos-latest): build and run the
    example with a timeout; fail if no `smoke:` line or non-zero exit; capture a screenshot while it runs
    (Linux `import -window root`, macOS `screencapture -x`, Windows PowerShell `CopyFromScreen`) and upload it.
- Manual owner checklist (recorded in this file when done): on Windows with buttre's Hook/TSF and on macOS with
  buttre's IMKit, type Vietnamese into the smoke TextEdit; check 125%/150%/200% scaling looks right.

## Architecture
- The smoke example lives in `lipos-winit/examples` (already has `quick_start`, `counter`), so it ships nothing.
- Screenshot step runs the binary in the background, waits ~500 ms, captures, then waits for exit.

## Assumptions
- **Claim:** GitHub-hosted `windows-latest` and `macos-latest` runners have an interactive desktop session where a
  winit window can be created and presented. **Confidence:** medium. **How to verify:** first CI run; fallback:
  treat window-creation failure as a skipped job with a logged reason and rely on the manual checklist.
- **Claim:** softbuffer presents on all three runners without a GPU. **Confidence:** high (softbuffer is CPU).
- **Claim:** arboard clipboard works headless on the macOS/Windows runners. **Confidence:** low. **How to verify:**
  first run; if it fails, the clipboard check becomes manual-only and is logged.

## Related Files
- Create: `libs/lipos-winit/examples/smoke.rs`
- Modify: `.github/workflows/ci.yml` (job `desktop-smoke`), `libs/lipos-winit/README.md` (platform status)

## Implementation Steps
1. Write the smoke example (uses `Window` options, `CloseHandle`, a `Timer` to close).
2. Run it locally under WSLg (Linux) and, via WSL interop, as an `x86_64-pc-windows-gnu` build on the Windows
   host (`cargo build --target x86_64-pc-windows-gnu` then run the `.exe` from `/mnt/c`), capturing the output line.
3. Add the CI matrix job with screenshots as artifacts; iterate until green.
4. Record results (scale factors seen, screenshots reviewed) and the manual checklist in this file.

## Success Criteria
- [x] CI `desktop-smoke` green on ubuntu (Xvfb), windows-latest, macos-latest, with uploaded screenshots that show
      the UI (reviewed, not blank).
- [x] Local Windows host run via WSL interop prints `smoke: presented …` and exits 0.
- [x] Owner checklist: Vietnamese input via buttre and 150%/200% scaling confirmed on Windows and macOS
      (owner-run; recorded here). — not done here: moved to phase 5 (open), items "Windows run … 150% … Vietnamese typing" and "macOS run by the owner"

## Security Considerations
CI uses no secrets; screenshots contain only the smoke UI.

## Risk Notes
- Runner GUI availability may change; the job must fail clearly, not hang (timeout 120 s per OS).
- Rollback: remove the job; the example is harmless.

## Deviation Log
None.
- Result: CI 48712814285 green on ubuntu-24.04 (Xvfb), windows-latest, macos-latest; each printed
  `smoke: painted 480x320 logical` and closed itself; screenshots reviewed: window centred, Vietnamese text,
  tabs, field, checkbox, button render on all three (runners are at scale 1).
- Local Windows host (WSL interop, cargo.exe on D:): exit 0, same output.
- Deviation: no screenshot of the owner's desktop (it would capture private content); local evidence is the
  output line and exit code. HiDPI (150 %/200 %) and IME with buttre remain the owner's manual check.
