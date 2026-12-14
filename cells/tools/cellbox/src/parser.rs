//! Shell command parser — tokenizes a line and builds an `Ast`.
//!
//! Supported syntax (v1.0):
//!   - Simple command: `ls /bin`
//!   - Pipeline: `cat /etc/hosts | grep 127`
//!   - Output redirect: `echo hello > /tmp/a.txt`
//!   - Input redirect: `cat < /tmp/a.txt`
//!   - Append redirect: `echo hi >> /tmp/log.txt`
//!   - Background: `sleep 10 &`
//!   - Sequence: `echo a ; echo b`
//!
//!   - Lists over lines, `&&`, `||`, `!`, `{ …; }`, nested and multi-line `if`/`elif`/
//!     `else`, `while`, `until`, `for`, `case` (glob patterns), `name() { … }` (P2.5)
//!   - `\` at the end of a line continues it; a quoted string may span lines
//!
//!   - Backslash escapes: unquoted `\X` is the literal `X` (`expr 6 \* 7`,
//!     `find … -exec rm {} \;`); inside double quotes `\$ \` \" \\` are literal
//!     and any other `\` stays; single quotes keep everything
//!
//! No subshells `( … )`, no field splitting.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteStyle {
    None,
    Single,
    Double,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub quote: QuoteStyle,
    pub segments: Vec<WordSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordSegment {
    pub text: String,
    pub quote: QuoteStyle,
}

impl Word {
    #[cfg(test)]
    fn new(text: String, quote: QuoteStyle) -> Self {
        Self {
            segments: alloc::vec![WordSegment {
                text: text.clone(),
                quote,
            }],
            text,
            quote,
        }
    }

    fn from_segments(segments: Vec<WordSegment>) -> Self {
        let mut text = String::new();
        for segment in &segments {
            text.push_str(&segment.text);
        }
        let quote = if segments.len() == 1 {
            segments[0].quote
        } else {
            QuoteStyle::None
        };
        Self {
            text,
            quote,
            segments,
        }
    }

    fn is_unquoted(&self) -> bool {
        self.segments
            .iter()
            .all(|segment| segment.quote == QuoteStyle::None)
    }
}

/// One redirect target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirect {
    /// `> path`
    StdoutTo(Word),
    /// `>> path`
    StdoutAppend(Word),
    /// `< path`
    StdinFrom(Word),
    /// `2> path`
    StderrTo(Word),
    /// `2>> path`
    StderrAppend(Word),
    /// `2>&1`
    StderrToStdout,
    /// `>&2` / `1>&2`
    StdoutToStderr,
    /// `<<DELIM` / `<<-DELIM` (P2.3): the body lines; `expand` when the delimiter
    /// was unquoted (`$VAR`, `$(…)` expand in the body).
    Heredoc { text: String, expand: bool },
}

/// A single command with its arguments and any redirects.
#[derive(Debug, Clone)]
pub struct Cmd {
    /// `argv[0]` and arguments.
    pub argv: Vec<Word>,
    /// Redirects attached to this command.
    pub redirects: Vec<Redirect>,
    /// Set when the command carries syntax the grammar cannot honour (a redirect
    /// operator without a target word). The executor rejects it before any effect
    /// instead of silently dropping the operator.
    pub malformed: Option<&'static str>,
}

impl Cmd {
    fn new() -> Self {
        Cmd {
            argv: Vec::new(),
            redirects: Vec::new(),
            malformed: None,
        }
    }

    /// True if the command has no name (empty line or whitespace-only).
    pub fn is_empty(&self) -> bool {
        self.argv.is_empty()
    }
}

/// Top-level abstract syntax tree for one shell line or script.
#[derive(Debug, Clone)]
pub enum Ast {
    /// Empty input.
    Empty,
    /// A single simple command.
    Simple(Cmd),
    /// `cmd1 | cmd2 | …` — pipeline of commands.
    Pipeline(Vec<Cmd>),
    /// `cmd1 | cmd2 &` — a background marker on a multi-stage pipeline. A session
    /// shell runs it as one background job when every stage is an external command;
    /// anything else is refused before any effect, never run in the foreground.
    BackgroundPipeline(Vec<Cmd>),
    /// `cmd &` — run in background.
    Background(Cmd),
    /// Syntax the grammar rejects (misplaced `&`, empty pipeline stage, redirect
    /// without a target, an unclosed compound command). Carries the one-line reason;
    /// executes nothing.
    Invalid(&'static str),
    /// `cmd1 ; cmd2` (or one per line) — sequential execution.
    Sequence(Vec<Ast>),
    /// `cmd1 && cmd2` — run cmd2 only if cmd1 exits 0 (success).
    And(Box<Ast>, Box<Ast>),
    /// `cmd1 || cmd2` — run cmd2 only if cmd1 exits non-zero (failure).
    Or(Box<Ast>, Box<Ast>),
    /// `! pipeline` — invert the status (0 becomes 1, anything else 0).
    Not(Box<Ast>),
    /// `while COND; do BODY; done` — loop while COND exits 0 (`until` is `while !`).
    While { cond: Box<Ast>, body: Box<Ast> },
    /// `name() { body; }` — define a shell function; the body is kept parsed.
    FuncDef { name: String, body: Box<Ast> },
    /// `case WORD in PAT|PAT) BODY ;; … esac` — the first arm whose glob pattern
    /// matches the expanded word runs. Patterns are glob text with quoted parts
    /// escaped ([`crate::glob::escape`]); `$` in them expands at run time.
    Case {
        expr: Word,
        arms: Vec<(Vec<String>, Box<Ast>)>,
    },
    /// `for VAR in WORD…; do BODY; done` — iterate over the expanded words
    /// (`for VAR; do` iterates `"$@"`).
    For {
        var: String,
        words: Vec<Word>,
        body: Box<Ast>,
    },
    /// `if COND; then BODY; [elif …;] [else BODY;] fi` — `elif` nests in `else_b`.
    If {
        cond: Box<Ast>,
        then_b: Box<Ast>,
        else_b: Option<Box<Ast>>,
    },
}

// ─── Tokenizer ────────────────────────────────────────────────────────────────

/// Raw token before AST construction.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(Word),
    Pipe,                   // |
    RedirectOut,            // >
    RedirectAppend,         // >>
    RedirectIn,             // <
    RedirectErr,            // 2>
    RedirectErrAppend,      // 2>>
    ErrToOut,               // 2>&1
    OutToErr,               // >&2, 1>&2
    RedirectBoth,           // &>
    RedirectBothAppend,     // &>>
    Heredoc(bool),          // << (false) / <<- (true), before its body is attached
    HereBody(String, bool), // a heredoc body and whether it expands
    Ampersand,              // &   (background marker — single &)
    And,                    // &&  (short-circuit AND)
    Or,                     // ||  (short-circuit OR)
    Semicolon,              // ;
    DoubleSemicolon,        // ;;  (ends a `case` arm)
    Newline,                // end of a script line
    LBrace,                 // {  (a word of its own: group / function body open)
    RBrace,                 // }  (a word of its own: group close)
}

/// Tokenize one shell line. The flag is true when the line ends inside a quote (the
/// caller joins the next line and tries again).
///
/// Keywords (`if`, `do`, `done`, …) stay `Word`s: the parser recognizes them only in
/// command position, so they survive as arguments (`lua -e "if x then … end"`,
/// `echo done`). `#` at the start of a word starts a comment. `{` and `}` are
/// operators only as words of their own (`{}` and `a{b}` are literal text).
fn tokenize(line: &str) -> (Vec<Tok>, bool) {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    let mut current: Vec<WordSegment> = Vec::new();
    let mut unclosed = false;

    fn append_segment(current: &mut Vec<WordSegment>, text: String, quote: QuoteStyle) {
        if let Some(last) = current.last_mut() {
            if last.quote == quote {
                last.text.push_str(&text);
                return;
            }
        }
        current.push(WordSegment { text, quote });
    }

    fn push_word(tokens: &mut Vec<Tok>, current: &mut Vec<WordSegment>) {
        if !current.is_empty() {
            tokens.push(Tok::Word(Word::from_segments(core::mem::take(current))));
        }
    }

    /// The next two characters without consuming them (`'\0'` past the end).
    fn next_two(chars: &core::iter::Peekable<core::str::Chars<'_>>) -> [char; 2] {
        let mut ahead = chars.clone();
        [ahead.next().unwrap_or('\0'), ahead.next().unwrap_or('\0')]
    }

    /// The quoted text up to `end`; `None` when the line ends first.
    fn read_quoted(
        chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
        end: char,
    ) -> Option<String> {
        let mut text = String::new();
        loop {
            match chars.next() {
                Some(ch) if ch == end => return Some(text),
                Some(ch) => text.push(ch),
                None => return None,
            }
        }
    }

    /// The rest of a double-quoted string, into `current`: `\$`, `` \` ``, `\"` and
    /// `\\` are the literal character (as a single-quoted segment, so it is never
    /// expanded); any other backslash stays. `false` when the line ends first.
    fn read_double(
        chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
        current: &mut Vec<WordSegment>,
    ) -> bool {
        let mut text = String::new();
        let mut any = false;
        loop {
            match chars.next() {
                Some('"') => break,
                Some('\\') if matches!(chars.peek(), Some('$' | '`' | '"' | '\\')) => {
                    if !text.is_empty() || !any {
                        append_segment(current, core::mem::take(&mut text), QuoteStyle::Double);
                    }
                    let literal = chars.next().unwrap_or('\\');
                    append_segment(current, String::from(literal), QuoteStyle::Single);
                    any = true;
                }
                Some(ch) => text.push(ch),
                None => return false,
            }
        }
        if !text.is_empty() || !any {
            append_segment(current, text, QuoteStyle::Double);
        }
        true
    }

    /// True when the next character ends a word (`}` then stands alone).
    fn word_ends(next: Option<&char>) -> bool {
        matches!(
            next,
            None | Some(' ' | '\t' | '\n' | ';' | '|' | '&' | ')' | '<' | '>')
        )
    }

    fn ends_with_parens(current: &[WordSegment]) -> bool {
        matches!(current.last(), Some(last) if last.quote == QuoteStyle::None && last.text.ends_with("()"))
    }

    macro_rules! flush {
        () => {
            push_word(&mut tokens, &mut current);
        };
    }

    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' | '\n' => {
                flush!();
            }
            '#' if current.is_empty() => break,
            // `\X` outside quotes: `X` itself, quoted (no expansion, glob or operator).
            // A lone `\` at the end stays (line continuation is handled before).
            '\\' => match chars.next() {
                Some(escaped) => {
                    append_segment(&mut current, String::from(escaped), QuoteStyle::Single)
                }
                None => append_segment(&mut current, String::from('\\'), QuoteStyle::None),
            },
            '"' => {
                if !read_double(&mut chars, &mut current) {
                    unclosed = true;
                    break;
                }
            }
            '\'' => match read_quoted(&mut chars, c) {
                Some(quoted) => append_segment(&mut current, quoted, QuoteStyle::Single),
                None => {
                    unclosed = true;
                    break;
                }
            },
            '|' => {
                flush!();
                if chars.peek() == Some(&'|') {
                    chars.next();
                    tokens.push(Tok::Or);
                } else {
                    tokens.push(Tok::Pipe);
                }
            }
            '&' => {
                flush!();
                if chars.peek() == Some(&'&') {
                    chars.next();
                    tokens.push(Tok::And);
                } else if chars.peek() == Some(&'>') {
                    chars.next();
                    if chars.peek() == Some(&'>') {
                        chars.next();
                        tokens.push(Tok::RedirectBothAppend);
                    } else {
                        tokens.push(Tok::RedirectBoth);
                    }
                } else {
                    tokens.push(Tok::Ampersand);
                }
            }
            ';' => {
                flush!();
                if chars.peek() == Some(&';') {
                    chars.next();
                    tokens.push(Tok::DoubleSemicolon);
                } else {
                    tokens.push(Tok::Semicolon);
                }
            }
            // `${NAME}` / `${#NAME}` — braced parameter expansion stays inside the word
            // (expanded later by the executor); an unclosed `${` is kept literally.
            '$' if chars.peek() == Some(&'{') => {
                chars.next(); // consume '{'
                let mut parameter = String::from("${");
                for ch in chars.by_ref() {
                    parameter.push(ch);
                    if ch == '}' {
                        break;
                    }
                }
                append_segment(&mut current, parameter, QuoteStyle::None);
            }
            '{' if (current.is_empty() && word_ends(chars.peek()))
                || ends_with_parens(&current) =>
            {
                flush!();
                tokens.push(Tok::LBrace);
            }
            '}' if current.is_empty() && word_ends(chars.peek()) => {
                tokens.push(Tok::RBrace);
            }
            '<' => {
                flush!();
                if chars.peek() == Some(&'<') {
                    chars.next();
                    let strip = chars.peek() == Some(&'-');
                    if strip {
                        chars.next();
                    }
                    tokens.push(Tok::Heredoc(strip));
                } else {
                    tokens.push(Tok::RedirectIn);
                }
            }
            '>' => {
                flush!();
                if chars.peek() == Some(&'>') {
                    chars.next();
                    tokens.push(Tok::RedirectAppend);
                } else if next_two(&chars) == ['&', '2'] {
                    chars.next();
                    chars.next();
                    tokens.push(Tok::OutToErr);
                } else {
                    tokens.push(Tok::RedirectOut);
                }
            }
            '1' if current.is_empty() && chars.peek() == Some(&'>') => {
                // "1>", "1>>", "1>&2" at the start of a word.
                chars.next();
                if chars.peek() == Some(&'>') {
                    chars.next();
                    tokens.push(Tok::RedirectAppend);
                } else if next_two(&chars) == ['&', '2'] {
                    chars.next();
                    chars.next();
                    tokens.push(Tok::OutToErr);
                } else {
                    tokens.push(Tok::RedirectOut);
                }
            }
            '2' if chars.peek() == Some(&'>') => {
                // "2>", "2>>", "2>&1": only if current buffer is empty (not part of a word).
                if current.is_empty() {
                    chars.next();
                    if chars.peek() == Some(&'>') {
                        chars.next();
                        tokens.push(Tok::RedirectErrAppend);
                    } else if next_two(&chars) == ['&', '1'] {
                        chars.next();
                        chars.next();
                        tokens.push(Tok::ErrToOut);
                    } else {
                        tokens.push(Tok::RedirectErr);
                    }
                } else {
                    append_segment(&mut current, String::from(c), QuoteStyle::None);
                }
            }
            // `$(...)` — command substitution.  Consume everything up to the
            // matching `)` into the current word so spaces inside don't split
            // the token.  Nested `$( $() )` increments depth correctly.
            '$' if chars.peek() == Some(&'(') => {
                chars.next(); // consume '('
                let mut substitution = String::from("$(");
                let mut depth = 1usize;
                loop {
                    match chars.next() {
                        None => break, // unclosed: pass through
                        Some('(') => {
                            depth += 1;
                            substitution.push('(');
                        }
                        Some(')') => {
                            depth -= 1;
                            substitution.push(')');
                            if depth == 0 {
                                break;
                            }
                        }
                        Some(ch) => {
                            substitution.push(ch);
                        }
                    }
                }
                append_segment(&mut current, substitution, QuoteStyle::None);
            }
            other => {
                append_segment(&mut current, String::from(other), QuoteStyle::None);
            }
        }
    }
    flush!();
    (tokens, unclosed)
}

// ─── Parser ───────────────────────────────────────────────────────────────────

/// Why text did not parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Syntax {
    /// The text stops inside a construct (an open quote, `do` without `done`, a
    /// trailing `|` or `&&`): an interactive shell reads another line.
    Incomplete(&'static str),
    /// The text can never parse.
    Bad(&'static str),
}

/// Parse shell text (one line or a whole script) into an `Ast`.
///
/// Returns `Ast::Empty` for blank input and `Ast::Invalid` for a syntax error.
pub fn parse(input: &str) -> Ast {
    match parse_script(input) {
        Ok(ast) => ast,
        Err(Syntax::Incomplete(reason) | Syntax::Bad(reason)) => Ast::Invalid(reason),
    }
}

/// True when `input` stops inside a construct — an open quote, a compound command
/// without its closing word, a trailing `|`, `&&`, `||` or `\` — so an interactive
/// shell reads another line (prompt `> `) and parses the lines together.
#[cfg_attr(feature = "shell_test", allow(dead_code))] // reason: the REPL and rc loader only
pub fn needs_more(input: &str) -> bool {
    matches!(parse_script(input), Err(Syntax::Incomplete(_)))
}

/// Tokenize `input` line by line — joining `\`-continued lines and lines inside an
/// open quote, attaching heredoc bodies — then parse the token stream.
fn parse_script(input: &str) -> Result<Ast, Syntax> {
    let mut tokens = Vec::new();
    let mut lines = input.lines();
    while let Some(raw) = lines.next() {
        let mut text = String::from(raw);
        let mut line_tokens = loop {
            if ends_with_continuation(&text) {
                text.pop();
                match lines.next() {
                    Some(next) => {
                        text.push_str(next);
                        continue;
                    }
                    None => return Err(Syntax::Incomplete("line ends with `\\`")),
                }
            }
            let (line_tokens, unclosed) = tokenize(&text);
            if !unclosed {
                break line_tokens;
            }
            match lines.next() {
                Some(next) => {
                    text.push('\n');
                    text.push_str(next);
                }
                None => return Err(Syntax::Incomplete("unterminated quote")),
            }
        };
        attach_heredocs(&mut line_tokens, &mut lines);
        tokens.extend(line_tokens);
        tokens.push(Tok::Newline);
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        braces: 0,
        depth: 0,
    };
    let ast = parser.list()?;
    match parser.peek() {
        None => Ok(ast),
        Some(_) => Err(Syntax::Bad(parser.unexpected())),
    }
}

/// An odd number of trailing backslashes: the line continues on the next one.
fn ends_with_continuation(text: &str) -> bool {
    text.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// The heredocs a command line opens, in order: `(delimiter, strip_tabs)`. A shell
/// reading interactively keeps reading lines until each delimiter closes.
#[cfg_attr(feature = "shell_test", allow(dead_code))] // reason: the REPL and rc loader only
pub fn heredoc_delimiters(line: &str) -> Vec<(String, bool)> {
    let (tokens, _) = tokenize(line.trim());
    tokens
        .windows(2)
        .filter_map(|pair| match pair {
            [Tok::Heredoc(strip), Tok::Word(word)] => Some((word.text.clone(), *strip)),
            _ => None,
        })
        .collect()
}

/// True when `line` ends the heredoc delimited by `delimiter` (`<<-` ignores
/// leading tabs).
pub fn closes_heredoc(line: &str, delimiter: &str, strip: bool) -> bool {
    let line = line.trim_end_matches('\r');
    let line = if strip {
        line.trim_start_matches('\t')
    } else {
        line
    };
    line == delimiter
}

/// Group script text into complete command units (the rc file, which runs unit by
/// unit through the prompt's dispatcher): a unit is one line, plus the body lines of
/// the heredocs it opens, plus the following lines while it [`needs_more`] (a
/// multi-line `if`, `for`, function, quoted string). Blank and comment lines between
/// units are dropped.
#[cfg_attr(feature = "shell_test", allow(dead_code))] // reason: the rc loader only
pub fn group_lines(text: &str) -> Vec<String> {
    let mut units = Vec::new();
    let mut lines = text.lines();
    let mut unit = String::new();
    while let Some(raw) = lines.next() {
        if unit.is_empty() {
            let head = raw.trim();
            if head.is_empty() || head.starts_with('#') {
                continue;
            }
            unit.push_str(head);
        } else {
            unit.push('\n');
            unit.push_str(raw);
        }
        for (delimiter, strip) in heredoc_delimiters(raw) {
            for line in lines.by_ref() {
                unit.push('\n');
                unit.push_str(line);
                if closes_heredoc(line, &delimiter, strip) {
                    break;
                }
            }
        }
        if !needs_more(&unit) {
            units.push(core::mem::take(&mut unit));
        }
    }
    if !unit.is_empty() {
        units.push(unit);
    }
    units
}

/// Replace each `<<DELIM` with its body read from `lines` (up to the closing line, or
/// to the end when it never closes). A `<<` without a word stays for `parse_cmd` to
/// report.
fn attach_heredocs(tokens: &mut Vec<Tok>, lines: &mut core::str::Lines<'_>) {
    let mut i = 0;
    while i + 1 < tokens.len() {
        let (strip, delimiter) = match (&tokens[i], &tokens[i + 1]) {
            (Tok::Heredoc(strip), Tok::Word(word)) => (*strip, word.clone()),
            _ => {
                i += 1;
                continue;
            }
        };
        let mut body = String::new();
        for line in lines.by_ref() {
            if closes_heredoc(line, &delimiter.text, strip) {
                break;
            }
            body.push_str(if strip {
                line.trim_start_matches('\t')
            } else {
                line
            });
            body.push('\n');
        }
        tokens[i] = Tok::HereBody(body, delimiter.is_unquoted());
        tokens.remove(i + 1);
        i += 1;
    }
}

/// Words that end a command list in command position.
const LIST_ENDS: [&str; 7] = ["then", "else", "elif", "fi", "do", "done", "esac"];

/// Deepest compound-command nesting parsed (the parser and executor recurse).
const MAX_NESTING: usize = 64;

/// Recursive-descent parser over one token stream:
///
/// ```text
/// list     := and_or ((';' | NEWLINE) and_or)*
/// and_or   := pipeline (('&&' | '||') NEWLINE* pipeline)*
/// pipeline := '!' pipeline | compound | funcdef | simple ('|' NEWLINE* simple)* ['&']
/// compound := if | while | until | for | case | '{' list '}'
/// ```
///
/// A compound command stands alone: it cannot feed a pipeline, be redirected or run
/// in the background (refused with a reason, never silently dropped).
struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    /// Open `{` groups: a `}` closes the innermost one.
    braces: usize,
    /// Current compound nesting.
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    /// The current token is the unquoted word `kw`.
    fn at_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(tok) if is_kw(tok, kw))
    }

    fn skip_newlines(&mut self) {
        while self.peek() == Some(&Tok::Newline) {
            self.pos += 1;
        }
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Some(Tok::Newline | Tok::Semicolon)) {
            self.pos += 1;
        }
    }

    /// The one-line reason for the token at `pos`.
    fn unexpected(&self) -> &'static str {
        match self.peek() {
            Some(Tok::Word(word)) => match word.text.as_str() {
                "then" => "syntax error near unexpected `then`",
                "else" => "syntax error near unexpected `else`",
                "elif" => "syntax error near unexpected `elif`",
                "fi" => "syntax error near unexpected `fi`",
                "do" => "syntax error near unexpected `do`",
                "done" => "syntax error near unexpected `done`",
                "esac" => "syntax error near unexpected `esac`",
                _ => "syntax error near an unexpected word",
            },
            Some(Tok::RBrace) => "syntax error near unexpected `}`",
            Some(Tok::DoubleSemicolon) => "syntax error near unexpected `;;`",
            Some(Tok::Pipe) => "syntax error near unexpected `|`",
            Some(Tok::And | Tok::Or) => "syntax error near unexpected `&&` or `||`",
            Some(Tok::Ampersand) => "`&` is only valid as the final token of a command",
            Some(_) => "syntax error near an unexpected operator",
            None => "unexpected end of input",
        }
    }

    /// Consume the keyword `kw`, or fail: incomplete at the end of input.
    fn expect_kw(&mut self, kw: &str, missing: &'static str) -> Result<(), Syntax> {
        if self.at_kw(kw) {
            self.pos += 1;
            Ok(())
        } else if self.peek().is_none() {
            Err(Syntax::Incomplete(missing))
        } else {
            Err(Syntax::Bad(missing))
        }
    }

    fn list(&mut self) -> Result<Ast, Syntax> {
        let mut items = Vec::new();
        loop {
            self.skip_separators();
            match self.peek() {
                None | Some(Tok::DoubleSemicolon) => break,
                Some(Tok::RBrace) if self.braces > 0 => break,
                Some(tok) if LIST_ENDS.iter().any(|kw| is_kw(tok, kw)) => break,
                _ => {}
            }
            items.push(self.and_or()?);
            match self.peek() {
                None | Some(Tok::Newline | Tok::Semicolon | Tok::DoubleSemicolon) => {}
                Some(Tok::RBrace) if self.braces > 0 => {}
                Some(_) => return Err(Syntax::Bad(self.unexpected())),
            }
        }
        Ok(match items.len() {
            0 => Ast::Empty,
            1 => items.pop().unwrap_or(Ast::Empty),
            _ => Ast::Sequence(items),
        })
    }

    fn and_or(&mut self) -> Result<Ast, Syntax> {
        let mut left = self.pipeline()?;
        loop {
            let and = match self.peek() {
                Some(Tok::And) => true,
                Some(Tok::Or) => false,
                _ => return Ok(left),
            };
            self.pos += 1;
            self.skip_newlines();
            if self.peek().is_none() {
                return Err(Syntax::Incomplete(
                    "`&&` or `||` without a command after it",
                ));
            }
            let right = Box::new(self.pipeline()?);
            left = if and {
                Ast::And(Box::new(left), right)
            } else {
                Ast::Or(Box::new(left), right)
            };
        }
    }

    fn pipeline(&mut self) -> Result<Ast, Syntax> {
        if self.at_kw("!") {
            self.pos += 1;
            return Ok(Ast::Not(Box::new(self.pipeline()?)));
        }
        let compound = matches!(self.peek(), Some(Tok::LBrace))
            || ["if", "while", "until", "for", "case"]
                .iter()
                .any(|kw| self.at_kw(kw));
        let ast = if compound {
            self.nested(Self::compound)?
        } else if let Some(name) = self.function_name() {
            self.skip_newlines();
            let starts_body = matches!(self.peek(), Some(Tok::LBrace))
                || ["if", "while", "until", "for", "case"]
                    .iter()
                    .any(|kw| self.at_kw(kw));
            if !starts_body {
                return Err(match self.peek() {
                    None => Syntax::Incomplete("function definition without a body"),
                    Some(_) => {
                        Syntax::Bad("a function body must be a compound command: name() { …; }")
                    }
                });
            }
            let body = self.nested(Self::compound)?;
            Ast::FuncDef {
                name,
                body: Box::new(body),
            }
        } else {
            return self.simple();
        };
        match self.peek() {
            Some(Tok::Pipe) => Err(Syntax::Bad("a compound command cannot feed a pipeline yet")),
            Some(Tok::Ampersand) => Err(Syntax::Bad(
                "a compound command cannot run in the background",
            )),
            Some(
                Tok::RedirectOut
                | Tok::RedirectAppend
                | Tok::RedirectIn
                | Tok::RedirectErr
                | Tok::RedirectErrAppend
                | Tok::ErrToOut
                | Tok::OutToErr
                | Tok::RedirectBoth
                | Tok::RedirectBothAppend
                | Tok::Heredoc(_)
                | Tok::HereBody(..),
            ) => Err(Syntax::Bad(
                "redirecting a compound command is not supported yet",
            )),
            _ => Ok(ast),
        }
    }

    /// `name()` or `name ()` at `pos`: consume it and return the name.
    fn function_name(&mut self) -> Option<String> {
        let Some(Tok::Word(word)) = self.peek() else {
            return None;
        };
        if !word.is_unquoted() {
            return None;
        }
        let (name, words) = match word.text.strip_suffix("()") {
            Some(name) => (name, 1),
            None => match self.tokens.get(self.pos + 1) {
                Some(Tok::Word(parens)) if parens.is_unquoted() && parens.text == "()" => {
                    (word.text.as_str(), 2)
                }
                _ => return None,
            },
        };
        let valid = name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.');
        if !valid {
            return None;
        }
        let name = String::from(name);
        self.pos += words;
        Some(name)
    }

    fn nested(&mut self, step: fn(&mut Self) -> Result<Ast, Syntax>) -> Result<Ast, Syntax> {
        if self.depth >= MAX_NESTING {
            return Err(Syntax::Bad("compound commands nested too deeply"));
        }
        self.depth += 1;
        let ast = step(self);
        self.depth -= 1;
        ast
    }

    fn compound(&mut self) -> Result<Ast, Syntax> {
        if self.peek() == Some(&Tok::LBrace) {
            self.pos += 1;
            self.braces += 1;
            let body = self.list()?;
            self.braces -= 1;
            return match self.peek() {
                Some(Tok::RBrace) => {
                    self.pos += 1;
                    Ok(body)
                }
                None => Err(Syntax::Incomplete("missing `}`")),
                Some(_) => Err(Syntax::Bad(self.unexpected())),
            };
        }
        if self.at_kw("if") {
            self.pos += 1;
            return self.if_rest();
        }
        if self.at_kw("while") || self.at_kw("until") {
            let until = self.at_kw("until");
            self.pos += 1;
            let cond = self.list()?;
            self.expect_kw("do", "missing `do`")?;
            let body = self.list()?;
            self.expect_kw("done", "missing `done`")?;
            let cond = if until {
                Ast::Not(Box::new(cond))
            } else {
                cond
            };
            return Ok(Ast::While {
                cond: Box::new(cond),
                body: Box::new(body),
            });
        }
        if self.at_kw("for") {
            return self.for_rest();
        }
        self.case_rest()
    }

    /// After `if` / `elif`: `COND then BODY [elif …|else BODY] fi`.
    fn if_rest(&mut self) -> Result<Ast, Syntax> {
        let cond = self.list()?;
        self.expect_kw("then", "missing `then`")?;
        let then_b = self.list()?;
        let else_b = if self.at_kw("elif") {
            self.pos += 1;
            return Ok(Ast::If {
                cond: Box::new(cond),
                then_b: Box::new(then_b),
                else_b: Some(Box::new(self.nested(Self::if_rest)?)),
            });
        } else if self.at_kw("else") {
            self.pos += 1;
            Some(Box::new(self.list()?))
        } else {
            None
        };
        self.expect_kw("fi", "missing `fi`")?;
        Ok(Ast::If {
            cond: Box::new(cond),
            then_b: Box::new(then_b),
            else_b,
        })
    }

    fn for_rest(&mut self) -> Result<Ast, Syntax> {
        self.pos += 1; // `for`
        let var = match self.peek() {
            Some(Tok::Word(word)) if word.is_unquoted() && is_name(&word.text) => word.text.clone(),
            None => return Err(Syntax::Incomplete("`for` without a variable")),
            Some(_) => return Err(Syntax::Bad("for: expected a variable name")),
        };
        self.pos += 1;
        self.skip_newlines();
        let words = if self.at_kw("in") {
            self.pos += 1;
            let mut words = Vec::new();
            loop {
                match self.peek() {
                    Some(Tok::Word(word)) => words.push(word.clone()),
                    Some(Tok::Semicolon | Tok::Newline) | None => break,
                    Some(_) => {
                        return Err(Syntax::Bad("for: unexpected operator in the word list"))
                    }
                }
                self.pos += 1;
            }
            words
        } else {
            // `for VAR; do` / `for VAR do`: the positional parameters.
            alloc::vec![Word::from_segments(alloc::vec![WordSegment {
                text: String::from("$@"),
                quote: QuoteStyle::Double,
            }])]
        };
        self.skip_separators();
        self.expect_kw("do", "missing `do`")?;
        let body = self.list()?;
        self.expect_kw("done", "missing `done`")?;
        Ok(Ast::For {
            var,
            words,
            body: Box::new(body),
        })
    }

    fn case_rest(&mut self) -> Result<Ast, Syntax> {
        self.pos += 1; // `case`
        let expr = match self.peek() {
            Some(Tok::Word(word)) => word.clone(),
            None => return Err(Syntax::Incomplete("`case` without a word")),
            Some(_) => return Err(Syntax::Bad("case: expected a word")),
        };
        self.pos += 1;
        self.skip_newlines();
        self.expect_kw("in", "case: missing `in`")?;
        let mut arms = Vec::new();
        loop {
            self.skip_separators();
            if self.at_kw("esac") {
                self.pos += 1;
                return Ok(Ast::Case { expr, arms });
            }
            let patterns = self.case_patterns()?;
            let body = self.list()?;
            arms.push((patterns, Box::new(body)));
            match self.peek() {
                Some(Tok::DoubleSemicolon) => self.pos += 1,
                _ if self.at_kw("esac") => {}
                None => return Err(Syntax::Incomplete("missing `esac`")),
                Some(_) => return Err(Syntax::Bad(self.unexpected())),
            }
        }
    }

    /// `[(]PAT[|PAT…])` — each pattern as glob text, quoted parts escaped.
    fn case_patterns(&mut self) -> Result<Vec<String>, Syntax> {
        let mut patterns = Vec::new();
        let mut first = true;
        loop {
            let word = match self.peek() {
                Some(Tok::Word(word)) => word.clone(),
                Some(Tok::Pipe) if !patterns.is_empty() => {
                    self.pos += 1;
                    continue;
                }
                None => return Err(Syntax::Incomplete("missing `esac`")),
                Some(_) => return Err(Syntax::Bad("case: expected a pattern")),
            };
            self.pos += 1;
            let mut segments = word.segments;
            if first && segments.len() == 1 && segments[0].quote == QuoteStyle::None {
                if segments[0].text == "(" {
                    first = false;
                    continue;
                }
                if let Some(rest) = segments[0].text.strip_prefix('(') {
                    segments[0].text = String::from(rest);
                }
            }
            first = false;
            let closes = matches!(segments.last(), Some(last) if last.quote == QuoteStyle::None && last.text.ends_with(')'));
            if let Some(last) = segments.last_mut().filter(|_| closes) {
                last.text.pop();
            }
            let mut pattern = String::new();
            for segment in &segments {
                if segment.quote == QuoteStyle::None {
                    pattern.push_str(&segment.text);
                } else {
                    crate::glob::escape(&segment.text, &mut pattern);
                }
            }
            if !(closes && pattern.is_empty() && !patterns.is_empty()) {
                patterns.push(pattern);
            }
            if closes {
                return Ok(patterns);
            }
        }
    }

    /// A simple command or pipeline up to the next separator, parsed by
    /// [`parse_pipeline`]. A `{`/`}` that is not a group is a literal word here.
    fn simple(&mut self) -> Result<Ast, Syntax> {
        let mut tokens = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Tok::Semicolon | Tok::Newline | Tok::And | Tok::Or | Tok::DoubleSemicolon => break,
                Tok::RBrace if self.braces > 0 => break,
                Tok::LBrace | Tok::RBrace => {
                    let text = if *tok == Tok::LBrace { "{" } else { "}" };
                    tokens.push(Tok::Word(Word::from_segments(alloc::vec![WordSegment {
                        text: String::from(text),
                        quote: QuoteStyle::None,
                    }])));
                }
                Tok::Pipe => {
                    tokens.push(Tok::Pipe);
                    self.pos += 1;
                    self.skip_newlines();
                    if self.peek().is_none() {
                        return Err(Syntax::Incomplete("empty pipeline stage"));
                    }
                    continue;
                }
                other => tokens.push(other.clone()),
            }
            self.pos += 1;
        }
        Ok(parse_pipeline(&tokens))
    }
}

/// A shell variable name: an ASCII letter or `_`, then letters, digits or `_`.
fn is_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Helper: returns true when a token is the keyword word `w`.
fn is_kw(tok: &Tok, w: &str) -> bool {
    matches!(tok, Tok::Word(word) if word.is_unquoted() && word.text == w)
}

/// One pipeline of simple commands (no `;`, `&&`, `||`), with an optional final `&`.
fn parse_pipeline(tokens: &[Tok]) -> Ast {
    // A background marker is only meaningful as the last token of the command.
    let background = tokens.last() == Some(&Tok::Ampersand);
    let body = if background {
        &tokens[..tokens.len() - 1]
    } else {
        tokens
    };
    if body.contains(&Tok::Ampersand) {
        return Ast::Invalid("`&` is only valid as the final token of a command");
    }

    let pipe_segs: Vec<&[Tok]> = split_on(body, |t| t == &Tok::Pipe);
    let mut cmds: Vec<Cmd> = pipe_segs.iter().map(|seg| parse_cmd(seg)).collect();
    if cmds.len() > 1 {
        // An empty stage (`a |`, `| a`) is a syntax error, never silently dropped.
        if cmds.iter().any(Cmd::is_empty) {
            return Ast::Invalid("empty pipeline stage");
        }
    } else {
        cmds.retain(|c| !c.is_empty());
    }
    if let Some(reason) = cmds.iter().find_map(|c| c.malformed) {
        return Ast::Invalid(reason);
    }

    if background {
        return match cmds.len() {
            0 => Ast::Empty,
            1 => Ast::Background(cmds.into_iter().next().unwrap_or_else(Cmd::new)),
            _ => Ast::BackgroundPipeline(cmds),
        };
    }
    match cmds.len() {
        0 => Ast::Empty,
        1 => Ast::Simple(cmds.into_iter().next().unwrap_or_else(Cmd::new)),
        _ => Ast::Pipeline(cmds),
    }
}

/// Parse one command segment (no `|`, `;` or `&`).
fn parse_cmd(tokens: &[Tok]) -> Cmd {
    const MISSING_TARGET: &str = "redirect operator without a target word";
    let mut cmd = Cmd::new();
    let mut iter = tokens.iter();

    while let Some(tok) = iter.next() {
        let redirect: fn(Word) -> Redirect = match tok {
            Tok::Word(w) => {
                cmd.argv.push(w.clone());
                continue;
            }
            Tok::ErrToOut => {
                cmd.redirects.push(Redirect::StderrToStdout);
                continue;
            }
            Tok::HereBody(text, expand) => {
                cmd.redirects.push(Redirect::Heredoc {
                    text: text.clone(),
                    expand: *expand,
                });
                continue;
            }
            Tok::Heredoc(_) => {
                cmd.malformed = Some(MISSING_TARGET);
                continue;
            }
            Tok::OutToErr => {
                cmd.redirects.push(Redirect::StdoutToStderr);
                continue;
            }
            Tok::RedirectBoth | Tok::RedirectBothAppend => {
                // `&> f` is `> f 2>&1`.
                match iter.next() {
                    Some(Tok::Word(path)) => {
                        cmd.redirects.push(if *tok == Tok::RedirectBoth {
                            Redirect::StdoutTo(path.clone())
                        } else {
                            Redirect::StdoutAppend(path.clone())
                        });
                        cmd.redirects.push(Redirect::StderrToStdout);
                    }
                    _ => cmd.malformed = Some(MISSING_TARGET),
                }
                continue;
            }
            Tok::RedirectOut => Redirect::StdoutTo,
            Tok::RedirectAppend => Redirect::StdoutAppend,
            Tok::RedirectIn => Redirect::StdinFrom,
            Tok::RedirectErr => Redirect::StderrTo,
            Tok::RedirectErrAppend => Redirect::StderrAppend,
            _ => continue,
        };
        match iter.next() {
            Some(Tok::Word(path)) => cmd.redirects.push(redirect(path.clone())),
            _ => cmd.malformed = Some(MISSING_TARGET),
        }
    }
    cmd
}

/// Split a token slice on positions where `pred` returns true.
fn split_on<F>(tokens: &[Tok], pred: F) -> Vec<&[Tok]>
where
    F: Fn(&Tok) -> bool,
{
    let mut result = Vec::new();
    let mut start = 0;
    for (i, tok) in tokens.iter().enumerate() {
        if pred(tok) {
            result.push(&tokens[start..i]);
            start = i + 1;
        }
    }
    result.push(&tokens[start..]);
    result
}

// ─── Tests (host-runnable) ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty() {
        assert!(matches!(parse(""), Ast::Empty));
        assert!(matches!(parse("   "), Ast::Empty));
    }

    #[test]
    fn parse_heredocs() {
        let here = |ast: &Ast| match ast {
            Ast::Simple(cmd) => cmd.redirects.clone(),
            other => panic!("expected Simple, got {other:?}"),
        };
        let text = |t: &str, expand| Redirect::Heredoc {
            text: String::from(t),
            expand,
        };
        assert_eq!(
            here(&parse("cat <<EOF\n$A b\n  c\nEOF")),
            [text("$A b\n  c\n", true)]
        );
        assert_eq!(
            here(&parse("cat <<'EOF' > /tmp/o\nx\nEOF")),
            [
                text("x\n", false),
                Redirect::StdoutTo(Word::new("/tmp/o".into(), QuoteStyle::None))
            ]
        );
        assert_eq!(
            here(&parse("cat <<-END\n\t\tx\n\tEND")),
            [text("x\n", true)]
        );
        // Lines after the body run next; an unclosed body runs to the end.
        match parse("cat <<E\nbody\nE\necho after") {
            Ast::Sequence(seq) => {
                assert_eq!(seq.len(), 2);
                assert_eq!(here(&seq[0]), [text("body\n", true)]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(here(&parse("cat <<E\nopen")), [text("open\n", true)]);
        assert!(matches!(parse("cat <<"), Ast::Invalid(_)));
        assert_eq!(
            heredoc_delimiters("cat <<A; cat <<-'B'"),
            [(String::from("A"), false), (String::from("B"), true)]
        );
        assert_eq!(
            group_lines("# c\ncat <<E\n# kept\n\nE\necho x\n"),
            [String::from("cat <<E\n# kept\n\nE"), String::from("echo x")]
        );
        // `<` alone is still an input redirect.
        assert!(matches!(
            here(&parse("cat < /f"))[..],
            [Redirect::StdinFrom(_)]
        ));
    }

    #[test]
    fn parse_simple() {
        if let Ast::Simple(cmd) = parse("ls /bin") {
            assert_eq!(cmd.argv[0], Word::new("ls".to_string(), QuoteStyle::None));
            assert_eq!(cmd.argv[1], Word::new("/bin".to_string(), QuoteStyle::None));
        } else {
            panic!("expected Simple");
        }
    }

    #[test]
    fn parse_pipeline() {
        if let Ast::Pipeline(cmds) = parse("cat /etc/hosts | grep 127") {
            assert_eq!(cmds.len(), 2);
            assert_eq!(cmds[0].argv[0].text, "cat");
            assert_eq!(cmds[1].argv[0].text, "grep");
        } else {
            panic!("expected Pipeline");
        }
    }

    #[test]
    fn parse_redirect_out() {
        if let Ast::Simple(cmd) = parse("echo hi > /tmp/a.txt") {
            assert_eq!(
                cmd.redirects,
                &[Redirect::StdoutTo(Word::new(
                    String::from("/tmp/a.txt"),
                    QuoteStyle::None
                ))]
            );
        } else {
            panic!("expected Simple with redirect");
        }
    }

    #[test]
    fn parse_redirect_append() {
        if let Ast::Simple(cmd) = parse("echo hi >> /tmp/log") {
            assert!(matches!(&cmd.redirects[0], Redirect::StdoutAppend(_)));
        } else {
            panic!("expected Simple with append redirect");
        }
    }

    #[test]
    fn parse_descriptor_redirects() {
        let redirects = |line: &str| match parse(line) {
            Ast::Simple(cmd) => cmd.redirects,
            other => panic!("{other:?}"),
        };
        assert!(matches!(
            redirects("make > log 2>&1").as_slice(),
            [Redirect::StdoutTo(_), Redirect::StderrToStdout]
        ));
        assert!(matches!(
            redirects("echo oops >&2").as_slice(),
            [Redirect::StdoutToStderr]
        ));
        assert!(matches!(
            redirects("echo oops 1>&2").as_slice(),
            [Redirect::StdoutToStderr]
        ));
        assert!(matches!(
            redirects("make &> log").as_slice(),
            [Redirect::StdoutTo(_), Redirect::StderrToStdout]
        ));
        assert!(matches!(
            redirects("make &>> log").as_slice(),
            [Redirect::StdoutAppend(_), Redirect::StderrToStdout]
        ));
        assert!(matches!(
            redirects("make 2>> err").as_slice(),
            [Redirect::StderrAppend(_)]
        ));
        assert!(matches!(
            redirects("cat 1> out").as_slice(),
            [Redirect::StdoutTo(_)]
        ));
        // Background `&` still parses, and a word ending in 1/2 is not a redirect.
        assert!(matches!(parse("sleep 1 &"), Ast::Background(_)));
        if let Ast::Simple(cmd) = parse("echo a2>f") {
            assert_eq!(cmd.argv[1].text, "a2");
        }
    }

    #[test]
    fn parse_background() {
        assert!(matches!(parse("sleep 10 &"), Ast::Background(_)));
    }

    #[test]
    fn parse_sequence() {
        assert!(matches!(parse("echo a ; echo b"), Ast::Sequence(_)));
    }

    #[test]
    fn parse_quote_metadata() {
        if let Ast::Simple(cmd) = parse("grep -e 'a b' \"$HOME\"") {
            assert_eq!(
                cmd.argv[2],
                Word::new("a b".to_string(), QuoteStyle::Single)
            );
            assert_eq!(
                cmd.argv[3],
                Word::new("$HOME".to_string(), QuoteStyle::Double)
            );
        } else {
            panic!("expected Simple");
        }
    }

    #[test]
    fn parse_mixed_quote_segments() {
        if let Ast::Simple(cmd) = parse("echo pre'$HOME' '$HOME'suffix") {
            assert_eq!(
                cmd.argv[1].segments,
                alloc::vec![
                    WordSegment {
                        text: "pre".to_string(),
                        quote: QuoteStyle::None,
                    },
                    WordSegment {
                        text: "$HOME".to_string(),
                        quote: QuoteStyle::Single,
                    },
                ]
            );
            assert_eq!(
                cmd.argv[2].segments,
                alloc::vec![
                    WordSegment {
                        text: "$HOME".to_string(),
                        quote: QuoteStyle::Single,
                    },
                    WordSegment {
                        text: "suffix".to_string(),
                        quote: QuoteStyle::None,
                    },
                ]
            );
        } else {
            panic!("expected Simple");
        }
    }

    #[test]
    fn backslash_escapes_quote_one_character() {
        let Ast::Simple(cmd) = parse("expr 6 \\* 7") else {
            panic!("expected Simple");
        };
        assert_eq!(cmd.argv[2].text, "*");
        assert_eq!(cmd.argv[2].quote, QuoteStyle::Single);
        // An escaped operator is a word, not an operator.
        let Ast::Simple(cmd) = parse("find . -exec rm {} \\; a\\|b \\> c\\ d") else {
            panic!("expected Simple");
        };
        let texts: Vec<&str> = cmd.argv.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(
            texts,
            ["find", ".", "-exec", "rm", "{}", ";", "a|b", ">", "c d"]
        );
        assert!(cmd.redirects.is_empty());
        // `\$` is never expanded; `\\` is one backslash; a trailing lone `\` stays.
        let Ast::Simple(cmd) = parse("echo \\$HOME a\\\\b") else {
            panic!("expected Simple");
        };
        assert_eq!(
            cmd.argv[1].segments,
            alloc::vec![
                WordSegment {
                    text: "$".to_string(),
                    quote: QuoteStyle::Single,
                },
                WordSegment {
                    text: "HOME".to_string(),
                    quote: QuoteStyle::None,
                },
            ]
        );
        assert_eq!(cmd.argv[2].text, "a\\b");
    }

    #[test]
    fn double_quotes_keep_unknown_backslashes() {
        let Ast::Simple(cmd) = parse(r#"printf "a\n\$x \"q\" \\ $y""#) else {
            panic!("expected Simple");
        };
        assert_eq!(cmd.argv[1].text, r#"a\n$x "q" \ $y"#);
        // The escaped `$` is a literal segment; `$y` stays expandable.
        let segments = &cmd.argv[1].segments;
        assert_eq!(segments[0].text, "a\\n");
        assert_eq!(segments[0].quote, QuoteStyle::Double);
        assert_eq!(segments[1].text, "$");
        assert_eq!(segments[1].quote, QuoteStyle::Single);
        assert_eq!(segments.last().unwrap().text, " $y");
        assert_eq!(segments.last().unwrap().quote, QuoteStyle::Double);
        // Single quotes keep backslashes as they are.
        let Ast::Simple(cmd) = parse(r"sed 's/a\/b/\n/'") else {
            panic!("expected Simple");
        };
        assert_eq!(cmd.argv[1].text, r"s/a\/b/\n/");
    }

    #[test]
    fn parse_empty_quoted_words() {
        if let Ast::Simple(cmd) = parse("echo \"\" ''") {
            assert_eq!(cmd.argv.len(), 3);
            assert_eq!(cmd.argv[1], Word::new(String::new(), QuoteStyle::Double));
            assert_eq!(cmd.argv[2], Word::new(String::new(), QuoteStyle::Single));
        } else {
            panic!("expected Simple");
        }
        if let Ast::Simple(cmd) = parse("grep \"\"") {
            assert_eq!(cmd.argv[1], Word::new(String::new(), QuoteStyle::Double));
        } else {
            panic!("expected Simple");
        }
    }
}

#[cfg(test)]
mod typed_syntax_tests {
    use super::*;

    #[test]
    fn background_marker_on_a_pipeline_is_kept_not_ignored() {
        assert!(matches!(
            parse("ps --records | take 1 &"),
            Ast::BackgroundPipeline(cmds) if cmds.len() == 2
        ));
        assert!(matches!(parse("sleep 1 &"), Ast::Background(_)));
    }

    #[test]
    fn misplaced_background_marker_is_invalid() {
        assert!(matches!(parse("a & b"), Ast::Invalid(_)));
        assert!(matches!(parse("a & | b"), Ast::Invalid(_)));
    }

    #[test]
    fn empty_pipeline_stage_is_invalid() {
        assert!(matches!(parse("ps --records |"), Ast::Invalid(_)));
        assert!(matches!(parse("| take 1"), Ast::Invalid(_)));
    }

    #[test]
    fn redirect_without_target_is_invalid() {
        assert!(matches!(parse("echo hi >"), Ast::Invalid(_)));
        assert!(matches!(parse("cat < | grep x"), Ast::Invalid(_)));
    }

    #[test]
    fn quoted_comparison_operators_stay_arguments() {
        let Ast::Pipeline(cmds) = parse("ps --records | where cpu_tenths '>' uint:0 | take 3")
        else {
            panic!("expected Pipeline");
        };
        assert_eq!(cmds.len(), 3);
        assert!(cmds[1].redirects.is_empty());
        assert_eq!(cmds[1].argv[2].text, ">");
        assert_eq!(cmds[1].argv[2].quote, QuoteStyle::Single);
    }

    #[test]
    fn single_quoted_json_literal_keeps_double_quotes() {
        let Ast::Pipeline(cmds) = parse("ps --records | where state == '\"running\"'") else {
            panic!("expected Pipeline");
        };
        assert_eq!(cmds[1].argv[3].text, "\"running\"");
    }

    #[test]
    fn unquoted_operator_remains_a_redirect() {
        let Ast::Pipeline(cmds) = parse("ps --records | where cpu_tenths > 0") else {
            panic!("expected Pipeline");
        };
        assert_eq!(cmds[1].argv.len(), 2);
        assert_eq!(cmds[1].redirects.len(), 1);
    }

    // ── P2.5: compound commands and scripts ──

    #[test]
    fn compound_commands_nest_across_lines() {
        let script = "f() {\n  for x in a b; do\n    if [ $x = a ]; then\n      echo A\n    elif true; then echo B; else echo C; fi\n  done\n}\nf\n";
        let Ast::Sequence(items) = parse(script) else {
            panic!("expected a sequence");
        };
        assert_eq!(items.len(), 2);
        let Ast::FuncDef { name, body } = &items[0] else {
            panic!("expected a function");
        };
        assert_eq!(name, "f");
        let Ast::For { var, words, body } = body.as_ref() else {
            panic!("expected for");
        };
        assert_eq!(var, "x");
        assert_eq!(words.len(), 2);
        let Ast::If {
            else_b: Some(elif), ..
        } = body.as_ref()
        else {
            panic!("expected if/elif");
        };
        assert!(matches!(
            elif.as_ref(),
            Ast::If {
                else_b: Some(_),
                ..
            }
        ));
        assert!(matches!(&items[1], Ast::Simple(cmd) if cmd.argv[0].text == "f"));
    }

    #[test]
    fn one_line_forms_and_keywords_as_arguments() {
        assert!(matches!(
            parse("while true; do break; done"),
            Ast::While { .. }
        ));
        assert!(matches!(
            parse("until false; do break; done"),
            Ast::While { cond, .. } if matches!(cond.as_ref(), Ast::Not(_))
        ));
        assert!(matches!(parse("{ echo a; echo b; }"), Ast::Sequence(_)));
        assert!(matches!(parse("! false"), Ast::Not(_)));
        // Keywords outside command position are plain words.
        let Ast::Simple(cmd) = parse("echo done if then fi") else {
            panic!("expected simple");
        };
        assert_eq!(cmd.argv.len(), 5);
        // Braces that are not a group stay literal.
        let Ast::Simple(cmd) = parse("echo {} a{b} }") else {
            panic!("expected simple");
        };
        let words: Vec<&str> = cmd.argv.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(words, ["echo", "{}", "a{b}", "}"]);
        assert!(matches!(
            parse("f() { echo x; }; f"),
            Ast::Sequence(items) if matches!(items[0], Ast::FuncDef { .. })
        ));
        assert!(matches!(parse("echo a # note"), Ast::Simple(cmd) if cmd.argv.len() == 2));
    }

    #[test]
    fn case_arms_take_glob_alternatives() {
        let Ast::Case { expr, arms } = parse(
            "case $1 in\n  *.rs|*.toml) echo rust ;;\n  \"*\") echo star ;;\n  (x) echo x\nesac",
        ) else {
            panic!("expected case");
        };
        assert_eq!(expr.text, "$1");
        assert_eq!(arms.len(), 3);
        assert_eq!(arms[0].0, ["*.rs", "*.toml"]);
        assert_eq!(arms[1].0, ["\\*"]);
        assert_eq!(arms[2].0, ["x"]);
    }

    #[test]
    fn unfinished_input_asks_for_more_and_bad_input_is_refused() {
        for open in [
            "if true; then",
            "for x in a b",
            "while true; do echo",
            "f() {",
            "echo a |",
            "true &&",
            "echo 'open",
            "echo a \\",
            "case x in",
        ] {
            assert!(needs_more(open), "{open}");
            assert!(matches!(parse(open), Ast::Invalid(_)), "{open}");
        }
        for done in ["if true; then echo; fi", "echo 'a\nb'", "echo a \\\nb"] {
            assert!(!needs_more(done), "{done}");
        }
        assert!(matches!(parse("echo 'a\nb'"), Ast::Simple(cmd) if cmd.argv[1].text == "a\nb"));
        assert!(matches!(parse("echo a \\\nb"), Ast::Simple(cmd) if cmd.argv.len() == 3));
        for bad in [
            "fi",
            "done",
            "if true; fi",
            "then",
            "{ echo a; } | cat",
            "if true; then :; fi &",
        ] {
            assert!(!needs_more(bad), "{bad}");
            assert!(matches!(parse(bad), Ast::Invalid(_)), "{bad}");
        }
    }

    #[test]
    fn group_lines_keeps_compound_units_whole() {
        assert_eq!(
            group_lines("# rc\nalias l=ls\nf() {\n  echo hi\n}\n\nif true; then\n  echo y\nfi\n"),
            [
                String::from("alias l=ls"),
                String::from("f() {\n  echo hi\n}"),
                String::from("if true; then\n  echo y\nfi"),
            ]
        );
    }
}
