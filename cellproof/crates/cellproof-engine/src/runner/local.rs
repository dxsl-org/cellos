// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Local sandboxed `CommandRunner`: scrubbed allowlist environment, bounded stdout/stderr
//! capture, and hard wall-clock timeout with child kill (100% safe `std`, cross-platform).

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::{CommandRunner, CommandSpec, RunOutcome, RunStatus, RunnerLimits};

/// Sensitive env vars are NEVER inherited; only this minimal allowlist is forwarded.
const ENV_ALLOWLIST: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTUP_TOOLCHAIN",
    "ELAN_HOME",
    "LEAN_PATH",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
];

#[derive(Clone, Debug, Default)]
pub struct LocalSandboxedRunner {
    extra_path_dirs: Vec<PathBuf>,
}

impl LocalSandboxedRunner {
    pub fn new() -> Self {
        let mut extra = Vec::new();
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let home_p = PathBuf::from(home);
            for rel in [
                ".local/cellproof-venv/bin",
                ".local/bin",
                ".elan/bin",
                ".cargo/bin",
            ] {
                let candidate = home_p.join(rel);
                if candidate.is_dir() {
                    extra.push(candidate);
                }
            }
        }
        Self {
            extra_path_dirs: extra,
        }
    }

    pub fn build_deterministic_env(
        &self,
        extra: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for &key in ENV_ALLOWLIST {
            if let Ok(val) = std::env::var(key) {
                env.insert(String::from(key), val);
            }
        }
        let mut path_entries: Vec<PathBuf> = self.extra_path_dirs.clone();
        if let Some(existing) = std::env::var_os("PATH") {
            for p in std::env::split_paths(&existing) {
                if !path_entries.contains(&p) {
                    path_entries.push(p);
                }
            }
        }
        if let Ok(joined) = std::env::join_paths(&path_entries) {
            env.insert(String::from("PATH"), joined.to_string_lossy().into_owned());
        }
        env.insert(String::from("LC_ALL"), String::from("C"));
        env.insert(String::from("TZ"), String::from("UTC"));
        env.insert(String::from("PYTHONHASHSEED"), String::from("0"));
        env.insert(String::from("PYTHONDONTWRITEBYTECODE"), String::from("1"));
        for (k, v) in extra {
            env.insert(k.clone(), v.clone());
        }
        env
    }

    fn resolve_tool_in_path(&self, tool: &str) -> Option<PathBuf> {
        let p = Path::new(tool);
        if p.components().count() > 1 {
            return p.is_file().then(|| p.to_path_buf());
        }
        let env = self.build_deterministic_env(&BTreeMap::new());
        let path_str = env.get("PATH")?;
        for dir in std::env::split_paths(path_str) {
            let direct = dir.join(tool);
            if direct.is_file() {
                return Some(direct);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{tool}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
        None
    }
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.by_ref().take(max_bytes as u64).read_to_end(&mut buf);
        // Drain any remaining bytes so child never blocks on a full pipe buffer.
        let mut sink = [0u8; 4096];
        while let Ok(n) = reader.read(&mut sink) {
            if n == 0 {
                break;
            }
        }
        buf
    })
}

impl CommandRunner for LocalSandboxedRunner {
    fn run(&self, spec: &CommandSpec, limits: &RunnerLimits) -> RunOutcome {
        let start = Instant::now();
        let env = self.build_deterministic_env(&spec.extra_env);

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .env_clear()
            .envs(&env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if spec.stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return RunOutcome {
                    status: RunStatus::ToolUnavailable,
                    stdout: String::new(),
                    stderr: format!("tool not found: {}", spec.program),
                    elapsed_ms: start.elapsed().as_millis() as u64,
                };
            }
            Err(err) => {
                return RunOutcome {
                    status: RunStatus::NonZero(-1),
                    stdout: String::new(),
                    stderr: format!("failed to spawn {}: {err}", spec.program),
                    elapsed_ms: start.elapsed().as_millis() as u64,
                };
            }
        };

        if let Some(input) = &spec.stdin_bytes {
            if let Some(mut stdin) = child.stdin.take() {
                let data = input.clone();
                let _ = thread::spawn(move || {
                    let _ = stdin.write_all(&data);
                });
            }
        }

        let cap = limits.max_output_bytes.max(1024);
        let out_handle = child.stdout.take().map(|r| spawn_bounded_reader(r, cap));
        let err_handle = child.stderr.take().map(|r| spawn_bounded_reader(r, cap));

        let deadline = Duration::from_millis(u64::from(limits.timeout_ms.max(50)));
        let mut timed_out = false;
        let exit_status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if start.elapsed() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break None,
            }
        };

        let stdout = out_handle
            .and_then(|h| h.join().ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let stderr = err_handle
            .and_then(|h| h.join().ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let elapsed_ms = start.elapsed().as_millis() as u64;

        let status = if timed_out {
            RunStatus::Timeout
        } else if let Some(st) = exit_status {
            if st.success() {
                RunStatus::Success
            } else {
                RunStatus::NonZero(st.code().unwrap_or(-1))
            }
        } else {
            RunStatus::NonZero(-1)
        };

        RunOutcome {
            status,
            stdout,
            stderr,
            elapsed_ms,
        }
    }

    fn tool_available(&self, tool: &str) -> bool {
        self.resolve_tool_in_path(tool).is_some()
    }
}
