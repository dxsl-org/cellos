// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Containerized (`docker` / `podman`) `--network=none` `CommandRunner`.

use super::local::LocalSandboxedRunner;
use super::{CommandRunner, CommandSpec, RunOutcome, RunnerLimits};

#[derive(Clone, Debug)]
pub struct ContainerRunner {
    pub runtime: String,
    pub image: String,
    inner: LocalSandboxedRunner,
}

impl ContainerRunner {
    pub fn new(runtime: impl Into<String>, image: impl Into<String>) -> Self {
        Self {
            runtime: runtime.into(),
            image: image.into(),
            inner: LocalSandboxedRunner::new(),
        }
    }
}

impl CommandRunner for ContainerRunner {
    fn run(&self, spec: &CommandSpec, limits: &RunnerLimits) -> RunOutcome {
        let mut args = vec![
            String::from("run"),
            String::from("--rm"),
            String::from("--network=none"),
            format!("--memory={}m", limits.max_memory_mb.max(256)),
        ];
        if spec.stdin_bytes.is_some() {
            args.push(String::from("-i"));
        }
        if let Some(cwd) = &spec.cwd {
            args.push(String::from("-v"));
            args.push(format!("{}:/work", cwd.display()));
            args.push(String::from("-w"));
            args.push(String::from("/work"));
        }
        for (k, v) in &spec.extra_env {
            args.push(String::from("-e"));
            args.push(format!("{k}={v}"));
        }
        args.push(self.image.clone());
        args.push(spec.program.clone());
        args.extend(spec.args.iter().cloned());

        let wrapped = CommandSpec {
            program: self.runtime.clone(),
            args,
            cwd: None,
            stdin_bytes: spec.stdin_bytes.clone(),
            extra_env: Default::default(),
        };
        self.inner.run(&wrapped, limits)
    }

    fn tool_available(&self, _tool: &str) -> bool {
        self.inner.tool_available(&self.runtime)
    }
}
