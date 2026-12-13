//! Pathname expansion (`*`, `?`, `[...]`) of unquoted words (CLI dev-parity P2.1).
//!
//! As in bash: a word with an unquoted glob character expands to the sorted paths that
//! match it, component by component through the VFS listing; a word that matches
//! nothing stays as typed (no `nullglob`). A leading `.` in a component is only matched
//! by a pattern that starts with `.`, and `/` is never matched by `*` or `?`. At most
//! [`MAX_MATCHES`] paths are produced; past it the word stays literal and the shell says
//! so once.
//!
//! Quoted characters reach the matcher escaped with `\`, so `"*.rs"` and `\*` are literal.

use alloc::string::String;
use alloc::vec::Vec;

/// Most paths one word expands to.
pub const MAX_MATCHES: usize = 4096;

/// Whether `pattern` (escaped form) has an unescaped glob character.
pub fn has_glob(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '*' | '?' | '[' => return true,
            _ => {}
        }
    }
    false
}

/// Escape glob characters (and `\`) of quoted text.
pub fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
}

/// `pattern` with escapes removed: the word as typed when nothing matched.
pub fn unescape(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Whether `name` (one path component) matches `pattern` (one component, escaped form).
pub fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    if n.first() == Some(&'.') && p.first() != Some(&'.') {
        return false;
    }
    match_from(&p, &n)
}

/// Whether the whole of `text` matches `pattern` with no path rules (`*` matches `/`
/// and a leading `.`): `${VAR%PAT}` and `case`.
pub fn matches_text(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = text.chars().collect();
    match_from(&p, &n)
}

fn match_from(p: &[char], n: &[char]) -> bool {
    // Iterative with one backtrack point for the last `*` (linear in practice).
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, ni));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    ni += 1;
                    continue;
                }
                '[' => {
                    if let Some((hit, next)) = class(p, pi, n[ni]) {
                        if hit {
                            pi = next;
                            ni += 1;
                            continue;
                        }
                    } else if n[ni] == '[' {
                        // An unterminated `[` is literal.
                        pi += 1;
                        ni += 1;
                        continue;
                    }
                }
                '\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == n[ni] {
                        pi += 2;
                        ni += 1;
                        continue;
                    }
                }
                c => {
                    if c == n[ni] {
                        pi += 1;
                        ni += 1;
                        continue;
                    }
                }
            }
        }
        match star {
            Some((spi, sni)) => {
                pi = spi + 1;
                ni = sni + 1;
                star = Some((spi, sni + 1));
            }
            None => return false,
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// A bracket class at `p[start] == '['` tested against `c`: `Some((matched, index after
/// the class))`, or `None` when the class is not terminated.
fn class(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut hit = false;
    let mut first = true;
    loop {
        let mut lo = *p.get(i)?;
        if lo == ']' && !first {
            return Some((hit != negate, i + 1));
        }
        first = false;
        if lo == '\\' {
            i += 1;
            lo = *p.get(i)?;
        }
        if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|hi| *hi != ']') {
            let mut j = i + 2;
            let mut hi = p[j];
            if hi == '\\' {
                j += 1;
                hi = *p.get(j)?;
            }
            if lo <= c && c <= hi {
                hit = true;
            }
            i = j + 1;
        } else {
            if lo == c {
                hit = true;
            }
            i += 1;
        }
    }
}

/// Outcome of expanding one word.
#[derive(Debug, PartialEq, Eq)]
pub enum Expansion {
    /// The sorted matching paths.
    Paths(Vec<String>),
    /// Nothing matched: the word as typed.
    Literal(String),
    /// More than [`MAX_MATCHES`] matched: the word as typed.
    TooMany(String),
}

/// A directory listing: `(name, is_dir)` per entry, `None` when it cannot be listed.
pub type Listing = Option<Vec<(String, bool)>>;

/// Expand `pattern` (escaped form, with an unescaped glob character) with `list(dir)`
/// giving the entries of a directory (`""` = the working directory).
pub fn expand(pattern: &str, list: &mut dyn FnMut(&str) -> Listing) -> Expansion {
    let absolute = pattern.starts_with('/');
    let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let trailing_slash = pattern.ends_with('/');
    // Each candidate: (path so far, is a directory).
    let mut current: Vec<(String, bool)> =
        alloc::vec![(String::from(if absolute { "/" } else { "" }), true)];
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let mut next: Vec<(String, bool)> = Vec::new();
        for (base, is_dir) in &current {
            if !is_dir {
                continue;
            }
            if !has_glob(part) {
                let name = unescape(part);
                let path = join(base, &name);
                if last && !trailing_slash {
                    // A final literal component exists only if its parent lists it.
                    if let Some(entries) = list(base) {
                        if let Some((_, dir)) = entries.iter().find(|(n, _)| *n == name) {
                            next.push((path, *dir));
                        }
                    }
                } else {
                    next.push((path, true));
                }
                continue;
            }
            let Some(mut entries) = list(base) else {
                continue;
            };
            entries.retain(|(name, _)| name != "." && name != "..");
            for (name, dir) in entries {
                if matches(part, &name) && (!last || !trailing_slash || dir) {
                    next.push((join(base, &name), dir));
                    if next.len() > MAX_MATCHES {
                        return Expansion::TooMany(unescape(pattern));
                    }
                }
            }
        }
        current = next;
        if current.is_empty() {
            return Expansion::Literal(unescape(pattern));
        }
    }
    let mut paths: Vec<String> = current
        .into_iter()
        .map(|(mut path, _)| {
            if trailing_slash {
                path.push('/');
            }
            path
        })
        .collect();
    paths.sort();
    paths.dedup();
    Expansion::Paths(paths)
}

fn join(base: &str, name: &str) -> String {
    let mut path = String::from(base);
    if !path.is_empty() && !path.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn component_matching() {
        assert!(matches("*.rs", "main.rs"));
        assert!(!matches("*.rs", "main.rsx"));
        assert!(matches("a?c", "abc"));
        assert!(!matches("a?c", "ac"));
        assert!(matches("[ab]*", "beta"));
        assert!(!matches("[!ab]*", "beta"));
        assert!(matches("[a-c]x", "bx"));
        assert!(matches("*", "x"));
        assert!(!matches("*", ".hidden"));
        assert!(matches(".*", ".hidden"));
        assert!(matches("\\*", "*"));
        assert!(!matches("\\*", "x"));
        assert!(matches("a*b*c", "aXbYbZc"));
        assert!(matches("[]]", "]"));
        assert!(matches("[", "["));
    }

    #[test]
    fn escape_and_detect() {
        let mut out = String::new();
        escape("*.rs", &mut out);
        assert_eq!(out, "\\*.rs");
        assert!(!has_glob(&out));
        assert!(has_glob("src/*.rs"));
        assert_eq!(unescape("\\*x"), "*x");
    }

    fn tree(dir: &str) -> Option<Vec<(String, bool)>> {
        let e = |n: &str, d: bool| (n.to_string(), d);
        match dir {
            "" => Some(alloc::vec![
                e("src", true),
                e("Cargo.toml", false),
                e(".git", true),
                e("b.rs", false),
                e("a.rs", false),
            ]),
            "src" => Some(alloc::vec![
                e("main.rs", false),
                e("lib.rs", false),
                e("x", true)
            ]),
            "/data" => Some(alloc::vec![e("p", true)]),
            "/data/p" => Some(alloc::vec![e("q.txt", false)]),
            _ => None,
        }
    }

    fn paths(p: &str) -> Expansion {
        expand(p, &mut tree)
    }

    #[test]
    fn expands_through_directories() {
        let v = |items: &[&str]| Expansion::Paths(items.iter().map(|s| s.to_string()).collect());
        assert_eq!(paths("*.rs"), v(&["a.rs", "b.rs"]));
        assert_eq!(paths("src/*.rs"), v(&["src/lib.rs", "src/main.rs"]));
        assert_eq!(paths("*/main.rs"), v(&["src/main.rs"]));
        assert_eq!(paths("/data/*/*.txt"), v(&["/data/p/q.txt"]));
        assert_eq!(paths("*/"), v(&["src/"]));
        assert_eq!(paths(".*"), v(&[".git"]));
        assert_eq!(paths("*.zig"), Expansion::Literal("*.zig".to_string()));
        assert_eq!(paths("nodir/*"), Expansion::Literal("nodir/*".to_string()));
    }
}
