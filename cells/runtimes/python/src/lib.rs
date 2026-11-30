//! What the `python` and `monty-smoke` cells share: the counted global
//! allocator, the default resource limits and the entropy backend.
//!
//! Each binary installs `counting_alloc::Counting` as its `#[global_allocator]`
//! and calls `limits::arm()` before its first run.
#![deny(unsafe_code)]

pub mod counting_alloc;
pub mod entropy;
pub mod limits;

use monty_types::CompileOptions;

/// Options for every compile on cellos.
///
/// `source_scan_threshold = 0`: ruff's parser has no `stacker` on cellos
/// (third_party/monty patch 0001), so Monty's nesting pre-scan is what bounds
/// parser recursion on the cell's native stack, for every source size.
#[must_use]
pub fn compile_options() -> CompileOptions {
    CompileOptions {
        source_scan_threshold: 0,
        ..CompileOptions::default()
    }
}
