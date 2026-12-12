//! Pager view state, keys and drawing.

use alloc::string::String;
use alloc::vec::Vec;

use terminal_sdk::codec::{KeyState, KeySymbol, Modifiers};
use vitui::event::{Event, Key};
use vitui::ratatui::core::buffer::Buffer;
use vitui::ratatui::core::layout::Rect;
use vitui::theme::{ColorMode, Theme};

use super::*;

fn numbered(lines: usize) -> Vec<u8> {
    let mut text = String::new();
    for i in 1..=lines {
        text.push_str(&alloc::format!("line {i}\n"));
    }
    text.into_bytes()
}

fn key(symbol: KeySymbol) -> Event {
    Event::Key(Key {
        symbol,
        modifiers: Modifiers::NONE,
        state: KeyState::Press,
    })
}

fn text(s: &str) -> Event {
    Event::Text(String::from(s))
}

/// Draw on a `cols`×`rows` screen and return its rows as text.
fn screen(pager: &mut Pager, cols: u16, rows: u16) -> Vec<String> {
    let area = Rect::new(0, 0, cols, rows);
    let mut buffer = Buffer::empty(area);
    draw(pager, &Theme::new(ColorMode::Ansi16), area, &mut buffer);
    (0..rows)
        .map(|y| {
            (0..cols)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .into()
        })
        .collect()
}

#[test]
fn lines_split_on_lf_and_drop_cr() {
    let pager = Pager::new(b"a\r\nb\n\nlast".to_vec(), "t");
    assert_eq!(pager.line_count(), 4);
    assert_eq!(pager.line(0), b"a");
    assert_eq!(pager.line(2), b"");
    assert_eq!(pager.line(3), b"last");
    assert_eq!(Pager::new(Vec::new(), "t").line_count(), 0);
}

#[test]
fn paging_keys_stay_in_bounds() {
    let mut pager = Pager::new(numbered(100), "t");
    screen(&mut pager, 40, 11); // 10 text rows
    assert_eq!(pager.on_event(&text(" ")), Step::Continue);
    assert_eq!(pager.top, 10);
    pager.on_event(&key(KeySymbol::PageDown));
    assert_eq!(pager.top, 20);
    pager.on_event(&text("b"));
    assert_eq!(pager.top, 10);
    pager.on_event(&key(KeySymbol::Down));
    pager.on_event(&text("j"));
    assert_eq!(pager.top, 12);
    pager.on_event(&text("k"));
    assert_eq!(pager.top, 11);
    pager.on_event(&text("G"));
    assert_eq!(pager.top, 90);
    pager.on_event(&text(" "));
    assert_eq!(pager.top, 90, "never past the last page");
    pager.on_event(&key(KeySymbol::Home));
    assert_eq!(pager.top, 0);
    pager.on_event(&key(KeySymbol::Up));
    assert_eq!(pager.top, 0);
    pager.on_event(&text("d"));
    assert_eq!(pager.top, 5);
    // A release is not a press.
    pager.on_event(&Event::Key(Key {
        symbol: KeySymbol::PageDown,
        modifiers: Modifiers::NONE,
        state: KeyState::Release,
    }));
    assert_eq!(pager.top, 5);
}

#[test]
fn quit_interrupt_and_eof() {
    let mut pager = Pager::new(numbered(3), "t");
    assert_eq!(pager.on_event(&text("q")), Step::Exit(0));
    assert_eq!(pager.on_event(&key(KeySymbol::Escape)), Step::Exit(0));
    assert_eq!(pager.on_event(&Event::Interrupt), Step::Exit(INTERRUPTED));
    assert_eq!(pager.on_event(&Event::Eof), Step::Exit(0));
}

#[test]
fn search_forward_backward_and_miss() {
    let mut pager = Pager::new(numbered(100), "t");
    screen(&mut pager, 40, 11);
    pager.on_event(&text("/"));
    pager.on_event(&text("line 4"));
    pager.on_event(&key(KeySymbol::Enter));
    assert_eq!(pager.top, 3, "line 4 is index 3");
    pager.on_event(&text("n"));
    assert_eq!(pager.top, 39, "next hit: line 40");
    pager.on_event(&text("N"));
    assert_eq!(pager.top, 3);
    pager.on_event(&text("/zzz"));
    pager.on_event(&key(KeySymbol::Enter));
    assert_eq!(pager.top, 3);
    assert_eq!(pager.message.as_deref(), Some("Pattern not found: zzz"));
    // Escape leaves the prompt without searching; Backspace on empty does too.
    pager.on_event(&text("/x"));
    pager.on_event(&key(KeySymbol::Escape));
    assert_eq!(pager.on_event(&text("q")), Step::Exit(0));
}

#[test]
fn draw_shows_lines_status_and_escapes_controls() {
    let mut pager = Pager::new(b"a\tb\x1bc\nwide\xe4\xb8\x80x\n".to_vec(), "f.txt");
    let rows = screen(&mut pager, 30, 4);
    assert_eq!(rows[0], "a       b^[c");
    // The cell after a wide glyph holds a blank symbol in the buffer.
    assert_eq!(rows[1], "wide\u{4e00} x");
    assert!(
        rows[3].contains("f.txt") && rows[3].contains("lines 1-2/2 (END)"),
        "{rows:?}"
    );
    pager.on_event(&text("h"));
    let rows = screen(&mut pager, 30, 4);
    assert!(rows[0].starts_with("q, Escape"));
    pager.on_event(&text("x"));
    assert!(screen(&mut pager, 30, 4)[0].starts_with('a'));
}

#[test]
fn sideways_scroll_blanks_a_cut_wide_cell() {
    let mut pager = Pager::new("ab\u{4e00}cd\n".as_bytes().to_vec(), "t");
    screen(&mut pager, 6, 3);
    pager.left = 3; // inside the wide cell (columns 2-3)
    let rows = screen(&mut pager, 6, 3);
    assert_eq!(rows[0], " cd");
}

#[test]
fn input_is_bounded() {
    let pager = Pager::new(alloc::vec![b'\n'; MAX_LINES + 5], "t");
    assert_eq!(pager.line_count(), MAX_LINES);
    assert!(pager.message.as_deref().unwrap().contains("lines"));
}
