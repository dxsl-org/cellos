use alloc::format;
use alloc::string::String;
use regex_automata::{meta::Regex, nfa::thompson::NFA, util::syntax};
use regex_syntax::hir::{Hir, HirKind};

pub const MAX_PATTERN_BYTES: usize = 256;
const MAX_AST_DEPTH: u32 = 32;
const MAX_REPEAT_BOUND: u32 = 256;
const MAX_COMPILED_STATES: usize = 4096;
const MAX_NFA_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternKind {
    Fixed,
    ERELite,
}

#[derive(Debug)]
pub enum PatternError {
    TooLong,
    RepeatTooLarge,
    Unsupported,
    TooManyStates,
    Invalid,
}

impl PatternError {
    pub fn message(self) -> &'static str {
        match self {
            Self::TooLong => "pattern exceeds 256-byte limit",
            Self::RepeatTooLarge => "pattern repetition exceeds 256",
            Self::Unsupported => "unsupported ERE-lite construct",
            Self::TooManyStates => "pattern exceeds compiled size limits",
            Self::Invalid => "invalid pattern",
        }
    }
}

pub struct CompiledPattern {
    kind: PatternKind,
    fixed: String,
    regex: Option<Regex>,
    case_insensitive: bool,
}

impl CompiledPattern {
    pub fn compile(
        kind: PatternKind,
        pattern: &str,
        case_insensitive: bool,
    ) -> Result<Self, PatternError> {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(PatternError::TooLong);
        }
        match kind {
            PatternKind::Fixed => Ok(Self {
                kind,
                fixed: String::from(pattern),
                regex: None,
                case_insensitive,
            }),
            PatternKind::ERELite => {
                let syntax_cfg = syntax::Config::new()
                    .case_insensitive(case_insensitive)
                    .unicode(false)
                    .utf8(false)
                    .nest_limit(MAX_AST_DEPTH);
                let hir =
                    syntax::parse_with(pattern, &syntax_cfg).map_err(|_| PatternError::Invalid)?;
                validate_hir(&hir)?;
                let nfa = NFA::compiler()
                    .configure(
                        NFA::config()
                            .utf8(false)
                            .nfa_size_limit(Some(MAX_NFA_BYTES)),
                    )
                    .build_from_hir(&hir)
                    .map_err(|_| PatternError::TooManyStates)?;
                if nfa.states().len() > MAX_COMPILED_STATES {
                    return Err(PatternError::TooManyStates);
                }
                let regex = Regex::builder()
                    .build_from_hir(&hir)
                    .map_err(|_| PatternError::Invalid)?;
                Ok(Self {
                    kind,
                    fixed: String::new(),
                    regex: Some(regex),
                    case_insensitive,
                })
            }
        }
    }

    pub fn is_match(&self, haystack: &str) -> bool {
        match self.kind {
            PatternKind::Fixed => {
                if self.case_insensitive {
                    contains_insensitive(haystack, &self.fixed)
                } else {
                    haystack.contains(&self.fixed)
                }
            }
            PatternKind::ERELite => self
                .regex
                .as_ref()
                .map(|regex| regex.is_match(haystack.as_bytes()))
                .unwrap_or(false),
        }
    }

    /// The leftmost match starting at or after byte `start` (a char boundary of
    /// `haystack`), as a byte range. `^` still means the start of `haystack`.
    pub fn find_at(&self, haystack: &str, start: usize) -> Option<(usize, usize)> {
        let rest = haystack.get(start..)?;
        match self.kind {
            PatternKind::Fixed => {
                let at = if self.case_insensitive {
                    find_insensitive(rest, &self.fixed)
                } else {
                    rest.find(self.fixed.as_str())
                }?;
                Some((start + at, start + at + self.fixed.len()))
            }
            PatternKind::ERELite => {
                let regex = self.regex.as_ref()?;
                let input = regex_automata::Input::new(haystack.as_bytes()).range(start..);
                regex.find(input).map(|m| (m.start(), m.end()))
            }
        }
    }

    pub fn literal(&self) -> Option<&str> {
        match self.kind {
            PatternKind::Fixed => Some(self.fixed.as_str()),
            PatternKind::ERELite => None,
        }
    }
}

/// Result of [`bre_prefix_match`]: `expr`'s value for `STRING : REGEX`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixMatch {
    /// The pattern has no group: characters matched (0 when it does not match).
    Length(usize),
    /// The pattern has a group: the text of the first one (empty when it does not match).
    Group(String),
}

/// `expr STRING : REGEX`: match the POSIX basic `pattern` against the start of `text`.
/// `\(…\)`, `\{m,n\}`, `\+`, `\?` and `\|` are the GNU BRE operators; bare `( ) { } + ? |`
/// are literals; `*` first in the pattern or a group is literal. Same limits as
/// [`CompiledPattern`].
pub fn bre_prefix_match(pattern: &str, text: &str) -> Result<PrefixMatch, PatternError> {
    use regex_automata::{Anchored, Input};
    let ere = bre_to_ere(pattern);
    if ere.len() > MAX_PATTERN_BYTES {
        return Err(PatternError::TooLong);
    }
    let syntax_cfg = syntax::Config::new()
        .unicode(false)
        .utf8(false)
        .nest_limit(MAX_AST_DEPTH);
    let hir = syntax::parse_with(&ere, &syntax_cfg).map_err(|_| PatternError::Invalid)?;
    validate_hir(&hir)?;
    let regex = Regex::builder()
        .syntax(syntax_cfg)
        .build(&ere)
        .map_err(|_| PatternError::Invalid)?;
    let mut caps = regex.create_captures();
    regex.search_captures(&Input::new(text).anchored(Anchored::Yes), &mut caps);
    let group = |span: Option<regex_automata::Span>| {
        span.map(|s| String::from_utf8_lossy(&text.as_bytes()[s.start..s.end]).into_owned())
    };
    if regex.captures_len() > 1 {
        return Ok(PrefixMatch::Group(
            caps.is_match()
                .then(|| group(caps.get_group(1)))
                .flatten()
                .unwrap_or_default(),
        ));
    }
    Ok(PrefixMatch::Length(
        group(caps.get_match().map(|m| m.span())).map_or(0, |matched| matched.chars().count()),
    ))
}

/// A POSIX BRE (with the GNU `\+ \? \|` extensions) as the ERE syntax of `regex_syntax`.
fn bre_to_ere(bre: &str) -> String {
    let mut out = String::new();
    let mut chars = bre.chars().peekable();
    // `*` is literal at the start of the pattern or of a group.
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        let start = core::mem::replace(&mut at_start, false);
        match ch {
            '\\' => match chars.next() {
                Some(c @ ('(' | ')' | '{' | '}' | '|' | '+' | '?')) => {
                    out.push(c);
                    at_start = c == '(' || c == '|';
                }
                Some(c) => {
                    out.push('\\');
                    out.push(c);
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '{' | '}' | '|' | '+' | '?' => {
                out.push('\\');
                out.push(ch);
            }
            '*' if start => out.push_str("\\*"),
            '[' => {
                // A bracket expression is copied as is; a leading `^` and `]` belong to it.
                out.push('[');
                if chars.peek() == Some(&'^') {
                    out.push(chars.next().unwrap_or('^'));
                }
                if chars.peek() == Some(&']') {
                    chars.next();
                    out.push_str("\\]");
                }
                while let Some(c) = chars.next() {
                    if c == '[' && chars.peek() == Some(&':') {
                        // `[:alpha:]` and the other named classes.
                        out.push('[');
                        for d in chars.by_ref() {
                            out.push(d);
                            if d == ']' {
                                break;
                            }
                        }
                        continue;
                    }
                    // POSIX brackets have no escapes or set operators: quote what the
                    // regex syntax would read as one.
                    if matches!(c, '\\' | '[' | '&' | '~') {
                        out.push('\\');
                    }
                    out.push(c);
                    if c == ']' {
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

fn validate_hir(hir: &Hir) -> Result<(), PatternError> {
    match hir.kind() {
        HirKind::Empty | HirKind::Literal(_) | HirKind::Class(_) => Ok(()),
        HirKind::Look(look) => {
            if format!("{look:?}").contains("Word") {
                Err(PatternError::Unsupported)
            } else {
                Ok(())
            }
        }
        HirKind::Capture(capture) => validate_hir(&capture.sub),
        HirKind::Concat(items) | HirKind::Alternation(items) => {
            for item in items {
                validate_hir(item)?;
            }
            Ok(())
        }
        HirKind::Repetition(rep) => {
            if rep.min > MAX_REPEAT_BOUND || rep.max.is_some_and(|max| max > MAX_REPEAT_BOUND) {
                return Err(PatternError::RepeatTooLarge);
            }
            if matches!(rep.sub.kind(), HirKind::Alternation(_)) {
                return Err(PatternError::Unsupported);
            }
            validate_hir(&rep.sub)
        }
    }
}

#[cfg(test)]
#[path = "matcher/tests.rs"]
mod tests;

fn contains_insensitive(haystack: &str, needle: &str) -> bool {
    find_insensitive(haystack, needle).is_some()
}

/// Byte offset of the first ASCII-case-insensitive occurrence of `needle`.
fn find_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    let last = h.len() - n.len();
    (0..=last).find(|&start| {
        h[start..start + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(lhs, rhs)| lhs.eq_ignore_ascii_case(rhs))
    })
}
