//! The prompt's line editor (CLI dev-parity plan P1): cursor motion, readline-style
//! control keys, history recall, reverse incremental search (Ctrl-R) and Tab completion.
//!
//! Everything here is pure: [`LineEditor`] turns keys into edits and says what the screen
//! needs ([`Outcome`]); [`Renderer`] turns a prompt, a line and a cursor into terminal
//! bytes, tracking how many rows a wrapped line occupies. The executor owns the session,
//! the completion sources ([`Completer`]) and the actual writes. Typed text may be a
//! secret (`echo $TOKEN`), so every buffer the editor holds is wiped when it is replaced
//! or dropped.

// reason: the shell_test image has no interactive prompt; only the editor's tests use it.
#![cfg_attr(feature = "shell_test", allow(dead_code))]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use wire::session::{key_code, modifiers};

/// Prompt when `PS1` is unset: kept as the fixed prompt every runner waits for.
pub const DEFAULT_PROMPT: &str = "Cellos > ";
/// Longest expanded prompt; a longer one falls back to [`DEFAULT_PROMPT`].
const PROMPT_MAX: usize = 512;
/// Most candidates one double-Tab lists.
const LIST_MAX: usize = 200;

/// What a key asks the editor to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Submit,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    WordLeft,
    WordRight,
    KillToEnd,
    KillToStart,
    KillWordBack,
    KillWordForward,
    Yank,
    ClearScreen,
    Prev,
    Next,
    Complete,
    Search,
    Cancel,
    Escape,
    /// Ctrl-D: end of input on an empty line, delete under the cursor otherwise.
    EndOfInput,
}

/// The editor action of one pressed key, `None` for keys the prompt ignores. Shift is
/// ignored; Control and Alt select the readline bindings.
pub fn action(code: u32, mods: u32) -> Option<Action> {
    use Action::*;
    if crate::executor::submits_line(code, mods) {
        return Some(Submit);
    }
    let letter = |code: u32| {
        let code = if (0x41..=0x5a).contains(&code) {
            code + 0x20
        } else {
            code
        };
        char::from_u32(code).unwrap_or('\0')
    };
    match mods & !modifiers::SHIFT {
        0 => match code {
            key_code::BACKSPACE => Some(Backspace),
            key_code::DELETE => Some(Delete),
            key_code::LEFT => Some(Left),
            key_code::RIGHT => Some(Right),
            key_code::HOME => Some(Home),
            key_code::END => Some(End),
            key_code::UP => Some(Prev),
            key_code::DOWN => Some(Next),
            key_code::TAB => Some(Complete),
            key_code::ESCAPE => Some(Escape),
            _ => None,
        },
        modifiers::CONTROL => match code {
            key_code::LEFT => Some(WordLeft),
            key_code::RIGHT => Some(WordRight),
            key_code::BACKSPACE => Some(KillWordBack),
            code => match letter(code) {
                'a' => Some(Home),
                'e' => Some(End),
                'b' => Some(Left),
                'f' => Some(Right),
                'h' => Some(Backspace),
                'k' => Some(KillToEnd),
                'u' => Some(KillToStart),
                'w' => Some(KillWordBack),
                'y' => Some(Yank),
                'l' => Some(ClearScreen),
                'p' => Some(Prev),
                'n' => Some(Next),
                'r' => Some(Search),
                'g' => Some(Cancel),
                'd' => Some(EndOfInput),
                _ => None,
            },
        },
        modifiers::ALT => match code {
            key_code::BACKSPACE => Some(KillWordBack),
            key_code::LEFT => Some(WordLeft),
            key_code::RIGHT => Some(WordRight),
            code => match letter(code) {
                'b' => Some(WordLeft),
                'f' => Some(WordRight),
                'd' => Some(KillWordForward),
                _ => None,
            },
        },
        _ => None,
    }
}

/// What the screen needs after one key.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// Text was appended at the end of the line from this byte offset: echo it.
    Echo(usize),
    /// Draw the prompt and the line again.
    Redraw,
    /// The line is complete.
    Submit,
    /// Enter on a line that grew past the limit: refuse it whole.
    Overflowed,
    /// End of input (Ctrl-D on an empty line).
    Eof,
    /// Clear the screen, then draw the prompt and the line.
    Clear,
    /// Show these completion candidates under the line, then draw it again.
    List(Vec<String>),
}

/// The prompt to show: `$PS1` expanded ([`expand_prompt`]), else [`DEFAULT_PROMPT`].
pub fn prompt_text() -> String {
    let Some(ps1) = crate::shell_state::get_var("PS1") else {
        return String::from(DEFAULT_PROMPT);
    };
    let cwd = crate::cmd_cwd::get_shell_cwd().unwrap_or_default();
    let user = crate::cmd_sys::session_user();
    let prompt = expand_prompt(&ps1, &cwd, &crate::cmd_cwd::home(), &user);
    if prompt.len() > PROMPT_MAX {
        String::from(DEFAULT_PROMPT)
    } else {
        prompt
    }
}

/// bash-style prompt escapes: `\w` the working directory (home shown as `~`), `\W` its
/// last component, `\u` the user, `\h` the host (`cellos`), `\$` a `$`, `\n` a newline,
/// `\e` ESC (for colors), `\[`/`\]` dropped, `\\` a backslash. Other text is literal;
/// control characters other than ESC are dropped so a prompt cannot reset the terminal.
pub fn expand_prompt(ps1: &str, cwd: &str, home: &str, user: &str) -> String {
    let mut out = String::new();
    let mut chars = ps1.chars();
    let short = |cwd: &str| -> String {
        let home = home.trim_end_matches('/');
        if !home.is_empty() && cwd == home {
            String::from("~")
        } else if !home.is_empty() && cwd.starts_with(home) && cwd[home.len()..].starts_with('/') {
            format!("~{}", &cwd[home.len()..])
        } else {
            String::from(cwd)
        }
    };
    while let Some(c) = chars.next() {
        if c != '\\' {
            if !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            Some('w') => out.push_str(&short(cwd)),
            Some('W') => {
                let shown = short(cwd);
                let last = if shown == "/" || shown == "~" {
                    shown.as_str()
                } else {
                    shown.rsplit('/').next().unwrap_or(&shown)
                };
                out.push_str(last);
            }
            Some('u') => out.push_str(user),
            Some('h') | Some('H') => out.push_str(crate::cmd_sys::HOSTNAME),
            Some('$') => out.push('$'),
            Some('n') => out.push('\n'),
            Some('e') => out.push('\x1b'),
            Some('[') | Some(']') => {}
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Where Tab completion looks.
pub trait Completer {
    /// Every command name (builtins and programs); the editor filters by prefix.
    fn commands(&mut self) -> Vec<String>;
    /// `(name, is_dir)` of each entry of `dir` (`""` = the working directory).
    fn entries(&mut self, dir: &str) -> Vec<(String, bool)>;
}

struct SearchState {
    query: String,
    /// History index of the current match.
    at: Option<usize>,
    failed: bool,
    /// The line as it was before the search, restored by Ctrl-G.
    saved: String,
    saved_cursor: usize,
}

/// One prompt line being edited.
pub struct LineEditor {
    line: String,
    /// Byte offset, always on a character boundary.
    cursor: usize,
    limit: usize,
    overflow: bool,
    kill: String,
    /// The unfinished line, kept while history entries are shown.
    draft: String,
    /// History index shown; the history length means the draft.
    hist: usize,
    search: Option<SearchState>,
    /// The previous key was a Tab that could not complete further.
    tabbed: bool,
}

fn wipe(text: &mut String) {
    ostd::session::zeroize_string(text);
}

fn set(text: &mut String, value: &str) {
    wipe(text);
    text.push_str(value);
}

impl Drop for LineEditor {
    fn drop(&mut self) {
        wipe(&mut self.line);
        wipe(&mut self.kill);
        wipe(&mut self.draft);
        self.end_search();
    }
}

impl LineEditor {
    /// An empty line of at most `limit` bytes; `history_len` entries can be recalled.
    pub fn new(limit: usize, history_len: usize) -> Self {
        Self {
            line: String::new(),
            cursor: 0,
            limit,
            overflow: false,
            kill: String::new(),
            draft: String::new(),
            hist: history_len,
            search: None,
            tabbed: false,
        }
    }

    pub fn line(&self) -> &str {
        &self.line
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Hand the line to the caller, who then owns wiping it.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        core::mem::take(&mut self.line)
    }

    /// Drop the line (input was lost) and start over.
    pub fn reset(&mut self, history_len: usize) {
        wipe(&mut self.line);
        wipe(&mut self.draft);
        self.end_search();
        self.cursor = 0;
        self.overflow = false;
        self.hist = history_len;
        self.tabbed = false;
    }

    /// The prompt to draw: `base`, or the search prompt while Ctrl-R is active.
    pub fn prompt<'a>(&self, base: &'a str) -> alloc::borrow::Cow<'a, str> {
        match &self.search {
            Some(search) => alloc::borrow::Cow::Owned(format!(
                "({}reverse-i-search)`{}': ",
                if search.failed { "failed " } else { "" },
                search.query
            )),
            None => alloc::borrow::Cow::Borrowed(base),
        }
    }

    fn end_search(&mut self) {
        if let Some(mut search) = self.search.take() {
            wipe(&mut search.query);
            wipe(&mut search.saved);
        }
    }

    /// Typed or pasted text at the cursor.
    pub fn insert(&mut self, text: &str, history: &[String]) -> Outcome {
        self.tabbed = false;
        if self.search.is_some() {
            if let Some(search) = self.search.as_mut() {
                search.query.push_str(text);
            }
            let before = self
                .search
                .as_ref()
                .and_then(|s| s.at)
                .map_or(history.len(), |at| at + 1);
            self.find(history, before);
            return Outcome::Redraw;
        }
        if self.overflow || self.line.len() + text.len() > self.limit {
            self.overflow = true;
            return Outcome::Nothing;
        }
        if text.is_empty() {
            return Outcome::Nothing;
        }
        let at_end = self.cursor == self.line.len();
        let start = self.cursor;
        self.line.insert_str(self.cursor, text);
        self.cursor += text.len();
        if at_end {
            Outcome::Echo(start)
        } else {
            Outcome::Redraw
        }
    }

    /// Search `history[..before]` backwards for the query and show the match.
    fn find(&mut self, history: &[String], before: usize) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.query.is_empty() {
            search.at = None;
            search.failed = false;
            return;
        }
        let found = (0..before.min(history.len()))
            .rev()
            .find_map(|i| history[i].find(search.query.as_str()).map(|at| (i, at)));
        match found {
            Some((index, offset)) => {
                search.at = Some(index);
                search.failed = false;
                set(&mut self.line, &history[index]);
                self.cursor = offset;
            }
            None => search.failed = true,
        }
    }

    /// One key.
    pub fn apply(
        &mut self,
        action: Action,
        history: &[String],
        completer: &mut dyn Completer,
    ) -> Outcome {
        let tabbed = core::mem::take(&mut self.tabbed);
        if self.search.is_some() {
            match action {
                Action::Search => {
                    let at = self.search.as_ref().and_then(|s| s.at);
                    match at {
                        Some(at) => self.find(history, at),
                        None => self.find(history, history.len()),
                    }
                    return Outcome::Redraw;
                }
                Action::Backspace => {
                    if let Some(search) = self.search.as_mut() {
                        search.query.pop();
                    }
                    self.find(history, history.len());
                    return Outcome::Redraw;
                }
                Action::Cancel => {
                    if let Some(search) = self.search.as_ref() {
                        let (saved, cursor) = (search.saved.clone(), search.saved_cursor);
                        set(&mut self.line, &saved);
                        self.cursor = cursor;
                        let mut saved = saved;
                        wipe(&mut saved);
                    }
                    self.end_search();
                    return Outcome::Redraw;
                }
                Action::Escape => {
                    self.end_search();
                    return Outcome::Redraw;
                }
                other => {
                    self.end_search();
                    return match self.edit(other, history, completer, tabbed) {
                        Outcome::Nothing | Outcome::Echo(_) => Outcome::Redraw,
                        outcome => outcome,
                    };
                }
            }
        }
        self.edit(action, history, completer, tabbed)
    }

    fn edit(
        &mut self,
        action: Action,
        history: &[String],
        completer: &mut dyn Completer,
        tabbed: bool,
    ) -> Outcome {
        use Action::*;
        match action {
            Submit if self.overflow => Outcome::Overflowed,
            Submit => {
                self.cursor = self.line.len();
                Outcome::Submit
            }
            Backspace => match self.line[..self.cursor].chars().next_back() {
                Some(c) => {
                    self.cursor -= c.len_utf8();
                    self.line.remove(self.cursor);
                    Outcome::Redraw
                }
                None => Outcome::Nothing,
            },
            Delete => self.delete_forward(),
            EndOfInput if self.line.is_empty() => Outcome::Eof,
            EndOfInput => self.delete_forward(),
            Left => self.move_to(prev_boundary(&self.line, self.cursor)),
            Right => self.move_to(next_boundary(&self.line, self.cursor)),
            Home => self.move_to(0),
            End => self.move_to(self.line.len()),
            WordLeft => self.move_to(word_left(&self.line, self.cursor, is_word_char)),
            WordRight => self.move_to(word_right(&self.line, self.cursor)),
            KillToEnd => self.kill_range(self.cursor, self.line.len()),
            KillToStart => self.kill_range(0, self.cursor),
            KillWordBack => {
                let start = word_left(&self.line, self.cursor, |c| !c.is_whitespace());
                self.kill_range(start, self.cursor)
            }
            KillWordForward => {
                let end = word_right(&self.line, self.cursor);
                self.kill_range(self.cursor, end)
            }
            Yank => {
                if self.kill.is_empty() || self.line.len() + self.kill.len() > self.limit {
                    return Outcome::Nothing;
                }
                self.line.insert_str(self.cursor, &self.kill);
                self.cursor += self.kill.len();
                Outcome::Redraw
            }
            ClearScreen => Outcome::Clear,
            Prev | Next => self.recall(action == Prev, history),
            Complete => self.complete(completer, tabbed),
            Search => {
                self.search = Some(SearchState {
                    query: String::new(),
                    at: None,
                    failed: false,
                    saved: self.line.clone(),
                    saved_cursor: self.cursor,
                });
                Outcome::Redraw
            }
            Cancel | Escape => Outcome::Nothing,
        }
    }

    fn delete_forward(&mut self) -> Outcome {
        if self.cursor < self.line.len() {
            self.line.remove(self.cursor);
            Outcome::Redraw
        } else {
            Outcome::Nothing
        }
    }

    fn move_to(&mut self, cursor: usize) -> Outcome {
        if cursor == self.cursor {
            return Outcome::Nothing;
        }
        self.cursor = cursor;
        Outcome::Redraw
    }

    fn kill_range(&mut self, start: usize, end: usize) -> Outcome {
        if start >= end {
            return Outcome::Nothing;
        }
        set(&mut self.kill, &self.line[start..end]);
        self.line.replace_range(start..end, "");
        self.cursor = start;
        Outcome::Redraw
    }

    fn recall(&mut self, older: bool, history: &[String]) -> Outcome {
        let len = history.len();
        self.hist = self.hist.min(len);
        if self.hist == len {
            let line = core::mem::take(&mut self.line);
            wipe(&mut self.draft);
            self.draft = line;
        }
        self.overflow = false;
        self.hist = if older {
            self.hist.saturating_sub(1)
        } else {
            (self.hist + 1).min(len)
        };
        let shown = history.get(self.hist).unwrap_or(&self.draft).clone();
        set(&mut self.line, &shown);
        let mut shown = shown;
        wipe(&mut shown);
        self.cursor = self.line.len();
        Outcome::Redraw
    }

    fn complete(&mut self, completer: &mut dyn Completer, tabbed: bool) -> Outcome {
        let start = word_start(&self.line, self.cursor);
        let word = String::from(&self.line[start..self.cursor]);
        if word.starts_with(['\'', '"']) {
            return Outcome::Nothing;
        }
        let command = !word.contains('/') && command_position(&self.line[..start]);
        let mut candidates: Vec<(String, bool)> = if command {
            completer
                .commands()
                .into_iter()
                .filter(|name| name.starts_with(word.as_str()))
                .map(|name| (name, false))
                .collect()
        } else {
            let (dir, base) = match word.rfind('/') {
                Some(i) => (&word[..=i], &word[i + 1..]),
                None => ("", word.as_str()),
            };
            let lookup = home_path(dir);
            completer
                .entries(&lookup)
                .into_iter()
                .filter(|(name, _)| {
                    name.starts_with(base)
                        && name != "."
                        && name != ".."
                        && (base.starts_with('.') || !name.starts_with('.'))
                })
                .map(|(name, is_dir)| (format!("{dir}{name}"), is_dir))
                .collect()
        };
        candidates.sort();
        candidates.dedup_by(|a, b| a.0 == b.0);
        let replacement = match candidates.as_slice() {
            [] => return Outcome::Nothing,
            [(text, is_dir)] => format!("{text}{}", if *is_dir { "/" } else { " " }),
            many => {
                let common = common_prefix(many.iter().map(|(text, _)| text.as_str()));
                if common.len() > word.len() {
                    self.tabbed = true;
                    String::from(common)
                } else if tabbed {
                    let shown = many
                        .iter()
                        .map(|(text, is_dir)| {
                            let name = text.rsplit('/').next().unwrap_or(text);
                            if *is_dir && !command {
                                format!("{name}/")
                            } else {
                                String::from(name)
                            }
                        })
                        .collect();
                    return Outcome::List(shown);
                } else {
                    self.tabbed = true;
                    return Outcome::Nothing;
                }
            }
        };
        if self.line.len() - word.len() + replacement.len() > self.limit {
            return Outcome::Nothing;
        }
        self.line.replace_range(start..self.cursor, &replacement);
        self.cursor = start + replacement.len();
        Outcome::Redraw
    }
}

fn prev_boundary(line: &str, cursor: usize) -> usize {
    line[..cursor]
        .chars()
        .next_back()
        .map_or(cursor, |c| cursor - c.len_utf8())
}

fn next_boundary(line: &str, cursor: usize) -> usize {
    line[cursor..]
        .chars()
        .next()
        .map_or(cursor, |c| cursor + c.len_utf8())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Start of the word before `cursor`: skip non-word characters, then word characters.
fn word_left(line: &str, cursor: usize, word: impl Fn(char) -> bool) -> usize {
    let mut at = cursor;
    let mut seen_word = false;
    for (i, c) in line[..cursor].char_indices().rev() {
        if word(c) {
            seen_word = true;
        } else if seen_word {
            break;
        }
        at = i;
    }
    at
}

/// End of the word after `cursor` (alphanumeric words).
fn word_right(line: &str, cursor: usize) -> usize {
    let mut seen_word = false;
    for (i, c) in line[cursor..].char_indices() {
        if is_word_char(c) {
            seen_word = true;
        } else if seen_word {
            return cursor + i;
        }
    }
    line.len()
}

/// Start of the word being completed: after the last blank or shell operator.
fn word_start(line: &str, cursor: usize) -> usize {
    line[..cursor]
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || "|;&<>()".contains(*c))
        .map_or(0, |(i, c)| i + c.len_utf8())
}

/// Whether a word after `before` names a command: the line start, after an operator, a
/// control keyword or a command that runs its argument.
fn command_position(before: &str) -> bool {
    let trimmed = before.trim_end();
    if trimmed.is_empty() || trimmed.ends_with(['|', ';', '&', '(']) {
        return true;
    }
    let last = trimmed
        .rsplit(|c: char| c.is_whitespace())
        .next()
        .unwrap_or("");
    matches!(
        last,
        "then"
            | "do"
            | "else"
            | "which"
            | "man"
            | "time"
            | "xargs"
            | "watch"
            | "exec"
            | "timeout"
            | "command"
            | "type"
    )
}

/// A completion directory with a leading `~/` looked up under `/data/`.
fn home_path(dir: &str) -> String {
    match dir.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", crate::cmd_cwd::HOME),
        None => String::from(dir),
    }
}

fn common_prefix<'a>(mut words: impl Iterator<Item = &'a str>) -> &'a str {
    let Some(first) = words.next() else {
        return "";
    };
    let mut len = first.len();
    for word in words {
        len = first
            .char_indices()
            .zip(word.chars())
            .find(|((_, a), b)| a != b)
            .map_or(len.min(word.len()), |((i, _), _)| i)
            .min(len);
    }
    &first[..len]
}

/// Display columns of `text` on the terminal: escape sequences take none.
pub fn display_width(text: &str) -> usize {
    let mut width = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        width += crate::edit::cell_width(c);
    }
    width
}

/// Candidates in rows of columns fitting `cols`, at most [`LIST_MAX`] of them.
pub fn format_list(names: &[String], cols: usize) -> String {
    let shown = &names[..names.len().min(LIST_MAX)];
    let width = shown.iter().map(|n| display_width(n)).max().unwrap_or(0) + 2;
    let per_row = (cols / width).max(1);
    let mut out = String::new();
    for row in shown.chunks(per_row) {
        for (i, name) in row.iter().enumerate() {
            out.push_str(name);
            if i + 1 < row.len() {
                for _ in display_width(name)..width {
                    out.push(' ');
                }
            }
        }
        out.push('\n');
    }
    if names.len() > shown.len() {
        out.push_str(&format!("... and {} more\n", names.len() - shown.len()));
    }
    out
}

/// Draws the prompt line, wrapped at `cols`, and remembers the row of the cursor relative
/// to the prompt's first row so the next draw starts there.
pub struct Renderer {
    cols: usize,
    row: usize,
}

impl Renderer {
    pub fn new(cols: usize) -> Self {
        Self {
            cols: if cols == 0 { 80 } else { cols },
            row: 0,
        }
    }

    pub fn set_cols(&mut self, cols: usize) {
        if cols != 0 {
            self.cols = cols;
        }
    }

    /// The cursor is at the start of a fresh row (after a newline or a cleared screen).
    pub fn reset(&mut self) {
        self.row = 0;
    }

    /// Row of the cursor after `width` columns were written from the prompt start: a row
    /// that just filled up leaves the cursor on it (pending wrap) until the next byte.
    fn row_after(&self, width: usize) -> usize {
        if width > 0 && width.is_multiple_of(self.cols) {
            width / self.cols - 1
        } else {
            width / self.cols
        }
    }

    /// Account for text echoed at the end of the line.
    pub fn echoed(&mut self, prompt: &str, line: &str) {
        self.row = self.row_after(display_width(prompt) + display_width(line));
    }

    /// Redraw the whole prompt line with the cursor at byte `cursor` of `line`.
    pub fn render(&mut self, prompt: &str, line: &str, cursor: usize, out: &mut Vec<u8>) {
        if self.row > 0 {
            out.extend_from_slice(format!("\x1b[{}A", self.row).as_bytes());
        }
        out.extend_from_slice(b"\r\x1b[J");
        out.extend_from_slice(prompt.as_bytes());
        out.extend_from_slice(line.as_bytes());
        let prompt_width = display_width(prompt);
        let end = prompt_width + display_width(line);
        let end_row = self.row_after(end);
        if cursor >= line.len() {
            self.row = end_row;
            return;
        }
        let target = prompt_width + display_width(&line[..cursor]);
        let (row, col) = (target / self.cols, target % self.cols);
        if end_row > row {
            out.extend_from_slice(format!("\x1b[{}A", end_row - row).as_bytes());
        }
        out.push(b'\r');
        if col > 0 {
            out.extend_from_slice(format!("\x1b[{col}C").as_bytes());
        }
        self.row = row;
    }

    /// Move to the end of the line and past it (Enter, Ctrl-C, a completion list).
    pub fn finish(&mut self, prompt: &str, line: &str, cursor: usize, out: &mut Vec<u8>) {
        if cursor < line.len() {
            self.render(prompt, line, line.len(), out);
        }
        self.row = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    struct Fixed {
        commands: Vec<&'static str>,
        entries: Vec<(&'static str, Vec<(&'static str, bool)>)>,
        asked: Vec<String>,
    }

    impl Completer for Fixed {
        fn commands(&mut self) -> Vec<String> {
            self.commands.iter().map(|s| s.to_string()).collect()
        }
        fn entries(&mut self, dir: &str) -> Vec<(String, bool)> {
            self.asked.push(dir.to_string());
            self.entries
                .iter()
                .find(|(d, _)| *d == dir)
                .map(|(_, list)| list.iter().map(|(n, d)| (n.to_string(), *d)).collect())
                .unwrap_or_default()
        }
    }

    fn fixed() -> Fixed {
        Fixed {
            commands: vec!["cat", "cd", "cp", "grep", "git"],
            entries: vec![
                (
                    "",
                    vec![
                        ("src", true),
                        ("script.sh", false),
                        ("README", false),
                        (".hidden", false),
                    ],
                ),
                ("src/", vec![("main.rs", false), ("lib.rs", false)]),
                ("/data/", vec![("notes.txt", false)]),
            ],
            asked: Vec::new(),
        }
    }

    fn typed(text: &str) -> LineEditor {
        let mut editor = LineEditor::new(4096, 0);
        editor.insert(text, &[]);
        editor
    }

    fn press(editor: &mut LineEditor, action: Action) -> Outcome {
        editor.apply(action, &[], &mut fixed())
    }

    #[test]
    fn prompt_escapes_expand() {
        let p = |ps1: &str, cwd: &str| expand_prompt(ps1, cwd, "/data", "dev");
        assert_eq!(p("\\w \\$ ", "/data/src"), "~/src $ ");
        assert_eq!(p("\\w", "/data"), "~");
        assert_eq!(p("\\w", "/database"), "/database");
        assert_eq!(p("\\W> ", "/tmp/a/b"), "b> ");
        assert_eq!(p("\\W", "/"), "/");
        assert_eq!(p("\\u@\\h:", "/"), "dev@cellos:");
        assert_eq!(
            p("\\[\\e[32m\\]\\w\\[\\e[0m\\]$ ", "/tmp"),
            "\x1b[32m/tmp\x1b[0m$ "
        );
        assert_eq!(p("a\x07b\\q\\", "/"), "ab\\q\\");
    }

    #[test]
    fn keys_map_to_readline_actions() {
        use Action::*;
        let ctrl = modifiers::CONTROL;
        assert_eq!(action(key_code::ENTER, 0), Some(Submit));
        assert_eq!(action(u32::from(b'j'), ctrl), Some(Submit));
        assert_eq!(action(key_code::LEFT, 0), Some(Left));
        assert_eq!(action(key_code::LEFT, modifiers::SHIFT), Some(Left));
        assert_eq!(action(key_code::LEFT, ctrl), Some(WordLeft));
        assert_eq!(action(u32::from(b'a'), ctrl), Some(Home));
        assert_eq!(action(u32::from(b'A'), ctrl | modifiers::SHIFT), Some(Home));
        assert_eq!(action(u32::from(b'r'), ctrl), Some(Search));
        assert_eq!(action(u32::from(b'h'), ctrl), Some(Backspace));
        assert_eq!(action(u32::from(b'b'), modifiers::ALT), Some(WordLeft));
        assert_eq!(action(key_code::TAB, 0), Some(Complete));
        assert_eq!(action(u32::from(b'x'), ctrl), None);
        assert_eq!(action(u32::from(b'a'), ctrl | modifiers::ALT), None);
    }

    #[test]
    fn typing_at_the_end_echoes_and_in_the_middle_redraws() {
        let mut editor = LineEditor::new(4096, 0);
        assert_eq!(editor.insert("ech", &[]), Outcome::Echo(0));
        assert_eq!(editor.insert("o", &[]), Outcome::Echo(3));
        press(&mut editor, Action::Home);
        assert_eq!(editor.insert("x", &[]), Outcome::Redraw);
        assert_eq!((editor.line(), editor.cursor()), ("xecho", 1));
    }

    #[test]
    fn cursor_motion_respects_utf8_and_words() {
        let mut editor = typed("echo héllo wörld");
        press(&mut editor, Action::Left);
        assert_eq!(editor.cursor(), "echo héllo wörl".len());
        press(&mut editor, Action::WordLeft);
        assert_eq!(editor.cursor(), "echo héllo ".len());
        press(&mut editor, Action::WordLeft);
        assert_eq!(editor.cursor(), "echo ".len());
        press(&mut editor, Action::WordRight);
        assert_eq!(editor.cursor(), "echo héllo".len());
        press(&mut editor, Action::Backspace);
        assert_eq!(editor.line(), "echo héll wörld");
        press(&mut editor, Action::Delete);
        assert_eq!(editor.line(), "echo héllwörld");
        press(&mut editor, Action::End);
        assert_eq!(press(&mut editor, Action::Delete), Outcome::Nothing);
    }

    #[test]
    fn kills_go_to_the_yank_buffer() {
        let mut editor = typed("git commit -m msg");
        press(&mut editor, Action::KillWordBack);
        assert_eq!(editor.line(), "git commit -m ");
        press(&mut editor, Action::Home);
        press(&mut editor, Action::Yank);
        assert_eq!(editor.line(), "msggit commit -m ");
        press(&mut editor, Action::KillToEnd);
        assert_eq!(editor.line(), "msg");
        press(&mut editor, Action::KillToStart);
        assert_eq!((editor.line(), editor.cursor()), ("", 0));
        press(&mut editor, Action::Yank);
        assert_eq!(editor.line(), "msg");
        press(&mut editor, Action::Home);
        press(&mut editor, Action::KillWordForward);
        assert_eq!(editor.line(), "");
    }

    #[test]
    fn ctrl_d_ends_input_only_on_an_empty_line() {
        let mut editor = typed("ab");
        press(&mut editor, Action::Home);
        assert_eq!(press(&mut editor, Action::EndOfInput), Outcome::Redraw);
        assert_eq!(editor.line(), "b");
        let mut empty = LineEditor::new(4096, 0);
        assert_eq!(press(&mut empty, Action::EndOfInput), Outcome::Eof);
    }

    #[test]
    fn history_recall_keeps_the_draft() {
        let history = vec!["ls".to_string(), "pwd".to_string()];
        let mut editor = LineEditor::new(4096, history.len());
        editor.insert("dra", &history);
        editor.apply(Action::Prev, &history, &mut fixed());
        assert_eq!(editor.line(), "pwd");
        editor.apply(Action::Prev, &history, &mut fixed());
        editor.apply(Action::Prev, &history, &mut fixed());
        assert_eq!(editor.line(), "ls");
        editor.apply(Action::Next, &history, &mut fixed());
        editor.apply(Action::Next, &history, &mut fixed());
        assert_eq!((editor.line(), editor.cursor()), ("dra", 3));
    }

    #[test]
    fn reverse_search_finds_older_matches_and_cancel_restores() {
        let history = vec![
            "cargo build".to_string(),
            "ls /tmp".to_string(),
            "cargo test".to_string(),
        ];
        let mut editor = LineEditor::new(4096, history.len());
        editor.insert("draft", &history);
        let mut c = fixed();
        editor.apply(Action::Search, &history, &mut c);
        assert_eq!(editor.prompt("$ "), "(reverse-i-search)`': ");
        editor.insert("car", &history);
        assert_eq!(editor.line(), "cargo test");
        assert_eq!(editor.cursor(), 0);
        editor.apply(Action::Search, &history, &mut c);
        assert_eq!(editor.line(), "cargo build");
        editor.insert("x", &history);
        assert_eq!(editor.prompt("$ "), "(failed reverse-i-search)`carx': ");
        assert_eq!(editor.line(), "cargo build");
        editor.apply(Action::Cancel, &history, &mut c);
        assert_eq!(
            (editor.line(), editor.prompt("$ ").as_ref()),
            ("draft", "$ ")
        );
        // Enter during a search submits the match.
        editor.apply(Action::Search, &history, &mut c);
        editor.insert("ls", &history);
        assert_eq!(
            editor.apply(Action::Submit, &history, &mut c),
            Outcome::Submit
        );
        assert_eq!(editor.take(), "ls /tmp");
    }

    #[test]
    fn search_then_motion_keeps_the_match_for_editing() {
        let history = vec!["echo one".to_string()];
        let mut editor = LineEditor::new(4096, 1);
        let mut c = fixed();
        editor.apply(Action::Search, &history, &mut c);
        editor.insert("one", &history);
        assert_eq!(editor.apply(Action::End, &history, &mut c), Outcome::Redraw);
        assert_eq!(editor.prompt("$ "), "$ ");
        assert_eq!((editor.line(), editor.cursor()), ("echo one", 8));
    }

    #[test]
    fn tab_completes_commands_at_the_start_and_paths_after() {
        let mut c = fixed();
        let mut editor = typed("gre");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "grep ");
        let mut editor = typed("cat sr");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "cat src/");
        editor.insert("m", &[]);
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "cat src/main.rs ");
        let mut editor = typed("ls | gi");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "ls | git ");
        let mut editor = typed("cat ~/no");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "cat ~/notes.txt ");
        assert!(c.asked.contains(&"/data/".to_string()));
    }

    #[test]
    fn tab_inserts_the_common_prefix_then_lists_on_the_second_press() {
        let mut c = fixed();
        let mut editor = typed("c");
        assert_eq!(
            editor.apply(Action::Complete, &[], &mut c),
            Outcome::Nothing
        );
        assert_eq!(
            editor.apply(Action::Complete, &[], &mut c),
            Outcome::List(vec!["cat".to_string(), "cd".to_string(), "cp".to_string()])
        );
        let mut editor = typed("g");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "g");
        // Hidden files only when asked for; directories listed with a slash.
        let mut editor = typed("ls ");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(
            editor.apply(Action::Complete, &[], &mut c),
            Outcome::List(vec![
                "README".to_string(),
                "script.sh".to_string(),
                "src/".to_string()
            ])
        );
        let mut editor = typed("cat .h");
        editor.apply(Action::Complete, &[], &mut c);
        assert_eq!(editor.line(), "cat .hidden ");
        let mut editor = typed("ls s");
        assert_eq!(
            editor.apply(Action::Complete, &[], &mut c),
            Outcome::Nothing
        );
        assert_eq!(editor.line(), "ls s");
        assert_eq!(
            editor.apply(Action::Complete, &[], &mut c),
            Outcome::List(vec!["script.sh".to_string(), "src/".to_string()])
        );
        // One candidate completes in full; a directory keeps the word open with `/`.
        let mut editor = typed("ls sr");
        assert_eq!(editor.apply(Action::Complete, &[], &mut c), Outcome::Redraw);
        assert_eq!(editor.line(), "ls src/");
    }

    #[test]
    fn overflow_is_refused_whole_and_history_recall_clears_it() {
        let mut editor = LineEditor::new(8, 1);
        let history = vec!["ls".to_string()];
        editor.insert("12345678", &history);
        assert_eq!(editor.insert("9", &history), Outcome::Nothing);
        assert_eq!(editor.insert("", &history), Outcome::Nothing);
        assert_eq!(
            editor.apply(Action::Submit, &history, &mut fixed()),
            Outcome::Overflowed
        );
        editor.apply(Action::Prev, &history, &mut fixed());
        assert_eq!(
            editor.apply(Action::Submit, &history, &mut fixed()),
            Outcome::Submit
        );
    }

    #[test]
    fn width_skips_escape_sequences() {
        assert_eq!(display_width("\x1b[1;32m/data\x1b[0m $ "), 8);
        assert_eq!(display_width("日本"), 4);
    }

    #[test]
    fn render_draws_and_places_the_cursor() {
        let mut r = Renderer::new(80);
        let mut out = Vec::new();
        r.render("$ ", "echo hi", 4, &mut out);
        assert_eq!(out, b"\r\x1b[J$ echo hi\r\x1b[6C");
        out.clear();
        r.render("$ ", "echo hi", 7, &mut out);
        assert_eq!(out, b"\r\x1b[J$ echo hi");
    }

    #[test]
    fn render_tracks_wrapped_rows() {
        let mut r = Renderer::new(10);
        let mut out = Vec::new();
        // 2 + 13 = 15 columns: two rows, the cursor on the second.
        r.render("$ ", "0123456789abc", 13, &mut out);
        out.clear();
        // Redraw starts one row up; the cursor goes to column 3 of the first row.
        r.render("$ ", "0123456789abc", 1, &mut out);
        assert_eq!(out, b"\x1b[1A\r\x1b[J$ 0123456789abc\x1b[1A\r\x1b[3C");
        // A line ending exactly at the edge keeps the cursor on that row (pending wrap).
        let mut r = Renderer::new(10);
        r.echoed("$ ", "01234567");
        out.clear();
        r.render("$ ", "01234567", 8, &mut out);
        assert_eq!(out, b"\r\x1b[J$ 01234567");
    }

    #[test]
    fn lists_fit_the_terminal_width() {
        let names: Vec<String> = ["a", "bb", "ccc"].iter().map(|s| s.to_string()).collect();
        assert_eq!(format_list(&names, 80), "a    bb   ccc\n");
        assert_eq!(format_list(&names, 10), "a    bb\nccc\n");
    }
}
