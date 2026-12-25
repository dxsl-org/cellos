// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `cellproof scan`: instant `< 1 ms` Anti-Cheat + Verifiable Subset scan (`cellproof-core`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cellproof_core::anticheat::{scan_source, ScanOptions};
use cellproof_core::subsets::check_language_subset;
use serde::Serialize;

#[derive(Serialize)]
pub struct ScanFindingDto {
    pub file: String,
    pub line: usize,
    pub rule_id: String,
    pub category: &'static str,
    pub message: String,
}

#[derive(Serialize)]
pub struct ScanReportDto {
    pub passed: bool,
    pub findings: Vec<ScanFindingDto>,
}

pub fn infer_language(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("rs") => Some("rust"),
        Some("c" | "h") => Some("c"),
        Some("cpp" | "cc" | "cxx" | "hpp") => Some("cpp"),
        Some("zig") => Some("zig"),
        Some("py") => Some("python"),
        Some("lean") => Some("lean4"),
        Some("ts" | "mts" | "cts") => Some("typescript"),
        _ => None,
    }
}

pub fn scan_files(lang_override: Option<&str>, files: &[PathBuf]) -> Result<ScanReportDto, String> {
    let mut findings = Vec::new();
    for path in files {
        let lang = lang_override
            .or_else(|| infer_language(path))
            .ok_or_else(|| format!("cannot infer language for {}", path.display()))?;
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let label = path.to_string_lossy().replace('\\', "/");

        let ac = scan_source(&text, lang, &label, ScanOptions::default())?;
        for v in ac.violations {
            findings.push(ScanFindingDto {
                file: v.file,
                line: v.line,
                rule_id: v.rule_id,
                category: "anticheat",
                message: v.message,
            });
        }
        let sub = check_language_subset(&text, lang, &label)?;
        for f in sub.findings {
            findings.push(ScanFindingDto {
                file: f.file,
                line: f.line_start,
                rule_id: f.rule_id,
                category: "subset",
                message: f.message,
            });
        }
    }
    Ok(ScanReportDto {
        passed: findings.is_empty(),
        findings,
    })
}

pub fn run_scan(lang_override: Option<&str>, as_json: bool, files: &[PathBuf]) -> ExitCode {
    match scan_files(lang_override, files) {
        Ok(report) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else if report.passed {
                println!("cellproof scan: OK (0 anti-cheat/subset findings)");
            } else {
                for f in &report.findings {
                    eprintln!(
                        "REFUSED {}:{} [{}] ({}): {}",
                        f.file, f.line, f.rule_id, f.category, f.message
                    );
                }
            }
            if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            eprintln!("cellproof scan: {err}");
            ExitCode::from(2)
        }
    }
}
