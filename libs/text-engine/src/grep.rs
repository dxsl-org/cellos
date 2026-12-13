//! Pure grep core: option parsing, pattern compilation, and record selection.
//!
//! Nothing here touches stdin, the VFS, or the terminal — the caller loads the
//! text (see [`LoadedInput`]) and prints [`Outcome::output`].  Pattern files
//! (`-f`) are read through a caller-supplied reader so the parser stays pure.

pub mod parse;

#[cfg(test)]
mod tests;

pub use parse::{parse, Config, ParseError, PatternFileReader};

use crate::args::UtilityStatus;
use crate::matcher::{CompiledPattern, PatternKind};
use crate::records::{RecordError, RecordReader, MAX_INPUT_BYTES};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One text operand: `label` is its name (`None` for stdin). Names are printed as a
/// prefix when there are several inputs or a recursive walk (`-H`/`-h` override), and
/// by `-l`/`-L`.
pub struct LoadedInput {
    pub label: Option<String>,
    pub text: String,
}

#[derive(Debug)]
pub struct Outcome {
    pub output: String,
    pub status: UtilityStatus,
}

struct MatcherSpec {
    compiled: CompiledPattern,
    case_insensitive: bool,
    exact_line: bool,
}

/// Append `text` to `inputs` while enforcing the aggregate input budget.
///
/// # Errors
/// Returns a diagnostic once the running total would exceed
/// [`MAX_INPUT_BYTES`]; `inputs` is left untouched in that case.
pub fn push_input(
    inputs: &mut Vec<LoadedInput>,
    total_bytes: &mut usize,
    label: Option<String>,
    text: String,
) -> Result<(), String> {
    *total_bytes = total_bytes
        .checked_add(text.len())
        .filter(|total| *total <= MAX_INPUT_BYTES)
        .ok_or_else(|| String::from("aggregate input exceeds 65536-byte limit"))?;
    inputs.push(LoadedInput { label, text });
    Ok(())
}

/// Output state shared across inputs: `--` goes between context groups.
struct Printer<'a> {
    cfg: &'a Config,
    output: String,
    show_name: bool,
    printed_group: bool,
}

impl Printer<'_> {
    fn prefix(&mut self, name: &str, line_no: usize, sep: char) {
        if self.show_name {
            self.output.push_str(name);
            self.output.push(sep);
        }
        if self.cfg.line_numbers {
            self.output.push_str(&format!("{line_no}{sep}"));
        }
    }

    fn line(&mut self, name: &str, index: usize, text: &str, sep: char) {
        self.prefix(name, index + 1, sep);
        self.output.push_str(text);
        self.output.push('\n');
    }
}

/// Select records from `inputs` according to `cfg`.
///
/// # Errors
/// Returns a diagnostic when a pattern fails to compile within the matcher
/// limits or an input violates a record limit.
pub fn execute(cfg: &Config, inputs: &[LoadedInput]) -> Result<Outcome, String> {
    let matchers = compile_matchers(cfg)?;
    let mut printer = Printer {
        cfg,
        output: String::new(),
        show_name: cfg
            .with_filename
            .unwrap_or(inputs.len() > 1 || cfg.recursive),
        printed_group: false,
    };
    let context = cfg.before > 0 || cfg.after > 0;
    let lists = cfg.files_with_matches || cfg.files_without_match;
    let mut selected_any = false;
    for input in inputs {
        let name = input.label.as_deref().unwrap_or("(standard input)");
        let lines = RecordReader::new(&input.text)
            .map_err(record_error)?
            .collect()
            .map_err(record_error)?;
        let mut selected = 0usize;
        // Index of the last line printed from this input, and trailing context left.
        let mut last_printed: Option<usize> = None;
        let mut after_left = 0usize;
        for (i, line) in lines.iter().enumerate() {
            let limit_reached = cfg.max_count.is_some_and(|max| selected >= max);
            if limit_reached && after_left == 0 {
                break;
            }
            let is_selected = !limit_reached && (line_matches(cfg, &matchers, line) ^ cfg.invert);
            if !is_selected {
                if after_left > 0 && !cfg.count_only && !lists {
                    printer.line(name, i, line, '-');
                    last_printed = Some(i);
                    after_left -= 1;
                }
                continue;
            }
            selected += 1;
            if cfg.quiet {
                return Ok(Outcome {
                    output: printer.output,
                    status: UtilityStatus::Selected,
                });
            }
            if lists {
                break;
            }
            if cfg.count_only {
                continue;
            }
            let first = last_printed
                .map_or(0, |last| last + 1)
                .max(i.saturating_sub(cfg.before));
            if context && printer.printed_group && last_printed.is_none_or(|last| first > last + 1)
            {
                printer.output.push_str("--\n");
            }
            for (j, before) in lines.iter().enumerate().take(i).skip(first) {
                printer.line(name, j, before, '-');
            }
            if cfg.only_matching {
                if !cfg.invert {
                    let mut pos = 0;
                    while let Some((start, end)) = next_match(cfg, &matchers, line, pos) {
                        printer.line(name, i, &line[start..end], ':');
                        pos = end;
                    }
                }
            } else {
                printer.line(name, i, line, ':');
            }
            printer.printed_group = true;
            last_printed = Some(i);
            after_left = cfg.after;
        }
        if cfg.files_with_matches && selected > 0 || cfg.files_without_match && selected == 0 {
            printer.output.push_str(name);
            printer.output.push('\n');
        }
        if cfg.count_only && !lists {
            if printer.show_name {
                printer.output.push_str(name);
                printer.output.push(':');
            }
            printer.output.push_str(&format!("{selected}\n"));
        }
        selected_any |= if cfg.files_without_match {
            selected == 0
        } else {
            selected > 0
        };
    }
    Ok(Outcome {
        output: printer.output,
        status: if selected_any {
            UtilityStatus::Selected
        } else {
            UtilityStatus::NotSelected
        },
    })
}

fn compile_matchers(cfg: &Config) -> Result<Vec<MatcherSpec>, String> {
    cfg.patterns
        .iter()
        .map(|pattern| {
            let raw = if cfg.exact_line && cfg.kind == PatternKind::ERELite {
                format!("^(?:{pattern})$")
            } else {
                pattern.clone()
            };
            CompiledPattern::compile(cfg.kind, &raw, cfg.case_insensitive)
                .map(|compiled| MatcherSpec {
                    compiled,
                    case_insensitive: cfg.case_insensitive,
                    exact_line: cfg.exact_line,
                })
                .map_err(|err| String::from(err.message()))
        })
        .collect()
}

fn line_matches(cfg: &Config, matchers: &[MatcherSpec], line: &str) -> bool {
    if cfg.word {
        return next_match(cfg, matchers, line, 0).is_some();
    }
    matchers.iter().any(|matcher| {
        if matcher.exact_line {
            if let Some(literal) = matcher.compiled.literal() {
                return exact_equals(line, literal, matcher.case_insensitive);
            }
        }
        matcher.compiled.is_match(line)
    })
}

/// The leftmost (then longest) non-empty match at or after `pos` over all patterns;
/// with `-w` only a match no word character touches.
fn next_match(
    cfg: &Config,
    matchers: &[MatcherSpec],
    line: &str,
    pos: usize,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for matcher in matchers {
        let found = if matcher.exact_line && matcher.compiled.literal().is_some() {
            let literal = matcher.compiled.literal().unwrap_or("");
            (pos == 0 && !line.is_empty() && exact_equals(line, literal, matcher.case_insensitive))
                .then_some((0, line.len()))
        } else {
            first_match(&matcher.compiled, line, pos, cfg.word)
        };
        if let Some((start, end)) = found {
            if best.is_none_or(|(s, e)| start < s || start == s && end > e) {
                best = Some((start, end));
            }
        }
    }
    best
}

fn first_match(
    pattern: &CompiledPattern,
    line: &str,
    mut pos: usize,
    word: bool,
) -> Option<(usize, usize)> {
    while let Some((start, end)) = pattern.find_at(line, pos) {
        if end > start && (!word || word_bounded(line, start, end)) {
            return Some((start, end));
        }
        // Retry one character later.
        pos = start + line[start..].chars().next()?.len_utf8();
    }
    None
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `line[start..end]` has no word character right before or after it.
fn word_bounded(line: &str, start: usize, end: usize) -> bool {
    let bytes = line.as_bytes();
    let before = start.checked_sub(1).map(|i| bytes[i]);
    let after = bytes.get(end).copied();
    !before.is_some_and(is_word_byte) && !after.is_some_and(is_word_byte)
}

fn exact_equals(line: &str, literal: &str, case_insensitive: bool) -> bool {
    if !case_insensitive {
        return line == literal;
    }
    line.len() == literal.len()
        && line
            .as_bytes()
            .iter()
            .zip(literal.as_bytes())
            .all(|(lhs, rhs)| lhs.eq_ignore_ascii_case(rhs))
}

pub fn record_error(err: RecordError) -> String {
    String::from(match err {
        RecordError::InputTooLarge => "input exceeds configured limit",
        RecordError::RecordTooLong => "record exceeds configured limit",
        RecordError::TooManyRecords => "record count exceeds configured limit",
    })
}
