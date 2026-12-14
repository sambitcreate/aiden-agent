//! Static HTML, CSS, and ES-module asset reference discovery (`main/services/browser/asset-discovery.ts`).
//!
//! Parses references only; no source is ever evaluated, transformed, or fetched.

use std::collections::{BTreeMap, HashSet};

use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, Statement};
use oxc_parser::Parser;
use oxc_span::SourceType;

/// Discovery safety limits (`BROWSER_DISCOVERY_LIMITS`).
pub const BROWSER_DISCOVERY_LIMITS_FILES: usize = 64;
/// Max bytes for a single source file (1 MiB).
pub const BROWSER_DISCOVERY_LIMITS_SOURCE_BYTES: usize = 1024 * 1024;
/// Max cumulative source bytes across one preview (4 MiB).
pub const BROWSER_DISCOVERY_LIMITS_TOTAL_SOURCE_BYTES: usize = 4 * 1024 * 1024;
/// Max recursive discovery depth.
pub const BROWSER_DISCOVERY_LIMITS_DEPTH: usize = 8;
/// Max distinct references extracted from one file.
pub const BROWSER_DISCOVERY_LIMITS_REFERENCES: usize = 512;
/// Max user-visible warnings per preview.
pub const BROWSER_DISCOVERY_LIMITS_WARNINGS: usize = 20;

/// Kind of source file scanned for local asset references.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserAssetSourceKind {
    /// HTML document.
    Html,
    /// CSS stylesheet.
    Css,
    /// JavaScript ES module.
    Module,
}

/// Discovered asset references (`BrowserAssetReferences`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserAssetReferences {
    /// Unique referenced URLs in discovery order.
    pub urls: Vec<String>,
    /// First `<base href>` found in HTML, if any.
    pub base_href: Option<String>,
    /// True if parsing failed or any safety limit was hit.
    pub incomplete: bool,
}

impl BrowserAssetReferences {
    fn add(&mut self, seen: &mut HashSet<String>, url: Option<&str>) {
        let Some(url) = url else { return };
        if url.is_empty() || seen.contains(url) {
            return;
        }
        if url.len() > 8192 || self.urls.len() >= BROWSER_DISCOVERY_LIMITS_REFERENCES {
            self.incomplete = true;
            return;
        }
        seen.insert(url.to_owned());
        self.urls.push(url.to_owned());
    }
}

/// Decode CSS backslash escapes after tokenization (`cssUnescape`).
pub fn css_unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next.is_ascii_hexdigit() {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && end - start < 6 && bytes[end].is_ascii_hexdigit() {
                    end += 1;
                }
                let hex = &value[start..end];
                let code = u32::from_str_radix(hex, 16).unwrap_or(0);
                let ch = if code == 0 || code > 0x10_FFFF || (0xD800..=0xDFFF).contains(&code) {
                    '\u{FFFD}'
                } else {
                    char::from_u32(code).unwrap_or('\u{FFFD}')
                };
                out.push(ch);
                i = end;
                if i < bytes.len() {
                    if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        i += 2;
                    } else if matches!(bytes[i], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
                        i += 1;
                    }
                }
                continue;
            } else if !matches!(next, b'\r' | b'\n' | b'\x0c') {
                let rest = &value[i + 1..];
                if let Some(ch) = rest.chars().next() {
                    out.push(ch);
                    i += 1 + ch.len_utf8();
                    continue;
                }
            }
        }
        let rest = &value[i..];
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn strip_css_comments(input: &str) -> Result<String, ()> {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push(b as char);
                let rest = &input[i + 1..];
                if let Some(ch) = rest.chars().next() {
                    out.push(ch);
                    i += 1 + ch.len_utf8();
                } else {
                    i += 1;
                }
                continue;
            }
            if b == q {
                in_quote = None;
            }
            let rest = &input[i..];
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(());
            }
            out.push(' ');
            continue;
        }
        let rest = &input[i..];
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    if in_quote.is_some() {
        return Err(());
    }
    Ok(out)
}

fn parse_css_string(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut i = start + 1;
    let mut raw = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            raw.push('\\');
            let rest = &s[i + 1..];
            let ch = rest.chars().next()?;
            raw.push(ch);
            i += 1 + ch.len_utf8();
            continue;
        }
        if b == quote {
            return Some((css_unescape(&raw), i + 1));
        }
        let rest = &s[i..];
        let ch = rest.chars().next()?;
        raw.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn extract_css_value(value: &str, is_import: bool, result: &mut BrowserAssetReferences, seen: &mut HashSet<String>) {
    let Ok(clean) = strip_css_comments(value) else {
        result.incomplete = true;
        return;
    };
    let trimmed = clean.trim_start();
    if is_import
        && (trimmed.starts_with('"') || trimmed.starts_with('\''))
        && let Some((u, _)) = parse_css_string(trimmed, 0)
    {
        result.add(seen, Some(&u));
    }

    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip string literals outside function heads so "url(foo)" inside content:"..." isn't scanned as a call.
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            if let Some((_, next)) = parse_css_string(&clean, i) {
                i = next;
                continue;
            }
            break;
        }
        // Scan identifier (possibly with CSS escapes) followed by '('
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'-' || bytes[i] == b'\\' || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_' {
                    i += 1;
                } else {
                    break;
                }
            }
            if i < bytes.len() && bytes[i] == b'(' {
                let fn_name = css_unescape(&clean[start..i]).to_ascii_lowercase();
                let body_start = i + 1;
                // Find matching ')' respecting quotes and nested parens
                let mut depth = 1usize;
                let mut j = body_start;
                let mut closed = false;
                while j < bytes.len() {
                    if bytes[j] == b'"' || bytes[j] == b'\'' {
                        if let Some((_, next)) = parse_css_string(&clean, j) {
                            j = next;
                            continue;
                        }
                        break;
                    }
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'(' {
                        depth += 1;
                    } else if bytes[j] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            closed = true;
                            break;
                        }
                    }
                    j += 1;
                }
                if closed {
                    let body = &clean[body_start..j];
                    if fn_name == "url" {
                        let inner = body.trim();
                        if inner.starts_with('"') || inner.starts_with('\'') {
                            if let Some((u, end_idx)) = parse_css_string(inner, 0)
                                && inner[end_idx..].trim().is_empty()
                            {
                                result.add(seen, Some(&u));
                            }
                        } else if !inner.is_empty() && !inner.chars().any(|c| matches!(c, '(' | ')' | '"' | '\'')) {
                            // postcss-value-parser reads an unquoted `url(...)` body as ONE word
                            // (escapes such as `\20 ` keep their space), trimmed at both ends.
                            result.add(seen, Some(&css_unescape(inner)));
                        }
                        i = j + 1;
                        continue;
                    } else if fn_name == "image-set" || fn_name == "-webkit-image-set" {
                        // Extract top-level strings and nested url(...) calls inside image-set()
                        let bbytes = body.as_bytes();
                        let mut k = 0;
                        while k < bbytes.len() {
                            if bbytes[k] == b'"' || bbytes[k] == b'\'' {
                                if let Some((u, next)) = parse_css_string(body, k) {
                                    result.add(seen, Some(&u));
                                    k = next;
                                    continue;
                                }
                                break;
                            }
                            k += 1;
                        }
                        extract_css_value(body, false, result, seen);
                        i = j + 1;
                        continue;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
}

fn extract_css(text: &str, result: &mut BrowserAssetReferences, seen: &mut HashSet<String>) {
    let Ok(clean) = strip_css_comments(text) else {
        result.incomplete = true;
        return;
    };
    // Verify balanced braces roughly like postcss syntax check
    let mut brace_depth: i32 = 0;
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            if let Some((_, next)) = parse_css_string(&clean, i) {
                i = next;
                continue;
            }
            result.incomplete = true;
            return;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
        } else if bytes[i] == b'}' {
            brace_depth -= 1;
            if brace_depth < 0 {
                result.incomplete = true;
                return;
            }
        }
        i += 1;
    }
    if brace_depth != 0 {
        result.incomplete = true;
        return;
    }

    // Scan @import rules and declarations. postcss walks every declaration first
    // (`root.walkDecls`) and then the at-rules (`root.walkAtRules`), so collect both and
    // emit in that order.
    let mut declarations: Vec<(usize, usize)> = Vec::new();
    let mut imports: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'@' {
            let start = pos + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-') {
                end += 1;
            }
            let rule_name = clean[start..end].to_ascii_lowercase();
            // Find terminating ';' or '{'
            let mut stmt_end = end;
            while stmt_end < bytes.len() && bytes[stmt_end] != b';' && bytes[stmt_end] != b'{' {
                if (bytes[stmt_end] == b'"' || bytes[stmt_end] == b'\'')
                    && let Some((_, next)) = parse_css_string(&clean, stmt_end)
                {
                    stmt_end = next;
                    continue;
                }
                stmt_end += 1;
            }
            if rule_name == "import" {
                imports.push((end, stmt_end));
            }
            pos = (stmt_end + 1).min(bytes.len());
            continue;
        }
        if bytes[pos] == b':' {
            let val_start = pos + 1;
            let mut val_end = val_start;
            while val_end < bytes.len() && bytes[val_end] != b';' && bytes[val_end] != b'}' {
                if (bytes[val_end] == b'"' || bytes[val_end] == b'\'')
                    && let Some((_, next)) = parse_css_string(&clean, val_end)
                {
                    val_end = next;
                    continue;
                }
                if bytes[val_end] == b'{' {
                    // Selector pseudo-class like `:hover {`, not a declaration value
                    val_end = val_start;
                    break;
                }
                val_end += 1;
            }
            if val_end > val_start {
                declarations.push((val_start, val_end));
                pos = val_end;
                continue;
            }
        }
        pos += 1;
    }
    for (start, end) in declarations {
        extract_css_value(&clean[start..end], false, result, seen);
    }
    for (start, end) in imports {
        extract_css_value(&clean[start..end], true, result, seen);
    }
}

fn scan_expr_for_dynamic_imports(
    expr: &Expression<'_>,
    result: &mut BrowserAssetReferences,
    seen: &mut HashSet<String>,
    count: &mut usize,
) {
    *count += 1;
    if *count > 50_000 {
        result.incomplete = true;
        return;
    }
    match expr {
        Expression::ImportExpression(imp) => {
            if let Expression::StringLiteral(lit) = &imp.source {
                let s = lit.value.as_str();
                if let Some(s) = s
                    && (s.starts_with('.') || s.starts_with('/'))
                {
                    result.add(seen, Some(s));
                }
            } else {
                scan_expr_for_dynamic_imports(&imp.source, result, seen, count);
            }
        }
        Expression::CallExpression(call) => {
            scan_expr_for_dynamic_imports(&call.callee, result, seen, count);
            for arg in &call.arguments {
                if let Some(e) = arg.as_expression() {
                    scan_expr_for_dynamic_imports(e, result, seen, count);
                }
            }
        }
        Expression::AwaitExpression(aw) => scan_expr_for_dynamic_imports(&aw.argument, result, seen, count),
        Expression::ParenthesizedExpression(p) => scan_expr_for_dynamic_imports(&p.expression, result, seen, count),
        Expression::ArrowFunctionExpression(arrow) => match &arrow.body {
            oxc_ast::ast::ArrowFunctionBody::FunctionBody(body) => {
                for stmt in &body.statements {
                    scan_stmt_for_dynamic_imports(stmt, result, seen, count);
                }
            }
            other => {
                if let Some(expr) = other.as_expression() {
                    scan_expr_for_dynamic_imports(expr, result, seen, count);
                }
            }
        },
        Expression::FunctionExpression(func) => {
            if let Some(body) = &func.body {
                for stmt in &body.statements {
                    scan_stmt_for_dynamic_imports(stmt, result, seen, count);
                }
            }
        }
        Expression::ArrayExpression(arr) => {
            for elem in &arr.elements {
                if let Some(e) = elem.as_expression() {
                    scan_expr_for_dynamic_imports(e, result, seen, count);
                }
            }
        }
        Expression::ObjectExpression(obj) => {
            for prop in &obj.properties {
                if let oxc_ast::ast::ObjectPropertyKind::ObjectProperty(p) = prop {
                    scan_expr_for_dynamic_imports(&p.value, result, seen, count);
                }
            }
        }
        Expression::ConditionalExpression(c) => {
            scan_expr_for_dynamic_imports(&c.test, result, seen, count);
            scan_expr_for_dynamic_imports(&c.consequent, result, seen, count);
            scan_expr_for_dynamic_imports(&c.alternate, result, seen, count);
        }
        Expression::LogicalExpression(l) => {
            scan_expr_for_dynamic_imports(&l.left, result, seen, count);
            scan_expr_for_dynamic_imports(&l.right, result, seen, count);
        }
        Expression::BinaryExpression(b) => {
            scan_expr_for_dynamic_imports(&b.left, result, seen, count);
            scan_expr_for_dynamic_imports(&b.right, result, seen, count);
        }
        Expression::AssignmentExpression(a) => scan_expr_for_dynamic_imports(&a.right, result, seen, count),
        Expression::SequenceExpression(seq) => {
            for e in &seq.expressions {
                scan_expr_for_dynamic_imports(e, result, seen, count);
            }
        }
        Expression::ChainExpression(ch) => {
            if let oxc_ast::ast::ChainElement::CallExpression(call) = &ch.expression {
                scan_expr_for_dynamic_imports(&call.callee, result, seen, count);
                for arg in &call.arguments {
                    if let Some(e) = arg.as_expression() {
                        scan_expr_for_dynamic_imports(e, result, seen, count);
                    }
                }
            }
        }
        _ => {}
    }
}

fn scan_stmt_for_dynamic_imports(
    stmt: &Statement<'_>,
    result: &mut BrowserAssetReferences,
    seen: &mut HashSet<String>,
    count: &mut usize,
) {
    *count += 1;
    if *count > 50_000 {
        result.incomplete = true;
        return;
    }
    match stmt {
        Statement::ExpressionStatement(e) => scan_expr_for_dynamic_imports(&e.expression, result, seen, count),
        Statement::ReturnStatement(r) => {
            if let Some(arg) = &r.argument {
                scan_expr_for_dynamic_imports(arg, result, seen, count);
            }
        }
        Statement::VariableDeclaration(v) => {
            for decl in &v.declarations {
                if let Some(init) = &decl.init {
                    scan_expr_for_dynamic_imports(init, result, seen, count);
                }
            }
        }
        Statement::BlockStatement(b) => {
            for s in &b.body {
                scan_stmt_for_dynamic_imports(s, result, seen, count);
            }
        }
        Statement::IfStatement(i) => {
            scan_expr_for_dynamic_imports(&i.test, result, seen, count);
            scan_stmt_for_dynamic_imports(&i.consequent, result, seen, count);
            if let Some(alt) = &i.alternate {
                scan_stmt_for_dynamic_imports(alt, result, seen, count);
            }
        }
        Statement::FunctionDeclaration(f) => {
            if let Some(body) = &f.body {
                for s in &body.statements {
                    scan_stmt_for_dynamic_imports(s, result, seen, count);
                }
            }
        }
        Statement::ExportDefaultDeclaration(d) => match &d.declaration {
            oxc_ast::ast::ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                if let Some(body) = &f.body {
                    for s in &body.statements {
                        scan_stmt_for_dynamic_imports(s, result, seen, count);
                    }
                }
            }
            other => {
                if let Some(e) = other.as_expression() {
                    scan_expr_for_dynamic_imports(e, result, seen, count);
                }
            }
        },
        Statement::ExportNamedDeclaration(_) => {}
        Statement::TryStatement(t) => {
            for s in &t.block.body {
                scan_stmt_for_dynamic_imports(s, result, seen, count);
            }
            if let Some(h) = &t.handler {
                for s in &h.body.body {
                    scan_stmt_for_dynamic_imports(s, result, seen, count);
                }
            }
            if let Some(f) = &t.finalizer {
                for s in &f.body {
                    scan_stmt_for_dynamic_imports(s, result, seen, count);
                }
            }
        }
        _ => {}
    }
}

fn extract_module(text: &str, result: &mut BrowserAssetReferences, seen: &mut HashSet<String>) {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::mjs()).parse();
    if !parsed.diagnostics.is_empty() {
        result.incomplete = true;
        return;
    }
    let mut count = 0usize;
    for stmt in &parsed.program.body {
        match stmt {
            Statement::ImportDeclaration(imp) => {
                if let Some(s) = imp.source.value.as_str()
                    && (s.starts_with('.') || s.starts_with('/'))
                {
                    result.add(seen, Some(s));
                }
            }
            Statement::ExportFromDeclaration(exp) => {
                if let Some(s) = exp.source.value.as_str()
                    && (s.starts_with('.') || s.starts_with('/'))
                {
                    result.add(seen, Some(s));
                }
            }
            Statement::ExportNamedDeclaration(_) => {
                scan_stmt_for_dynamic_imports(stmt, result, seen, &mut count);
            }
            Statement::ExportAllDeclaration(exp) => {
                if let Some(s) = exp.source.value.as_str()
                    && (s.starts_with('.') || s.starts_with('/'))
                {
                    result.add(seen, Some(s));
                }
            }
            other => scan_stmt_for_dynamic_imports(other, result, seen, &mut count),
        }
    }
}

fn extract_srcset(value: &str, result: &mut BrowserAssetReferences, seen: &mut HashSet<String>) {
    let bytes = value.as_bytes();
    let mut offset = 0;
    while offset < bytes.len() {
        while offset < bytes.len() && matches!(bytes[offset], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b',') {
            offset += 1;
        }
        let start = offset;
        while offset < bytes.len() && !matches!(bytes[offset], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
            offset += 1;
        }
        let url = &value[start..offset];
        let trimmed = url.trim_end_matches(',');
        if !trimmed.is_empty() {
            result.add(seen, Some(trimmed));
        }
        if url.ends_with(',') {
            continue;
        }
        let mut parens = 0usize;
        while offset < bytes.len() {
            let ch = bytes[offset];
            offset += 1;
            if ch == b'(' {
                parens += 1;
            } else if ch == b')' {
                parens = parens.saturating_sub(1);
            } else if ch == b',' && parens == 0 {
                break;
            }
        }
    }
}

/// The tokenizer state the HTML tree builder selects after a start tag (scripting enabled, as
/// parse5's default).
fn raw_text_state(tag: &str, self_closing: bool) -> TokenSinkResult<()> {
    use html5ever::tokenizer::states::RawKind;
    if self_closing {
        return TokenSinkResult::Continue;
    }
    match tag {
        "script" => TokenSinkResult::RawData(RawKind::ScriptData),
        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => TokenSinkResult::RawData(RawKind::Rawtext),
        "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
        "plaintext" => TokenSinkResult::Plaintext,
        _ => TokenSinkResult::Continue,
    }
}

struct HtmlAssetSinkInner<'a> {
    result: &'a mut BrowserAssetReferences,
    seen: &'a mut HashSet<String>,
    template_depth: usize,
    in_style: bool,
    in_module_script: bool,
    inline_buf: String,
    node_count: usize,
}

struct HtmlAssetSink<'a>(std::cell::RefCell<HtmlAssetSinkInner<'a>>);

impl TokenSink for HtmlAssetSink<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut s = self.0.borrow_mut();
        match token {
            Token::TagToken(Tag { kind: TagKind::StartTag, name, attrs, self_closing, .. }) => {
                let tag = name.to_string().to_ascii_lowercase();
                // parse5's tree builder switches the tokenizer for raw-text elements, so markup
                // inside a script or style is text, never tags.
                let raw = raw_text_state(&tag, self_closing);
                s.node_count += 1;
                if s.node_count > 50_000 {
                    s.result.incomplete = true;
                    return raw;
                }
                if tag == "template" {
                    if !self_closing {
                        s.template_depth += 1;
                    }
                    return raw;
                }
                if s.template_depth > 0 {
                    return raw;
                }
                let attr_map: BTreeMap<String, String> = attrs
                    .into_iter()
                    .map(|a| (a.name.local.to_string().to_ascii_lowercase(), a.value.to_string()))
                    .collect();

                if tag == "base"
                    && s.result.base_href.is_none()
                    && let Some(href) = attr_map.get("href")
                {
                    s.result.base_href = Some(href.clone());
                }
                let src = attr_map.get("src").map(String::as_str);
                if matches!(tag.as_str(), "script" | "img" | "source")
                    || (tag == "input" && attr_map.get("type").is_some_and(|t| t.eq_ignore_ascii_case("image")))
                {
                    let inner = &mut *s;
                    inner.result.add(inner.seen, src);
                }
                if matches!(tag.as_str(), "img" | "source")
                    && let Some(ss) = attr_map.get("srcset")
                {
                    let inner = &mut *s;
                    extract_srcset(ss, inner.result, inner.seen);
                }
                if tag == "video" {
                    let inner = &mut *s;
                    inner.result.add(inner.seen, attr_map.get("poster").map(String::as_str));
                }
                if tag == "link" {
                    let rels: HashSet<String> = attr_map
                        .get("rel")
                        .map(|r| r.to_ascii_lowercase().split_whitespace().map(str::to_owned).collect())
                        .unwrap_or_default();
                    let as_val = attr_map.get("as").map(|a| a.to_ascii_lowercase()).unwrap_or_default();
                    if rels.contains("stylesheet")
                        || rels.contains("icon")
                        || rels.contains("modulepreload")
                        || (rels.contains("preload")
                            && matches!(as_val.as_str(), "image" | "font" | "script" | "style"))
                    {
                        let inner = &mut *s;
                        inner.result.add(inner.seen, attr_map.get("href").map(String::as_str));
                    }
                }
                if let Some(style) = attr_map.get("style") {
                    let inner = &mut *s;
                    extract_css_value(style, false, inner.result, inner.seen);
                }
                if !self_closing {
                    if tag == "style" {
                        s.in_style = true;
                        s.inline_buf.clear();
                    } else if tag == "script"
                        && src.is_none()
                        && attr_map.get("type").is_some_and(|t| t.eq_ignore_ascii_case("module"))
                    {
                        s.in_module_script = true;
                        s.inline_buf.clear();
                    }
                }
                return raw;
            }
            Token::TagToken(Tag { kind: TagKind::EndTag, name, .. }) => {
                let tag = name.to_string().to_ascii_lowercase();
                if tag == "template" {
                    s.template_depth = s.template_depth.saturating_sub(1);
                } else if tag == "style" && s.in_style {
                    s.in_style = false;
                    let text = std::mem::take(&mut s.inline_buf);
                    let inner = &mut *s;
                    extract_css(&text, inner.result, inner.seen);
                } else if tag == "script" && s.in_module_script {
                    s.in_module_script = false;
                    let text = std::mem::take(&mut s.inline_buf);
                    let inner = &mut *s;
                    extract_module(&text, inner.result, inner.seen);
                }
            }
            Token::CharacterTokens(ch) if s.template_depth == 0 && (s.in_style || s.in_module_script) => {
                s.inline_buf.push_str(ch.as_ref());
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// Extract static local asset references from an HTML, CSS, or ES module source
/// (`browserAssetReferences`).
pub fn browser_asset_references(source: &str, kind: BrowserAssetSourceKind) -> BrowserAssetReferences {
    let mut result = BrowserAssetReferences::default();
    let mut seen = HashSet::new();
    match kind {
        BrowserAssetSourceKind::Css => extract_css(source, &mut result, &mut seen),
        BrowserAssetSourceKind::Module => extract_module(source, &mut result, &mut seen),
        BrowserAssetSourceKind::Html => {
            let sink = HtmlAssetSink(std::cell::RefCell::new(HtmlAssetSinkInner {
                result: &mut result,
                seen: &mut seen,
                template_depth: 0,
                in_style: false,
                in_module_script: false,
                inline_buf: String::new(),
                node_count: 0,
            }));
            let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
            let buffer = BufferQueue::default();
            buffer.push_back(source.into());
            // The sink never pauses for a script, so `feed` always consumes the whole buffer.
            drop(tokenizer.feed(&buffer));
            tokenizer.end();
        }
    }
    result
}
