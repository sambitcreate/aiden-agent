//! AUM `{...}` expression and action parser (`renderer/shared/aiden-ui/expression.ts`).

use crate::aiden_ui::types::{AidenUiActionV1, AidenUiExprV1};

/// `AIDEN_UI_FUNCTIONS`.
pub const AIDEN_UI_FUNCTIONS: [&str; 8] = ["fmt", "len", "sum", "max", "min", "round", "filter", "sort"];
/// `AIDEN_UI_BINARY_OPERATORS`.
pub const AIDEN_UI_BINARY_OPERATORS: [&str; 9] = ["||", "&&", "==", "!=", "<", "<=", ">", ">=", "+"];
const ACTIONS: [&str; 6] = ["sendPrompt", "setState", "openUrl", "copy", "compose", "run"];
const MAX_SOURCE_CHARS: usize = 16_384;

/// `AIDEN_UI_NAME`: `/^[A-Za-z_][A-Za-z0-9_]*$/u`.
pub fn is_aiden_ui_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else { return false };
    (first.is_ascii_alphabetic() || first == b'_') && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

#[derive(Debug, Clone)]
enum Token {
    Num(f64),
    Str(String),
    Ident(String),
    Var(String),
    Punct(&'static str),
}

const PUNCTUATION: [&str; 28] = [
    "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "=>", "<", ">", "+", "-", "!", "?", ":", ".", ",", "(", ")", "[",
    "]", "{", "}", "=", "*", "/", "%",
];

fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < source.len() {
        let ch = source[index..].chars().next().ok_or_else(|| "Unexpected end".to_owned())?;
        if ch.is_whitespace() {
            index += ch.len_utf8();
            continue;
        }
        if ch == '"' || ch == '\'' {
            let mut value = String::new();
            let mut cursor = index + 1;
            let mut closed = false;
            while cursor < source.len() {
                let inner = source[cursor..].chars().next().ok_or_else(|| "Unterminated string".to_owned())?;
                if inner == '\\' && cursor + 1 < source.len() {
                    let next = source[cursor + 1..].chars().next().ok_or_else(|| "Unterminated string".to_owned())?;
                    match next {
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        other => value.push(other),
                    }
                    cursor += 1 + next.len_utf8();
                    continue;
                }
                if inner == ch {
                    closed = true;
                    break;
                }
                value.push(inner);
                cursor += inner.len_utf8();
            }
            if !closed {
                return Err("Unterminated string".to_owned());
            }
            tokens.push(Token::Str(value));
            index = cursor + 1;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)) {
            let mut end = index;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end < bytes.len() && bytes[end] == b'.' {
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
            if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
                let save = end;
                end += 1;
                if end < bytes.len() && matches!(bytes[end], b'+' | b'-') {
                    end += 1;
                }
                let exp_start = end;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end == exp_start {
                    end = save;
                }
            }
            let num = source[index..end].parse::<f64>().map_err(|_| "Invalid number".to_owned())?;
            tokens.push(Token::Num(num));
            index = end;
            continue;
        }
        if ch == '$' {
            let start = index + 1;
            let mut end = start;
            if end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'_') {
                end += 1;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                    end += 1;
                }
            }
            if end == start {
                return Err("Expected a name after $".to_owned());
            }
            tokens.push(Token::Var(source[start..end].to_owned()));
            index = end;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut end = index + 1;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            tokens.push(Token::Ident(source[index..end].to_owned()));
            index = end;
            continue;
        }
        let Some(&punct) = PUNCTUATION.iter().find(|p| source[index..].starts_with(**p)) else {
            return Err(format!("Unexpected \"{ch}\""));
        };
        tokens.push(Token::Punct(punct));
        index += punct.len();
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index)
    }

    fn is_punct(&self, value: &str) -> bool {
        matches!(self.peek(), Some(Token::Punct(p)) if *p == value)
    }

    fn expect(&mut self, value: &str) -> Result<(), String> {
        if !self.is_punct(value) {
            return Err(format!("Expected \"{value}\""));
        }
        self.index += 1;
        Ok(())
    }

    fn done(&self) -> bool {
        self.index >= self.tokens.len()
    }

    fn action(&mut self) -> Result<Option<AidenUiActionV1>, String> {
        let Some(Token::Ident(name)) = self.peek().cloned() else { return Ok(None) };
        if !ACTIONS.contains(&name.as_str()) {
            return Ok(None);
        }
        if !matches!(self.tokens.get(self.index + 1), Some(Token::Punct("("))) {
            return Ok(None);
        }
        self.index += 2;
        let args = self.args()?;
        let act = match name.as_str() {
            "sendPrompt" => {
                if args.len() != 1 {
                    return Err("sendPrompt takes one argument".to_owned());
                }
                AidenUiActionV1::Send { text: args.into_iter().next().ok_or_else(|| "missing arg".to_owned())? }
            }
            "copy" => {
                if args.len() != 1 {
                    return Err("copy takes one argument".to_owned());
                }
                AidenUiActionV1::Copy { text: args.into_iter().next().ok_or_else(|| "missing arg".to_owned())? }
            }
            "openUrl" => {
                if args.len() != 1 {
                    return Err("openUrl takes one argument".to_owned());
                }
                AidenUiActionV1::Open { url: args.into_iter().next().ok_or_else(|| "missing arg".to_owned())? }
            }
            "compose" => {
                if args.len() != 1 {
                    return Err("compose takes one argument".to_owned());
                }
                AidenUiActionV1::Compose { text: args.into_iter().next().ok_or_else(|| "missing arg".to_owned())? }
            }
            "run" => {
                let mut iter = args.into_iter();
                let Some(AidenUiExprV1::Lit { v: serde_json::Value::String(act_name) }) = iter.next() else {
                    return Err(r#"run needs the action name first: run("merge", $pr.number)"#.to_owned());
                };
                if act_name.is_empty() {
                    return Err(r#"run needs the action name first: run("merge", $pr.number)"#.to_owned());
                }
                AidenUiActionV1::Run { name: act_name, a: iter.collect() }
            }
            _ => {
                if args.len() != 2 {
                    return Err(r#"setState needs a string key and a value: setState("key", value)"#.to_owned());
                }
                let mut iter = args.into_iter();
                let Some(AidenUiExprV1::Lit { v: serde_json::Value::String(key) }) = iter.next() else {
                    return Err(r#"setState needs a string key and a value: setState("key", value)"#.to_owned());
                };
                if key.is_empty() {
                    return Err(r#"setState needs a string key and a value: setState("key", value)"#.to_owned());
                }
                let value = iter.next().ok_or_else(|| "missing value".to_owned())?;
                AidenUiActionV1::Set { key, value }
            }
        };
        Ok(Some(act))
    }

    fn expression(&mut self) -> Result<AidenUiExprV1, String> {
        let test = self.binary(0)?;
        if !self.is_punct("?") {
            return Ok(test);
        }
        self.index += 1;
        let then = self.expression()?;
        self.expect(":")?;
        let otherwise = self.expression()?;
        Ok(AidenUiExprV1::If { test: Box::new(test), then: Box::new(then), otherwise: Box::new(otherwise) })
    }

    fn binary(&mut self, level: usize) -> Result<AidenUiExprV1, String> {
        const LEVELS: [&[&str]; 5] = [&["||"], &["&&"], &["==", "!=", "===", "!=="], &["<", "<=", ">", ">="], &["+"]];
        if level >= LEVELS.len() {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        loop {
            let Some(&Token::Punct(op)) = self.peek() else { return Ok(left) };
            if matches!(op, "-" | "*" | "/" | "%") {
                return Err(format!("\"{op}\" is not supported; use + or a function like sum() or round()"));
            }
            if matches!(op, "=" | "=>") {
                return Err("Assignments and arrow functions are not supported".to_owned());
            }
            if !LEVELS[level].contains(&op) {
                return Ok(left);
            }
            self.index += 1;
            let right = self.binary(level + 1)?;
            let normalized = match op {
                "===" => "==",
                "!==" => "!=",
                other => other,
            };
            left = AidenUiExprV1::Bin { o: normalized.to_owned(), l: Box::new(left), r: Box::new(right) };
        }
    }

    fn unary(&mut self) -> Result<AidenUiExprV1, String> {
        if self.is_punct("!") {
            self.index += 1;
            return Ok(AidenUiExprV1::Not { e: Box::new(self.unary()?) });
        }
        if self.is_punct("-") || self.is_punct("+") {
            let negative = self.is_punct("-");
            self.index += 1;
            let Some(&Token::Num(n)) = self.peek() else {
                return Err("A sign must precede a number".to_owned());
            };
            self.index += 1;
            let val = if negative { -n } else { n };
            return Ok(AidenUiExprV1::Lit { v: number_to_json(val) });
        }
        let base = self.primary()?;
        self.postfix(base)
    }

    fn postfix(&mut self, mut node: AidenUiExprV1) -> Result<AidenUiExprV1, String> {
        loop {
            if self.is_punct(".") {
                self.index += 1;
                let Some(Token::Ident(name)) = self.peek().cloned() else {
                    return Err("Expected a property name after .".to_owned());
                };
                self.index += 1;
                if self.is_punct("(") {
                    return Err(format!("Methods like .{name}() are not supported"));
                }
                node = AidenUiExprV1::Get {
                    of: Box::new(node),
                    key: Box::new(AidenUiExprV1::Lit { v: serde_json::Value::String(name) }),
                };
                continue;
            }
            if self.is_punct("[") {
                self.index += 1;
                let key = self.expression()?;
                self.expect("]")?;
                node = AidenUiExprV1::Get { of: Box::new(node), key: Box::new(key) };
                continue;
            }
            return Ok(node);
        }
    }

    fn args(&mut self) -> Result<Vec<AidenUiExprV1>, String> {
        let mut args = Vec::new();
        if self.is_punct(")") {
            self.index += 1;
            return Ok(args);
        }
        loop {
            args.push(self.expression()?);
            if self.is_punct(",") {
                self.index += 1;
                continue;
            }
            self.expect(")")?;
            return Ok(args);
        }
    }

    fn primary(&mut self) -> Result<AidenUiExprV1, String> {
        let Some(token) = self.peek().cloned() else {
            return Err("Unexpected end of expression".to_owned());
        };
        self.index += 1;
        match token {
            Token::Num(n) => Ok(AidenUiExprV1::Lit { v: number_to_json(n) }),
            Token::Str(s) => Ok(AidenUiExprV1::Lit { v: serde_json::Value::String(s) }),
            Token::Var(name) => Ok(AidenUiExprV1::Var { name }),
            Token::Ident(name) => {
                if name == "true" || name == "false" {
                    return Ok(AidenUiExprV1::Lit { v: serde_json::Value::Bool(name == "true") });
                }
                if name == "null" {
                    return Ok(AidenUiExprV1::Lit { v: serde_json::Value::Null });
                }
                if self.is_punct("(") {
                    if ACTIONS.contains(&name.as_str()) {
                        return Err(format!("{name}() is only allowed as a whole action"));
                    }
                    if !AIDEN_UI_FUNCTIONS.contains(&name.as_str()) {
                        return Err(format!("Unknown function {name}()"));
                    }
                    self.index += 1;
                    return Ok(AidenUiExprV1::Call { func: name, a: self.args()? });
                }
                Ok(AidenUiExprV1::Var { name })
            }
            Token::Punct("(") => {
                let inner = self.expression()?;
                self.expect(")")?;
                Ok(inner)
            }
            Token::Punct("{" | "[") => {
                self.index -= 1;
                Ok(AidenUiExprV1::Json { v: self.literal()? })
            }
            Token::Punct(other) => Err(format!("Unexpected \"{other}\"")),
        }
    }

    fn literal(&mut self) -> Result<serde_json::Value, String> {
        let Some(token) = self.peek().cloned() else {
            return Err("Unexpected end of literal".to_owned());
        };
        self.index += 1;
        match token {
            Token::Num(n) => Ok(number_to_json(n)),
            Token::Str(s) => Ok(serde_json::Value::String(s)),
            Token::Ident(name) => match name.as_str() {
                "true" => Ok(serde_json::Value::Bool(true)),
                "false" => Ok(serde_json::Value::Bool(false)),
                "null" => Ok(serde_json::Value::Null),
                _ => Err("Object and array literals must be constant".to_owned()),
            },
            Token::Var(_) => Err("Object and array literals must be constant".to_owned()),
            Token::Punct(sign @ ("-" | "+")) => {
                let Some(&Token::Num(n)) = self.peek() else {
                    return Err("A sign must precede a number".to_owned());
                };
                self.index += 1;
                Ok(number_to_json(if sign == "-" { -n } else { n }))
            }
            Token::Punct("[") => {
                let mut items = Vec::new();
                while !self.is_punct("]") {
                    items.push(self.literal()?);
                    if self.is_punct(",") {
                        self.index += 1;
                    } else if !self.is_punct("]") {
                        return Err(r#"Expected "," or "]""#.to_owned());
                    }
                }
                self.index += 1;
                Ok(serde_json::Value::Array(items))
            }
            Token::Punct("{") => {
                let mut map = serde_json::Map::new();
                while !self.is_punct("}") {
                    let key = match self.peek().cloned() {
                        Some(Token::Ident(k) | Token::Str(k)) => k,
                        _ => return Err("Expected an object key".to_owned()),
                    };
                    self.index += 1;
                    self.expect(":")?;
                    let val = self.literal()?;
                    map.insert(key, val);
                    if self.is_punct(",") {
                        self.index += 1;
                    } else if !self.is_punct("}") {
                        return Err(r#"Expected "," or "}""#.to_owned());
                    }
                }
                self.index += 1;
                Ok(serde_json::Value::Object(map))
            }
            Token::Punct(other) => Err(format!("Unexpected \"{other}\"")),
        }
    }
}

fn number_to_json(n: f64) -> serde_json::Value {
    if n.is_finite() && n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        serde_json::Value::Number(serde_json::Number::from(n as i64))
    } else {
        serde_json::Number::from_f64(n).map_or(serde_json::Value::Null, serde_json::Value::Number)
    }
}

/// Result of parsing an AUM `{...}` expression.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedExpression {
    /// Expression AST.
    Expr(AidenUiExprV1),
    /// Top-level action AST.
    Action(AidenUiActionV1),
    /// Parse error.
    Error(String),
}

/// `parseExpression`.
pub fn parse_expression(source: &str) -> ParsedExpression {
    if source.encode_utf16().count() > MAX_SOURCE_CHARS {
        return ParsedExpression::Error("Expression is too long".to_owned());
    }
    let tokens = match tokenize(source) {
        Ok(t) => t,
        Err(e) => return ParsedExpression::Error(e),
    };
    if tokens.is_empty() {
        return ParsedExpression::Error("Empty expression".to_owned());
    }
    let mut parser = Parser { tokens, index: 0 };
    match parser.action() {
        Ok(Some(action)) => {
            if !parser.done() {
                return ParsedExpression::Error("Unexpected input after the action".to_owned());
            }
            return ParsedExpression::Action(action);
        }
        Err(e) => return ParsedExpression::Error(e),
        Ok(None) => {}
    }
    match parser.expression() {
        Ok(expr) => {
            if !parser.done() {
                ParsedExpression::Error("Unexpected input after the expression".to_owned())
            } else {
                ParsedExpression::Expr(expr)
            }
        }
        Err(e) => ParsedExpression::Error(e),
    }
}
