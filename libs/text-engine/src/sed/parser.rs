use alloc::string::String;
use alloc::vec::Vec;

use super::pattern::SedPattern;
use super::replacement::Replacement;
use super::SedError;

/// Most commands one script may hold (every `{` and `}` counts).
pub const MAX_COMMANDS: usize = 256;
/// Most bytes one script may hold.
pub const MAX_SCRIPT_BYTES: usize = 8 * 1024;

pub struct SedScript {
    pub commands: Vec<Cmd>,
}

pub struct Cmd {
    pub addr1: Option<Address>,
    pub addr2: Option<Address>,
    pub negate: bool,
    pub kind: Kind,
}

pub enum Kind {
    Substitute {
        pattern: SedPattern,
        replacement: Replacement,
        global: bool,
        print: bool,
        /// `s///N`: the first occurrence replaced (1-based).
        occurrence: usize,
    },
    Print,
    Delete,
    LineNumber,
    Append(String),
    Insert(String),
    Change(String),
    Translate(Vec<(char, char)>),
    /// `q [CODE]`: print the pattern space (unless `-n`) and stop.
    Quit(i32),
    /// `Q [CODE]`: stop without printing.
    QuitSilent(i32),
    Hold,
    HoldAppend,
    Get,
    GetAppend,
    Exchange,
    Next,
    /// `{`: when not selected, jump to the matching `}` (index into the commands).
    Block(usize),
    BlockEnd,
}

pub enum Address {
    Line(usize),
    Last,
    Pattern(SedPattern),
    /// `ADDR1,+N`: the N lines after the start of the range.
    Following(usize),
}

impl Address {
    pub fn matches(&self, line: &str, line_number: usize, is_last: bool) -> bool {
        match self {
            Self::Pattern(pattern) => pattern.is_match(line),
            Self::Line(target) => *target == line_number,
            Self::Last => is_last,
            Self::Following(_) => false,
        }
    }
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Option<usize> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        self.text[start..self.pos].parse().ok()
    }

    /// The text up to the unescaped `delim` (consumed); escapes are kept as written.
    fn segment(&mut self, delim: char) -> Result<String, SedError> {
        let mut out = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return Err(SedError::Parse("unterminated sed segment")),
                Some(c) if c == delim => return Ok(out),
                Some('\\') => {
                    let next = self.bump().ok_or(SedError::Parse("unterminated escape"))?;
                    out.push('\\');
                    out.push(next);
                }
                Some(c) => out.push(c),
            }
        }
    }

    fn address(&mut self) -> Result<Option<Address>, SedError> {
        match self.peek() {
            Some(c) if c.is_ascii_digit() => match self.number() {
                Some(0) | None => Err(SedError::Parse("invalid line address")),
                Some(n) => Ok(Some(Address::Line(n))),
            },
            Some('$') => {
                self.pos += 1;
                Ok(Some(Address::Last))
            }
            Some('/') | Some('\\') => {
                let delim = if self.bump() == Some('\\') {
                    self.bump()
                        .ok_or(SedError::Parse("missing address delimiter"))?
                } else {
                    '/'
                };
                let raw = self.segment(delim)?;
                let insensitive = self.peek() == Some('I');
                if insensitive {
                    self.pos += 1;
                }
                Ok(Some(Address::Pattern(SedPattern::compile(
                    &raw,
                    delim,
                    insensitive,
                )?)))
            }
            _ => Ok(None),
        }
    }

    /// `a`/`i`/`c` text: `a text`, `a\text` or `a\` + newline + text; `\` + newline
    /// continues it, another `\X` is `X`. Ends at an unescaped newline.
    fn text_argument(&mut self) -> Result<String, SedError> {
        self.skip_blanks();
        if self.peek() == Some('\\') {
            self.pos += 1;
            if self.peek() == Some('\n') {
                self.pos += 1;
            }
        }
        self.skip_blanks();
        let mut out = String::new();
        while let Some(c) = self.bump() {
            match c {
                '\n' => break,
                '\\' => match self.bump() {
                    Some('t') => out.push('\t'),
                    Some(next) => out.push(next),
                    None => break,
                },
                c => out.push(c),
            }
        }
        if out.is_empty() {
            return Err(SedError::Parse("expected text after a, i or c"));
        }
        Ok(out)
    }

    fn exit_code(&mut self) -> Result<i32, SedError> {
        self.skip_blanks();
        if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
            return Ok(0);
        }
        self.number()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n <= 255)
            .ok_or(SedError::Parse("invalid exit code"))
    }

    fn substitute(&mut self) -> Result<Kind, SedError> {
        let delim = match self.bump() {
            Some(c) if c != '\n' && c != '\\' => c,
            _ => return Err(SedError::Parse("missing substitute delimiter")),
        };
        let pattern = self.segment(delim)?;
        let replacement = self.segment(delim)?;
        let (mut global, mut print, mut insensitive) = (false, false, false);
        let mut occurrence = None;
        loop {
            match self.peek() {
                Some('g') if !global => global = true,
                Some('p') if !print => print = true,
                Some('i' | 'I') if !insensitive => insensitive = true,
                Some(c) if c.is_ascii_digit() && occurrence.is_none() => {
                    let n = self.number().filter(|n| *n > 0);
                    occurrence = Some(n.ok_or(SedError::Parse("invalid substitute flag"))?);
                    continue;
                }
                None | Some(';' | '\n' | '}' | ' ' | '\t' | '#') => break,
                Some(_) => return Err(SedError::Parse("invalid substitute flag")),
            }
            self.pos += 1;
        }
        let pattern = SedPattern::compile(&pattern, delim, insensitive)?;
        let replacement = Replacement::compile(&replacement, delim)?;
        if replacement.max_group() > pattern.groups() {
            return Err(SedError::Parse("invalid reference \\N on s command's RHS"));
        }
        Ok(Kind::Substitute {
            pattern,
            replacement,
            global,
            print,
            occurrence: occurrence.unwrap_or(1),
        })
    }

    fn translate(&mut self) -> Result<Kind, SedError> {
        let delim = match self.bump() {
            Some(c) if c != '\n' && c != '\\' => c,
            _ => return Err(SedError::Parse("missing y delimiter")),
        };
        let unescape = |raw: String| -> Result<Vec<char>, SedError> {
            let mut out = Vec::new();
            let mut chars = raw.chars();
            while let Some(c) = chars.next() {
                out.push(if c == '\\' {
                    match chars.next() {
                        Some('n') => '\n',
                        Some('t') => '\t',
                        Some(c) if c == '\\' || c == delim => c,
                        _ => return Err(SedError::Parse("unknown escape in y")),
                    }
                } else {
                    c
                });
            }
            Ok(out)
        };
        let from = unescape(self.segment(delim)?)?;
        let to = unescape(self.segment(delim)?)?;
        if from.len() != to.len() {
            return Err(SedError::Parse(
                "strings for y command are different lengths",
            ));
        }
        Ok(Kind::Translate(from.into_iter().zip(to).collect()))
    }
}

/// Parse a sed script: commands separated by `;` or newlines, `{ … }` blocks,
/// `ADDR`, `ADDR1,ADDR2` (`N`, `$`, `/RE/`, `\cREc`, `/RE/I`, `+N`) and `!`.
pub fn parse(script: &str) -> Result<SedScript, SedError> {
    if script.trim().is_empty() {
        return Err(SedError::Parse("missing script"));
    }
    if script.len() > MAX_SCRIPT_BYTES {
        return Err(SedError::Parse("script exceeds 8192-byte limit"));
    }
    let mut p = Parser {
        text: script,
        pos: 0,
    };
    let mut commands: Vec<Cmd> = Vec::new();
    let mut open_blocks: Vec<usize> = Vec::new();
    loop {
        while matches!(p.peek(), Some(' ' | '\t' | '\n' | ';')) {
            p.pos += 1;
        }
        let Some(first) = p.peek() else { break };
        if first == '#' {
            while !matches!(p.bump(), None | Some('\n')) {}
            continue;
        }
        if commands.len() >= MAX_COMMANDS {
            return Err(SedError::Parse("script exceeds 256 commands"));
        }
        if first == '}' {
            p.pos += 1;
            let open = open_blocks.pop().ok_or(SedError::Parse("unexpected `}'"))?;
            let end = commands.len();
            if let Kind::Block(target) = &mut commands[open].kind {
                *target = end;
            }
            commands.push(Cmd {
                addr1: None,
                addr2: None,
                negate: false,
                kind: Kind::BlockEnd,
            });
            continue;
        }
        let addr1 = p.address()?;
        let mut addr2 = None;
        if addr1.is_some() && p.peek() == Some(',') {
            p.pos += 1;
            p.skip_blanks();
            addr2 = if p.peek() == Some('+') {
                p.pos += 1;
                Some(Address::Following(
                    p.number()
                        .ok_or(SedError::Parse("expected number after +"))?,
                ))
            } else {
                Some(p.address()?.ok_or(SedError::Parse("unexpected `,'"))?)
            };
        }
        p.skip_blanks();
        let mut negate = false;
        while p.peek() == Some('!') {
            negate = true;
            p.pos += 1;
            p.skip_blanks();
        }
        let command = p.bump().ok_or(SedError::Parse("missing command"))?;
        let kind = match command {
            '{' => {
                open_blocks.push(commands.len());
                Kind::Block(0)
            }
            's' => p.substitute()?,
            'y' => p.translate()?,
            'p' => Kind::Print,
            'd' => Kind::Delete,
            '=' => Kind::LineNumber,
            'a' => Kind::Append(p.text_argument()?),
            'i' => Kind::Insert(p.text_argument()?),
            'c' => Kind::Change(p.text_argument()?),
            'q' => Kind::Quit(p.exit_code()?),
            'Q' => Kind::QuitSilent(p.exit_code()?),
            'h' => Kind::Hold,
            'H' => Kind::HoldAppend,
            'g' => Kind::Get,
            'G' => Kind::GetAppend,
            'x' => Kind::Exchange,
            'n' => Kind::Next,
            _ => return Err(SedError::Parse("unsupported sed command")),
        };
        let takes_text = matches!(kind, Kind::Append(_) | Kind::Insert(_) | Kind::Change(_));
        let one_address = matches!(
            kind,
            Kind::Append(_) | Kind::Insert(_) | Kind::Quit(_) | Kind::QuitSilent(_)
        );
        if one_address && addr2.is_some() && !matches!(kind, Kind::Append(_) | Kind::Insert(_)) {
            return Err(SedError::Parse("command only uses one address"));
        }
        commands.push(Cmd {
            addr1,
            addr2,
            negate,
            kind,
        });
        if !takes_text && command != '{' {
            p.skip_blanks();
            if !matches!(p.peek(), None | Some(';' | '\n' | '}' | '#')) {
                return Err(SedError::Parse("extra characters after command"));
            }
        }
    }
    if !open_blocks.is_empty() {
        return Err(SedError::Parse("unmatched `{'"));
    }
    Ok(SedScript { commands })
}

#[cfg(test)]
mod tests {
    use super::{parse, Address, Kind};
    use core::matches;

    #[test]
    fn parses_substitute_flags_and_alt_delimiter() {
        let script = parse(r"s|a\|b|x\\y|pg").expect("script parses");
        match &script.commands[0].kind {
            Kind::Substitute { global, print, .. } => {
                assert!(*global);
                assert!(*print);
            }
            _ => panic!("expected substitute"),
        }
    }

    #[test]
    fn parses_numeric_and_regex_addresses() {
        let numeric = parse("7p").expect("numeric address parses");
        assert!(matches!(numeric.commands[0].addr1, Some(Address::Line(7))));
        let regex = parse(r"/a\/b/d").expect("regex address parses");
        assert!(matches!(regex.commands[0].addr1, Some(Address::Pattern(_))));
        assert!(matches!(regex.commands[0].kind, Kind::Delete));
    }

    #[test]
    fn parses_lists_ranges_and_blocks() {
        let script = parse("2,$ !{ s/a/b/ ; p }\n/x/,+2d").expect("parses");
        assert_eq!(script.commands.len(), 5);
        assert!(script.commands[0].negate);
        assert!(matches!(script.commands[0].kind, Kind::Block(3)));
        assert!(matches!(
            script.commands[4].addr2,
            Some(Address::Following(2))
        ));
    }

    #[test]
    fn rejects_unsupported_and_malformed_scripts() {
        for bad in [
            "w file", "s/a/b/q", "{p", "p}", "0p", "pp", "y/ab/c/", "1,2q", "s/a/\\1/", "a", "",
            "b",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
