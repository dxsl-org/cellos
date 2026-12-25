//! Hypha `tool-spec` (`Spec-Guard`) — Capability-isolated specification pinning Cell.
//!
//! Supported tools:
//! - `pin_spec` `{"path":"/data/hypha/specs/...","content":"...","operator_confirmed":true}`
//!   Writes the human-approved specification and updates `/data/hypha/specs/spec.lock`.

#![no_std]
#![no_main]
#![forbid(unsafe_code)]

extern crate alloc;
extern crate ostd;

use agent_proto::{AgentToolRequest, AgentToolResponse};
use alloc::format;
use alloc::string::String;
use hypha_tool_spec::{
    authorize_and_format_lock, parse_pin_spec_args, tool_owner, SPECS_ROOT, SPEC_LOCK_PATH,
};
use ostd::app::{AppContext, AppEvent};
use ostd::clients::VfsClient;
use ostd::io::println;
use ostd::runtime::CellRuntime;
use ostd::syscall::sys_exit;

abi::declare_manifest!(block_io = false, network = false, spawn = false);
abi::declare_syscalls![
    Send,
    SendGather,
    Recv,
    Log,
    LookupServiceBound,
    VfsMutate,
    StateRestore
];

ostd::cell_main!(cell_main);

fn cell_main() {
    let Some(owner) = tool_owner::parse_owner(&ostd::args()) else {
        println("[tool-spec] refusing to start: no owner in spawn argv");
        sys_exit(1);
    };
    let mut vfs = VfsClient::new();
    let _ = vfs.mkdir("/data/hypha");
    let _ = vfs.mkdir(SPECS_ROOT);
    println("[tool-spec] Spec-Guard ready");
    CellRuntime::new().no_heartbeat().run(|ctx, ev| match ev {
        AppEvent::Message { sender_tid, data } | AppEvent::RawMessage { sender_tid, data }
            if tool_owner::admits(owner, sender_tid) =>
        {
            handle(ctx, sender_tid, &data);
        }
        AppEvent::Shutdown | AppEvent::ShutdownWith { .. } => sys_exit(0),
        _ => {}
    });
}

fn handle(ctx: &AppContext, sender: usize, data: &[u8]) {
    let reply = match postcard::from_bytes::<AgentToolRequest<'_>>(data) {
        Ok(AgentToolRequest::Invoke { name, args_json }) => dispatch(name, args_json),
        Err(_) => AgentToolResponse::Err {
            message: String::from("bad AgentToolRequest encoding"),
        },
    };
    let mut buf = [0u8; 4096];
    if let Ok(bytes) = postcard::to_slice(&reply, &mut buf) {
        let _ = ctx.reply(sender, bytes);
    }
}

fn dispatch(name: &str, args_json: &str) -> AgentToolResponse {
    if name != "pin_spec" {
        return AgentToolResponse::Err {
            message: format!("unknown tool: {name}"),
        };
    }
    let (raw_path, content, confirmed) = match parse_pin_spec_args(args_json) {
        Ok(parsed) => parsed,
        Err(why) => {
            return AgentToolResponse::Err {
                message: format!("pin_spec refused: {why:?}"),
            }
        }
    };
    let digest = ostd::session::sha256(content.as_bytes());

    let (clean_path, lock_line) =
        match authorize_and_format_lock(&raw_path, &digest, confirmed) {
            Ok(ok) => ok,
            Err(why) => {
                return AgentToolResponse::Err {
                    message: format!("pin_spec refused: {why:?}"),
                }
            }
        };

    let mut vfs = VfsClient::new();
    if let Err(e) = vfs.write_file(clean_path, content.as_bytes()) {
        return AgentToolResponse::Err {
            message: format!("pin_spec write {clean_path}: {e:?}"),
        };
    }
    if let Err(e) = vfs.write_file(SPEC_LOCK_PATH, lock_line.as_bytes()) {
        return AgentToolResponse::Err {
            message: format!("pin_spec lock {SPEC_LOCK_PATH}: {e:?}"),
        };
    }
    let hex_sha = lock_line.split_whitespace().next().unwrap_or("");
    AgentToolResponse::Ok {
        result_json: format!("{{\"pinned\":true,\"sha256\":\"{hex_sha}\"}}"),
    }
}
