// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Lean 4 clean-kernel replay (`lean --trust=0 -o <mod>.olean` + `leanchecker <mod>`).

use std::path::Path;

use crate::runner::{CommandRunner, CommandSpec, RunStatus, RunnerLimits};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayStatus {
    Replayed,
    ToolUnavailable,
    CompileFailed,
    ReplayRejected,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayOutcome {
    pub ok: bool,
    pub status: ReplayStatus,
    pub message: String,
    pub elapsed_ms: u64,
}

/// Compile `driver` to an `.olean` under `lean --trust=0` and replay it in a clean kernel via
/// `leanchecker`. When `lake_pkg_dir` is `Some`, runs commands under `lake env`.
pub fn replay_module(
    runner: &dyn CommandRunner,
    driver: &Path,
    limits: &RunnerLimits,
    lake_pkg_dir: Option<&Path>,
) -> ReplayOutcome {
    let module = driver
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("driver");
    let parent = driver.parent().unwrap_or_else(|| Path::new("."));
    let out_dir = parent.join(format!("{module}.replay"));
    if let Err(err) = std::fs::create_dir_all(&out_dir) {
        return ReplayOutcome {
            ok: false,
            status: ReplayStatus::CompileFailed,
            message: format!("failed to create replay dir: {err}"),
            elapsed_ms: 0,
        };
    }
    let olean = out_dir.join(format!("{module}.olean"));

    let comp_spec = if let Some(pkg_dir) = lake_pkg_dir {
        CommandSpec::new(
            "lake",
            [
                "env",
                "lean",
                "--trust=0",
                &format!("--root={}", parent.display()),
                "-o",
                &olean.to_string_lossy(),
                &driver.to_string_lossy(),
            ],
        )
        .with_cwd(pkg_dir.to_path_buf())
    } else {
        CommandSpec::new(
            "lean",
            [
                "--trust=0",
                &format!("--root={}", parent.display()),
                "-o",
                &olean.to_string_lossy(),
                &driver.to_string_lossy(),
            ],
        )
    };

    let comp = runner.run(&comp_spec, limits);
    if comp.status != RunStatus::Success {
        let status = match comp.status {
            RunStatus::ToolUnavailable => ReplayStatus::ToolUnavailable,
            RunStatus::Timeout => ReplayStatus::Timeout,
            _ => ReplayStatus::CompileFailed,
        };
        return ReplayOutcome {
            ok: false,
            status,
            message: format!("{}\n{}", comp.stdout, comp.stderr)
                .trim()
                .to_string(),
            elapsed_ms: comp.elapsed_ms,
        };
    }

    let probe_spec = if let Some(pkg_dir) = lake_pkg_dir {
        CommandSpec::new("lake", ["env", "printenv", "LEAN_PATH"]).with_cwd(pkg_dir.to_path_buf())
    } else {
        CommandSpec::new("lean", ["--print-libdir"])
    };
    let probe = runner.run(&probe_spec, limits);
    if probe.status != RunStatus::Success || probe.stdout.trim().is_empty() {
        return ReplayOutcome {
            ok: false,
            status: ReplayStatus::ToolUnavailable,
            message: String::from("cannot resolve the Lean search path"),
            elapsed_ms: comp.elapsed_ms + probe.elapsed_ms,
        };
    }
    let sep = if cfg!(windows) { ";" } else { ":" };
    let search = format!("{}{sep}{}", probe.stdout.trim(), out_dir.display());

    let rep_spec = if let Some(pkg_dir) = lake_pkg_dir {
        CommandSpec::new("lake", ["env", "leanchecker", module])
            .with_cwd(pkg_dir.to_path_buf())
            .with_env("LEAN_PATH", search)
    } else {
        CommandSpec::new("leanchecker", [module]).with_env("LEAN_PATH", search)
    };
    let rep = runner.run(&rep_spec, limits);
    let elapsed_ms = comp.elapsed_ms + probe.elapsed_ms + rep.elapsed_ms;
    match rep.status {
        RunStatus::Success => ReplayOutcome {
            ok: true,
            status: ReplayStatus::Replayed,
            message: String::new(),
            elapsed_ms,
        },
        RunStatus::ToolUnavailable => ReplayOutcome {
            ok: false,
            status: ReplayStatus::ToolUnavailable,
            message: String::from("leanchecker not found"),
            elapsed_ms,
        },
        RunStatus::Timeout => ReplayOutcome {
            ok: false,
            status: ReplayStatus::Timeout,
            message: String::from("leanchecker timed out"),
            elapsed_ms,
        },
        _ => ReplayOutcome {
            ok: false,
            status: ReplayStatus::ReplayRejected,
            message: format!(
                "kernel replay rejected the module:\n{}",
                format!("{}\n{}", rep.stdout, rep.stderr).trim()
            ),
            elapsed_ms,
        },
    }
}
