# Phase 07: Time — `Timer`, `animate`, `states` (checkpoint)

## Context Links
- [plan.md](plan.md) · `libs/lipos/src/{animation.rs,app_runner.rs}`

## Overview
Bring the Rust-only animation engine into `.lps`, and add timers and named visual states.

## Key Insights
- `Tween`, `AnimatedSignal` and `App::tick_with_dt` exist; `App::has_timers` lets adapters sleep when idle.
  Only the DSL surface and a general timer are missing.

## Requirements
- `Timer` element: `interval`, `running`, `repeat`, `triggered` handler; ticks through `App` so an idle app
  with no running timer still sleeps.
- `animate <property> { duration, easing }` for numeric, length and color properties.
- `states [ name when cond : { prop: value; … } ]` with optional transitions using `animate`.
- A `duration` type (`250ms`, `1s`) in expressions.
- Work from other threads: `app.channel(move |value: T| signal.set(value))` registers a UI-thread receiver
  (it may capture `Signal`s, which stay single-threaded) and returns a `Send + Clone` sender. `sender.send(T)`
  from any thread queues the value (`T: Send`), wakes the adapter (winit `EventLoopProxy`; a wake hook for
  other platforms), and the receiver runs at the next tick.

## Architecture
- `Timer` registers with the runner's timer list (same mechanism as animations); the runner reports the next
  deadline so adapters can sleep until then.
- `animate` lowers to an `AnimatedSignal` between the binding and the widget property.
- `states` lowers to computed bindings selecting values by the first true condition.

## Related Code Files
- `libs/lipos/src/{animation.rs,app_runner.rs}`, new `widgets/timer.rs`
- `libs/lipos-winit/src/app.rs` (sleep until next deadline)
- compiler: lexer (duration literal), `ty.rs`, `element.rs`, `widget_table.rs`

## Implementation Steps
1. Runner: next-deadline API; `Timer`.
2. `duration` type; `animate` lowering.
3. `states` lowering.
4. Docs, fixtures, AI kit entries.

## Todo List
- [x] next deadline + Timer (`App::next_deadline`, clocks registered while subscribing; lipos-winit sleeps until due)
- [x] duration + animate (`250ms`/`1s` ints; `Animated<T: Lerp>` + `Animate` node)
- [x] states (folded into conditional bindings)
- [x] `App::channel` (feature `std`, winit `EventLoopProxy` waker)
- [x] tests + docs (timer, animate tests, `motion.lps` + twin, diagnostics, spec merged)

## Success Criteria
- Unit tests: a 100 ms repeating timer fires 10 times over 1 s of ticks; a stopped timer lets `has_timers`
  turn false.
- Frame tests at fixed `dt` for an animated color and a state transition.
- Checkpoint (groups 1–3 done): `scripts/check.sh` green; example app uses every new feature.

## Risk Assessment
- Low–medium: timer drift on slow ticks — fire at most once per tick and document it (revised in phase 09: once per covered interval, cap 100).
- Rollback: revert (unpublished).

## Security Considerations
None.

## Next Steps
Phase 08 closes the AI kit; phase 09 validates by porting real apps; phase 10 releases.
