//! Every OS call a run suspends with, answered by the cell.
//!
//! Files go to `fs_calls`; `import` reads `.py` files the same way (so the same
//! path policy applies); the clock, entropy and sleep are answered here; the
//! environment is empty. Anything else gets Monty's own "not supported" answer.

use std::time::Duration;

use monty_types::{
    find_module_file, ExcType, ExtFunctionResult, ModuleRead, MontyException, MontyObject,
    MontyPath, OsFunctionCall,
};

use crate::budget::Budget;
use crate::clock::{now_reply, time_reply, today_reply, Clock};
use crate::fs_calls::Files;

/// Largest `os.urandom(n)` answered in one call.
const MAX_URANDOM: u64 = 1024 * 1024;

pub struct Host {
    pub files: Files,
    pub clock: Clock,
    /// Bounds of the run in progress (`Budget::start` at each run and REPL line).
    pub budget: Budget,
}

impl Host {
    /// Before `call` is answered: the uncatchable end of a run that is out of
    /// time or sleep (`budget`). The caller aborts the run with it.
    pub fn refuse(&self, call: &OsFunctionCall) -> Option<MontyException> {
        use OsFunctionCall as C;
        let sleeping = matches!(
            call,
            C::Sleep(_) | C::SystemSleep(_) | C::AsyncSleep(_) | C::AsyncSystemSleep(_)
        );
        self.budget.refuse(monotonic_ns(), sleeping)
    }

    pub fn answer(&mut self, call: OsFunctionCall) -> ExtFunctionResult {
        use OsFunctionCall as C;
        let call = match self.files.answer(call) {
            Ok(reply) => return reply,
            Err(call) => call,
        };
        // A top-level import searches the cwd (Monty's search path); a package
        // submodule its package directory. Both are read like `open()`.
        if let C::Import(args) = &call {
            let found = find_module_file(args, |path| {
                let read = C::ReadText(MontyPath::new(path.to_owned()));
                match self.files.answer(read) {
                    Ok(reply) => ModuleRead::from_result(reply),
                    Err(_) => ModuleRead::NotHandled,
                }
            });
            return found.unwrap_or_else(|| call.no_handler_result());
        }
        match call {
            C::Getenv(args) => ExtFunctionResult::Return(args.default),
            C::GetEnviron => ExtFunctionResult::Return(MontyObject::dict([])),
            C::Time(_) => time_reply(self.now()).into(),
            C::DateToday => today_reply(self.now()).into(),
            C::DateTimeNow(tz) => now_reply(self.now(), tz).into(),
            C::Urandom(args) => urandom(args.size),
            // Monty caps one delay (10 s); the run's own sleep and time
            // budgets are charged here (`budget`).
            C::Sleep(delay)
            | C::SystemSleep(delay)
            | C::AsyncSleep(delay)
            | C::AsyncSystemSleep(delay) => {
                sleep(self.budget.grant(monotonic_ns(), delay));
                MontyObject::none().into()
            }
            // `os.walk`, `os.scandir`, `glob`: one bounded subtree read that
            // the handle-only VFS walk does not offer yet. Monty's default
            // answer for a path call would be a misleading PermissionError.
            C::Scan(_) => ExtFunctionResult::Error(MontyException::new(
                ExcType::NotImplementedError,
                Some("os.walk, os.scandir and glob are not supported here; use os.listdir or Path.iterdir".to_owned()),
            )),
            other => other.no_handler_result(),
        }
    }

    fn now(&self) -> u64 {
        self.clock.unix_ns(monotonic_ns())
    }
}

fn urandom(size: u64) -> ExtFunctionResult {
    if size > MAX_URANDOM {
        return ExtFunctionResult::Error(MontyException::new(
            ExcType::ValueError,
            Some(format!("os.urandom: at most {MAX_URANDOM} bytes per call")),
        ));
    }
    let mut bytes = vec![0u8; size as usize];
    match pycell::entropy::fill(&mut bytes, random_source) {
        Ok(()) => MontyObject::bytes(bytes).into(),
        Err(_) => ExtFunctionResult::Error(MontyException::new(
            ExcType::OSError,
            Some("os.urandom: no entropy source".to_owned()),
        )),
    }
}

#[cfg(target_os = "cellos")]
fn random_source(buf: &mut [u8]) -> usize {
    ostd::syscall::sys_get_random(buf)
}

#[cfg(target_os = "cellos")]
pub fn monotonic_ns() -> u64 {
    ostd::session::monotonic_ns().unwrap_or(0)
}

#[cfg(target_os = "cellos")]
fn sleep(delay: Duration) {
    std::thread::sleep(delay);
}

// Host test builds: the dispatcher compiles, nothing here runs.
#[cfg(not(target_os = "cellos"))]
fn random_source(_: &mut [u8]) -> usize {
    0
}

#[cfg(not(target_os = "cellos"))]
pub fn monotonic_ns() -> u64 {
    0
}

#[cfg(not(target_os = "cellos"))]
fn sleep(_: Duration) {}
