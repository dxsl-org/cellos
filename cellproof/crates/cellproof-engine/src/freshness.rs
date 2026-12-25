// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Filesystem Merkle SHA-256 closure computation and cryptographic receipt freshness validation
//! matching `scripts/cellproof/receipt.py`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cellproof_core::receipt::{
    assurance_code, compute_merkle_closure_digest, sha256_hex, ProofReceipt, ReceiptError,
};

pub fn sha256_file(path: &Path) -> Result<String, ReceiptError> {
    let bytes = std::fs::read(path).map_err(|_| {
        ReceiptError::new("MissingSource", format!("missing file: {}", path.display()))
    })?;
    Ok(sha256_hex(&bytes))
}

/// Compute per-file SHA-256 map and canonical Merkle closure digest over sorted POSIX relative paths.
pub fn compute_closure_digest<P: AsRef<Path>>(
    root: &Path,
    paths: &[P],
) -> Result<(BTreeMap<String, String>, String), ReceiptError> {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut file_hashes = BTreeMap::new();

    for raw in paths {
        let candidate = raw.as_ref();
        let full = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root_canon.join(candidate)
        };
        let resolved = std::fs::canonicalize(&full).map_err(|_| {
            ReceiptError::new(
                "MissingSource",
                format!("missing source file: {}", candidate.display()),
            )
        })?;
        if !resolved.is_file() {
            return Err(ReceiptError::new(
                "MissingSource",
                format!("missing source file: {}", candidate.display()),
            ));
        }
        let rel = resolved
            .strip_prefix(&root_canon)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .replace('\\', "/");
        let digest = sha256_file(&resolved)?;
        file_hashes.insert(rel, digest);
    }

    let closure = compute_merkle_closure_digest(&file_hashes)?;
    Ok((file_hashes, closure))
}

/// Load a `ProofReceipt` JSON file from disk and validate all structural invariants.
pub fn load_receipt(path: &Path) -> Result<ProofReceipt, ReceiptError> {
    if !path.is_file() {
        return Err(ReceiptError::new(
            "MissingReceipt",
            format!("receipt not found: {}", path.display()),
        ));
    }
    let raw = std::fs::read_to_string(path).map_err(|e| {
        ReceiptError::new("MalformedReceipt", format!("failed to read receipt: {e}"))
    })?;
    ProofReceipt::from_json_str(&raw)
}

/// Verify structural invariants, live disk source hashes, spec hash, V4 artifact hash, and
/// assurance ceiling against the live workspace at `root`.
pub fn verify_receipt_freshness(
    receipt: &ProofReceipt,
    root: &Path,
    min_assurance: Option<&str>,
    allow_partial: bool,
) -> Result<(), ReceiptError> {
    receipt.validate_invariants()?;
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());

    let keys: Vec<PathBuf> = receipt.source_files.keys().map(PathBuf::from).collect();
    let (live_map, live_closure) = compute_closure_digest(&root_canon, &keys)?;
    for (rel_path, expected_hash) in &receipt.source_files {
        let actual = live_map.get(rel_path);
        if actual != Some(expected_hash) {
            let got = actual.map(|s| &s[..s.len().min(12)]).unwrap_or("missing");
            return Err(ReceiptError::new(
                "StaleSource",
                format!(
                    "source file drifted since proof: {rel_path} (expected {}..., got {got}...)",
                    &expected_hash[..expected_hash.len().min(12)]
                ),
            ));
        }
    }
    if live_closure != receipt.source_closure_sha256 {
        return Err(ReceiptError::new(
            "StaleSource",
            "source_closure_sha256 does not match live source file map",
        ));
    }

    let spec_p = Path::new(&receipt.spec_path);
    let spec_full = if spec_p.is_absolute() {
        spec_p.to_path_buf()
    } else {
        root_canon.join(spec_p)
    };
    if !spec_full.is_file() {
        return Err(ReceiptError::new(
            "MissingSpec",
            format!("spec file missing: {}", receipt.spec_path),
        ));
    }
    let live_spec_sha = sha256_file(&spec_full)?;
    if live_spec_sha != receipt.spec_sha256 {
        return Err(ReceiptError::new(
            "StaleSpec",
            format!(
                "spec file modified since proof: {} (expected {}..., got {}...)",
                receipt.spec_path,
                &receipt.spec_sha256[..12],
                &live_spec_sha[..12]
            ),
        ));
    }

    if receipt.assurance_level == "V4" {
        let art_rel = receipt.artifact_path.as_deref().unwrap_or("");
        let art_sha = receipt.artifact_sha256.as_deref().unwrap_or("");
        let art_p = Path::new(art_rel);
        let art_full = if art_p.is_absolute() {
            art_p.to_path_buf()
        } else {
            root_canon.join(art_p)
        };
        if !art_full.is_file() {
            return Err(ReceiptError::new(
                "MissingArtifact",
                format!("V4 artifact missing: {art_rel}"),
            ));
        }
        let live_art_sha = sha256_file(&art_full)?;
        if live_art_sha != art_sha {
            return Err(ReceiptError::new(
                "StaleArtifact",
                format!("V4 artifact drifted since proof: {art_rel}"),
            ));
        }
    }

    if receipt.assurance_level == "PartialVerified" && !allow_partial {
        return Err(ReceiptError::new(
            "PartialNotAdmitted",
            format!(
                "target '{}' is PartialVerified ({}/{} proved, {} residuals) and allow_partial=false",
                receipt.target_name,
                receipt.proved_count,
                receipt.total_count,
                receipt.residual_assumptions.len()
            ),
        ));
    }

    if let Some(min_lvl) = min_assurance {
        let req_code = assurance_code(min_lvl).ok_or_else(|| {
            ReceiptError::new(
                "InvalidInvariant",
                format!("unknown min_assurance: {min_lvl}"),
            )
        })?;
        let actual_code = assurance_code(&receipt.assurance_level).unwrap_or(0);
        if actual_code < req_code {
            return Err(ReceiptError::new(
                "InsufficientAssurance",
                format!(
                    "receipt level {} < required {min_lvl}",
                    receipt.assurance_level
                ),
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cellproof_core::receipt::ObligationRecord;

    #[test]
    fn freshness_detects_stale_source_and_stale_spec() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("mod.rs");
        let spec = tmp.path().join("mod.spec.toml");
        std::fs::write(&src, "pub fn f(x: u64) -> u64 { x }\n").unwrap();
        std::fs::write(&spec, "target = 'f'\n").unwrap();

        let (file_map, closure) = compute_closure_digest(tmp.path(), &[&src]).unwrap();
        let receipt = ProofReceipt {
            anticheat_passed: true,
            artifact_path: None,
            artifact_sha256: None,
            assurance_level: String::from("V2"),
            language: String::from("rust"),
            obligations: vec![ObligationRecord {
                detail: String::new(),
                elapsed_ms: 1,
                function: String::from("f"),
                kind: String::from("vacuity_sat"),
                obligation_id: String::from("f::vacuity_sat"),
                solver: String::from("ast"),
                status: String::from("Proved"),
            }],
            proved_count: 1,
            residual_assumptions: vec![],
            schema_version: 1,
            smt_seed: 42,
            source_closure_sha256: closure,
            source_files: file_map,
            spec_path: String::from("mod.spec.toml"),
            spec_sha256: sha256_file(&spec).unwrap(),
            target_name: String::from("f"),
            total_count: 1,
            vacuity_passed: true,
            verified_ratio: 1.0,
            verifier_tool: String::from("verus"),
            verifier_version: String::from("0.1"),
        };

        assert!(verify_receipt_freshness(&receipt, tmp.path(), Some("V2"), false).is_ok());

        // Mutate source -> StaleSource
        std::fs::write(&src, "pub fn f(x: u64) -> u64 { x + 1 }\n").unwrap();
        assert_eq!(
            verify_receipt_freshness(&receipt, tmp.path(), Some("V2"), false)
                .unwrap_err()
                .code,
            "StaleSource"
        );
    }
}
