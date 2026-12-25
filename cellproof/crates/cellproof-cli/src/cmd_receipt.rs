// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `cellproof receipt`: verifies `ProofReceipt` JSON freshness, `.note.cellproof` ELF notes,
//! optional signed `spec.lock` binding, and minimum assurance levels (`V1..V4`).

use std::path::Path;
use std::process::ExitCode;

use cellproof_core::receipt::{
    assurance_code, extract_elf64_proof_note, hex_encode, unpack_elf_note,
};
use cellproof_engine::freshness::{load_receipt, verify_receipt_freshness};

use crate::cmd_lock::verify_lock_file;

pub fn check_receipt_target(
    target: &Path,
    root: &Path,
    lock: Option<&Path>,
    pubkey: Option<&Path>,
    require: Option<&str>,
    allow_partial: bool,
) -> Result<serde_json::Value, String> {
    if let Some(lock_p) = lock {
        verify_lock_file(lock_p, pubkey, None, root)?;
    }

    let raw_bytes =
        std::fs::read(target).map_err(|e| format!("cannot read {}: {e}", target.display()))?;

    // Check binary 64B `.note.cellproof` or ELF64 containing `.note.cellproof`
    if raw_bytes.len() == 64 && &raw_bytes[0..4] == b"CPRF" {
        return check_binary_note(&raw_bytes, require, allow_partial);
    }
    if raw_bytes.len() >= 64 && &raw_bytes[0..4] == b"\x7fELF" {
        let note = extract_elf64_proof_note(&raw_bytes)
            .ok_or_else(|| String::from("ELF binary has no .note.cellproof section"))?;
        return check_binary_note(note, require, allow_partial);
    }

    // JSON ProofReceipt
    let receipt = load_receipt(target).map_err(|e| e.to_string())?;
    verify_receipt_freshness(&receipt, root, require, allow_partial).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "ok": true,
        "target_name": receipt.target_name,
        "language": receipt.language,
        "assurance_level": receipt.assurance_level,
        "proved_count": receipt.proved_count,
        "total_count": receipt.total_count,
        "verified_ratio": receipt.verified_ratio,
        "receipt_sha256": receipt.receipt_sha256(),
        "residual_count": receipt.residual_assumptions.len(),
    }))
}

fn check_binary_note(
    note: &[u8],
    require: Option<&str>,
    allow_partial: bool,
) -> Result<serde_json::Value, String> {
    let summary = unpack_elf_note(note).map_err(|e| e.to_string())?;
    if summary.assurance_level == "PartialVerified" && !allow_partial {
        return Err(String::from(
            "PartialNotAdmitted: ELF note is PartialVerified and --allow-partial was not set",
        ));
    }
    if let Some(req) = require {
        let req_c = assurance_code(req).ok_or_else(|| format!("unknown --require {req}"))?;
        let got_c = assurance_code(summary.assurance_level).unwrap_or(0);
        if got_c < req_c {
            return Err(format!(
                "InsufficientAssurance: note level {} < required {req}",
                summary.assurance_level
            ));
        }
    }
    Ok(serde_json::json!({
        "ok": true,
        "format": "elf-note-cprf-v1",
        "assurance_level": summary.assurance_level,
        "proved_count": summary.proved_count,
        "total_count": summary.total_count,
        "has_residuals": summary.has_residuals,
        "receipt_sha256": hex_encode(&summary.receipt_sha256),
        "spec_sha256_prefix": hex_encode(&summary.spec_sha256_prefix),
    }))
}

pub fn run_receipt(
    target: &Path,
    root: &Path,
    lock: Option<&Path>,
    pubkey: Option<&Path>,
    require: Option<&str>,
    allow_partial: bool,
    as_json: bool,
) -> ExitCode {
    match check_receipt_target(target, root, lock, pubkey, require, allow_partial) {
        Ok(val) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                println!(
                    "cellproof receipt: OK (level={}, {}/{})",
                    val["assurance_level"].as_str().unwrap_or("?"),
                    val["proved_count"].as_u64().unwrap_or(0),
                    val["total_count"].as_u64().unwrap_or(0),
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": err,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("cellproof receipt: {err}");
            }
            ExitCode::from(1)
        }
    }
}
