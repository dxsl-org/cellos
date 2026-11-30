use super::*;
use alloc::string::ToString;

fn key(code: u32) -> EventKind {
    EventKind::Key {
        code,
        modifiers: 0,
        pressed: 1,
    }
}

fn text(s: &str) -> EventKind {
    EventKind::Text(s.to_string())
}

fn run(reader: &mut LineReader, events: &[EventKind], echo: &mut Vec<u8>) -> Option<LineEnd> {
    events.iter().find_map(|event| reader.feed(event, echo))
}

#[test]
fn typed_text_is_echoed_edited_and_submitted() {
    let mut reader = LineReader::new(64);
    let mut echo = Vec::new();
    let end = run(
        &mut reader,
        &[
            text("prinx"),
            key(key_code::BACKSPACE),
            text("t(1)"),
            key(key_code::ENTER),
        ],
        &mut echo,
    );
    assert_eq!(end, Some(LineEnd::Line("print(1)".to_string())));
    assert_eq!(echo, b"prinx\x08 \x08t(1)\n");
    // The next line starts empty.
    assert_eq!(
        run(&mut reader, &[key(key_code::ENTER)], &mut echo),
        Some(LineEnd::Line(String::new()))
    );
}

#[test]
fn pasted_newlines_stay_inert_until_a_separate_enter() {
    let mut reader = LineReader::new(64);
    let mut echo = Vec::new();
    let pasted = [
        EventKind::PasteBegin,
        text("a = 1\nb = 2"),
        key(key_code::ENTER),
        EventKind::PasteEnd,
    ];
    assert_eq!(run(&mut reader, &pasted, &mut echo), None);
    let end = run(&mut reader, &[key(key_code::ENTER)], &mut echo);
    assert_eq!(end, Some(LineEnd::Line("a = 1\nb = 2".to_string())));
}

#[test]
fn an_over_long_line_is_refused_whole() {
    let mut reader = LineReader::new(4);
    let mut echo = Vec::new();
    let end = run(
        &mut reader,
        &[text("abc"), text("de"), key(key_code::ENTER)],
        &mut echo,
    );
    assert_eq!(end, Some(LineEnd::Overflow));
    assert_eq!(
        run(&mut reader, &[text("ok"), key(key_code::ENTER)], &mut echo),
        Some(LineEnd::Line("ok".to_string()))
    );
}

#[test]
fn control_events_end_the_line() {
    let mut reader = LineReader::new(8);
    let mut echo = Vec::new();
    assert_eq!(
        run(&mut reader, &[text("x"), EventKind::Interrupt], &mut echo),
        Some(LineEnd::Interrupt)
    );
    assert_eq!(
        run(&mut reader, &[EventKind::Eof], &mut echo),
        Some(LineEnd::Eof)
    );
    assert_eq!(
        run(&mut reader, &[EventKind::Lost(7)], &mut echo),
        Some(LineEnd::Lost(7))
    );
    let ctrl_j = EventKind::Key {
        code: u32::from(b'j'),
        modifiers: modifiers::CONTROL,
        pressed: 1,
    };
    assert_eq!(
        run(&mut reader, &[text("y"), ctrl_j], &mut echo),
        Some(LineEnd::Line("y".to_string()))
    );
}

#[test]
fn ctrl_d_ends_input_only_on_an_empty_line() {
    let mut reader = LineReader::new(8);
    let mut echo = Vec::new();
    let ctrl_d = EventKind::Key {
        code: u32::from(b'd'),
        modifiers: modifiers::CONTROL,
        pressed: 1,
    };
    assert_eq!(
        run(&mut reader, &[text("x"), ctrl_d.clone()], &mut echo),
        None
    );
    assert_eq!(
        run(&mut reader, &[key(key_code::ENTER)], &mut echo),
        Some(LineEnd::Line("x".to_string()))
    );
    assert_eq!(run(&mut reader, &[ctrl_d], &mut echo), Some(LineEnd::Eof));
}
