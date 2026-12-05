// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// Cell Linking Exception: see LICENSE-EXCEPTION for permission to ship
// proprietary Cells that link against this crate.

// Disable `no_std` when running the test harness so `#[test]` can link (same
// pattern as `libs/abi/src/lib.rs`). Normal `riscv64gc-unknown-none-elf` builds
// keep `no_std`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]
// The SDK's weak default for the Cell's exported syscall allowlist
// (`ipc::__vicell_syscall_allowlist`); a Cell's own declaration overrides it.
#![feature(linkage)]

extern crate alloc;

// ostd - Cellos Standard Library for Cells

/// Cellos' error and result types, used throughout ostd's public API and prelude.
pub use types::{ViError, ViResult};

/// `app_entry!` expands to the manifest macro through this path, so a Cell that
/// only calls `ostd::app_entry!` needs no direct `abi` dependency.
#[doc(hidden)]
pub use abi::declare_manifest as __declare_manifest;

/// Runtime capability delegation handles — [`CapHandle`] for supervisor cells.
pub mod cap;
pub use cap::CapHandle;

// Re-export alloc types
pub use alloc::boxed;
pub use alloc::string;
pub use alloc::vec;

/// Result type used throughout Cellos.
pub type Result<T, E = ViError> = core::result::Result<T, E>;

/// `no_std` hash collections (HashMap, HashSet via hashbrown).
pub mod collections;
/// Re-export `embedded-io` so cells can implement ecosystem traits without a direct dep.
pub use embedded_io;
/// Re-export `heapless` for stack-allocated, fixed-capacity collections in Cells.
/// Use `ostd::heapless::Vec<T, N>`, `heapless::String<N>`, etc.
/// `heapless::mpmc::Queue` requires the `critical-section-impl` feature enabled in the kernel.
pub use heapless;
/// Command-line argument helpers — [`args()`] and [`check_help()`] for Cell entry points.
pub mod args;
pub use args::args;
pub use args::check_help;
pub use args::set_spawn_argv;
/// Canonical immutable child invocation context.
pub mod child_context;
/// `cell_main!` — the `#[no_mangle]` entry point, F1-compatible.
pub mod entry;
/// Typed linear Grant handles for zero-copy shared memory (Singularity exchange-heap pattern).
pub mod grant;
/// Typed request/reply IPC helpers (Spec 17 — masked recv, fail-loud errors).
pub mod ipc;
pub mod mmio;
/// Zero-trap fastpath SPSC ring channel for SAS inter-cell communication.
pub mod ring_channel;
/// Authenticated generation-bound streams and prepared child publication.
pub mod session;
pub mod startup;
pub mod sync;
pub mod syscall;
/// VMM syscall wrappers (220-227) for `HypervisorCap` cells.
pub mod vmm;

/// The cell's global allocator (bare-metal builds only).
pub mod heap;
/// Preemption-safe lock around the free list; host-tested on its own.
#[cfg(any(test, target_os = "none"))]
#[path = "locked-heap.rs"]
mod locked_heap;

/// I/O traits and functions.
pub mod io;

/// Filesystem.
pub mod fs;

/// Shared readline / REPL state machine (used by Shell).
pub mod repl;

pub mod prelude;

/// Executor
pub mod executor;

/// TLS 1.3 client helpers for app cells.
pub mod tls;

/// Platform mtime frequency: ticks per millisecond at the assumed 10 MHz mtime clock.
///
/// Matches `hal::arch::riscv::common::timer::TICKS_PER_10MS / 10`.
/// Override at build time for boards with a different mtime frequency.
pub const MTIME_TICKS_PER_MS: u64 = 10_000;

/// App-side display helpers (ViSurface, wait_for_compositor). Feature `display`.
#[cfg(feature = "display")]
pub mod display;

/// Bitmap font renderer — `draw_text` for ASCII output on any pixel buffer.
/// Feature `display`.
#[cfg(feature = "display")]
pub mod font;

/// On-demand outline rasterization and cached grayscale glyph bitmaps.
/// Feature `fonts`.
#[cfg(feature = "fonts")]
pub mod font_atlas;

/// Bundled GUI/terminal fonts and measured, Unicode-normalized text drawing.
/// Feature `fonts`.
#[cfg(feature = "fonts")]
pub mod typography;

/// Typed outcome of one request/reply exchange: reply, refused, or uncertain.
pub mod call_outcome;

/// Service discovery helpers (lookup / register well-known services).
pub mod service;

/// User-visible operating-system and architecture metadata.
pub mod system_info;

/// Hot-migration helpers — [`stash`][hotswap::stash] / [`restore`][hotswap::restore] /
/// [`clear`][hotswap::clear] wrappers and the [`ViStateTransfer`][hotswap::ViStateTransfer]
/// opt-in trait for cells that serialize state across a live hot-swap.
pub mod hotswap;

/// Generic input event client — focus registration and event polling for any Cell.
pub mod input;

/// App SDK — structured IPC event loop for Cell applications.
pub mod app;

/// Typed local/remote endpoint descriptors with explicit locality.
pub mod cluster_endpoint;

/// Actor runtime — typed mailbox loop (`implements Actor`) plus a supervisor
/// [`actor::Tree`] with restart policy, intensity, backoff, and strategies.
/// See ADR-0021; userspace-only, no ABI change.
pub mod actor;

/// DMA buffer helpers for Tier-1 Driver Cells (contiguous allocation + IOMMU authorisation).
pub mod dma;

/// Ergonomic service client facades — `VfsClient`, `NetClient`, `InputClient`.
pub mod clients;

/// Cell runtime — `CellRuntime` builder and the `app_entry!` macro.
pub mod runtime;

/// JSON codec (`feature = "json"`) — re-export of `http_core::json`
/// (`from_slice`, `to_vec`, `Value`, `get_str`, …). Opt-in: non-networked cells
/// pay zero binary cost because `serde_json` is only linked under this feature.
#[cfg(feature = "json")]
pub mod json {
    pub use http_core::json::*;
}

/// HTTP/1.1 client (`feature = "http"`) — `HttpClient`, `TlsStream`, plus the
/// re-exported `http_core` protocol items (`RequestBuilder`, `BodyReader`,
/// `parse_response_headers`, `ParsedHeaders`, `Framing`, `HttpError`).
/// Opt-in: `httparse`/`serde_json` are only linked under this feature.
#[cfg(feature = "http")]
pub mod http;

/// Task spawning and yielding — [`task::spawn`] runs a closure on a second
/// thread of the same Cell (same CellId, capabilities, syscall allowlist).
pub mod task;

/// Convenience entry-point macro for App SDK cells.
///
/// Wraps a handler function in a `main()` body that creates an [`app::AppContext`]
/// and calls `run()`. Eliminates boilerplate for cells that only need the typed
/// event loop.
///
/// # Usage
/// ```no_run
/// use ostd::app::{AppContext, AppEvent};
///
/// fn my_handler(_ctx: &mut AppContext, ev: AppEvent) {
///     if let AppEvent::RawMessage { .. } = ev { /* ... */ }
/// }
///
/// ostd::run_app!(my_handler);
/// ```
#[macro_export]
macro_rules! run_app {
    ($handler:expr) => {
        // The attribute belongs to the bare-metal target only: a hosted test
        // build must get libtest's entry, not this one (see ostd::cell_main!).
        #[cfg_attr(not(any(test, unix, windows, target_family = "wasm")), no_mangle)]
        pub fn main() {
            // run_with_lifecycle (not run) so AppEvent::Init fires once before the
            // first sys_recv — Driver Cells (virtio-net/gpu, nvme, e1000) do all
            // device probing + service registration in their Init arm. Matches the
            // app_entry! contract and the documented run_app! behavior.
            $crate::app::AppContext::new().run_with_lifecycle($handler);
        }
    };
}
