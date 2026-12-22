//! Safe recursive-descent PanelMate expression parser and evaluator (strictly no eval).
//!
//! Supports:
//! - Allen-Bradley PLC-5 / SLC 500 tags (`N7:10`, `B3:0/1`, `B3/7`, `F8:2`, `T4:0.ACC`, `I:1/0`)
//!   with optional logical PLC alias prefixes (`PLC2.B3/6`, `AUX.F8:4`)
//! - Arithmetic (`+`, `-`, `*`, `/`, `//`, `%`, `MOD`), bitwise (`&`, `|`, `^`, `<<`, `>>`, `~`),
//!   comparisons (`=`, `==`, `<>`, `!=`, `<`, `<=`, `>`, `>=` with chaining),
//!   boolean logic (`AND`, `OR`, `NOT`), unary (`+`, `-`, `~`, `NOT`)
//! - Whitelisted helpers: `BIT(word, idx)`, `BITS(word, lo, hi)`, `ABS`, `MIN`, `MAX`, `ROUND`, `INT`, `FLOAT`

use std::collections::{BTreeMap, HashSet};

use crate::converter::schema::StateCondition;
use crate::json::JsonValue;

#[derive(Debug, Clone, PartialEq)]
pub enum EvalVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl EvalVal {
    pub fn to_json(&self) -> JsonValue {
        match self {
            EvalVal::Null => JsonValue::Null,
            EvalVal::Bool(b) => JsonValue::Bool(*b),
            EvalVal::Int(i) => JsonValue::Int(*i),
            EvalVal::Float(f) => JsonValue::Float(*f),
            EvalVal::Str(s) => JsonValue::String(s.clone()),
        }
    }

    pub fn from_json(v: &JsonValue) -> Self {
        match v {
            JsonValue::Null => EvalVal::Null,
            JsonValue::Bool(b) => EvalVal::Bool(*b),
            JsonValue::Int(i) => EvalVal::Int(*i),
            JsonValue::Float(f) => EvalVal::Float(*f),
            JsonValue::String(s) => EvalVal::Str(s.clone()),
            _ => EvalVal::Int(0),
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            EvalVal::Null => false,
            EvalVal::Bool(b) => *b,
            EvalVal::Int(i) => *i != 0,
            EvalVal::Float(f) => *f != 0.0 && !f.is_nan(),
            EvalVal::Str(s) => !s.is_empty(),
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            EvalVal::Int(i) => *i,
            EvalVal::Float(f) => *f as i64,
            EvalVal::Bool(b) => if *b { 1 } else { 0 },
            EvalVal::Str(s) => s.trim().parse::<i64>().unwrap_or(0),
            EvalVal::Null => 0,
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            EvalVal::Float(f) => *f,
            EvalVal::Int(i) => *i as f64,
            EvalVal::Bool(b) => if *b { 1.0 } else { 0.0 },
            EvalVal::Str(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            EvalVal::Null => 0.0,
        }
    }

    fn is_float(&self) -> bool {
        matches!(self, EvalVal::Float(_))
    }
}

/// Check whether a token starting at `bytes[start..]` is a canonical Allen-Bradley PLC address,
/// returning the end byte index if matched.
///
/// Matches:
/// - `[ALIAS.]<N|B|F|S|T|C|R><digits>:<digits>[/<digits>|.<FIELD>]`
/// - `[ALIAS.]<N|B|F|S|T|C|R><digits>/<digits>` (shorthand binary e.g. `B3/7`)
/// - `[ALIAS.]<I|O>[digits]:<digits>[.<digits>][/<digits>]`
pub fn match_plc_tag_at(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    // Word boundary check before start
    if start > 0 && is_ident_char(bytes[start - 1]) {
        return None;
    }

    let pos = start;
    // Try optional alias prefix: `[A-Za-z][A-Za-z0-9_]*\.`
    if bytes[pos].is_ascii_alphabetic() {
        let mut p = pos + 1;
        while p < bytes.len() && is_ident_char(bytes[p]) {
            p += 1;
        }
        if p < bytes.len() && bytes[p] == b'.' {
            if let Some(end) = match_core_ab_addr(bytes, p + 1) {
                if end == bytes.len() || !is_ident_char(bytes[end]) {
                    return Some(end);
                }
            }
        }
    }

    // Without alias prefix
    if let Some(end) = match_core_ab_addr(bytes, pos) {
        if end == bytes.len() || !is_ident_char(bytes[end]) {
            return Some(end);
        }
    }
    None
}

fn match_core_ab_addr(bytes: &[u8], start: usize) -> Option<usize> {
    if start >= bytes.len() {
        return None;
    }
    let ch = bytes[start].to_ascii_uppercase();
    match ch {
        b'N' | b'B' | b'F' | b'S' | b'T' | b'C' | b'R' => {
            let mut p = start + 1;
            let d0 = p;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                p += 1;
            }
            if p == d0 || p >= bytes.len() {
                return None;
            }
            if bytes[p] == b':' {
                p += 1;
                let d1 = p;
                while p < bytes.len() && bytes[p].is_ascii_digit() {
                    p += 1;
                }
                if p == d1 {
                    return None;
                }
                // Optional `/bit` or `.FIELD`
                if p < bytes.len() && bytes[p] == b'/' {
                    let slash_start = p;
                    p += 1;
                    let d2 = p;
                    while p < bytes.len() && bytes[p].is_ascii_digit() {
                        p += 1;
                    }
                    if p == d2 {
                        p = slash_start;
                    }
                } else if p < bytes.len() && bytes[p] == b'.' {
                    let dot_start = p;
                    let rest = &bytes[p + 1..];
                    let fields: &[&[u8]] = &[b"ACC", b"PRE", b"EN", b"TT", b"DN", b"CU", b"CD", b"OV", b"UN"];
                    let mut matched_len = 0usize;
                    for f in fields {
                        if rest.len() >= f.len()
                            && rest[..f.len()].eq_ignore_ascii_case(f)
                            && (rest.len() == f.len() || !is_ident_char(rest[f.len()]))
                        {
                            matched_len = f.len();
                            break;
                        }
                    }
                    if matched_len > 0 {
                        p = dot_start + 1 + matched_len;
                    }
                }
                Some(p)
            } else if bytes[p] == b'/' {
                p += 1;
                let d1 = p;
                while p < bytes.len() && bytes[p].is_ascii_digit() {
                    p += 1;
                }
                if p == d1 {
                    None
                } else {
                    Some(p)
                }
            } else {
                None
            }
        }
        b'I' | b'O' => {
            let mut p = start + 1;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                p += 1;
            }
            if p >= bytes.len() || bytes[p] != b':' {
                return None;
            }
            p += 1;
            let d1 = p;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                p += 1;
            }
            if p == d1 {
                return None;
            }
            if p < bytes.len() && bytes[p] == b'.' {
                let dot = p;
                p += 1;
                let d2 = p;
                while p < bytes.len() && bytes[p].is_ascii_digit() {
                    p += 1;
                }
                if p == d2 {
                    p = dot;
                }
            }
            if p < bytes.len() && bytes[p] == b'/' {
                let slash = p;
                p += 1;
                let d3 = p;
                while p < bytes.len() && bytes[p].is_ascii_digit() {
                    p += 1;
                }
                if p == d3 {
                    p = slash;
                }
            }
            Some(p)
        }
        _ => None,
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Extract unique canonical uppercase PLC addresses from an expression (order-preserved),
/// ignoring anything inside single- or double-quoted string literals.
pub fn extract_tags(expression: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    let bytes = expression.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if let Some(end) = match_plc_tag_at(expression, i) {
            let norm = expression[i..end].to_uppercase();
            if seen.insert(norm.clone()) {
                ordered.push(norm);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    ordered
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    Tag(String),
    Ident(String),
    LParen,
    RParen,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    FloorDiv,
    Percent,
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Shl,
    Shr,
    Eq,
    Neq,
    Lt,
    LtE,
    Gt,
    GtE,
    And,
    Or,
    Not,
}

fn tokenize(expr: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            let q = b;
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            if i >= bytes.len() {
                return Err("Unterminated string literal".to_string());
            }
            tokens.push(Token::Str(expr[start..i].to_string()));
            i += 1;
            continue;
        }
        if let Some(end) = match_plc_tag_at(expr, i) {
            tokens.push(Token::Tag(expr[i..end].to_uppercase()));
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let mut is_float = false;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                is_float = true;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let slice = &expr[start..i];
            if is_float {
                let f = slice.parse::<f64>().map_err(|_| format!("Invalid float '{}'", slice))?;
                tokens.push(Token::Float(f));
            } else {
                let n = slice.parse::<i64>().map_err(|_| format!("Invalid int '{}'", slice))?;
                tokens.push(Token::Int(n));
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            let word = expr[start..i].to_uppercase();
            match word.as_str() {
                "AND" => tokens.push(Token::And),
                "OR" => tokens.push(Token::Or),
                "NOT" => tokens.push(Token::Not),
                "TRUE" => tokens.push(Token::Bool(true)),
                "FALSE" => tokens.push(Token::Bool(false)),
                "NONE" | "NULL" => tokens.push(Token::Null),
                "MOD" => tokens.push(Token::Percent),
                _ => tokens.push(Token::Ident(word)),
            }
            continue;
        }
        // Operators
        let two = if i + 1 < bytes.len() { &expr[i..i + 2] } else { "" };
        match two {
            "==" => { tokens.push(Token::Eq); i += 2; continue; }
            "!=" | "<>" => { tokens.push(Token::Neq); i += 2; continue; }
            "<=" => { tokens.push(Token::LtE); i += 2; continue; }
            ">=" => { tokens.push(Token::GtE); i += 2; continue; }
            "//" => { tokens.push(Token::FloorDiv); i += 2; continue; }
            "<<" => { tokens.push(Token::Shl); i += 2; continue; }
            ">>" => { tokens.push(Token::Shr); i += 2; continue; }
            "&&" => { tokens.push(Token::And); i += 2; continue; }
            "||" => { tokens.push(Token::Or); i += 2; continue; }
            _ => {}
        }
        match b {
            b'(' => tokens.push(Token::LParen),
            b')' => tokens.push(Token::RParen),
            b',' => tokens.push(Token::Comma),
            b'+' => tokens.push(Token::Plus),
            b'-' => tokens.push(Token::Minus),
            b'*' => tokens.push(Token::Star),
            b'/' => tokens.push(Token::Slash),
            b'%' => tokens.push(Token::Percent),
            b'&' => tokens.push(Token::BitAnd),
            b'|' => tokens.push(Token::BitOr),
            b'^' => tokens.push(Token::BitXor),
            b'~' => tokens.push(Token::BitNot),
            b'!' => tokens.push(Token::Not),
            b'=' => tokens.push(Token::Eq),
            b'<' => tokens.push(Token::Lt),
            b'>' => tokens.push(Token::Gt),
            _ => return Err(format!("Unexpected character '{}' in expression", b as char)),
        }
        i += 1;
    }
    Ok(tokens)
}

fn lookup_tag_value(tag: &str, tag_values: &BTreeMap<String, JsonValue>) -> EvalVal {
    if let Some(v) = tag_values.get(tag) {
        return EvalVal::from_json(v);
    }
    let upper = tag.to_uppercase();
    if let Some(v) = tag_values.get(&upper) {
        return EvalVal::from_json(v);
    }
    // Bit fallback: e.g. `N7:25/2` extracted from word `N7:25`
    if let Some((base, bit_str)) = upper.rsplit_once('/') {
        if let Ok(bit_idx) = bit_str.parse::<u32>() {
            if bit_idx < 32 {
                if let Some(v) = tag_values.get(base) {
                    if let Some(word) = v.as_i64() {
                        return EvalVal::Int((word >> bit_idx) & 1);
                    }
                }
            }
        }
    }
    EvalVal::Int(0)
}

struct ExprParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    tags: &'a BTreeMap<String, JsonValue>,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_or(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = EvalVal::Bool(left.as_bool() || right.as_bool());
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_not()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.next();
            let right = self.parse_not()?;
            left = EvalVal::Bool(left.as_bool() && right.as_bool());
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<EvalVal, String> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            let v = self.parse_not()?;
            return Ok(EvalVal::Bool(!v.as_bool()));
        }
        self.parse_compare()
    }

    fn parse_compare(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_bitor()?;
        let mut is_cmp = false;
        let mut overall = true;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Eq | Token::Neq | Token::Lt | Token::LtE | Token::Gt | Token::GtE => {
                    is_cmp = true;
                    self.next();
                    let right = self.parse_bitor()?;
                    let ok = eval_cmp(&op, &left, &right);
                    overall = overall && ok;
                    left = right;
                }
                _ => break,
            }
        }
        if is_cmp {
            Ok(EvalVal::Bool(overall))
        } else {
            Ok(left)
        }
    }

    fn parse_bitor(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_bitxor()?;
        while matches!(self.peek(), Some(Token::BitOr)) {
            self.next();
            let right = self.parse_bitxor()?;
            left = EvalVal::Int(left.as_i64() | right.as_i64());
        }
        Ok(left)
    }

    fn parse_bitxor(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_bitand()?;
        while matches!(self.peek(), Some(Token::BitXor)) {
            self.next();
            let right = self.parse_bitand()?;
            left = EvalVal::Int(left.as_i64() ^ right.as_i64());
        }
        Ok(left)
    }

    fn parse_bitand(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_shift()?;
        while matches!(self.peek(), Some(Token::BitAnd)) {
            self.next();
            let right = self.parse_shift()?;
            left = EvalVal::Int(left.as_i64() & right.as_i64());
        }
        Ok(left)
    }

    fn parse_shift(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_add()?;
        while let Some(op @ (Token::Shl | Token::Shr)) = self.peek().cloned() {
            self.next();
            let right = self.parse_add()?;
            let s = (right.as_i64().clamp(0, 63)) as u32;
            left = match op {
                Token::Shl => EvalVal::Int(left.as_i64().wrapping_shl(s)),
                Token::Shr => EvalVal::Int(left.as_i64().wrapping_shr(s)),
                _ => unreachable!(),
            };
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_mul()?;
        while let Some(op @ (Token::Plus | Token::Minus)) = self.peek().cloned() {
            self.next();
            let right = self.parse_mul()?;
            left = if left.is_float() || right.is_float() {
                match op {
                    Token::Plus => EvalVal::Float(left.as_f64() + right.as_f64()),
                    Token::Minus => EvalVal::Float(left.as_f64() - right.as_f64()),
                    _ => unreachable!(),
                }
            } else {
                match op {
                    Token::Plus => EvalVal::Int(left.as_i64().saturating_add(right.as_i64())),
                    Token::Minus => EvalVal::Int(left.as_i64().saturating_sub(right.as_i64())),
                    _ => unreachable!(),
                }
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<EvalVal, String> {
        let mut left = self.parse_unary()?;
        while let Some(op @ (Token::Star | Token::Slash | Token::FloorDiv | Token::Percent)) =
            self.peek().cloned()
        {
            self.next();
            let right = self.parse_unary()?;
            left = match op {
                Token::Star => {
                    if left.is_float() || right.is_float() {
                        EvalVal::Float(left.as_f64() * right.as_f64())
                    } else {
                        EvalVal::Int(left.as_i64().saturating_mul(right.as_i64()))
                    }
                }
                Token::Slash => {
                    let denom = right.as_f64();
                    if denom == 0.0 {
                        EvalVal::Float(0.0)
                    } else {
                        EvalVal::Float(left.as_f64() / denom)
                    }
                }
                Token::FloorDiv => {
                    let denom = right.as_i64();
                    if denom == 0 {
                        EvalVal::Int(0)
                    } else {
                        EvalVal::Int(left.as_i64().div_euclid(denom))
                    }
                }
                Token::Percent => {
                    let denom = right.as_i64();
                    if denom == 0 {
                        EvalVal::Int(0)
                    } else {
                        EvalVal::Int(left.as_i64() % denom)
                    }
                }
                _ => unreachable!(),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<EvalVal, String> {
        match self.peek().cloned() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                let v = self.parse_unary()?;
                Ok(if v.is_float() {
                    EvalVal::Float(-v.as_f64())
                } else {
                    EvalVal::Int(-v.as_i64())
                })
            }
            Some(Token::BitNot) => {
                self.next();
                let v = self.parse_unary()?;
                // In PanelMate Power Pro expressions, `~[bit]` is logical negation
                // (e.g. `~[S,B81/7]` for "NOT HOMED", `[S,B220:2/4]&~[S,B220:2/1]`).
                // Returning 1/0 works for both standalone boolean checks and `&`/`|` combinations.
                Ok(EvalVal::Int(if v.as_bool() { 0 } else { 1 }))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<EvalVal, String> {
        match self.next().cloned() {
            Some(Token::Int(i)) => Ok(EvalVal::Int(i)),
            Some(Token::Float(f)) => Ok(EvalVal::Float(f)),
            Some(Token::Bool(b)) => Ok(EvalVal::Bool(b)),
            Some(Token::Null) => Ok(EvalVal::Null),
            Some(Token::Str(s)) => Ok(EvalVal::Str(s)),
            Some(Token::Tag(tag)) => Ok(lookup_tag_value(&tag, self.tags)),
            Some(Token::LParen) => {
                let inner = self.parse_or()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err("Expected ')'".to_string());
                }
                Ok(inner)
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next(); // '('
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            args.push(self.parse_or()?);
                            match self.peek() {
                                Some(Token::Comma) => {
                                    self.next();
                                }
                                Some(Token::RParen) => break,
                                _ => return Err("Expected ',' or ')' in function call".to_string()),
                            }
                        }
                    }
                    self.next(); // ')'
                    eval_builtin(&name, &args)
                } else {
                    Err(format!("Unknown or disallowed identifier '{}'", name))
                }
            }
            other => Err(format!("Unexpected token {:?} in expression", other)),
        }
    }
}

fn eval_cmp(op: &Token, left: &EvalVal, right: &EvalVal) -> bool {
    if let (EvalVal::Str(a), EvalVal::Str(b)) = (left, right) {
        return match op {
            Token::Eq => a == b,
            Token::Neq => a != b,
            Token::Lt => a < b,
            Token::LtE => a <= b,
            Token::Gt => a > b,
            Token::GtE => a >= b,
            _ => false,
        };
    }
    let a = left.as_f64();
    let b = right.as_f64();
    match op {
        Token::Eq => (a - b).abs() < 1e-12,
        Token::Neq => (a - b).abs() >= 1e-12,
        Token::Lt => a < b,
        Token::LtE => a <= b,
        Token::Gt => a > b,
        Token::GtE => a >= b,
        _ => false,
    }
}

fn eval_builtin(name: &str, args: &[EvalVal]) -> Result<EvalVal, String> {
    match name {
        "BIT" => {
            if args.len() != 2 {
                return Err("BIT() requires 2 arguments".to_string());
            }
            let idx = args[1].as_i64();
            if !(0..=31).contains(&idx) {
                return Err(format!("BIT index out of range (0..31): {}", idx));
            }
            Ok(EvalVal::Int((args[0].as_i64() >> idx) & 1))
        }
        "BITS" => {
            if args.len() != 3 {
                return Err("BITS() requires 3 arguments".to_string());
            }
            let lo = args[1].as_i64();
            let hi = args[2].as_i64();
            if !(0..=31).contains(&lo) || !(lo..=31).contains(&hi) {
                return Err(format!("BITS range invalid: {}..{}", lo, hi));
            }
            let width = (hi - lo + 1) as u32;
            let mask = if width >= 64 { !0i64 } else { (1i64 << width) - 1 };
            Ok(EvalVal::Int((args[0].as_i64() >> lo) & mask))
        }
        "ABS" => {
            if args.len() != 1 {
                return Err("ABS() requires 1 argument".to_string());
            }
            if args[0].is_float() {
                Ok(EvalVal::Float(args[0].as_f64().abs()))
            } else {
                Ok(EvalVal::Int(args[0].as_i64().abs()))
            }
        }
        "MIN" => {
            if args.is_empty() {
                return Err("MIN() requires at least 1 argument".to_string());
            }
            let mut m = args[0].as_f64();
            let mut any_float = args[0].is_float();
            for a in &args[1..] {
                any_float |= a.is_float();
                m = m.min(a.as_f64());
            }
            Ok(if any_float { EvalVal::Float(m) } else { EvalVal::Int(m as i64) })
        }
        "MAX" => {
            if args.is_empty() {
                return Err("MAX() requires at least 1 argument".to_string());
            }
            let mut m = args[0].as_f64();
            let mut any_float = args[0].is_float();
            for a in &args[1..] {
                any_float |= a.is_float();
                m = m.max(a.as_f64());
            }
            Ok(if any_float { EvalVal::Float(m) } else { EvalVal::Int(m as i64) })
        }
        "ROUND" => {
            if args.is_empty() || args.len() > 2 {
                return Err("ROUND() requires 1 or 2 arguments".to_string());
            }
            let v = args[0].as_f64();
            if args.len() == 2 {
                let d = args[1].as_i64().clamp(0, 10) as i32;
                let factor = 10f64.powi(d);
                Ok(EvalVal::Float((v * factor).round() / factor))
            } else {
                Ok(EvalVal::Int(v.round() as i64))
            }
        }
        "INT" => {
            if args.len() != 1 {
                return Err("INT() requires 1 argument".to_string());
            }
            Ok(EvalVal::Int(args[0].as_i64()))
        }
        "FLOAT" => {
            if args.len() != 1 {
                return Err("FLOAT() requires 1 argument".to_string());
            }
            Ok(EvalVal::Float(args[0].as_f64()))
        }
        _ => Err(format!("Function '{}' is not whitelisted", name)),
    }
}

/// Safely evaluate a PanelMate expression against current PLC tag values.
pub fn evaluate_expression(
    expression: &str,
    tag_values: &BTreeMap<String, JsonValue>,
) -> Result<EvalVal, String> {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return Err("Empty expression".to_string());
    }
    if trimmed.len() > 1024 {
        return Err("Expression exceeds maximum length".to_string());
    }
    let tokens = tokenize(trimmed)?;
    let mut parser = ExprParser {
        tokens: &tokens,
        pos: 0,
        tags: tag_values,
    };
    let res = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(format!("Unexpected trailing token {:?}", parser.tokens[parser.pos]));
    }
    Ok(res)
}

/// Evaluate ordered PanelMate states with top-to-bottom first-match priority.
pub fn evaluate_states(
    states: &[StateCondition],
    tag_values: &BTreeMap<String, JsonValue>,
    messages: &BTreeMap<String, String>,
) -> Option<JsonValue> {
    for (idx, st) in states.iter().enumerate() {
        let matched = evaluate_expression(&st.expression, tag_values)
            .map(|v| v.as_bool())
            .unwrap_or(false);
        if matched {
            let label = if !st.label.is_empty() {
                st.label.clone()
            } else if let Some(ref mid) = st.message_id {
                messages.get(mid).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            return Some(JsonValue::from_pairs([
                ("index", JsonValue::Int(idx as i64)),
                ("label", JsonValue::String(label)),
                ("fg", JsonValue::String(st.fg.clone())),
                ("bg", JsonValue::String(st.bg.clone())),
                ("blink", JsonValue::Bool(st.blink)),
                ("expression", JsonValue::String(st.expression.clone())),
            ]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_standard_shorthand_and_aliased_tags() {
        let tags = extract_tags("B3/7 = 1 AND PLC2.F8:4 > 12.5 AND N7:24 / 100 <> 0");
        assert_eq!(tags, vec!["B3/7", "PLC2.F8:4", "N7:24"]);
    }

    #[test]
    fn evaluates_expressions_and_helpers_safely() {
        let mut vals = BTreeMap::new();
        vals.insert("N7:10".to_string(), JsonValue::Int(125));
        vals.insert("B3:0".to_string(), JsonValue::Int(0b0101_0010));
        vals.insert("PLC2.F8:4".to_string(), JsonValue::Float(10.5));

        assert_eq!(
            evaluate_expression("N7:10 / 10", &vals).unwrap(),
            EvalVal::Float(12.5)
        );
        assert_eq!(
            evaluate_expression("BIT(B3:0, 4) = 1 AND B3:0/1 = 1", &vals).unwrap(),
            EvalVal::Bool(true)
        );
        assert_eq!(
            evaluate_expression("PLC2.F8:4 >= 10 AND PLC2.F8:4 < 20", &vals).unwrap(),
            EvalVal::Bool(true)
        );
        // Reject unknown functions / arbitrary code
        assert!(evaluate_expression("SYSTEM('rm -rf /')", &vals).is_err());
    }

    #[test]
    fn evaluates_panelmate_tilde_negation() {
        let mut vals = BTreeMap::new();
        vals.insert("S.B81:0/7".to_string(), JsonValue::Int(1));
        vals.insert("S.B220:2/4".to_string(), JsonValue::Int(1));
        vals.insert("S.B220:2/1".to_string(), JsonValue::Int(0));

        // When HOMED bit is 1, ~[S,B81/7] ("NOT HOMED") must be false (0), not -2 (truthy)
        assert!(!evaluate_expression("~S.B81:0/7", &vals).unwrap().as_bool());
        assert!(evaluate_expression("S.B81:0/7", &vals).unwrap().as_bool());

        // Compound `[S,B220:2/4] & ~[S,B220:2/1]` must be true when /4=1 and /1=0
        assert!(evaluate_expression("S.B220:2/4 & ~S.B220:2/1", &vals)
            .unwrap()
            .as_bool());

        vals.insert("S.B81:0/7".to_string(), JsonValue::Int(0));
        vals.insert("S.B220:2/1".to_string(), JsonValue::Int(1));
        assert!(evaluate_expression("~S.B81:0/7", &vals).unwrap().as_bool());
        assert!(!evaluate_expression("S.B220:2/4 & ~S.B220:2/1", &vals)
            .unwrap()
            .as_bool());
    }
}
