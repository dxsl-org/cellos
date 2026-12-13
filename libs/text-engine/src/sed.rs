mod parser;
mod pattern;
mod replacement;

use alloc::string::String;
use alloc::vec::Vec;
pub use parser::SedScript;
use parser::{Address, Cmd, Kind};

use crate::records::{RecordError, RecordReader, MAX_RECORD_BYTES};

#[derive(Debug)]
pub enum SedError {
    Parse(&'static str),
    Record(RecordError),
    OutputTooLong,
}

impl SedError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Parse(message) => message,
            Self::Record(RecordError::InputTooLarge) => "input exceeds configured limit",
            Self::Record(RecordError::RecordTooLong) => "record exceeds configured limit",
            Self::Record(RecordError::TooManyRecords) => "record count exceeds configured limit",
            Self::OutputTooLong => "output record exceeds configured limit",
        }
    }
}

/// What a script run produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SedOutput {
    /// Output lines, without their newlines.
    pub lines: Vec<String>,
    /// `q N`/`Q N` exit status (0 otherwise).
    pub exit_code: i32,
    /// A `q`/`Q` ended the run: later inputs are not read.
    pub quit: bool,
}

/// Run state that outlives one input when several files form one stream.
#[derive(Default)]
pub struct SedState {
    hold: String,
    /// Per command: the range it is inside of, and the end line of a `+N` range.
    active: Vec<Option<usize>>,
    line_number: usize,
}

/// Run `script` over `input` (one stream). `suppress_default` is `-n`.
pub fn execute(script: &str, suppress_default: bool, input: &str) -> Result<Vec<String>, SedError> {
    let script = parser::parse(script)?;
    run(
        &script,
        suppress_default,
        &[input],
        &mut SedState::default(),
    )
    .map(|out| out.lines)
}

/// Compile `script` once for [`run`].
pub fn compile(script: &str) -> Result<SedScript, SedError> {
    parser::parse(script)
}

/// Run a compiled script over `inputs` as one stream (line numbers continue, `$` is
/// the last line of the last input). `-i`/`-s` callers pass one input per call with
/// a fresh `state`.
pub fn run(
    script: &SedScript,
    suppress_default: bool,
    inputs: &[&str],
    state: &mut SedState,
) -> Result<SedOutput, SedError> {
    let mut records = Vec::new();
    for input in inputs {
        records.extend(
            RecordReader::new(input)
                .map_err(SedError::Record)?
                .collect()
                .map_err(SedError::Record)?,
        );
    }
    if records.len() > crate::records::MAX_RECORDS {
        return Err(SedError::Record(RecordError::TooManyRecords));
    }
    state.active.resize(script.commands.len(), None);
    let mut out = SedOutput::default();
    let mut next = 0usize;
    while next < records.len() {
        let mut space = String::from(records[next]);
        next += 1;
        state.line_number += 1;
        let mut appended: Vec<String> = Vec::new();
        let mut print_space = !suppress_default;
        let mut pc = 0usize;
        while pc < script.commands.len() {
            let cmd = &script.commands[pc];
            let is_last = next == records.len();
            if !selected(cmd, pc, &space, state, is_last) {
                pc = match cmd.kind {
                    Kind::Block(end) => end + 1,
                    _ => pc + 1,
                };
                continue;
            }
            pc += 1;
            match &cmd.kind {
                Kind::Block(_) | Kind::BlockEnd => {}
                Kind::Substitute {
                    pattern,
                    replacement,
                    global,
                    print,
                    occurrence,
                } => {
                    let (line, changed) =
                        pattern.replace(&space, replacement, *global, *occurrence)?;
                    space = line;
                    if *print && changed {
                        out.lines.push(space.clone());
                    }
                }
                Kind::Print => out.lines.push(space.clone()),
                Kind::Delete => {
                    print_space = false;
                    break;
                }
                Kind::LineNumber => out.lines.push(alloc::format!("{}", state.line_number)),
                Kind::Append(text) => appended.push(text.clone()),
                Kind::Insert(text) => out.lines.push(text.clone()),
                Kind::Change(text) => {
                    // A range prints the text once, at its end.
                    if cmd.addr2.is_none() || state.active[pc - 1].is_none() {
                        out.lines.push(text.clone());
                    }
                    print_space = false;
                    break;
                }
                Kind::Translate(map) => {
                    space = space
                        .chars()
                        .map(|c| {
                            map.iter()
                                .find(|(from, _)| *from == c)
                                .map_or(c, |(_, to)| *to)
                        })
                        .collect();
                }
                Kind::Quit(code) => {
                    out.exit_code = *code;
                    out.quit = true;
                    break;
                }
                Kind::QuitSilent(code) => {
                    out.exit_code = *code;
                    out.quit = true;
                    print_space = false;
                    break;
                }
                Kind::Hold => state.hold.clone_from(&space),
                Kind::HoldAppend => {
                    state.hold.push('\n');
                    state.hold.push_str(&space);
                }
                Kind::Get => space.clone_from(&state.hold),
                Kind::GetAppend => {
                    space.push('\n');
                    space.push_str(&state.hold);
                }
                Kind::Exchange => core::mem::swap(&mut space, &mut state.hold),
                Kind::Next => {
                    if !suppress_default {
                        out.lines.push(core::mem::take(&mut space));
                    }
                    out.lines.append(&mut appended);
                    if next >= records.len() {
                        // GNU: `n` with no next line ends without printing again.
                        print_space = false;
                        break;
                    }
                    space = String::from(records[next]);
                    next += 1;
                    state.line_number += 1;
                }
            }
            validate_output_len(&space)?;
        }
        if print_space {
            out.lines.push(space);
        }
        out.lines.append(&mut appended);
        if out.quit {
            break;
        }
    }
    Ok(out)
}

/// Whether `cmd` (index `pc`) applies to the current line, tracking its range.
fn selected(cmd: &Cmd, pc: usize, space: &str, state: &mut SedState, is_last: bool) -> bool {
    let line = state.line_number;
    let hit = match (&cmd.addr1, &cmd.addr2) {
        (None, _) => true,
        (Some(a1), None) => a1.matches(space, line, is_last),
        (Some(a1), Some(a2)) => match state.active[pc] {
            Some(end) => {
                let finished = match a2 {
                    Address::Following(_) => line >= end,
                    Address::Line(n) => line >= *n,
                    other => other.matches(space, line, is_last),
                };
                if finished {
                    state.active[pc] = None;
                }
                true
            }
            None if a1.matches(space, line, is_last) => {
                // A range whose end is already behind is one line long.
                let open = match a2 {
                    Address::Following(n) => (*n > 0).then_some(line + n),
                    Address::Line(n) => (*n > line).then_some(*n),
                    Address::Last => (!is_last).then_some(usize::MAX),
                    Address::Pattern(_) => Some(usize::MAX),
                };
                state.active[pc] = open;
                true
            }
            None => false,
        },
    };
    hit != cmd.negate
}

pub(super) fn validate_output_len(line: &str) -> Result<(), SedError> {
    if line.len() > MAX_RECORD_BYTES {
        Err(SedError::OutputTooLong)
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[path = "sed/tests.rs"]
mod tests;
