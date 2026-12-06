// SPDX-License-Identifier: MIT
//! Ocel's opt-in Tier 2 script engine: vendored QuickJS.
//!
//! Same cell contract as `gui/cells/services/ocel-js` — it parks on IPC, registers
//! nothing itself (`init` registers `service::OCEL_JS` for whichever engine
//! cell the image ships), and answers `OcelJsRequest` frames with batched
//! `DomMutation`s. The difference is the engine behind the trait: real
//! JavaScript (control flow, functions, closures, the standard library, regexp
//! and Unicode tables) instead of `ocel-js`'s line-oriented statement matcher.
//!
//! It is a **sibling** of `ocel-js`, not a replacement: an image ships one or
//! the other, `init` prefers this one when present, and the viewer's lookup of
//! `service::OCEL_JS` cannot tell which engine answered except by the identity
//! line this cell prints at start-up.

#![no_std]
#![cfg_attr(not(test), no_main)]

extern crate alloc;
extern crate ostd;
extern crate posix_shim;
#[cfg(test)]
extern crate std;

#[cfg(not(qjs_c_unavailable))]
use dom_arena::{ipc::JsServiceSession, JsContext, JsEngine, OcelJsRequest, OCEL_JS_IPC_BUF_SIZE};
#[cfg(not(qjs_c_unavailable))]
use ostd::syscall::{sys_recv, sys_yield, SyscallResult};

abi::declare_manifest!(
    block_io = false,
    network = false,
    spawn = false,
    tier = abi::manifest::PROTECTION_CLASS_UNTRUSTED
);
abi::declare_syscalls![Log, Recv, Send, SendGather, TryRecv, GetTime];

// Cell heap includes QuickJS's 20 MiB accounted heap (`MAX_HEAP_BYTES`), Rust
// transfer buffers, snapshot source and allocator overhead in the 4 MiB above it.
#[cfg(all(not(qjs_c_unavailable), target_os = "none"))]
ostd::declare_custom_heap!(24 * 1024 * 1024);

#[cfg(not(qjs_c_unavailable))]
mod engine;
#[cfg(not(qjs_c_unavailable))]
mod ffi;
#[cfg(not(qjs_c_unavailable))]
mod float_abi;
#[cfg(not(qjs_c_unavailable))]
mod native_layout;

#[cfg(all(not(qjs_c_unavailable), not(test)))]
ostd::cell_main!(cell_main);

/// Stub entry point for targets the engine cannot be built for (see build.rs):
/// the cell still links, and says why it has no engine.
#[cfg(all(qjs_c_unavailable, not(test)))]
#[no_mangle]
extern "C" fn main() -> usize {
    ostd::io::println(
        "[ocel-quickjs] engine unavailable: this target has no Tier-A C ABI or no ELF C compiler.",
    );
    1
}

#[cfg(all(not(qjs_c_unavailable), not(test)))]
fn cell_main() {
    #[cfg(target_os = "none")]
    init_custom_heap();
    // `[ocel-quickjs] quickjs <version>` is the lanes' runtime-created marker.
    ostd::io::print("[ocel-quickjs] ");
    ostd::io::print(&engine::engine_identity());
    ostd::io::println(" engine ready (Tier 2)");

    let mut engine = engine::QuickJsEngine::new();
    let mut ctx = engine.create_context();

    // Start-up self-check: one evaluation that exercises the parts of the
    // engine a stub cannot fake — statement control flow, closures, a Unicode
    // regexp (libregexp/libunicode tables), `Array.prototype.map`, and number
    // formatting. Its exact output is the marker the QEMU lane asserts, so a
    // build that compiles but cannot execute is caught before any document.
    const SELF_CHECK: &str = r#"(function () {
        var sum = 0;
        for (var i = 1; i <= 10; i++) { sum += i; }
        var doubled = [1, 2, 3].map(function (x) { return x * 2; }).join(",");
        var accent = /^[\u00e1\u00e9]+$/.test("\u00e1\u00e9\u00e1");
        return sum + ":" + doubled + ":" + (accent ? "accent" : "no-accent") + ":" + (0.1 + 0.2).toFixed(2);
    })()"#;
    match ctx.eval(SELF_CHECK) {
        Ok(result) => {
            ostd::io::print("[ocel-quickjs] self-check ");
            ostd::io::println(&result);
        }
        Err(e) => {
            ostd::io::print("[ocel-quickjs] self-check FAILED: ");
            ostd::io::println(&e.message);
        }
    }
    for line in ctx.take_logs() {
        ostd::io::println(&line);
    }
    ctx.reset();

    let mut recv_buf = [0u8; OCEL_JS_IPC_BUF_SIZE];
    let mut send_buf = [0u8; OCEL_JS_IPC_BUF_SIZE];
    let mut session = JsServiceSession::default();

    loop {
        match sys_recv(0, &mut recv_buf) {
            SyscallResult::Ok(caller_tid) if caller_tid > 0 => {
                let operation = ostd::ipc::current();
                native_layout::set_reply_operation(operation);
                let mut context = None;
                let response = match postcard::from_bytes::<OcelJsRequest>(&recv_buf) {
                    Ok(request) => {
                        context = match &request {
                            OcelJsRequest::OpenContext { context }
                            | OcelJsRequest::CloseContext { context }
                            | OcelJsRequest::Begin { context, .. }
                            | OcelJsRequest::Chunk { context, .. }
                            | OcelJsRequest::Commit { context }
                            | OcelJsRequest::ReadResponse { context, .. }
                            | OcelJsRequest::ReadLayoutQuery { context, .. }
                            | OcelJsRequest::LayoutResumeBegin { context, .. }
                            | OcelJsRequest::LayoutResumeChunk { context, .. }
                            | OcelJsRequest::LayoutResumeCommit { context, .. } => Some(*context),
                            OcelJsRequest::Ping => None,
                        };
                        ctx.begin_native_call(caller_tid, context.unwrap_or(0), operation);
                        session.handle_at(
                            caller_tid,
                            request,
                            &mut ctx,
                            ostd::syscall::sys_get_scheduler_ticks(),
                        )
                    }
                    Err(_) => JsServiceSession::error("Malformed OcelJsRequest IPC payload"),
                };

                if let Ok(encoded) = postcard::to_slice(&response, &mut send_buf) {
                    if let Some(operation) = native_layout::reply_operation() {
                        if ostd::ipc::reply(operation, encoded).is_err() {
                            if let Some(context) = context {
                                session.abandon(caller_tid, context, &mut ctx);
                            }
                        }
                    } else if operation.is_none() {
                        let _ = ostd::ipc::post(caller_tid, encoded);
                    } else if let Some(context) = context {
                        session.abandon(caller_tid, context, &mut ctx);
                    }
                }
                // Script output (`console.log`) and engine diagnostics go to the
                // cell log, not into the reply: the viewer's IPC payload is the
                // mutation batch, and the log is where a reader expects to find
                // a script's own words.
                for line in ctx.take_logs() {
                    ostd::io::println(&line);
                }
            }
            _ => {
                sys_yield();
            }
        }
    }
}
