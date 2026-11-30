//! Tier 2 witness: Monty (pydantic/monty) running fixed Python in an
//! `UNTRUSTED` std cell on the CellOS rust-std PAL.
//!
//! Proves the port, not the sandbox: the Python here is trusted. Memory is
//! counted (`counting_alloc`) so `max_memory` raises `MemoryError`; the PAL
//! heap is the hard limit. Boot it with `scripts/x86/qemu-monty-smoke.sh`.
//!
//! Every compile uses `source_scan_threshold = 0`: on cellos ruff's parser has no
//! `stacker` (third_party/monty patch 0001), so Monty's nesting pre-scan is what
//! bounds parser recursion on this cell's native stack.
#![cfg_attr(not(test), no_main)]
#![deny(unsafe_code)]

extern crate ostd;

mod counting_alloc;
mod entropy;
mod limits;

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: counting_alloc::Counting = counting_alloc::Counting;

use std::time::Duration;

use monty::MontyRun;
use monty_types::{CompileOptions, MontyObject, PrintWriter, ResourceLimits, ResourceTracker};

abi::declare_manifest!(
    block_io = false,
    network = false,
    spawn = false,
    tier = abi::manifest::PROTECTION_CLASS_UNTRUSTED
);

// Monty runs single-threaded: no Spawn/Wait. The PAL still needs TLS, futex,
// time, yield and entropy.
abi::declare_syscalls![
    Log,
    Yield,
    GetTime,
    GetRandom,
    SetTlsBase,
    FutexWait,
    FutexWake,
    GetCpuCount
];

ostd::cell_main!(extern "C" cell_main);

/// Release builds accept up to this depth (`monty::parse::MAX_NESTING_DEPTH`).
const NESTING_LIMIT: usize = 200;

fn compile_options() -> CompileOptions {
    CompileOptions {
        source_scan_threshold: 0,
        ..CompileOptions::default()
    }
}

fn run(name: &str, code: String, limits: ResourceLimits) -> Result<MontyObject, String> {
    let mut runner =
        MontyRun::new(code, name, vec![], compile_options()).map_err(|e| e.to_string())?;
    runner
        .run(vec![], ResourceTracker::new(limits), PrintWriter::Stdout)
        .map_err(|e| e.to_string())
}

fn nested(depth: usize) -> String {
    format!("{}1{}", "(".repeat(depth), ")".repeat(depth))
}

/// One case: print its marker on success, the failure and `FAIL` otherwise.
fn check(case: &str, ok: Result<(), String>) -> bool {
    match ok {
        Ok(()) => {
            println!("[monty-smoke] {case} PASS");
            true
        }
        Err(why) => {
            println!("[monty-smoke] {case} FAIL: {why}");
            false
        }
    }
}

fn expect_value(code: &str, want: MontyObject) -> Result<(), String> {
    let got = run("case.py", code.to_owned(), ResourceLimits::default())?;
    if got == want {
        Ok(())
    } else {
        Err(format!("got {got:?}"))
    }
}

fn cell_main() {
    println!("[monty-smoke] start");
    limits::arm();
    let fib = "def fib(n):\n    return n if n <= 1 else fib(n - 1) + fib(n - 2)\nfib(10)";

    let results = [
        check("fib", expect_value(fib, MontyObject::int(55))),
        // ruff recurses on the native stack up to the limit; this must not fault.
        check(
            "nesting-at-limit",
            expect_value(&nested(NESTING_LIMIT), MontyObject::int(1)),
        ),
        check(
            "nesting-over-limit",
            match run("deep.py", nested(10_000), ResourceLimits::default()) {
                Err(e) if e.contains("too deeply nested") => Ok(()),
                other => Err(format!("expected SyntaxError, got {other:?}")),
            },
        ),
        // Wiring only: the test-hooks kernel serves GetRandom from dev-weak-rng.
        // The fail-closed path is covered by entropy's host tests.
        check(
            "random",
            expect_value(
                "import random\nr = random.random()\n0 <= r < 1",
                MontyObject::bool(true),
            ),
        ),
        // jiter's scalar paths (its SSE2 paths are compiled out on this target):
        // long digit runs, a float, a bigint and an escaped string.
        check(
            "json",
            expect_value(
                "import json\nv = json.loads('[123456789012345678901234567890, 2.5, \"a\\\\u00e9b\"]')\nv[0] == 123456789012345678901234567890 and v[1] == 2.5 and v[2] == 'a\\u00e9b'",
                MontyObject::bool(true),
            ),
        ),
        // The defaults table with a short `--timeout`.
        check(
            "feed-timeout",
            match run(
                "spin.py",
                "while True: pass".to_owned(),
                limits::defaults(Some(Duration::from_millis(500))),
            ) {
                Err(e) if e.contains("feed time limit exceeded") => Ok(()),
                other => Err(format!("expected TimeoutError, got {other:?}")),
            },
        ),
        // More than the old fixed 4 MiB PAL heap, live at once.
        check(
            "heap-over-4mib",
            expect_value(
                "s = 'x' * (5 * 1024 * 1024)\nlen(s)",
                MontyObject::int(5 * 1024 * 1024),
            ),
        ),
        // 100 000 live objects: an allocator that walks every block per call
        // (the pre-P1 PAL heap) cannot finish this inside the bound.
        check(
            "heap-throughput",
            match run(
                "many.py",
                "items = [str(i) for i in range(100000)]\nlen(items)".to_owned(),
                ResourceLimits {
                    max_feed_duration: Some(Duration::from_secs(30)),
                    ..ResourceLimits::default()
                },
            ) {
                Ok(v) if v == MontyObject::int(100_000) => Ok(()),
                other => Err(format!("got {other:?}")),
            },
        ),
        // The defaults the python cell runs with: ordinary code is unaffected...
        check(
            "defaults-run",
            match run("fib.py", fib.to_owned(), limits::defaults(Some(limits::DEFAULT_TIMEOUT))) {
                Ok(v) if v == MontyObject::int(55) => Ok(()),
                other => Err(format!("got {other:?}")),
            },
        ),
        // ...and a request past the soft limit is a Python MemoryError.
        check(
            "memory-soft",
            match run(
                "big.py",
                "x = [0] * 100_000_000".to_owned(),
                limits::defaults(Some(limits::DEFAULT_TIMEOUT)),
            ) {
                Err(e) if e.contains("MemoryError") => Ok(()),
                other => Err(format!("expected MemoryError, got {other:?}")),
            },
        ),
    ];

    if results.iter().all(|&ok| ok) {
        println!("[monty-smoke] PASS");
    } else {
        println!("[monty-smoke] FAIL");
    }

    // Last, because it ends the cell: with no soft limit, exhausting the PAL
    // heap must exit 137 with a reason (counting_alloc), not fault.
    println!("[monty-smoke] hard-limit start");
    let outcome = run(
        "bomb.py",
        "s = 'x' * (64 * 1024 * 1024)".to_owned(),
        ResourceLimits::default(),
    );
    println!("[monty-smoke] hard-limit FAIL: returned {outcome:?}");
}
