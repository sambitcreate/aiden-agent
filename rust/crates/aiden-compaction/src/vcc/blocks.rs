//! `vendor/core/{normalize,filter-noise,tool-args}.ts`: the transcript as flat blocks.

use aiden_json::{Object, Value};

use super::text::{sanitize, trim};

/// `NormalizedBlock`. The `bash` kind never reaches the compiler: Aiden's journal records shell
/// calls as ordinary tool calls.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Block {
    User { text: String },
    Assistant { text: String, source: String },
    ToolCall { name: String, args: Object, source: String },
    ToolResult { name: String, text: String },
}

/// One message part the compiler may read.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Part {
    Text(String),
    ToolCall { name: String, args: Object },
}

/// `compilerMessage`'s output: no reasoning, signatures, provider metadata or binary data.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SafeMessage {
    User(Vec<String>),
    Assistant(Vec<Part>),
    ToolResult { name: String, text: Vec<String> },
}

const NOISE_TOOLS: [&str; 7] =
    ["TodoWrite", "TodoRead", "ToolSearch", "WebSearch", "AskUser", "ExitSpecMode", "GenerateDroid"];
const NOISE_STRINGS: [&str; 3] =
    ["Continue from where you left off.", "No response requested.", "IMPORTANT: TodoWrite was not called yet."];
const WRAPPER_TAGS: [&str; 4] = ["system-reminder", "ide_opened_file", "command-message", "context-window-usage"];

/// The length of the `<tag …>…</tag>` wrapper that starts `text`.
fn wrapper_len(text: &str) -> Option<usize> {
    let tag = WRAPPER_TAGS.iter().find(|tag| text[1..].starts_with(**tag))?;
    let open = text.find('>')? + 1;
    let close = format!("</{tag}>");
    text[open..].find(&close).map(|at| open + at + close.len())
}

/// `cleanUserText(text)`.
fn clean_user_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match wrapper_len(rest) {
            Some(len) => rest = &rest[len..],
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    trim(&out).to_owned()
}

/// `filterNoise(normalize(messages, references))`.
pub(super) fn blocks_of(messages: &[(String, SafeMessage)]) -> Vec<Block> {
    let mut out = Vec::new();
    for (reference, message) in messages {
        match message {
            SafeMessage::User(parts) => {
                let text = sanitize(&parts.join("\n"));
                if NOISE_STRINGS.iter().any(|noise| text.contains(noise)) {
                    continue;
                }
                let text = clean_user_text(&text);
                if !text.is_empty() {
                    out.push(Block::User { text });
                }
            }
            SafeMessage::Assistant(parts) => out.extend(parts.iter().filter_map(|part| match part {
                Part::Text(text) => Some(Block::Assistant { text: sanitize(text), source: reference.clone() }),
                Part::ToolCall { name, .. } if NOISE_TOOLS.contains(&name.as_str()) => None,
                Part::ToolCall { name, args } => {
                    Some(Block::ToolCall { name: name.clone(), args: args.clone(), source: reference.clone() })
                }
            })),
            SafeMessage::ToolResult { name, .. } if NOISE_TOOLS.contains(&name.as_str()) => {}
            SafeMessage::ToolResult { name, text } => {
                out.push(Block::ToolResult { name: name.clone(), text: sanitize(&text.join("\n")) });
            }
        }
    }
    out
}

pub(super) fn string_arg<'a>(args: &'a Object, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `extractPath(args)`: the first path argument, unless it is empty.
pub(super) fn path_of(args: &Object) -> Option<&str> {
    ["path", "file_path", "filePath", "file"]
        .iter()
        .find_map(|key| string_arg(args, key))
        .filter(|path| !path.is_empty())
}
