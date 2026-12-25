// SPDX-License-Identifier: Apache-2.0
//! `cellbox c2c`: Varlink-inspired C2C introspection & RPC/streaming CLI
//! integrated directly into Cellbox Typed Record Pipelines (`RowSource` / `Value`).
//!
//! Exit codes:
//! - `0`: `Reply(Ok)` / `list` / `info` / `introspect`
//! - `1`: `AppError` (typed application error from provider)
//! - `2`: usage / invalid URI / schema mismatch / non-`local:` URI in `oneshot` mode
//! - `75`: `CallOutcome::Refused` (never executed; includes `node:` `NotSupported` & SSH `NotSent`)
//! - `78`: `CallOutcome::Uncertain` (may have executed; includes truncated SSH & premature pipe EOF)

#[cfg(any(test, feature = "shell_test"))]
mod mock;
pub mod ssh_rpc;
pub mod value_bridge;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use ostd::c2c_contract::OnewayReaper;
use ostd::c2c_stream::STREAM_CANCEL_DROP_TICKS;
use ostd::c2c_upgrade::{read_bulk_pipe_verified, CallerPipeUpgrade};
use ostd::call_outcome::CallOutcome;
use ostd::cluster_endpoint::classify_against_binding;
use ostd::service::lookup as lookup_service;
use text_engine::pipeline::{InterruptLatch, Item, PipelineError, RowSource, Value};
use wire::c2c_schema::{
    builtin_interfaces, decode_stream_wire_reply, decode_unary_wire_reply, encode_fields_postcard,
    encode_framed_request, lookup_builtin_interface, render_varlink_idl, C2cDynamicValue,
    C2cMethodHeader, CallMode, ContractRejectReason, DynamicStreamReply, DynamicStreamTail,
    DynamicWireReply, InterfaceDescriptor, MethodDescriptor, C2C_HEADER_LEN,
    EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
};
use wire::c2c_stream::{is_valid_stream_credit, StreamCancel, StreamPull};
use wire::c2c_upgrade::{
    unwrap_upgrade_accepted_wire_reply, BulkDirection, BulkTrailerSummary, BulkTransportKind,
    BULK_STATUS_OK,
};
use wire::c2c_uri::{validate_method_name, C2cUri};
use wire::ipc::{encode as ipc_encode, IPC_BUF_SIZE};

use crate::shell_state as state;
use value_bridge::{dynamic_fields_to_record, parse_cli_arguments};

pub const EXIT_REFUSED: i32 = 75;
pub const EXIT_UNCERTAIN: i32 = 78;

pub const USAGE: &str = "usage: c2c list | c2c info <uri> | c2c introspect <uri> [--varlink] | \
c2c call [--more] [--credit 1..8] [--oneway] [--timeout MS] [--auth publickey] \
[--identity KEY_ID] <uri> <method> [KEY=VAL... | --json JSON]";

/// True when `argv` (`argv[0] == "c2c"`) is a typed record producer (`list`, `info`,
/// or `call` without `--stdio-rpc`). `introspect` and `call --stdio-rpc` run as builtins.
pub fn is_row_producer_invocation(argv: &[String]) -> bool {
    if argv.first().map(String::as_str) != Some("c2c") {
        return false;
    }
    let Some(sub) = argv.get(1).map(String::as_str) else {
        return false;
    };
    if argv[1..]
        .iter()
        .any(|a| a == "-h" || a == "--help" || a == "--stdio-rpc")
    {
        return false;
    }
    matches!(sub, "list" | "info" | "call")
}

/// Builtin entry point for `c2c introspect`, `c2c call --stdio-rpc`, `--help`, and usage errors.
pub fn cmd_c2c(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        crate::executor::shell_println(USAGE);
        return 0;
    }
    let Some(sub) = args.first().map(String::as_str) else {
        crate::executor::shell_stderrln(USAGE);
        return 2;
    };
    match sub {
        "introspect" => run_introspect(&args[1..]),
        "call" if args[1..].iter().any(|a| a == "--stdio-rpc") => {
            if args.len() != 2 {
                crate::executor::shell_stderrln("c2c call: --stdio-rpc accepts no extra flags");
                return 2;
            }
            let stdin_bytes = state::stdin_bytes();
            let (out, code) = ssh_rpc::execute_stdio_rpc_request(&stdin_bytes);
            crate::executor::shell_print(&out);
            code
        }
        _ => {
            crate::executor::shell_stderrln(USAGE);
            2
        }
    }
}

fn check_oneshot_locality(uri: &C2cUri) -> Result<(), &'static str> {
    check_oneshot_locality_for(state::oneshot_active(), uri)
}

fn check_oneshot_locality_for(oneshot_active: bool, uri: &C2cUri) -> Result<(), &'static str> {
    if oneshot_active && !uri.is_local() {
        return Err("c2c: oneshot mode permits only 'local:' URIs");
    }
    Ok(())
}

fn run_introspect(args: &[String]) -> i32 {
    let mut uri_raw: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--varlink" => {}
            s if s.starts_with('-') => {
                crate::executor::shell_stderrln(USAGE);
                return 2;
            }
            s if uri_raw.is_none() => uri_raw = Some(s),
            _ => {
                crate::executor::shell_stderrln(USAGE);
                return 2;
            }
        }
    }
    let Some(raw) = uri_raw else {
        crate::executor::shell_stderrln(USAGE);
        return 2;
    };
    let Ok(uri) = C2cUri::parse(raw) else {
        crate::executor::shell_stderrln("c2c introspect: invalid endpoint URI");
        return 2;
    };
    if let Err(msg) = check_oneshot_locality(&uri) {
        crate::executor::shell_stderrln(msg);
        return 2;
    }
    if !uri.is_local() {
        crate::executor::shell_stderrln(
            "c2c introspect: remote/guest introspection is not supported; use local:<service>",
        );
        return EXIT_REFUSED;
    }
    let Some(desc) = lookup_builtin_interface(uri.service()) else {
        crate::executor::shell_stderrln("c2c introspect: unknown C2C service schema");
        return 2;
    };
    let idl = render_varlink_idl(desc);
    crate::executor::shell_print(&idl);
    0
}

/// Construct a pull-based [`RowSource`] for `c2c list`, `c2c info`, or `c2c call`.
/// Validates argv and schema synchronously before returning so invalid queries fail with `2`.
pub fn producer_from_argv(
    argv: &[String],
    latch: &Rc<InterruptLatch>,
) -> Result<Box<dyn RowSource>, i32> {
    let Some(sub) = argv.get(1).map(String::as_str) else {
        crate::executor::shell_stderrln(USAGE);
        return Err(2);
    };
    match sub {
        "list" => {
            if argv.len() > 2 {
                crate::executor::shell_stderrln(USAGE);
                return Err(2);
            }
            Ok(Box::new(C2cListSource {
                pending: VecDeque::new(),
                done: false,
            }))
        }
        "info" => build_info_source(&argv[2..]),
        "call" => build_call_source(&argv[2..], latch),
        _ => {
            crate::executor::shell_stderrln(USAGE);
            Err(2)
        }
    }
}

fn kv(k: &str, v: Value) -> (String, Value) {
    (String::from(k), v)
}

struct C2cListSource {
    pending: VecDeque<Value>,
    done: bool,
}

impl RowSource for C2cListSource {
    fn next_item(&mut self) -> Result<Option<Item>, PipelineError> {
        if !self.done {
            self.done = true;
            for desc in builtin_interfaces() {
                let live = lookup_service(desc.service_id).is_some();
                self.pending.push_back(Value::Record(alloc::vec![
                    kv("alias", Value::String(String::from(desc.alias))),
                    kv("interface", Value::String(String::from(desc.name))),
                    kv("service_id", Value::Int(desc.service_id as i64)),
                    kv(
                        "schema_digest8",
                        Value::String(format!("0x{:016x}", desc.schema_digest8))
                    ),
                    kv("methods", Value::Int(desc.methods.len() as i64)),
                    kv("live", Value::Bool(live)),
                ]));
            }
        }
        Ok(self.pending.pop_front().map(Item::Row))
    }

    fn close(&mut self) {
        self.done = true;
        self.pending.clear();
    }

    fn completion(&self) -> Option<i32> {
        Some(0)
    }
}

struct C2cInfoSource {
    iface: &'static InterfaceDescriptor,
    pending: VecDeque<Value>,
    done: bool,
}

fn build_info_source(args: &[String]) -> Result<Box<dyn RowSource>, i32> {
    if args.len() != 1 {
        crate::executor::shell_stderrln(USAGE);
        return Err(2);
    }
    let Ok(uri) = C2cUri::parse(&args[0]) else {
        crate::executor::shell_stderrln("c2c info: invalid endpoint URI");
        return Err(2);
    };
    if let Err(msg) = check_oneshot_locality(&uri) {
        crate::executor::shell_stderrln(msg);
        return Err(2);
    }
    let Some(iface) = lookup_builtin_interface(uri.service()) else {
        crate::executor::shell_stderrln("c2c info: unknown C2C service schema");
        return Err(2);
    };
    Ok(Box::new(C2cInfoSource {
        iface,
        pending: VecDeque::new(),
        done: false,
    }))
}

impl RowSource for C2cInfoSource {
    fn next_item(&mut self) -> Result<Option<Item>, PipelineError> {
        if !self.done {
            self.done = true;
            for m in self.iface.methods {
                let mode_str = match m.mode {
                    CallMode::Unary => "unary",
                    CallMode::Oneway => "oneway",
                    CallMode::ServerStream => "more",
                    CallMode::BulkUpgrade => "upgrade",
                };
                self.pending.push_back(Value::Record(alloc::vec![
                    kv("interface", Value::String(String::from(self.iface.name))),
                    kv("service_id", Value::Int(self.iface.service_id as i64)),
                    kv("method", Value::String(String::from(m.name))),
                    kv("export_id", Value::Int(m.export_id as i64)),
                    kv("mode", Value::String(String::from(mode_str))),
                    kv("retry_class", Value::String(format!("{:?}", m.retry_class))),
                    kv("guest_exportable", Value::Bool(m.guest_exportable)),
                ]));
            }
        }
        Ok(self.pending.pop_front().map(Item::Row))
    }

    fn close(&mut self) {
        self.done = true;
        self.pending.clear();
    }

    fn completion(&self) -> Option<i32> {
        Some(0)
    }
}

struct ParsedCallPlan {
    uri: C2cUri,
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    more: bool,
    credit: u16,
    oneway: bool,
    timeout_ms: u32,
    auth: String,
    identity: String,
    dyn_args: Vec<(String, C2cDynamicValue)>,
}

fn parse_call_plan(args: &[String]) -> Result<ParsedCallPlan, i32> {
    let mut more = false;
    let mut credit: u16 = 4;
    let mut oneway = false;
    let mut timeout_ms: u32 = 5_000;
    let mut auth = String::from("publickey");
    let mut identity = String::from("default");
    let mut json_payload: Option<&str> = None;
    let mut positional: Vec<&str> = Vec::new();

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--more" => more = true,
            "--oneway" => oneway = true,
            "--credit" => {
                idx += 1;
                let Some(val) = args.get(idx).and_then(|s| s.parse::<u16>().ok()) else {
                    crate::executor::shell_stderrln("c2c call: --credit requires integer 1..=8");
                    return Err(2);
                };
                if !is_valid_stream_credit(val) {
                    crate::executor::shell_stderrln("c2c call: --credit must be between 1 and 8");
                    return Err(2);
                }
                credit = val;
            }
            "--timeout" => {
                idx += 1;
                let Some(val) = args.get(idx).and_then(|s| s.parse::<u32>().ok()) else {
                    crate::executor::shell_stderrln("c2c call: --timeout requires positive ms");
                    return Err(2);
                };
                if val == 0 || val > 300_000 {
                    crate::executor::shell_stderrln("c2c call: --timeout must be 1..=300000 ms");
                    return Err(2);
                }
                timeout_ms = val;
            }
            "--auth" => {
                idx += 1;
                match args.get(idx).map(String::as_str) {
                    Some("publickey") => auth = String::from("publickey"),
                    Some("password") => {
                        crate::executor::shell_stderrln(
                            "c2c call: ssh:// requires --auth publickey (password auth is refused for non-interactive RPC)",
                        );
                        return Err(2);
                    }
                    _ => {
                        crate::executor::shell_stderrln("c2c call: --auth must be publickey");
                        return Err(2);
                    }
                }
            }
            "--identity" => {
                idx += 1;
                let Some(k) = args.get(idx).map(String::as_str) else {
                    crate::executor::shell_stderrln("c2c call: --identity requires KEY_ID");
                    return Err(2);
                };
                if k.is_empty() || k.starts_with('-') {
                    crate::executor::shell_stderrln("c2c call: invalid --identity KEY_ID");
                    return Err(2);
                }
                identity = String::from(k);
            }
            "--json" => {
                idx += 1;
                let Some(j) = args.get(idx).map(String::as_str) else {
                    crate::executor::shell_stderrln("c2c call: --json requires JSON object");
                    return Err(2);
                };
                json_payload = Some(j);
            }
            flag if flag.starts_with('-') && positional.len() < 2 => {
                crate::executor::shell_stderrln(&format!("c2c call: unknown option '{flag}'"));
                return Err(2);
            }
            other => positional.push(other),
        }
        idx += 1;
    }

    if positional.len() < 2 || (more && oneway) {
        crate::executor::shell_stderrln(USAGE);
        return Err(2);
    }
    let uri = match C2cUri::parse(positional[0]) {
        Ok(u) => u,
        Err(_) => {
            crate::executor::shell_stderrln("c2c call: invalid endpoint URI");
            return Err(2);
        }
    };
    if let Err(msg) = check_oneshot_locality(&uri) {
        crate::executor::shell_stderrln(msg);
        return Err(2);
    }
    if validate_method_name(positional[1]).is_err() {
        crate::executor::shell_stderrln("c2c call: invalid method identifier");
        return Err(2);
    }
    let Some(iface) = lookup_builtin_interface(uri.service()) else {
        crate::executor::shell_stderrln("c2c call: unknown C2C service schema");
        return Err(2);
    };
    let Some(method) = iface.find_method_by_name(positional[1]) else {
        crate::executor::shell_stderrln("c2c call: unknown method in interface");
        return Err(2);
    };

    // Enforce call-mode compatibility before any effect.
    match (method.mode, more, oneway) {
        (CallMode::ServerStream, true, false) => {}
        (CallMode::ServerStream, false, _) => {
            crate::executor::shell_stderrln("c2c call: streaming method requires --more");
            return Err(2);
        }
        (CallMode::Oneway, false, _) => oneway = true,
        (_, true, _) => {
            crate::executor::shell_stderrln("c2c call: --more is only valid on streaming methods");
            return Err(2);
        }
        (_, _, true) => {
            crate::executor::shell_stderrln("c2c call: --oneway is only valid on oneway methods");
            return Err(2);
        }
        _ => {}
    }

    if let C2cUri::Ssh {
        user, host, port, ..
    } = &uri
    {
        if method.mode == CallMode::BulkUpgrade {
            crate::executor::shell_stderrln(
                "c2c call: bulk upgrade is only supported on local: endpoints",
            );
            return Err(2);
        }
        let ssh_argv = ssh_rpc::build_ssh_rpc_argv(user, host, *port, &auth, &identity, timeout_ms);
        if !crate::typed::is_ssh_stage(&ssh_argv) {
            crate::executor::shell_stderrln(
                "c2c call: ssh:// parameters rejected by vissh (refusing fallback)",
            );
            return Err(2);
        }
    }

    let dyn_args = match parse_cli_arguments(iface, method.inputs, json_payload, &positional[2..]) {
        Ok(parsed) => parsed,
        Err(msg) => {
            crate::executor::shell_stderrln(&format!("c2c call: {msg}"));
            return Err(2);
        }
    };
    // Verify postcard encoding upfront so type/range violations fail with exit 2 before dispatch.
    let mut check_bytes = Vec::new();
    if let Err(err) = encode_fields_postcard(iface, method.inputs, &dyn_args, &mut check_bytes) {
        crate::executor::shell_stderrln(&format!("c2c call: argument error: {err:?}"));
        return Err(2);
    }

    Ok(ParsedCallPlan {
        uri,
        iface,
        method,
        more,
        credit,
        oneway,
        timeout_ms,
        auth,
        identity,
        dyn_args,
    })
}

fn build_call_source(
    args: &[String],
    latch: &Rc<InterruptLatch>,
) -> Result<Box<dyn RowSource>, i32> {
    let plan = parse_call_plan(args)?;
    Ok(Box::new(C2cCallSource {
        plan,
        latch: latch.clone(),
        started: false,
        closed: false,
        active_stream: None,
        pending: VecDeque::new(),
        exit_code: 0,
    }))
}

#[derive(Clone, Copy)]
enum ActiveStreamHandle {
    Live {
        service_tid: usize,
        stream_id: u64,
        schema_digest8: u64,
    },
    #[cfg(any(test, feature = "shell_test"))]
    Mock { stream_id: u64, schema_digest8: u64 },
}

struct C2cCallSource {
    plan: ParsedCallPlan,
    latch: Rc<InterruptLatch>,
    started: bool,
    closed: bool,
    active_stream: Option<ActiveStreamHandle>,
    pending: VecDeque<Value>,
    exit_code: i32,
}

impl C2cCallSource {
    fn cancel_active_stream(&mut self) {
        let Some(active) = self.active_stream.take() else {
            return;
        };
        match active {
            ActiveStreamHandle::Live {
                service_tid,
                stream_id,
                schema_digest8,
            } => {
                let mut buf = [0u8; 64];
                if let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_CANCEL,
                    schema_digest8,
                    0,
                    &StreamCancel { stream_id },
                    &mut buf,
                ) {
                    let mut scratch = [0u8; IPC_BUF_SIZE];
                    let _ = ostd::ipc::call_bytes(
                        service_tid,
                        &buf[..len],
                        &mut scratch,
                        STREAM_CANCEL_DROP_TICKS,
                    );
                }
            }
            #[cfg(any(test, feature = "shell_test"))]
            ActiveStreamHandle::Mock {
                stream_id,
                schema_digest8,
            } => {
                let mut buf = [0u8; 64];
                if let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_CANCEL,
                    schema_digest8,
                    0,
                    &StreamCancel { stream_id },
                    &mut buf,
                ) {
                    let _ = mock::handle_mock_diag_frame(&buf[..len]);
                }
            }
        }
    }

    fn timeout_ticks(&self) -> u64 {
        (self.plan.timeout_ms as u64).div_ceil(10).max(1)
    }

    fn start_exchange(&mut self) {
        self.started = true;
        match &self.plan.uri {
            C2cUri::Node { peer, service } => {
                crate::executor::shell_stderrln(&format!(
                    "c2c call: node:{peer}/{service} refused: remote net-broker C2C awaits AC-012"
                ));
                self.exit_code = EXIT_REFUSED;
            }
            C2cUri::Guest { vm, service } => {
                crate::executor::shell_stderrln(&format!(
                    "c2c call: guest:{vm}/{service} refused: host-to-guest direction is NotSupported"
                ));
                self.exit_code = EXIT_REFUSED;
            }
            C2cUri::Ssh {
                user,
                host,
                port,
                service,
            } => {
                let ssh_argv = ssh_rpc::build_ssh_rpc_argv(
                    user,
                    host,
                    *port,
                    &self.plan.auth,
                    &self.plan.identity,
                    self.plan.timeout_ms,
                );
                let Ok(stdin_req) = ssh_rpc::encode_stdio_rpc_request(
                    service,
                    self.plan.method.name,
                    self.plan.more,
                    self.plan.credit,
                    self.plan.oneway,
                    self.plan.timeout_ms,
                    &self.plan.dyn_args,
                ) else {
                    self.exit_code = 2;
                    return;
                };
                match crate::executor::run_ssh_stdio_rpc(&ssh_argv, stdin_req, &self.latch) {
                    Ok((_child_code, stdout_bytes, completion)) => {
                        let verified = ssh_rpc::verify_ssh_rpc_output(
                            self.plan.iface,
                            self.plan.method,
                            &stdout_bytes,
                            completion.as_ref(),
                        );
                        if let Some(msg) = &verified.error_message {
                            crate::executor::shell_stderrln(msg);
                        }
                        self.exit_code = verified.exit_code;
                        for row in verified.rows {
                            self.pending.push_back(row);
                        }
                    }
                    Err(code) => {
                        self.exit_code = code;
                    }
                }
            }
            C2cUri::Local { .. } => {
                if self.plan.more {
                    self.open_local_stream();
                } else {
                    let res = execute_local_collect(
                        self.plan.iface,
                        self.plan.method,
                        &self.plan.dyn_args,
                        false,
                        self.plan.credit,
                        self.plan.oneway,
                        self.plan.timeout_ms,
                    );
                    if let Some(msg) = &res.error_message {
                        crate::executor::shell_stderrln(msg);
                    }
                    self.exit_code = res.exit_code;
                    for row in res.rows {
                        self.pending.push_back(row);
                    }
                }
            }
        }
    }

    fn open_local_stream(&mut self) {
        let mut req_body = Vec::new();
        // `StreamOpen<Req>`: `initial_credit: u16` varint + `Req` fields!
        let mut pbuf = [0u8; 16];
        let Ok(credit_prefix) = ipc_encode(&self.plan.credit, &mut pbuf) else {
            self.exit_code = 2;
            return;
        };
        req_body.extend_from_slice(credit_prefix);
        if encode_fields_postcard(
            self.plan.iface,
            self.plan.method.inputs,
            &self.plan.dyn_args,
            &mut req_body,
        )
        .is_err()
        {
            self.exit_code = 2;
            return;
        }
        let Ok(hdr) = C2cMethodHeader::new(
            self.plan.method.export_id,
            req_body.len() as u16,
            self.plan.iface.schema_digest8,
        ) else {
            self.exit_code = EXIT_REFUSED;
            return;
        };
        let mut frame = Vec::with_capacity(C2C_HEADER_LEN + req_body.len());
        frame.extend_from_slice(&hdr.encode());
        frame.extend_from_slice(&req_body);

        let ticks = self.timeout_ticks();
        if let Some(binding) = lookup_service(self.plan.iface.service_id) {
            let mut recv_buf = [0u8; IPC_BUF_SIZE];
            match ostd::ipc::call_bytes(binding.tid as usize, &frame, &mut recv_buf, ticks) {
                Ok(reply_bytes) => {
                    self.ingest_stream_reply(
                        reply_bytes,
                        Some((binding.tid as usize, self.plan.iface.schema_digest8)),
                    );
                }
                Err(err) => {
                    let outcome: CallOutcome<()> =
                        classify_against_binding(self.plan.iface.service_id, binding, err).into();
                    self.apply_non_reply_outcome(outcome);
                }
            }
            return;
        }

        #[cfg(any(test, feature = "shell_test"))]
        if self.plan.iface.service_id == wire::c2c_diag::SERVICE_ID {
            match mock::handle_mock_diag_frame(&frame) {
                mock::MockTransportOutcome::Reply(bytes) => {
                    self.ingest_stream_reply(&bytes, None);
                }
                mock::MockTransportOutcome::Refused => {
                    crate::executor::shell_stderrln("c2c call: request refused");
                    self.exit_code = EXIT_REFUSED;
                }
                mock::MockTransportOutcome::Uncertain => {
                    crate::executor::shell_stderrln("c2c call: outcome uncertain");
                    self.exit_code = EXIT_UNCERTAIN;
                }
            }
            return;
        }

        crate::executor::shell_stderrln("c2c call: service has no live provider binding (Refused)");
        self.exit_code = EXIT_REFUSED;
    }

    fn pull_next_local_batch(&mut self) {
        let Some(active) = self.active_stream else {
            return;
        };
        match active {
            ActiveStreamHandle::Live {
                service_tid,
                stream_id,
                schema_digest8,
            } => {
                let mut send_buf = [0u8; 64];
                let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_PULL,
                    schema_digest8,
                    0,
                    &StreamPull {
                        stream_id,
                        credit: self.plan.credit,
                    },
                    &mut send_buf,
                ) else {
                    self.active_stream = None;
                    self.exit_code = EXIT_UNCERTAIN;
                    return;
                };
                let mut recv_buf = [0u8; IPC_BUF_SIZE];
                match ostd::ipc::call_bytes(
                    service_tid,
                    &send_buf[..len],
                    &mut recv_buf,
                    self.timeout_ticks(),
                ) {
                    Ok(bytes) => {
                        self.ingest_stream_reply(bytes, Some((service_tid, schema_digest8)));
                    }
                    Err(_) => {
                        self.active_stream = None;
                        crate::executor::shell_stderrln(
                            "c2c call: stream interrupted mid-flight (Uncertain)",
                        );
                        self.exit_code = EXIT_UNCERTAIN;
                    }
                }
            }
            #[cfg(any(test, feature = "shell_test"))]
            ActiveStreamHandle::Mock {
                stream_id,
                schema_digest8,
            } => {
                let mut send_buf = [0u8; 64];
                let Ok(len) = encode_framed_request(
                    EXPORT_ID_STREAM_PULL,
                    schema_digest8,
                    0,
                    &StreamPull {
                        stream_id,
                        credit: self.plan.credit,
                    },
                    &mut send_buf,
                ) else {
                    self.active_stream = None;
                    self.exit_code = EXIT_UNCERTAIN;
                    return;
                };
                match mock::handle_mock_diag_frame(&send_buf[..len]) {
                    mock::MockTransportOutcome::Reply(bytes) => {
                        self.ingest_stream_reply(&bytes, None);
                    }
                    mock::MockTransportOutcome::Refused => {
                        self.active_stream = None;
                        self.exit_code = EXIT_REFUSED;
                    }
                    mock::MockTransportOutcome::Uncertain => {
                        self.active_stream = None;
                        self.exit_code = EXIT_UNCERTAIN;
                    }
                }
            }
        }
    }

    fn ingest_stream_reply(&mut self, bytes: &[u8], live_target: Option<(usize, u64)>) {
        match decode_stream_wire_reply(self.plan.iface, self.plan.method.outputs, bytes) {
            Ok(DynamicStreamReply::Chunk {
                stream_id,
                items,
                tail,
                ..
            }) => {
                for item_fields in items {
                    self.pending
                        .push_back(dynamic_fields_to_record(item_fields));
                }
                match tail {
                    DynamicStreamTail::Continues => {
                        self.active_stream = match live_target {
                            Some((service_tid, schema_digest8)) => Some(ActiveStreamHandle::Live {
                                service_tid,
                                stream_id,
                                schema_digest8,
                            }),
                            #[cfg(any(test, feature = "shell_test"))]
                            None => Some(ActiveStreamHandle::Mock {
                                stream_id,
                                schema_digest8: self.plan.iface.schema_digest8,
                            }),
                            #[cfg(not(any(test, feature = "shell_test")))]
                            None => None,
                        };
                    }
                    DynamicStreamTail::Done => {
                        self.active_stream = None;
                    }
                    DynamicStreamTail::AppErr { name, .. } => {
                        self.active_stream = None;
                        crate::executor::shell_stderrln(&format!(
                            "c2c call: application error {}.{}",
                            self.plan.iface.name, name
                        ));
                        self.exit_code = 1;
                    }
                    DynamicStreamTail::StreamErr(code) => {
                        self.active_stream = None;
                        crate::executor::shell_stderrln(&format!(
                            "c2c call: stream protocol error ({code})"
                        ));
                        self.exit_code = EXIT_UNCERTAIN;
                    }
                }
            }
            Ok(DynamicStreamReply::ContractRejected(reason)) => {
                self.active_stream = None;
                crate::executor::shell_stderrln(&format!(
                    "c2c call: contract rejected ({reason:?})"
                ));
                self.exit_code = EXIT_REFUSED;
            }
            Err(_) => {
                self.active_stream = None;
                crate::executor::shell_stderrln("c2c call: malformed stream reply (Uncertain)");
                self.exit_code = EXIT_UNCERTAIN;
            }
        }
    }

    fn apply_non_reply_outcome(&mut self, outcome: CallOutcome<()>) {
        match outcome {
            CallOutcome::Reply(()) => {}
            CallOutcome::Refused(r) => {
                crate::executor::shell_stderrln(&format!("c2c call: refused ({r:?})"));
                self.exit_code = EXIT_REFUSED;
            }
            CallOutcome::Uncertain(u) => {
                crate::executor::shell_stderrln(&format!("c2c call: uncertain ({u:?})"));
                self.exit_code = EXIT_UNCERTAIN;
            }
        }
    }
}

impl RowSource for C2cCallSource {
    fn next_item(&mut self) -> Result<Option<Item>, PipelineError> {
        if self.closed {
            return Ok(None);
        }
        if !self.started {
            self.start_exchange();
        }
        if let Some(row) = self.pending.pop_front() {
            return Ok(Some(Item::Row(row)));
        }
        while self.active_stream.is_some() && self.pending.is_empty() {
            if self.latch.poll_now() {
                self.close();
                return Ok(None);
            }
            self.pull_next_local_batch();
        }
        Ok(self.pending.pop_front().map(Item::Row))
    }

    fn close(&mut self) {
        self.closed = true;
        self.pending.clear();
        self.cancel_active_stream();
    }

    fn completion(&self) -> Option<i32> {
        Some(self.exit_code)
    }
}

impl Drop for C2cCallSource {
    fn drop(&mut self) {
        self.cancel_active_stream();
    }
}

pub(crate) struct CollectedLocalCall {
    pub rows: Vec<Value>,
    pub exit_code: i32,
    pub error_message: Option<String>,
}

/// Execute a local C2C invocation and collect rows (shared by `C2cCallSource` and `--stdio-rpc`).
pub(crate) fn execute_local_collect(
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    dyn_args: &[(String, C2cDynamicValue)],
    more: bool,
    credit: u16,
    oneway: bool,
    timeout_ms: u32,
) -> CollectedLocalCall {
    let ticks = (timeout_ms as u64).div_ceil(10).max(1);

    if more && method.mode == CallMode::ServerStream {
        // Stream collection path for `--stdio-rpc`
        let mut src = C2cCallSource {
            plan: ParsedCallPlan {
                uri: C2cUri::Local {
                    service: String::from(iface.alias),
                },
                iface,
                method,
                more: true,
                credit,
                oneway: false,
                timeout_ms,
                auth: String::from("publickey"),
                identity: String::from("default"),
                dyn_args: dyn_args.to_vec(),
            },
            latch: InterruptLatch::new(Box::new(|| false)),
            started: false,
            closed: false,
            active_stream: None,
            pending: VecDeque::new(),
            exit_code: 0,
        };
        let mut rows = Vec::new();
        let mut accumulated_heap = 0usize;
        let mut heap_exceeded = false;
        while let Ok(Some(Item::Row(r))) = src.next_item() {
            accumulated_heap = accumulated_heap.saturating_add(r.payload_bytes() + 64);
            if accumulated_heap > crate::typed::MAX_TABLE_HEAP_BYTES {
                heap_exceeded = true;
                break;
            }
            rows.push(r);
        }
        let code = src.exit_code;
        src.close();
        if heap_exceeded {
            return CollectedLocalCall {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from(
                    "c2c call: stream exceeded 512 KiB safety ceiling (Uncertain)",
                )),
            };
        }
        return CollectedLocalCall {
            rows,
            exit_code: code,
            error_message: None,
        };
    }

    let mut body = Vec::new();
    if method.mode == CallMode::BulkUpgrade {
        // Live kernel path uses CallerPipeUpgrade; host/mock fallback uses FramedBulkStream marker.
        if let Some(binding) = lookup_service(iface.service_id) {
            let pipe_up = match CallerPipeUpgrade::allocate_and_share(
                binding.tid as usize,
                16 * 1024,
                BulkDirection::ProviderToCaller,
            ) {
                Ok(p) => p,
                Err(r) => {
                    return CollectedLocalCall {
                        rows: Vec::new(),
                        exit_code: EXIT_REFUSED,
                        error_message: Some(format!("c2c upgrade refused: {r:?}")),
                    };
                }
            };
            let mut pbuf = [0u8; 64];
            let Ok(prefix) = ipc_encode(&(pipe_up.transport, 1_048_576u64), &mut pbuf) else {
                return CollectedLocalCall {
                    rows: Vec::new(),
                    exit_code: 2,
                    error_message: Some(String::from("c2c upgrade encode error")),
                };
            };
            body.extend_from_slice(prefix);
            if encode_fields_postcard(iface, method.inputs, dyn_args, &mut body).is_err() {
                return CollectedLocalCall {
                    rows: Vec::new(),
                    exit_code: 2,
                    error_message: Some(String::from("c2c upgrade argument error")),
                };
            }
            let Ok(hdr) =
                C2cMethodHeader::new(method.export_id, body.len() as u16, iface.schema_digest8)
            else {
                return CollectedLocalCall {
                    rows: Vec::new(),
                    exit_code: EXIT_REFUSED,
                    error_message: Some(String::from("c2c upgrade header too large")),
                };
            };
            let mut frame = Vec::with_capacity(C2C_HEADER_LEN + body.len());
            frame.extend_from_slice(&hdr.encode());
            frame.extend_from_slice(&body);
            let mut recv_buf = [0u8; IPC_BUF_SIZE];
            match ostd::ipc::call_bytes(binding.tid as usize, &frame, &mut recv_buf, ticks) {
                Ok(rep_bytes) => {
                    // Decode `UpgradeAccepted<Resp>` (`C2cWireReply`) before reading pipe so we can
                    // cross-check `accepted_bytes` and `expected_crc32` against the pipe trailer (H-2).
                    let accepted_fields =
                        match decode_upgrade_accepted_fields(iface, method, rep_bytes) {
                            Ok(fields) => fields,
                            Err((code, msg)) => {
                                return CollectedLocalCall {
                                    rows: Vec::new(),
                                    exit_code: code,
                                    error_message: Some(msg),
                                };
                            }
                        };
                    match read_bulk_pipe_verified(
                        iface.service_id,
                        binding,
                        &pipe_up.local_end,
                        1_048_576,
                        ticks,
                    ) {
                        CallOutcome::Reply((payload, summary)) => {
                            if let Err(msg) = verify_upgrade_summary_against_accepted(
                                &accepted_fields,
                                payload.len(),
                                &summary,
                            ) {
                                return CollectedLocalCall {
                                    rows: Vec::new(),
                                    exit_code: EXIT_UNCERTAIN,
                                    error_message: Some(msg),
                                };
                            }
                            return CollectedLocalCall {
                                rows: alloc::vec![Value::Record(alloc::vec![
                                    kv("verified_bytes", Value::Int(payload.len() as i64)),
                                    kv("crc32", Value::Int(summary.crc32 as i64)),
                                ])],
                                exit_code: 0,
                                error_message: None,
                            };
                        }
                        CallOutcome::Refused(r) => {
                            return CollectedLocalCall {
                                rows: Vec::new(),
                                exit_code: EXIT_REFUSED,
                                error_message: Some(format!("c2c upgrade refused: {r:?}")),
                            };
                        }
                        CallOutcome::Uncertain(u) => {
                            return CollectedLocalCall {
                                rows: Vec::new(),
                                exit_code: EXIT_UNCERTAIN,
                                error_message: Some(format!("c2c upgrade uncertain: {u:?}")),
                            };
                        }
                    }
                }
                Err(err) => {
                    let out: CallOutcome<()> =
                        classify_against_binding(iface.service_id, binding, err).into();
                    let code = match out {
                        CallOutcome::Refused(_) => EXIT_REFUSED,
                        _ => EXIT_UNCERTAIN,
                    };
                    return CollectedLocalCall {
                        rows: Vec::new(),
                        exit_code: code,
                        error_message: Some(String::from("c2c upgrade handshake failed")),
                    };
                }
            }
        }
        let mut pbuf = [0u8; 64];
        if let Ok(prefix) = ipc_encode(
            &(
                BulkTransportKind::FramedBulkStream { initial_credit: 4 },
                1_048_576u64,
            ),
            &mut pbuf,
        ) {
            body.extend_from_slice(prefix);
        }
    }

    if encode_fields_postcard(iface, method.inputs, dyn_args, &mut body).is_err() {
        return CollectedLocalCall {
            rows: Vec::new(),
            exit_code: 2,
            error_message: Some(String::from("c2c call: argument encode failed")),
        };
    }
    let Ok(hdr) = C2cMethodHeader::new(method.export_id, body.len() as u16, iface.schema_digest8)
    else {
        return CollectedLocalCall {
            rows: Vec::new(),
            exit_code: EXIT_REFUSED,
            error_message: Some(String::from("c2c call: request too large")),
        };
    };
    let mut frame = Vec::with_capacity(C2C_HEADER_LEN + body.len());
    frame.extend_from_slice(&hdr.encode());
    frame.extend_from_slice(&body);

    if let Some(binding) = lookup_service(iface.service_id) {
        if oneway {
            return match OnewayReaper::submit_and_flush_checked(
                iface.service_id,
                binding,
                &frame,
                ticks.min(50),
            ) {
                CallOutcome::Reply(()) => CollectedLocalCall {
                    rows: alloc::vec![Value::Record(alloc::vec![
                        kv("status", Value::String(String::from("dispatched"))),
                        kv("oneway", Value::Bool(true)),
                    ])],
                    exit_code: 0,
                    error_message: None,
                },
                CallOutcome::Refused(r) => CollectedLocalCall {
                    rows: Vec::new(),
                    exit_code: EXIT_REFUSED,
                    error_message: Some(format!("c2c oneway refused: {r:?}")),
                },
                CallOutcome::Uncertain(u) => CollectedLocalCall {
                    rows: Vec::new(),
                    exit_code: EXIT_UNCERTAIN,
                    error_message: Some(format!("c2c oneway dispatch ack uncertain ({u:?})")),
                },
            };
        }
        let mut recv_buf = [0u8; IPC_BUF_SIZE];
        return match ostd::ipc::call_bytes(binding.tid as usize, &frame, &mut recv_buf, ticks) {
            Ok(bytes) => decode_collected_reply(iface, method, bytes),
            Err(err) => {
                let outcome: CallOutcome<()> =
                    classify_against_binding(iface.service_id, binding, err).into();
                match outcome {
                    CallOutcome::Reply(()) => unreachable!(),
                    CallOutcome::Refused(r) => CollectedLocalCall {
                        rows: Vec::new(),
                        exit_code: EXIT_REFUSED,
                        error_message: Some(format!("c2c call: refused ({r:?})")),
                    },
                    CallOutcome::Uncertain(u) => CollectedLocalCall {
                        rows: Vec::new(),
                        exit_code: EXIT_UNCERTAIN,
                        error_message: Some(format!("c2c call: uncertain ({u:?})")),
                    },
                }
            }
        };
    }

    #[cfg(any(test, feature = "shell_test"))]
    if iface.service_id == wire::c2c_diag::SERVICE_ID {
        return match mock::handle_mock_diag_frame(&frame) {
            mock::MockTransportOutcome::Reply(bytes) => {
                if oneway {
                    return CollectedLocalCall {
                        rows: alloc::vec![Value::Record(alloc::vec![
                            kv("status", Value::String(String::from("dispatched"))),
                            kv("oneway", Value::Bool(true)),
                        ])],
                        exit_code: 0,
                        error_message: None,
                    };
                }
                if method.mode == CallMode::BulkUpgrade {
                    // `UpgradeAccepted<BulkReadOut>` carries `session_id: u64` before `BulkReadOut`
                    return CollectedLocalCall {
                        rows: alloc::vec![Value::Record(alloc::vec![kv(
                            "status",
                            Value::String(String::from("upgraded_mock"))
                        )])],
                        exit_code: 0,
                        error_message: None,
                    };
                }
                decode_collected_reply(iface, method, &bytes)
            }
            mock::MockTransportOutcome::Refused => CollectedLocalCall {
                rows: Vec::new(),
                exit_code: EXIT_REFUSED,
                error_message: Some(String::from("c2c call: refused")),
            },
            mock::MockTransportOutcome::Uncertain => CollectedLocalCall {
                rows: Vec::new(),
                exit_code: EXIT_UNCERTAIN,
                error_message: Some(String::from("c2c call: uncertain")),
            },
        };
    }

    CollectedLocalCall {
        rows: Vec::new(),
        exit_code: EXIT_REFUSED,
        error_message: Some(String::from(
            "c2c call: service has no live provider binding (Refused)",
        )),
    }
}

fn decode_upgrade_accepted_fields(
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    rep_bytes: &[u8],
) -> Result<Vec<(String, C2cDynamicValue)>, (i32, String)> {
    match unwrap_upgrade_accepted_wire_reply(rep_bytes) {
        Ok(Some((_session_id, stripped_ok_reply))) => {
            match decode_unary_wire_reply(iface, method.outputs, &stripped_ok_reply) {
                Ok(DynamicWireReply::Ok(fields)) => Ok(fields),
                _ => Err((
                    EXIT_UNCERTAIN,
                    String::from("c2c upgrade: malformed UpgradeAccepted payload"),
                )),
            }
        }
        Ok(None) => {
            // `AppError` arm (`1`) or `ContractRejected` arm (`2`)
            let collected = decode_collected_reply(iface, method, rep_bytes);
            Err((
                collected.exit_code,
                collected
                    .error_message
                    .unwrap_or_else(|| String::from("c2c upgrade handshake rejected")),
            ))
        }
        Err(_) => Err((
            EXIT_UNCERTAIN,
            String::from("c2c upgrade: invalid UpgradeAccepted envelope"),
        )),
    }
}

fn verify_upgrade_summary_against_accepted(
    accepted_fields: &[(String, C2cDynamicValue)],
    payload_len: usize,
    summary: &BulkTrailerSummary,
) -> Result<(), String> {
    if summary.status != BULK_STATUS_OK {
        return Err(format!(
            "c2c upgrade: bulk trailer aborted with status={}",
            summary.status
        ));
    }
    if summary.total_bytes != payload_len as u64 {
        return Err(format!(
            "c2c upgrade: payload byte count ({payload_len}) != trailer total_bytes ({})",
            summary.total_bytes
        ));
    }
    for (name, val) in accepted_fields {
        if name == "accepted_bytes" {
            let expected = match *val {
                C2cDynamicValue::UInt(v) => Some(v),
                C2cDynamicValue::Int(v) if v >= 0 => Some(v as u64),
                _ => None,
            };
            if let Some(exp) = expected {
                if summary.total_bytes != exp {
                    return Err(format!(
                        "c2c upgrade: trailer total_bytes ({}) != UpgradeAccepted.accepted_bytes ({exp})",
                        summary.total_bytes
                    ));
                }
            }
        } else if name == "expected_crc32" {
            let expected = match *val {
                C2cDynamicValue::UInt(v) => u32::try_from(v).ok(),
                C2cDynamicValue::Int(v) if v >= 0 => u32::try_from(v as u64).ok(),
                _ => None,
            };
            if let Some(exp_crc) = expected {
                if summary.crc32 != exp_crc {
                    return Err(format!(
                        "c2c upgrade: trailer crc32 (0x{:08x}) != UpgradeAccepted.expected_crc32 (0x{exp_crc:08x})",
                        summary.crc32
                    ));
                }
            }
        }
    }
    Ok(())
}

fn decode_collected_reply(
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    bytes: &[u8],
) -> CollectedLocalCall {
    match decode_unary_wire_reply(iface, method.outputs, bytes) {
        Ok(DynamicWireReply::Ok(fields)) => CollectedLocalCall {
            rows: alloc::vec![dynamic_fields_to_record(fields)],
            exit_code: 0,
            error_message: None,
        },
        Ok(DynamicWireReply::AppError { name, fields }) => {
            let rec = dynamic_fields_to_record(fields);
            let rendered = text_engine::pipeline::value_to_json(&rec, false).unwrap_or_default();
            CollectedLocalCall {
                rows: Vec::new(),
                exit_code: 1,
                error_message: Some(format!("c2c error {}.{}: {}", iface.name, name, rendered)),
            }
        }
        Ok(DynamicWireReply::ContractRejected(ContractRejectReason::Busy)) => CollectedLocalCall {
            rows: Vec::new(),
            exit_code: EXIT_REFUSED,
            error_message: Some(String::from("c2c call: service busy (Refused)")),
        },
        Ok(DynamicWireReply::ContractRejected(reason)) => CollectedLocalCall {
            rows: Vec::new(),
            exit_code: EXIT_REFUSED,
            error_message: Some(format!("c2c call: contract rejected ({reason:?})")),
        },
        Err(_) => CollectedLocalCall {
            rows: Vec::new(),
            exit_code: EXIT_UNCERTAIN,
            error_message: Some(String::from("c2c call: malformed reply (Uncertain)")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::ssh_completion::{self as sc, CompletionV1};

    static MOCK_TEST_LOCK: ostd::sync::Mutex<()> = ostd::sync::Mutex::new(());

    fn eval_line(line: &str) -> (String, i32) {
        let guard = crate::shell_state::CaptureGuard::new();
        let ast = crate::parser::parse(line);
        let mut jobs = crate::jobs::Jobs::new();
        let code = crate::executor::execute(&ast, &mut jobs);
        let bytes = guard.finish();
        (String::from_utf8_lossy(&bytes).into_owned(), code)
    }

    #[test]
    fn pipeline_early_take_cancels_stream_and_preserves_75_78_exit_codes() {
        let _mock_guard = MOCK_TEST_LOCK.lock();
        mock::set_mock_fault_mode(0);
        let _ = mock::take_mock_stream_cancels();

        // 1) `c2c list | where alias == '"diag"'`
        let (list_out, list_code) = eval_line("c2c list | where alias == '\"diag\"' | to jsonl");
        assert_eq!(list_code, 0);
        assert!(list_out.contains("org.cellos.c2c.diag"), "got: {list_out}");

        // 2) `c2c introspect local:diag --varlink` stays raw text builtin
        let (idl_out, idl_code) = eval_line("c2c introspect local:diag --varlink");
        assert_eq!(idl_code, 0);
        assert!(idl_out.contains("interface org.cellos.c2c.diag"));

        // 3) `c2c call --more ... | take 2` triggers immediate bounded StreamCancel on Drop!
        let (stream_out, stream_code) = eval_line(
            "c2c call --more --credit 2 local:diag StreamSeq count=6 prefix=item | take 2 | to jsonl",
        );
        assert_eq!(stream_code, 0);
        assert!(stream_out.contains("item_0") && stream_out.contains("item_1"));
        assert!(!stream_out.contains("item_4"));
        assert_eq!(
            mock::take_mock_stream_cancels(),
            1,
            "closing RowSource after `take 2` must send StreamCancel"
        );

        // 4) Application error returns exit 1 (distinct from 75/78!)
        let (_err_out, err_code) = eval_line("c2c call local:diag Echo message=hi repeat=100");
        assert_eq!(err_code, 1);

        // 5) `--oneway` dispatches and returns 0
        let before_ow = mock::mock_oneway_dispatched();
        let (_ow_out, ow_code) = eval_line("c2c call --oneway local:diag Notify tag=boot code=7");
        assert_eq!(ow_code, 0);
        assert_eq!(mock::mock_oneway_dispatched(), before_ow + 1);

        // 6) `Refused` (75) and `Uncertain` (78) survive even at the head of a typed pipeline!
        mock::set_mock_fault_mode(75);
        let (_ref_out, ref_code) = eval_line("c2c call local:diag Ping nonce=1 | take 1");
        assert_eq!(ref_code, EXIT_REFUSED);

        mock::set_mock_fault_mode(78);
        let (_unc_out, unc_code) = eval_line("c2c call local:diag Ping nonce=1 | take 1");
        assert_eq!(unc_code, EXIT_UNCERTAIN);

        mock::set_mock_fault_mode(0);

        // 7) `node:` returns honest 75 while AC-012 gate is closed
        let (_node_out, node_code) = eval_line("c2c call node:peer1/diag Ping nonce=1 | take 1");
        assert_eq!(node_code, EXIT_REFUSED);
    }

    #[test]
    fn ssh_rpc_enforces_double_dash_stdin_only_and_dual_end_completion_verification() {
        let _mock_guard = MOCK_TEST_LOCK.lock();
        mock::set_mock_fault_mode(0);
        let argv = ssh_rpc::build_ssh_rpc_argv(
            "dmin",
            "10.0.2.2",
            Some(2222),
            "publickey",
            "id_ed25519",
            5_000,
        );
        let dd_pos = argv
            .iter()
            .position(|a| a == "--")
            .expect("must contain --");
        assert_eq!(argv[dd_pos + 1], "10.0.2.2");
        assert_eq!(argv.last().unwrap(), ssh_rpc::REMOTE_STDIO_RPC_CMD);

        // Roundtrip stdio-rpc request -> server -> verified client parser
        let iface = &wire::c2c_diag::DESCRIPTOR;
        let method = iface.find_method_by_name("Ping").unwrap();
        let req_bytes = ssh_rpc::encode_stdio_rpc_request(
            "diag",
            "Ping",
            false,
            4,
            false,
            5_000,
            &[(String::from("nonce"), C2cDynamicValue::UInt(42))],
        )
        .unwrap();
        let (remote_stdout, remote_status) = ssh_rpc::execute_stdio_rpc_request(&req_bytes);
        assert_eq!(remote_status, 0);

        let clean_comp = CompletionV1 {
            mode: sc::Mode::Exec,
            phase: sc::Phase::Complete,
            dispatch: sc::Dispatch::Accepted,
            outcome: sc::Outcome::RemoteExit,
            remote_status: Some(0),
            remote_signal: None,
            error_code: None,
            stdout_complete: true,
            stderr_complete: true,
        };
        let verified_ok = ssh_rpc::verify_ssh_rpc_output(
            iface,
            method,
            remote_stdout.as_bytes(),
            Some(&clean_comp),
        );
        assert_eq!(verified_ok.exit_code, 0);
        assert_eq!(verified_ok.rows.len(), 1);

        // Missing `CompletionV1` (`None`) MUST fail closed to 78 (Uncertain), never 0!
        let verified_no_comp =
            ssh_rpc::verify_ssh_rpc_output(iface, method, remote_stdout.as_bytes(), None);
        assert_eq!(verified_no_comp.exit_code, EXIT_UNCERTAIN);

        // Truncated stdout missing `c2c_end` trailer MUST return 78 (Uncertain), never 0!
        let first_line_end = remote_stdout.find('\n').unwrap() + 1;
        let truncated = &remote_stdout.as_bytes()[..first_line_end];
        let verified_trunc =
            ssh_rpc::verify_ssh_rpc_output(iface, method, truncated, Some(&clean_comp));
        assert_eq!(verified_trunc.exit_code, EXIT_UNCERTAIN);

        // Dispatch::NotSent MUST return 75 (Refused)!
        let not_sent_comp = CompletionV1 {
            dispatch: sc::Dispatch::NotSent,
            outcome: sc::Outcome::LocalError,
            ..clean_comp
        };
        let verified_refused =
            ssh_rpc::verify_ssh_rpc_output(iface, method, b"", Some(&not_sent_comp));
        assert_eq!(verified_refused.exit_code, EXIT_REFUSED);

        // Flag-injection attempts fail with exit code 2
        let (_bad_out, bad_code) =
            eval_line("c2c call ssh://-oProxy=sh@10.0.2.2/diag Ping nonce=1");
        assert_eq!(bad_code, 2);

        // Oneshot mode rejects non-`local:` URIs with exit code 2 before any spawn
        for disallowed in [
            "ssh://dmin@10.0.2.2/diag",
            "node:peer1/diag",
            "guest:vm0/diag",
        ] {
            let parsed = C2cUri::parse(disallowed).unwrap();
            assert!(
                check_oneshot_locality_for(true, &parsed).is_err(),
                "oneshot must reject {disallowed}"
            );
        }
        assert!(check_oneshot_locality_for(true, &C2cUri::parse("local:diag").unwrap()).is_ok());

        // H-5: Valid publickey argv MUST be classified as an internal `/bin/cellbox-ssh` stage.
        assert!(
            crate::typed::is_ssh_stage(&argv),
            "valid publickey ssh_rpc argv must pass typed::is_ssh_stage"
        );
        // H-5: `--auth password` MUST be rejected with exit 2 (never fall back to PATH `ssh`).
        let (_pw_out, pw_code) =
            eval_line("c2c call --auth password ssh://dmin@10.0.2.2/diag Ping nonce=1");
        assert_eq!(pw_code, 2);
        // H-5: Defense-in-depth in `run_ssh_stdio_rpc`: password or malformed argv refuses before spawn.
        let pw_argv =
            ssh_rpc::build_ssh_rpc_argv("dmin", "10.0.2.2", None, "password", "default", 5_000);
        assert!(!crate::typed::is_ssh_stage(&pw_argv));
        let latch = InterruptLatch::new(alloc::boxed::Box::new(|| false));
        assert_eq!(
            crate::executor::run_ssh_stdio_rpc(&pw_argv, Vec::new(), &latch),
            Err(2)
        );

        // Medium CLI: `remote_status` mismatch or absence MUST fail closed to 78 (Uncertain).
        let mismatch_comp = CompletionV1 {
            remote_status: Some(1),
            ..clean_comp
        };
        assert_eq!(
            ssh_rpc::verify_ssh_rpc_output(
                iface,
                method,
                remote_stdout.as_bytes(),
                Some(&mismatch_comp)
            )
            .exit_code,
            EXIT_UNCERTAIN
        );
        let missing_status_comp = CompletionV1 {
            remote_status: None,
            ..clean_comp
        };
        assert_eq!(
            ssh_rpc::verify_ssh_rpc_output(
                iface,
                method,
                remote_stdout.as_bytes(),
                Some(&missing_status_comp)
            )
            .exit_code,
            EXIT_UNCERTAIN
        );

        // H-7: `--stdio-rpc` server MUST reject mismatched `(mode, more, oneway)` combinations.
        let bad_cases = [
            // Streaming method with more=false
            ssh_rpc::encode_stdio_rpc_request(
                "diag",
                "StreamSeq",
                false,
                4,
                false,
                5_000,
                &[
                    (String::from("count"), C2cDynamicValue::UInt(2)),
                    (
                        String::from("prefix"),
                        C2cDynamicValue::String(String::from("x")),
                    ),
                ],
            )
            .unwrap(),
            // Unary method with more=true
            ssh_rpc::encode_stdio_rpc_request(
                "diag",
                "Ping",
                true,
                4,
                false,
                5_000,
                &[(String::from("nonce"), C2cDynamicValue::UInt(1))],
            )
            .unwrap(),
            // Unary method with oneway=true
            ssh_rpc::encode_stdio_rpc_request(
                "diag",
                "Ping",
                false,
                4,
                true,
                5_000,
                &[(String::from("nonce"), C2cDynamicValue::UInt(1))],
            )
            .unwrap(),
            // Oneway method with oneway=false
            ssh_rpc::encode_stdio_rpc_request(
                "diag",
                "Notify",
                false,
                4,
                false,
                5_000,
                &[
                    (
                        String::from("tag"),
                        C2cDynamicValue::String(String::from("t")),
                    ),
                    (String::from("code"), C2cDynamicValue::UInt(1)),
                ],
            )
            .unwrap(),
            // Mutual exclusion more=true && oneway=true
            ssh_rpc::encode_stdio_rpc_request(
                "diag",
                "StreamSeq",
                true,
                4,
                true,
                5_000,
                &[
                    (String::from("count"), C2cDynamicValue::UInt(2)),
                    (
                        String::from("prefix"),
                        C2cDynamicValue::String(String::from("x")),
                    ),
                ],
            )
            .unwrap(),
        ];
        for bad_req in bad_cases {
            let (bad_stdout, bad_status) = ssh_rpc::execute_stdio_rpc_request(&bad_req);
            assert_eq!(
                bad_status, 2,
                "H-7 must reject mismatched mode: {bad_stdout}"
            );
            assert!(bad_stdout.contains("\"c2c_end\":true"));
        }

        // H-7: Valid streaming & oneway `--stdio-rpc` calls succeed.
        let ok_stream_req = ssh_rpc::encode_stdio_rpc_request(
            "diag",
            "StreamSeq",
            true,
            2,
            false,
            5_000,
            &[
                (String::from("count"), C2cDynamicValue::UInt(2)),
                (
                    String::from("prefix"),
                    C2cDynamicValue::String(String::from("s")),
                ),
            ],
        )
        .unwrap();
        let (stream_stdout, stream_status) = ssh_rpc::execute_stdio_rpc_request(&ok_stream_req);
        assert_eq!(
            stream_status, 0,
            "valid stream stdio-rpc failed: {stream_stdout}"
        );
        let stream_method = iface.find_method_by_name("StreamSeq").unwrap();
        let verified_stream = ssh_rpc::verify_ssh_rpc_output(
            iface,
            stream_method,
            stream_stdout.as_bytes(),
            Some(&clean_comp),
        );
        assert_eq!(verified_stream.exit_code, 0);
        assert_eq!(verified_stream.rows.len(), 2);

        let ok_oneway_req = ssh_rpc::encode_stdio_rpc_request(
            "diag",
            "Notify",
            false,
            4,
            true,
            5_000,
            &[
                (
                    String::from("tag"),
                    C2cDynamicValue::String(String::from("ssh-ow")),
                ),
                (String::from("code"), C2cDynamicValue::UInt(9)),
            ],
        )
        .unwrap();
        let (ow_stdout, ow_status) = ssh_rpc::execute_stdio_rpc_request(&ok_oneway_req);
        assert_eq!(ow_status, 0);
        let notify_method = iface.find_method_by_name("Notify").unwrap();
        let verified_ow = ssh_rpc::verify_ssh_rpc_output(
            iface,
            notify_method,
            ow_stdout.as_bytes(),
            Some(&clean_comp),
        );
        assert_eq!(
            verified_ow.exit_code, 0,
            "verified ssh oneway must succeed: {:?}",
            verified_ow.error_message
        );
        assert_eq!(verified_ow.rows.len(), 1);

        // BulkUpgrade is refused over ssh:// (both client parse_call_plan and server --stdio-rpc).
        let (_bulk_ssh_out, bulk_ssh_code) =
            eval_line("c2c call ssh://dmin@10.0.2.2/diag BulkRead byte_len=64 seed=1");
        assert_eq!(bulk_ssh_code, 2);
        let bulk_rpc_req = ssh_rpc::encode_stdio_rpc_request(
            "diag",
            "BulkRead",
            false,
            4,
            false,
            5_000,
            &[
                (String::from("byte_len"), C2cDynamicValue::UInt(64)),
                (String::from("seed"), C2cDynamicValue::UInt(1)),
            ],
        )
        .unwrap();
        let (_bulk_rpc_out, bulk_rpc_status) = ssh_rpc::execute_stdio_rpc_request(&bulk_rpc_req);
        assert_eq!(bulk_rpc_status, 2);

        // Non-object `args` in --stdio-rpc JSON must fail closed with status 2.
        let (_bad_args_out, bad_args_status) = ssh_rpc::execute_stdio_rpc_request(
            br#"{"service":"diag","method":"Ping","more":false,"credit":4,"oneway":false,"timeout_ms":5000,"args":123}"#,
        );
        assert_eq!(bad_args_status, 2);
    }
}
