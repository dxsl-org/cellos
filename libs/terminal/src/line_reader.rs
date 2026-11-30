// SPDX-License-Identifier: MPL-2.0

//! Canonical line editing for a session's foreground child.
//!
//! The child echoes its own input (as Cellbox does for its prompt): [`LineReader::feed`]
//! appends the bytes to echo to `echo`, which the caller writes to its stdout stream.
//! Typed text, Backspace and Enter (or Ctrl-J) edit one line; pasted text, newlines
//! included, stays inert until a separate Enter. A line longer than the reader's cap
//! is refused whole at Enter, never returned truncated.

extern crate alloc;

use crate::input::EventKind;
use alloc::string::String;
use alloc::vec::Vec;
use wire::session::{key_code, modifiers};

/// How one line ended.
#[derive(Debug, PartialEq, Eq)]
pub enum LineEnd {
    /// Enter: the line, without its terminator.
    Line(String),
    /// Enter after more than the cap was typed or pasted; the text is dropped.
    Overflow,
    /// Ctrl-C.
    Interrupt,
    /// Ctrl-D (end of input).
    Eof,
    /// Input the session lost (reason code): the partial line may be corrupt.
    Lost(u32),
}

/// One line being edited.
pub struct LineReader {
    line: String,
    max: usize,
    paste: bool,
    overflow: bool,
}

impl LineReader {
    /// A reader that refuses lines longer than `max` bytes.
    pub fn new(max: usize) -> Self {
        Self {
            line: String::new(),
            max,
            paste: false,
            overflow: false,
        }
    }

    /// Apply one event. Returns how the line ended, or `None` while it is being
    /// edited; the reader is then empty and ready for the next line.
    pub fn feed(&mut self, event: &EventKind, echo: &mut Vec<u8>) -> Option<LineEnd> {
        match event {
            EventKind::Text(text) => {
                if self.overflow || self.line.len() + text.len() > self.max {
                    self.overflow = true;
                } else {
                    self.line.push_str(text);
                    echo.extend_from_slice(text.as_bytes());
                }
                None
            }
            EventKind::PasteBegin => {
                self.paste = true;
                None
            }
            EventKind::PasteEnd => {
                self.paste = false;
                None
            }
            EventKind::Key {
                code,
                modifiers: mods,
                pressed: 1 | 2,
            } if !self.paste => self.key(*code, *mods, echo),
            EventKind::Interrupt => Some(self.end(LineEnd::Interrupt)),
            EventKind::Eof => Some(self.end(LineEnd::Eof)),
            EventKind::Lost(reason) => Some(self.end(LineEnd::Lost(*reason))),
            _ => None,
        }
    }

    fn key(&mut self, code: u32, mods: u32, echo: &mut Vec<u8>) -> Option<LineEnd> {
        let enter = (code == key_code::ENTER && mods == 0)
            || (code == u32::from(b'j') && mods == modifiers::CONTROL);
        if enter {
            echo.push(b'\n');
            let end = if self.overflow {
                LineEnd::Overflow
            } else {
                LineEnd::Line(core::mem::take(&mut self.line))
            };
            return Some(self.end(end));
        }
        // A canonical serial session delivers byte 0x04 as Ctrl-D, not as `Eof`:
        // on an empty line it ends input, as in readline; otherwise nothing.
        if code == u32::from(b'd') && mods == modifiers::CONTROL {
            return (self.line.is_empty() && !self.overflow).then(|| self.end(LineEnd::Eof));
        }
        if code == key_code::BACKSPACE && mods == 0 && !self.overflow && self.line.pop().is_some() {
            echo.extend_from_slice(b"\x08 \x08");
        }
        None
    }

    fn end(&mut self, end: LineEnd) -> LineEnd {
        self.line.clear();
        self.paste = false;
        self.overflow = false;
        end
    }
}

#[cfg(test)]
mod tests;
