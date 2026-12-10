// SPDX-License-Identifier: MPL-2.0

//! Generic input event client for any Cell.
//!
//! Provides focus registration and non-blocking event polling without any
//! dependency on `gui/libs/lipos`. Lipos apps should use `lipos_cellos::input`
//! which wraps this module and converts events to `lipos::event::Event`.
//!
//! # Usage
//! ```no_run
//! use ostd::input::{request_focus, poll_events, InputEvent};
//!
//! // Once at startup:
//! while !request_focus() { ostd::task::yield_now(); }
//!
//! // Every tick:
//! for ev in poll_events(32) {
//!     if let InputEvent::Key(k) = ev { /* handle key */ }
//! }
//! ```

extern crate alloc;
use crate::service::provider_tid;
use alloc::vec::Vec;

// Re-export wire::input types so consumers can use `ostd::input::KeyState` etc.
pub use wire::input::{InputEvent, KeyEvent, KeyState, KeySym, Modifiers, MouseButton};

use crate::ipc::post;
use crate::syscall::{sys_try_recv, SyscallResult};
use abi::syscall::service;
use wire::{
    input::{decode_event, INPUT_EVENT_OPCODE},
    ipc::{InputRequest, IPC_BUF_SIZE},
};

/// Register this cell as the keyboard/mouse focus recipient.
///
/// Sends `InputRequest::SetFocus` to the input service. The service uses the
/// kernel-verified IPC sender TID — the `cell_tid` field is ignored, preventing
/// TID impersonation.
///
/// While a compositor is (or has been) running, this claims only the serial
/// console: physical keyboard focus belongs to the compositor, which forwards
/// keys to the window the user selected. Windowed apps receive those keys from
/// the compositor through [`poll_events`].
///
/// SetFocus is posted without waiting: focus is granted atomically when the input
/// service receives the message. No reply is sent or awaited — a blocking reply
/// caused a scheduling race where input service ran before the caller entered
/// sys_recv, leaving a dangling send that blocked for the full watchdog interval
/// (G18 fix).
///
/// Returns `true` when the request is queued. Returns `false` when the input
/// service is not yet registered (boot race), is gone, or its mailbox is full.
pub fn request_focus() -> bool {
    let Some(input_tid) = provider_tid(service::INPUT) else {
        return false;
    };

    let mut req_buf = [0u8; IPC_BUF_SIZE];
    let req = InputRequest::SetFocus { cell_tid: 0 };
    let Ok(encoded) = wire::ipc::encode(&req, &mut req_buf) else {
        return false;
    };

    post(input_tid, encoded).is_ok()
}

/// Release keyboard/mouse focus from this cell.
///
/// Sends `InputRequest::ClearFocus` to the input service. The service clears
/// focus only if the sender is currently the focused cell (kernel-verified TID).
/// No-op if the input service is not registered or the post is undeliverable.
///
/// ClearFocus is posted without waiting (same rationale as SetFocus). Call this before
/// blocking in `sys_wait` for a child cell, then re-request focus afterwards.
pub fn release_focus() {
    let Some(input_tid) = provider_tid(service::INPUT) else {
        return;
    };
    let mut req_buf = [0u8; IPC_BUF_SIZE];
    let req = InputRequest::ClearFocus { cell_tid: 0 };
    let Ok(encoded) = wire::ipc::encode(&req, &mut req_buf) else {
        return;
    };
    let _ = post(input_tid, encoded);
}

/// Drain any pending IPC messages sent by the input service to this cell.
///
/// Shell reads UART via `sys_read(0)` (ring buffer) and also registers focus
/// with the input service (for VirtIO keyboard). The same keystroke arrives via
/// BOTH paths, so the input-service copy of a line already read from UART stays
/// queued here. Call this before `release_focus()` in `spawn_external` to
/// discard those duplicates (`sys_try_recv(input_tid)`). Neither side parks on
/// the other: the input service delivers with a non-parking send and focus
/// changes are posted.
pub fn drain_pending_input_events() {
    let Some(input_tid) = provider_tid(service::INPUT) else {
        return;
    };
    let mut buf = [0u8; IPC_BUF_SIZE];
    // mask=input_tid: only drain messages from the input service (not from
    // other cells that may have sent to us).  Loop until queue empty (Ok(0)).
    for _ in 0..32 {
        match sys_try_recv(input_tid, &mut buf) {
            SyscallResult::Ok(0) => break,
            SyscallResult::Ok(_) => {}
            SyscallResult::Err(_) => break,
        }
    }
}

/// Non-blocking drain of pending input events (up to `max` events).
///
/// Input-service events originate from direct keyboard focus. Compositor events
/// originate from the selected interactive surface after trusted hit-testing,
/// so they may include both pointer input and forwarded keyboard input.
/// Lifecycle frames from the compositor are retained for
/// `ostd::display::poll_surface_events` (feature `display`; without it the
/// compositor is not polled) instead of being discarded. Messages
/// from all other senders remain queued for their owning protocol.
pub fn poll_events(max: usize) -> Vec<InputEvent> {
    let input_tid = provider_tid(service::INPUT);
    let compositor_tid = compositor_tid();
    if input_tid.is_none() && compositor_tid.is_none() {
        return Vec::new();
    }

    let mut events = Vec::with_capacity(max.min(16));
    for _ in 0..max {
        if let Some(event) = take_forwarded_input_event() {
            events.push(event);
            continue;
        }

        let (input_received, input_event) =
            input_tid.map(try_receive_event).unwrap_or((false, None));
        if let Some(event) = input_event {
            events.push(event);
        }
        if events.len() == max {
            break;
        }

        let compositor_received = compositor_tid
            .filter(|tid| Some(*tid) != input_tid)
            .map(drain_compositor_once)
            .unwrap_or(false);
        if let Some(event) = take_forwarded_input_event() {
            events.push(event);
        }
        if events.len() == max || (!input_received && !compositor_received) {
            break;
        }
    }
    events
}

/// The compositor routes input to a surface owner only in a `display` build.
#[cfg(feature = "display")]
fn compositor_tid() -> Option<usize> {
    provider_tid(service::COMPOSITOR)
}

#[cfg(not(feature = "display"))]
fn compositor_tid() -> Option<usize> {
    None
}

#[cfg(feature = "display")]
use crate::display::{drain_compositor_once, take_forwarded_input_event};

#[cfg(not(feature = "display"))]
fn take_forwarded_input_event() -> Option<InputEvent> {
    None
}

#[cfg(not(feature = "display"))]
fn drain_compositor_once(_compositor_tid: usize) -> bool {
    false
}

fn try_receive_event(source_tid: usize) -> (bool, Option<InputEvent>) {
    let mut buf = [0u8; 65];
    match sys_try_recv(source_tid, &mut buf) {
        SyscallResult::Ok(0) => (false, None),
        SyscallResult::Ok(sender) if sender == source_tid => (true, parse_frame(&buf)),
        SyscallResult::Ok(_) => (true, None),
        SyscallResult::Err(_) => (false, None),
    }
}

/// Decode an IPC input event frame from the input service or compositor.
///
/// Returns `None` for messages with a wrong opcode or unsupported discriminant.
/// Exposed as `pub(crate)` so `ostd::app` can reuse it without re-exporting.
pub(crate) fn parse_frame(buf: &[u8]) -> Option<InputEvent> {
    if buf.len() < 2 || buf[0] != INPUT_EVENT_OPCODE {
        return None;
    }
    decode_event(&buf[1..])
}
