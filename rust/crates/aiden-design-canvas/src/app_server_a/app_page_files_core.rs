//! Which file owns an app page, what its copy is called, and TanStack's route literal
//! (`app-page-files-core.ts`, design mode v2 Phase 3c, S95, S101).

use std::collections::{HashMap, HashSet};

pub use aiden_design_core::app_directions::{page_path, strip_variant, variant_base};
use serde::{Deserialize, Serialize};

use crate::app_server_a::app_routes_core::{RouteConvention, TsToken, TsTokenKind, scan_ts_tokens};
use crate::app_server_a::server_core::{posix_basename, posix_dirname, posix_join, posix_normalize};

/// Why a page can't be copied or trashed (S95's table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppPageRefusal {
    /// Config-based router or no file convention.
    ConfigRouter,
    /// Dynamic pattern match.
    Dynamic,
    /// Flat layout route.
    Layout,
    /// No file owns the route.
    NoFile,
    /// Multiple files own the route.
    SeveralFiles,
    /// Sibling copy would lose Next special files.
    SpecialFiles,
    /// Moving file would break relative imports.
    RelativeImports,
    /// Cannot safely rewrite TanStack route literal.
    RouteLiteral,
    /// Too many variants/directions.
    TooMany,
    /// File exceeds size cap.
    TooLarge,
    /// Not a regular file (link, FIFO, hard-linked, directory).
    NotRegular,
    /// Route walk hit cap.
    Truncated,
    /// Workspace is read-only.
    ReadOnly,
}

/// A route file, by its path relative to the app root and the convention that made it a page.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerFile {
    /// Path relative to the app root (POSIX).
    pub app_rel_path: String,
    /// Route convention that owns this file.
    pub convention: RouteConvention,
}

/// A path relative to the app root, as a path relative to the workspace.
pub fn workspace_rel_path(app_root: &str, app_rel_path: &str) -> String {
    if app_root == "." { app_rel_path.to_owned() } else { format!("{app_root}/{app_rel_path}") }
}

fn with_variant(name: &str, n: u8) -> String {
    format!("{}-v{n}", strip_variant(name))
}

fn pattern_matches(pattern: &str, page: &str) -> bool {
    let want: Vec<&str> = if pattern == "/" { Vec::new() } else { pattern[1..].split('/').collect() };
    let have: Vec<&str> = if page == "/" { Vec::new() } else { page[1..].split('/').collect() };
    for (index, segment) in want.iter().enumerate() {
        if segment.starts_with("[[...") {
            return true;
        }
        if segment.starts_with("[...") {
            return have.len() > index;
        }
        if index >= have.len() {
            return false;
        }
        if segment.starts_with('[') {
            continue;
        }
        if *segment != have[index] {
            return false;
        }
    }
    want.len() == have.len()
}

/// Minimal walk view required by [`owner_of`].
pub struct OwnerWalkView<'a> {
    /// Pattern -> owner files.
    pub files: &'a HashMap<String, Vec<OwnerFile>>,
    /// Layout patterns.
    pub layouts: &'a HashSet<String>,
}

/// Outcome of [`owner_of`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerLookup {
    /// Single owning file found.
    Owner(OwnerFile),
    /// Refused (`Dynamic`, `Layout`, `NoFile`, or `SeveralFiles`).
    Refused(AppPageRefusal),
}

/// The one file that owns a page's path, or why there isn't one.
pub fn owner_of(page: &str, walk: &OwnerWalkView<'_>) -> OwnerLookup {
    if let Some(exact) = walk.files.get(page)
        && !exact.is_empty()
    {
        return if exact.len() == 1 {
            OwnerLookup::Owner(exact[0].clone())
        } else {
            OwnerLookup::Refused(AppPageRefusal::SeveralFiles)
        };
    }
    if walk.layouts.contains(page) {
        return OwnerLookup::Refused(AppPageRefusal::Layout);
    }
    for pattern in walk.files.keys().chain(walk.layouts.iter()) {
        if pattern.contains('[') && pattern_matches(pattern, page) {
            return OwnerLookup::Refused(AppPageRefusal::Dynamic);
        }
    }
    OwnerLookup::Refused(AppPageRefusal::NoFile)
}

const FLAT_MARKERS: &[&str] = &["index", "_index", "route", "lazy"];

/// Candidate path for the `n`th variant copy of an owner file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantPathCandidate {
    /// Candidate path relative to the app root.
    pub app_rel_path: String,
    /// Optional new folder (relative to app root) to create for this candidate.
    pub new_folder: Option<String>,
}

/// Where the `n`th copy of `owner` might go, in S95's order.
pub fn variant_path_candidates(owner: &OwnerFile, n: u8) -> Vec<VariantPathCandidate> {
    let dir = posix_dirname(&owner.app_rel_path);
    let name = posix_basename(&owner.app_rel_path);
    let in_dir = |file: String| if dir == "." { file } else { format!("{dir}/{file}") };
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    let mut out: Vec<VariantPathCandidate> = Vec::new();
    out.push(VariantPathCandidate {
        app_rel_path: in_dir(format!("{}{extension}", with_variant(stem, n))),
        new_folder: None,
    });

    let mut tokens: Vec<String> = stem.split('.').map(str::to_owned).collect();
    if tokens.len() >= 2 && tokens.last().is_some_and(|t| FLAT_MARKERS.contains(&t.as_str())) {
        let target_idx = tokens.len() - 2;
        tokens[target_idx] = with_variant(&tokens[target_idx], n);
        out.push(VariantPathCandidate {
            app_rel_path: in_dir(format!("{}{extension}", tokens.join("."))),
            new_folder: None,
        });
    } else if stem == "index" || stem == "_index" {
        out.push(VariantPathCandidate { app_rel_path: in_dir(format!("index-v{n}{extension}")), new_folder: None });
    }

    if dir != "." {
        let parent = posix_dirname(dir);
        let dir_base = posix_basename(dir);
        let renamed =
            if parent == "." { with_variant(dir_base, n) } else { format!("{parent}/{}", with_variant(dir_base, n)) };
        out.push(VariantPathCandidate { app_rel_path: format!("{renamed}/{name}"), new_folder: Some(renamed) });
    }

    let child = in_dir(format!("index-v{n}"));
    out.push(VariantPathCandidate { app_rel_path: format!("{child}/{name}"), new_folder: Some(child) });

    let mut seen = HashSet::new();
    out.into_iter().filter(|c| seen.insert(c.app_rel_path.clone())).collect()
}

const NEXT_SPECIAL: &[&str] = &["layout", "template", "loading", "error", "not-found"];
const NEXT_SPECIAL_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js", "mdx"];

/// Whether a Next App Router copy would lose its folder's special files.
pub fn special_files_lost(owner: &OwnerFile, new_folder: Option<&str>, siblings: &[String]) -> bool {
    let Some(new_folder) = new_folder else {
        return false;
    };
    if owner.convention != RouteConvention::NextApp {
        return false;
    }
    if posix_dirname(new_folder) == posix_dirname(&owner.app_rel_path) {
        return false;
    }
    siblings.iter().any(|sibling| {
        let name = posix_basename(sibling);
        match name.rfind('.') {
            Some(dot) if dot > 0 => {
                NEXT_SPECIAL.contains(&&name[..dot]) && NEXT_SPECIAL_EXTENSIONS.contains(&&name[dot + 1..])
            }
            _ => false,
        }
    })
}

fn is_relative_specifier(specifier: &str) -> bool {
    specifier == "." || specifier == ".." || specifier.starts_with("./") || specifier.starts_with("../")
}

fn astro_frontmatter(source: &str) -> Option<&str> {
    let text = source.strip_prefix('\u{feff}').unwrap_or(source);
    let trimmed = text.trim_start();
    if !trimmed.starts_with("---") {
        return Some("");
    }
    let open = trimmed.find('\n')?;
    let mut line_start = open + 1;
    while line_start < trimmed.len() {
        let next = trimmed[line_start..].find('\n').map(|rel| line_start + rel);
        let end = next.unwrap_or(trimmed.len());
        if trimmed[line_start..end].trim_end() == "---" {
            return Some(&trimmed[open + 1..line_start]);
        }
        match next {
            Some(nl) => line_start = nl + 1,
            None => break,
        }
    }
    None
}

/// Source kind for [`relative_imports_moved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSourceKind {
    /// TypeScript / JavaScript / TSX / JSX.
    Ts,
    /// Astro (frontmatter only).
    Astro,
}

/// Whether moving a file from `from_dir` to `to_dir` would change what any of its relative imports resolve to.
pub fn relative_imports_moved(source: &str, from_dir: &str, to_dir: &str, kind: ImportSourceKind) -> bool {
    if posix_normalize(from_dir) == posix_normalize(to_dir) {
        return false;
    }
    let code = match kind {
        ImportSourceKind::Astro => match astro_frontmatter(source) {
            Some(fm) => fm,
            None => return true,
        },
        ImportSourceKind::Ts => source,
    };
    let Some(tokens) = scan_ts_tokens(code, None, false) else {
        return true;
    };
    let moves = |specifier: &str| {
        is_relative_specifier(specifier) && posix_join(from_dir, specifier) != posix_join(to_dir, specifier)
    };
    for index in 0..tokens.len() {
        let token = &tokens[index];
        if token.kind != TsTokenKind::Id {
            continue;
        }
        let next = tokens.get(index + 1);
        if matches!(token.value.as_str(), "from" | "import")
            && let Some(n) = next
            && n.kind == TsTokenKind::Str
        {
            if moves(&n.value) {
                return true;
            }
        } else if matches!(token.value.as_str(), "import" | "require")
            && let Some(n) = next
            && n.kind == TsTokenKind::Punct
            && n.value == "("
        {
            let argument = tokens.get(index + 2);
            let close = tokens.get(index + 3);
            let valid_arg = argument.is_some_and(|a| a.kind == TsTokenKind::Str);
            let valid_close =
                close.is_some_and(|c| c.kind == TsTokenKind::Punct && matches!(c.value.as_str(), ")" | ","));
            if !valid_arg || !valid_close {
                return true;
            }
            if let Some(a) = argument
                && moves(&a.value)
            {
                return true;
            }
        }
    }
    false
}

const TANSTACK_ROUTES: &str = "src/routes/";
const TANSTACK_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js"];

fn split_dots(name: &str) -> Option<Vec<String>> {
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
    tokens.push(current);
    (!escaped && tokens.iter().all(|t| !t.is_empty())).then_some(tokens)
}

/// The path TanStack's generator writes into a route file's `createFileRoute(...)` (S101).
pub fn tanstack_route_id(app_rel_path: &str) -> Option<String> {
    let rest = app_rel_path.strip_prefix(TANSTACK_ROUTES)?;
    let dot = rest.rfind('.')?;
    let last_slash_plus = rest.rfind('/').map(|i| i + 1).unwrap_or(0);
    if dot <= last_slash_plus || !TANSTACK_EXTENSIONS.contains(&&rest[dot + 1..]) {
        return None;
    }
    let mut tokens: Vec<String> = Vec::new();
    for part in rest[..dot].split('/') {
        tokens.extend(split_dots(part)?);
    }
    if tokens.len() > 1 && tokens.last().map(String::as_str) == Some("lazy") {
        tokens.pop();
    }
    if tokens.len() > 1 && tokens.last().map(String::as_str) == Some("route") {
        tokens.pop();
    }
    if tokens.last().map(String::as_str) == Some("index") {
        let parent = &tokens[..tokens.len() - 1];
        return Some(if parent.is_empty() { "/".to_owned() } else { format!("/{}/", parent.join("/")) });
    }
    Some(format!("/{}", tokens.join("/")))
}

const ROUTE_CALLS: &[&str] = &["createFileRoute", "createLazyFileRoute"];

fn is_punct(token: Option<&TsToken>, value: &str) -> bool {
    token.is_some_and(|t| t.kind == TsTokenKind::Punct && t.value == value)
}

/// Result of [`rewrite_tanstack_literal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteLiteralResult {
    /// Rewritten (or unchanged when no call site exists) bytes.
    Bytes(Vec<u8>),
    /// Refused (`route-literal`).
    Refused,
}

/// Rewrites the single `createFileRoute(from)` / `createLazyFileRoute(from)` literal to `to`,
/// keeping the same quotes and every other byte unchanged (S101).
pub fn rewrite_tanstack_literal(bytes: &[u8], from: &str, to: &str) -> RewriteLiteralResult {
    if to.chars().any(|c| matches!(c, '\'' | '"' | '\\' | '\r' | '\n' | '\u{2028}' | '\u{2029}')) {
        return RewriteLiteralResult::Refused;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return RewriteLiteralResult::Refused;
    };
    if text.as_bytes() != bytes {
        return RewriteLiteralResult::Refused;
    }
    if !ROUTE_CALLS.iter().any(|name| text.contains(name)) {
        return RewriteLiteralResult::Bytes(bytes.to_vec());
    }
    let Some(tokens) = scan_ts_tokens(text, None, true) else {
        return RewriteLiteralResult::Refused;
    };
    let mut site: Option<usize> = None;
    for index in 0..tokens.len() {
        let token = &tokens[index];
        if token.kind != TsTokenKind::Id {
            continue;
        }
        if token.value == "import"
            && is_punct(tokens.get(index + 1), "*")
            && tokens.get(index + 2).map(|t| t.value.as_str()) == Some("as")
            && tokens.get(index + 4).map(|t| t.value.as_str()) == Some("from")
            && tokens.get(index + 5).is_some_and(|t| t.kind == TsTokenKind::Str && t.value.starts_with("@tanstack/"))
        {
            return RewriteLiteralResult::Refused;
        }
        if !ROUTE_CALLS.contains(&token.value.as_str()) {
            continue;
        }
        let next = tokens.get(index + 1);
        if next.is_some_and(|n| n.kind == TsTokenKind::Id && n.value == "as") {
            return RewriteLiteralResult::Refused;
        }
        if index > 0 && is_punct(tokens.get(index - 1), ".") {
            continue;
        }
        if !is_punct(next, "(") {
            continue;
        }
        if site.is_some() {
            return RewriteLiteralResult::Refused;
        }
        site = Some(index);
    }
    let Some(site_idx) = site else {
        return RewriteLiteralResult::Bytes(bytes.to_vec());
    };
    let Some(literal) = tokens.get(site_idx + 2) else {
        return RewriteLiteralResult::Refused;
    };
    if literal.kind != TsTokenKind::Str || !is_punct(tokens.get(site_idx + 3), ")") || literal.value != from {
        return RewriteLiteralResult::Refused;
    }
    let (Some(start), Some(end)) = (literal.start, literal.end) else {
        return RewriteLiteralResult::Refused;
    };
    let Some(raw) = text.get(start..end) else {
        return RewriteLiteralResult::Refused;
    };
    let raw_bytes = raw.as_bytes();
    let Some(&quote_byte) = raw_bytes.first() else {
        return RewriteLiteralResult::Refused;
    };
    if (quote_byte != b'\'' && quote_byte != b'"')
        || raw_bytes.last().copied() != Some(quote_byte)
        || raw.contains('\\')
        || raw.get(1..raw.len() - 1) != Some(from)
    {
        return RewriteLiteralResult::Refused;
    }
    let quote = quote_byte as char;
    let replacement = format!("{quote}{to}{quote}");
    let mut out = Vec::with_capacity(bytes.len() - raw.len() + replacement.len());
    out.extend_from_slice(&bytes[..start]);
    out.extend_from_slice(replacement.as_bytes());
    out.extend_from_slice(&bytes[end..]);
    RewriteLiteralResult::Bytes(out)
}
