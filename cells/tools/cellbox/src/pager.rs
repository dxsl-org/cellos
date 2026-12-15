//! `less` / `more [FILE...]`: a read-only pager on the shell's own terminal session.
//!
//! At an interactive terminal (a session, nothing but the REPL's capture active) the
//! text is shown full screen with Ratatui; anywhere else (a captured pipeline stage, a
//! redirect, `$(...)`, a one-shot, a `sh -c` line such as an SSH `exec`) it is copied
//! through unchanged, like POSIX `more` on a non-terminal. `cat FILE | less` pages the piped bytes. Several files are joined
//! with a `::::` header each, as `more` does. Input is held in memory: at most
//! [`MAX_BYTES`] and [`MAX_LINES`] lines (the rest is cut with a notice).
//!
//! Keys: `q`/Escape quit; Space, `f`, PageDown next page; `b`, PageUp previous page;
//! Enter, `j`, Down one line down; `k`, Up one line up; `d`/`u` half a page; `g`/Home
//! first line; `G`/End last page; Left/Right scroll sideways; `/PATTERN` search
//! forward (literal, case-sensitive), `n`/`N` repeat forward/backward; `h` help.
//! Ctrl-C ends with status 130, a lost terminal with 125.
//!
//! The view state and the drawing are pure ([`Pager`], [`draw`]), host-tested in
//! `pager/tests.rs`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use terminal_sdk::codec::{KeyState, KeySymbol};
use vitui::event::{Event, Key};
use vitui::ratatui::core::buffer::Buffer;
use vitui::ratatui::core::layout::Rect;
use vitui::theme::Theme;

/// Most bytes paged at once (the shell's 1 MiB file bound).
pub const MAX_BYTES: usize = 1024 * 1024;
/// Most lines paged at once; line starts are kept as `u32` offsets.
pub const MAX_LINES: usize = 131_072;
const TAB_STOP: usize = 8;
const MAX_PATTERN: usize = 256;
/// Status after Ctrl-C.
pub const INTERRUPTED: i32 = 130;
/// Status when the terminal session was lost.
pub const SESSION_LOST: i32 = 125;

/// Set for a shell that runs one command line (`sh -c`, an SSH `exec`): the pager then
/// always copies through, since the client may have no terminal at all.
static PASSTHROUGH: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Make every later pager call copy its input through.
#[cfg(not(feature = "shell_test"))] // reason: only the `sh -c`/`sh -s` entry in `main` sets it
pub fn set_passthrough() {
    PASSTHROUGH.store(true, core::sync::atomic::Ordering::Relaxed);
}

const HELP: [&str; 10] = [
    "q, Escape           quit",
    "Space, f, PageDown  next page          b, PageUp   previous page",
    "Enter, j, Down      one line down      k, Up       one line up",
    "d                   half page down     u           half page up",
    "g, Home             first line         G, End      last page",
    "Left, Right         scroll sideways",
    "/PATTERN Enter      search forward (literal, case-sensitive)",
    "n                   next match         N           previous match",
    "h                   this help (any key closes it)",
    "Ctrl-C              stop (status 130)",
];

/// What the caller does after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Continue,
    Exit(i32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    View,
    Help,
    /// Typing a search pattern after `/`.
    Search(String),
}

/// The text being paged and the view over it.
pub struct Pager {
    text: Vec<u8>,
    /// Byte offset where each line starts; a line ends before the next start's LF.
    starts: Vec<u32>,
    name: String,
    /// First line on screen.
    pub top: usize,
    /// First display column on screen.
    pub left: usize,
    /// Text rows on screen (set by [`draw`]).
    pub rows: usize,
    /// Text columns on screen (set by [`draw`]).
    pub cols: usize,
    mode: Mode,
    pattern: Option<String>,
    /// Shown in the status line until the next key.
    pub message: Option<String>,
}

impl Pager {
    /// Page `text` under the title `name`. Text past [`MAX_BYTES`] or [`MAX_LINES`] is
    /// cut and a notice says so.
    pub fn new(mut text: Vec<u8>, name: &str) -> Self {
        let mut message = None;
        if text.len() > MAX_BYTES {
            text.truncate(MAX_BYTES);
            message = Some(format!("input cut at {MAX_BYTES} bytes"));
        }
        let mut starts = Vec::new();
        let mut at = 0;
        while at < text.len() {
            if starts.len() == MAX_LINES {
                text.truncate(at);
                message = Some(format!("input cut at {MAX_LINES} lines"));
                break;
            }
            starts.push(at as u32);
            at = match text[at..].iter().position(|&b| b == b'\n') {
                Some(lf) => at + lf + 1,
                None => text.len(),
            };
        }
        Self {
            text,
            starts,
            name: String::from(name),
            top: 0,
            left: 0,
            rows: 1,
            cols: 80,
            mode: Mode::View,
            pattern: None,
            message,
        }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Bytes of line `index` without its LF (and without a CR before it).
    pub fn line(&self, index: usize) -> &[u8] {
        let start = self.starts[index] as usize;
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.text.len(), |&next| next as usize);
        let mut line = &self.text[start..end];
        if let Some(rest) = line.strip_suffix(b"\n") {
            line = rest;
        }
        line.strip_suffix(b"\r").unwrap_or(line)
    }

    fn last_top(&self) -> usize {
        self.line_count().saturating_sub(self.rows.max(1))
    }

    fn scroll(&mut self, delta: isize) {
        self.top = self.top.saturating_add_signed(delta).min(self.last_top());
    }

    fn page(&self) -> isize {
        self.rows.max(1) as isize
    }

    /// Move to the next (or previous) line holding the pattern, starting after the top.
    fn find(&mut self, forward: bool) {
        let Some(pattern) = self.pattern.clone() else {
            self.message = Some(String::from("no previous search"));
            return;
        };
        let needle = pattern.as_bytes();
        let hit = |i: &usize| self.line(*i).windows(needle.len()).any(|w| w == needle);
        let found = if forward {
            (self.top + 1..self.line_count()).find(hit)
        } else {
            (0..self.top).rev().find(hit)
        };
        match found {
            // A match keeps its line at the top even near the end.
            Some(line) => self.top = line,
            None => self.message = Some(format!("Pattern not found: {pattern}")),
        }
    }

    /// Apply one input event.
    pub fn on_event(&mut self, event: &Event) -> Step {
        match event {
            Event::Interrupt => return Step::Exit(INTERRUPTED),
            Event::Eof => return Step::Exit(0),
            _ => {}
        }
        if self.mode == Mode::Help {
            if matches!(event, Event::Text(_)) || matches!(event, Event::Key(key) if pressed(key)) {
                self.mode = Mode::View;
            }
            return Step::Continue;
        }
        if let Mode::Search(input) = &mut self.mode {
            match event {
                Event::Text(text) | Event::Paste(text) => {
                    let room = MAX_PATTERN.saturating_sub(input.len());
                    let text: String = text.chars().filter(|c| !c.is_control()).collect();
                    if text.len() <= room {
                        input.push_str(&text);
                    }
                }
                Event::Key(key) if pressed(key) => match key.symbol {
                    KeySymbol::Backspace if input.is_empty() => self.mode = Mode::View,
                    KeySymbol::Backspace => {
                        input.pop();
                    }
                    KeySymbol::Escape => self.mode = Mode::View,
                    KeySymbol::Enter => {
                        let input = core::mem::take(input);
                        self.mode = Mode::View;
                        if !input.is_empty() {
                            self.pattern = Some(input);
                        }
                        self.find(true);
                    }
                    _ => {}
                },
                _ => {}
            }
            return Step::Continue;
        }
        self.message = None;
        match event {
            Event::Text(text) => {
                for c in text.chars() {
                    match &mut self.mode {
                        // The rest of the text after `/` belongs to the prompt.
                        Mode::Search(input) => {
                            if !c.is_control() && input.len() + c.len_utf8() <= MAX_PATTERN {
                                input.push(c);
                            }
                        }
                        Mode::Help => break,
                        Mode::View => {
                            if let Step::Exit(status) = self.on_char(c) {
                                return Step::Exit(status);
                            }
                        }
                    }
                }
                Step::Continue
            }
            Event::Key(key) if pressed(key) && key.modifiers.control => {
                match key.symbol {
                    KeySymbol::Character('f' | 'F') => self.scroll(self.page()),
                    KeySymbol::Character('b' | 'B') => self.scroll(-self.page()),
                    KeySymbol::Character('d' | 'D') => self.scroll(self.page() / 2),
                    KeySymbol::Character('u' | 'U') => self.scroll(-(self.page() / 2)),
                    _ => {}
                }
                Step::Continue
            }
            Event::Key(key) if pressed(key) && !key.modifiers.alt => self.on_key(key.symbol),
            _ => Step::Continue,
        }
    }

    fn on_char(&mut self, c: char) -> Step {
        match c {
            'q' | 'Q' => return Step::Exit(0),
            ' ' | 'f' => self.scroll(self.page()),
            'b' => self.scroll(-self.page()),
            'j' | 'e' => self.scroll(1),
            'k' | 'y' => self.scroll(-1),
            'd' => self.scroll(self.page() / 2),
            'u' => self.scroll(-(self.page() / 2)),
            'g' | '<' => self.top = 0,
            'G' | '>' => self.top = self.last_top(),
            '/' => self.mode = Mode::Search(String::new()),
            'n' => self.find(true),
            'N' => self.find(false),
            'h' | 'H' => self.mode = Mode::Help,
            _ => {}
        }
        Step::Continue
    }

    fn on_key(&mut self, symbol: KeySymbol) -> Step {
        let half = (self.cols / 2).max(1);
        match symbol {
            KeySymbol::Escape => return Step::Exit(0),
            KeySymbol::Enter | KeySymbol::Down => self.scroll(1),
            KeySymbol::Up => self.scroll(-1),
            KeySymbol::PageDown => self.scroll(self.page()),
            KeySymbol::PageUp => self.scroll(-self.page()),
            KeySymbol::Home => self.top = 0,
            KeySymbol::End => self.top = self.last_top(),
            KeySymbol::Right => self.left += half,
            KeySymbol::Left => self.left = self.left.saturating_sub(half),
            // A printable key delivered without text (GUI key-only delivery).
            KeySymbol::Character(c) if !c.is_control() => return self.on_char(c),
            _ => {}
        }
        Step::Continue
    }
}

fn pressed(key: &Key) -> bool {
    matches!(key.state, KeyState::Press | KeyState::Repeat)
}

/// Display cells of a printable scalar (Ratatui's width, as `edit` uses).
fn cell_width(c: char) -> usize {
    let mut utf8 = [0u8; 4];
    vitui::ratatui::core::text::Span::raw(&*c.encode_utf8(&mut utf8)).width()
}

/// One drawn cell group: what is shown and how many columns it takes.
fn display_cells(line: &str) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut col = 0;
    for c in line.chars() {
        let (shown, width) = match c {
            '\t' => {
                let next = (col / TAB_STOP + 1) * TAB_STOP;
                (" ".repeat(next - col), next - col)
            }
            '\0'..='\u{1f}' | '\u{7f}' => (format!("^{}", char::from((c as u8) ^ 0x40)), 2),
            '\u{80}'..='\u{9f}' => (format!("<{:02X}>", c as u32), 4),
            _ => (String::from(c), cell_width(c)),
        };
        match out.last_mut() {
            Some(last) if width == 0 => last.0.push_str(&shown),
            _ => out.push((shown, width)),
        }
        col += width;
    }
    out
}

/// Draw the visible lines and the status line; records the screen size in `pager`.
pub fn draw(pager: &mut Pager, theme: &Theme, area: Rect, out: &mut Buffer) {
    out.set_style(area, theme.base());
    let width = usize::from(area.width);
    let rows = usize::from(area.height.saturating_sub(1)).max(1);
    pager.rows = rows;
    pager.cols = width.max(1);
    pager.top = pager.top.min(pager.last_top());
    if pager.mode == Mode::Help {
        for (row, text) in HELP.iter().enumerate().take(rows) {
            out.set_stringn(area.x, area.y + row as u16, text, width, theme.base());
        }
    } else {
        for row in 0..rows {
            let index = pager.top + row;
            if index >= pager.line_count() {
                break;
            }
            let text = String::from_utf8_lossy(pager.line(index));
            let y = area.y + row as u16;
            let mut col = 0;
            for (shown, cell) in display_cells(&text) {
                let start = col;
                col += cell;
                if col <= pager.left || start >= pager.left + width {
                    continue;
                }
                let x = area.x + start.saturating_sub(pager.left) as u16;
                if start < pager.left || col > pager.left + width {
                    // A wide cell cut by an edge shows as blanks, never half a glyph.
                    let visible = col.min(pager.left + width) - start.max(pager.left);
                    out.set_stringn(x, y, " ".repeat(visible), visible, theme.base());
                } else {
                    out.set_stringn(x, y, &shown, cell, theme.base());
                }
            }
        }
    }
    let status = match &pager.mode {
        Mode::Search(input) => format!("/{input}"),
        _ => match &pager.message {
            Some(message) => format!(" {message} "),
            None => {
                let total = pager.line_count();
                let last = (pager.top + rows).min(total);
                let place = if total == 0 {
                    String::from("(empty)")
                } else if last >= total {
                    format!("lines {}-{last}/{total} (END)", pager.top + 1)
                } else {
                    format!(
                        "lines {}-{last}/{total} {}%",
                        pager.top + 1,
                        last * 100 / total
                    )
                };
                format!(" {}  {place}  q quit, h help ", pager.name)
            }
        },
    };
    let y = area.y + rows as u16;
    if area.height >= 2 {
        out.set_style(
            Rect::new(area.x, y, area.width, 1),
            theme.status_line_style(),
        );
        out.set_stringn(area.x, y, &status, width, theme.status_line_style());
    }
}

mod io {
    use super::*;
    use abi::cell_session::frontend::{FRONTEND_ATTACHED, LOST_FRONTEND};
    use abi::cell_session::Status;
    use terminal_sdk::session::TerminalSession;
    use vitui::ratatui::core::layout::Size;
    use vitui::session::{SessionError, TuiSession};

    use crate::executor::{TerminalKey, TerminalKeys, TuiSink};

    const MAX_VIEW: Size = Size::new(200, 60);
    const LEASE_TRIES: usize = 8;

    /// Show `text` in the pager when the terminal is ours, else copy it through.
    /// Returns the exit status.
    pub fn page_or_print(text: Vec<u8>, name: &str) -> i32 {
        if PASSTHROUGH.load(core::sync::atomic::Ordering::Relaxed)
            || !crate::executor::interactive_terminal()
        {
            crate::shell_state::write_out_bytes(&text);
            return 0;
        }
        let mut pager = Pager::new(text, name);
        crate::executor::flush_repl_capture();
        match crate::executor::with_tui(|session, sink| interact(session, sink, &mut pager)) {
            Ok(Ok(status)) => status,
            Ok(Err(message)) => {
                crate::executor::shell_stderrln(&format!("{name}: {message}"));
                1
            }
            Err(status) => {
                crate::executor::shell_stderrln(&format!(
                    "{name}: terminal unavailable: {status:?}"
                ));
                1
            }
        }
    }

    fn interact(
        session: &mut TerminalSession,
        sink: TuiSink<'_>,
        pager: &mut Pager,
    ) -> Result<i32, String> {
        let theme = match session.capabilities() {
            Ok(capabilities) => Theme::new(crate::top::tui::color_mode(capabilities.frontend)),
            Err(status) => return Err(format!("terminal unavailable: {status:?}")),
        };
        let mut keys = TerminalKeys::new();
        let mut tries = 0;
        let mut tui = loop {
            // Type-ahead before the screen exists is discarded; q / Ctrl-C still count.
            loop {
                match keys.read_from(session, 0) {
                    Ok(None) => break,
                    Ok(Some(TerminalKey::Eof | TerminalKey::Char('q'))) => return Ok(0),
                    Ok(Some(TerminalKey::Interrupt)) => return Ok(INTERRUPTED),
                    Ok(Some(_)) => {}
                    Err(status) => return Err(format!("terminal input failed: {status:?}")),
                }
            }
            match TuiSession::enter_bounded(&mut *session, sink, MAX_VIEW) {
                Ok(tui) => break tui,
                Err(SessionError::Session(Status::WouldBlock)) if tries + 1 < LEASE_TRIES => {
                    tries += 1
                }
                Err(error) => return Err(format!("{error}")),
            }
        };
        let result = run_loop(&mut tui, pager, &theme);
        match tui.exit() {
            Err(error) if result.is_ok() => Err(format!("terminal restore failed: {error}")),
            _ => result,
        }
    }

    fn redraw<W: vitui::backend::ByteSink>(
        tui: &mut TuiSession<'_, W>,
        pager: &mut Pager,
        theme: &Theme,
    ) -> Result<(), String> {
        tui.terminal()
            .draw(|frame| {
                let area = frame.area();
                draw(pager, theme, area, frame.buffer_mut());
            })
            .map(drop)
            .map_err(|_| String::from("terminal output failed"))
    }

    fn run_loop<W: vitui::backend::ByteSink>(
        tui: &mut TuiSession<'_, W>,
        pager: &mut Pager,
        theme: &Theme,
    ) -> Result<i32, String> {
        redraw(tui, pager, theme)?;
        loop {
            // Background jobs keep running under the pager: their output is held.
            crate::bgjobs::relay_while_screen();
            match tui.next_event(crate::bgjobs::screen_deadline(u64::MAX)) {
                Ok(mut event) => {
                    let step = match &event {
                        Event::Resize { .. } => Step::Continue,
                        Event::Lost(reason) if *reason == LOST_FRONTEND => Step::Exit(SESSION_LOST),
                        Event::Lost(reason) if *reason == FRONTEND_ATTACHED => Step::Continue,
                        Event::Lost(_) => Step::Continue,
                        _ => pager.on_event(&event),
                    };
                    event.scrub();
                    if let Step::Exit(status) = step {
                        return Ok(status);
                    }
                    redraw(tui, pager, theme)?;
                }
                Err(SessionError::Session(Status::TimedOut | Status::WouldBlock)) => {}
                Err(SessionError::Output(_)) => return Err(String::from("terminal output failed")),
                Err(SessionError::Session(_)) => return Ok(SESSION_LOST),
            }
        }
    }

    /// `less [FILE...]` and `more [FILE...]`.
    pub fn cmd_less(args: &[String]) -> i32 {
        if args.iter().any(|a| a == "-h" || a == "--help") {
            crate::executor::shell_println("usage: less [FILE...]   (more is the same pager)");
            return 0;
        }
        let files: Vec<&String> = args
            .iter()
            .filter(|a| !a.starts_with('-') || *a == "-")
            .collect();
        if let Some(bad) = args
            .iter()
            .find(|a| a.starts_with('-') && a.as_str() != "-")
        {
            crate::executor::shell_stderrln(&format!("less: unknown option: {bad}"));
            return 2;
        }
        let (text, name) = match files.as_slice() {
            [] => {
                let text = crate::executor::shell_stdin();
                if text.is_empty()
                    && !PASSTHROUGH.load(core::sync::atomic::Ordering::Relaxed)
                    && crate::executor::interactive_terminal()
                {
                    crate::executor::shell_stderrln(
                        "less: missing file name (usage: less [FILE...])",
                    );
                    return 2;
                }
                (text, String::from("(stdin)"))
            }
            [one] => match read_one(one) {
                Ok(text) => (text, String::from(one.as_str())),
                Err(why) => {
                    crate::executor::shell_stderrln(&why);
                    return 1;
                }
            },
            many => {
                let mut all = Vec::new();
                let mut status_failed = false;
                for file in many {
                    match read_one(file) {
                        Ok(text) => {
                            all.extend_from_slice(
                                format!("::::::::::::::\n{file}\n::::::::::::::\n").as_bytes(),
                            );
                            all.extend(text);
                        }
                        Err(why) => {
                            crate::executor::shell_stderrln(&why);
                            status_failed = true;
                        }
                    }
                    if all.len() > MAX_BYTES {
                        break;
                    }
                }
                if all.is_empty() && status_failed {
                    return 1;
                }
                (all, format!("{} files", many.len()))
            }
        };
        page_or_print(text, &name)
    }

    fn read_one(file: &str) -> Result<Vec<u8>, String> {
        if file == "-" {
            return Ok(crate::executor::shell_stdin());
        }
        let resolved = crate::cmd_fs::resolve_shell_path(file);
        crate::cmd_fs::read_path_bytes_exact(&resolved)
            .map_err(|why| format!("less: {file}: {why}"))
    }
}

pub use io::{cmd_less, page_or_print};

#[cfg(test)]
mod tests;
