// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Tier-2 cross-platform (`std`, Pure Safe Rust, 0 C/C++ FFI) formal verification engine.
//!
//! Coordinates sandboxed verifier execution (`CommandRunner` over Host / WSL2 / Container / Mock),
//! untrusted bundle auditing (`bundle_guard`), SMT-LIB2 non-vacuity and `WeakSpec` mutation sanity
//! (`vacuity_smt`, `mutation_sanity`), filesystem Merkle freshness (`freshness`), Lean 4 kernel
//! replay (`lean_replay`), human-attested `PartialVerified` fallback (`manual_fallback`), and
//! multi-language verifier adapters (`adapters`).

#![forbid(unsafe_code)]

pub mod adapters;
pub mod bundle_guard;
pub mod freshness;
pub mod lean_replay;
pub mod manual_fallback;
pub mod mutation_sanity;
pub mod runner;
pub mod vacuity_smt;
