# Spec delta 07: timers, animations, states, work from other threads

Status: **implemented with the recommended options; owner review at the pre-release review** (owner
instruction 2026-12-11). Target: `lipos`, `lipos-winit`, `docs/lps-language.md`.

## 1. Rust API
- **Clocks.** Anything that changes with time is a clock the app advances each tick. A node registers its
  clocks while it subscribes (`DirtyRegion::add_clock`, crate-internal), so clocks of nodes that leave the tree
  stop. `App::has_timers()` counts them; new `App::next_deadline() -> Option<u32>` (milliseconds until a clock
  needs a tick; `Some(0)`: every frame, for a running animation; `None`: nothing pending) lets an adapter
  sleep. `lipos-winit` waits until that deadline.
- **`Timer`** (`lipos::widgets::Timer`, a node that takes no space): `Timer::new(interval_ms)`
  (`impl Into<Value<i32>>`), `.running(impl Into<Value<bool>>)` (default `true`), `.repeat(bool)` (default
  `true`; `false` fires once and then sets `running` to `false`), `.on_triggered(Fn())`. A slow tick fires it
  at most once. **Revised in [spec delta 08–09](spec-delta-08-09.md) #9:** once per covered interval, at most 100.
- **`Animated<T>`** (`lipos::animation`, `T: Lerp`: `f32`, `Color`): `Animated::new(target: impl
  Into<Value<T>>, duration_ms, easing: fn(f32) -> f32)`; its `.signal()` follows `target`, tweening from the
  value it shows to each new target. `Animate::new(child).with(&animated)` (a node) runs it while the child
  is in the tree. Existing `AnimatedSignal`, `Tween` and `App::add_animation` stay.
- **Work from other threads** (feature `std`, enabled by `lipos-winit`): `App::channel(move |value: T| …)`
  registers a receiver run on the UI thread at the next tick and returns `Sender<T>` (`Clone + Send` for
  `T: Send`); `sender.send(value)` queues it and wakes the adapter (`App::set_waker`, installed by
  `lipos-winit` through an `EventLoopProxy`).

## 2. Language
- **Durations.** `250ms`, `1s`, `0.5s` are ints of milliseconds; `property <duration> d: 1s;` is an int
  property.
- **`Timer { interval: 250ms; running: on; repeat: true; triggered => { … } }`**: takes no space in its
  container.
- **`animate p { duration: 200ms; easing: ease_out; }`** inside an element: the element's binding of `p`
  (a value property of type float, length, color, or a brush given as a color) moves to each new value over
  `duration` (`easing`: `linear`, `ease_in`, `ease_out`, `ease_in_out`; default `ease_in_out`). Lowers to an
  `Animated` and an `Animate` wrapper.
- **`states { name when cond { p: v; … } … }`** inside an element: while `cond` holds (the first true one
  wins) the listed properties of the element take the state's values; otherwise their own bindings.
  Lowers to one conditional binding per property (`cond1 ? v1 : cond2 ? v2 : base`); every property a state
  sets needs its own binding too. With `animate p`, state changes animate.

## 3. Options chosen (owner to confirm)
1. Durations are ints of milliseconds, not a separate type: they mix with int arithmetic directly.
2. `states` and `animate` apply to the element they are written in (Slint can target other elements by id);
   a state that changes several elements is written in each.
3. `App::channel` needs `std` (a `no_std` target has no threads); the feature is off by default.
4. Animations and timers live in the tree (`Animate`, `Timer` nodes), so the generated code never needs the
   `App`.
