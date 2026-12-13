//! Shell arithmetic for `$((…))` (P2.4): 64-bit signed integers, wrapping like bash.
//!
//! Operators, lowest precedence first: `||`, `&&`, `== !=`, `< <= > >=`, `+ -`,
//! `* / %`, unary `! - +`, then numbers (decimal or `0x` hex), variable names and
//! parentheses. A name reads a shell variable (unset or empty is 0); comparisons and
//! logic yield 0 or 1. `$VAR` and `$(…)` are expanded by the caller before evaluation.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Deepest parenthesis / unary nesting accepted (the evaluator recurses).
const MAX_DEPTH: usize = 64;

/// Evaluate `expr`, reading variables through `var`. `Err` carries a one-line reason.
pub fn eval(expr: &str, var: &dyn Fn(&str) -> Option<String>) -> Result<i64, String> {
    let tokens = lex(expr)?;
    if tokens.is_empty() {
        return Ok(0);
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
        var,
    };
    let value = parser.or()?;
    match parser.tokens.get(parser.pos) {
        None => Ok(value),
        Some(token) => Err(format!("syntax error near `{}`", token.text())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Num(i64),
    Name(String),
    Op(&'static str),
}

impl Tok {
    fn text(&self) -> String {
        match self {
            Tok::Num(n) => format!("{n}"),
            Tok::Name(name) => name.clone(),
            Tok::Op(op) => String::from(*op),
        }
    }
}

const OPS: [&str; 18] = [
    "||", "&&", "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "%", "!", "(", ")", "=", "~",
];

fn lex(expr: &str) -> Result<Vec<Tok>, String> {
    let bytes = expr.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            tokens.push(Tok::Num(number(&expr[start..i])?));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(Tok::Name(String::from(&expr[start..i])));
        } else {
            // Two-byte operators first; `=` and `~` alone are lexed only to be refused.
            let op = OPS
                .iter()
                .find(|op| expr[i..].starts_with(**op))
                .ok_or_else(|| format!("unexpected `{}`", &expr[i..i + 1]))?;
            if matches!(*op, "=" | "~") {
                return Err(format!("operator `{op}` is not supported"));
            }
            tokens.push(Tok::Op(op));
            i += op.len();
        }
    }
    Ok(tokens)
}

fn number(text: &str) -> Result<i64, String> {
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map(|v| v as i64),
        None => text.parse::<i64>(),
    };
    parsed.map_err(|_| format!("invalid number `{text}`"))
}

struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    depth: usize,
    var: &'a dyn Fn(&str) -> Option<String>,
}

impl Parser<'_> {
    fn eat(&mut self, ops: &[&'static str]) -> Option<&'static str> {
        match self.tokens.get(self.pos) {
            Some(Tok::Op(op)) if ops.contains(op) => {
                self.pos += 1;
                Some(op)
            }
            _ => None,
        }
    }

    fn or(&mut self) -> Result<i64, String> {
        let mut left = self.and()?;
        while self.eat(&["||"]).is_some() {
            let right = self.and()?;
            left = i64::from(left != 0 || right != 0);
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<i64, String> {
        let mut left = self.equality()?;
        while self.eat(&["&&"]).is_some() {
            let right = self.equality()?;
            left = i64::from(left != 0 && right != 0);
        }
        Ok(left)
    }

    fn equality(&mut self) -> Result<i64, String> {
        let mut left = self.relation()?;
        while let Some(op) = self.eat(&["==", "!="]) {
            let right = self.relation()?;
            left = i64::from((left == right) == (op == "=="));
        }
        Ok(left)
    }

    fn relation(&mut self) -> Result<i64, String> {
        let mut left = self.sum()?;
        while let Some(op) = self.eat(&["<=", ">=", "<", ">"]) {
            let right = self.sum()?;
            left = i64::from(match op {
                "<=" => left <= right,
                ">=" => left >= right,
                "<" => left < right,
                _ => left > right,
            });
        }
        Ok(left)
    }

    fn sum(&mut self) -> Result<i64, String> {
        let mut left = self.product()?;
        while let Some(op) = self.eat(&["+", "-"]) {
            let right = self.product()?;
            left = if op == "+" {
                left.wrapping_add(right)
            } else {
                left.wrapping_sub(right)
            };
        }
        Ok(left)
    }

    fn product(&mut self) -> Result<i64, String> {
        let mut left = self.unary()?;
        while let Some(op) = self.eat(&["*", "/", "%"]) {
            let right = self.unary()?;
            left = match op {
                "*" => left.wrapping_mul(right),
                _ if right == 0 => return Err(String::from("division by zero")),
                "/" => left.wrapping_div(right),
                _ => left.wrapping_rem(right),
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<i64, String> {
        if let Some(op) = self.eat(&["!", "-", "+"]) {
            let value = self.nested(Self::unary)?;
            return Ok(match op {
                "!" => i64::from(value == 0),
                "-" => value.wrapping_neg(),
                _ => value,
            });
        }
        self.primary()
    }

    fn nested(&mut self, step: fn(&mut Self) -> Result<i64, String>) -> Result<i64, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(String::from("expression nested too deeply"));
        }
        let value = step(self);
        self.depth -= 1;
        value
    }

    fn primary(&mut self) -> Result<i64, String> {
        let token = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        match token {
            Some(Tok::Num(n)) => Ok(n),
            Some(Tok::Name(name)) => {
                let value = (self.var)(&name).unwrap_or_default();
                let value = value.trim();
                if value.is_empty() {
                    Ok(0)
                } else {
                    number(value.strip_prefix('-').unwrap_or(value)).map(|n| {
                        if value.starts_with('-') {
                            n.wrapping_neg()
                        } else {
                            n
                        }
                    })
                }
            }
            Some(Tok::Op("(")) => {
                let value = self.nested(Self::or)?;
                if self.eat(&[")"]).is_none() {
                    return Err(String::from("missing `)`"));
                }
                Ok(value)
            }
            Some(other) => Err(format!("syntax error near `{}`", other.text())),
            None => Err(String::from("operand expected")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(expr: &str) -> Result<i64, String> {
        eval(expr, &|name| match name {
            "x" => Some(String::from("7")),
            "neg" => Some(String::from("-3")),
            "empty" => Some(String::new()),
            "word" => Some(String::from("abc")),
            _ => None,
        })
    }

    #[test]
    fn arithmetic_follows_shell_rules() {
        assert_eq!(run("1 + 2 * 3"), Ok(7));
        assert_eq!(run("(1 + 2) * 3"), Ok(9));
        assert_eq!(run("x * 2 - neg"), Ok(17));
        assert_eq!(run("unset + empty + 1"), Ok(1));
        assert_eq!(run("-7 / 2"), Ok(-3));
        assert_eq!(run("-7 % 2"), Ok(-1));
        assert_eq!(run("0x10 + 1"), Ok(17));
        assert_eq!(run("3 > 2 && 2 >= 2 && !0 && 1 != 2"), Ok(1));
        assert_eq!(run("1 < 0 || 0"), Ok(0));
        assert_eq!(run("1 == 1 == 1"), Ok(1));
        assert_eq!(run("--5"), Ok(5));
        assert_eq!(run(""), Ok(0));
        assert_eq!(run("9223372036854775807 + 1"), Ok(i64::MIN));
        assert_eq!(run("-9223372036854775807 - 1"), Ok(i64::MIN));
    }

    #[test]
    fn arithmetic_errors_are_reported() {
        assert_eq!(run("1 / 0"), Err(String::from("division by zero")));
        assert_eq!(run("1 % 0"), Err(String::from("division by zero")));
        assert!(run("1 +").is_err());
        assert!(run("(1").is_err());
        assert!(run("1 2").is_err());
        assert!(run("word + 1").is_err());
        assert!(run("x = 1").is_err());
        assert!(run("1 $ 2").is_err());
        assert!(run(&"(".repeat(100)).is_err());
        assert!(run(&"-".repeat(100)).is_err());
    }
}
