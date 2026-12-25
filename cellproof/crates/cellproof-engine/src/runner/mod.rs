// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Cross-platform `CommandRunner` abstraction for solver and prover subprocesses.

pub mod container;
pub mod local;
pub mod wsl;

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerLimits {
    pub timeout_ms: u32,
    pub max_memory_mb: u32,
    pub max_output_bytes: usize,
    pub smt_seed: u32,
}

impl Default for RunnerLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 45_000,
            max_memory_mb: 2048,
            max_output_bytes: 4 * 1024 * 1024,
            smt_seed: 42,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Success,
    NonZero(i32),
    Timeout,
    ToolUnavailable,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutcome {
    pub status: RunStatus,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub stdin_bytes: Option<Vec<u8>>,
    pub extra_env: BTreeMap<String, String>,
}

impl CommandSpec {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            stdin_bytes: None,
            extra_env: BTreeMap::new(),
        }
    }

    pub fn with_cwd(mut self, cwd: PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    pub fn with_stdin(mut self, bytes: Vec<u8>) -> Self {
        self.stdin_bytes = Some(bytes);
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.extra_env.insert(key.into(), val.into());
        self
    }
}

/// Abstract subprocess runner implemented by `LocalSandboxedRunner`, `WslRunner`,
/// `ContainerRunner`, and `MockRunner`.
pub trait CommandRunner: Send + Sync {
    fn run(&self, spec: &CommandSpec, limits: &RunnerLimits) -> RunOutcome;
    fn tool_available(&self, tool: &str) -> bool;
}

/// Deterministic scripted `CommandRunner` for offline unit tests.
pub struct MockRunner {
    responses: Mutex<VecDeque<RunOutcome>>,
    available: Vec<String>,
    recorded: Mutex<Vec<CommandSpec>>,
}

impl MockRunner {
    pub fn new(
        available: impl IntoIterator<Item = impl Into<String>>,
        responses: Vec<RunOutcome>,
    ) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            available: available.into_iter().map(Into::into).collect(),
            recorded: Mutex::new(Vec::new()),
        }
    }

    pub fn recorded_specs(&self) -> Vec<CommandSpec> {
        self.recorded.lock().unwrap().clone()
    }
}

impl CommandRunner for MockRunner {
    fn run(&self, spec: &CommandSpec, _limits: &RunnerLimits) -> RunOutcome {
        self.recorded.lock().unwrap().push(spec.clone());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(RunOutcome {
                status: RunStatus::ToolUnavailable,
                stdout: String::new(),
                stderr: format!("mock runner had no scripted response for {}", spec.program),
                elapsed_ms: 0,
            })
    }

    fn tool_available(&self, tool: &str) -> bool {
        self.available.iter().any(|t| t == tool)
    }
}
