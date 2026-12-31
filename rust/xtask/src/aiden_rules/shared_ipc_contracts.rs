//! `shared-ipc-contracts`: the contract modules of `renderer/shared/` have no runtime imports, and
//! `renderer/lib/types.ts` declares nothing that they or the unified main types own.

#![allow(clippy::expect_used, reason = "the regular expressions are compile-time constants")]

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lexer::{Token, TokenKind};
use super::rules::{Hit, Source, is_test_file, matching_forward};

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
pub(super) struct Statement {
    pub(super) start: usize,
    pub(super) end: usize,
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

pub(super) fn statements(tokens: &[Token]) -> Vec<Statement> {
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

/// `import("./x.js").Name` in a type, which the TypeScript compiler erases.
fn is_import_type(source: &Source<'_>, index: usize) -> bool {
    if source.is_ident(index.wrapping_sub(1), "typeof") {
        return true;
    }
    let Some(close) = matching_forward(&source.lexed.tokens, index + 1, "(", ")") else { return false };
    !source.is_ident(index.wrapping_sub(1), "await")
        && source.is_punct(close + 1, ".")
        && !["then", "catch", "finally"].iter().any(|name| source.is_ident(close + 2, name))
}

pub(super) fn shared_ipc_contracts(source: &Source<'_>) -> Vec<Hit> {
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
            if (token.kind == TokenKind::Ident
                && token.value == "import"
                && source.is_punct(index + 1, "(")
                && !is_import_type(source, index))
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
