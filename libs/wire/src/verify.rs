// SPDX-License-Identifier: Apache-2.0
//! `cellos.verify` v1 — Typed C2C Formal Verification Wire Protocol (`CPW1`).
//!
//! Thin re-export of `cellproof_core::wire` (Tier-1 `no_std`, zero external dependencies)
//! combined with Cellos's `verify_schema` C2C descriptor (`C2C_DESCRIPTOR`,
//! `VERIFY_SCHEMA_DIGEST`, `VERIFY_SERVICE_ID`).

#![forbid(unsafe_code)]

pub use crate::verify_schema::{
    C2C_DESCRIPTOR, VERIFY_SCHEMA_DIGEST, VERIFY_SCHEMA_DIGEST8, VERIFY_SERVICE_ID,
};
pub use cellproof_core::wire::*;
