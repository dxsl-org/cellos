//! Shell history: the prompt's recall list, the `history` builtin and its file.
//!
//! An interactive session loads `$HISTFILE` (default [`HISTORY_FILE`], D5 of the CLI
//! dev-parity plan) once at start and appends each recorded line to it, so history
//! survives a reboot. `HISTFILE=` (empty) in the rc file turns the file off. A line that
//! starts with a space is never recorded (bash `ignorespace`), the usual way to keep a
//! command with a secret out of history. The file is trimmed to [`MAX_HISTORY`] lines
//! when it is loaded.

extern crate alloc;
use alloc::{collections::VecDeque, string::String, vec::Vec};

/// Maximum entries kept in memory and in the file.
pub const MAX_HISTORY: usize = 1000;
/// Default history file: the user's persistent volume.
pub const HISTORY_FILE: &str = "/data/.cellbox_history";
/// Largest history file read at load.
const FILE_MAX: usize = 512 * 1024;

struct History {
    entries: VecDeque<String>,
    /// The file lines are appended to; `None` until [`load`], or when turned off.
    file: Option<String>,
}

static GLOBAL_HISTORY: ostd::sync::Mutex<History> = ostd::sync::Mutex::new(History {
    entries: VecDeque::new(),
    file: None,
});

/// Whether `line` (as typed) goes into history.
fn recordable(line: &str) -> bool {
    !line.trim().is_empty() && !line.starts_with(' ') && !line.contains(['\n', '\r'])
}

/// The history file `$HISTFILE` names: unset → [`HISTORY_FILE`], empty → none.
fn history_file() -> Option<String> {
    match crate::shell_state::get_var("HISTFILE") {
        None => Some(String::from(HISTORY_FILE)),
        Some(path) if path.is_empty() => None,
        Some(path) => Some(crate::cmd_fs::resolve_shell_path(&path)),
    }
}

/// The last [`MAX_HISTORY`] recordable lines of a history file's text.
fn parse_file(text: &str) -> VecDeque<String> {
    let mut entries: VecDeque<String> = VecDeque::new();
    for line in text.lines() {
        if !recordable(line) {
            continue;
        }
        if entries.len() == MAX_HISTORY {
            entries.pop_front();
        }
        entries.push_back(String::from(line));
    }
    entries
}

/// Start persistence for an interactive session: read the history file (keeping
/// anything already recorded after it), rewrite it when it grew past the limit, and
/// append from now on. A missing or unreadable file only means an empty history.
#[cfg_attr(feature = "shell_test", allow(dead_code))] // reason: only the REPL loop persists history
pub fn load() {
    let Some(path) = history_file() else {
        GLOBAL_HISTORY.lock().file = None;
        return;
    };
    let mut lines = 0usize;
    let mut loaded = match crate::cmd_fs::read_file_vfs_owned(&path, FILE_MAX) {
        Ok(mut bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            lines = text.lines().count();
            let entries = parse_file(&text);
            drop(text);
            ostd::session::zeroize_vec(&mut bytes);
            entries
        }
        Err(_) => VecDeque::new(),
    };
    if lines > MAX_HISTORY {
        let mut text = String::new();
        for entry in &loaded {
            text.push_str(entry);
            text.push('\n');
        }
        let _ = crate::cmd_fs::vfs_write_chunked(&path, text.as_bytes(), false);
        ostd::session::zeroize_string(&mut text);
    }
    let mut history = GLOBAL_HISTORY.lock();
    loaded.append(&mut history.entries);
    while loaded.len() > MAX_HISTORY {
        loaded.pop_front();
    }
    history.entries = loaded;
    history.file = Some(path);
}

/// Record a typed command line (not trimmed: a leading space keeps it out). Repeats of
/// the previous entry are dropped.
pub fn record_history(line: &str) {
    if !recordable(line) {
        return;
    }
    let line = line.trim_end();
    let file = {
        let mut history = GLOBAL_HISTORY.lock();
        if history.entries.back().map(String::as_str) == Some(line) {
            return;
        }
        if history.entries.len() >= MAX_HISTORY {
            history.entries.pop_front();
        }
        history.entries.push_back(String::from(line));
        history.file.clone()
    };
    if let Some(path) = file {
        let mut record = alloc::format!("{line}\n");
        let _ = crate::cmd_fs::vfs_write_chunked(&path, record.as_bytes(), true);
        ostd::session::zeroize_string(&mut record);
    }
}

/// The entries, oldest first, for the prompt's recall and search.
#[cfg_attr(feature = "shell_test", allow(dead_code))] // reason: only the REPL loop recalls history
pub fn snapshot() -> Vec<String> {
    GLOBAL_HISTORY.lock().entries.iter().cloned().collect()
}

/// Clear the history and its file.
pub fn clear_history() {
    let file = {
        let mut history = GLOBAL_HISTORY.lock();
        for entry in history.entries.iter_mut() {
            ostd::session::zeroize_string(entry);
        }
        history.entries.clear();
        history.file.clone()
    };
    if let Some(path) = file {
        let _ = crate::cmd_fs::vfs_write_chunked(&path, &[], false);
    }
}

/// Built-in `history [-c] [n]` command.
pub fn cmd_history(
    mut args: crate::text_engine::args::LegacyArgs<'_>,
) -> ostd::prelude::ViResult<()> {
    let arg = args.next();
    if arg == Some("-c") {
        clear_history();
        return Ok(());
    }
    let limit = arg.and_then(|s| s.parse::<usize>().ok());
    let h = GLOBAL_HISTORY.lock();
    let total = h.entries.len();
    let start = if let Some(n) = limit {
        total.saturating_sub(n)
    } else {
        0
    };
    for (idx, entry) in h.entries.iter().enumerate() {
        if idx >= start {
            crate::executor::shell_println(&alloc::format!("{:5}  {}", idx + 1, entry));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_space_blank_and_multiline_lines_are_not_recorded() {
        assert!(recordable("ls -l"));
        assert!(!recordable(" export TOKEN=x"));
        assert!(!recordable("   "));
        assert!(!recordable("a\nb"));
    }

    #[test]
    fn the_file_keeps_the_last_entries() {
        let mut text = String::new();
        for i in 0..MAX_HISTORY + 5 {
            text.push_str(&alloc::format!("echo {i}\n"));
        }
        text.push_str(" secret\n\n");
        let entries = parse_file(&text);
        assert_eq!(entries.len(), MAX_HISTORY);
        assert_eq!(entries.front().map(String::as_str), Some("echo 5"));
        assert_eq!(
            entries.back().map(String::as_str),
            Some(alloc::format!("echo {}", MAX_HISTORY + 4).as_str())
        );
    }

    #[test]
    fn histfile_defaults_and_can_be_turned_off() {
        crate::shell_state::unset_var("HISTFILE");
        assert_eq!(history_file().as_deref(), Some(HISTORY_FILE));
        crate::shell_state::set_var("HISTFILE", "");
        assert_eq!(history_file(), None);
        crate::shell_state::set_var("HISTFILE", "/tmp/h");
        assert_eq!(history_file().as_deref(), Some("/tmp/h"));
        crate::shell_state::unset_var("HISTFILE");
    }
}
