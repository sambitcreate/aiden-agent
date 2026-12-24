//! Zero-token scheduled codemode check (`main/services/scheduled-codemode.ts`, PR #1084):
//! static JS AST/scope scanner, SHA-256 approval binding, strict return-value decoder,
//! frozen tool wrapper builder, and sandbox execution orchestration.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::trigger::{
    CODEMODE_MAX_CODE_CHARS, CODEMODE_MAX_OUTPUT_BYTES, CODEMODE_MAX_STATE_BYTES, CODEMODE_MAX_TOOL_CALLS,
    CODEMODE_MAX_WAKE_PROMPT_CHARS, CODEMODE_MEMORY_LIMIT_BYTES, CODEMODE_TIMEOUT_MS, ScheduledTaskCodemodeTestResult,
};
use crate::types::ScheduledCodemodeBinding;

/// Tools that scheduled codemode checks are never permitted to invoke.
pub const FORBIDDEN_SCHEDULED_CODEMODE_TOOLS: &[&str] = &[
    "schedule_task",
    "edit_automation",
    "list_scheduled_tasks",
    "routines",
    "wake_up",
    "check_back",
    "subagent",
    "child_chats",
    "workspace_chats",
    "codemode",
    "propose_goal",
    "propose_skill",
    "hand_off",
    "sign_in",
    "ask_user_question",
];

const FORBIDDEN_IDENTIFIERS: &[&str] = &["eval", "Function", "WebAssembly", "process", "require", "globalThis"];
const RESERVED_TOOL_SEGMENTS: &[&str] = &["__proto__", "constructor", "prototype"];
const MAX_WAKE_SUMMARY_CHARS: usize = 300;

/// Normalize a tool name to a JS identifier (`toCodemodeIdentifier`).
pub fn to_codemode_identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let valid = if out.is_empty() {
            ch.is_ascii_alphabetic() || ch == '_' || ch == '$'
        } else {
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
        };
        out.push(if valid { ch } else { '_' });
    }
    if out.is_empty() { "_".to_owned() } else { out }
}

/// Whether `tool_name` is forbidden inside scheduled codemode checks.
pub fn is_forbidden_scheduled_tool(tool_name: &str) -> bool {
    let ident = to_codemode_identifier(tool_name);
    let last_segment = tool_name.rsplit('.').next().unwrap_or(tool_name);
    FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.contains(&tool_name)
        || FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.contains(&ident.as_str())
        || FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.contains(&last_segment)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstLocation {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodemodeAstScanResult {
    Ok { tools: Vec<String>, digest: String },
    Err { error: String, location: Option<AstLocation> },
}

impl CodemodeAstScanResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

/// Decoded return value of a scheduled codemode check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScheduledCodemodeResultValue {
    pub state: Option<Value>,
    pub has_state: bool,
    pub done: Option<bool>,
    pub wake: Option<ScheduledCodemodeWake>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledCodemodeWake {
    pub prompt: String,
    pub summary: Option<String>,
}

/// Push event delivered to an `mcp_event` codemode filter as `input.event`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledCodemodeEventInput {
    pub id: String,
    pub method: String,
    pub timestamp: i64,
    pub data: Value,
}

/// Tool metadata exposed to a scheduled codemode check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledCodemodeToolDef {
    pub name: String,
    pub description: String,
}

/// Result of executing one approved tool from inside a codemode check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledCodemodeToolOutcome {
    pub value: Value,
    pub is_error: bool,
}

/// Tool callback invoked by the QuickJS sandbox during a scheduled codemode check.
#[async_trait]
pub trait ScheduledCodemodeToolExecutor: Send + Sync {
    async fn execute(&self, name: &str, args: Value) -> Result<ScheduledCodemodeToolOutcome, String>;
}

/// Low-level sandbox request passed to [`ScheduledCodemodeSandboxPort`].
#[derive(Debug, Clone)]
pub struct ScheduledCodemodeSandboxRequest {
    pub wrapped_code: String,
    pub tools: Vec<ScheduledCodemodeToolDef>,
    pub input_json: String,
    pub timeout_ms: u64,
    pub memory_limit_bytes: usize,
    pub max_tool_calls: usize,
}

/// Raw sandbox execution output returned by [`ScheduledCodemodeSandboxPort`].
#[derive(Debug, Clone)]
pub struct ScheduledCodemodeSandboxOutput {
    pub ok: bool,
    pub value: Option<Value>,
    pub logs: Vec<String>,
    pub tool_calls: Vec<String>,
    pub error: Option<String>,
}

/// Port implemented by `aiden-agent-runtime::scheduled_codemode` (QuickJS VM) or test doubles.
#[async_trait]
pub trait ScheduledCodemodeSandboxPort: Send + Sync {
    async fn execute(
        &self,
        request: ScheduledCodemodeSandboxRequest,
        executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    ) -> Result<ScheduledCodemodeSandboxOutput, String>;
}

/// Options for [`run_scheduled_codemode_check`].
pub struct ScheduledCodemodeRunOptions {
    pub code: String,
    pub binding: Option<ScheduledCodemodeBinding>,
    pub skip_binding_check: bool,
    pub args: Option<Value>,
    pub state: Option<Value>,
    pub now_ms: i64,
    pub runs: u64,
    pub event: Option<ScheduledCodemodeEventInput>,
    pub tools: Vec<ScheduledCodemodeToolDef>,
    pub executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    pub sandbox: Arc<dyn ScheduledCodemodeSandboxPort>,
    pub timeout_ms: Option<u64>,
    pub memory_limit_bytes: Option<usize>,
    pub max_tool_calls: Option<usize>,
}

/// Outcome of one zero-token scheduled codemode check run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledCodemodeOutcome {
    Ok {
        woke: bool,
        wake_prompt: Option<String>,
        wake_summary: Option<String>,
        state: Option<Value>,
        has_state: bool,
        done: bool,
        logs: Vec<String>,
        tool_calls: Vec<String>,
        duration_ms: u64,
    },
    Err {
        error: String,
        unavailable: bool,
        logs: Vec<String>,
        tool_calls: Vec<String>,
        duration_ms: u64,
    },
}

// ── Static JS tokenizer & AST/scope scanner ─────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident(String),
    Str(Option<String>),
    Num,
    Punct(String),
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    line: usize,
    col: usize,
}

fn tokenize_js(code: &str) -> Result<Vec<Tok>, (String, AstLocation)> {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 0usize;
    let mut tokens = Vec::new();
    let mut prev_allows_regex = true;

    let advance = |idx: &mut usize, ln: &mut usize, cl: &mut usize| -> Option<char> {
        let ch = code[*idx..].chars().next()?;
        *idx += ch.len_utf8();
        if ch == '\n' {
            *ln += 1;
            *cl = 0;
        } else {
            *cl += 1;
        }
        Some(ch)
    };

    while i < len {
        let start_line = line;
        let start_col = col;
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            advance(&mut i, &mut line, &mut col);
            continue;
        }
        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                advance(&mut i, &mut line, &mut col);
            }
            continue;
        }
        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            let mut closed = false;
            while i < len {
                if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    closed = true;
                    break;
                }
                advance(&mut i, &mut line, &mut col);
            }
            if !closed {
                return Err((
                    "Unterminated block comment".to_owned(),
                    AstLocation { line: start_line, column: start_col },
                ));
            }
            continue;
        }
        // Regex literal
        if b == b'/' && prev_allows_regex {
            advance(&mut i, &mut line, &mut col);
            let mut in_class = false;
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'\n' || c == b'\r' {
                    break;
                }
                if c == b'\\' {
                    advance(&mut i, &mut line, &mut col);
                    if i < len {
                        advance(&mut i, &mut line, &mut col);
                    }
                    continue;
                }
                if c == b'[' {
                    in_class = true;
                } else if c == b']' {
                    in_class = false;
                } else if c == b'/' && !in_class {
                    advance(&mut i, &mut line, &mut col);
                    while i < len && bytes[i].is_ascii_alphabetic() {
                        advance(&mut i, &mut line, &mut col);
                    }
                    closed = true;
                    break;
                }
                advance(&mut i, &mut line, &mut col);
            }
            if !closed {
                return Err((
                    "Unterminated regular expression".to_owned(),
                    AstLocation { line: start_line, column: start_col },
                ));
            }
            tokens.push(Tok { kind: TokKind::Str(None), line: start_line, col: start_col });
            prev_allows_regex = false;
            continue;
        }
        // String literal
        if b == b'\'' || b == b'"' {
            let quote = b;
            advance(&mut i, &mut line, &mut col);
            let mut value = String::new();
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'\n' || c == b'\r' {
                    break;
                }
                if c == b'\\' {
                    advance(&mut i, &mut line, &mut col);
                    if i < len
                        && let Some(esc) = advance(&mut i, &mut line, &mut col)
                    {
                        match esc {
                            'n' => value.push('\n'),
                            'r' => value.push('\r'),
                            't' => value.push('\t'),
                            other => value.push(other),
                        }
                    }
                    continue;
                }
                if c == quote {
                    advance(&mut i, &mut line, &mut col);
                    closed = true;
                    break;
                }
                if let Some(ch) = advance(&mut i, &mut line, &mut col) {
                    value.push(ch);
                }
            }
            if !closed {
                return Err((
                    "Unterminated string literal".to_owned(),
                    AstLocation { line: start_line, column: start_col },
                ));
            }
            tokens.push(Tok { kind: TokKind::Str(Some(value)), line: start_line, col: start_col });
            prev_allows_regex = false;
            continue;
        }
        // Template literal (scan embedded `${ ... }` expressions as tokens too!)
        if b == b'`' {
            advance(&mut i, &mut line, &mut col);
            tokens.push(Tok { kind: TokKind::Str(None), line: start_line, col: start_col });
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'\\' {
                    advance(&mut i, &mut line, &mut col);
                    if i < len {
                        advance(&mut i, &mut line, &mut col);
                    }
                    continue;
                }
                if c == b'`' {
                    advance(&mut i, &mut line, &mut col);
                    closed = true;
                    break;
                }
                if c == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    let expr_start = i;
                    let mut depth = 1usize;
                    while i < len && depth > 0 {
                        let ch = bytes[i];
                        if ch == b'{' {
                            depth += 1;
                            advance(&mut i, &mut line, &mut col);
                        } else if ch == b'}' {
                            depth -= 1;
                            if depth == 0 {
                                let inner = &code[expr_start..i];
                                let inner_tokens = tokenize_js(inner)?;
                                tokens.push(Tok { kind: TokKind::Punct("(".to_owned()), line, col });
                                tokens.extend(inner_tokens);
                                tokens.push(Tok { kind: TokKind::Punct(")".to_owned()), line, col });
                                advance(&mut i, &mut line, &mut col);
                                break;
                            }
                            advance(&mut i, &mut line, &mut col);
                        } else if ch == b'\'' || ch == b'"' {
                            let q = ch;
                            advance(&mut i, &mut line, &mut col);
                            while i < len && bytes[i] != q {
                                if bytes[i] == b'\\' {
                                    advance(&mut i, &mut line, &mut col);
                                }
                                advance(&mut i, &mut line, &mut col);
                            }
                            if i < len {
                                advance(&mut i, &mut line, &mut col);
                            }
                        } else {
                            advance(&mut i, &mut line, &mut col);
                        }
                    }
                    if depth != 0 {
                        return Err((
                            "Unterminated template expression".to_owned(),
                            AstLocation { line: start_line, column: start_col },
                        ));
                    }
                    continue;
                }
                advance(&mut i, &mut line, &mut col);
            }
            if !closed {
                return Err((
                    "Unterminated template literal".to_owned(),
                    AstLocation { line: start_line, column: start_col },
                ));
            }
            prev_allows_regex = false;
            continue;
        }
        // Number literal
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'.'
                    || bytes[i] == b'_'
                    || ((bytes[i] == b'+' || bytes[i] == b'-')
                        && i > 0
                        && (bytes[i - 1] == b'e' || bytes[i - 1] == b'E')))
            {
                advance(&mut i, &mut line, &mut col);
            }
            tokens.push(Tok { kind: TokKind::Num, line: start_line, col: start_col });
            prev_allows_regex = false;
            continue;
        }
        // Identifier / keyword
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' || !b.is_ascii() {
            let start = i;
            while i < len {
                let ch = code[i..].chars().next().unwrap_or('\0');
                if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                    advance(&mut i, &mut line, &mut col);
                } else {
                    break;
                }
            }
            let ident = code[start..i].to_owned();
            prev_allows_regex = matches!(
                ident.as_str(),
                "return"
                    | "throw"
                    | "case"
                    | "typeof"
                    | "void"
                    | "delete"
                    | "in"
                    | "instanceof"
                    | "of"
                    | "new"
                    | "await"
                    | "yield"
            );
            tokens.push(Tok { kind: TokKind::Ident(ident), line: start_line, col: start_col });
            continue;
        }
        // Multi-char punctuation
        let rest = &code[i..];
        let matched = [
            "...", "?. ", "?.", "===", "!==", ">>>", "&&=", "||=", "??=", "<<=", ">>=", "**=", "==", "!=", "<=", ">=",
            "=>", "&&", "||", "??", "++", "--", "**", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        ]
        .iter()
        .find(|&&op| op != "?. " && rest.starts_with(op))
        .copied();
        let punct = if let Some(op) = matched {
            for _ in 0..op.len() {
                advance(&mut i, &mut line, &mut col);
            }
            op.to_owned()
        } else {
            let ch = advance(&mut i, &mut line, &mut col).unwrap_or('\0');
            ch.to_string()
        };
        prev_allows_regex = !matches!(punct.as_str(), ")" | "]" | "}" | "++" | "--");
        tokens.push(Tok { kind: TokKind::Punct(punct), line: start_line, col: start_col });
    }
    Ok(tokens)
}

fn check_balanced_delimiters(tokens: &[Tok]) -> Result<(), (String, AstLocation)> {
    let mut stack: Vec<(&str, AstLocation)> = Vec::new();
    for tok in tokens {
        if let TokKind::Punct(p) = &tok.kind {
            match p.as_str() {
                "(" | "[" | "{" => stack.push((p.as_str(), AstLocation { line: tok.line, column: tok.col })),
                ")" | "]" | "}" => {
                    let expected = match p.as_str() {
                        ")" => "(",
                        "]" => "[",
                        _ => "{",
                    };
                    match stack.pop() {
                        Some((open, _)) if open == expected => {}
                        _ => {
                            return Err((
                                format!("Unexpected token '{p}'"),
                                AstLocation { line: tok.line, column: tok.col },
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some((open, loc)) = stack.pop() {
        return Err((format!("Unclosed '{open}'"), loc));
    }
    Ok(())
}

fn is_expression_ender(tok: Option<&Tok>) -> bool {
    match tok.map(|t| &t.kind) {
        None => true,
        Some(TokKind::Punct(p)) => matches!(p.as_str(), ";" | ")" | "]" | "}" | ","),
        _ => false,
    }
}

fn validate_js_syntax(tokens: &[Tok]) -> Result<(), (String, AstLocation)> {
    let n = tokens.len();
    let mut i = 0usize;
    while i < n {
        let tok = &tokens[i];
        let loc = AstLocation { line: tok.line, column: tok.col };
        let next = tokens.get(i + 1);
        match &tok.kind {
            TokKind::Ident(word) if matches!(word.as_str(), "const" | "let" | "var") => {
                let prev_is_dot = i > 0 && matches!(&tokens[i - 1].kind, TokKind::Punct(p) if p == "." || p == "?.");
                if !prev_is_dot {
                    match next.map(|t| &t.kind) {
                        Some(TokKind::Ident(_) | TokKind::Punct(_)) => {
                            if let Some(Tok { kind: TokKind::Punct(p), .. }) = next
                                && !matches!(p.as_str(), "{" | "[")
                            {
                                return Err((format!("Unexpected token '{p}' after '{word}'"), loc));
                            }
                        }
                        _ => return Err((format!("Expected variable name after '{word}'"), loc)),
                    }
                }
            }
            TokKind::Ident(word) if matches!(word.as_str(), "if" | "while" | "for" | "switch") => {
                let prev_is_dot = i > 0 && matches!(&tokens[i - 1].kind, TokKind::Punct(p) if p == "." || p == "?.");
                if !prev_is_dot {
                    if !matches!(next.map(|t| &t.kind), Some(TokKind::Punct(p)) if p == "(") {
                        return Err((format!("Expected '(' after '{word}'"), loc));
                    }
                    if word != "for"
                        && matches!(tokens.get(i + 2).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == ")")
                    {
                        return Err((format!("Empty condition in '{word} ()'"), loc));
                    }
                }
            }
            TokKind::Ident(word) if word == "throw" => {
                let prev_is_dot = i > 0 && matches!(&tokens[i - 1].kind, TokKind::Punct(p) if p == "." || p == "?.");
                if !prev_is_dot && is_expression_ender(next) {
                    return Err(("Expected expression after 'throw'".to_owned(), loc));
                }
            }
            TokKind::Punct(p)
                if matches!(
                    p.as_str(),
                    "=" | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "&&"
                        | "||"
                        | "??"
                        | "=="
                        | "==="
                        | "!="
                        | "!=="
                        | "<"
                        | ">"
                        | "<="
                        | ">="
                        | "*"
                        | "/"
                        | "%"
                        | "=>"
                ) =>
            {
                if is_expression_ender(next) {
                    return Err((format!("Unexpected token after '{p}'"), loc));
                }
            }
            TokKind::Punct(p) if p == "." => {
                if !matches!(next.map(|t| &t.kind), Some(TokKind::Ident(_))) {
                    return Err(("Expected property name after '.'".to_owned(), loc));
                }
            }
            TokKind::Punct(p) if p == "(" => {
                if let Some(Tok { kind: TokKind::Punct(np), .. }) = next
                    && matches!(np.as_str(), "=" | "*" | "/" | "%" | "&&" | "||" | "??" | ";" | ",")
                {
                    return Err((format!("Unexpected token '{np}' after '('"), loc));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(())
}

/// Statically parse and validate a scheduled codemode JavaScript check.
/// Extracts deduplicated static `tools.*` references in first-seen order and computes the SHA-256 hex digest.
pub fn scan_scheduled_codemode_ast(code: &str) -> CodemodeAstScanResult {
    if code.contains('\0') {
        return CodemodeAstScanResult::Err {
            error: "Codemode check code cannot contain null bytes.".to_owned(),
            location: None,
        };
    }
    if code.trim().is_empty() {
        return CodemodeAstScanResult::Err {
            error: "Codemode check code must not be empty.".to_owned(),
            location: None,
        };
    }
    if code.chars().count() > CODEMODE_MAX_CODE_CHARS {
        return CodemodeAstScanResult::Err {
            error: format!("Codemode check code exceeds the {CODEMODE_MAX_CODE_CHARS}-character limit."),
            location: None,
        };
    }
    let tokens = match tokenize_js(code) {
        Ok(tokens) => tokens,
        Err((msg, loc)) => {
            return CodemodeAstScanResult::Err {
                error: format!("Codemode check syntax error: {msg}"),
                location: Some(loc),
            };
        }
    };
    if let Err((msg, loc)) = check_balanced_delimiters(&tokens) {
        return CodemodeAstScanResult::Err {
            error: format!("Codemode check syntax error: {msg}"),
            location: Some(loc),
        };
    }
    if let Err((msg, loc)) = validate_js_syntax(&tokens) {
        return CodemodeAstScanResult::Err {
            error: format!("Codemode check syntax error: {msg}"),
            location: Some(loc),
        };
    }

    let mut tools = Vec::new();
    let mut seen_tools = HashSet::new();
    let mut scopes: Vec<HashSet<String>> = vec![HashSet::new()];
    let mut pending_block_scope: Option<HashSet<String>> = None;
    let mut i = 0usize;
    let n = tokens.len();

    let is_shadowed =
        |name: &str, scopes: &[HashSet<String>]| -> bool { scopes.iter().rev().any(|scope| scope.contains(name)) };

    while i < n {
        let tok = &tokens[i];
        let loc = AstLocation { line: tok.line, column: tok.col };
        let prev_is_dot = i > 0 && matches!(&tokens[i - 1].kind, TokKind::Punct(p) if p == "." || p == "?.");
        let next_is_colon = i + 1 < n && matches!(&tokens[i + 1].kind, TokKind::Punct(p) if p == ":");

        match &tok.kind {
            TokKind::Punct(p) if p == "{" => {
                let block_scope = pending_block_scope.take().unwrap_or_default();
                scopes.push(block_scope);
                i += 1;
                continue;
            }
            TokKind::Punct(p) if p == "}" => {
                if scopes.len() > 1 {
                    scopes.pop();
                }
                i += 1;
                continue;
            }
            TokKind::Ident(word) if !prev_is_dot => {
                // Track local variable / parameter bindings so shadowed identifiers don't false-positive.
                if matches!(word.as_str(), "const" | "let" | "var") {
                    if let Some(Tok { kind: TokKind::Ident(name), .. }) = tokens.get(i + 1)
                        && let Some(scope) = scopes.last_mut()
                    {
                        scope.insert(name.clone());
                    }
                    i += 1;
                    continue;
                }
                if word == "function" {
                    if let Some(Tok { kind: TokKind::Ident(name), .. }) = tokens.get(i + 1)
                        && let Some(scope) = scopes.last_mut()
                    {
                        scope.insert(name.clone());
                    }
                    // Capture simple parameter names inside `(...)` and bind them ONLY inside the function body `{...}`.
                    let mut j = i + 1;
                    while j < n && !matches!(&tokens[j].kind, TokKind::Punct(p) if p == "(") {
                        j += 1;
                    }
                    if j < n {
                        let mut k = j + 1;
                        let mut depth = 1usize;
                        let mut params = HashSet::new();
                        while k < n && depth > 0 {
                            match &tokens[k].kind {
                                TokKind::Punct(p) if p == "(" => depth += 1,
                                TokKind::Punct(p) if p == ")" => depth -= 1,
                                TokKind::Ident(p) if depth == 1 => {
                                    params.insert(p.clone());
                                }
                                _ => {}
                            }
                            k += 1;
                        }
                        if matches!(tokens.get(k).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == "{") {
                            pending_block_scope = Some(params);
                            i = k;
                            continue;
                        }
                    }
                    i += 1;
                    continue;
                }
                if word == "import" {
                    if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == "(") {
                        return CodemodeAstScanResult::Err {
                            error: "Dynamic import() is not allowed in scheduled codemode checks.".to_owned(),
                            location: Some(loc),
                        };
                    }
                    if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == ".") {
                        return CodemodeAstScanResult::Err {
                            error: "Meta-properties are not allowed in scheduled codemode checks.".to_owned(),
                            location: Some(loc),
                        };
                    }
                    return CodemodeAstScanResult::Err {
                        error: "Import/export declarations are not allowed in scheduled codemode checks.".to_owned(),
                        location: Some(loc),
                    };
                }
                if word == "export" {
                    return CodemodeAstScanResult::Err {
                        error: "Import/export declarations are not allowed in scheduled codemode checks.".to_owned(),
                        location: Some(loc),
                    };
                }
                if word == "with" {
                    return CodemodeAstScanResult::Err {
                        error: "with statements are not allowed in scheduled codemode checks.".to_owned(),
                        location: Some(loc),
                    };
                }
                if word == "new" && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == ".") {
                    return CodemodeAstScanResult::Err {
                        error: "Meta-properties are not allowed in scheduled codemode checks.".to_owned(),
                        location: Some(loc),
                    };
                }
                // Object property label `key:` is not an identifier read.
                if next_is_colon && i > 0 && matches!(&tokens[i - 1].kind, TokKind::Punct(p) if p == "{" || p == ",") {
                    i += 1;
                    continue;
                }
                // Forbidden globals (unless locally shadowed).
                if FORBIDDEN_IDENTIFIERS.contains(&word.as_str()) && !is_shadowed(word, &scopes) {
                    return CodemodeAstScanResult::Err {
                        error: format!("Identifier \"{word}\" is not allowed in scheduled codemode checks."),
                        location: Some(loc),
                    };
                }
                // Static `tools.*(...)` call analysis (when `tools` is not shadowed).
                if word == "tools" && !is_shadowed("tools", &scopes) {
                    let mut j = i + 1;
                    let mut segments: Vec<String> = Vec::new();
                    while j < n {
                        match &tokens[j].kind {
                            TokKind::Punct(p) if p == "." => {
                                let Some(Tok { kind: TokKind::Ident(seg), .. }) = tokens.get(j + 1) else {
                                    return CodemodeAstScanResult::Err {
                                        error: "Tool access on \"tools\" must use static property names.".to_owned(),
                                        location: Some(loc),
                                    };
                                };
                                if RESERVED_TOOL_SEGMENTS.contains(&seg.as_str()) {
                                    return CodemodeAstScanResult::Err {
                                        error: format!("Reserved property \"{seg}\" cannot be accessed on tools."),
                                        location: Some(loc),
                                    };
                                }
                                segments.push(seg.clone());
                                j += 2;
                            }
                            TokKind::Punct(p) if p == "[" => {
                                if let (
                                    Some(Tok { kind: TokKind::Str(Some(seg)), .. }),
                                    Some(Tok { kind: TokKind::Punct(close), .. }),
                                ) = (tokens.get(j + 1), tokens.get(j + 2))
                                    && close == "]"
                                {
                                    if seg.is_empty() {
                                        return CodemodeAstScanResult::Err {
                                            error: "Tool access on \"tools\" must use non-empty static property names."
                                                .to_owned(),
                                            location: Some(loc),
                                        };
                                    }
                                    if RESERVED_TOOL_SEGMENTS.contains(&seg.as_str()) {
                                        return CodemodeAstScanResult::Err {
                                            error: format!("Reserved property \"{seg}\" cannot be accessed on tools."),
                                            location: Some(loc),
                                        };
                                    }
                                    segments.push(seg.clone());
                                    j += 3;
                                    continue;
                                }
                                return CodemodeAstScanResult::Err {
                                    error: "Dynamic or optional access on \"tools\" is not allowed in scheduled codemode checks.".to_owned(),
                                    location: Some(loc),
                                };
                            }
                            TokKind::Punct(p) if p == "?." => {
                                return CodemodeAstScanResult::Err {
                                    error: "Dynamic or optional access on \"tools\" is not allowed in scheduled codemode checks.".to_owned(),
                                    location: Some(loc),
                                };
                            }
                            _ => break,
                        }
                    }
                    let is_direct_call = !segments.is_empty()
                        && matches!(tokens.get(j).map(|t| &t.kind), Some(TokKind::Punct(p)) if p == "(");
                    if !is_direct_call {
                        return CodemodeAstScanResult::Err {
                            error: "tools may only be used for direct static tool calls (tools.<name>(...))."
                                .to_owned(),
                            location: Some(loc),
                        };
                    }
                    let tool_name = segments.join(".");
                    if is_forbidden_scheduled_tool(&tool_name) {
                        return CodemodeAstScanResult::Err {
                            error: format!("Tool \"{tool_name}\" is not allowed in scheduled codemode checks."),
                            location: Some(loc),
                        };
                    }
                    if seen_tools.insert(tool_name.clone()) {
                        tools.push(tool_name);
                    }
                    i = j;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let digest = sha256_hex(code.as_bytes());
    CodemodeAstScanResult::Ok { tools, digest }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Create a persisted SHA-256 approval binding for `code`.
pub fn create_scheduled_codemode_binding(code: &str, approved_at: i64) -> Result<ScheduledCodemodeBinding, String> {
    match scan_scheduled_codemode_ast(code) {
        CodemodeAstScanResult::Ok { tools, digest } => {
            Ok(ScheduledCodemodeBinding { digest, approved_tools: tools, approved_at })
        }
        CodemodeAstScanResult::Err { error, .. } => Err(error),
    }
}

/// Verify that `code` matches the approved `binding` (constant-time SHA-256 + exact tool list).
pub fn assert_scheduled_codemode_binding(
    code: &str,
    binding: Option<&ScheduledCodemodeBinding>,
) -> Result<Vec<String>, String> {
    let Some(binding) = binding else {
        return Err("Review and save this codemode check before running it.".to_owned());
    };
    let scan = scan_scheduled_codemode_ast(code);
    let (tools, digest) = match scan {
        CodemodeAstScanResult::Ok { tools, digest } => (tools, digest),
        CodemodeAstScanResult::Err { error, .. } => return Err(error),
    };
    let expected = binding.digest.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Codemode check binding digest is invalid.".to_owned());
    }
    if !constant_time_eq(expected.as_bytes(), digest.as_bytes()) {
        return Err("Codemode check code changed since it was approved; review and save it again.".to_owned());
    }
    let approved_set: HashSet<&str> = binding.approved_tools.iter().map(String::as_str).collect();
    for tool in &tools {
        if !approved_set.contains(tool.as_str()) {
            return Err(format!("Tool \"{tool}\" is not in the approved codemode binding."));
        }
    }
    Ok(tools)
}

/// Strictly decode the JSON return value of a scheduled codemode check.
pub fn decode_scheduled_codemode_result(value: Option<&Value>) -> Result<Option<ScheduledCodemodeResultValue>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(obj) = value.as_object() else {
        return Err("Codemode check must return null, undefined, or a plain object.".to_owned());
    };
    const ALLOWED_RESULT_KEYS: &[&str] = &["state", "done", "wake", "send"];
    for key in obj.keys() {
        if !ALLOWED_RESULT_KEYS.contains(&key.as_str()) {
            return Err(format!(
                "Unexpected codemode check result key \"{key}\". Allowed keys: state, done, wake, send."
            ));
        }
    }
    let has_wake = obj.contains_key("wake");
    let has_send = obj.contains_key("send");
    if has_wake && has_send {
        return Err("Codemode check cannot return both \"wake\" and \"send\".".to_owned());
    }

    let mut result = ScheduledCodemodeResultValue::default();
    if let Some(state_val) = obj.get("state") {
        let serialized = serde_json::to_string(state_val)
            .map_err(|_| "Codemode check \"state\" must be JSON-serializable.".to_owned())?;
        if serialized.len() > CODEMODE_MAX_STATE_BYTES {
            return Err(format!("Codemode check state exceeds the {CODEMODE_MAX_STATE_BYTES}-byte limit."));
        }
        result.state = Some(state_val.clone());
        result.has_state = true;
    }

    if let Some(done_val) = obj.get("done") {
        let Some(done) = done_val.as_bool() else {
            return Err("Codemode check \"done\" must be a boolean.".to_owned());
        };
        result.done = Some(done);
    }

    let wake_key = if has_wake {
        Some("wake")
    } else if has_send {
        Some("send")
    } else {
        None
    };
    if let Some(wake_key) = wake_key
        && let Some(raw_wake) = obj.get(wake_key)
    {
        let Some(wake_obj) = raw_wake.as_object() else {
            return Err(format!("Codemode check \"{wake_key}\" must be a plain object."));
        };
        for key in wake_obj.keys() {
            if !matches!(key.as_str(), "prompt" | "summary") {
                return Err(format!("Unexpected \"{wake_key}\" key \"{key}\". Allowed keys: prompt, summary."));
            }
        }
        let Some(raw_prompt) = wake_obj.get("prompt").and_then(Value::as_str) else {
            return Err(format!("Codemode check \"{wake_key}.prompt\" must be a non-empty string."));
        };
        let prompt = raw_prompt.trim();
        if prompt.is_empty() {
            return Err(format!("Codemode check \"{wake_key}.prompt\" must be a non-empty string."));
        }
        if prompt.chars().count() > CODEMODE_MAX_WAKE_PROMPT_CHARS {
            return Err(format!(
                "Codemode check \"{wake_key}.prompt\" exceeds the {CODEMODE_MAX_WAKE_PROMPT_CHARS}-character limit."
            ));
        }
        let summary = match wake_obj.get("summary") {
            None => None,
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err(format!("Codemode check \"{wake_key}.summary\" must be a string."));
                };
                if s.chars().count() > MAX_WAKE_SUMMARY_CHARS {
                    return Err(format!(
                        "Codemode check \"{wake_key}.summary\" exceeds the {MAX_WAKE_SUMMARY_CHARS}-character limit."
                    ));
                }
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
        };
        result.wake = Some(ScheduledCodemodeWake { prompt: prompt.to_owned(), summary });
    }

    Ok(Some(result))
}

fn resolve_approved_tool<'a>(
    ref_name: &str,
    available: &'a [ScheduledCodemodeToolDef],
) -> Option<&'a ScheduledCodemodeToolDef> {
    if let Some(exact) = available.iter().find(|t| t.name == ref_name) {
        return Some(exact);
    }
    let ref_ident = to_codemode_identifier(ref_name);
    if let Some(by_ident) = available.iter().find(|t| t.name == ref_ident) {
        return Some(by_ident);
    }
    available.iter().find(|t| to_codemode_identifier(&t.name) == ref_ident)
}

/// Build the wrapped JS script exposing a frozen `__aiden_tools` tree and `input` from `load("__aiden_input")`.
pub fn build_wrapped_scheduled_codemode_script(code: &str, tool_mappings: &[(String, String)]) -> String {
    let mut ordered: Vec<(&str, &str, String)> = tool_mappings
        .iter()
        .map(|(ref_name, target_name)| (ref_name.as_str(), target_name.as_str(), to_codemode_identifier(target_name)))
        .collect();
    ordered.sort_by_key(|(ref_name, _, _)| ref_name.split('.').count());
    let mappings_json = serde_json::to_string(&ordered).unwrap_or_else(|_| "[]".to_owned());
    [
        "const __aiden_tools = ((raw, mappings) => {",
        "  const root = Object.create(null);",
        "  for (const [ref, targetName, targetJsName] of mappings) {",
        "    const fn = targetJsName in raw ? raw[targetJsName] : (targetName in raw ? raw[targetName] : undefined);",
        "    if (typeof fn !== \"function\") continue;",
        "    if (!(ref in root)) root[ref] = fn;",
        "    if (ref.includes(\".\")) {",
        "      const parts = ref.split(\".\");",
        "      let cursor = root;",
        "      for (let i = 0; i < parts.length - 1; i += 1) {",
        "        const part = parts[i];",
        "        const existing = cursor[part];",
        "        if (typeof existing === \"function\") {",
        "          const wrapped = (...a) => existing(...a);",
        "          for (const key of Object.keys(existing)) wrapped[key] = existing[key];",
        "          cursor[part] = wrapped;",
        "        } else if (!existing || typeof existing !== \"object\") {",
        "          cursor[part] = Object.create(null);",
        "        }",
        "        cursor = cursor[part];",
        "      }",
        "      cursor[parts[parts.length - 1]] = fn;",
        "    }",
        "  }",
        "  const freezeTree = (node) => {",
        "    if (!node || (typeof node !== \"object\" && typeof node !== \"function\")) return node;",
        "    for (const key of Object.keys(node)) freezeTree(node[key]);",
        "    return Object.freeze(node);",
        "  };",
        "  return freezeTree(root);",
        &format!("}})(tools, {mappings_json});"),
        "return await (async (tools) => {",
        "  const input = load(\"__aiden_input\");",
        "  const { state, now, runs, args, event } = input;",
        "  return await (async () => {",
        "    \"use strict\";",
        code,
        "  })();",
        "})(__aiden_tools);",
    ]
    .join("\n")
}

fn cap_logs(logs: Vec<String>, max_bytes: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for line in logs {
        let len = line.len();
        if used + len <= max_bytes {
            out.push(line);
            used += len;
        } else {
            let remaining = max_bytes.saturating_sub(used);
            if remaining > 0 {
                let mut end = remaining.min(line.len());
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                out.push(line[..end].to_owned());
            }
            break;
        }
    }
    out
}

/// Execute a scheduled zero-token codemode check inside a bounded QuickJS sandbox exposing only
/// the statically approved tools.
pub async fn run_scheduled_codemode_check(options: ScheduledCodemodeRunOptions) -> ScheduledCodemodeOutcome {
    let clock = aiden_core::SystemClock::new();
    let started_mono = aiden_core::Clock::monotonic(&clock);
    let elapsed_ms = || {
        u64::try_from(aiden_core::Clock::monotonic(&clock).saturating_sub(started_mono).as_millis()).unwrap_or(u64::MAX)
    };
    let approved_refs = if options.skip_binding_check {
        match scan_scheduled_codemode_ast(&options.code) {
            CodemodeAstScanResult::Ok { tools, .. } => tools,
            CodemodeAstScanResult::Err { error, .. } => {
                return ScheduledCodemodeOutcome::Err {
                    error,
                    unavailable: false,
                    logs: Vec::new(),
                    tool_calls: Vec::new(),
                    duration_ms: elapsed_ms(),
                };
            }
        }
    } else {
        match assert_scheduled_codemode_binding(&options.code, options.binding.as_ref()) {
            Ok(tools) => tools,
            Err(error) => {
                return ScheduledCodemodeOutcome::Err {
                    error,
                    unavailable: false,
                    logs: Vec::new(),
                    tool_calls: Vec::new(),
                    duration_ms: elapsed_ms(),
                };
            }
        }
    };

    let mut matched_by_name: HashMap<String, ScheduledCodemodeToolDef> = HashMap::new();
    let mut tool_mappings: Vec<(String, String)> = Vec::new();
    for ref_name in approved_refs {
        let Some(matched) = resolve_approved_tool(&ref_name, &options.tools) else {
            return ScheduledCodemodeOutcome::Err {
                error: format!("Tool {ref_name} is currently unavailable."),
                unavailable: true,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                duration_ms: elapsed_ms(),
            };
        };
        if is_forbidden_scheduled_tool(&matched.name) {
            return ScheduledCodemodeOutcome::Err {
                error: format!("Tool \"{}\" is not allowed in scheduled codemode checks.", matched.name),
                unavailable: false,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                duration_ms: elapsed_ms(),
            };
        }
        matched_by_name.entry(matched.name.clone()).or_insert_with(|| matched.clone());
        tool_mappings.push((ref_name, matched.name.clone()));
    }

    let timeout_ms = options.timeout_ms.unwrap_or(CODEMODE_TIMEOUT_MS).clamp(1, CODEMODE_TIMEOUT_MS);
    let memory_limit_bytes =
        options.memory_limit_bytes.unwrap_or(CODEMODE_MEMORY_LIMIT_BYTES).clamp(1, CODEMODE_MEMORY_LIMIT_BYTES);
    let max_tool_calls = options.max_tool_calls.unwrap_or(CODEMODE_MAX_TOOL_CALLS).min(CODEMODE_MAX_TOOL_CALLS);

    let mut input_map = Map::new();
    input_map.insert("state".to_owned(), options.state.unwrap_or(Value::Null));
    input_map.insert("now".to_owned(), Value::from(options.now_ms));
    input_map.insert("runs".to_owned(), Value::from(options.runs));
    input_map.insert("args".to_owned(), options.args.unwrap_or(Value::Null));
    if let Some(event) = options.event
        && let Ok(ev_val) = serde_json::to_value(event)
    {
        input_map.insert("event".to_owned(), ev_val);
    }
    let input_json = serde_json::to_string(&Value::Object(input_map)).unwrap_or_else(|_| "{}".to_owned());

    let request = ScheduledCodemodeSandboxRequest {
        wrapped_code: build_wrapped_scheduled_codemode_script(&options.code, &tool_mappings),
        tools: matched_by_name.into_values().collect(),
        input_json,
        timeout_ms,
        memory_limit_bytes,
        max_tool_calls,
    };

    let output = match options.sandbox.execute(request, options.executor).await {
        Ok(output) => output,
        Err(error) => {
            return ScheduledCodemodeOutcome::Err {
                error: error.chars().take(2_000).collect(),
                unavailable: false,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                duration_ms: elapsed_ms(),
            };
        }
    };

    let logs = cap_logs(output.logs, CODEMODE_MAX_OUTPUT_BYTES);
    if !output.ok {
        return ScheduledCodemodeOutcome::Err {
            error: output.error.unwrap_or_else(|| "Codemode check failed.".to_owned()).chars().take(2_000).collect(),
            unavailable: false,
            logs,
            tool_calls: output.tool_calls,
            duration_ms: elapsed_ms(),
        };
    }

    match decode_scheduled_codemode_result(output.value.as_ref()) {
        Err(error) => ScheduledCodemodeOutcome::Err {
            error,
            unavailable: false,
            logs,
            tool_calls: output.tool_calls,
            duration_ms: elapsed_ms(),
        },
        Ok(None) => ScheduledCodemodeOutcome::Ok {
            woke: false,
            wake_prompt: None,
            wake_summary: None,
            state: None,
            has_state: false,
            done: false,
            logs,
            tool_calls: output.tool_calls,
            duration_ms: elapsed_ms(),
        },
        Ok(Some(decoded)) => {
            let woke = decoded.wake.is_some();
            let (wake_prompt, wake_summary) = match decoded.wake {
                Some(w) => (Some(w.prompt), w.summary),
                None => (None, None),
            };
            ScheduledCodemodeOutcome::Ok {
                woke,
                wake_prompt,
                wake_summary,
                state: decoded.state,
                has_state: decoded.has_state,
                done: decoded.done == Some(true),
                logs,
                tool_calls: output.tool_calls,
                duration_ms: elapsed_ms(),
            }
        }
    }
}

/// Dry-run test of a scheduled codemode check without requiring a persisted approval binding.
pub async fn test_scheduled_codemode_check(
    mut options: ScheduledCodemodeRunOptions,
) -> ScheduledTaskCodemodeTestResult {
    let scan = scan_scheduled_codemode_ast(&options.code);
    let (approved_tools, digest) = match scan {
        CodemodeAstScanResult::Ok { tools, digest } => (tools, digest),
        CodemodeAstScanResult::Err { error, .. } => {
            return ScheduledTaskCodemodeTestResult {
                ok: false,
                would_wake: false,
                wake_prompt: None,
                wake_summary: None,
                next_state: None,
                done: None,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                approved_tools: Vec::new(),
                digest: None,
                duration_ms: 0,
                error: Some(error),
            };
        }
    };
    options.skip_binding_check = true;
    options.binding = None;
    match run_scheduled_codemode_check(options).await {
        ScheduledCodemodeOutcome::Err { error, logs, tool_calls, duration_ms, .. } => ScheduledTaskCodemodeTestResult {
            ok: false,
            would_wake: false,
            wake_prompt: None,
            wake_summary: None,
            next_state: None,
            done: None,
            logs,
            tool_calls,
            approved_tools,
            digest: Some(digest),
            duration_ms,
            error: Some(error),
        },
        ScheduledCodemodeOutcome::Ok {
            woke,
            wake_prompt,
            wake_summary,
            state,
            has_state,
            done,
            logs,
            tool_calls,
            duration_ms,
        } => ScheduledTaskCodemodeTestResult {
            ok: true,
            would_wake: woke,
            wake_prompt,
            wake_summary,
            next_state: if has_state { state } else { None },
            done: Some(done),
            logs,
            tool_calls,
            approved_tools,
            digest: Some(digest),
            duration_ms,
            error: None,
        },
    }
}
