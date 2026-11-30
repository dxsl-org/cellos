//! One program (a script or `-c CODE`) from start to finish.
//!
//! `MontyRun::run` refuses every OS call, so the run is driven by `start` and a
//! resume loop that hands each suspension to the host.

use monty::{MontyRun, RunProgress};
use monty_types::{
    DateTimeSource, ExcType, ExtFunctionResult, MontyException, NameLookupResult, OsPolicy,
    PrintWriter, ResourceLimits, ResourceTracker,
};

use crate::budget::Budget;
use crate::oscall::{monotonic_ns, Host};
use crate::output::Output;

/// The PAL has no `SystemTime`: every clock read comes to the host (`clock`).
pub fn os_policy() -> OsPolicy {
    OsPolicy {
        datetime: DateTimeSource::CallHost,
        ..OsPolicy::default()
    }
}

/// Compile and run `source`; `Err` is the uncaught exception (a syntax error
/// included).
pub fn run_program(
    name: &str,
    source: String,
    host: &mut Host,
    out: &mut Output,
    limits: ResourceLimits,
) -> Result<(), MontyException> {
    let mut runner =
        MontyRun::new(source, name, vec![], pycell::compile_options())?.with_os_policy(os_policy());
    runner.set_cwd(host.files.policy.cwd());
    host.budget = Budget::start(
        monotonic_ns(),
        limits.max_feed_duration,
        limits.max_total_sleep,
    );
    let mut progress = runner.start(
        vec![],
        ResourceTracker::new(limits),
        PrintWriter::Callback(out),
    )?;
    loop {
        progress = match progress {
            RunProgress::Complete(_) => return Ok(()),
            RunProgress::OsCall(call) => match host.refuse(&call.function_call) {
                Some(end) => call.abort(end, PrintWriter::Callback(out))?,
                None => call.resume_with(PrintWriter::Callback(out), |c| host.answer(c))?,
            },
            // No host names or functions are offered: an unknown name is a
            // NameError, an external call cannot happen.
            RunProgress::NameLookup(lookup) => {
                lookup.resume(NameLookupResult::Undefined, PrintWriter::Callback(out))?
            }
            RunProgress::FunctionCall(call) => {
                let name = call.function_name.clone();
                call.resume(
                    ExtFunctionResult::NotFound(name),
                    PrintWriter::Callback(out),
                )?
            }
            // Only a host that answers with a future can block every task.
            RunProgress::ResolveFutures(_) => return Err(no_futures()),
        }
    }
}

pub fn no_futures() -> MontyException {
    MontyException::new(
        ExcType::RuntimeError,
        Some("internal error: no pending futures to resolve".to_owned()),
    )
}
