//! Four rules of `scripts/check-aiden-rules.mjs` about shared helpers: `no-local-bounded-body`,
//! `remote-protocol-barrel-only`, `stale-settings-path` and `settings-description-length`.

#![allow(clippy::expect_used, reason = "the regular expressions are compile-time constants")]

use std::sync::LazyLock;

use regex::Regex;

use super::lexer::{JsxAttrValue, TokenKind};
use super::rules::{Hit, Source, is_module_specifier, is_test_file};
use super::shared_ipc_contracts::statements;

const BOUNDED_BODY_OWNER: &str = "main/shared/bounded-body.ts";

/// Buffered HTTP bodies in `main/` are read through `main/shared/bounded-body.ts`.
pub(super) fn no_local_bounded_body(source: &Source<'_>) -> Vec<Hit> {
    static MAIN_FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^main/.*\.(?:[cm]?ts|tsx)$").expect("main file regex"));
    if !MAIN_FILE.is_match(source.file)
        || source.file.ends_with(".d.ts")
        || is_test_file(source.file)
        || source.file == BOUNDED_BODY_OWNER
        || !source.text.contains("getReader")
    {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (index, token) in source.lexed.tokens.iter().enumerate() {
        if token.value != "getReader" {
            continue;
        }
        let member = token.kind == TokenKind::Ident
            && (source.is_punct(index.wrapping_sub(1), ".") || source.is_punct(index.wrapping_sub(1), "?."))
            && opens_call(source, index + 1);
        let computed = token.kind == TokenKind::String
            && source.is_punct(index.wrapping_sub(1), "[")
            && source.is_punct(index + 1, "]")
            && opens_call(source, index + 2);
        if member || computed {
            hits.push(Hit {
                line: token.line,
                allow_lines: Vec::new(),
                message: "calls \".getReader()\" directly; use readBoundedBody or readBoundedText from main/shared/bounded-body.ts (or allowlist streaming/disk readers with a reason)"
                    .to_owned(),
            });
        }
    }
    hits
}

/// `(`, `?.(`, `!(` or `<Type>(` after a callee.
fn opens_call(source: &Source<'_>, index: usize) -> bool {
    let index = if source.is_punct(index, "?.") || source.is_punct(index, "!") { index + 1 } else { index };
    source.is_punct(index, "(") || source.is_punct(index, "<")
}

/// `main/services/aiden-remote-protocol.ts` only re-exports.
pub(super) fn remote_protocol_barrel_only(source: &Source<'_>) -> Vec<Hit> {
    if source.file != "main/services/aiden-remote-protocol.ts" {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    statements(tokens)
        .into_iter()
        .filter(|statement| {
            let mut at = statement.start + 1;
            if source.is_ident(at, "type") {
                at += 1;
            }
            let re_export = source.is_ident(statement.start, "export")
                && (source.is_punct(at, "{") || source.is_punct(at, "*"))
                && (at..statement.end).any(|index| {
                    source.is_ident(index, "from") && tokens.get(index + 1).is_some_and(|t| t.kind == TokenKind::String)
                });
            !re_export
        })
        .map(|statement| Hit {
            line: tokens[statement.start].line,
            allow_lines: Vec::new(),
            message: "main/services/aiden-remote-protocol.ts is a thin re-export barrel; add new declarations under main/services/remote-protocol/"
                .to_owned(),
        })
        .collect()
}

const SETTINGS_PATH_OWNER: &str = "renderer/shared/settings-section.ts";

/// Where a chunk names a page of Aiden's Settings; macOS's own `System Settings →` does not count.
fn hardcoded_settings_paths(chunk: &str) -> impl Iterator<Item = usize> + '_ {
    static ARROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Settings\s*→").expect("settings arrow regex"));
    static SYSTEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bSystem\s+$").expect("system settings regex"));
    ARROW.find_iter(chunk).map(|found| found.start()).filter(|start| !SYSTEM.is_match(&chunk[..*start]))
}

/// Settings paths come from `settingsPathLabel`, so a renamed page leaves no old wayfinding.
pub(super) fn stale_settings_path(source: &Source<'_>) -> Vec<Hit> {
    static FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:main|renderer)/.*\.[cm]?tsx?$").expect("settings path file regex"));
    if !FILE.is_match(source.file)
        || source.file.ends_with(".d.ts")
        || is_test_file(source.file)
        || source.file.contains("fixture")
        || source.file == SETTINGS_PATH_OWNER
        || !source.text.contains('→')
        || !source.text.contains("Settings")
    {
        return Vec::new();
    }
    let tokens = &source.lexed.tokens;
    let mut lines = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk)
            && !is_module_specifier(source, index)
            && hardcoded_settings_paths(&token.value).next().is_some()
        {
            lines.push(token.line);
        }
    }
    // JSX text is no token of its own. An arrow outside every token and comment can only stand there.
    let covered = |at: usize| {
        source.lexed.comments.iter().any(|(start, end)| (*start..*end).contains(&at))
            || tokens.iter().any(|token| {
                matches!(token.kind, TokenKind::String | TokenKind::TemplateChunk | TokenKind::Regex)
                    && (token.start..token.end).contains(&at)
            })
    };
    let mut reported = None;
    for at in hardcoded_settings_paths(source.text) {
        if covered(at) {
            continue;
        }
        let text_start = source.text[..at].rfind(['>', '}']).map_or(0, |index| index + 1);
        if reported.replace(text_start) == Some(text_start) {
            continue;
        }
        let first = at - source.text[text_start..at].trim_start().len();
        lines.push(source.text[..first].matches('\n').count() + 1);
    }
    lines.sort_unstable();
    lines
        .into_iter()
        .map(|line| Hit {
            line,
            allow_lines: Vec::new(),
            message:
                "hardcodes a \"Settings →\" path; use settingsPathLabel() from renderer/shared/settings-section.ts"
                    .to_owned(),
        })
        .collect()
}

const SETTINGS_DESCRIPTION_MAX_CHARS: usize = 120;

/// The text of a JSX expression that only joins plain strings.
fn static_string(source: &Source<'_>, start: usize, end: usize) -> Option<String> {
    let mut text = String::new();
    let mut want_string = true;
    for index in start..end {
        let token = &source.lexed.tokens[index];
        match token.kind {
            TokenKind::Punct if token.value == "(" || token.value == ")" => {}
            TokenKind::Punct if token.value == "+" && !want_string => want_string = true,
            TokenKind::String if want_string => {
                text.push_str(&token.value);
                want_string = false;
            }
            // A template with `${...}` has more than one chunk, or code between them.
            TokenKind::TemplateChunk if want_string && !source.text[token.start..token.end].contains("${") => {
                text.push_str(&token.value);
                want_string = false;
            }
            _ => return None,
        }
    }
    (!want_string).then_some(text)
}

/// docs/settings-design-system.md: an inline settings description has at most 120 characters.
pub(super) fn settings_description_length(source: &Source<'_>) -> Vec<Hit> {
    if !source.file.starts_with("renderer/components/settings/")
        || !source.file.ends_with(".tsx")
        || is_test_file(source.file)
        || !source.text.contains("description")
    {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for attribute in source.lexed.jsx.iter().flat_map(|element| &element.attrs) {
        if attribute.name != "description" {
            continue;
        }
        let value = match &attribute.value {
            JsxAttrValue::String(value) => Some(value.clone()),
            JsxAttrValue::Expr(start, end) => static_string(source, *start, *end),
            JsxAttrValue::None => None,
        };
        let Some(value) = value else { continue };
        let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
        let length = normalized.encode_utf16().count();
        if length > SETTINGS_DESCRIPTION_MAX_CHARS {
            hits.push(Hit {
                line: attribute.line,
                allow_lines: Vec::new(),
                message: format!(
                    "static settings description is {length} characters (budget: {SETTINGS_DESCRIPTION_MAX_CHARS}); shorten inline copy or move secondary details to InfoHint"
                ),
            });
        }
    }
    hits
}
