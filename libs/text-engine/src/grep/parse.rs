use crate::matcher::{PatternKind, MAX_PATTERN_BYTES};
use crate::records::{RecordReader, MAX_FILE_OPERANDS};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_PATTERNS: usize = 32;
const MAX_PATTERN_FILES: usize = 8;

/// Reads a `-f PATTERNFILE` operand into memory.
///
/// Injected by the caller so option parsing stays free of VFS/syscall access:
/// the shell passes its VFS reader, host tests pass an in-memory table. The
/// `Err(String)` payload is a human-readable reason (e.g. "cannot read").
pub type PatternFileReader<'a> = &'a mut dyn FnMut(&str) -> Result<String, String>;

#[derive(Debug)]
pub struct Config {
    pub kind: PatternKind,
    pub patterns: Vec<String>,
    pub files: Vec<String>,
    pub case_insensitive: bool,
    pub invert: bool,
    pub line_numbers: bool,
    pub count_only: bool,
    pub quiet: bool,
    pub exact_line: bool,
    pub recursive: bool,
    /// `-w`: a match must not touch a word character (`[A-Za-z0-9_]`) on either side.
    pub word: bool,
    /// `-o`: print each matched part on its own line instead of the line.
    pub only_matching: bool,
    /// `-l`: print the name of each input with a selected line, once.
    pub files_with_matches: bool,
    /// `-L`: print the name of each input without one.
    pub files_without_match: bool,
    /// `-B N`/`-A N` (`-C N` sets both): context lines around selected lines.
    pub before: usize,
    pub after: usize,
    /// `-m N`: stop reading an input after N selected lines.
    pub max_count: Option<usize>,
    /// `-H` (`Some(true)`) / `-h` (`Some(false)`): force or drop the name prefix.
    pub with_filename: Option<bool>,
    /// `--include=GLOB` / `--exclude=GLOB` / `--exclude-dir=GLOB` for `-r` walks (the
    /// caller matches them against base names).
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub exclude_dirs: Vec<String>,
}

/// Most context lines `-A`/`-B`/`-C` take.
pub const MAX_CONTEXT: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    Message(&'static str),
    Owned(String),
}

impl ParseError {
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message) => message,
            Self::Owned(message) => message,
        }
    }
}

/// Parse grep operands into a [`Config`].
///
/// # Errors
/// Returns [`ParseError`] on an unknown flag, a missing flag value, a pattern
/// or operand count past its limit, or an unreadable/empty `-f` pattern file.
pub fn parse(
    args: &[String],
    read_pattern_file: PatternFileReader<'_>,
) -> Result<Config, ParseError> {
    let mut cfg = Config {
        kind: PatternKind::Fixed,
        patterns: Vec::new(),
        files: Vec::new(),
        case_insensitive: false,
        invert: false,
        line_numbers: false,
        count_only: false,
        quiet: false,
        exact_line: false,
        recursive: false,
        word: false,
        only_matching: false,
        files_with_matches: false,
        files_without_match: false,
        before: 0,
        after: 0,
        max_count: None,
        with_filename: None,
        includes: Vec::new(),
        excludes: Vec::new(),
        exclude_dirs: Vec::new(),
    };
    let mut index = 0usize;
    let mut pattern_files = 0usize;
    let mut stop_flags = false;
    while let Some(arg) = args.get(index).map(String::as_str) {
        index += 1;
        if !stop_flags && arg == "--" {
            stop_flags = true;
            continue;
        }
        if !stop_flags && arg.starts_with("--") {
            parse_long(&mut cfg, arg)?;
            continue;
        }
        if !stop_flags {
            // `-A N`, `-A2`, `-B`, `-C`, `-m`: a number, joined or as the next word.
            if let Some(flag @ ('A' | 'B' | 'C' | 'm')) =
                arg.strip_prefix('-').and_then(|rest| rest.chars().next())
            {
                let joined = &arg[2..];
                let value = if joined.is_empty() {
                    index += 1;
                    args.get(index - 1)
                        .map(String::as_str)
                        .ok_or(ParseError::Owned(format!("missing value for -{flag}")))?
                } else {
                    joined
                };
                set_number(&mut cfg, flag, value)?;
                continue;
            }
        }
        if !stop_flags && arg.starts_with("-e") && arg.len() > 2 {
            push_pattern(&mut cfg.patterns, &arg[2..])?;
            continue;
        }
        if !stop_flags && arg.starts_with("-f") && arg.len() > 2 {
            pattern_files += 1;
            load_pattern_file(
                &mut cfg.patterns,
                &arg[2..],
                pattern_files,
                read_pattern_file,
            )?;
            continue;
        }
        if !stop_flags && arg.starts_with('-') && arg.len() > 1 {
            match arg {
                "-E" => cfg.kind = PatternKind::ERELite,
                "-F" => cfg.kind = PatternKind::Fixed,
                "-e" => {
                    let value = args
                        .get(index)
                        .ok_or(ParseError::Message("missing value for -e"))?;
                    index += 1;
                    push_pattern(&mut cfg.patterns, value)?;
                }
                "-f" => {
                    let value = args
                        .get(index)
                        .ok_or(ParseError::Message("missing value for -f"))?;
                    index += 1;
                    pattern_files += 1;
                    load_pattern_file(&mut cfg.patterns, value, pattern_files, read_pattern_file)?;
                }
                _ => parse_cluster(&mut cfg, arg)?,
            }
            continue;
        }
        if cfg.patterns.is_empty() {
            push_pattern(&mut cfg.patterns, arg)?;
        } else {
            if cfg.files.len() >= MAX_FILE_OPERANDS {
                return Err(ParseError::Owned(format!(
                    "too many file operands (max {MAX_FILE_OPERANDS})"
                )));
            }
            cfg.files.push(String::from(arg));
        }
    }
    if cfg.patterns.is_empty() {
        return Err(ParseError::Message("missing pattern"));
    }
    Ok(cfg)
}

fn parse_cluster(cfg: &mut Config, arg: &str) -> Result<(), ParseError> {
    for flag in arg[1..].chars() {
        match flag {
            'E' => cfg.kind = PatternKind::ERELite,
            'F' => cfg.kind = PatternKind::Fixed,
            'i' => cfg.case_insensitive = true,
            'v' => cfg.invert = true,
            'n' => cfg.line_numbers = true,
            'c' => cfg.count_only = true,
            'q' => cfg.quiet = true,
            'x' => cfg.exact_line = true,
            'r' | 'R' => cfg.recursive = true,
            'w' => cfg.word = true,
            'o' => cfg.only_matching = true,
            'l' => cfg.files_with_matches = true,
            'L' => cfg.files_without_match = true,
            'h' => cfg.with_filename = Some(false),
            'H' => cfg.with_filename = Some(true),
            // `-s` (no messages about unreadable files) and `-I` (skip binary files):
            // inputs are already text, and a read error stays an error.
            's' | 'I' => {}
            'e' | 'f' => {
                return Err(ParseError::Message(
                    "clustered -e/-f requires a separate value",
                ))
            }
            _ => return Err(ParseError::Owned(format!("unknown flag '-{flag}'"))),
        }
    }
    Ok(())
}

fn set_number(cfg: &mut Config, flag: char, value: &str) -> Result<(), ParseError> {
    let n: usize = value
        .parse()
        .map_err(|_| ParseError::Owned(format!("invalid number for -{flag}: '{value}'")))?;
    let context = n.min(MAX_CONTEXT);
    match flag {
        'A' => cfg.after = context,
        'B' => cfg.before = context,
        'C' => (cfg.before, cfg.after) = (context, context),
        _ => cfg.max_count = Some(n),
    }
    Ok(())
}

fn parse_long(cfg: &mut Config, arg: &str) -> Result<(), ParseError> {
    let (name, value) = match arg.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (arg, None),
    };
    let need = || value.ok_or(ParseError::Owned(format!("{name} needs =VALUE")));
    match name {
        "--include" => cfg.includes.push(String::from(need()?)),
        "--exclude" => cfg.excludes.push(String::from(need()?)),
        "--exclude-dir" => cfg.exclude_dirs.push(String::from(need()?)),
        "--after-context" => set_number(cfg, 'A', need()?)?,
        "--before-context" => set_number(cfg, 'B', need()?)?,
        "--context" => set_number(cfg, 'C', need()?)?,
        "--max-count" => set_number(cfg, 'm', need()?)?,
        // Output is never coloured.
        "--color" | "--colour" => {}
        _ => {
            let short = match name {
                "--ignore-case" => "-i",
                "--invert-match" => "-v",
                "--line-number" => "-n",
                "--count" => "-c",
                "--quiet" | "--silent" => "-q",
                "--line-regexp" => "-x",
                "--recursive" | "--dereference-recursive" => "-r",
                "--word-regexp" => "-w",
                "--only-matching" => "-o",
                "--files-with-matches" => "-l",
                "--files-without-match" => "-L",
                "--no-filename" => "-h",
                "--with-filename" => "-H",
                "--extended-regexp" => "-E",
                "--fixed-strings" => "-F",
                "--no-messages" => "-s",
                _ => return Err(ParseError::Owned(format!("unknown option '{name}'"))),
            };
            if value.is_some() {
                return Err(ParseError::Owned(format!("{name} takes no value")));
            }
            parse_cluster(cfg, short)?;
        }
    }
    Ok(())
}

fn push_pattern(patterns: &mut Vec<String>, value: &str) -> Result<(), ParseError> {
    if patterns.len() >= MAX_PATTERNS {
        return Err(ParseError::Owned(format!(
            "too many patterns (max {MAX_PATTERNS})"
        )));
    }
    if value.len() > MAX_PATTERN_BYTES {
        return Err(ParseError::Owned(format!(
            "pattern exceeds {MAX_PATTERN_BYTES}-byte limit"
        )));
    }
    patterns.push(String::from(value));
    Ok(())
}

fn load_pattern_file(
    patterns: &mut Vec<String>,
    path: &str,
    pattern_files: usize,
    read_pattern_file: PatternFileReader<'_>,
) -> Result<(), ParseError> {
    if pattern_files > MAX_PATTERN_FILES {
        return Err(ParseError::Owned(format!(
            "too many pattern files (max {MAX_PATTERN_FILES})"
        )));
    }
    let text = read_pattern_file(path)
        .map_err(|err| ParseError::Owned(format!("pattern file '{path}': {err}")))?;
    let mut records = RecordReader::new(&text).map_err(|_| {
        ParseError::Owned(format!("pattern file '{path}' exceeds configured limits"))
    })?;
    let mut added = 0usize;
    while let Some(pattern) = records.next_record().map_err(|_| {
        ParseError::Owned(format!("pattern file '{path}' exceeds configured limits"))
    })? {
        push_pattern(patterns, pattern)?;
        added += 1;
    }
    if added == 0 {
        return Err(ParseError::Owned(format!("pattern file '{path}' is empty")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse, push_pattern, ParseError};
    use crate::matcher::MAX_PATTERN_BYTES;
    use alloc::{string::String, vec, vec::Vec};

    #[test]
    fn rejects_pattern_before_copying_beyond_limit() {
        let mut patterns = Vec::new();
        let oversized = String::from_utf8(vec![b'x'; MAX_PATTERN_BYTES + 1]).unwrap();
        assert!(matches!(
            push_pattern(&mut patterns, &oversized),
            Err(ParseError::Owned(_))
        ));
        assert!(patterns.is_empty());
    }

    #[test]
    fn pattern_file_reader_supplies_one_pattern_per_record() {
        let mut reader = |path: &str| {
            assert_eq!(path, "/tmp/pats");
            Ok(String::from("alpha\nbeta\n"))
        };
        let cfg = parse(
            &[String::from("-f"), String::from("/tmp/pats")],
            &mut reader,
        )
        .expect("pattern file should load");
        assert_eq!(cfg.patterns, ["alpha", "beta"]);
    }

    #[test]
    fn pattern_file_read_failure_surfaces_the_reader_reason() {
        let mut reader = |_: &str| Err(String::from("cannot read"));
        let err = parse(&[String::from("-f/missing")], &mut reader).expect_err("must fail");
        assert_eq!(err.message(), "pattern file '/missing': cannot read");
    }

    #[test]
    fn empty_pattern_file_is_rejected() {
        let mut reader = |_: &str| Ok(String::new());
        let err = parse(&[String::from("-f/empty")], &mut reader).expect_err("must fail");
        assert_eq!(err.message(), "pattern file '/empty' is empty");
    }
}
