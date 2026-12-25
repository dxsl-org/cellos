// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Tier-1 `no_std + alloc` core library for CellProof formal verification.
//!
//! Zero OS/I/O/C-FFI dependencies. Default feature set (`default = []`) has **zero**
//! third-party dependencies so bare-metal consumers (`libs/wire`, `/bin/cellbox`,
//! `hypha-tool-spec`) keep minimal binary size and Tier-1 closure footprints.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod anticheat;
pub mod lexer;
pub mod receipt;
pub mod spec_guard;
pub mod subsets;
pub mod vacuity_ast;
pub mod wire;
