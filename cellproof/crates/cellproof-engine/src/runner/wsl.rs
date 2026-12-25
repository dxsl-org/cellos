// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Windows-to-WSL2 `CommandRunner` bridge (`wsl.exe -d <distro> --cd <mapped_path> -- ...`).

use std::path::Path;

use super::local::LocalSandboxedRunner;
use super::{CommandRunner, CommandSpec, RunOutcome, RunnerLimits};

#[derive(Clone, Debug)]
pub struct WslRunner {
    pub distro: Option<String>,
    inner: LocalSandboxedRunner,
}

impl WslRunner {
    pub fn new(distro: Option<String>) -> Self {
        Self {
            distro,
            inner: LocalSandboxedRunner::new(),
        }
    }

    /// Map a Windows drive path (`D:\foo\bar`) to a WSL2 mount path (`/mnt/d/foo/bar`).
    /// Leaves POSIX paths unchanged.
    pub fn map_path_to_wsl(path: &Path) -> String {
        let s = path.to_string_lossy();
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = (bytes[0] as char).to_ascii_lowercase();
            let rest = s[2..].replace('\\', "/");
            if rest.starts_with('/') {
                format!("/mnt/{drive}{rest}")
            } else {
                format!("/mnt/{drive}/{rest}")
            }
        } else {
            s.replace('\\', "/")
        }
    }
}

impl CommandRunner for WslRunner {
    fn run(&self, spec: &CommandSpec, limits: &RunnerLimits) -> RunOutcome {
        let mut args = Vec::new();
        if let Some(d) = &self.distro {
            args.push(String::from("-d"));
            args.push(d.clone());
        }
        if let Some(cwd) = &spec.cwd {
            args.push(String::from("--cd"));
            args.push(Self::map_path_to_wsl(cwd));
        }
        args.push(String::from("--"));
        args.push(spec.program.clone());
        args.extend(spec.args.iter().cloned());

        let wrapped = CommandSpec {
            program: String::from("wsl.exe"),
            args,
            cwd: None,
            stdin_bytes: spec.stdin_bytes.clone(),
            extra_env: spec.extra_env.clone(),
        };
        self.inner.run(&wrapped, limits)
    }

    fn tool_available(&self, tool: &str) -> bool {
        if !self.inner.tool_available("wsl.exe") {
            return false;
        }
        let check = CommandSpec::new("which", [tool]);
        self.run(&check, &RunnerLimits::default()).status == super::RunStatus::Success
    }
}
