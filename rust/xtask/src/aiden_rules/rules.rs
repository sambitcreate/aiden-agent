//! The source rules of `cargo xtask aiden-rules` (port of `scripts/check-aiden-rules.mjs`).
//!
//! Every rule returns hits with a 1-based line and a message; the caller applies inline
//! allowances and the allowlist, then sorts the problems exactly like the TS checker.

#![allow(clippy::expect_used, reason = "the regular expressions are compile-time constants")]

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lexer::{JsxAttrValue, Token, TokenKind};

/// One rule hit before allowances.
#[derive(Debug, Clone)]
pub(crate) struct Hit {
    /// 1-based line.
    pub line: usize,
    /// Extra lines that may carry an inline allowance (a JSX className line).
    pub allow_lines: Vec<usize>,
    /// What is wrong.
    pub message: String,
}

/// One file as the rules see it.
pub(crate) struct Source<'a> {
    /// Repo-relative POSIX path.
    pub file: &'a str,
    /// File text.
    pub text: &'a str,
    /// Raw lines (for allowances).
    pub lines: Vec<&'a str>,
    /// Tokens and JSX.
    pub lexed: &'a super::lexer::Lexed,
    /// Every known file's text, for the IPC checks.
    pub files: &'a [(String, String)],
}

impl Source<'_> {
    fn token(&self, index: usize) -> Option<&Token> {
        self.lexed.tokens.get(index)
    }

    fn is_punct(&self, index: usize, value: &str) -> bool {
        self.token(index).is_some_and(|token| token.kind == TokenKind::Punct && token.value == value)
    }

    fn is_ident(&self, index: usize, value: &str) -> bool {
        self.token(index).is_some_and(|token| token.kind == TokenKind::Ident && token.value == value)
    }
}

/// Every rule name, for allowlist validation.
pub(crate) const RULES: [&str; 13] = [
    "no-brain-icon",
    "text-input-focus-ring",
    "no-dialog-dom-sniff",
    "network-allowlist",
    "no-source-grep-test",
    "literal-motion",
    "default-session-owner",
    "loopback-listen-registered",
    "no-local-structural-guard",
    "shared-ipc-contracts",
    "no-decorative-status-border",
    "no-stacked-focus-ring",
    "no-raw-color-literal",
];

pub(crate) fn is_rule(name: &str) -> bool {
    RULES.contains(&name)
}

// ---------------------------------------------------------------------------------------------
// Shared predicates (the TS file's top-level regexes and helpers).

pub(crate) fn is_code_file(file: &str) -> bool {
    [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".tsx", ".jsx"].iter().any(|suffix| file.ends_with(suffix))
}

pub(crate) fn is_test_file(file: &str) -> bool {
    static TEST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\.test\.[cm]?[jt]sx?$|(^|/)tests?/)").expect("test regex"));
    TEST.is_match(file)
}

fn is_renderer_source(file: &str) -> bool {
    static RENDERER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^renderer/.*\.(?:ts|tsx)$").expect("renderer regex"));
    RENDERER.is_match(file) && !is_test_file(file)
}

fn is_unification_renderer_source(file: &str) -> bool {
    is_renderer_source(file) && !file.starts_with("renderer/design/")
}

fn split_variants(token: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for character in token.chars() {
        match character {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ':' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    parts.push(current);
    parts
}

fn utility_of(token: &str) -> Option<String> {
    let mut parts = split_variants(token);
    let utility = parts.pop()?;
    Some(utility.trim_matches('!').to_owned())
}

// ---------------------------------------------------------------------------------------------
// no-brain-icon

static BRAIN_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:Lucide)?Brain(?:[A-Z0-9]\w*)?$|Brain(?:Icon|Illustration|Art|Glyph)$").expect("brain name regex")
});
static BRAIN_ICON_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:lucide[-:])?brain(?:-[a-z0-9]+)*$").expect("brain string regex"));

fn basename(file: &str) -> &str {
    file.rsplit_once('/').map_or(file, |(_, name)| name)
}

fn is_module_specifier(source: &Source<'_>, index: usize) -> bool {
    let Some(previous) = index.checked_sub(1).and_then(|i| source.token(i)) else { return false };
    if previous.kind == TokenKind::Ident && (previous.value == "from" || previous.value == "import") {
        return true;
    }
    if previous.kind == TokenKind::Punct && previous.value == "(" {
        return index >= 2 && source.is_ident(index - 2, "import");
    }
    false
}

fn no_brain_icon(source: &Source<'_>) -> Vec<Hit> {
    let mut hits = Vec::new();
    if (source.file.starts_with("renderer/") || source.file.starts_with("public/"))
        && basename(source.file).to_lowercase().contains("brain")
        && !is_test_file(source.file)
    {
        hits.push(Hit {
            line: 1,
            allow_lines: Vec::new(),
            message: "file is named for a brain; brain illustrations are not used in Aiden".to_owned(),
        });
    }
    if !is_renderer_source(source.file) || !source.text.to_lowercase().contains("brain") {
        return hits;
    }
    let tokens = &source.lexed.tokens;
    let mut ordered: Vec<(usize, usize, String)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Ident && token.value == "import" {
            let mut cursor = index + 1;
            if source.is_ident(cursor, "type") {
                cursor += 1;
            }
            if !source.is_punct(cursor, "{") {
                continue;
            }
            cursor += 1;
            while cursor < tokens.len() && !source.is_punct(cursor, "}") {
                let Some(name_token) = source.token(cursor) else { break };
                if name_token.kind != TokenKind::Ident {
                    cursor += 1;
                    continue;
                }
                let original = name_token.value.clone();
                if source.is_ident(cursor + 1, "as")
                    && let Some(alias) = source.token(cursor + 2)
                {
                    let local = alias.value.clone();
                    if BRAIN_NAME.is_match(&original) || BRAIN_NAME.is_match(&local) {
                        let shown = if BRAIN_NAME.is_match(&original) { original } else { local };
                        ordered.push((
                            name_token.line,
                            name_token.start,
                            format!("imports {shown}; use a non-brain icon"),
                        ));
                    }
                    cursor += 3;
                    continue;
                }
                if BRAIN_NAME.is_match(&original) {
                    ordered.push((
                        name_token.line,
                        name_token.start,
                        format!("imports {original}; use a non-brain icon"),
                    ));
                }
                cursor += 1;
            }
        }
    }
    for element in &source.lexed.jsx {
        if BRAIN_NAME.is_match(&element.tag) {
            let start = source.token(element.start).map_or(0, |token| token.start);
            ordered.push((element.line, start, format!("renders <{}>; use a non-brain icon", element.tag)));
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Ident
            && (source.is_ident(index.wrapping_sub(1), "function")
                || source.is_ident(index.wrapping_sub(1), "const")
                || source.is_ident(index.wrapping_sub(1), "let")
                || source.is_ident(index.wrapping_sub(1), "var"))
            && BRAIN_NAME.is_match(&token.value)
        {
            ordered.push((
                token.line,
                token.start,
                format!("declares {}; brain illustrations are not used in Aiden", token.value),
            ));
        }
        if matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk)
            && !is_module_specifier(source, index)
            && BRAIN_ICON_STRING.is_match(&token.value)
        {
            ordered.push((
                token.line,
                token.start,
                format!("names the \"{}\" icon; use a non-brain icon", token.value),
            ));
        }
    }
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    hits.extend(ordered.into_iter().map(|(line, _, message)| Hit { line, allow_lines: Vec::new(), message }));
    hits
}

// ---------------------------------------------------------------------------------------------
// text-input-focus-ring

static FOCUS_VARIANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:focus|focus-visible|focus-within)$").expect("focus variant regex"));
static FOCUS_UTILITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:-?(?:ring|outline|border)(?:-|$)|shadow-.*accent)").expect("focus utility regex")
});

fn focus_utility_ok(utility: &str) -> bool {
    matches!(
        utility,
        "ring-0"
            | "ring-transparent"
            | "outline-none"
            | "outline-hidden"
            | "outline-0"
            | "border-0"
            | "border-none"
            | "border-transparent"
    )
}

fn focus_ring_class(class_name: &str) -> Option<String> {
    class_name.split_whitespace().find_map(|token| {
        if token.is_empty() {
            return None;
        }
        let mut parts = split_variants(token);
        let utility = parts.pop()?.trim_matches('!').to_owned();
        let has_variant = parts.iter().any(|part| FOCUS_VARIANT.is_match(part));
        (has_variant && FOCUS_UTILITY.is_match(&utility) && !focus_utility_ok(&utility)).then_some(token.to_owned())
    })
}

fn text_input_focus_ring(source: &Source<'_>) -> Vec<Hit> {
    if !is_renderer_source(source.file) || !source.file.ends_with(".tsx") || !source.text.contains("focus") {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for element in &source.lexed.jsx {
        if !matches!(element.tag.as_str(), "input" | "textarea" | "Input" | "Textarea") {
            continue;
        }
        let Some(class_name) = element.attr("className") else { continue };
        let mut strings = Vec::new();
        match &class_name.value {
            JsxAttrValue::String(value) => strings.push(value.clone()),
            JsxAttrValue::Expr(start, end) => {
                for token in source.lexed.tokens.iter().take(*end).skip(*start) {
                    if matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk) {
                        strings.push(token.value.clone());
                    }
                }
            }
            JsxAttrValue::None => {}
        }
        let joined = strings.join(" ");
        let non_text_type = element.attr("type").is_some_and(|attr| {
            matches!(
                &attr.value,
                JsxAttrValue::String(value)
                    if matches!(
                        value.as_str(),
                        "checkbox" | "radio" | "range" | "color" | "file" | "submit" | "button" | "reset" | "image" | "hidden"
                    )
            )
        });
        if non_text_type {
            continue;
        }
        if let Some(bad) = focus_ring_class(&joined) {
            hits.push(Hit {
                line: element.line,
                allow_lines: vec![class_name.line],
                message: format!(
                    "<{}> adds \"{bad}\" on focus; text entry shows focus with fill and caret only",
                    element.tag
                ),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// no-dialog-dom-sniff

static DIALOG_SLOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\[data-slot=["']?dialog-content["']?\]"#).expect("dialog slot regex"));
static OPEN_STATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\[data-state=["']?open["']?\]"#).expect("open state regex"));
static OVERLAY_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\[(?:role=["']?(?:menu|dialog|alertdialog|listbox)["']?|data-slot=["']?[\w-]*(?:content|overlay)["']?|data-radix-popper-content-wrapper)\]"#,
    )
    .expect("overlay marker regex")
});

fn is_overlay_sniff(selector: &str) -> bool {
    DIALOG_SLOT.is_match(selector) || (OPEN_STATE.is_match(selector) && OVERLAY_MARKER.is_match(selector))
}

fn no_dialog_dom_sniff(source: &Source<'_>) -> Vec<Hit> {
    if !is_renderer_source(source.file) || (!source.text.contains("data-slot=") && !source.text.contains("data-state="))
    {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for token in &source.lexed.tokens {
        if matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk)
            && !token.jsx_attr_string
            && is_overlay_sniff(&token.value)
        {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: format!("sniffs the DOM for an open overlay ({}); ask the layer stack instead", token.value),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// network-allowlist

static NETWORK_HOSTS: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        Regex::new(r"//models\.dev\b").expect("models.dev"),
        Regex::new(r"//(?:[\w-]+\.)*(?:i|app)\.posthog\.com\b").expect("posthog"),
        Regex::new(r"//api\.fal\.ai\b").expect("fal"),
        Regex::new(r"//api\.replicate\.com\b").expect("replicate"),
        Regex::new(r"openrouter\.ai/api/v1/(?:models|benchmarks)\b").expect("openrouter catalog"),
        Regex::new(r"//(?:[\w-]+\.)*artificialanalysis\.ai\b").expect("artificial analysis"),
    ]
});
static OPENROUTER_BASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"//openrouter\.ai/api/v1\b").expect("openrouter base"));
static OPENROUTER_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:["'`]|\})/(?:models|benchmarks)\b"#).expect("openrouter path"));

fn network_allowlist(source: &Source<'_>) -> Vec<Hit> {
    if !is_code_file(source.file) || is_test_file(source.file) {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (index, line) in source.text.split('\n').enumerate() {
        if let Some(found) = NETWORK_HOSTS.iter().find_map(|pattern| pattern.find(line)) {
            hits.push(Hit {
                line: index + 1,
                allow_lines: Vec::new(),
                message: format!("names the governed endpoint \"{}\"; only its owning module may", found.as_str()),
            });
        }
    }
    if hits.is_empty() && OPENROUTER_PATH.is_match(source.text) {
        for (index, line) in source.text.split('\n').enumerate() {
            if OPENROUTER_BASE.is_match(line) {
                hits.push(Hit {
                    line: index + 1,
                    allow_lines: Vec::new(),
                    message:
                        "joins the OpenRouter API base with a /models or /benchmarks path; only the catalog owners may"
                            .to_owned(),
                });
            }
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// Token structure helpers shared by several rules.

/// One call expression.
#[derive(Debug, Clone)]
struct Call {
    callee: String,
    callee_index: usize,
    open: usize,
    close: usize,
    line: usize,
    receiver: Option<usize>,
}

const CALL_KEYWORDS: [&str; 12] =
    ["if", "for", "while", "switch", "catch", "function", "return", "typeof", "void", "await", "with", "do"];

fn matching_forward(tokens: &[Token], open: usize, opening: &str, closing: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != TokenKind::Punct {
            continue;
        }
        if token.value == opening {
            depth += 1;
        } else if token.value == closing {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn matching_backward(tokens: &[Token], close: usize, opening: &str, closing: &str) -> Option<usize> {
    let mut depth = 0usize;
    for index in (0..=close).rev() {
        let token = &tokens[index];
        if token.kind != TokenKind::Punct {
            continue;
        }
        if token.value == closing {
            depth += 1;
        } else if token.value == opening {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn calls(tokens: &[Token]) -> Vec<Call> {
    let mut calls = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Punct || token.value != "(" || index == 0 {
            continue;
        }
        let Some(previous) = tokens.get(index - 1) else { continue };
        let (callee, callee_index) = if previous.kind == TokenKind::Ident
            && !CALL_KEYWORDS.contains(&previous.value.as_str())
        {
            if tokens.get(index - 2).is_some_and(|token| token.kind == TokenKind::Ident && token.value == "function") {
                continue;
            }
            (previous.value.clone(), index - 1)
        } else if previous.kind == TokenKind::Ident {
            // `if (`, `for (`, `while (` and friends are statements, not calls.
            continue;
        } else {
            // A parenthesised, computed or non-null callee: `handlers.get("x")!(...)`,
            // `(fn)(...)`, `table[key](...)`. The TS AST sees these as call expressions with an
            // empty callee name, and its origin index uses them as such.
            if !matches!(previous.value.as_str(), ")" | "]" | "!" | ">" | "?." | "?") {
                continue;
            }
            (String::new(), index)
        };
        let Some(close) = matching_forward(tokens, index, "(", ")") else { continue };
        // A method/type signature (`listen(port?): Promise<void>;`, `readFile(file) { ... }`) is
        // not a call: the checker only follows CallExpressions.
        let signature = tokens
            .get(close + 1)
            .is_some_and(|token| token.kind == TokenKind::Punct && matches!(token.value.as_str(), ":" | "{"));
        let statement_like = match callee_index.checked_sub(1).and_then(|before| tokens.get(before)) {
            None => true,
            Some(before) => {
                (before.kind == TokenKind::Punct && matches!(before.value.as_str(), "{" | "}" | ";" | ","))
                    || before.line < token.line
            }
        };
        if !callee.is_empty() && signature && statement_like {
            continue;
        }
        // `a.b(` and `a?.b(` are both property-access callees in the TS AST.
        let receiver = (!callee.is_empty()
            && index >= 2
            && tokens[index - 2].kind == TokenKind::Punct
            && matches!(tokens[index - 2].value.as_str(), "." | "?."))
        .then(|| postfix_start(tokens, index - 2))
        .flatten();
        // The TS checker reports a call at the start of the whole call expression (its receiver).
        let line = receiver.map_or(tokens[callee_index].line, |start| tokens[start].line);
        calls.push(Call { callee, callee_index, open: index, close, line, receiver });
    }
    calls
}

/// The first token index of the postfix expression that ends at `end` (exclusive).
fn postfix_start(tokens: &[Token], end: usize) -> Option<usize> {
    if end == 0 {
        return None;
    }
    let last = &tokens[end - 1];
    // A non-null assertion (`this.server!.listen`) belongs to the expression it follows.
    if last.kind == TokenKind::Punct && last.value == "!" {
        return postfix_start(tokens, end - 1);
    }
    let mut start = match last.kind {
        TokenKind::Ident => end - 1,
        TokenKind::Punct if last.value == ")" => {
            let open = matching_backward(tokens, end - 1, "(", ")")?;
            if open > 0 && tokens[open - 1].kind == TokenKind::Ident { postfix_start(tokens, open)? } else { open }
        }
        TokenKind::Punct if last.value == "]" => {
            let open = matching_backward(tokens, end - 1, "[", "]")?;
            if open > 0 && tokens[open - 1].kind == TokenKind::Ident { postfix_start(tokens, open)? } else { open }
        }
        _ => return None,
    };
    if start >= 2
        && tokens[start - 1].kind == TokenKind::Punct
        && (tokens[start - 1].value == "." || tokens[start - 1].value == "?.")
    {
        start = postfix_start(tokens, start - 1)?;
    }
    Some(start)
}

/// The end (exclusive) of the initializer starting at `start`: a `;` at depth zero, a closing
/// brace of an enclosing call/array, or the next line's statement keyword.
fn expression_end(tokens: &[Token], start: usize) -> usize {
    let mut depth = 0i32;
    let mut index = start;
    let start_line = tokens.get(start).map_or(0, |token| token.line);
    while index < tokens.len() {
        let token = &tokens[index];
        if token.kind == TokenKind::Punct {
            match token.value.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    if depth == 0 {
                        return index;
                    }
                    depth -= 1;
                }
                ";" if depth == 0 => return index,
                "," if depth == 0 => return index,
                _ => {}
            }
        }
        if depth == 0
            && token.line > start_line
            && token.kind == TokenKind::Ident
            && matches!(
                token.value.as_str(),
                "const"
                    | "let"
                    | "var"
                    | "function"
                    | "export"
                    | "import"
                    | "return"
                    | "if"
                    | "for"
                    | "while"
                    | "class"
            )
        {
            return index;
        }
        index += 1;
    }
    index
}

/// Arguments of one call, as token index ranges.
fn arguments(tokens: &[Token], open: usize, close: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = open + 1;
    let mut depth = 0i32;
    let mut index = start;
    while index < close {
        let token = &tokens[index];
        if token.kind == TokenKind::Punct {
            match token.value.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                "," if depth == 0 => {
                    ranges.push((start, index));
                    start = index + 1;
                }
                _ => {}
            }
        }
        index += 1;
    }
    if start < close {
        ranges.push((start, close));
    }
    ranges
}

fn names_source_path(
    source: &Source<'_>,
    start: usize,
    end: usize,
    origins: &HashMap<String, Vec<(usize, usize)>>,
    depth: usize,
    seen: &mut HashSet<(usize, usize)>,
) -> bool {
    if depth > 4 || !seen.insert((start, end)) {
        return false;
    }
    let tokens = &source.lexed.tokens;
    for token in tokens.iter().take(end).skip(start) {
        if matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk) && is_source_path(&token.value) {
            return true;
        }
    }
    for (index, token) in tokens.iter().enumerate().take(end).skip(start) {
        if token.kind != TokenKind::Ident {
            continue;
        }
        let property_name = index > start
            && tokens[index - 1].kind == TokenKind::Punct
            && (tokens[index - 1].value == "." || tokens[index - 1].value == "?.");
        if property_name || CALL_KEYWORDS.contains(&token.value.as_str()) {
            continue;
        }
        if let Some(spans) = origins.get(&token.value) {
            for (span_start, span_end) in spans {
                if names_source_path(source, *span_start, *span_end, origins, depth + 1, seen) {
                    return true;
                }
            }
        }
    }
    false
}

static PRODUCTION_SOURCE_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.(?:tsx?|[cm]ts|css)$").expect("production source regex"));
static NOT_PRODUCTION_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.(?:test|spec)\.|\.d\.ts$|fixture").expect("test path regex"));

fn is_source_path(value: &str) -> bool {
    PRODUCTION_SOURCE_PATH.is_match(value) && !NOT_PRODUCTION_PATH.is_match(value)
}

fn add_parameter_origins(
    tokens: &[Token],
    calls_by_name: &HashMap<&str, Vec<&Call>>,
    name: &str,
    params: &[(usize, usize)],
    origins: &mut HashMap<String, Vec<(usize, usize)>>,
) {
    for (position, (start, _)) in params.iter().enumerate() {
        let Some(parameter) = tokens.get(*start) else { continue };
        if parameter.kind != TokenKind::Ident {
            continue;
        }
        for call in calls_by_name.get(name).into_iter().flatten() {
            if let Some((arg_start, arg_end)) = arguments(tokens, call.open, call.close).get(position) {
                origins.entry(parameter.value.clone()).or_default().push((*arg_start, *arg_end));
            }
        }
    }
}

fn origin_index(source: &Source<'_>) -> HashMap<String, Vec<(usize, usize)>> {
    let tokens = &source.lexed.tokens;
    let calls = calls(tokens);
    let mut calls_by_name: HashMap<&str, Vec<&Call>> = HashMap::new();
    for call in &calls {
        calls_by_name.entry(call.callee.as_str()).or_default().push(call);
    }
    let mut origins: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for index in 0..tokens.len() {
        if tokens[index].kind != TokenKind::Ident || !matches!(tokens[index].value.as_str(), "const" | "let" | "var") {
            continue;
        }
        let Some(name_token) = tokens.get(index + 1) else { continue };
        if name_token.kind != TokenKind::Ident {
            continue;
        }
        let name = name_token.value.clone();
        if source.is_punct(index + 2, "=") {
            let start = index + 3;
            let end = expression_end(tokens, start);
            if start < end {
                origins.entry(name.clone()).or_default().push((start, end));
            }
            // `const read = (file) => ...` / `const read = function (file) ...`
            if let Some(params) = parameter_ranges(tokens, start) {
                add_parameter_origins(tokens, &calls_by_name, &name, &params, &mut origins);
            }
        } else if source.is_ident(index + 2, "of") || source.is_ident(index + 2, "in") {
            let start = index + 3;
            let mut end = start;
            let mut depth = 0i32;
            while end < tokens.len() {
                if tokens[end].kind == TokenKind::Punct {
                    match tokens[end].value.as_str() {
                        "(" | "[" | "{" => depth += 1,
                        ")" | "]" | "}" => {
                            if depth == 0 {
                                break;
                            }
                            depth -= 1;
                        }
                        _ => {}
                    }
                }
                end += 1;
            }
            origins.entry(name).or_default().push((start, end));
        }
    }
    for index in 0..tokens.len() {
        if !source.is_ident(index, "function") {
            continue;
        }
        let Some(name_token) = tokens.get(index + 1) else { continue };
        if name_token.kind != TokenKind::Ident {
            continue;
        }
        let name = name_token.value.clone();
        if source.is_punct(index + 2, "(")
            && let Some(close) = matching_forward(tokens, index + 2, "(", ")")
        {
            let params = arguments(tokens, index + 2, close);
            add_parameter_origins(tokens, &calls_by_name, &name, &params, &mut origins);
        }
    }
    // The TS origin index names an arrow or anonymous function's parameters by their owner's
    // declaration name; when there is none (a property, a callback), a property-call receiver
    // (`paths.map((file) => read(file))` -> `paths`) or a call with an empty callee name
    // supplies them.
    for index in 0..tokens.len() {
        if tokens[index].kind == TokenKind::Punct && tokens[index].value == "=>" {
            let Some((params, named)) = arrow_parameters(tokens, index) else { continue };
            if named {
                continue;
            }
            // A callback argument: the TS index takes a property call's receiver and stops there
            // (an argument of a plain call gets no origin).
            if let Some(receiver) = enclosing_call(tokens, index) {
                if let Some((receiver_start, receiver_end)) = receiver {
                    for (start, _) in &params {
                        if let Some(parameter) = tokens.get(*start)
                            && parameter.kind == TokenKind::Ident
                        {
                            origins.entry(parameter.value.clone()).or_default().push((receiver_start, receiver_end));
                        }
                    }
                }
                continue;
            }
            add_parameter_origins(tokens, &calls_by_name, "", &params, &mut origins);
        }
        if source.is_ident(index, "function") && source.is_punct(index + 1, "(") {
            let named = index >= 2 && source.is_punct(index - 1, "=") && tokens[index - 2].kind == TokenKind::Ident;
            if named {
                continue;
            }
            if let Some(close) = matching_forward(tokens, index + 1, "(", ")") {
                let params = arguments(tokens, index + 1, close);
                add_parameter_origins(tokens, &calls_by_name, "", &params, &mut origins);
            }
        }
    }
    origins
}

/// When the arrow at `arrow` is an argument of a call: `Some(Some(receiver))` for a property call
/// (`receiver.method(arg)`, the receiver's token range as the TS origin index uses it for callback
/// parameters), `Some(None)` for any other call, `None` when it is not a call argument.
fn enclosing_call(tokens: &[Token], arrow: usize) -> Option<Option<(usize, usize)>> {
    let before = arrow.checked_sub(1)?;
    // Start scanning before the arrow's own parameter list (and an `async` keyword), so the first
    // unmatched `(` is the call the arrow is an argument of.
    let mut params_start = if tokens[before].kind == TokenKind::Punct && tokens[before].value == ")" {
        matching_backward(tokens, before, "(", ")")?
    } else {
        before
    };
    if params_start > 0
        && tokens[params_start - 1].kind == TokenKind::Ident
        && tokens[params_start - 1].value == "async"
    {
        params_start -= 1;
    }
    let mut depth = 0i32;
    let mut open = None;
    for index in (0..params_start).rev() {
        let token = &tokens[index];
        if token.kind != TokenKind::Punct {
            continue;
        }
        match token.value.as_str() {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" => {
                if depth == 0 {
                    if token.value == "(" {
                        open = Some(index);
                    }
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    let open = open?;
    let callee = tokens.get(open.checked_sub(1)?)?;
    let is_call = match callee.kind {
        TokenKind::Ident => !CALL_KEYWORDS.contains(&callee.value.as_str()),
        TokenKind::Punct => matches!(callee.value.as_str(), ")" | "]" | "!"),
        _ => false,
    };
    if !is_call {
        return None;
    }
    if callee.kind == TokenKind::Ident
        && open >= 2
        && tokens[open - 2].kind == TokenKind::Punct
        && matches!(tokens[open - 2].value.as_str(), "." | "?.")
    {
        return Some(postfix_start(tokens, open - 2).map(|start| (start, open - 2)));
    }
    Some(None)
}

/// The parameters of the arrow whose `=>` is at `arrow`, and whether its owner names it.
fn arrow_parameters(tokens: &[Token], arrow: usize) -> Option<(Vec<(usize, usize)>, bool)> {
    let before = arrow.checked_sub(1)?;
    let named_before = |index: usize| {
        index >= 2
            && tokens[index - 1].kind == TokenKind::Punct
            && tokens[index - 1].value == "="
            && tokens[index - 2].kind == TokenKind::Ident
    };
    if tokens[before].kind == TokenKind::Punct && tokens[before].value == ")" {
        let open = matching_backward(tokens, before, "(", ")")?;
        let async_named = open >= 2
            && tokens[open - 1].kind == TokenKind::Ident
            && tokens[open - 1].value == "async"
            && named_before(open - 1);
        return Some((arguments(tokens, open, before), named_before(open) || async_named));
    }
    if tokens[before].kind == TokenKind::Ident {
        return Some((vec![(before, before + 1)], named_before(before)));
    }
    None
}

/// The parameter ranges of a function expression or declaration at `start`.
fn parameter_ranges(tokens: &[Token], start: usize) -> Option<Vec<(usize, usize)>> {
    if tokens.get(start).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "(") {
        let close = matching_forward(tokens, start, "(", ")")?;
        if tokens.get(close + 1).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "=>") {
            return Some(arguments(tokens, start, close));
        }
    }
    if tokens.get(start).is_some_and(|token| token.kind == TokenKind::Ident && token.value == "function") {
        let mut open = start + 1;
        if tokens.get(open).is_some_and(|token| token.kind == TokenKind::Ident) {
            open += 1;
        }
        if tokens.get(open).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "(") {
            let close = matching_forward(tokens, open, "(", ")")?;
            return Some(arguments(tokens, open, close));
        }
    }
    // `const read = file => ...`
    if tokens.get(start).is_some_and(|token| token.kind == TokenKind::Ident)
        && tokens.get(start + 1).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "=>")
    {
        return Some(vec![(start, start + 1)]);
    }
    None
}

fn no_source_grep_test(source: &Source<'_>) -> Vec<Hit> {
    if !is_test_file(source.file) || !is_code_file(source.file) || !source.text.contains("readFile") {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    let calls = calls(tokens);
    let mut asserts = false;
    for call in &calls {
        if matches!(call.callee.as_str(), "match" | "doesNotMatch" | "includes") {
            asserts = true;
        }
        if call.callee == "test"
            && call.callee_index >= 2
            && tokens[call.callee_index - 1].value == "."
            && tokens[call.callee_index - 2].kind == TokenKind::Regex
        {
            asserts = true;
        }
    }
    if !asserts {
        return Vec::new();
    }
    let origins = origin_index(source);
    for call in &calls {
        if !matches!(call.callee.as_str(), "readFileSync" | "readFile") {
            continue;
        }
        let Some((start, end)) = arguments(tokens, call.open, call.close).into_iter().next() else { continue };
        if names_source_path(source, start, end, &origins, 0, &mut HashSet::new()) {
            return vec![Hit {
                line: call.line,
                allow_lines: Vec::new(),
                message: "reads production source and greps it; test the behavior instead".to_owned(),
            }];
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------------------------
// literal-motion

static TOKEN_DEFINITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"--(?:motion|ease)-[\w-]*["']?\s*:[^;]*$"#).expect("token definition regex"));
const MOTION_MESSAGE: &str =
    "uses a literal cubic-bezier(); use a motion token (var(--motion-easing), ease-standard, ease-emphasized)";

/// CSS lines with `/* */` comment content blanked, skipping quoted strings; line count preserved.
fn css_code_lines(text: &str) -> Vec<String> {
    let mut in_comment = false;
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let characters: Vec<char> = line.chars().collect();
        let mut code = String::new();
        let mut quote: Option<char> = None;
        let mut index = 0usize;
        while index < characters.len() {
            let character = characters[index];
            if in_comment {
                if character == '*' && characters.get(index + 1) == Some(&'/') {
                    in_comment = false;
                    index += 2;
                    continue;
                }
                index += 1;
                continue;
            }
            if let Some(active) = quote {
                code.push(character);
                if character == '\\' {
                    if let Some(next) = characters.get(index + 1) {
                        code.push(*next);
                        index += 2;
                        continue;
                    }
                } else if character == active {
                    quote = None;
                }
                index += 1;
                continue;
            }
            if character == '"' || character == '\'' {
                quote = Some(character);
                code.push(character);
                index += 1;
                continue;
            }
            if character == '/' && characters.get(index + 1) == Some(&'*') {
                in_comment = true;
                index += 2;
                continue;
            }
            code.push(character);
            index += 1;
        }
        lines.push(code);
    }
    lines
}

fn literal_motion(source: &Source<'_>) -> Vec<Hit> {
    static MOTION_FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^renderer/.*\.(?:css|ts|tsx)$").expect("motion file regex"));
    if !MOTION_FILE.is_match(source.file) || is_test_file(source.file) || !source.text.contains("cubic-bezier(") {
        return Vec::new();
    }
    let mut hits = Vec::new();
    if source.file.ends_with(".css") {
        for (index, line) in css_code_lines(source.text).iter().enumerate() {
            let mut at = line.find("cubic-bezier(");
            while let Some(position) = at {
                if !TOKEN_DEFINITION.is_match(&line[..position]) {
                    hits.push(Hit { line: index + 1, allow_lines: Vec::new(), message: MOTION_MESSAGE.to_owned() });
                }
                at = line[position + 1..].find("cubic-bezier(").map(|next| next + position + 1);
            }
        }
        return hits;
    }
    for (index, token) in source.lexed.tokens.iter().enumerate() {
        if !matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk) {
            continue;
        }
        let property_header = index >= 2
            && source.is_punct(index - 1, ":")
            && source.token(index - 2).is_some_and(|name| {
                matches!(name.kind, TokenKind::Ident | TokenKind::String)
                    && (name.value.starts_with("--motion-") || name.value.starts_with("--ease-"))
            });
        if property_header {
            continue;
        }
        let mut at = token.value.find("cubic-bezier(");
        while let Some(position) = at {
            let line_start = token.value[..position].rfind('\n').map_or(0, |value| value + 1);
            let prefix = &token.value[line_start..position];
            if !TOKEN_DEFINITION.is_match(prefix) {
                let line = token.line + token.value[..position].matches('\n').count();
                hits.push(Hit { line, allow_lines: Vec::new(), message: MOTION_MESSAGE.to_owned() });
            }
            at = token.value[position + 1..].find("cubic-bezier(").map(|next| next + position + 1);
        }
    }
    hits.sort_by_key(|hit| hit.line);
    hits
}

// ---------------------------------------------------------------------------------------------
// default-session-owner

static DEFAULT_SESSION_OWNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^main/services/default-session-[\w-]+\.ts$").expect("owner regex"));
static MAIN_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^main/.*\.(?:[cm]?ts|tsx)$").expect("main code regex"));

fn is_default_session(receiver: (usize, usize), aliases: &HashSet<String>, source: &Source<'_>) -> bool {
    let tokens = &source.lexed.tokens;
    let (mut start, mut end) = receiver;
    while start < end
        && tokens.get(start).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "(")
        && matching_forward(tokens, start, "(", ")") == Some(end - 1)
    {
        start += 1;
        end -= 1;
    }
    while start < end && tokens.get(end - 1).is_some_and(|token| token.kind == TokenKind::Punct && token.value == "!") {
        end -= 1;
    }
    if start >= end {
        return false;
    }
    if start + 1 == end {
        return tokens[start].kind == TokenKind::Ident && aliases.contains(&tokens[start].value);
    }
    if end >= 2 && tokens[end - 1].kind == TokenKind::Ident && tokens[end - 2].kind == TokenKind::Punct {
        if tokens[end - 2].value == "." && tokens[end - 1].value == "defaultSession" {
            return true;
        }
        if tokens[end - 2].value == "." && tokens[end - 1].value == "session" {
            let owner_start = postfix_start(tokens, end - 2).unwrap_or(start);
            let owner = &tokens[owner_start..end - 2];
            return owner.last().is_some_and(|token| token.kind == TokenKind::Ident && token.value == "webContents");
        }
    }
    if tokens[end - 1].kind == TokenKind::Punct
        && tokens[end - 1].value == ")"
        && let Some(open) = matching_backward(tokens, end - 1, "(", ")")
        && open > start
        && tokens[open - 1].kind == TokenKind::Ident
        && tokens[open - 1].value == "fromPartition"
    {
        let args = arguments(tokens, open, end - 1);
        return args.len() == 1
            && args[0].0 + 1 == args[0].1
            && tokens[args[0].0].kind == TokenKind::String
            && tokens[args[0].0].value.is_empty();
    }
    false
}

fn default_session_owner(source: &Source<'_>) -> Vec<Hit> {
    if !MAIN_CODE.is_match(source.file)
        || is_test_file(source.file)
        || DEFAULT_SESSION_OWNER.is_match(source.file)
        || !(source.text.contains("defaultSession")
            || source.text.contains("fromPartition")
            || source.text.contains(".session"))
    {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    let calls = calls(tokens);
    let mut aliases = HashSet::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Ident || !matches!(token.value.as_str(), "const" | "let" | "var") {
            continue;
        }
        let Some(name) = tokens.get(index + 1) else { continue };
        if name.kind != TokenKind::Ident || !source.is_punct(index + 2, "=") {
            continue;
        }
        let start = index + 3;
        let end = expression_end(tokens, start);
        if start < end && is_default_session((start, end), &aliases, source) {
            aliases.insert(name.value.clone());
        }
    }
    const PERMISSION_SETTERS: [&str; 4] = [
        "setPermissionCheckHandler",
        "setPermissionRequestHandler",
        "setDisplayMediaRequestHandler",
        "setDevicePermissionHandler",
    ];
    const WEB_REQUEST_METHODS: [&str; 8] = [
        "onBeforeRequest",
        "onBeforeSendHeaders",
        "onSendHeaders",
        "onHeadersReceived",
        "onResponseStarted",
        "onBeforeRedirect",
        "onCompleted",
        "onErrorOccurred",
    ];
    const SESSION_EVENTS: [&str; 4] = ["will-download", "select-hid-device", "select-serial-port", "select-usb-device"];
    const LISTEN_METHODS: [&str; 5] = ["on", "once", "addListener", "prependListener", "prependOnceListener"];
    let mut hits = Vec::new();
    for call in &calls {
        let Some(receiver_start) = call.receiver else { continue };
        let receiver = (receiver_start, call.callee_index.saturating_sub(1));
        let hit = if PERMISSION_SETTERS.contains(&call.callee.as_str()) {
            is_default_session(receiver, &aliases, source)
        } else if WEB_REQUEST_METHODS.contains(&call.callee.as_str()) {
            let tokens = &source.lexed.tokens;
            let end = receiver.1;
            let is_web_request = end >= 2
                && tokens[end - 1].kind == TokenKind::Ident
                && tokens[end - 1].value == "webRequest"
                && tokens[end - 2].value == ".";
            if is_web_request {
                let owner_start = postfix_start(tokens, end - 2).unwrap_or(receiver_start);
                is_default_session((owner_start, end - 2), &aliases, source)
            } else {
                false
            }
        } else if LISTEN_METHODS.contains(&call.callee.as_str()) {
            let first = arguments(tokens, call.open, call.close).into_iter().next();
            match first {
                Some((start, end)) if start + 1 == end => {
                    let event = &tokens[start];
                    event.kind == TokenKind::String
                        && SESSION_EVENTS.contains(&event.value.as_str())
                        && is_default_session(receiver, &aliases, source)
                }
                _ => false,
            }
        } else {
            false
        };
        if hit {
            hits.push(Hit {
                line: call.line,
                allow_lines: Vec::new(),
                message: format!(
                    "{} on the default session; register through default-session-web-request.ts or default-session-permissions.ts",
                    call.callee
                ),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// loopback-listen-registered

fn loopback_listen_registered(source: &Source<'_>) -> Vec<Hit> {
    if !MAIN_CODE.is_match(source.file) || is_test_file(source.file) || source.file.contains("fixture") {
        return Vec::new();
    }
    if !source.text.contains(".listen(") {
        return Vec::new();
    }
    let calls = calls(&source.lexed.tokens);
    let mut listens = Vec::new();
    let mut registers = false;
    for call in &calls {
        // Only `<receiver>.listen(...)` counts: the TS rule matches property-access callees, not a
        // local `listen(server)` helper or a `listen()` method declaration.
        if call.callee == "listen" && call.receiver.is_some() {
            listens.push(call.line);
        }
        if matches!(call.callee.as_str(), "registerListeningPort" | "registerLoopbackUrlPort") {
            registers = true;
        }
        if call.callee == "add"
            && call.receiver.is_some_and(|start| {
                let tokens = &source.lexed.tokens;
                start + 2 == call.callee_index
                    && tokens[start].kind == TokenKind::Ident
                    && tokens[start].value == "aidenLoopbackPorts"
            })
        {
            registers = true;
        }
    }
    if registers {
        return Vec::new();
    }
    listens
        .into_iter()
        .map(|line| Hit {
            line,
            allow_lines: Vec::new(),
            message: "listens without registering the port as Aiden's own; call registerListeningPort (main/services/loopback-ports.ts) or allowlist it with a reason"
                .to_owned(),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// no-local-structural-guard

static STRUCTURAL_GUARD_PREFILTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:isRecord|ownRecord|plainRecord|isPlainRecord|isPlainObject|plainObject|exactKeys|hasExactKeys|hasOnlyKeys|hasExactObjectKeys|isUnproxiedPlainObject|snapshotPlainRecord|snapshotPlainDataRecord|snapshotExactPlainRecord)\b",
    )
    .expect("guard prefilter")
});

fn is_structural_guard(name: &str) -> bool {
    matches!(
        name,
        "isRecord"
            | "ownRecord"
            | "plainRecord"
            | "isPlainRecord"
            | "isPlainObject"
            | "plainObject"
            | "exactKeys"
            | "hasExactKeys"
            | "hasOnlyKeys"
            | "hasExactObjectKeys"
            | "isUnproxiedPlainObject"
            | "snapshotPlainRecord"
            | "snapshotPlainDataRecord"
            | "snapshotExactPlainRecord"
    )
}

fn no_local_structural_guard(source: &Source<'_>) -> Vec<Hit> {
    static GUARD_FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:main|renderer)/.*\.tsx?$").expect("guard file regex"));
    if !GUARD_FILE.is_match(source.file)
        || source.file.ends_with(".d.ts")
        || is_test_file(source.file)
        || matches!(source.file, "main/shared/guards.ts" | "main/shared/plain-record.ts")
        || source.file.starts_with("main/services/web-search-")
        || !STRUCTURAL_GUARD_PREFILTER.is_match(source.text)
    {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    let mut hits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Ident || !is_structural_guard(&token.value) {
            continue;
        }
        let function_declaration = source.is_ident(index.wrapping_sub(1), "function");
        let variable_initializer = (source.is_ident(index.wrapping_sub(1), "const")
            || source.is_ident(index.wrapping_sub(1), "let")
            || source.is_ident(index.wrapping_sub(1), "var"))
            && source.is_punct(index + 1, "=")
            && (source.is_punct(index + 2, "(")
                || source.is_ident(index + 2, "function")
                || (tokens.get(index + 2).is_some_and(|token| token.kind == TokenKind::Ident)
                    && source.is_punct(index + 3, "=>")));
        if function_declaration || variable_initializer {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: format!(
                    "declares local structural guard \"{}\"; import from main/shared/guards.ts or main/shared/plain-record.ts",
                    token.value
                ),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// shared-ipc-contracts

static SHARED_IPC_CONTRACT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^renderer/shared/ipc-[a-z0-9-]+-contracts\.ts$").expect("shared contract regex"));
static SHARED_IPC_CONTRACT_SPECIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|/)ipc-[a-z0-9-]+-contracts(?:\.js)?$").expect("shared contract specifier regex")
});
static RELATIVE_JS_SPECIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\.{1,2}/.+\.js$").expect("relative js regex"));

const UNIFIED_MAIN_IPC_FILES: [&str; 7] = [
    "main/services/types.ts",
    "main/services/codex-provider.ts",
    "main/services/provider-auth-flow-core.ts",
    "main/services/git.ts",
    "main/services/workspace-files.ts",
    "main/services/hook-blocked-prompt.ts",
    "main/services/subagents/subagent-model-selection.ts",
];

/// One top-level statement's token range.
#[derive(Debug, Clone, Copy)]
struct Statement {
    start: usize,
    end: usize,
}

fn statement_end(tokens: &[Token], start: usize) -> usize {
    let block_declaration =
        tokens.get(start + 1).is_some_and(|token| {
            token.kind == TokenKind::Ident
                && matches!(token.value.as_str(), "interface" | "class" | "enum" | "function" | "namespace")
        }) || (tokens.get(start + 1).is_some_and(|token| token.kind == TokenKind::Ident && token.value == "default")
            && tokens.get(start + 2).is_some_and(|token| {
                token.kind == TokenKind::Ident && matches!(token.value.as_str(), "class" | "function")
            }));
    let mut depth = 0i32;
    let mut index = start;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.kind == TokenKind::Punct {
            match token.value.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth -= 1;
                    if depth == 0 && token.value == "}" && block_declaration {
                        return index + 1;
                    }
                }
                ";" if depth == 0 => return index + 1,
                _ => {}
            }
        }
        index += 1;
    }
    index
}

fn statements(tokens: &[Token]) -> Vec<Statement> {
    let mut result = Vec::new();
    let mut start = 0usize;
    while start < tokens.len() {
        let end = statement_end(tokens, start).max(start + 1);
        result.push(Statement { start, end: end.min(tokens.len()) });
        start = end;
    }
    result
}

fn statement_specifier(source: &Source<'_>, statement: Statement) -> Option<usize> {
    let tokens = &source.lexed.tokens;
    for index in statement.start..statement.end {
        if source.is_ident(index, "from") && index + 1 < statement.end && tokens[index + 1].kind == TokenKind::String {
            return Some(index + 1);
        }
    }
    None
}

fn named_export_elements(source: &Source<'_>, statement: Statement) -> Vec<(usize, usize, usize)> {
    // (exported name token, local name token, start token of the element)
    let tokens = &source.lexed.tokens;
    let mut cursor = statement.start + 1;
    if source.is_ident(cursor, "type") {
        cursor += 1;
    }
    if !source.is_punct(cursor, "{") {
        return Vec::new();
    }
    let Some(close) = matching_forward(tokens, cursor, "{", "}") else { return Vec::new() };
    let mut elements = Vec::new();
    let mut index = cursor + 1;
    while index < close {
        let start = index;
        let mut first = None;
        let mut last = None;
        while index < close && !source.is_punct(index, ",") {
            if let Some(token) = tokens.get(index)
                && token.kind == TokenKind::Ident
            {
                if first.is_none() {
                    first = Some(index);
                }
                last = Some(index);
                index += 1;
                continue;
            }
            index += 1;
        }
        if let (Some(first), Some(last)) = (first, last) {
            elements.push((last, first, start));
        }
        index += 1;
    }
    elements
}

fn resolve_relative_source_path(from_file: &str, specifier: &str, files: &[(String, String)]) -> Option<String> {
    resolve_relative_path(from_file, specifier, &|path| files.iter().any(|(known, _)| known == path))
}

fn resolve_relative_path(from_file: &str, specifier: &str, exists: &dyn Fn(&str) -> bool) -> Option<String> {
    if !specifier.starts_with('.') {
        return None;
    }
    let base = from_file.rsplit_once('/').map_or("", |(dir, _)| dir);
    let joined = if base.is_empty() { specifier.to_owned() } else { format!("{base}/{specifier}") };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let exact = parts.join("/");
    if exists(&exact) {
        return Some(exact);
    }
    if let Some(stem) = exact.strip_suffix(".js")
        && exists(&format!("{stem}.ts"))
    {
        return Some(format!("{stem}.ts"));
    }
    None
}

/// Whether the statement is `export * from "<specifier>"` (no export clause: not `export * as ns`).
fn is_star_reexport(source: &Source<'_>, statement: Statement) -> bool {
    let mut cursor = statement.start + 1;
    if source.is_ident(cursor, "type") {
        cursor += 1;
    }
    source.is_punct(cursor, "*") && source.is_ident(cursor + 1, "from")
}

/// Whether `file` is a shared IPC contract module (`renderer/shared/ipc-*-contracts.ts`, not a test).
pub(crate) fn is_shared_ipc_contract(file: &str) -> bool {
    SHARED_IPC_CONTRACT.is_match(file) && !is_test_file(file)
}

/// The main-process files whose IPC symbols `renderer/lib/types.ts` must not redeclare.
pub(crate) fn unified_main_ipc_files() -> &'static [&'static str] {
    &UNIFIED_MAIN_IPC_FILES
}

/// The targets of `file`'s top-level `export * from "./x.js"` statements that `exists` knows
/// (the edges of the staged run's index IPC reachability graph).
pub(crate) fn star_reexport_targets(file: &str, text: &str, exists: &dyn Fn(&str) -> bool) -> Vec<String> {
    if !text.contains("export") {
        return Vec::new();
    }
    let lexed = super::lexer::lex(text);
    let source = Source { file, text, lines: Vec::new(), lexed: &lexed, files: &[] };
    let tokens = &lexed.tokens;
    statements(tokens)
        .into_iter()
        .filter(|statement| source.is_ident(statement.start, "export") && is_star_reexport(&source, *statement))
        .filter_map(|statement| statement_specifier(&source, statement))
        .filter_map(|specifier| resolve_relative_path(file, &tokens[specifier].value, exists))
        .collect()
}

fn exposed_and_declared_names(
    file: &str,
    files: &[(String, String)],
    exported_only: bool,
    visited: &mut HashSet<String>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    if !visited.insert(file.to_owned()) {
        return names;
    }
    let Some((_, text)) = files.iter().find(|(path, _)| path == file) else { return names };
    let lexed = super::lexer::lex(text);
    let tokens = &lexed.tokens;
    let source = Source { file, text, lines: text.split('\n').collect(), lexed: &lexed, files };
    for statement in statements(tokens) {
        let exported = source.is_ident(statement.start, "export");
        let keyword_index = if exported { statement.start + 1 } else { statement.start };
        let Some(keyword) = tokens.get(keyword_index) else { continue };
        if keyword.kind != TokenKind::Ident {
            continue;
        }
        let callable = matches!(keyword.value.as_str(), "class" | "function");
        if (exported_only || callable) && !exported {
            continue;
        }
        match keyword.value.as_str() {
            "interface" | "class" | "type" | "enum" | "function" => {
                if let Some(name) = tokens.get(keyword_index + 1)
                    && name.kind == TokenKind::Ident
                    && !(keyword.value == "type" && matches!(name.value.as_str(), "of" | "from"))
                {
                    names.insert(name.value.clone());
                }
            }
            "const" | "let" | "var" => {
                if let Some(name) = tokens.get(keyword_index + 1)
                    && name.kind == TokenKind::Ident
                {
                    names.insert(name.value.clone());
                }
            }
            _ => {}
        }
    }
    // Import aliases from shared contract modules, then export declarations.
    let mut shared_origin_by_local: HashMap<String, String> = HashMap::new();
    for statement in statements(tokens) {
        if !source.is_ident(statement.start, "import") {
            continue;
        }
        let Some(specifier_index) = statement_specifier(&source, statement) else { continue };
        let specifier = &tokens[specifier_index].value;
        if !SHARED_IPC_CONTRACT_SPECIFIER.is_match(specifier) {
            continue;
        }
        let Some(open) = (statement.start..specifier_index).find(|index| source.is_punct(*index, "{")) else {
            continue;
        };
        let Some(close) = matching_forward(tokens, open, "{", "}") else { continue };
        let mut index = open + 1;
        while index < close {
            let Some(token) = tokens.get(index) else { break };
            if token.kind != TokenKind::Ident {
                index += 1;
                continue;
            }
            let local = token.value.clone();
            if source.is_ident(index + 1, "as")
                && let Some(alias) = tokens.get(index + 2)
            {
                shared_origin_by_local.insert(alias.value.clone(), local);
                index += 3;
                continue;
            }
            if local != "default" {
                shared_origin_by_local.insert(local.clone(), local);
            }
            index += 1;
        }
    }
    for statement in statements(tokens) {
        if !source.is_ident(statement.start, "export") {
            continue;
        }
        let mut cursor = statement.start + 1;
        if source.is_ident(cursor, "type") {
            cursor += 1;
        }
        let specifier_index = statement_specifier(&source, statement);
        if source.is_punct(cursor, "{") {
            for (exported_name, local_name, _) in named_export_elements(&source, statement) {
                let exported_value = tokens[exported_name].value.clone();
                let local_value = tokens[local_name].value.clone();
                if exported_value != "default" {
                    names.insert(exported_value.clone());
                }
                let from_shared =
                    specifier_index.is_some_and(|index| SHARED_IPC_CONTRACT_SPECIFIER.is_match(&tokens[index].value));
                if from_shared && local_value != "default" {
                    names.insert(local_value);
                } else if !from_shared
                    && specifier_index.is_none()
                    && let Some(origin) = shared_origin_by_local.get(&local_value)
                {
                    names.insert(origin.clone());
                }
            }
        } else if is_star_reexport(&source, statement)
            && let Some(specifier_index) = specifier_index
        {
            let specifier = &tokens[specifier_index].value;
            if let Some(target) = resolve_relative_source_path(file, specifier, files) {
                for name in exposed_and_declared_names(&target, files, true, visited) {
                    names.insert(name);
                }
            }
        }
    }
    names
}

fn shared_ipc_contracts(source: &Source<'_>) -> Vec<Hit> {
    if SHARED_IPC_CONTRACT.is_match(source.file) && !is_test_file(source.file) {
        let tokens = &source.lexed.tokens;
        let mut hits = Vec::new();
        for statement in statements(tokens) {
            let is_import = source.is_ident(statement.start, "import");
            let is_export = source.is_ident(statement.start, "export");
            if !is_import && !is_export {
                continue;
            }
            if is_export {
                let mut cursor = statement.start + 1;
                if source.is_ident(cursor, "type") {
                    cursor += 1;
                }
                let reexport = source.is_punct(cursor, "{") || source.is_punct(cursor, "*");
                if !reexport || statement_specifier(source, statement).is_none() {
                    continue;
                }
            }
            let type_only = source.is_ident(statement.start + 1, "type");
            if !type_only {
                hits.push(Hit {
                    line: tokens[statement.start].line,
                    allow_lines: Vec::new(),
                    message: if is_import {
                        "imports at runtime; shared IPC contract modules must use import type".to_owned()
                    } else {
                        "re-exports at runtime; shared IPC contract modules must use export type".to_owned()
                    },
                });
            }
            if let Some(specifier_index) = statement_specifier(source, statement) {
                let specifier = &tokens[specifier_index].value;
                if !RELATIVE_JS_SPECIFIER.is_match(specifier) {
                    hits.push(Hit {
                        line: tokens[specifier_index].line,
                        allow_lines: Vec::new(),
                        message: format!(
                            "{}{specifier}\"; shared IPC contract modules must use relative .js specifiers (no electron, node:, or package imports)",
                            if is_import { "imports \"" } else { "re-exports from \"" }
                        ),
                    });
                }
            }
        }
        for (index, token) in tokens.iter().enumerate() {
            if (token.kind == TokenKind::Ident && token.value == "import" && source.is_punct(index + 1, "("))
                || (token.kind == TokenKind::Ident && token.value == "require" && source.is_punct(index + 1, "("))
            {
                hits.push(Hit {
                    line: token.line,
                    allow_lines: Vec::new(),
                    message: if token.value == "import" {
                        "uses dynamic import(); shared IPC contract modules must have no runtime imports".to_owned()
                    } else {
                        "uses require(); shared IPC contract modules must have no runtime imports".to_owned()
                    },
                });
            }
        }
        return hits;
    }

    if source.file != "renderer/lib/types.ts" {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    let mut hits = Vec::new();
    for statement in statements(tokens) {
        if !source.is_ident(statement.start, "export") {
            continue;
        }
        let mut cursor = statement.start + 1;
        if source.is_ident(cursor, "type") {
            cursor += 1;
        }
        let specifier_index = statement_specifier(source, statement);
        if source.is_punct(cursor, "{") {
            for (exported_name, local_name, _) in named_export_elements(source, statement) {
                let exported = &tokens[exported_name].value;
                let local = &tokens[local_name].value;
                if exported == "StoredProvider" || local == "StoredProvider" {
                    hits.push(Hit {
                        line: tokens[exported_name].line,
                        allow_lines: Vec::new(),
                        message: "exports StoredProvider; StoredProvider is main-only and must stay unexported from renderer/lib/types.ts"
                            .to_owned(),
                    });
                }
            }
        } else if source.is_punct(cursor, "*")
            && let Some(index) = specifier_index
        {
            static PROVIDER_CONTRACTS: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"/ipc-provider-contracts(?:\.js)?$").expect("provider contracts regex"));
            if PROVIDER_CONTRACTS.is_match(&tokens[index].value) {
                hits.push(Hit {
                    line: tokens[statement.start].line,
                    allow_lines: Vec::new(),
                    message: "wildcard/namespace re-export from ipc-provider-contracts.js would leak main-only StoredProvider; use explicit named exports"
                        .to_owned(),
                });
            }
        }
    }

    let mut owners: HashMap<String, String> = HashMap::new();
    for file in UNIFIED_MAIN_IPC_FILES {
        if !source.files.iter().any(|(path, _)| path == file) {
            continue;
        }
        for name in exposed_and_declared_names(file, source.files, false, &mut HashSet::new()) {
            owners.entry(name).or_insert_with(|| file.to_owned());
        }
    }
    for (path, _) in source.files {
        if !SHARED_IPC_CONTRACT.is_match(path) || is_test_file(path) {
            continue;
        }
        for name in exposed_and_declared_names(path, source.files, true, &mut HashSet::new()) {
            owners.entry(name).or_insert_with(|| path.clone());
        }
    }
    for statement in statements(tokens) {
        let exported = source.is_ident(statement.start, "export");
        let keyword_index = if exported { statement.start + 1 } else { statement.start };
        let Some(keyword) = tokens.get(keyword_index) else { continue };
        if keyword.kind != TokenKind::Ident {
            continue;
        }
        let name_index = match keyword.value.as_str() {
            "interface" | "class" | "enum" | "function" | "type" | "const" | "let" | "var" => keyword_index + 1,
            _ => continue,
        };
        let Some(name) = tokens.get(name_index) else { continue };
        if name.kind != TokenKind::Ident || keyword.value == "type" && (name.value == "of" || name.value == "from") {
            continue;
        }
        if name.value == "StoredProvider" {
            hits.push(Hit {
                line: name.line,
                allow_lines: Vec::new(),
                message: if exported {
                    "exports StoredProvider; StoredProvider is main-only and must stay unexported from renderer/lib/types.ts"
                        .to_owned()
                } else {
                    "declares StoredProvider; StoredProvider is main-only and must stay out of renderer/lib/types.ts".to_owned()
                },
            });
            continue;
        }
        if let Some(owner) = owners.get(&name.value) {
            hits.push(Hit {
                line: name.line,
                allow_lines: Vec::new(),
                message: format!(
                    "redeclares \"{}\" from {owner}; re-export the shared IPC contract instead",
                    name.value
                ),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------
// The three renderer unification rules.

fn string_chunks<'a>(source: &'a Source<'_>) -> impl Iterator<Item = (usize, &'a Token)> + 'a {
    source.lexed.tokens.iter().enumerate().filter(|(index, token)| {
        matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk) && !is_module_specifier(source, *index)
    })
}

static DECORATIVE_STATUS_BORDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^border-(?:[trblxyse]-)?(?:red|status|support|amber|emerald|green|yellow|orange|rose|blue)(?:-|$|/)")
        .expect("decorative border regex")
});

fn no_decorative_status_border(source: &Source<'_>) -> Vec<Hit> {
    if !is_unification_renderer_source(source.file) || !source.text.contains("border-") {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (_, token) in string_chunks(source) {
        let bad = token.value.split_whitespace().find_map(|chunk| {
            let utility = utility_of(chunk)?;
            DECORATIVE_STATUS_BORDER.is_match(&utility).then_some(chunk.to_owned())
        });
        if let Some(bad) = bad {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: format!(
                    "uses decorative status border \"{bad}\"; communicate status with soft semantic fills, labels, or icons instead"
                ),
            });
        }
    }
    hits
}

fn is_focus_visible_variant(part: &str) -> bool {
    part == "focus-visible" || part.ends_with("-focus-visible") || part.contains(":focus-visible")
}

fn stacks_focus_ring(utility: &str) -> bool {
    if utility == "ring" {
        return true;
    }
    match utility.strip_prefix("ring-") {
        Some(rest) => !matches!(rest, "0" | "none" | "transparent"),
        None => false,
    }
}

fn no_stacked_focus_ring(source: &Source<'_>) -> Vec<Hit> {
    if !is_unification_renderer_source(source.file) || !source.text.contains("focus-visible") {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (_, token) in string_chunks(source) {
        let bad = token.value.split_whitespace().find_map(|chunk| {
            if chunk.is_empty() {
                return None;
            }
            let mut parts = split_variants(chunk);
            let utility = parts.pop()?.trim_matches('!').to_owned();
            (parts.iter().any(|part| is_focus_visible_variant(part)) && stacks_focus_ring(&utility))
                .then_some(chunk.to_owned())
        });
        if let Some(bad) = bad {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: format!(
                    "stacks \"{bad}\" over the global --focus-ring outline; rely on the shared neutral focus-visible outline instead"
                ),
            });
        }
    }
    hits
}

static RAW_COLOR_UTILITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:bg|text|border|border-[trblxyse]|ring|ring-offset|outline|divide|fill|stroke|from|via|to|decoration|accent|caret|placeholder)-(?:(?:white|black)(?:$|/)|(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-(?:50|100|200|300|400|500|600|700|800|900|950)(?:$|/)|\[(?:#[0-9a-fA-F]{3,8}|(?:rgba?|hsla?|oklch)\([^\]]+\))\])",
    )
    .expect("raw color regex")
});
static RAW_COLOR_PREFILTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:white|black|slate-|gray-|zinc-|neutral-|stone-|red-|orange-|amber-|yellow-|lime-|green-|emerald-|teal-|cyan-|sky-|blue-|indigo-|violet-|purple-|fuchsia-|pink-|rose-|-\[#|-\[(?:rgba?|hsla?|oklch)\()",
    )
    .expect("raw color prefilter")
});

fn no_raw_color_literal(source: &Source<'_>) -> Vec<Hit> {
    if !is_unification_renderer_source(source.file) || !RAW_COLOR_PREFILTER.is_match(source.text) {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (_, token) in string_chunks(source) {
        let bad = token.value.split_whitespace().find_map(|chunk| {
            let utility = utility_of(chunk)?;
            RAW_COLOR_UTILITY.is_match(&utility).then_some(chunk.to_owned())
        });
        if let Some(bad) = bad {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: format!(
                    "uses raw color utility \"{bad}\"; use Aiden semantic surface, text, or status tokens from renderer/styles.css instead"
                ),
            });
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------------

/// Run every rule over one file.
pub(crate) fn run(source: &Source<'_>) -> Vec<(&'static str, Hit)> {
    let mut results = Vec::new();
    let mut add = |rule: &'static str, hits: Vec<Hit>| {
        results.extend(hits.into_iter().map(|hit| (rule, hit)));
    };
    add("no-brain-icon", no_brain_icon(source));
    add("text-input-focus-ring", text_input_focus_ring(source));
    add("no-dialog-dom-sniff", no_dialog_dom_sniff(source));
    add("network-allowlist", network_allowlist(source));
    add("no-source-grep-test", no_source_grep_test(source));
    add("literal-motion", literal_motion(source));
    add("default-session-owner", default_session_owner(source));
    add("loopback-listen-registered", loopback_listen_registered(source));
    add("no-local-structural-guard", no_local_structural_guard(source));
    add("shared-ipc-contracts", shared_ipc_contracts(source));
    add("no-decorative-status-border", no_decorative_status_border(source));
    add("no-stacked-focus-ring", no_stacked_focus_ring(source));
    add("no-raw-color-literal", no_raw_color_literal(source));
    results
}
