// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Pure-Rust (`no_std + alloc`) predicate AST, deterministic boundary non-vacuity search
//! (`witness_sat`), and `WeakSpec` preflight warning detector.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractSpec {
    pub function: String,
    pub params: BTreeMap<String, String>,
    pub requires_expr: String,
    pub ensures_expr: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Int(i128),
    Bool(bool),
    Str(String),
}

impl Val {
    pub fn display_value(&self) -> String {
        match self {
            Self::Int(v) => format!("{v}"),
            Self::Bool(b) => String::from(if *b { "true" } else { "false" }),
            Self::Str(s) => format!("{s:?}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VacuityResult {
    pub function: String,
    pub satisfiable: bool,
    pub witness: Option<BTreeMap<String, Val>>,
    pub engine: String,
    pub reason: String,
    pub weak_spec_warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Int(i128),
    Bool(bool),
    Str(String),
    Var(String),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Implies,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Int(i128),
    Str(String),
    Ident(String),
    LParen,
    RParen,
    Comma,
    Implies,
    Or,
    And,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    BitNot,
    Shl,
    Shr,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, String> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < n {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'(' {
            out.push(Tok::LParen);
            i += 1;
        } else if b == b')' {
            out.push(Tok::RParen);
            i += 1;
        } else if b == b',' {
            out.push(Tok::Comma);
            i += 1;
        } else if b == b'+' {
            out.push(Tok::Plus);
            i += 1;
        } else if b == b'-' {
            out.push(Tok::Minus);
            i += 1;
        } else if b == b'*' {
            out.push(Tok::Star);
            i += 1;
        } else if b == b'/' {
            if i + 1 < n && bytes[i + 1] == b'/' {
                i += 2;
            } else {
                i += 1;
            }
            out.push(Tok::Slash);
        } else if b == b'%' {
            out.push(Tok::Percent);
            i += 1;
        } else if b == b'~' {
            out.push(Tok::BitNot);
            i += 1;
        } else if b == b'^' {
            out.push(Tok::BitXor);
            i += 1;
        } else if b == b'&' {
            if i + 1 < n && bytes[i + 1] == b'&' {
                out.push(Tok::And);
                i += 2;
            } else {
                out.push(Tok::BitAnd);
                i += 1;
            }
        } else if b == b'|' {
            if i + 1 < n && bytes[i + 1] == b'|' {
                out.push(Tok::Or);
                i += 2;
            } else {
                out.push(Tok::BitOr);
                i += 1;
            }
        } else if b == b'=' {
            if i + 2 < n && bytes[i + 1] == b'=' && bytes[i + 2] == b'>' {
                out.push(Tok::Implies);
                i += 3;
            } else if i + 1 < n && bytes[i + 1] == b'=' {
                out.push(Tok::Eq);
                i += 2;
            } else {
                return Err(String::from("unexpected '=' in contract predicate"));
            }
        } else if b == b'!' {
            if i + 1 < n && bytes[i + 1] == b'=' {
                out.push(Tok::Ne);
                i += 2;
            } else {
                out.push(Tok::Not);
                i += 1;
            }
        } else if b == b'<' {
            if i + 1 < n && bytes[i + 1] == b'=' {
                out.push(Tok::Le);
                i += 2;
            } else if i + 1 < n && bytes[i + 1] == b'<' {
                out.push(Tok::Shl);
                i += 2;
            } else {
                out.push(Tok::Lt);
                i += 1;
            }
        } else if b == b'>' {
            if i + 1 < n && bytes[i + 1] == b'=' {
                out.push(Tok::Ge);
                i += 2;
            } else if i + 1 < n && bytes[i + 1] == b'>' {
                out.push(Tok::Shr);
                i += 2;
            } else {
                out.push(Tok::Gt);
                i += 1;
            }
        } else if b == b'"' || b == b'\'' {
            let q = b;
            i += 1;
            let mut s = String::new();
            while i < n && bytes[i] != q {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 1;
                    match bytes[i] {
                        b'n' => s.push('\n'),
                        b't' => s.push('\t'),
                        b'r' => s.push('\r'),
                        other => s.push(other as char),
                    }
                    i += 1;
                } else {
                    let ch = input[i..].chars().next().unwrap();
                    s.push(ch);
                    i += ch.len_utf8();
                }
            }
            if i >= n {
                return Err(String::from("unterminated string literal in predicate"));
            }
            i += 1;
            out.push(Tok::Str(s));
        } else if b.is_ascii_digit() {
            let start = i;
            if b == b'0' && i + 1 < n && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                let hex_start = i;
                while i < n && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                let cleaned: String = input[hex_start..i].chars().filter(|&c| c != '_').collect();
                let v = i128::from_str_radix(&cleaned, 16)
                    .map_err(|_| String::from("invalid hex integer in predicate"))?;
                out.push(Tok::Int(v));
            } else {
                while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                let cleaned: String = input[start..i].chars().filter(|&c| c != '_').collect();
                let v = cleaned
                    .parse::<i128>()
                    .map_err(|_| String::from("invalid integer in predicate"))?;
                // Skip optional BigInt suffix `n`
                if i < n && bytes[i] == b'n' {
                    i += 1;
                }
                out.push(Tok::Int(v));
            }
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &input[start..i];
            match ident {
                "and" => out.push(Tok::And),
                "or" => out.push(Tok::Or),
                "not" => out.push(Tok::Not),
                _ => out.push(Tok::Ident(String::from(ident))),
            }
        } else {
            return Err(format!("unexpected character '{}' in predicate", b as char));
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_implies(&mut self) -> Result<Expr, String> {
        let lhs = self.parse_or()?;
        if matches!(self.peek(), Some(Tok::Implies)) {
            self.next();
            let rhs = self.parse_implies()?;
            return Ok(Expr::Binary(
                BinaryOp::Implies,
                Box::new(lhs),
                Box::new(rhs),
            ));
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Tok::Or)) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = Expr::Binary(BinaryOp::Or, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_not()?;
        while matches!(self.peek(), Some(Tok::And)) {
            self.next();
            let rhs = self.parse_not()?;
            lhs = Expr::Binary(BinaryOp::And, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        if matches!(self.peek(), Some(Tok::Not)) {
            self.next();
            let inner = self.parse_not()?;
            return Ok(Expr::Unary(UnaryOp::Not, Box::new(inner)));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<Expr, String> {
        let mut cur = self.parse_bitor()?;
        let mut conjuncts = Vec::new();
        while let Some(op) = match self.peek() {
            Some(Tok::Eq) => Some(BinaryOp::Eq),
            Some(Tok::Ne) => Some(BinaryOp::Ne),
            Some(Tok::Lt) => Some(BinaryOp::Lt),
            Some(Tok::Le) => Some(BinaryOp::Le),
            Some(Tok::Gt) => Some(BinaryOp::Gt),
            Some(Tok::Ge) => Some(BinaryOp::Ge),
            _ => None,
        } {
            self.next();
            let rhs = self.parse_bitor()?;
            conjuncts.push(Expr::Binary(
                op,
                Box::new(cur.clone()),
                Box::new(rhs.clone()),
            ));
            cur = rhs;
        }
        if conjuncts.is_empty() {
            Ok(cur)
        } else {
            let mut iter = conjuncts.into_iter();
            let mut acc = iter.next().unwrap();
            for c in iter {
                acc = Expr::Binary(BinaryOp::And, Box::new(acc), Box::new(c));
            }
            Ok(acc)
        }
    }

    fn parse_bitor(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_bitxor()?;
        while matches!(self.peek(), Some(Tok::BitOr)) {
            self.next();
            let rhs = self.parse_bitxor()?;
            lhs = Expr::Binary(BinaryOp::BitOr, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_bitand()?;
        while matches!(self.peek(), Some(Tok::BitXor)) {
            self.next();
            let rhs = self.parse_bitand()?;
            lhs = Expr::Binary(BinaryOp::BitXor, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_shift()?;
        while matches!(self.peek(), Some(Tok::BitAnd)) {
            self.next();
            let rhs = self.parse_shift()?;
            lhs = Expr::Binary(BinaryOp::BitAnd, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_add()?;
        while let Some(op) = match self.peek() {
            Some(Tok::Shl) => Some(BinaryOp::Shl),
            Some(Tok::Shr) => Some(BinaryOp::Shr),
            _ => None,
        } {
            self.next();
            let rhs = self.parse_add()?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_mul()?;
        while let Some(op) = match self.peek() {
            Some(Tok::Plus) => Some(BinaryOp::Add),
            Some(Tok::Minus) => Some(BinaryOp::Sub),
            _ => None,
        } {
            self.next();
            let rhs = self.parse_mul()?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_unary()?;
        while let Some(op) = match self.peek() {
            Some(Tok::Star) => Some(BinaryOp::Mul),
            Some(Tok::Slash) => Some(BinaryOp::Div),
            Some(Tok::Percent) => Some(BinaryOp::Mod),
            _ => None,
        } {
            self.next();
            let rhs = self.parse_unary()?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(Tok::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Tok::Minus) => {
                self.next();
                Ok(Expr::Unary(UnaryOp::Neg, Box::new(self.parse_unary()?)))
            }
            Some(Tok::BitNot) => {
                self.next();
                Ok(Expr::Unary(UnaryOp::BitNot, Box::new(self.parse_unary()?)))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Int(v)) => Ok(Expr::Int(v)),
            Some(Tok::Str(s)) => Ok(Expr::Str(s)),
            Some(Tok::Ident(name)) => {
                if name == "true" || name == "True" {
                    return Ok(Expr::Bool(true));
                }
                if name == "false" || name == "False" {
                    return Ok(Expr::Bool(false));
                }
                if matches!(self.peek(), Some(Tok::LParen)) {
                    if !matches!(name.as_str(), "len" | "abs" | "min" | "max") {
                        return Err(format!("disallowed call in contract predicate: {name}"));
                    }
                    self.next();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        loop {
                            args.push(self.parse_implies()?);
                            if matches!(self.peek(), Some(Tok::Comma)) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.next(), Some(Tok::RParen)) {
                        return Err(String::from("expected ')' after call arguments"));
                    }
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(Tok::LParen) => {
                let inner = self.parse_implies()?;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    return Err(String::from("expected closing ')' in predicate"));
                }
                Ok(inner)
            }
            other => Err(format!("unexpected token in predicate: {other:?}")),
        }
    }
}

/// Parse a contract predicate into a safe `Expr` AST.
pub fn parse_predicate(expr: &str) -> Result<Expr, String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Ok(Expr::Bool(true));
    }
    let toks = tokenize(trimmed)?;
    let mut parser = Parser { toks, pos: 0 };
    let ast = parser.parse_implies()?;
    if parser.pos != parser.toks.len() {
        return Err(String::from("trailing tokens in contract predicate"));
    }
    Ok(ast)
}

pub fn eval_expr(expr: &Expr, env: &BTreeMap<String, Val>) -> Result<Val, String> {
    match expr {
        Expr::Int(v) => Ok(Val::Int(*v)),
        Expr::Bool(b) => Ok(Val::Bool(*b)),
        Expr::Str(s) => Ok(Val::Str(s.clone())),
        Expr::Var(name) => env
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown variable '{name}'")),
        Expr::Unary(op, inner) => {
            let v = eval_expr(inner, env)?;
            match (op, v) {
                (UnaryOp::Not, Val::Bool(b)) => Ok(Val::Bool(!b)),
                (UnaryOp::Neg, Val::Int(i)) => Ok(Val::Int(i.wrapping_neg())),
                (UnaryOp::BitNot, Val::Int(i)) => Ok(Val::Int(!i)),
                _ => Err(String::from("type mismatch in unary operation")),
            }
        }
        Expr::Binary(op, l, r) => match op {
            BinaryOp::Implies => {
                let Val::Bool(lv) = eval_expr(l, env)? else {
                    return Err(String::from("implies lhs must be bool"));
                };
                if !lv {
                    return Ok(Val::Bool(true));
                }
                let Val::Bool(rv) = eval_expr(r, env)? else {
                    return Err(String::from("implies rhs must be bool"));
                };
                Ok(Val::Bool(rv))
            }
            BinaryOp::And => {
                let Val::Bool(lv) = eval_expr(l, env)? else {
                    return Err(String::from("and lhs must be bool"));
                };
                if !lv {
                    return Ok(Val::Bool(false));
                }
                let Val::Bool(rv) = eval_expr(r, env)? else {
                    return Err(String::from("and rhs must be bool"));
                };
                Ok(Val::Bool(rv))
            }
            BinaryOp::Or => {
                let Val::Bool(lv) = eval_expr(l, env)? else {
                    return Err(String::from("or lhs must be bool"));
                };
                if lv {
                    return Ok(Val::Bool(true));
                }
                let Val::Bool(rv) = eval_expr(r, env)? else {
                    return Err(String::from("or rhs must be bool"));
                };
                Ok(Val::Bool(rv))
            }
            BinaryOp::Eq => Ok(Val::Bool(eval_expr(l, env)? == eval_expr(r, env)?)),
            BinaryOp::Ne => Ok(Val::Bool(eval_expr(l, env)? != eval_expr(r, env)?)),
            _ => {
                let (Val::Int(a), Val::Int(b)) = (eval_expr(l, env)?, eval_expr(r, env)?) else {
                    return Err(String::from("integer operands required"));
                };
                match op {
                    BinaryOp::Lt => Ok(Val::Bool(a < b)),
                    BinaryOp::Le => Ok(Val::Bool(a <= b)),
                    BinaryOp::Gt => Ok(Val::Bool(a > b)),
                    BinaryOp::Ge => Ok(Val::Bool(a >= b)),
                    BinaryOp::Add => Ok(Val::Int(a.saturating_add(b))),
                    BinaryOp::Sub => Ok(Val::Int(a.saturating_sub(b))),
                    BinaryOp::Mul => Ok(Val::Int(a.saturating_mul(b))),
                    BinaryOp::Div => {
                        if b == 0 {
                            Err(String::from("division by zero"))
                        } else {
                            Ok(Val::Int(a / b))
                        }
                    }
                    BinaryOp::Mod => {
                        if b == 0 {
                            Err(String::from("modulo by zero"))
                        } else {
                            Ok(Val::Int(a % b))
                        }
                    }
                    BinaryOp::BitAnd => Ok(Val::Int(a & b)),
                    BinaryOp::BitOr => Ok(Val::Int(a | b)),
                    BinaryOp::BitXor => Ok(Val::Int(a ^ b)),
                    BinaryOp::Shl => {
                        let sh = u32::try_from(b).map_err(|_| String::from("bad shift"))?;
                        if sh >= 128 {
                            Err(String::from("shift overflow"))
                        } else {
                            Ok(Val::Int(a.wrapping_shl(sh)))
                        }
                    }
                    BinaryOp::Shr => {
                        let sh = u32::try_from(b).map_err(|_| String::from("bad shift"))?;
                        if sh >= 128 {
                            Err(String::from("shift overflow"))
                        } else {
                            Ok(Val::Int(a.wrapping_shr(sh)))
                        }
                    }
                    _ => unreachable!(),
                }
            }
        },
        Expr::Call(name, args) => match name.as_str() {
            "len" if args.len() == 1 => match eval_expr(&args[0], env)? {
                Val::Str(s) => Ok(Val::Int(s.len() as i128)),
                _ => Err(String::from("len() requires string")),
            },
            "abs" if args.len() == 1 => match eval_expr(&args[0], env)? {
                Val::Int(i) => Ok(Val::Int(i.abs())),
                _ => Err(String::from("abs() requires integer")),
            },
            "min" if args.len() == 2 => {
                match (eval_expr(&args[0], env)?, eval_expr(&args[1], env)?) {
                    (Val::Int(a), Val::Int(b)) => Ok(Val::Int(a.min(b))),
                    _ => Err(String::from("min() requires two integers")),
                }
            }
            "max" if args.len() == 2 => {
                match (eval_expr(&args[0], env)?, eval_expr(&args[1], env)?) {
                    (Val::Int(a), Val::Int(b)) => Ok(Val::Int(a.max(b))),
                    _ => Err(String::from("max() requires two integers")),
                }
            }
            _ => Err(format!("invalid builtin call: {name}")),
        },
    }
}

pub fn type_bounds(type_name: &str) -> Option<(i128, i128)> {
    match type_name.trim().to_ascii_lowercase().as_str() {
        "u8" => Some((0, u8::MAX as i128)),
        "u16" => Some((0, u16::MAX as i128)),
        "u32" => Some((0, u32::MAX as i128)),
        "u64" | "usize" | "nat" => Some((0, u64::MAX as i128)),
        "i8" => Some((i8::MIN as i128, i8::MAX as i128)),
        "i16" => Some((i16::MIN as i128, i16::MAX as i128)),
        "i32" => Some((i32::MIN as i128, i32::MAX as i128)),
        "i64" | "isize" | "int" | "bigint" => Some((i64::MIN as i128, i64::MAX as i128)),
        "safeint53" => Some((-(1i128 << 53) + 1, (1i128 << 53) - 1)),
        _ => None,
    }
}

fn collect_int_consts(expr: &Expr, set: &mut BTreeSet<i128>) {
    match expr {
        Expr::Int(v) => {
            set.insert(v.saturating_sub(1));
            set.insert(*v);
            set.insert(v.saturating_add(1));
        }
        Expr::Unary(UnaryOp::Neg, inner) => {
            if let Expr::Int(v) = inner.as_ref() {
                let neg = -*v;
                set.insert(neg.saturating_sub(1));
                set.insert(neg);
                set.insert(neg.saturating_add(1));
            } else {
                collect_int_consts(inner, set);
            }
        }
        Expr::Unary(_, inner) => collect_int_consts(inner, set),
        Expr::Binary(_, l, r) => {
            collect_int_consts(l, set);
            collect_int_consts(r, set);
        }
        Expr::Call(_, args) => {
            for a in args {
                collect_int_consts(a, set);
            }
        }
        _ => {}
    }
}

fn candidate_domain(type_name: &str, consts: &BTreeSet<i128>) -> Result<Vec<Val>, String> {
    let t = type_name.trim().to_ascii_lowercase();
    if t == "bool" || t == "boolean" {
        return Ok(vec![Val::Bool(false), Val::Bool(true)]);
    }
    if matches!(t.as_str(), "str" | "&str" | "string") {
        return Ok(vec![
            Val::Str(String::new()),
            Val::Str(String::from("a")),
            Val::Str(String::from("/data/hypha")),
            Val::Str(String::from("/data/hypha/src/main.rs")),
            Val::Str(String::from("/bin/cellbox")),
        ]);
    }
    if let Some((lo, hi)) = type_bounds(&t) {
        let mut set = consts.clone();
        if lo < 0 {
            for extra in [-10, -2, -1] {
                set.insert(extra);
            }
        }
        let mut vals: Vec<Val> = set
            .into_iter()
            .filter(|&v| v >= lo && v <= hi)
            .take(28)
            .map(Val::Int)
            .collect();
        if vals.is_empty() {
            vals.push(Val::Int(lo.max(0)));
        }
        return Ok(vals);
    }
    Err(format!(
        "unsupported parameter type in contract: {type_name}"
    ))
}

/// Check for trivial postconditions (`ensures true`, or a constant return satisfying `ensures`
/// across sampled satisfying inputs).
pub fn check_weak_spec_ast(
    ensures_expr: &str,
    witnesses: &[BTreeMap<String, Val>],
) -> Option<String> {
    let trimmed = ensures_expr.trim();
    if trimmed.is_empty() || matches!(trimmed, "true" | "True") {
        return Some(String::from(
            "WeakSpecWarning: ensures clause is trivially true",
        ));
    }
    let Ok(ast) = parse_predicate(trimmed) else {
        return None;
    };
    if witnesses.is_empty() {
        return None;
    }
    let trivial_consts = [
        Val::Int(0),
        Val::Int(1),
        Val::Int(-1),
        Val::Bool(false),
        Val::Bool(true),
    ];
    for c in &trivial_consts {
        let mut all_sat = true;
        let mut evaluated = 0usize;
        for w in witnesses {
            let mut env = w.clone();
            env.insert(String::from("result"), c.clone());
            match eval_expr(&ast, &env) {
                Ok(Val::Bool(true)) => evaluated += 1,
                _ => {
                    all_sat = false;
                    break;
                }
            }
        }
        if all_sat && evaluated > 0 {
            return Some(format!(
                "WeakSpecWarning: trivial constant result={} satisfies ensures across all {} sampled inputs",
                c.display_value(),
                evaluated
            ));
        }
    }
    None
}

/// Verify `exists params, spec.requires_expr(params) == true` via deterministic boundary search
/// (up to 50,000 combinations) and run `WeakSpec` preflight checks on `spec.ensures_expr`.
pub fn check_contract_non_vacuous(spec: &ContractSpec) -> Result<VacuityResult, String> {
    let req_ast = parse_predicate(&spec.requires_expr)?;
    let mut consts = BTreeSet::new();
    for base in [0, 1, 2, 8, 16, 32, 64, 192, 255, 256, 4096] {
        consts.insert(base);
    }
    collect_int_consts(&req_ast, &mut consts);

    if spec.params.is_empty() {
        let empty = BTreeMap::new();
        let ok = matches!(eval_expr(&req_ast, &empty), Ok(Val::Bool(true)));
        let weak = if ok {
            check_weak_spec_ast(&spec.ensures_expr, core::slice::from_ref(&empty))
        } else {
            None
        };
        return Ok(VacuityResult {
            function: spec.function.clone(),
            satisfiable: ok,
            witness: if ok { Some(empty) } else { None },
            engine: String::from("ast-boundary-search"),
            reason: String::from(if ok {
                "constant precondition True"
            } else {
                "constant precondition False (vacuous)"
            }),
            weak_spec_warning: weak,
        });
    }

    let param_names: Vec<String> = spec.params.keys().cloned().collect();
    let mut domains = Vec::with_capacity(param_names.len());
    for name in &param_names {
        domains.push(candidate_domain(&spec.params[name], &consts)?);
    }

    let mut indices = vec![0usize; domains.len()];
    let mut checked = 0usize;
    let max_combinations = 50_000usize;
    let mut witnesses: Vec<BTreeMap<String, Val>> = Vec::new();

    loop {
        checked += 1;
        if checked > max_combinations {
            break;
        }
        let mut env = BTreeMap::new();
        for (idx, name) in param_names.iter().enumerate() {
            env.insert(name.clone(), domains[idx][indices[idx]].clone());
        }
        if matches!(eval_expr(&req_ast, &env), Ok(Val::Bool(true))) {
            witnesses.push(env);
            if witnesses.len() >= 8 {
                break;
            }
        }
        // Advance odometer
        let mut carry = true;
        for pos in (0..domains.len()).rev() {
            indices[pos] += 1;
            if indices[pos] < domains[pos].len() {
                carry = false;
                break;
            }
            indices[pos] = 0;
        }
        if carry {
            break;
        }
    }

    if let Some(first) = witnesses.first().cloned() {
        let weak = check_weak_spec_ast(&spec.ensures_expr, &witnesses);
        Ok(VacuityResult {
            function: spec.function.clone(),
            satisfiable: true,
            witness: Some(first),
            engine: String::from("ast-boundary-search"),
            reason: format!("SAT witness found after {checked} boundary evaluations"),
            weak_spec_warning: weak,
        })
    } else {
        Ok(VacuityResult {
            function: spec.function.clone(),
            satisfiable: false,
            witness: None,
            engine: String::from("ast-boundary-search"),
            reason: format!(
                "no satisfying input found across {checked} boundary combinations (vacuous)"
            ),
            weak_spec_warning: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_vacuity_distinguishes_sat_unsat_and_weak_spec() {
        let mut params = BTreeMap::new();
        params.insert(String::from("a"), String::from("u64"));
        params.insert(String::from("b"), String::from("u64"));

        let sat = ContractSpec {
            function: String::from("add_ok"),
            params: params.clone(),
            requires_expr: String::from("a <= 100 && b <= 100"),
            ensures_expr: String::from("result == a + b"),
        };
        let r = check_contract_non_vacuous(&sat).unwrap();
        assert!(r.satisfiable);
        assert!(r.weak_spec_warning.is_none());

        let weak = ContractSpec {
            function: String::from("weak_fn"),
            params: params.clone(),
            requires_expr: String::from("a <= 100 && b <= 100"),
            ensures_expr: String::from("result >= 0"),
        };
        let rw = check_contract_non_vacuous(&weak).unwrap();
        assert!(rw.satisfiable);
        assert!(rw.weak_spec_warning.is_some());

        let unsat = ContractSpec {
            function: String::from("vacuous_fn"),
            params,
            requires_expr: String::from("a > 10 && a < 5"),
            ensures_expr: String::from("result == 0"),
        };
        let ru = check_contract_non_vacuous(&unsat).unwrap();
        assert!(!ru.satisfiable);
    }
}
