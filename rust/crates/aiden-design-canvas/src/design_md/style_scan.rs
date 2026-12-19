//! Workspace style scanner (`main/services/design-canvas/design-md/style-scan.ts`).
//!
//! Reads CSS/SCSS/Less, Tailwind configs (without executing JS), and design-token JSON
//! files, reducing everything to strict literal colours, token names, and font families.

use std::collections::HashSet;
use std::path::Path;

use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use walkdir::WalkDir;

use crate::design_md::support::{AbortError, CancellationToken, read_bounded};

/// Maximum colours returned by style scanning.
pub const DESIGN_SYSTEM_MAX_COLORS: usize = 16;
/// Maximum fonts returned by style scanning.
pub const DESIGN_SYSTEM_MAX_FONTS: usize = 4;
/// Maximum values read from one Tailwind config or token JSON file.
pub const DESIGN_SYSTEM_MAX_CONFIG_VALUES: usize = 5_000;

const MAX_SOURCES: usize = 6;
const MIN_BARE_COLOR_USES: usize = 2;
const MAX_TOKEN_NAME_WORDS: usize = 5;
const MAX_JOINED_TOKEN_NAME: usize = 64;
const MAX_FAMILY_WORDS: usize = 4;
const MAX_FILES: usize = 12;
const MAX_FILE_BYTES: usize = 256 * 1024;

/// A style file read by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemFile {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// File text.
    pub text: String,
}

/// One detected colour token or repeated bare colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedColor {
    /// Token name (`--primary`, `$brand`, `brand-500`), or `None` for a bare value.
    pub name: Option<String>,
    /// Normalized literal colour value.
    pub value: String,
    /// Optional dark-mode colour value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<String>,
    /// Source file path.
    pub source: String,
}

/// One detected font family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedFont {
    /// Variable or role name (`--font-sans`, `display`), or `None`.
    pub name: Option<String>,
    /// Cleaned leading font family name.
    pub family: String,
    /// Source file path.
    pub source: String,
}

/// Result of style detection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedDesignSystem {
    /// Detected colours (capped at 16).
    pub colors: Vec<DetectedColor>,
    /// Detected fonts (capped at 4).
    pub fonts: Vec<DetectedFont>,
    /// Source files, most telling first (capped at 6).
    pub sources: Vec<String>,
}

const SKIPPED_SEGMENTS: [&str; 8] =
    ["node_modules", "vendor", "vendors", "third_party", "dist", "build", "out", "coverage"];

const TELLING_CSS_BASES: [&str; 19] = [
    "global",
    "globals",
    "theme",
    "themes",
    "token",
    "tokens",
    "design-tokens",
    "variables",
    "vars",
    "color",
    "colors",
    "colour",
    "colours",
    "base",
    "app",
    "index",
    "main",
    "style",
    "styles",
];

fn is_telling_css(name_lower: &str) -> bool {
    let Some(dot) = name_lower.rfind('.') else { return false };
    let (base, ext) = name_lower.split_at(dot);
    if !matches!(ext, ".css" | ".scss" | ".less") {
        return false;
    }
    base == "root" || TELLING_CSS_BASES.contains(&base)
}

/// Rank how telling a workspace file is for its design system (`0` = skipped).
pub fn design_system_file_rank(relative_path: &str) -> u32 {
    let segments: Vec<&str> = relative_path.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&last) = segments.last() else { return 0 };
    if segments[0] == "design" {
        return 0;
    }
    if segments.iter().any(|seg| seg.starts_with('.') || SKIPPED_SEGMENTS.contains(&seg.to_ascii_lowercase().as_str()))
    {
        return 0;
    }
    let name = last.to_ascii_lowercase();
    if name.ends_with(".min.css") {
        return 0;
    }
    let shallow = u32::from(segments.len() <= 3);
    if matches!(
        name.as_str(),
        "tailwind.config.js"
            | "tailwind.config.cjs"
            | "tailwind.config.mjs"
            | "tailwind.config.ts"
            | "tailwind.config.cts"
            | "tailwind.config.mts"
    ) {
        return 6 + shallow;
    }
    let is_token_json = name == "token.json"
        || name == "tokens.json"
        || name.ends_with(".token.json")
        || name.ends_with("-token.json")
        || name.ends_with(".tokens.json")
        || name.ends_with("-tokens.json")
        || name == "theme.json"
        || name.ends_with(".theme.json");
    if is_token_json {
        return 6 + shallow;
    }
    if name.ends_with(".css") || name.ends_with(".scss") || name.ends_with(".less") {
        return (if is_telling_css(&name) { 4 } else { 2 }) + shallow;
    }
    0
}

fn without_important(raw: &str) -> &str {
    let value = raw.trim();
    if value.len() >= 10 {
        let split_at = value.len() - 10;
        if value.is_char_boundary(split_at) && value[split_at..].eq_ignore_ascii_case("!important") {
            return value[..split_at].trim();
        }
    }
    value
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_hex_color(value: &str) -> bool {
    let Some(hex) = value.strip_prefix('#') else { return false };
    matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_color_function(value: &str) -> bool {
    let Some(open) = value.find('(') else { return false };
    if !value.ends_with(')') {
        return false;
    }
    let name = value[..open].to_ascii_lowercase();
    if !matches!(name.as_str(), "rgb" | "rgba" | "hsl" | "hsla" | "oklch" | "oklab" | "lab" | "lch" | "hwb") {
        return false;
    }
    let inner = &value[open + 1..value.len() - 1];
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || matches!(b, b'.' | b'%' | b'+' | b'-' | b',' | b'/') || b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let rest = &bytes[i..];
        if rest.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(b"deg")) {
            i += 3;
            continue;
        }
        if rest.get(..4).is_some_and(|s| s.eq_ignore_ascii_case(b"turn") || s.eq_ignore_ascii_case(b"none")) {
            i += 4;
            continue;
        }
        return false;
    }
    true
}

fn is_number_1_to_3(s: &str) -> bool {
    let (int_part, frac_part) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    if !(1..=3).contains(&int_part.len()) || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    true
}

fn is_hsl_channels(value: &str) -> bool {
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() != 3 {
        return false;
    }
    let Some(s) = parts[1].strip_suffix('%') else { return false };
    let Some(l) = parts[2].strip_suffix('%') else { return false };
    is_number_1_to_3(parts[0]) && is_number_1_to_3(s) && is_number_1_to_3(l)
}

/// Parse a strict literal colour value, or `None` if not a literal colour.
pub fn parse_design_color(raw: &str) -> Option<String> {
    if raw.len() > 256 {
        return None;
    }
    let value = without_important(raw);
    if value.len() > 64 {
        return None;
    }
    if is_hex_color(value) {
        return Some(value.to_ascii_lowercase());
    }
    if is_color_function(value) {
        return Some(collapse_whitespace(value).to_ascii_lowercase());
    }
    if is_hsl_channels(value) {
        return Some(format!("hsl({})", collapse_whitespace(value)));
    }
    None
}

/// Trim `raw`, replace runs of `.`, `/`, and whitespace with `-`, and collapse 3+ dashes to `--`.
pub fn collapsed_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut step1 = String::with_capacity(trimmed.len());
    let mut in_sep = false;
    for ch in trimmed.chars() {
        if ch == '.' || ch == '/' || ch.is_whitespace() {
            if !in_sep {
                step1.push('-');
                in_sep = true;
            }
        } else {
            step1.push(ch);
            in_sep = false;
        }
    }
    let mut out = String::with_capacity(step1.len());
    let mut dashes = 0usize;
    for ch in step1.chars() {
        if ch == '-' {
            dashes += 1;
            if dashes <= 2 {
                out.push('-');
            }
        } else {
            dashes = 0;
            out.push(ch);
        }
    }
    out
}

fn is_name_sep(ch: char) -> bool {
    ch == '-' || ch == '.' || ch == '/' || ch.is_whitespace()
}

fn shortened_run(run: &str) -> String {
    if run.chars().all(char::is_whitespace) {
        return " ".to_owned();
    }
    let leading_ws = run.chars().next().is_some_and(char::is_whitespace);
    let trailing_ws = run.chars().next_back().is_some_and(char::is_whitespace);
    let trimmed = run.trim();

    let mut middle = String::new();
    let mut dashes = 0usize;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() && dashes < 3 {
        if chars[i] == '-' {
            let start = i;
            while i < chars.len() && chars[i] == '-' {
                i += 1;
            }
            let len = i - start;
            for _ in 0..len.min(3) {
                middle.push('-');
            }
            dashes += len;
        } else {
            while i < chars.len() && chars[i] != '-' {
                i += 1;
            }
            middle.push('/');
            dashes += 1;
        }
    }

    let mut out = String::with_capacity(middle.len() + 2);
    if leading_ws {
        out.push(' ');
    }
    out.push_str(&middle);
    if trailing_ws {
        out.push(' ');
    }
    out
}

/// Shorten every run of dashes, dots, slashes, and whitespace to at most 7 chars while
/// preserving [`collapsed_name`] equivalence even when joined with surrounding text.
pub fn shortened_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(128));
    let mut run_start: Option<usize> = None;
    for (idx, ch) in raw.char_indices() {
        if is_name_sep(ch) {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else {
            if let Some(start) = run_start.take() {
                out.push_str(&shortened_run(&raw[start..idx]));
            }
            out.push(ch);
        }
    }
    if let Some(start) = run_start {
        out.push_str(&shortened_run(&raw[start..]));
    }
    out
}

fn is_valid_token_name_shape(name: &str) -> bool {
    let body =
        name.strip_prefix("--").or_else(|| name.strip_prefix('$')).or_else(|| name.strip_prefix('@')).unwrap_or(name);
    let bytes = body.as_bytes();
    if bytes.is_empty() || bytes.len() > 40 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return false;
    }
    bytes[1..].iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn token_name(raw: Option<&str>) -> Option<String> {
    let name = collapsed_name(raw?);
    if !is_valid_token_name_shape(&name) {
        return None;
    }
    let stripped =
        name.strip_prefix("--").or_else(|| name.strip_prefix('$')).or_else(|| name.strip_prefix('@')).unwrap_or(&name);
    let words = stripped.split(['-', '_']).filter(|w| !w.is_empty()).count();
    (words <= MAX_TOKEN_NAME_WORDS).then_some(name)
}

const GENERIC_FAMILIES: [&str; 20] = [
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "math",
    "emoji",
    "fangsong",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "-apple-system",
    "blinkmacsystemfont",
    "inherit",
    "initial",
    "unset",
    "revert",
    "none",
];

fn plain_family(family: &str) -> bool {
    let bytes = family.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes[1..].iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'-')) {
        return false;
    }
    let words: Vec<&str> = family.split_whitespace().collect();
    words.len() == 1
        || (words.len() <= MAX_FAMILY_WORDS
            && words.iter().all(|w| w.bytes().next().is_some_and(|b| b.is_ascii_uppercase() || b.is_ascii_digit())))
}

fn leading_family(entries: &[String]) -> Option<String> {
    let first = entries.first()?.trim();
    let unquoted = first.strip_prefix('"').or_else(|| first.strip_prefix('\'')).unwrap_or(first);
    let unquoted = unquoted.strip_suffix('"').or_else(|| unquoted.strip_suffix('\'')).unwrap_or(unquoted).trim();
    if unquoted.is_empty()
        || unquoted.contains("var(")
        || GENERIC_FAMILIES.contains(&unquoted.to_ascii_lowercase().as_str())
    {
        return None;
    }
    let family = collapse_whitespace(unquoted);
    plain_family(&family).then_some(family)
}

fn font_stack(value: &str) -> Vec<String> {
    without_important(value).split(',').map(str::to_owned).collect()
}

struct FoundColor {
    name: Option<String>,
    value: String,
    dark: bool,
    source: String,
}

struct FoundFont {
    name: Option<String>,
    family: String,
    source: String,
}

#[derive(Default)]
struct Found {
    colors: Vec<FoundColor>,
    fonts: Vec<FoundFont>,
}

fn add_color(found: &mut Found, name: Option<String>, raw: &str, dark: bool, source: &str) {
    if let Some(value) = parse_design_color(raw) {
        found.colors.push(FoundColor { name, value, dark, source: source.to_owned() });
    }
}

fn add_font_str(found: &mut Found, name: Option<String>, raw: &str, source: &str) {
    if let Some(family) = leading_family(&font_stack(raw)) {
        found.fonts.push(FoundFont { name, family, source: source.to_owned() });
    }
}

fn add_font_list(found: &mut Found, name: Option<String>, entries: &[String], source: &str) {
    if let Some(family) = leading_family(entries) {
        found.fonts.push(FoundFont { name, family, source: source.to_owned() });
    }
}

// ----------------------------- CSS, SCSS, Less ----------------------------

fn has_word_dark(text: &str) -> bool {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let lbytes = lower.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i + 4 <= lbytes.len() {
        if &lbytes[i..i + 4] == b"dark" {
            let before_ok = i == 0 || !is_word(bytes[i - 1]);
            let after_ok = i + 4 == lbytes.len() || !is_word(bytes[i + 4]);
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn strip_css_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        let after = &rest[start + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn is_block_css_property(prop: &str) -> bool {
    if let Some(rest) = prop.strip_prefix("--") {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    } else {
        !prop.is_empty() && prop.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
    }
}

fn is_top_level_var(prop: &str) -> bool {
    let Some(rest) = prop.strip_prefix('$').or_else(|| prop.strip_prefix('@')) else { return false };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

struct CssDecl {
    property: String,
    value: String,
    dark: bool,
}

fn css_declarations(text: &str) -> Vec<CssDecl> {
    let source = strip_css_comments(text);
    let mut declarations = Vec::new();
    let mut blocks: Vec<bool> = Vec::new();
    let mut dark_blocks = 0usize;
    let mut buffer = String::new();
    let mut quote: Option<char> = None;
    let mut parens = 0usize;

    let flush = |buf: &mut String, blocks: &[bool], dark_blocks: usize, decls: &mut Vec<CssDecl>| {
        if let Some(colon) = buf.find(':')
            && colon > 0
        {
            let property = buf[..colon].trim();
            let value = buf[colon + 1..].trim();
            let allowed = if !blocks.is_empty() { is_block_css_property(property) } else { is_top_level_var(property) };
            if allowed && !value.is_empty() {
                decls.push(CssDecl { property: property.to_owned(), value: value.to_owned(), dark: dark_blocks > 0 });
            }
        }
        buf.clear();
    };

    let mut chars = source.chars();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            buffer.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    buffer.push(next);
                }
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            buffer.push(ch);
            continue;
        }
        if ch == '(' {
            parens += 1;
        } else if ch == ')' {
            parens = parens.saturating_sub(1);
        }
        if parens == 0 && ch == '{' {
            let dark = has_word_dark(&buffer);
            blocks.push(dark);
            if dark {
                dark_blocks += 1;
            }
            buffer.clear();
        } else if parens == 0 && ch == '}' {
            flush(&mut buffer, &blocks, dark_blocks, &mut declarations);
            if blocks.pop() == Some(true) {
                dark_blocks = dark_blocks.saturating_sub(1);
            }
        } else if parens == 0 && ch == ';' {
            flush(&mut buffer, &blocks, dark_blocks, &mut declarations);
        } else {
            buffer.push(ch);
        }
    }
    declarations
}

fn read_style_sheet(found: &mut Found, file: &DesignSystemFile) {
    for decl in css_declarations(&file.text) {
        let lower = decl.property.to_ascii_lowercase();
        if lower == "font-family" {
            add_font_str(found, None, &decl.value, &file.path);
            continue;
        }
        let is_var =
            decl.property.starts_with("--") || decl.property.starts_with('$') || decl.property.starts_with('@');
        if is_var
            && (lower.contains("font") || lower.contains("family") || lower.contains("typeface"))
            && parse_design_color(&decl.value).is_none()
        {
            add_font_str(found, token_name(Some(&decl.property)), &decl.value, &file.path);
            continue;
        }
        if is_var {
            add_color(found, token_name(Some(&decl.property)), &decl.value, decl.dark, &file.path);
        } else if matches!(
            lower.as_str(),
            "color"
                | "background"
                | "background-color"
                | "border-color"
                | "fill"
                | "stroke"
                | "outline-color"
                | "accent-color"
        ) {
            add_color(found, None, &decl.value, decl.dark, &file.path);
        }
    }
}

// ------------------------------ Tailwind config ---------------------------

enum JsLiteral {
    Str(String),
    Arr(Vec<JsLiteral>),
    Obj(IndexMap<String, JsLiteral>),
    None,
}

fn byte_at(text: &str, idx: usize) -> Option<u8> {
    text.as_bytes().get(idx).copied()
}

fn skip_space(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    while index < bytes.len() {
        if bytes[index].is_ascii_whitespace() {
            index += 1;
        } else if bytes[index..].starts_with(b"//") {
            match bytes[index..].iter().position(|&b| b == b'\n') {
                Some(rel) => index += rel,
                None => return bytes.len(),
            }
        } else if bytes[index..].starts_with(b"/*") {
            let after = &bytes[index + 2..];
            match after.windows(2).position(|w| w == b"*/") {
                Some(rel) => index += 2 + rel + 2,
                None => return bytes.len(),
            }
        } else {
            break;
        }
    }
    index
}

fn next_char_end(bytes: &[u8], start: usize) -> usize {
    if start >= bytes.len() {
        return bytes.len();
    }
    let mut i = start + 1;
    while i < bytes.len() && (bytes[i] & 0b1100_0000) == 0b1000_0000 {
        i += 1;
    }
    i
}

fn scan_string(text: &str, start: usize) -> (usize, bool) {
    let bytes = text.as_bytes();
    let Some(&quote) = bytes.get(start) else { return (start, false) };
    let mut index = start + 1;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'\\' {
            if bytes.get(index + 1) == Some(&b'\r') && bytes.get(index + 2) == Some(&b'\n') {
                index += 3;
            } else {
                index = next_char_end(bytes, index + 1);
            }
            continue;
        }
        if b == quote {
            return (index + 1, true);
        }
        if quote != b'`' && (b == b'\n' || b == b'\r') {
            return (index, false);
        }
        index += 1;
    }
    (bytes.len(), false)
}

fn regex_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut in_class = false;
    let mut index = start + 1;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'\n' || b == b'\r' {
            return index;
        }
        if b == b'\\' {
            if matches!(bytes.get(index + 1), Some(b'\n' | b'\r')) {
                return index + 1;
            }
            index = next_char_end(bytes, index + 1);
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else if b == b'[' {
            in_class = true;
        } else if b == b'/' {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

const BEFORE_REGEX: &[u8] = b"(,=:[!&|?{};+-*%<>~^";

fn skip_expression(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = start;
    let mut previous: Option<u8> = None;
    let mut previous_index: Option<usize> = None;
    while index < bytes.len() {
        let b = bytes[index];
        if matches!(b, b'"' | b'\'' | b'`') {
            index = scan_string(text, index).0;
            previous = Some(b);
            previous_index = None;
            continue;
        }
        if b == b'/' {
            if matches!(bytes.get(index + 1), Some(b'/' | b'*')) {
                index = skip_space(text, index);
                continue;
            }
            let after_increment = matches!(previous, Some(b'+' | b'-'))
                && previous_index.and_then(|pi| pi.checked_sub(1)).and_then(|p| bytes.get(p).copied()) == previous;
            if previous.is_none() || (previous.is_some_and(|p| BEFORE_REGEX.contains(&p)) && !after_increment) {
                index = regex_end(text, index);
                previous = Some(b'/');
                previous_index = None;
                continue;
            }
        }
        if matches!(b, b'{' | b'[' | b'(') {
            depth += 1;
        } else if matches!(b, b'}' | b']' | b')') {
            if depth == 0 {
                return index;
            }
            depth -= 1;
        } else if b == b',' && depth == 0 {
            return index;
        }
        if !b.is_ascii_whitespace() {
            previous = Some(b);
            previous_index = Some(index);
        }
        index += 1;
    }
    index
}

fn read_key(text: &str, start: usize) -> Option<(String, usize)> {
    let b = byte_at(text, start)?;
    if b == b'"' || b == b'\'' {
        let (end, closed) = scan_string(text, start);
        return closed.then(|| text.get(start + 1..end.saturating_sub(1)).map(|s| (s.to_owned(), end))).flatten();
    }
    let slice = &text.as_bytes()[start..(start + 64).min(text.len())];
    let len = slice.iter().take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$').count();
    (len > 0).then(|| text.get(start..start + len).map(|s| (s.to_owned(), start + len))).flatten()
}

fn read_literal(text: &str, start: usize, budget: &mut usize, depth: usize) -> (JsLiteral, usize) {
    *budget += 1;
    if *budget > DESIGN_SYSTEM_MAX_CONFIG_VALUES {
        return (JsLiteral::None, text.len());
    }
    let mut index = skip_space(text, start);
    if depth > 12 {
        return (JsLiteral::None, skip_expression(text, index));
    }
    let Some(b) = byte_at(text, index) else {
        return (JsLiteral::None, index);
    };
    if matches!(b, b'"' | b'\'' | b'`') {
        let (end, closed) = scan_string(text, index);
        if !closed {
            return (JsLiteral::None, end);
        }
        let Some(body) = text.get(index + 1..end.saturating_sub(1)) else {
            return (JsLiteral::None, end);
        };
        if b == b'`' && body.contains("${") {
            return (JsLiteral::None, end);
        }
        return (JsLiteral::Str(body.to_owned()), end);
    }
    if b == b'{' {
        let mut obj = IndexMap::new();
        index += 1;
        while index < text.len() {
            index = skip_space(text, index);
            match byte_at(text, index) {
                Some(b'}') => return (JsLiteral::Obj(obj), index + 1),
                Some(b',') => {
                    index += 1;
                    continue;
                }
                None => break,
                _ => {}
            }
            let before = index;
            if let Some((key, key_end)) = read_key(text, index) {
                index = skip_space(text, key_end);
                if byte_at(text, index) == Some(b':') {
                    let (val, end) = read_literal(text, index + 1, budget, depth + 1);
                    if !matches!(val, JsLiteral::None) && !obj.contains_key(&key) {
                        obj.insert(key, val);
                    }
                    index = end;
                } else {
                    index = skip_expression(text, index);
                }
            } else {
                index = skip_expression(text, index);
            }
            if index <= before {
                return (JsLiteral::Obj(obj), (before + 1).min(text.len()));
            }
        }
        return (JsLiteral::Obj(obj), index);
    }
    if b == b'[' {
        let mut arr = Vec::new();
        index += 1;
        while index < text.len() {
            index = skip_space(text, index);
            match byte_at(text, index) {
                Some(b']') => return (JsLiteral::Arr(arr), index + 1),
                Some(b',') => {
                    index += 1;
                    continue;
                }
                None => break,
                _ => {}
            }
            let (val, end) = read_literal(text, index, budget, depth + 1);
            if !matches!(val, JsLiteral::None) {
                arr.push(val);
            }
            if end <= index {
                return (JsLiteral::Arr(arr), (index + 1).min(text.len()));
            }
            index = end;
        }
        return (JsLiteral::Arr(arr), index);
    }
    (JsLiteral::None, skip_expression(text, index))
}

fn joined_name(prefix: Option<&str>, key: &str) -> Option<String> {
    let prefix = prefix?;
    let combined = if prefix.is_empty() { key.to_owned() } else { format!("{prefix}-{key}") };
    let joined = shortened_name(&combined);
    (collapsed_name(&joined).len() <= MAX_JOINED_TOKEN_NAME).then_some(joined)
}

/// JS `Object.entries` key order: canonical array-index keys ascending first, then other keys in insertion order.
fn js_ordered_keys<'a, V>(map: &'a IndexMap<String, V>) -> Vec<(&'a String, &'a V)> {
    let mut indices: Vec<(u32, &'a String, &'a V)> = Vec::new();
    let mut strings: Vec<(&'a String, &'a V)> = Vec::new();
    for (k, v) in map {
        if let Ok(n) = k.parse::<u32>()
            && n < u32::MAX
            && n.to_string() == *k
        {
            indices.push((n, k, v));
            continue;
        }
        strings.push((k, v));
    }
    indices.sort_by_key(|(n, _, _)| *n);
    let mut out: Vec<(&'a String, &'a V)> = indices.into_iter().map(|(_, k, v)| (k, v)).collect();
    out.extend(strings);
    out
}

fn flatten_colors(found: &mut Found, value: &JsLiteral, prefix: Option<&str>, source: &str, depth: usize) {
    if depth > 4 {
        return;
    }
    match value {
        JsLiteral::Str(s) => add_color(found, token_name(prefix), s, false, source),
        JsLiteral::Obj(obj) => {
            for (key, entry) in js_ordered_keys(obj) {
                let next_name = if key == "DEFAULT" { prefix.map(str::to_owned) } else { joined_name(prefix, key) };
                flatten_colors(found, entry, next_name.as_deref(), source, depth + 1);
            }
        }
        JsLiteral::Arr(_) | JsLiteral::None => {}
    }
}

fn read_tailwind_config(found: &mut Found, file: &DesignSystemFile) {
    let text = &file.text;
    let bytes = text.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut budget = 0usize;
    let mut read_to = 0usize;
    let mut pos = 0usize;
    while pos < bytes.len() {
        if budget >= DESIGN_SYSTEM_MAX_CONFIG_VALUES {
            break;
        }
        if pos < read_to {
            pos = read_to;
            continue;
        }
        let matched = if bytes[pos..].starts_with(b"colors") {
            Some(("colors", 6usize))
        } else if bytes[pos..].starts_with(b"fontFamily") {
            Some(("fontFamily", 10usize))
        } else {
            None
        };
        let Some((kind, kw_len)) = matched else {
            pos += 1;
            continue;
        };
        let before_ok = pos == 0 || !is_word(bytes[pos - 1]);
        let after_ok = pos + kw_len == bytes.len() || !is_word(bytes[pos + kw_len]);
        if !before_ok || !after_ok {
            pos += 1;
            continue;
        }
        let mut cursor = pos + kw_len;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b':') {
            pos += 1;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'{') {
            pos += 1;
            continue;
        }
        let (val, end) = read_literal(text, cursor, &mut budget, 0);
        read_to = end;
        pos = end.max(pos + 1);
        if let JsLiteral::Obj(block) = val {
            if kind == "colors" {
                flatten_colors(found, &JsLiteral::Obj(block), Some(""), &file.path, 0);
            } else {
                for (role, stack) in js_ordered_keys(&block) {
                    let name = token_name(Some(role));
                    match stack {
                        JsLiteral::Str(s) => add_font_str(found, name, s, &file.path),
                        JsLiteral::Arr(items) => {
                            let strings: Vec<String> = items
                                .iter()
                                .filter_map(|item| match item {
                                    JsLiteral::Str(s) => Some(s.clone()),
                                    _ => None,
                                })
                                .collect();
                            add_font_list(found, name, &strings, &file.path);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

// -------------------------------- Token JSON ------------------------------

fn read_token_json(found: &mut Found, file: &DesignSystemFile) {
    let Ok(parsed) = serde_json::from_str::<JsonValue>(&file.text) else {
        return;
    };
    let mut visited = 0usize;

    fn walk(
        found: &mut Found,
        file_path: &str,
        node: &JsonValue,
        depth: usize,
        name: Option<&str>,
        font: bool,
        visited: &mut usize,
    ) {
        *visited += 1;
        if *visited > DESIGN_SYSTEM_MAX_CONFIG_VALUES || depth > 8 {
            return;
        }
        match node {
            JsonValue::Array(items) => {
                for item in items {
                    walk(found, file_path, item, depth + 1, name, font, visited);
                }
            }
            JsonValue::Object(record) => {
                let label = record
                    .get("slug")
                    .and_then(JsonValue::as_str)
                    .or_else(|| record.get("name").and_then(JsonValue::as_str));
                if let Some(lbl) = label {
                    if let Some(color) = record.get("color").and_then(JsonValue::as_str) {
                        add_color(found, token_name(Some(lbl)), color, false, file_path);
                        return;
                    }
                    if let Some(ff) = record.get("fontFamily").and_then(JsonValue::as_str) {
                        add_font_str(found, token_name(Some(lbl)), ff, file_path);
                        return;
                    }
                }
                let token_value = record.get("$value").or_else(|| record.get("value"));
                if let Some(val) = token_value {
                    let ty = record
                        .get("$type")
                        .and_then(JsonValue::as_str)
                        .or_else(|| record.get("type").and_then(JsonValue::as_str))
                        .unwrap_or("");
                    if ty.to_ascii_lowercase().contains("font") || font {
                        match val {
                            JsonValue::String(s) => add_font_str(found, token_name(name), s, file_path),
                            JsonValue::Array(arr) => {
                                let strs: Vec<String> =
                                    arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                                add_font_list(found, token_name(name), &strs, file_path);
                            }
                            _ => {}
                        }
                    } else if let Some(s) = val.as_str() {
                        add_color(found, token_name(name), s, false, file_path);
                    }
                    return;
                }
                for (key, entry) in record {
                    if key.starts_with('$') {
                        continue;
                    }
                    let child_name = joined_name(name, key);
                    let child_font = font || key.to_ascii_lowercase().contains("font");
                    if let Some(s) = entry.as_str() {
                        *visited += 1;
                        if *visited > DESIGN_SYSTEM_MAX_CONFIG_VALUES {
                            return;
                        }
                        if child_font {
                            add_font_str(found, token_name(child_name.as_deref()), s, file_path);
                        } else {
                            add_color(found, token_name(child_name.as_deref()), s, false, file_path);
                        }
                    } else {
                        walk(found, file_path, entry, depth + 1, child_name.as_deref(), child_font, visited);
                    }
                }
            }
            _ => {}
        }
    }

    walk(found, &file.path, &parsed, 0, Some(""), false, &mut visited);
}

// --------------------------------- Detection ------------------------------

/// Extract named colours (with optional dark values), repeated bare colours, and fonts from `files`.
pub fn detect_design_system(files: &[DesignSystemFile]) -> DetectedDesignSystem {
    let mut found = Found::default();
    for file in files {
        let name = file.path.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        if name.starts_with("tailwind.config.") {
            read_tailwind_config(&mut found, file);
        } else if name.ends_with(".json") {
            read_token_json(&mut found, file);
        } else {
            read_style_sheet(&mut found, file);
        }
    }

    let mut named: IndexMap<String, DetectedColor> = IndexMap::new();
    let mut bare: IndexMap<String, (DetectedColor, usize)> = IndexMap::new();

    for color in found.colors {
        let Some(name) = color.name else {
            if color.dark {
                continue;
            }
            if let Some((_, uses)) = bare.get_mut(&color.value) {
                *uses += 1;
            } else {
                let val = color.value.clone();
                bare.insert(
                    val,
                    (DetectedColor { name: None, value: color.value, dark: None, source: color.source }, 1),
                );
            }
            continue;
        };
        if let Some(seen) = named.get_mut(&name) {
            if color.dark && seen.dark.is_none() {
                seen.dark = Some(color.value);
            } else if !color.dark && seen.dark.as_deref() == Some(seen.value.as_str()) && seen.source == color.source {
                seen.value = color.value;
            }
        } else {
            let dark = color.dark.then(|| color.value.clone());
            named.insert(
                name.clone(),
                DetectedColor { name: Some(name), value: color.value, dark, source: color.source },
            );
        }
    }

    let named_values: HashSet<String> = named.values().map(|c| c.value.clone()).collect();
    let mut bare_colors: Vec<(DetectedColor, usize)> = bare
        .into_values()
        .filter(|(c, uses)| *uses >= MIN_BARE_COLOR_USES && !named_values.contains(&c.value))
        .collect();
    bare_colors.sort_by_key(|entry| std::cmp::Reverse(entry.1));

    let mut colors: Vec<DetectedColor> = named
        .into_values()
        .map(|mut c| {
            if c.dark.as_deref() == Some(c.value.as_str()) {
                c.dark = None;
            }
            c
        })
        .collect();
    colors.extend(bare_colors.into_iter().map(|(c, _)| c));
    colors.truncate(DESIGN_SYSTEM_MAX_COLORS);

    let mut fonts = Vec::new();
    let mut families = HashSet::new();
    for font in found.fonts {
        let key = font.family.to_ascii_lowercase();
        if !families.insert(key) {
            continue;
        }
        fonts.push(DetectedFont { name: font.name, family: font.family, source: font.source });
        if fonts.len() >= DESIGN_SYSTEM_MAX_FONTS {
            break;
        }
    }

    let mut sources = Vec::new();
    for source in colors.iter().map(|c| &c.source).chain(fonts.iter().map(|f| &f.source)) {
        if !sources.contains(source) && sources.len() < MAX_SOURCES {
            sources.push(source.clone());
        }
    }
    DetectedDesignSystem { colors, fonts, sources }
}

/// Scan `root` for style files (up to 12 small non-credential files, never following symlinks).
pub async fn find_workspace_design_system(
    root: &Path,
    signal: Option<&CancellationToken>,
) -> Result<DetectedDesignSystem, AbortError> {
    if signal.is_some_and(CancellationToken::is_aborted) {
        return Err(AbortError::new("Style scan cancelled."));
    }
    let root_buf = root.to_path_buf();
    let sig = signal.cloned();
    tokio::task::spawn_blocking(move || find_workspace_design_system_sync(&root_buf, sig.as_ref()))
        .await
        .map_err(|_| AbortError::new("Style scan failed."))?
}

fn find_workspace_design_system_sync(
    root: &Path,
    signal: Option<&CancellationToken>,
) -> Result<DetectedDesignSystem, AbortError> {
    if signal.is_some_and(CancellationToken::is_aborted) {
        return Err(AbortError::new("Style scan cancelled."));
    }
    let real_root = std::fs::canonicalize(root).map_err(|e| AbortError::new(format!("Could not open {e}")))?;
    if !real_root.is_dir() {
        return Err(AbortError::new("Workspace root is not a directory."));
    }
    let mut candidates: Vec<(String, u32)> = Vec::new();
    let walker = WalkDir::new(&real_root).follow_links(false).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_symlink() {
            return false;
        }
        if entry.file_type().is_dir() {
            if name.starts_with('.') || SKIPPED_SEGMENTS.contains(&name.to_ascii_lowercase().as_str()) {
                return false;
            }
            if entry.depth() == 1 && name == "design" {
                return false;
            }
        }
        true
    });

    for entry_res in walker {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("Style scan cancelled."));
        }
        let entry = entry_res.map_err(|e| AbortError::new(format!("Could not read workspace entry: {e}")))?;
        if !entry.file_type().is_file() || entry.file_type().is_symlink() {
            continue;
        }
        let meta = entry.metadata().map_err(|e| AbortError::new(format!("Could not stat workspace entry: {e}")))?;
        if meta.len() > MAX_FILE_BYTES as u64 {
            continue;
        }
        let Ok(rel_path) = entry.path().strip_prefix(&real_root) else { continue };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if is_protected_credential_path(&rel, ProtectedPathFinalKind::File) {
            continue;
        }
        let rank = design_system_file_rank(&rel);
        if rank > 0 {
            candidates.push((rel, rank));
        }
    }

    candidates.sort_by(|a, b| {
        b.1.cmp(&a.1).then_with(|| a.0.split('/').count().cmp(&b.0.split('/').count())).then_with(|| a.0.cmp(&b.0))
    });
    candidates.truncate(MAX_FILES);

    let mut files = Vec::new();
    for (rel, _) in candidates {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("Style scan cancelled."));
        }
        let mut full = real_root.clone();
        for seg in rel.split('/') {
            full.push(seg);
        }
        if let Some(text) = read_bounded(&full, MAX_FILE_BYTES) {
            files.push(DesignSystemFile { path: rel, text });
        }
    }

    Ok(detect_design_system(&files))
}
