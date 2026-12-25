// SPDX-License-Identifier: Apache-2.0
//! `cellos.verify` v1 — Typed C2C Formal Verification Wire Protocol (`CPW1`).
//!
//! Extends `libs/wire` without touching frozen `libs/abi` or `libs/types` (Law 1 exempt per
//! `docs/code-standards.md:41`). Enforces bounded lengths before allocation, explicit
//! timeouts/verdicts (no silent replay of uncertain or timed-out solver runs), and honest
//! `PartialVerified` (`< 100%`) vs `Proved` (`V1..V4`) assurance reporting.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

pub use crate::verify_schema::{
    C2C_DESCRIPTOR, VERIFY_SCHEMA_DIGEST, VERIFY_SCHEMA_DIGEST8, VERIFY_SERVICE_ID,
};

pub const MAGIC: [u8; 4] = *b"CPW1";
pub const VERSION: u8 = 1;

pub const REQUEST_HEADER_LEN: usize = 96;
pub const CANCEL_FRAME_LEN: usize = 16;
pub const REPLY_HEADER_LEN: usize = 128;
pub const PROOF_NOTE_LEN: usize = 64;

pub const MAX_SOURCE_BUNDLE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_TIMEOUT_MS: u32 = 300_000;
pub const MAX_OBLIGATIONS: usize = 256;
pub const MAX_IDENT_BYTES: usize = 128;
pub const MAX_DETAIL_BYTES: usize = 512;

pub const REQ_FLAG_ALLOW_PARTIAL_MANUAL: u16 = 1 << 0;
const REQ_FLAGS_KNOWN: u16 = REQ_FLAG_ALLOW_PARTIAL_MANUAL;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    SubmitJob = 1,
    CancelJob = 2,
    JobReply = 3,
}

impl FrameKind {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::SubmitJob),
            2 => Some(Self::CancelJob),
            3 => Some(Self::JobReply),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyLanguage {
    Rust = 1,
    C = 2,
    Cpp = 3,
    Zig = 4,
    Python = 5,
    Lean4Manual = 6,
}

impl VerifyLanguage {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Rust),
            2 => Some(Self::C),
            3 => Some(Self::Cpp),
            4 => Some(Self::Zig),
            5 => Some(Self::Python),
            6 => Some(Self::Lean4Manual),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Zig => "zig",
            Self::Python => "python",
            Self::Lean4Manual => "lean4",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyTargetTier {
    L2Bmc = 1,
    L3Contract = 2,
    L4Foundational = 3,
    V4BinaryX86 = 4,
}

impl VerifyTargetTier {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::L2Bmc),
            2 => Some(Self::L3Contract),
            3 => Some(Self::L4Foundational),
            4 => Some(Self::V4BinaryX86),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L2Bmc => "L2",
            Self::L3Contract => "L3",
            Self::L4Foundational => "L4",
            Self::V4BinaryX86 => "V4",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssuranceLevelWire {
    V0 = 0,
    PartialVerified = 1,
    V1 = 2,
    V2 = 3,
    V3 = 4,
    V4 = 5,
}

impl AssuranceLevelWire {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::V0),
            1 => Some(Self::PartialVerified),
            2 => Some(Self::V1),
            3 => Some(Self::V2),
            4 => Some(Self::V3),
            5 => Some(Self::V4),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V0 => "V0",
            Self::PartialVerified => "PartialVerified",
            Self::V1 => "V1",
            Self::V2 => "V2",
            Self::V3 => "V3",
            Self::V4 => "V4",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyVerdict {
    Proved = 1,
    PartialVerified = 2,
    Counterexample = 3,
    SubsetRefused = 4,
    AntiCheatBlocked = 5,
    VacuousSpec = 6,
    Timeout = 7,
    ToolUnavailable = 8,
    PayloadTooLarge = 9,
    SecurityRefused = 10,
    Cancelled = 11,
    Failed = 12,
}

impl VerifyVerdict {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Proved),
            2 => Some(Self::PartialVerified),
            3 => Some(Self::Counterexample),
            4 => Some(Self::SubsetRefused),
            5 => Some(Self::AntiCheatBlocked),
            6 => Some(Self::VacuousSpec),
            7 => Some(Self::Timeout),
            8 => Some(Self::ToolUnavailable),
            9 => Some(Self::PayloadTooLarge),
            10 => Some(Self::SecurityRefused),
            11 => Some(Self::Cancelled),
            12 => Some(Self::Failed),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "Proved",
            Self::PartialVerified => "PartialVerified",
            Self::Counterexample => "Counterexample",
            Self::SubsetRefused => "SubsetRefused",
            Self::AntiCheatBlocked => "AntiCheatBlocked",
            Self::VacuousSpec => "VacuousSpec",
            Self::Timeout => "Timeout",
            Self::ToolUnavailable => "ToolUnavailable",
            Self::PayloadTooLarge => "PayloadTooLarge",
            Self::SecurityRefused => "SecurityRefused",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationKindWire {
    Safety = 1,
    Contract = 2,
    VacuitySat = 3,
    Theorem = 4,
    BinaryEquiv = 5,
}

impl ObligationKindWire {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Safety),
            2 => Some(Self::Contract),
            3 => Some(Self::VacuitySat),
            4 => Some(Self::Theorem),
            5 => Some(Self::BinaryEquiv),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safety => "safety",
            Self::Contract => "contract",
            Self::VacuitySat => "vacuity_sat",
            Self::Theorem => "theorem",
            Self::BinaryEquiv => "binary_equiv",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationStatusWire {
    Proved = 1,
    Residual = 2,
    Counterexample = 3,
    Timeout = 4,
    Failed = 5,
}

impl ObligationStatusWire {
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Proved),
            2 => Some(Self::Residual),
            3 => Some(Self::Counterexample),
            4 => Some(Self::Timeout),
            5 => Some(Self::Failed),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "Proved",
            Self::Residual => "Residual",
            Self::Counterexample => "Counterexample",
            Self::Timeout => "Timeout",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Truncated,
    BadMagic,
    UnsupportedVersion,
    UnknownTag,
    ReservedNonZero,
    OversizedField,
    TrailingBytes,
    InvalidUtf8,
    InvalidInvariant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyJobRequest {
    pub job_id: u64,
    pub language: VerifyLanguage,
    pub target_tier: VerifyTargetTier,
    pub allow_partial_manual: bool,
    pub timeout_ms: u32,
    pub spec_sha256: [u8; 32],
    pub source_bundle_sha256: [u8; 32],
    pub function: String,
    pub bundle: Vec<u8>,
}

impl VerifyJobRequest {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMEOUT_MS {
            return Err(WireError::InvalidInvariant);
        }
        if self.function.is_empty() || self.function.len() > MAX_IDENT_BYTES {
            return Err(WireError::OversizedField);
        }
        if self.bundle.is_empty() || self.bundle.len() > MAX_SOURCE_BUNDLE_BYTES {
            return Err(WireError::OversizedField);
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        self.validate()?;
        let fn_bytes = self.function.as_bytes();
        let total = REQUEST_HEADER_LEN + fn_bytes.len() + self.bundle.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(FrameKind::SubmitJob as u8);
        out.push(self.language as u8);
        out.push(self.target_tier as u8);
        let flags: u16 = if self.allow_partial_manual {
            REQ_FLAG_ALLOW_PARTIAL_MANUAL
        } else {
            0
        };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved_u16
        out.extend_from_slice(&self.timeout_ms.to_le_bytes());
        out.extend_from_slice(&self.job_id.to_le_bytes());
        out.extend_from_slice(&self.spec_sha256);
        out.extend_from_slice(&self.source_bundle_sha256);
        out.extend_from_slice(&(fn_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(self.bundle.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0u8, 0u8]); // reserved_tail
        debug_assert_eq!(out.len(), REQUEST_HEADER_LEN);
        out.extend_from_slice(fn_bytes);
        out.extend_from_slice(&self.bundle);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < REQUEST_HEADER_LEN {
            return Err(WireError::Truncated);
        }
        if buf[0..4] != MAGIC {
            return Err(WireError::BadMagic);
        }
        if buf[4] != VERSION {
            return Err(WireError::UnsupportedVersion);
        }
        if FrameKind::from_wire(buf[5]) != Some(FrameKind::SubmitJob) {
            return Err(WireError::UnknownTag);
        }
        let language = VerifyLanguage::from_wire(buf[6]).ok_or(WireError::UnknownTag)?;
        let target_tier = VerifyTargetTier::from_wire(buf[7]).ok_or(WireError::UnknownTag)?;
        let flags = u16::from_le_bytes([buf[8], buf[9]]);
        let reserved_u16 = u16::from_le_bytes([buf[10], buf[11]]);
        if (flags & !REQ_FLAGS_KNOWN) != 0 || reserved_u16 != 0 || buf[94] != 0 || buf[95] != 0 {
            return Err(WireError::ReservedNonZero);
        }
        let timeout_ms = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let job_id = u64::from_le_bytes(buf[16..24].try_into().unwrap());
        let spec_sha256: [u8; 32] = buf[24..56].try_into().unwrap();
        let source_bundle_sha256: [u8; 32] = buf[56..88].try_into().unwrap();
        let fn_len = u16::from_le_bytes([buf[88], buf[89]]) as usize;
        let bundle_len = u32::from_le_bytes([buf[90], buf[91], buf[92], buf[93]]) as usize;

        if fn_len == 0
            || fn_len > MAX_IDENT_BYTES
            || bundle_len == 0
            || bundle_len > MAX_SOURCE_BUNDLE_BYTES
        {
            return Err(WireError::OversizedField);
        }
        let expected_total = REQUEST_HEADER_LEN
            .checked_add(fn_len)
            .and_then(|v| v.checked_add(bundle_len))
            .ok_or(WireError::OversizedField)?;
        if buf.len() < expected_total {
            return Err(WireError::Truncated);
        }
        if buf.len() > expected_total {
            return Err(WireError::TrailingBytes);
        }
        let fn_str = core::str::from_utf8(&buf[REQUEST_HEADER_LEN..REQUEST_HEADER_LEN + fn_len])
            .map_err(|_| WireError::InvalidUtf8)?;
        let bundle = buf[REQUEST_HEADER_LEN + fn_len..expected_total].to_vec();

        let req = Self {
            job_id,
            language,
            target_tier,
            allow_partial_manual: (flags & REQ_FLAG_ALLOW_PARTIAL_MANUAL) != 0,
            timeout_ms,
            spec_sha256,
            source_bundle_sha256,
            function: String::from(fn_str),
            bundle,
        };
        req.validate()?;
        Ok(req)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelVerifyJob {
    pub job_id: u64,
}

impl CancelVerifyJob {
    pub fn encode(&self) -> [u8; CANCEL_FRAME_LEN] {
        let mut out = [0u8; CANCEL_FRAME_LEN];
        out[0..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = FrameKind::CancelJob as u8;
        out[8..16].copy_from_slice(&self.job_id.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < CANCEL_FRAME_LEN {
            return Err(WireError::Truncated);
        }
        if buf.len() > CANCEL_FRAME_LEN {
            return Err(WireError::TrailingBytes);
        }
        if buf[0..4] != MAGIC {
            return Err(WireError::BadMagic);
        }
        if buf[4] != VERSION {
            return Err(WireError::UnsupportedVersion);
        }
        if FrameKind::from_wire(buf[5]) != Some(FrameKind::CancelJob) {
            return Err(WireError::UnknownTag);
        }
        if buf[6] != 0 || buf[7] != 0 {
            return Err(WireError::ReservedNonZero);
        }
        let job_id = u64::from_le_bytes(buf[8..16].try_into().unwrap());
        Ok(Self { job_id })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObligationStatusRecord {
    pub function: String,
    pub kind: ObligationKindWire,
    pub status: ObligationStatusWire,
    pub elapsed_ms: u32,
    pub solver: String,
    pub detail: String,
}

impl ObligationStatusRecord {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.function.is_empty()
            || self.function.len() > MAX_IDENT_BYTES
            || self.solver.is_empty()
            || self.solver.len() > MAX_IDENT_BYTES
            || self.detail.len() > MAX_DETAIL_BYTES
        {
            return Err(WireError::OversizedField);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyJobReply {
    pub job_id: u64,
    pub verdict: VerifyVerdict,
    pub assurance: AssuranceLevelWire,
    pub proved_count: u16,
    pub total_count: u16,
    pub residual_count: u16,
    pub elapsed_ms: u32,
    pub summary: String,
    pub counterexample: String,
    pub proof_note: [u8; PROOF_NOTE_LEN],
    pub worker_sig_tag: [u8; 32],
    pub obligations: Vec<ObligationStatusRecord>,
}

impl VerifyJobReply {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.summary.len() > MAX_DETAIL_BYTES
            || self.counterexample.len() > MAX_DETAIL_BYTES
            || self.obligations.len() > MAX_OBLIGATIONS
        {
            return Err(WireError::OversizedField);
        }
        for ob in &self.obligations {
            ob.validate()?;
        }
        match self.verdict {
            VerifyVerdict::Proved => {
                if !matches!(
                    self.assurance,
                    AssuranceLevelWire::V1
                        | AssuranceLevelWire::V2
                        | AssuranceLevelWire::V3
                        | AssuranceLevelWire::V4
                ) {
                    return Err(WireError::InvalidInvariant);
                }
                if self.residual_count != 0
                    || self.total_count == 0
                    || self.proved_count != self.total_count
                {
                    return Err(WireError::InvalidInvariant);
                }
            }
            VerifyVerdict::PartialVerified => {
                if self.assurance != AssuranceLevelWire::PartialVerified
                    || self.residual_count == 0
                    || self.proved_count == 0
                    || self.proved_count >= self.total_count
                {
                    return Err(WireError::InvalidInvariant);
                }
            }
            _ => {
                if self.assurance != AssuranceLevelWire::V0 {
                    return Err(WireError::InvalidInvariant);
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        self.validate()?;
        let sum_bytes = self.summary.as_bytes();
        let cex_bytes = self.counterexample.as_bytes();
        let mut out = Vec::with_capacity(REPLY_HEADER_LEN + sum_bytes.len() + cex_bytes.len() + 64);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(FrameKind::JobReply as u8);
        out.push(self.verdict as u8);
        out.push(self.assurance as u8);
        out.extend_from_slice(&self.proved_count.to_le_bytes());
        out.extend_from_slice(&self.total_count.to_le_bytes());
        out.extend_from_slice(&self.residual_count.to_le_bytes());
        out.extend_from_slice(&(self.obligations.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.job_id.to_le_bytes());
        out.extend_from_slice(&self.elapsed_ms.to_le_bytes());
        out.extend_from_slice(&(sum_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cex_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.proof_note);
        out.extend_from_slice(&self.worker_sig_tag);
        debug_assert_eq!(out.len(), REPLY_HEADER_LEN);
        out.extend_from_slice(sum_bytes);
        out.extend_from_slice(cex_bytes);
        for ob in &self.obligations {
            let fn_b = ob.function.as_bytes();
            let sol_b = ob.solver.as_bytes();
            let det_b = ob.detail.as_bytes();
            out.extend_from_slice(&(fn_b.len() as u16).to_le_bytes());
            out.push(ob.kind as u8);
            out.push(ob.status as u8);
            out.extend_from_slice(&ob.elapsed_ms.to_le_bytes());
            out.extend_from_slice(&(sol_b.len() as u16).to_le_bytes());
            out.extend_from_slice(&(det_b.len() as u16).to_le_bytes());
            out.extend_from_slice(fn_b);
            out.extend_from_slice(sol_b);
            out.extend_from_slice(det_b);
        }
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < REPLY_HEADER_LEN {
            return Err(WireError::Truncated);
        }
        if buf[0..4] != MAGIC {
            return Err(WireError::BadMagic);
        }
        if buf[4] != VERSION {
            return Err(WireError::UnsupportedVersion);
        }
        if FrameKind::from_wire(buf[5]) != Some(FrameKind::JobReply) {
            return Err(WireError::UnknownTag);
        }
        let verdict = VerifyVerdict::from_wire(buf[6]).ok_or(WireError::UnknownTag)?;
        let assurance = AssuranceLevelWire::from_wire(buf[7]).ok_or(WireError::UnknownTag)?;
        let proved_count = u16::from_le_bytes([buf[8], buf[9]]);
        let total_count = u16::from_le_bytes([buf[10], buf[11]]);
        let residual_count = u16::from_le_bytes([buf[12], buf[13]]);
        let obligation_count = u16::from_le_bytes([buf[14], buf[15]]) as usize;
        if obligation_count > MAX_OBLIGATIONS {
            return Err(WireError::OversizedField);
        }
        let job_id = u64::from_le_bytes(buf[16..24].try_into().unwrap());
        let elapsed_ms = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        let sum_len = u16::from_le_bytes([buf[28], buf[29]]) as usize;
        let cex_len = u16::from_le_bytes([buf[30], buf[31]]) as usize;
        if sum_len > MAX_DETAIL_BYTES || cex_len > MAX_DETAIL_BYTES {
            return Err(WireError::OversizedField);
        }
        let proof_note: [u8; PROOF_NOTE_LEN] = buf[32..96].try_into().unwrap();
        let worker_sig_tag: [u8; 32] = buf[96..128].try_into().unwrap();

        let mut cursor = REPLY_HEADER_LEN;
        if buf.len() < cursor + sum_len + cex_len {
            return Err(WireError::Truncated);
        }
        let summary = core::str::from_utf8(&buf[cursor..cursor + sum_len])
            .map_err(|_| WireError::InvalidUtf8)?;
        cursor += sum_len;
        let counterexample = core::str::from_utf8(&buf[cursor..cursor + cex_len])
            .map_err(|_| WireError::InvalidUtf8)?;
        cursor += cex_len;

        let mut obligations = Vec::with_capacity(obligation_count);
        for _ in 0..obligation_count {
            if buf.len() < cursor + 12 {
                return Err(WireError::Truncated);
            }
            let fn_len = u16::from_le_bytes([buf[cursor], buf[cursor + 1]]) as usize;
            let kind =
                ObligationKindWire::from_wire(buf[cursor + 2]).ok_or(WireError::UnknownTag)?;
            let status =
                ObligationStatusWire::from_wire(buf[cursor + 3]).ok_or(WireError::UnknownTag)?;
            let ob_elapsed = u32::from_le_bytes([
                buf[cursor + 4],
                buf[cursor + 5],
                buf[cursor + 6],
                buf[cursor + 7],
            ]);
            let sol_len = u16::from_le_bytes([buf[cursor + 8], buf[cursor + 9]]) as usize;
            let det_len = u16::from_le_bytes([buf[cursor + 10], buf[cursor + 11]]) as usize;
            cursor += 12;
            if fn_len == 0
                || fn_len > MAX_IDENT_BYTES
                || sol_len == 0
                || sol_len > MAX_IDENT_BYTES
                || det_len > MAX_DETAIL_BYTES
            {
                return Err(WireError::OversizedField);
            }
            let var_len = fn_len + sol_len + det_len;
            if buf.len() < cursor + var_len {
                return Err(WireError::Truncated);
            }
            let fn_s = core::str::from_utf8(&buf[cursor..cursor + fn_len])
                .map_err(|_| WireError::InvalidUtf8)?;
            cursor += fn_len;
            let sol_s = core::str::from_utf8(&buf[cursor..cursor + sol_len])
                .map_err(|_| WireError::InvalidUtf8)?;
            cursor += sol_len;
            let det_s = core::str::from_utf8(&buf[cursor..cursor + det_len])
                .map_err(|_| WireError::InvalidUtf8)?;
            cursor += det_len;
            obligations.push(ObligationStatusRecord {
                function: String::from(fn_s),
                kind,
                status,
                elapsed_ms: ob_elapsed,
                solver: String::from(sol_s),
                detail: String::from(det_s),
            });
        }
        if cursor != buf.len() {
            return Err(WireError::TrailingBytes);
        }
        let reply = Self {
            job_id,
            verdict,
            assurance,
            proved_count,
            total_count,
            residual_count,
            elapsed_ms,
            summary: String::from(summary),
            counterexample: String::from(counterexample),
            proof_note,
            worker_sig_tag,
            obligations,
        };
        reply.validate()?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_cancel_roundtrip_and_reject_reserved_or_oversized_fields() {
        let req = VerifyJobRequest {
            job_id: 42,
            language: VerifyLanguage::Rust,
            target_tier: VerifyTargetTier::L3Contract,
            allow_partial_manual: false,
            timeout_ms: 15_000,
            spec_sha256: [0x11; 32],
            source_bundle_sha256: [0x22; 32],
            function: String::from("verify_confine_bytes"),
            bundle: alloc::vec![1, 2, 3, 4, 5],
        };
        let encoded = req.encode().expect("encode ok");
        assert_eq!(encoded.len(), REQUEST_HEADER_LEN + 20 + 5);
        assert_eq!(VerifyJobRequest::decode(&encoded).unwrap(), req);

        let mut bad_rsv = encoded.clone();
        bad_rsv[9] = 0x80; // unknown flag bit
        assert_eq!(
            VerifyJobRequest::decode(&bad_rsv),
            Err(WireError::ReservedNonZero)
        );

        let mut trailing = encoded.clone();
        trailing.push(0);
        assert_eq!(
            VerifyJobRequest::decode(&trailing),
            Err(WireError::TrailingBytes)
        );

        let cancel = CancelVerifyJob { job_id: 99 };
        let c_bytes = cancel.encode();
        assert_eq!(CancelVerifyJob::decode(&c_bytes).unwrap(), cancel);
    }

    #[test]
    fn reply_enforces_honest_partial_vs_proved_invariants() {
        let proved_reply = VerifyJobReply {
            job_id: 7,
            verdict: VerifyVerdict::Proved,
            assurance: AssuranceLevelWire::V3,
            proved_count: 2,
            total_count: 2,
            residual_count: 0,
            elapsed_ms: 85,
            summary: String::from("V3 proved (2/2 obligations)"),
            counterexample: String::new(),
            proof_note: [0x55; PROOF_NOTE_LEN],
            worker_sig_tag: [0xaa; 32],
            obligations: alloc::vec![
                ObligationStatusRecord {
                    function: String::from("ring_next_slot"),
                    kind: ObligationKindWire::VacuitySat,
                    status: ObligationStatusWire::Proved,
                    elapsed_ms: 1,
                    solver: String::from("z3-smt"),
                    detail: String::from("witness={mask:15}"),
                },
                ObligationStatusRecord {
                    function: String::from("ring_next_slot"),
                    kind: ObligationKindWire::Theorem,
                    status: ObligationStatusWire::Proved,
                    elapsed_ms: 84,
                    solver: String::from("lean4-trust0"),
                    detail: String::new(),
                },
            ],
        };
        let bytes = proved_reply.encode().expect("encode proved reply");
        assert_eq!(VerifyJobReply::decode(&bytes).unwrap(), proved_reply);

        // Lying: claiming Proved / V2 while residual_count > 0 or proved < total is rejected!
        let mut dishonest = proved_reply.clone();
        dishonest.proved_count = 1;
        dishonest.residual_count = 1;
        assert_eq!(dishonest.encode(), Err(WireError::InvalidInvariant));

        // Honest PartialVerified (< 100%) roundtrips cleanly
        let partial_reply = VerifyJobReply {
            verdict: VerifyVerdict::PartialVerified,
            assurance: AssuranceLevelWire::PartialVerified,
            proved_count: 2,
            total_count: 3,
            residual_count: 1,
            ..proved_reply
        };
        let p_bytes = partial_reply.encode().expect("encode partial reply");
        assert_eq!(VerifyJobReply::decode(&p_bytes).unwrap(), partial_reply);
    }
}
