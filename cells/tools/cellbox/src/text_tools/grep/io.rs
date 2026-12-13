//! Operand loading for `grep`: stdin, single files, and recursive VFS walks.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use text_engine::grep::{push_input, Config, LoadedInput};
use text_engine::records::MAX_INPUT_BYTES;

const GREP_MAX_DEPTH: usize = 16;

mod read;
mod vfs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Io,
    InputTooLarge,
    AllocationFailed,
    InvalidUtf8,
}

impl ReadError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Io => "cannot read",
            Self::InputTooLarge => "input exceeds 65536-byte limit",
            Self::AllocationFailed => "input allocation failed",
            Self::InvalidUtf8 => "input is not valid UTF-8",
        }
    }
}

pub fn load_inputs(cfg: &Config) -> Result<Vec<LoadedInput>, String> {
    if cfg.files.is_empty() {
        let stdin = crate::executor::shell_stdin();
        if stdin.len() > MAX_INPUT_BYTES {
            return Err(String::from("stdin exceeds 65536-byte limit"));
        }
        let text = core::str::from_utf8(&stdin)
            .map(String::from)
            .map_err(|_| String::from("stdin is not valid UTF-8"))?;
        return Ok(alloc::vec![LoadedInput { label: None, text }]);
    }
    let mut inputs = Vec::new();
    let mut total_bytes = 0usize;
    if cfg.recursive {
        for path in &cfg.files {
            let resolved = crate::cmd_fs::resolve_shell_path(path);
            walk_path(cfg, &resolved, path, 0, &mut total_bytes, &mut inputs)?;
        }
    } else {
        // Every input keeps its name: `-l`/`-L`/`-H` print it, the engine decides when.
        for path in &cfg.files {
            let resolved = crate::cmd_fs::resolve_shell_path(path);
            let text =
                read_text_file(&resolved).map_err(|err| format!("{} '{path}'", err.message()))?;
            push_input(&mut inputs, &mut total_bytes, Some(path.clone()), text)?;
        }
    }
    Ok(inputs)
}

pub fn read_text_file(path: &str) -> Result<String, ReadError> {
    let bytes = read::read_path_bytes(path)?;
    core::str::from_utf8(&bytes)
        .map(String::from)
        .map_err(|_| ReadError::InvalidUtf8)
}

/// Whether a file found by a `-r` walk is searched: its base name matches one
/// `--include` (when any) and no `--exclude`.
pub(crate) fn walk_keeps_file(cfg: &Config, name: &str) -> bool {
    (cfg.includes.is_empty()
        || cfg
            .includes
            .iter()
            .any(|g| crate::glob::matches_text(g, name)))
        && !cfg
            .excludes
            .iter()
            .any(|g| crate::glob::matches_text(g, name))
}

fn walk_path(
    cfg: &Config,
    path: &str,
    label: &str,
    depth: usize,
    total_bytes: &mut usize,
    inputs: &mut Vec<LoadedInput>,
) -> Result<(), String> {
    if depth >= GREP_MAX_DEPTH {
        return Err(format!(
            "recursion depth exceeds {GREP_MAX_DEPTH} at '{label}'"
        ));
    }
    match vfs::stat_path(path)? {
        Some(true) => {
            for entry in vfs::list_dir(path)? {
                let child = vfs::join_path(path, &entry.name);
                let child_label = vfs::join_path(label, &entry.name);
                if entry.is_dir {
                    if !cfg
                        .exclude_dirs
                        .iter()
                        .any(|g| crate::glob::matches_text(g, &entry.name))
                    {
                        walk_path(cfg, &child, &child_label, depth + 1, total_bytes, inputs)?;
                    }
                } else if walk_keeps_file(cfg, &entry.name) {
                    let text = read_text_file(&child)
                        .map_err(|err| format!("{} '{child_label}'", err.message()))?;
                    push_input(inputs, total_bytes, Some(child_label), text)?;
                }
            }
            Ok(())
        }
        Some(false) => {
            let text =
                read_text_file(path).map_err(|err| format!("{} '{label}'", err.message()))?;
            push_input(inputs, total_bytes, Some(String::from(label)), text)?;
            Ok(())
        }
        None => Err(format!("cannot stat '{label}'")),
    }
}
