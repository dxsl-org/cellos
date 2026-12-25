// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `RT-03` Untrusted AI Bundle Guard: rejects code-execution smuggling (`build.rs`,
//! `proc-macro = true`, `[build-dependencies]`, `.cargo/config*` linker/runner overrides,
//! symlinks, and path traversal) before any file is written to disk or passed to a verifier.

use std::path::{Component, Path};

use cellproof_core::wire::MAX_SOURCE_BUNDLE_BYTES;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleViolation {
    pub path: String,
    pub rule_id: &'static str,
    pub message: String,
}

impl core::fmt::Display for BundleViolation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "[{}] {}: {}", self.rule_id, self.path, self.message)
    }
}

fn check_rel_path(rel_path: &str) -> Option<BundleViolation> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\\')
        || rel_path.contains('\0')
    {
        return Some(BundleViolation {
            path: rel_path.to_string(),
            rule_id: "RT03_PATH_TRAVERSAL",
            message: String::from("bundle path must be a safe relative POSIX path"),
        });
    }
    for comp in Path::new(rel_path).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Some(BundleViolation {
                path: rel_path.to_string(),
                rule_id: "RT03_PATH_TRAVERSAL",
                message: String::from("bundle path contains disallowed traversal component"),
            });
        }
    }
    None
}

fn check_cargo_toml(rel_path: &str, content: &str) -> Option<BundleViolation> {
    let lower = content.to_ascii_lowercase();
    for line in lower.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "[build-dependencies]" || trimmed.starts_with("[build-dependencies.") {
            return Some(BundleViolation {
                path: rel_path.to_string(),
                rule_id: "RT03_BUILD_DEPS",
                message: String::from(
                    "Cargo.toml [build-dependencies] forbidden in untrusted verification bundle",
                ),
            });
        }
        let compact: String = trimmed
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if compact.contains("proc-macro=true") || compact.contains("proc_macro=true") {
            return Some(BundleViolation {
                path: rel_path.to_string(),
                rule_id: "RT03_PROC_MACRO",
                message: String::from(
                    "Cargo.toml proc-macro = true forbidden in untrusted verification bundle",
                ),
            });
        }
        if compact.starts_with("build=") && compact != "build=false" {
            return Some(BundleViolation {
                path: rel_path.to_string(),
                rule_id: "RT03_BUILD_SCRIPT",
                message: String::from(
                    "Cargo.toml custom build script forbidden in untrusted verification bundle",
                ),
            });
        }
    }
    None
}

fn check_cargo_config(rel_path: &str, content: &str) -> Option<BundleViolation> {
    let lower = content.to_ascii_lowercase();
    for line in lower.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let compact: String = trimmed
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if compact.starts_with("linker=")
            || compact.starts_with("runner=")
            || compact.starts_with("rustc-wrapper=")
            || compact.starts_with("rustc-workspace-wrapper=")
            || compact.starts_with("rustc=")
        {
            return Some(BundleViolation {
                path: rel_path.to_string(),
                rule_id: "RT03_CARGO_CONFIG_EXEC",
                message: String::from(
                    ".cargo/config execution override (linker/runner/rustc) forbidden",
                ),
            });
        }
    }
    None
}

/// Audit an in-memory verification bundle `(rel_path, content_bytes)` BEFORE writing to disk.
pub fn audit_bundle_entries(entries: &[(String, Vec<u8>)]) -> Result<(), Vec<BundleViolation>> {
    let mut violations = Vec::new();
    let mut total_bytes = 0usize;

    for (rel_path, bytes) in entries {
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_SOURCE_BUNDLE_BYTES {
            violations.push(BundleViolation {
                path: rel_path.clone(),
                rule_id: "RT03_BUNDLE_OVERSIZED",
                message: format!("bundle exceeds {MAX_SOURCE_BUNDLE_BYTES}-byte ceiling"),
            });
            break;
        }
        if let Some(v) = check_rel_path(rel_path) {
            violations.push(v);
            continue;
        }
        let file_name = Path::new(rel_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if file_name.eq_ignore_ascii_case("build.rs") {
            violations.push(BundleViolation {
                path: rel_path.clone(),
                rule_id: "RT03_BUILD_SCRIPT",
                message: String::from("build.rs forbidden in untrusted verification bundle"),
            });
        } else if file_name.eq_ignore_ascii_case("Cargo.toml") {
            let text = String::from_utf8_lossy(bytes);
            if let Some(v) = check_cargo_toml(rel_path, &text) {
                violations.push(v);
            }
        } else if rel_path.contains(".cargo/")
            && (file_name.eq_ignore_ascii_case("config")
                || file_name.eq_ignore_ascii_case("config.toml"))
        {
            let text = String::from_utf8_lossy(bytes);
            if let Some(v) = check_cargo_config(rel_path, &text) {
                violations.push(v);
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Audit an on-disk directory tree before invoking a verifier, refusing symlinks and RT-03 files.
pub fn audit_workspace_dir(root: &Path) -> Result<(), Vec<BundleViolation>> {
    let mut violations = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    violations.push(BundleViolation {
                        path: rel,
                        rule_id: "RT03_SYMLINK",
                        message: String::from(
                            "symlink forbidden inside untrusted verification workspace",
                        ),
                    });
                    continue;
                }
                if meta.is_dir() {
                    let name = entry.file_name();
                    if name != "target" && name != ".git" && name != ".lake" {
                        stack.push(path);
                    }
                } else if meta.is_file() {
                    let fname = entry.file_name();
                    let fname_str = fname.to_string_lossy();
                    if fname_str.eq_ignore_ascii_case("build.rs") {
                        violations.push(BundleViolation {
                            path: rel,
                            rule_id: "RT03_BUILD_SCRIPT",
                            message: String::from(
                                "build.rs forbidden in untrusted verification workspace",
                            ),
                        });
                    } else if fname_str.eq_ignore_ascii_case("Cargo.toml") {
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            if let Some(v) = check_cargo_toml(&rel, &text) {
                                violations.push(v);
                            }
                        }
                    } else if rel.contains(".cargo/")
                        && (fname_str.eq_ignore_ascii_case("config")
                            || fname_str.eq_ignore_ascii_case("config.toml"))
                    {
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            if let Some(v) = check_cargo_config(&rel, &text) {
                                violations.push(v);
                            }
                        }
                    }
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_guard_rejects_build_rs_proc_macro_traversal_and_cargo_linker() {
        let bad = vec![
            (String::from("build.rs"), b"fn main(){}".to_vec()),
            (
                String::from("Cargo.toml"),
                b"[lib]\nproc-macro = true\n".to_vec(),
            ),
            (String::from("../escape.rs"), b"fn f(){}".to_vec()),
            (
                String::from(".cargo/config.toml"),
                b"[target.x86_64-unknown-linux-gnu]\nlinker = \"sh\"\n".to_vec(),
            ),
        ];
        let errs = audit_bundle_entries(&bad).unwrap_err();
        assert_eq!(errs.len(), 4);
        assert!(errs.iter().any(|e| e.rule_id == "RT03_BUILD_SCRIPT"));
        assert!(errs.iter().any(|e| e.rule_id == "RT03_PROC_MACRO"));
        assert!(errs.iter().any(|e| e.rule_id == "RT03_PATH_TRAVERSAL"));
        assert!(errs.iter().any(|e| e.rule_id == "RT03_CARGO_CONFIG_EXEC"));

        let good = vec![
            (
                String::from("Cargo.toml"),
                b"[package]\nname=\"ok\"\n".to_vec(),
            ),
            (
                String::from("src/lib.rs"),
                b"pub fn add(a: u64, b: u64) -> u64 { a + b }\n".to_vec(),
            ),
        ];
        assert!(audit_bundle_entries(&good).is_ok());
    }
}
