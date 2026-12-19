//! Route discovery's pure rules (`app-routes-core.ts`, design mode v2 Phase 3b, S78–S81).
//!
//! Each framework's file convention mapped to Next-style bracket patterns, two O(n) readers for
//! `routeTree.gen.ts` and `app/routes.ts`, and the merge with `.aiden/canvas.json`.

use std::collections::{HashMap, HashSet};

use aiden_design_core::app_routes::{
    AppRouteEntry, AppRouteEntrySource, AppRouteList, AppRouteListSource, fill_route, is_concrete_route,
    is_route_pattern, pattern_params,
};
use aiden_design_core::design_app::FrameworkId;
use serde::{Deserialize, Serialize};

/// Supported file-based route conventions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteConvention {
    /// Next.js App Router (`app/**/page.*`, `src/app/**/page.*`).
    NextApp,
    /// Next.js Pages Router (`pages/**/*.*`, `src/pages/**/*.*`).
    NextPages,
    /// TanStack Router / Start (`src/routes/**/*.*`).
    Tanstack,
    /// Remix v2 / React Router v7 flat routes (`app/routes/**/*.*`).
    ReactRouterFlat,
    /// Astro (`src/pages/**/*.*`).
    Astro,
}

/// Limits for route walking and listing (`ROUTE_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLimits {
    /// Maximum directory walk depth.
    pub depth: usize,
    /// Maximum directory entries scanned.
    pub entries: usize,
    /// Maximum discovered route patterns kept.
    pub routes: usize,
    /// Maximum bytes read for parsed config/tree files.
    pub file_bytes: usize,
    /// Maximum listed entries in [`merge_route_list`].
    pub listed: usize,
}

/// Default route limits (`ROUTE_LIMITS`).
pub const ROUTE_LIMITS: RouteLimits =
    RouteLimits { depth: 10, entries: 2000, routes: 500, file_bytes: 262_144, listed: 200 };

const READER_DEPTH: usize = 16;
/// Default maximum tokens scanned by [`scan_ts_tokens`].
pub const DEFAULT_MAX_TOKENS: usize = 50_000;

const NEXT_CONVENTIONS: &[RouteConvention] = &[RouteConvention::NextApp, RouteConvention::NextPages];
const TANSTACK_CONVENTIONS: &[RouteConvention] = &[RouteConvention::Tanstack];
const REACT_ROUTER_CONVENTIONS: &[RouteConvention] = &[RouteConvention::ReactRouterFlat];
const ASTRO_CONVENTIONS: &[RouteConvention] = &[RouteConvention::Astro];
const NO_CONVENTIONS: &[RouteConvention] = &[];

/// The file conventions read for a framework (S80); empty for every other id.
pub fn conventions_for(framework: Option<FrameworkId>) -> &'static [RouteConvention] {
    match framework {
        Some(FrameworkId::Next) => NEXT_CONVENTIONS,
        Some(FrameworkId::TanstackStart | FrameworkId::TanstackRouter) => TANSTACK_CONVENTIONS,
        Some(FrameworkId::ReactRouter | FrameworkId::Remix) => REACT_ROUTER_CONVENTIONS,
        Some(FrameworkId::Astro) => ASTRO_CONVENTIONS,
        _ => NO_CONVENTIONS,
    }
}

/// What route rules need to know about an app: its framework and whether it's a design app (`RouteApp`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouteApp {
    /// Optional framework id.
    pub framework: Option<FrameworkId>,
    /// True for a scaffolded design app.
    pub mock: bool,
}

impl From<Option<FrameworkId>> for RouteApp {
    fn from(framework: Option<FrameworkId>) -> Self {
        Self { framework, mock: false }
    }
}

impl From<FrameworkId> for RouteApp {
    fn from(framework: FrameworkId) -> Self {
        Self { framework: Some(framework), mock: false }
    }
}

/// The conventions for an app: a design app follows TanStack's flat-file rules; others by framework.
pub fn route_conventions_of(app: RouteApp) -> &'static [RouteConvention] {
    if app.mock { TANSTACK_CONVENTIONS } else { conventions_for(app.framework) }
}

// ---- One file to one pattern (S80) ----

const NEXT_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js", "mdx"];
const TANSTACK_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js"];
const FLAT_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js", "mdx", "md"];
const ASTRO_EXTENSIONS: &[&str] = &["astro", "md", "mdx", "html"];
const NEXT_PAGES_SPECIAL: &[&str] = &["_app", "_document", "_error", "404", "500"];

fn split_extension<'a>(name: &'a str, allowed: &[&str]) -> Option<&'a str> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let ext = &name[dot + 1..];
    allowed.contains(&ext).then_some(&name[..dot])
}

fn under<'a>(rel_path: &'a str, roots: &[&str]) -> Option<Vec<&'a str>> {
    if rel_path.contains('\\') {
        return None;
    }
    for root in roots {
        if let Some(rest) = rel_path.strip_prefix(root).and_then(|s| s.strip_prefix('/')) {
            let parts: Vec<&str> = rest.split('/').collect();
            return parts.iter().all(|p| !p.is_empty()).then_some(parts);
        }
    }
    None
}

fn to_pattern(segments: &[String]) -> Option<String> {
    let pattern = format!("/{}", segments.join("/"));
    is_route_pattern(&pattern).then_some(pattern)
}

fn next_app_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["app", "src/app"])?;
    let file = parts.pop()?;
    if split_extension(file, NEXT_EXTENSIONS) != Some("page") {
        return None;
    }
    let mut segments = Vec::new();
    for folder in parts {
        if folder.starts_with('_') || folder.starts_with('@') || folder.starts_with("(.") {
            return None;
        }
        if folder.starts_with('(') && folder.ends_with(')') {
            continue;
        }
        segments.push(folder.to_owned());
    }
    to_pattern(&segments)
}

fn next_pages_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["pages", "src/pages"])?;
    if parts.first().copied() == Some("api") {
        return None;
    }
    let file = parts.pop()?;
    let base = split_extension(file, NEXT_EXTENSIONS)?;
    if parts.is_empty() && NEXT_PAGES_SPECIAL.contains(&base) {
        return None;
    }
    let mut segments: Vec<String> = parts.into_iter().map(str::to_owned).collect();
    if base != "index" {
        segments.push(base.to_owned());
    }
    to_pattern(&segments)
}

fn astro_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["src/pages"])?;
    if parts.iter().any(|p| p.starts_with('_')) {
        return None;
    }
    let file = parts.pop()?;
    let base = split_extension(file, ASTRO_EXTENSIONS)?;
    let mut segments: Vec<String> = parts.into_iter().map(str::to_owned).collect();
    if base != "index" {
        segments.push(base.to_owned());
    }
    to_pattern(&segments)
}

fn split_flat(name: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in name.chars() {
        if escaped {
            current.push(ch);
            if ch == ']' {
                escaped = false;
            }
        } else if ch == '[' {
            current.push(ch);
            escaped = true;
        } else if ch == '.' {
            tokens.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    if escaped {
        return None;
    }
    tokens.push(current);
    tokens.iter().all(|t| !t.is_empty()).then_some(tokens)
}

fn unescape_flat(token: &str) -> Option<String> {
    let mut literal = String::with_capacity(token.len());
    let mut chars = token.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '[' {
            let mut buf = String::new();
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == ']' {
                    closed = true;
                    break;
                }
                buf.push(inner);
            }
            if closed {
                literal.push_str(&buf);
            } else {
                literal.push('[');
                literal.push_str(&buf);
            }
        } else {
            literal.push(ch);
        }
    }
    if literal.is_empty() || literal.contains('[') || literal.contains(']') || literal == "." || literal == ".." {
        None
    } else {
        Some(literal)
    }
}

fn is_flat_param(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlatStyle {
    Remix,
    Tanstack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FlatToken {
    Index,
    Drop,
    Pathless,
    Ignored,
    Segment(String),
}

fn flat_token(token: &str, style: FlatStyle) -> Option<FlatToken> {
    let is_index = match style {
        FlatStyle::Remix => token == "_index",
        FlatStyle::Tanstack => token == "index",
    };
    if is_index {
        return Some(FlatToken::Index);
    }
    if style == FlatStyle::Tanstack && token.starts_with('-') {
        return Some(FlatToken::Ignored);
    }
    if token == "$" {
        return Some(FlatToken::Segment("[...splat]".to_owned()));
    }
    if let Some(rest) = token.strip_prefix('$') {
        return is_flat_param(rest).then(|| FlatToken::Segment(format!("[{rest}]")));
    }
    if style == FlatStyle::Tanstack
        && let Some(inner) = token.strip_prefix("{-$").and_then(|s| s.strip_suffix('}'))
    {
        return is_flat_param(inner).then(|| FlatToken::Segment(format!("[[...{inner}]]")));
    }
    if let Some(inner) = token.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        if style == FlatStyle::Remix
            && let Some(param) = inner.strip_prefix('$')
        {
            return is_flat_param(param).then(|| FlatToken::Segment(format!("[[...{param}]]")));
        }
        return Some(FlatToken::Drop);
    }
    if token.starts_with('_') {
        return Some(FlatToken::Pathless);
    }
    let stripped = token.strip_suffix('_').unwrap_or(token);
    unescape_flat(stripped).map(FlatToken::Segment)
}

struct FlatFile {
    key: Vec<String>,
    index: bool,
    route: Option<String>,
}

fn flat_file(convention: RouteConvention, rel_path: &str) -> Option<FlatFile> {
    let mut tokens: Vec<String>;
    let style: FlatStyle;
    if convention == RouteConvention::ReactRouterFlat {
        style = FlatStyle::Remix;
        let parts = under(rel_path, &["app/routes"])?;
        if parts.len() > 2 {
            return None;
        }
        let name = if parts.len() == 2 {
            if split_extension(parts[1], FLAT_EXTENSIONS) == Some("route") { Some(parts[0]) } else { None }
        } else {
            split_extension(parts[0], FLAT_EXTENSIONS)
        }?;
        tokens = split_flat(name)?;
    } else {
        style = FlatStyle::Tanstack;
        let mut parts = under(rel_path, &["src/routes"])?;
        let file = parts.pop()?;
        let base = split_extension(file, TANSTACK_EXTENSIONS)?;
        if base == "__root" {
            return None;
        }
        tokens = Vec::new();
        for part in parts.into_iter().chain(std::iter::once(base)) {
            tokens.extend(split_flat(part)?);
        }
        if tokens.len() > 1 && tokens.last().map(String::as_str) == Some("lazy") {
            tokens.pop();
        }
        if tokens.len() > 1 && tokens.last().map(String::as_str) == Some("route") {
            tokens.pop();
        }
    }

    let mut segments = Vec::new();
    let mut index = false;
    let mut last_was_pathless_or_drop = false;
    let len = tokens.len();
    for (position, tok) in tokens.iter().enumerate() {
        let mapped = flat_token(tok, style)?;
        match mapped {
            FlatToken::Ignored => return None,
            FlatToken::Index => {
                if position + 1 != len {
                    return None;
                }
                index = true;
                last_was_pathless_or_drop = false;
            }
            FlatToken::Segment(seg) => {
                segments.push(seg);
                last_was_pathless_or_drop = false;
            }
            FlatToken::Pathless | FlatToken::Drop => {
                last_was_pathless_or_drop = true;
            }
        }
    }
    if last_was_pathless_or_drop {
        return Some(FlatFile { key: tokens, index, route: None });
    }
    let key = if index { tokens[..tokens.len().saturating_sub(1)].to_vec() } else { tokens };
    Some(FlatFile { key, index, route: to_pattern(&segments) })
}

/// The pattern one route file maps to, without seeing its siblings (S80); `None` for non-pages.
pub fn route_from_file(convention: RouteConvention, rel_path: &str) -> Option<String> {
    match convention {
        RouteConvention::NextApp => next_app_route(rel_path),
        RouteConvention::NextPages => next_pages_route(rel_path),
        RouteConvention::Astro => astro_route(rel_path),
        RouteConvention::Tanstack | RouteConvention::ReactRouterFlat => {
            flat_file(convention, rel_path).and_then(|f| f.route)
        }
    }
}

/// One entry returned by [`route_file_entries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteFileEntry {
    /// Path relative to the app root.
    pub rel_path: String,
    /// Discovered route pattern.
    pub route: String,
    /// True when the tree makes this flat file a layout for child/index routes.
    pub layout: bool,
}

fn key_starts_with(longer: &[String], prefix: &[String]) -> bool {
    longer.len() > prefix.len() && prefix.iter().zip(longer.iter()).all(|(a, b)| a == b)
}

/// Each page file of a whole tree, in order, with its pattern and whether the tree makes it a layout.
pub fn route_file_entries(convention: RouteConvention, rel_paths: &[String]) -> Vec<RouteFileEntry> {
    if !matches!(convention, RouteConvention::Tanstack | RouteConvention::ReactRouterFlat) {
        return rel_paths
            .iter()
            .filter_map(|rel_path| {
                route_from_file(convention, rel_path).map(|route| RouteFileEntry {
                    rel_path: rel_path.clone(),
                    route,
                    layout: false,
                })
            })
            .collect();
    }
    let files: Vec<(&String, FlatFile)> =
        rel_paths.iter().filter_map(|rel| flat_file(convention, rel).map(|f| (rel, f))).collect();
    let mut out = Vec::new();
    for (idx, (rel_path, file)) in files.iter().enumerate() {
        let Some(ref route) = file.route else {
            continue;
        };
        let layout = !file.index
            && files.iter().enumerate().any(|(other_idx, (_, other))| {
                other_idx != idx && (key_starts_with(&other.key, &file.key) || (other.index && other.key == file.key))
            });
        out.push(RouteFileEntry { rel_path: (*rel_path).clone(), route: route.clone(), layout });
    }
    out
}

/// Every pattern of a whole tree: like [`route_from_file`], but layouts with child/index routes are dropped.
pub fn routes_from_files(convention: RouteConvention, rel_paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in route_file_entries(convention, rel_paths) {
        if entry.layout || !seen.insert(entry.route.clone()) {
            continue;
        }
        out.push(entry.route);
    }
    out
}

// ---- O(n) TypeScript tokenizer (S78, M8.4) ----

/// Token kind produced by [`scan_ts_tokens`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TsTokenKind {
    /// Identifier / keyword / digits.
    Id,
    /// Decoded single- or double-quoted string literal.
    Str,
    /// Single punctuation character or `...`.
    Punct,
}

/// One token produced by [`scan_ts_tokens`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsToken {
    /// Token kind.
    pub kind: TsTokenKind,
    /// Token text (decoded value for strings).
    pub value: String,
    /// Optional UTF-8 byte start offset in source (present on `Str` when `offsets == true`).
    pub start: Option<usize>,
    /// Optional UTF-8 byte end offset in source (present on `Str` when `offsets == true`).
    pub end: Option<usize>,
}

fn is_id_part_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_space_char(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\u{feff}' | '\u{a0}')
}

fn read_string(text: &str, start: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(start)?;
    let mut value = String::new();
    let mut pos = start + 1;
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote {
            return Some((pos + 1, value));
        }
        if b == b'\n' || b == b'\r' {
            return None;
        }
        if b == b'\\' {
            let next_pos = pos + 1;
            let next_ch = text.get(next_pos..)?.chars().next()?;
            match next_ch {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '0' => value.push('\0'),
                '\n' => {}
                'u' | 'x' => {
                    value.push('\\');
                    value.push(next_ch);
                }
                other => value.push(other),
            }
            pos = next_pos + next_ch.len_utf8();
            continue;
        }
        let ch = text.get(pos..)?.chars().next()?;
        value.push(ch);
        pos += ch.len_utf8();
    }
    None
}

fn skip_block_comment(text: &str, start: usize) -> Option<usize> {
    let rest = text.get(start + 2..)?;
    let rel = rest.find("*/")?;
    Some(start + 2 + rel + 2)
}

fn skip_template(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<i32> = vec![-1];
    let mut pos = start + 1;
    while pos < bytes.len() {
        let top = *stack.last()?;
        let b = bytes[pos];
        if top < 0 {
            if b == b'\\' {
                let next_pos = pos + 1;
                if next_pos >= bytes.len() {
                    return None;
                }
                let step = text.get(next_pos..)?.chars().next().map_or(1, char::len_utf8);
                pos = next_pos + step;
            } else if b == b'`' {
                stack.pop();
                pos += 1;
                if stack.is_empty() {
                    return Some(pos);
                }
            } else if b == b'$' && bytes.get(pos + 1) == Some(&b'{') {
                stack.push(0);
                pos += 2;
            } else {
                let step = text.get(pos..)?.chars().next().map_or(1, char::len_utf8);
                pos += step;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            let (end, _) = read_string(text, pos)?;
            pos = end;
        } else if b == b'/' && bytes.get(pos + 1) == Some(&b'/') {
            match text.get(pos..)?.find('\n') {
                Some(rel) => pos += rel,
                None => pos = bytes.len(),
            }
        } else if b == b'/' && bytes.get(pos + 1) == Some(&b'*') {
            pos = skip_block_comment(text, pos)?;
        } else if b == b'`' {
            stack.push(-1);
            pos += 1;
        } else if b == b'{' {
            if let Some(last) = stack.last_mut() {
                *last += 1;
            }
            pos += 1;
        } else if b == b'}' {
            if top == 0 {
                stack.pop();
            } else if let Some(last) = stack.last_mut() {
                *last -= 1;
            }
            pos += 1;
        } else {
            let step = text.get(pos..)?.chars().next().map_or(1, char::len_utf8);
            pos += step;
        }
    }
    None
}

/// One forward O(n) pass over TS/JS text: identifiers, strings, and punctuation; comments and
/// template literals skipped; `None` when unterminated or past `max_tokens`.
pub fn scan_ts_tokens(text: &str, max_tokens: Option<usize>, offsets: bool) -> Option<Vec<TsToken>> {
    let cap = max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    let bytes = text.as_bytes();
    let mut tokens: Vec<TsToken> = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let b = bytes[pos];
        if b < 0x80 {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
                pos += 1;
                continue;
            }
            if b == b'/' && bytes.get(pos + 1) == Some(&b'/') {
                match text.get(pos..)?.find('\n') {
                    Some(rel) => pos += rel,
                    None => pos = bytes.len(),
                }
                continue;
            }
            if b == b'/' && bytes.get(pos + 1) == Some(&b'*') {
                pos = skip_block_comment(text, pos)?;
                continue;
            }
            if b == b'\'' || b == b'"' {
                let (end, value) = read_string(text, pos)?;
                if tokens.len() >= cap {
                    return None;
                }
                tokens.push(TsToken {
                    kind: TsTokenKind::Str,
                    value,
                    start: offsets.then_some(pos),
                    end: offsets.then_some(end),
                });
                pos = end;
                continue;
            }
            if b == b'`' {
                pos = skip_template(text, pos)?;
                continue;
            }
            if is_id_part_byte(b) {
                let start = pos;
                while pos < bytes.len() && is_id_part_byte(bytes[pos]) {
                    pos += 1;
                }
                if tokens.len() >= cap {
                    return None;
                }
                tokens.push(TsToken {
                    kind: TsTokenKind::Id,
                    value: text.get(start..pos)?.to_owned(),
                    start: None,
                    end: None,
                });
                continue;
            }
            if b == b'.' && bytes.get(pos + 1) == Some(&b'.') && bytes.get(pos + 2) == Some(&b'.') {
                if tokens.len() >= cap {
                    return None;
                }
                tokens.push(TsToken { kind: TsTokenKind::Punct, value: "...".to_owned(), start: None, end: None });
                pos += 3;
                continue;
            }
            if tokens.len() >= cap {
                return None;
            }
            tokens.push(TsToken {
                kind: TsTokenKind::Punct,
                value: text.get(pos..pos + 1)?.to_owned(),
                start: None,
                end: None,
            });
            pos += 1;
        } else {
            let ch = text.get(pos..)?.chars().next()?;
            let step = ch.len_utf8();
            if is_space_char(ch) {
                pos += step;
                continue;
            }
            if tokens.len() >= cap {
                return None;
            }
            tokens.push(TsToken { kind: TsTokenKind::Punct, value: ch.to_string(), start: None, end: None });
            pos += step;
        }
    }
    Some(tokens)
}

// ---- TanStack `routeTree.gen.ts` reader ----

fn tanstack_key(key: &str) -> Option<String> {
    let mut segments = Vec::new();
    for part in key.split('/').filter(|p| !p.is_empty()) {
        if part == "$" {
            segments.push("[...splat]".to_owned());
        } else if let Some(inner) = part.strip_prefix("{-$").and_then(|s| s.strip_suffix('}')) {
            segments.push(format!("[[...{inner}]]"));
        } else if let Some(rest) = part.strip_prefix('$') {
            segments.push(format!("[{rest}]"));
        } else {
            segments.push(part.to_owned());
        }
    }
    to_pattern(&segments)
}

/// The keys of `interface FileRoutesByFullPath { ... }` in a generated `routeTree.gen.ts`.
pub fn parse_tanstack_route_tree(text: &str) -> Option<Vec<String>> {
    let tokens = scan_ts_tokens(text, None, false)?;
    let mut position: Option<usize> = None;
    for index in 0..tokens.len().saturating_sub(2) {
        if tokens[index].value == "interface"
            && tokens[index + 1].value == "FileRoutesByFullPath"
            && tokens[index + 2].value == "{"
        {
            position = Some(index + 3);
            break;
        }
    }
    let mut pos = position?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    while pos < tokens.len() {
        let token = &tokens[pos];
        if token.kind == TsTokenKind::Punct && token.value == "}" {
            return Some(out);
        }
        if token.kind != TsTokenKind::Str || tokens.get(pos + 1).map(|t| t.value.as_str()) != Some(":") {
            return None;
        }
        let key = token.value.clone();
        pos += 2;
        let mut depth: i32 = 0;
        while pos < tokens.len() {
            let val = &tokens[pos];
            if val.kind == TsTokenKind::Punct && matches!(val.value.as_str(), "{" | "(" | "[" | "<") {
                depth += 1;
            } else if val.kind == TsTokenKind::Punct && matches!(val.value.as_str(), ")" | "]" | ">") {
                depth -= 1;
            } else if val.kind == TsTokenKind::Punct && val.value == "}" {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if depth == 0 && val.kind == TsTokenKind::Punct && matches!(val.value.as_str(), ";" | ",") {
                pos += 1;
                break;
            } else if depth == 0
                && val.kind == TsTokenKind::Str
                && tokens.get(pos + 1).map(|t| t.value.as_str()) == Some(":")
            {
                break;
            }
            if depth < 0 || depth as usize > READER_DEPTH {
                return None;
            }
            pos += 1;
        }
        if key.is_empty() {
            continue;
        }
        if let Some(pattern) = tanstack_key(&key)
            && seen.insert(pattern.clone())
        {
            out.push(pattern);
        }
    }
    None
}

// ---- React Router `app/routes.ts` reader ----

fn react_router_segments(path: &str) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    for part in path.split('/') {
        if part.is_empty() {
            continue;
        }
        if part == "*" {
            segments.push("[...splat]".to_owned());
        } else if let Some(rest) = part.strip_prefix(':') {
            let (name, optional) = match rest.strip_suffix('?') {
                Some(n) => (n, true),
                None => (rest, false),
            };
            if !is_flat_param(name) {
                return None;
            }
            segments.push(if optional { format!("[[...{name}]]") } else { format!("[{name}]") });
        } else if part.ends_with('?') {
            continue;
        } else {
            segments.push(part.to_owned());
        }
    }
    Some(segments)
}

const STATEMENT_STARTS: &[&str] =
    &["export", "import", "const", "let", "var", "function", "class", "type", "interface", "declare"];

struct ConfigReader<'a> {
    tokens: &'a [TsToken],
    routes: Vec<String>,
    flat: bool,
    mixed: bool,
    position: usize,
}

impl<'a> ConfigReader<'a> {
    fn new(tokens: &'a [TsToken], start: usize) -> Self {
        Self { tokens, routes: Vec::new(), flat: false, mixed: false, position: start }
    }

    fn peek(&self, offset: usize) -> Option<&'a TsToken> {
        self.tokens.get(self.position + offset)
    }

    fn take(&mut self, value: &str, kind: Option<TsTokenKind>) -> bool {
        let Some(tok) = self.peek(0) else {
            return false;
        };
        if tok.value != value || kind.is_some_and(|k| tok.kind != k) {
            return false;
        }
        self.position += 1;
        true
    }

    fn string(&mut self) -> Option<&'a str> {
        let tok = self.peek(0)?;
        if tok.kind != TsTokenKind::Str {
            return None;
        }
        self.position += 1;
        Some(tok.value.as_str())
    }

    fn skip_object(&mut self) -> bool {
        let mut depth = 0usize;
        while self.position < self.tokens.len() {
            let tok = &self.tokens[self.position];
            self.position += 1;
            if tok.kind == TsTokenKind::Punct && tok.value == "{" {
                depth += 1;
            } else if tok.kind == TsTokenKind::Punct && tok.value == "}" {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            } else if tok.kind == TsTokenKind::Punct && matches!(tok.value.as_str(), "(" | "[" | "`") {
                return false;
            }
            if depth > READER_DEPTH {
                return false;
            }
        }
        false
    }

    fn flat_default(&mut self) -> bool {
        self.take("await", Some(TsTokenKind::Id));
        self.take("flatRoutes", Some(TsTokenKind::Id))
            && self.take("(", Some(TsTokenKind::Punct))
            && self.take(")", Some(TsTokenKind::Punct))
    }

    fn type_name(&mut self) -> bool {
        if self.peek(0).is_none_or(|t| t.kind != TsTokenKind::Id) {
            return false;
        }
        self.position += 1;
        while self.peek(0).is_some_and(|t| t.value == ".") && self.peek(1).is_some_and(|t| t.kind == TsTokenKind::Id) {
            self.position += 2;
        }
        while self.peek(0).is_some_and(|t| t.value == "[") && self.peek(1).is_some_and(|t| t.value == "]") {
            self.position += 2;
        }
        true
    }

    fn ends_export(&mut self) -> bool {
        if (self.take("satisfies", Some(TsTokenKind::Id)) || self.take("as", Some(TsTokenKind::Id)))
            && !self.type_name()
        {
            return false;
        }
        let Some(next) = self.peek(0) else {
            return true;
        };
        if self.take(";", Some(TsTokenKind::Punct)) {
            return true;
        }
        next.kind == TsTokenKind::Id && STATEMENT_STARTS.contains(&next.value.as_str())
    }

    fn flat_call(&mut self) -> bool {
        if self.take("(", Some(TsTokenKind::Punct)) {
            return self.take("await", Some(TsTokenKind::Id))
                && self.flat_call()
                && self.take(")", Some(TsTokenKind::Punct));
        }
        self.take("flatRoutes", Some(TsTokenKind::Id))
            && self.take("(", Some(TsTokenKind::Punct))
            && self.take(")", Some(TsTokenKind::Punct))
    }

    fn array(&mut self, prefix: &[String], depth: usize) -> bool {
        if depth > READER_DEPTH || !self.take("[", Some(TsTokenKind::Punct)) {
            return false;
        }
        while !self.take("]", Some(TsTokenKind::Punct)) {
            if !self.element(prefix, depth) {
                return false;
            }
            if !self.take(",", Some(TsTokenKind::Punct)) && self.peek(0).map(|t| t.value.as_str()) != Some("]") {
                return false;
            }
        }
        true
    }

    fn add(&mut self, segments: &[String]) -> bool {
        let Some(pattern) = to_pattern(segments) else {
            return false;
        };
        if !self.routes.contains(&pattern) {
            self.routes.push(pattern);
        }
        true
    }

    fn tail(&mut self, prefix: &[String], depth: usize, allow_children: bool) -> Option<bool> {
        let mut children = false;
        while self.take(",", Some(TsTokenKind::Punct)) {
            let next = self.peek(0)?;
            if next.value == ")" {
                break;
            }
            if next.value == "{" {
                if !self.skip_object() {
                    return None;
                }
            } else if next.value == "[" && allow_children && !children {
                let before = self.routes.len();
                if !self.array(prefix, depth + 1) {
                    return None;
                }
                children = self.routes.len() > before || self.flat;
            } else {
                return None;
            }
        }
        self.take(")", Some(TsTokenKind::Punct)).then_some(children)
    }

    fn prefix_call(&mut self, prefix: &[String], depth: usize) -> bool {
        self.position += 1;
        if !self.take("(", Some(TsTokenKind::Punct)) {
            return false;
        }
        let Some(path) = self.string() else {
            return false;
        };
        let Some(segments) = react_router_segments(path) else {
            return false;
        };
        if !self.take(",", Some(TsTokenKind::Punct)) {
            return false;
        }
        let mut combined = prefix.to_vec();
        combined.extend(segments);
        if !self.array(&combined, depth + 1) {
            return false;
        }
        self.take(",", Some(TsTokenKind::Punct));
        self.take(")", Some(TsTokenKind::Punct))
    }

    fn element(&mut self, prefix: &[String], depth: usize) -> bool {
        if self.take("...", Some(TsTokenKind::Punct)) {
            if self.peek(0).map(|t| t.value.as_str()) == Some("prefix") {
                self.mixed = true;
                return self.prefix_call(prefix, depth);
            }
            if !self.flat_call() {
                return false;
            }
            self.flat = true;
            return true;
        }
        self.mixed = true;
        if self.peek(0).is_some_and(|t| t.kind == TsTokenKind::Id && t.value == "prefix") {
            return self.prefix_call(prefix, depth);
        }
        let Some(name) = self.peek(0) else {
            return false;
        };
        if name.kind != TsTokenKind::Id || self.peek(1).map(|t| t.value.as_str()) != Some("(") {
            return false;
        }
        let call_name = name.value.as_str();
        self.position += 2;
        match call_name {
            "index" => {
                if self.string().is_none() {
                    return false;
                }
                if self.tail(prefix, depth, false).is_none() {
                    return false;
                }
                self.add(prefix)
            }
            "route" => {
                let Some(path) = self.string() else {
                    return false;
                };
                let Some(segments) = react_router_segments(path) else {
                    return false;
                };
                if !self.take(",", Some(TsTokenKind::Punct)) || self.string().is_none() {
                    return false;
                }
                let mut own = prefix.to_vec();
                own.extend(segments);
                let Some(children) = self.tail(&own, depth, true) else {
                    return false;
                };
                if children { true } else { self.add(&own) }
            }
            "layout" => {
                if self.string().is_none() {
                    return false;
                }
                self.tail(prefix, depth, true).is_some()
            }
            _ => false,
        }
    }
}

/// Parsed `app/routes.ts` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReactRouterConfig {
    /// Literal route definitions.
    Routes(Vec<String>),
    /// `flatRoutes()` (optionally mixed with explicit routes/prefixes/layouts).
    Flat {
        /// True when other calls sit beside or around `flatRoutes()`.
        mixed: bool,
    },
}

/// Parse a literal `app/routes.ts`.
pub fn parse_react_router_config(text: &str) -> Option<ReactRouterConfig> {
    let tokens = scan_ts_tokens(text, None, false)?;
    let mut start: Option<usize> = None;
    for index in 0..tokens.len().saturating_sub(1) {
        if tokens[index].kind == TsTokenKind::Id
            && tokens[index].value == "export"
            && tokens[index + 1].kind == TsTokenKind::Id
            && tokens[index + 1].value == "default"
        {
            start = Some(index + 2);
            break;
        }
    }
    let start = start?;
    let mut reader = ConfigReader::new(&tokens, start);
    if tokens.get(start).map(|t| t.value.as_str()) != Some("[") {
        return (reader.flat_default() && reader.ends_export()).then_some(ReactRouterConfig::Flat { mixed: false });
    }
    if !reader.array(&[], 0) || !reader.ends_export() {
        return None;
    }
    if !reader.flat {
        Some(ReactRouterConfig::Routes(reader.routes))
    } else {
        Some(ReactRouterConfig::Flat { mixed: reader.mixed })
    }
}

// ---- Merge with `.aiden/canvas.json` (S81) ----

fn pattern_depth(pattern: &str) -> usize {
    if pattern == "/" { 0 } else { pattern.split('/').count().saturating_sub(1) }
}

fn compare_discovered(left: &str, right: &str) -> std::cmp::Ordering {
    let left_dynamic = u8::from(left.contains('['));
    let right_dynamic = u8::from(right.contains('['));
    left_dynamic
        .cmp(&right_dynamic)
        .then_with(|| pattern_depth(left).cmp(&pattern_depth(right)))
        .then_with(|| left.cmp(right))
}

/// Discovered route patterns input for [`merge_route_list`].
#[derive(Debug, Clone)]
pub struct DiscoveredRoutes {
    /// Discovered patterns.
    pub patterns: Vec<String>,
    /// True if discovery hit a cap.
    pub truncated: bool,
}

/// Optional `.aiden/canvas.json` route overrides for [`merge_route_list`].
#[derive(Debug, Clone, Default)]
pub struct RouteListConfig {
    /// Explicit route list replacing discovery.
    pub routes: Option<Vec<String>>,
    /// Filled parameter values per single-parameter pattern.
    pub params: HashMap<String, Vec<String>>,
}

/// Input to [`merge_route_list`].
#[derive(Debug, Clone)]
pub struct MergeRouteListInput {
    /// App root.
    pub app_root: String,
    /// Optional framework id.
    pub framework: Option<FrameworkId>,
    /// Discovered routes, if any.
    pub discovered: Option<DiscoveredRoutes>,
    /// Optional canvas.json config overrides.
    pub config: Option<RouteListConfig>,
}

/// Merge discovered routes and `.aiden/canvas.json` config into an [`AppRouteList`].
pub fn merge_route_list(input: &MergeRouteListInput) -> AppRouteList {
    let config_routes = input.config.as_ref().and_then(|c| c.routes.as_ref());
    let source = if config_routes.is_some() {
        AppRouteListSource::Config
    } else if input.discovered.is_some() {
        AppRouteListSource::Discovered
    } else {
        AppRouteListSource::Fallback
    };
    let entry_source =
        if config_routes.is_some() { AppRouteEntrySource::Config } else { AppRouteEntrySource::Discovered };
    let candidates: Vec<String> = match config_routes {
        Some(routes) => routes.clone(),
        None => {
            let mut list = input.discovered.as_ref().map(|d| d.patterns.clone()).unwrap_or_default();
            list.sort_by(|a, b| compare_discovered(a, b));
            list
        }
    };
    let params = input.config.as_ref().map(|c| &c.params);
    let mut entries: Vec<AppRouteEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |entry: AppRouteEntry| {
        if seen.insert(entry.route.clone()) {
            entries.push(entry);
        }
    };
    push(AppRouteEntry { route: "/".to_owned(), pattern: None, source: entry_source });
    for candidate in &candidates {
        if is_concrete_route(candidate) {
            push(AppRouteEntry { route: candidate.clone(), pattern: None, source: entry_source });
            continue;
        }
        if !is_route_pattern(candidate) {
            continue;
        }
        push(AppRouteEntry { route: candidate.clone(), pattern: Some(candidate.clone()), source: entry_source });
        let names = pattern_params(candidate);
        let values = params.and_then(|map| map.get(candidate));
        if names.len() != 1 {
            continue;
        }
        if let Some(vals) = values {
            for val in vals {
                let mut map = HashMap::new();
                map.insert(names[0].name.clone(), val.clone());
                if let Some(filled) = fill_route(candidate, &map) {
                    push(AppRouteEntry {
                        route: filled,
                        pattern: Some(candidate.clone()),
                        source: AppRouteEntrySource::Config,
                    });
                }
            }
        }
    }
    let truncated = (source == AppRouteListSource::Discovered
        && input.discovered.as_ref().is_some_and(|d| d.truncated))
        || entries.len() > ROUTE_LIMITS.listed;
    entries.truncate(ROUTE_LIMITS.listed);
    AppRouteList { app_root: input.app_root.clone(), framework: input.framework, source, truncated, routes: entries }
}
