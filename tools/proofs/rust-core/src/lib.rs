//! Formal Verus proofs for Cellos core Rust security invariants (Phase 02).
//!
//! Covers:
//!   1. `hypha_workspace_proofs` — lexical path confinement (`cells/apps/hypha/tools/fs/src/workspace.rs`)
//!   2. `charge_journal_proofs`  — anti-equivocation slot selection & streaming head-digest framing
//!                                 (`libs/durable-charge-journal/src/{slot_select,head_record}.rs`)
//!   3. `cspace_model_proofs`    — principal discrimination, status bijection, and bounded lineage
//!                                 revocation (`kernel/src/cell/cspace.rs`)

pub mod hypha_workspace_proofs;
pub mod charge_journal_proofs;
pub mod cspace_model_proofs;
