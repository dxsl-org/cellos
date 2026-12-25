---
phase: 10
title: "Bounded, coalescing channels"
status: completed
priority: P2
effort: "2d"
dependencies: []
tier: medium
checkpoint: false
---

# Phase 10: Bounded, coalescing channels

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) · [scout-report](./scout-report.md) (P2-16) · [CoreScout](./research/CoreScout.md) §P2-16 · [outline](./research/phase-outline.md) §10

## Overview
Give async producers (Haily daemon stream, tokio tasks) backpressure and coalescing so 1 000 ev/s never floods the loop or stretches a frame.

## Key Insights
- `channel::pair` (`libs/lipos/src/channel.rs:43`) wraps unbounded `mpsc::channel`; `Sender::send` (`:30-37`) calls the waker on **every** send.
- Inbox drains everything per tick (`app_runner.rs:366-367`); `receive` runs once per item.
- `App::channel` / `App::set_waker` in `app_input.rs:153-169`, feature `std`. winit waker = `EventLoopProxy::send_event` (`lipos-winit/src/app.rs:23`).

## Requirements
- Functional: wake once per frame (wake-pending flag reset at drain); `App::channel_bounded(cap, receive)` with `try_send -> Result<(), TrySendError<T>>` (`Full`/`Disconnected`); `App::channel_batch(receive: FnMut(Vec<T>))`; `App::latest<T>(receive)` single overwrite slot; per-tick drain cap (default e.g. 256) with remainder carried and a self-wake.
- Non-functional: std-only (feature `std`); no new deps; existing `App::channel` semantics kept (now coalesced wake).

## Architecture
- Shared core: `Arc<Shared<T>> { queue: Mutex<VecDeque<T>>, cap: Option<usize>, wake_pending: AtomicBool }`. `send`: push, then `if !wake_pending.swap(true) { wake() }`. Inbox: clear flag **before** draining (no lost wake), pop up to cap, if items remain re-set flag + wake.
- `Latest<T>`: `Mutex<Option<T>>`, `set` overwrites; inbox `take`s.
- Batch: inbox drains into `Vec<T>` (reused capacity) and calls receive once.
- `App::channel` reimplemented on Shared with cap `None` (replaces mpsc).

## Assumptions
- **Claim:** `Inbox = Box<dyn FnMut() -> bool>` can signal "more pending" via the waker rather than a new return type. **Confidence:** high. **How to verify:** read `channel.rs:40`, `app_runner.rs:366`.
- **Claim:** only one in-tree caller (`examples/src/apps.rs:82`). **Confidence:** high. **How to verify:** `rg "\.channel\(" libs`.
- **Claim:** tokio as dev-dependency of lipos-winit passes `cargo deny` (MIT). **Confidence:** high. **How to verify:** `cargo deny --all-features check`.

## Related Code Files
- Modify: `libs/lipos/src/channel.rs`, `app_input.rs`, `app_runner.rs` (drain cap), `lib.rs` (exports), `CHANGELOG.md`
- Create: `libs/lipos/src/channel_tests.rs`, `libs/lipos-winit/examples/tokio_events.rs`
- Modify: `libs/lipos-winit/Cargo.toml` (dev-dep tokio, rt + time)

## Implementation Steps
1. Shared queue + wake-pending flag; port `App::channel` onto it.
2. `channel_bounded` + `try_send`/`TrySendError`; `channel_batch`; `latest`.
3. Drain cap per tick, carry-over + rewake.
4. Tests (std) in `channel_tests.rs`.
5. `tokio_events.rs`: producer 1 000 ev/s, UI shows count + queue length; doc section in `channel.rs` module docs.

## Todo List
- [x] shared queue + coalesced wake (`channel.rs` Shared{Mutex<VecDeque>, wake_pending, closed})
- [x] bounded / batch / latest (`app_channels.rs`)
- [x] drain cap (`channel::DRAIN_CAP` = 256, carry-over + self-wake)
- [x] tests (9 in `channel_tests.rs`) + example `tokio_events` (CI `--smoke` on 3 OS) + module docs
- [x] PR #17 (merged 14894b3; CI `tokio_events --smoke` printed `received 1000` on Linux, Windows, macOS), Cellos sync (gui 8581523)

## Success Criteria
- `cargo test -p lipos --features std channel_` passes: `channel_wakes_once_per_frame` (10 000 sends between ticks ⇒ 1 waker call), `channel_bounded_reports_full`, `channel_batch_delivers_vec_once`, `latest_keeps_last_value`, `drain_cap_carries_rest_and_rewakes`, `thousand_events_per_sec_queue_bounded` (producer thread 1 000/s for 1 s, ticks at 60 Hz, max queue ≤ cap).
- `cargo run -p lipos-winit --example tokio_events` runs, idle CPU after producer stops ≈ 0 (no continuous redraw).
- `cargo deny --all-features check` clean; `cargo build -p lipos --no-default-features --target riscv64gc-unknown-none-elf`.

## Risk Assessment
- Lost wake race (flag cleared after drain): mitigated by clearing before drain; covered by test.
- Rollback: revert PR; additive API (`Sender` unchanged), no Cellos API break.

## Security Considerations
Bounded queues prevent memory exhaustion from a misbehaving producer; unbounded `channel` documented as such.

## Next Steps
Haily streaming uses `channel_batch` for tokens, `latest` for status; phase 14 dialogs deliver via `App::channel`.

## Deviation Log
- Drain cap is a crate constant (`channel::DRAIN_CAP`), not configurable per App (YAGNI); `lipos::channel` made public for it and `TrySendError`.
- `Sender::send` on a full bounded channel returns `false` and drops the value; `try_send` gives it back. `Sender::len`/`is_empty` added (example shows queue length).
- Batch receiver gets an owned `Vec` (capacity cannot be reused across ticks once handed over).
- Review (reviewer, verdict correct): 3 minor fixed — `closed` checked under the queue lock (no push after close), tokio_events completion sent in-band (`None` on the batch channel) instead of a 100 ms sleep, bounded-queue test asserts back-offs happened; plus `Display`/`Error` for `TrySendError`, `set_waker` doc on first tick.

## Evidence
- `cargo test -p lipos --features std --lib channel`: 9 passed (wakes once per frame: 10 000 sends ⇒ 1 wake; bounded Full; batch once; latest; drain cap carry + rewake; receiver re-send; disconnect; 1 000 ev/s bounded with back-off; error display).

