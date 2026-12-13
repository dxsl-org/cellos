#![no_std]
#![no_main]
#![forbid(unsafe_code)]
extern crate alloc;
extern crate ostd;

use alloc::vec::Vec;

ostd::cell_main!(cell_main);

/// env — print the fixed system pairs, then the environment the launcher passed in
/// this cell's invocation context (the shell's exported variables, P2.6).
fn cell_main() {
    let output = ostd::io::ProcessOutput::read_own().unwrap_or_else(|_| ostd::syscall::sys_exit(1));
    let deadline = match ostd::session::monotonic_ns()
        .ok()
        .and_then(|now| now.checked_add(30_000_000_000))
    {
        Some(deadline) if deadline != u64::MAX => deadline,
        _ => ostd::syscall::sys_exit(1),
    };
    let mut text: Vec<u8> = Vec::new();
    text.extend_from_slice(b"PATH=/bin\nSHELL=/bin/cellbox\nOS=Cellos\nVERSION=0.2.1\n");
    if let Ok(context) = ostd::child_context::ChildContext::read_own() {
        for (key, value) in context.environment() {
            text.extend_from_slice(key.as_bytes());
            text.push(b'=');
            text.extend_from_slice(value.as_bytes());
            text.push(b'\n');
        }
    }
    if output.stdout().write_all(&text, deadline).is_err() {
        ostd::syscall::sys_exit(1);
    }
    ostd::syscall::sys_exit(0);
}
