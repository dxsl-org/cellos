//! Process-global shell state: output capture, pipe stdin, variables, functions.
//!
//! Everything here used to be a `static mut` or an `UnsafeCell` behind a hand-written
//! `unsafe impl Sync`, justified by "the shell is a single task". That justification
//! is true today and unenforceable tomorrow: nothing in the type system stops a
//! second task from calling `shell_print`. These are `spin::Mutex` and atomics
//! instead, which give the same `Sync` guarantee as a *checked* fact and let the
//! crate carry `#![forbid(unsafe_code)]` (F1, Spec 16 §6).
//!
//! Capacity and truncation limits are byte-for-byte the ones the fixed-size static
//! arrays imposed, so scripts that relied on them behave identically.

extern crate alloc;

use crate::parser::Ast;
use abi::cell_session::Status;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use ostd::io::ProcessOutput;
use ostd::sync::Mutex;

/// Variable slots. Setting a 65th variable is silently dropped.
const MAX_VARS: usize = 64;
/// Shell function slots (P2.5: scripts define many). A 65th definition is refused.
pub const MAX_FUNS: usize = 64;
const KEY_LIMIT: usize = 31;
/// Longest variable value kept (room for a `PATH` or a colored `PS1`).
const VALUE_LIMIT: usize = 1023;

/// Stack of in-flight output captures; empty means "write to the console".
///
/// A stack rather than a saved-and-restored slot: nested captures (a `$(...)`
/// inside a pipeline stage) push and pop, and the innermost one wins.
static SINK: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
/// Bytes a pipe made available on stdin for the command currently dispatching.
static STDIN: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static VARS: Mutex<Vec<(Vec<u8>, Vec<u8>)>> = Mutex::new(Vec::new());
/// Shell functions with their parsed bodies (P2.5).
static FUNS: Mutex<Vec<(String, Ast)>> = Mutex::new(Vec::new());
static EXIT_REQUEST: Mutex<Option<i32>> = Mutex::new(None);
static LOOP_SIGNAL: Mutex<LoopSignal> = Mutex::new(LoopSignal::None);
/// A pending `return N` (P2.5), consumed by the function / script / `source` it ends.
static RETURN_REQUEST: Mutex<Option<i32>> = Mutex::new(None);
/// `$1 …` of the running function or script (`$@`, `$#`, `shift`, `set --`).
static POSITIONAL: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `$0`: the script name (empty: the interactive shell, shown as `sh`).
static ARG0: Mutex<String> = Mutex::new(String::new());
/// One frame per running function: the values `local` replaced, restored on return.
static LOCALS: Mutex<Vec<LocalFrame>> = Mutex::new(Vec::new());
/// Names `export` marked (P2.6): their values go into every launched program's
/// environment. At most [`MAX_VARS`]; `PATH` and `OS` never enter.
static EXPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `NAME=VALUE cmd` prefixes of the commands running (innermost last): added to the
/// environment of the programs they launch, exported or not. A frame a function,
/// script or `sh` call claimed ([`claim_temp_env`]) became shell variables: it passes
/// the variables' current values instead.
static TEMP_ENV: Mutex<Vec<TempFrame>> = Mutex::new(Vec::new());

/// One command's prefixes and whether a shell-level call claimed them.
struct TempFrame {
    pairs: Vec<(String, String)>,
    claimed: bool,
}

/// Most environment entries one launch carries (the launch context bound).
pub const ENV_ENTRIES_MAX: usize = 64;
/// Most environment bytes one launch carries, each entry counted as `4 + name + value`.
pub const ENV_BYTES_MAX: usize = 4096;
/// Config system keys: never exported, never passed to a program (D4).
pub const SYSTEM_KEYS: [&str; 2] = ["PATH", "OS"];

/// The variables one function call made `local`, with the values to restore.
type LocalFrame = Vec<(String, Option<String>)>;
/// `set -e`: a failing command outside a condition ends the script.
static ERREXIT: AtomicBool = AtomicBool::new(false);
/// `set -x`: each command is printed (`+ argv`) on stderr before it runs.
static XTRACE: AtomicBool = AtomicBool::new(false);
static BG_SPAWN: AtomicBool = AtomicBool::new(false);
/// Stack of stderr routes of the built-ins being dispatched (`2>`, `2>&1`); empty
/// means diagnostics go to the terminal.
static ERR_ROUTE: Mutex<Vec<ErrRoute>> = Mutex::new(Vec::new());

/// Where a dispatched built-in's diagnostics go (P2.2).
pub enum ErrRoute {
    /// Into the command's stdout (`2>&1`): the current capture, or the terminal.
    Out,
    /// Collected for a `2> FILE` the caller writes afterwards.
    Buffer(Vec<u8>),
}

/// RAII entry of [`ERR_ROUTE`]: popped on drop, so an early return cannot leave
/// diagnostics routed.
pub struct ErrRouteGuard {
    finished: bool,
}

impl ErrRouteGuard {
    pub fn new(route: ErrRoute) -> Self {
        ERR_ROUTE.lock().push(route);
        Self { finished: false }
    }

    /// Pop the route; the collected bytes of a [`ErrRoute::Buffer`].
    pub fn finish(mut self) -> Vec<u8> {
        self.finished = true;
        match ERR_ROUTE.lock().pop() {
            Some(ErrRoute::Buffer(bytes)) => bytes,
            _ => Vec::new(),
        }
    }
}

impl Drop for ErrRouteGuard {
    fn drop(&mut self) {
        if !self.finished {
            ERR_ROUTE.lock().pop();
        }
    }
}

/// Deliver a diagnostic through the innermost stderr route. `false` when no route is
/// active (the caller writes the terminal).
pub fn route_err(bytes: &[u8]) -> bool {
    let mut routes = ERR_ROUTE.lock();
    match routes.last_mut() {
        Some(ErrRoute::Buffer(buffer)) => {
            buffer.extend_from_slice(bytes);
            true
        }
        Some(ErrRoute::Out) => {
            drop(routes);
            write_out_bytes(bytes);
            true
        }
        None => false,
    }
}

/// Truncate to `limit` bytes, then stop at the first NUL.
///
/// Both steps mirror the retired fixed-array encoding, which wrote at most
/// `limit` bytes into the slot and NUL-terminated it — a value containing a NUL
/// was therefore already cut short on read.
fn slot_bytes(text: &str, limit: usize) -> Vec<u8> {
    let bytes = &text.as_bytes()[..text.len().min(limit)];
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

/// Decode a slot the way the old reader did: invalid UTF-8 reads back as absent.
fn slot_str(bytes: &[u8]) -> Option<String> {
    core::str::from_utf8(bytes).ok().map(String::from)
}

fn put(store: &mut Vec<(Vec<u8>, Vec<u8>)>, key: Vec<u8>, value: Vec<u8>, capacity: usize) {
    if let Some(slot) = store.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
    } else if store.len() < capacity {
        store.push((key, value));
    }
}

// ── Output sink ──────────────────────────────────────────────────────────────

/// Route a string to the innermost capture buffer, else the one-shot stdout, else the
/// console.
pub fn write_out(s: &str) {
    write_out_bytes(s.as_bytes());
}

/// Byte-exact twin of [`write_out`]: an in-flight capture and the one-shot stdout keep
/// every byte (NUL and non-UTF-8 included). Only the legacy console, which prints text,
/// converts lossily.
pub fn write_out_bytes(bytes: &[u8]) {
    {
        let mut sink = SINK.lock();
        if let Some(buffer) = sink.last_mut() {
            buffer.extend_from_slice(bytes);
            return;
        }
    } // the console write must not hold the sink lock
    if oneshot_active() {
        // A failure is sticky and reported once by the one-shot entry (DS0-4).
        let _ = oneshot_stdout(bytes);
        return;
    }
    ostd::io::print(&String::from_utf8_lossy(bytes));
}

// ── One-shot output (S10-0.5) ────────────────────────────────────────────────

/// The output grants of a `/bin/cellbox <command>` one-shot, installed before anything is
/// written. While installed, uncaptured command output and diagnostics go to these
/// streams, never to the legacy console.
struct OneShot {
    output: ProcessOutput,
    /// First stdout failure; nothing more is written to stdout after it.
    stdout_failure: Option<Status>,
    /// Stderr failed once; later diagnostics are dropped.
    stderr_failed: bool,
}

static ONESHOT: Mutex<Option<OneShot>> = Mutex::new(None);

/// Finite per-write deadline of one-shot output: the S3-output stock-tool value.
const ONESHOT_WRITE_NS: u64 = 30_000_000_000;

/// Install the one-shot's output grants (once, before the command runs).
#[cfg(all(not(test), not(feature = "shell_test")))]
pub fn install_oneshot_output(output: ProcessOutput) {
    *ONESHOT.lock() = Some(OneShot {
        output,
        stdout_failure: None,
        stderr_failed: false,
    });
}

/// True while a one-shot owns this process's output.
pub fn oneshot_active() -> bool {
    ONESHOT.lock().is_some()
}

fn write_deadline() -> Result<u64, Status> {
    let now = ostd::session::monotonic_ns()?;
    match now.checked_add(ONESHOT_WRITE_NS) {
        Some(deadline) if deadline != u64::MAX => Ok(deadline),
        _ => Err(Status::Malformed),
    }
}

/// Write `bytes` to the one-shot stdout with a finite deadline. After the first failure
/// (closed, revoked, deadline) nothing more is written: a committed prefix is never
/// replayed. Returns that failure. Not installed: `Err(WrongSession)`.
pub fn oneshot_stdout(bytes: &[u8]) -> Result<(), Status> {
    let mut slot = ONESHOT.lock();
    let Some(oneshot) = slot.as_mut() else {
        return Err(Status::WrongSession);
    };
    if let Some(failure) = oneshot.stdout_failure {
        return Err(failure);
    }
    let written =
        write_deadline().and_then(|deadline| oneshot.output.stdout().write_all(bytes, deadline));
    if let Err(failure) = written {
        oneshot.stdout_failure = Some(failure);
    }
    written
}

/// Best-effort diagnostic to the one-shot stderr; dropped once stderr has failed.
pub fn oneshot_stderr(bytes: &[u8]) {
    let mut slot = ONESHOT.lock();
    let Some(oneshot) = slot.as_mut() else {
        return;
    };
    if oneshot.stderr_failed {
        return;
    }
    let written =
        write_deadline().and_then(|deadline| oneshot.output.stderr().write_all(bytes, deadline));
    oneshot.stderr_failed = written.is_err();
}

/// The first one-shot stdout failure, if any.
#[cfg(all(not(test), not(feature = "shell_test")))]
pub fn oneshot_stdout_failure() -> Option<Status> {
    ONESHOT
        .lock()
        .as_ref()
        .and_then(|oneshot| oneshot.stdout_failure)
}

/// Take everything the innermost capture holds so far, leaving it empty and
/// active (empty when no capture is in flight).
pub fn take_capture() -> Vec<u8> {
    SINK.lock()
        .last_mut()
        .map(core::mem::take)
        .unwrap_or_default()
}

/// Number of in-flight captures. A serial REPL line always holds exactly one.
pub fn capture_depth() -> usize {
    SINK.lock().len()
}

/// RAII capture of everything `write_out` receives until `finish` or drop (Law 8).
///
/// Dropping without `finish` discards the captured bytes — that is the panic /
/// early-return path, and it must still pop the stack or every later write would
/// vanish into an orphaned buffer.
pub struct CaptureGuard {
    finished: bool,
}

impl CaptureGuard {
    pub fn new() -> Self {
        SINK.lock().push(Vec::new());
        Self { finished: false }
    }

    /// Pop this capture and return its bytes.
    pub fn finish(mut self) -> Vec<u8> {
        self.finished = true;
        SINK.lock().pop().unwrap_or_default()
    }
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        if !self.finished {
            SINK.lock().pop();
        }
    }
}

// ── Pipe stdin ───────────────────────────────────────────────────────────────

/// True while [`STDIN`] is the command's stdin (a pipe, `< FILE`, or the empty input
/// `xargs`/`find -exec` give their commands); false: the command has no stdin of its own
/// and may read the session's ([`SESSION_STDIN`]).
static PIPED: AtomicBool = AtomicBool::new(false);

/// Publish `data` as the stdin of the command about to be dispatched.
pub fn set_stdin(data: &[u8]) {
    let mut stdin = STDIN.lock();
    stdin.clear();
    stdin.extend_from_slice(data);
    PIPED.store(true, Ordering::SeqCst);
}

/// The command about to be dispatched has no stdin of its own.
pub fn clear_stdin() {
    STDIN.lock().clear();
    PIPED.store(false, Ordering::SeqCst);
}

/// The client's stdin of an SSH `exec` without a pty: read once, by the first command
/// that has no stdin of its own (built-ins through this loader, a leading external stage
/// by streaming it, [`take_session_stdin`]).
static SESSION_STDIN: Mutex<Option<StdinLoader>> = Mutex::new(None);

/// Install the session stdin loader (`executor::enable_session_stdin`).
#[cfg(all(not(test), not(feature = "shell_test")))]
pub fn set_session_stdin(loader: StdinLoader) {
    *SESSION_STDIN.lock() = Some(loader);
}

/// True when the next command without a stdin of its own reads the session stdin.
pub fn session_stdin_pending() -> bool {
    !PIPED.load(Ordering::SeqCst) && SESSION_STDIN.lock().is_some()
}

/// Claim the session stdin for a streaming consumer (a leading external stage). True
/// once; afterwards the session stdin reads as consumed (empty).
pub fn take_session_stdin() -> bool {
    !PIPED.load(Ordering::SeqCst) && SESSION_STDIN.lock().take().is_some()
}

/// Which stdin a command demanding one gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StdinPick {
    /// The one-shot's deferred Stdin grant.
    OneShot,
    /// The SSH `exec` client's stdin.
    Session,
    /// [`STDIN`]: the pipe/redirect bytes, or empty.
    Pipe,
}

fn pick_stdin(oneshot: bool, piped: bool, session: bool) -> StdinPick {
    if oneshot {
        StdinPick::OneShot
    } else if !piped && session {
        StdinPick::Session
    } else {
        StdinPick::Pipe
    }
}

/// Producer of a one-shot's stdin bytes.
type StdinLoader = fn() -> Vec<u8>;

/// A one-shot's stdin (S10-0.5): installed only for a stdin-consuming command and run
/// once, on the command's first demand, so a command that got a file operand never
/// touches the Stdin grant.
static STDIN_LOADER: Mutex<Option<StdinLoader>> = Mutex::new(None);

/// Defer the one-shot stdin to `loader`, called on the first [`stdin_bytes`] demand.
#[cfg(all(not(test), not(feature = "shell_test")))]
pub fn defer_stdin(loader: fn() -> Vec<u8>) {
    *STDIN_LOADER.lock() = Some(loader);
}

/// A copy of the current pipe stdin, empty when no pipe is active. A deferred one-shot
/// stdin is handed out once, like a consumed stream: a second demand reads nothing.
///
/// Returns owned bytes rather than a borrow: a borrow out of the lock cannot
/// outlive the guard, and the pointer-laundering that made the old `&'static [u8]`
/// possible is exactly what F1 forbids. Pipe payloads are shell-sized.
pub fn stdin_bytes() -> Vec<u8> {
    let oneshot = STDIN_LOADER.lock().is_some();
    let session = SESSION_STDIN.lock().is_some();
    let loader = match pick_stdin(oneshot, PIPED.load(Ordering::SeqCst), session) {
        StdinPick::OneShot => STDIN_LOADER.lock().take(),
        StdinPick::Session => SESSION_STDIN.lock().take(),
        StdinPick::Pipe => None,
    };
    if let Some(load) = loader {
        return load();
    }
    STDIN.lock().clone()
}

// ── Variables ────────────────────────────────────────────────────────────────

pub fn set_var(key: &str, value: &str) {
    put(
        &mut VARS.lock(),
        slot_bytes(key, KEY_LIMIT),
        slot_bytes(value, VALUE_LIMIT),
        MAX_VARS,
    );
}

pub fn unset_var(key: &str) {
    let key = slot_bytes(key, KEY_LIMIT);
    VARS.lock().retain(|(k, _)| *k != key);
}

pub fn get_var(key: &str) -> Option<String> {
    let key = slot_bytes(key, KEY_LIMIT);
    let vars = VARS.lock();
    vars.iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| slot_str(v))
}

/// Record command and whole-pipeline completion as `$?` with the exact decimal
/// value, including statuses outside the single-digit range (124/125/126/130).
pub fn set_status(code: i32) {
    set_var("?", &alloc::format!("{}", code));
}

/// Every variable as `(name, value)`, sorted by name (`set` without operands).
pub fn variables() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = VARS
        .lock()
        .iter()
        .filter_map(|(k, v)| Some((slot_str(k)?, slot_str(v)?)))
        .collect();
    list.sort();
    list
}

// ── Positional parameters and `local` (P2.5) ─────────────────────────────────

/// A copy of `$1 …`.
pub fn positional() -> Vec<String> {
    POSITIONAL.lock().clone()
}

/// Replace `$1 …`, returning the previous list (a caller restores it).
pub fn replace_positional(args: Vec<String>) -> Vec<String> {
    core::mem::replace(&mut POSITIONAL.lock(), args)
}

/// `shift N`: drop the first `n` parameters; `false` (nothing dropped) when fewer remain.
pub fn shift_positional(n: usize) -> bool {
    let mut args = POSITIONAL.lock();
    if n > args.len() {
        return false;
    }
    args.drain(..n);
    true
}

/// `$0`: the running script's name, `sh` at the prompt.
pub fn arg0() -> String {
    let name = ARG0.lock().clone();
    if name.is_empty() {
        String::from("sh")
    } else {
        name
    }
}

/// Open a `local` frame for a function call.
pub fn push_local_frame() {
    LOCALS.lock().push(Vec::new());
}

/// Close the innermost frame: every variable `local` touched gets its old value back.
pub fn pop_local_frame() {
    let frame = LOCALS.lock().pop().unwrap_or_default();
    for (name, old) in frame.into_iter().rev() {
        match old {
            Some(value) => set_var(&name, &value),
            None => unset_var(&name),
        }
    }
}

/// `local NAME`: remember NAME's value for the innermost frame (once). `false` outside
/// a function.
pub fn make_local(name: &str) -> bool {
    let old = get_var(name);
    let mut frames = LOCALS.lock();
    let Some(frame) = frames.last_mut() else {
        return false;
    };
    if !frame.iter().any(|(saved, _)| saved == name) {
        frame.push((String::from(name), old));
    }
    true
}

// ── Environment (P2.6) ───────────────────────────────────────────────────────

/// Mark `name` exported; `false` when [`MAX_VARS`] names already are.
pub fn mark_exported(name: &str) -> bool {
    let mut names = EXPORTED.lock();
    if names.iter().any(|n| n == name) {
        return true;
    }
    if names.len() >= MAX_VARS {
        return false;
    }
    names.push(String::from(name));
    true
}

/// Drop the export mark of `name` (`unset`).
pub fn unexport(name: &str) {
    EXPORTED.lock().retain(|n| n != name);
}

/// Exported variables that have a value, as `(name, value)` sorted by name.
pub fn exported_variables() -> Vec<(String, String)> {
    let names = EXPORTED.lock().clone();
    let mut list: Vec<(String, String)> = names
        .into_iter()
        .filter(|name| !SYSTEM_KEYS.contains(&name.as_str()))
        .filter_map(|name| get_var(&name).map(|value| (name, value)))
        .collect();
    list.sort();
    list
}

/// Push the `NAME=VALUE` prefixes of a command about to run.
pub fn push_temp_env(pairs: Vec<(String, String)>) {
    TEMP_ENV.lock().push(TempFrame {
        pairs,
        claimed: false,
    });
}

/// Pop the prefixes [`push_temp_env`] pushed.
pub fn pop_temp_env() {
    TEMP_ENV.lock().pop();
}

/// The innermost unclaimed prefixes, once: a function, script or `sh` call sets them
/// as shell variables for its duration. Empty when there are none or they were claimed.
pub fn claim_temp_env() -> Vec<(String, String)> {
    match TEMP_ENV.lock().last_mut() {
        Some(frame) if !frame.claimed => {
            frame.claimed = true;
            frame.pairs.clone()
        }
        _ => Vec::new(),
    }
}

/// The environment of a program launched now: the exported variables, then the
/// command prefixes (an inner one replaces an outer value). `Err` with a diagnostic
/// when it exceeds [`ENV_ENTRIES_MAX`] entries or [`ENV_BYTES_MAX`] bytes.
pub fn child_environment() -> Result<Vec<(String, String)>, String> {
    let mut env = exported_variables();
    let pairs: Vec<(String, Option<String>)> = TEMP_ENV
        .lock()
        .iter()
        .flat_map(|frame| {
            frame.pairs.iter().map(|(name, value)| {
                let value = if frame.claimed {
                    None
                } else {
                    Some(value.clone())
                };
                (name.clone(), value)
            })
        })
        .collect();
    for (name, value) in pairs {
        if SYSTEM_KEYS.contains(&name.as_str()) {
            continue;
        }
        let Some(value) = value.or_else(|| get_var(&name)) else {
            continue;
        };
        match env.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = value,
            None => env.push((name, value)),
        }
    }
    let bytes: usize = env.iter().map(|(k, v)| 4 + k.len() + v.len()).sum();
    if env.len() > ENV_ENTRIES_MAX || bytes > ENV_BYTES_MAX {
        return Err(alloc::format!(
            "shell: environment too large: {} variables, {} bytes (limit {} / {})",
            env.len(),
            bytes,
            ENV_ENTRIES_MAX,
            ENV_BYTES_MAX
        ));
    }
    Ok(env)
}

// ── Options (P2.5) ───────────────────────────────────────────────────────────

pub fn set_errexit(on: bool) {
    ERREXIT.store(on, Ordering::SeqCst);
}

pub fn errexit() -> bool {
    ERREXIT.load(Ordering::SeqCst)
}

pub fn set_xtrace(on: bool) {
    XTRACE.store(on, Ordering::SeqCst);
}

pub fn xtrace() -> bool {
    XTRACE.load(Ordering::SeqCst)
}

// ── Script contexts (P2.5) ───────────────────────────────────────────────────

/// What a script run (`sh FILE`, `./FILE`) must not leak into its caller: it runs on
/// copies of the variables and functions, with its own parameters, `$0`, options and
/// `local` frames, and all of it is put back afterwards. The cwd is shared.
pub struct Context {
    vars: Vec<(Vec<u8>, Vec<u8>)>,
    funs: Vec<(String, Ast)>,
    positional: Vec<String>,
    arg0: String,
    locals: Vec<LocalFrame>,
    exported: Vec<String>,
    errexit: bool,
    xtrace: bool,
}

/// Enter a script context: the caller's state is saved (the script continues on
/// copies of the variables and functions) and `$@`/`$0` become `args`/`name`.
pub fn enter_script(name: &str, args: Vec<String>) -> Context {
    Context {
        vars: VARS.lock().clone(),
        funs: FUNS.lock().clone(),
        positional: replace_positional(args),
        arg0: core::mem::replace(&mut ARG0.lock(), String::from(name)),
        locals: core::mem::take(&mut *LOCALS.lock()),
        exported: EXPORTED.lock().clone(),
        errexit: errexit(),
        xtrace: xtrace(),
    }
}

/// Leave a script context: pending control flow is dropped and the caller's state
/// comes back exactly as it was.
pub fn leave_script(context: Context) {
    reset_flow();
    EXIT_REQUEST.lock().take();
    *VARS.lock() = context.vars;
    *FUNS.lock() = context.funs;
    *POSITIONAL.lock() = context.positional;
    *ARG0.lock() = context.arg0;
    *LOCALS.lock() = context.locals;
    *EXPORTED.lock() = context.exported;
    set_errexit(context.errexit);
    set_xtrace(context.xtrace);
}

// ── Shell functions ──────────────────────────────────────────────────────────

/// Define (or redefine) `name`; `false` when [`MAX_FUNS`] functions already exist.
pub fn define_function(name: &str, body: &Ast) -> bool {
    let mut funs = FUNS.lock();
    if let Some(slot) = funs.iter_mut().find(|(k, _)| k == name) {
        slot.1 = body.clone();
        return true;
    }
    if funs.len() >= MAX_FUNS {
        return false;
    }
    funs.push((String::from(name), body.clone()));
    true
}

/// Names of the defined shell functions (Tab completion).
pub fn function_names() -> Vec<String> {
    FUNS.lock().iter().map(|(name, _)| name.clone()).collect()
}

pub fn has_function(name: &str) -> bool {
    FUNS.lock().iter().any(|(k, _)| k == name)
}

/// A copy of `name`'s body (the call runs without holding the table).
pub fn get_function(name: &str) -> Option<Ast> {
    FUNS.lock()
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, body)| body.clone())
}

// ── Control signals ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoopSignal {
    None,
    Break,
    Continue,
}

pub fn set_loop_signal(signal: LoopSignal) {
    *LOOP_SIGNAL.lock() = signal;
}

/// Read and clear the pending loop signal.
pub fn take_loop_signal() -> LoopSignal {
    let mut signal = LOOP_SIGNAL.lock();
    core::mem::replace(&mut signal, LoopSignal::None)
}

pub fn request_exit(code: i32) {
    *EXIT_REQUEST.lock() = Some(code);
}

/// Read and clear a pending `exit` request (the REPL, a script run, `$(…)`).
pub fn take_exit_request() -> Option<i32> {
    EXIT_REQUEST.lock().take()
}

pub fn request_return(code: i32) {
    *RETURN_REQUEST.lock() = Some(code);
}

/// Read and clear a pending `return`.
pub fn take_return() -> Option<i32> {
    RETURN_REQUEST.lock().take()
}

/// True while `break`, `continue`, `return` or `exit` is unwinding: the rest of a
/// command list is skipped.
pub fn flow_pending() -> bool {
    *LOOP_SIGNAL.lock() != LoopSignal::None
        || RETURN_REQUEST.lock().is_some()
        || EXIT_REQUEST.lock().is_some()
}

/// Drop a `break`/`continue`/`return` nothing consumed (a new prompt line starts clean).
pub fn reset_flow() {
    *LOOP_SIGNAL.lock() = LoopSignal::None;
    RETURN_REQUEST.lock().take();
}

/// True while executing the command of an `Ast::Background` (`cmd &`).
///
/// A backgrounded EXTERNAL cell (e.g. `httpd 9092 /file &`) must NOT be
/// `sys_wait`'d — httpd loops forever, so waiting parks the shell in `sys_wait`
/// indefinitely and no subsequent command runs (the symptom: a second `vwrite`
/// after `httpd &` never executed, so httpd kept serving stale content). When
/// set, `spawn_external` returns right after spawn. Built-ins are unaffected —
/// they run synchronously in the shell task either way.
pub fn bg_spawn() -> bool {
    BG_SPAWN.load(Ordering::SeqCst)
}

pub fn set_bg_spawn(value: bool) {
    BG_SPAWN.store(value, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::{pick_stdin, StdinPick};

    #[test]
    fn session_stdin_goes_only_to_a_command_without_its_own() {
        // A one-shot's Stdin grant wins: a one-shot has no session.
        assert_eq!(pick_stdin(true, false, true), StdinPick::OneShot);
        assert_eq!(pick_stdin(true, true, false), StdinPick::OneShot);
        // No pipe, no redirect: the SSH exec client's bytes.
        assert_eq!(pick_stdin(false, false, true), StdinPick::Session);
        // A pipe or `< FILE` (even an empty one) is the command's stdin.
        assert_eq!(pick_stdin(false, true, true), StdinPick::Pipe);
        // No session stdin (an interactive shell, or already read): the pipe bytes or empty.
        assert_eq!(pick_stdin(false, false, false), StdinPick::Pipe);
    }
}
