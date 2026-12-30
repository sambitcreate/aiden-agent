//! Tool-name and input-key aliases between Aiden and Claude Code
//! (`main/services/hooks/hook-aliases.ts`).

use indexmap::IndexSet;
use serde_json::{Map, Value};

use aiden_shared::edit_hunks::with_declared_edits;
use aiden_tools::image_save::check_image_save_path;

const SHARED_NAMES: &[(&str, &str)] = &[
    ("run_command", "Bash"),
    ("write_file", "Write"),
    ("edit_file", "Edit"),
    ("read_file", "Read"),
    ("glob", "Glob"),
    ("grep", "Grep"),
    ("list_dir", "LS"),
    ("web_fetch", "WebFetch"),
    ("web_search", "WebSearch"),
    ("subagent", "Task"),
    ("todo", "TodoWrite"),
    ("ask_user_question", "AskUserQuestion"),
    ("skill", "Skill"),
    ("computer_use", "computer"),
];

const OTHER_SHELL_TOOLS: &[(&str, &str)] = &[("background_job", "Bash"), ("computer_shell", "Bash")];

const OTHER_FILE_WRITE_TOOLS: &[&str] = &["generate_image"];

const EXTRA_CLAUDE_TO_AIDEN: &[(&str, &str)] = &[("MultiEdit", "edit_file"), ("Agent", "subagent")];

const PATH_TOOLS: &[&str] = &["read_file", "write_file", "edit_file", "list_dir"];

const MCP_PREFIX: &str = "mcp__";

fn lookup_aiden_to_claude(name: &str) -> Option<&'static str> {
    for &(aiden, claude) in SHARED_NAMES.iter().chain(OTHER_SHELL_TOOLS.iter()) {
        if aiden == name {
            return Some(claude);
        }
    }
    None
}

fn lookup_claude_to_aiden(name: &str) -> Option<&'static str> {
    for &(aiden, claude) in SHARED_NAMES {
        if claude == name {
            return Some(aiden);
        }
    }
    for &(claude, aiden) in EXTRA_CLAUDE_TO_AIDEN {
        if claude == name {
            return Some(aiden);
        }
    }
    None
}

/// The Claude Code spelling of an Aiden tool name, or the name itself when there is none.
pub fn claude_tool_name(aiden_name: &str) -> String {
    if let Some(alias) = lookup_aiden_to_claude(aiden_name) {
        return alias.to_owned();
    }
    if !aiden_name.starts_with(MCP_PREFIX) && aiden_name.contains("__") {
        return format!("{MCP_PREFIX}{aiden_name}");
    }
    aiden_name.to_owned()
}

/// The Aiden tool name for a Claude Code (or Aiden) spelling.
pub fn aiden_tool_name(name: &str) -> String {
    if let Some(alias) = lookup_claude_to_aiden(name) {
        return alias.to_owned();
    }
    if let Some(rest) = name.strip_prefix(MCP_PREFIX)
        && !rest.is_empty()
    {
        return rest.to_owned();
    }
    name.to_owned()
}

/// Every spelling a matcher may use for one tool: the Aiden name first, then its aliases.
pub fn tool_name_spellings(name: &str) -> Vec<String> {
    let aiden = aiden_tool_name(name);
    let mut spellings = IndexSet::new();
    spellings.insert(aiden.clone());
    spellings.insert(claude_tool_name(&aiden));
    spellings.insert(name.to_owned());
    if OTHER_SHELL_TOOLS.iter().any(|&(k, _)| k == aiden) {
        spellings.insert("run_command".to_owned());
    }
    if OTHER_FILE_WRITE_TOOLS.contains(&aiden.as_str()) {
        spellings.insert("write_file".to_owned());
        spellings.insert("Write".to_owned());
    }
    for &(target, claude) in SHARED_NAMES {
        if target == aiden {
            spellings.insert(claude.to_owned());
        }
    }
    for &(claude, target) in EXTRA_CLAUDE_TO_AIDEN {
        if target == aiden {
            spellings.insert(claude.to_owned());
        }
    }
    spellings.into_iter().collect()
}

/// Tool input as a hook sees it: Aiden's keys plus Claude aliases (`path`, or
/// `generate_image`'s `savePath`, also as `file_path`). An edit has the names Claude Code uses, whichever
/// of its accepted forms the model sent; main's hooks get those as they are and miss the edit.
pub fn claude_tool_input(aiden_name: &str, input: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let input = input?;
    let declared = if aiden_name == "edit_file" { declared_edit(input) } else { None };
    let mut result = declared.unwrap_or_else(|| input.clone());
    if !input.contains_key("file_path") {
        if let Some(Value::String(p)) = input.get("path") {
            result.insert("file_path".to_owned(), Value::String(p.clone()));
        } else if let Some(Value::String(save_path)) = input.get("savePath")
            && let Ok(normalized) = check_image_save_path(save_path)
        {
            result.insert("file_path".to_owned(), Value::String(normalized));
        }
    }
    Some(result)
}

fn declared_edit(input: &Map<String, Value>) -> Option<Map<String, Value>> {
    let call = serde_json::from_value(Value::Object(input.clone())).ok()?;
    match serde_json::to_value(with_declared_edits(&call)?) {
        Ok(Value::Object(declared)) => Some(declared),
        _ => None,
    }
}

/// A hook's `updatedInput` mapped back onto Aiden's keys for `aiden_name`:
/// `file_path` becomes `path` for tools that take a path (or `savePath` for `generate_image`).
pub fn aiden_tool_input(
    aiden_name: &str,
    updated: &Map<String, Value>,
    original: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut result = updated.clone();
    let takes_path = original.map_or_else(|| PATH_TOOLS.contains(&aiden_name), |o| o.contains_key("path"));
    let key = if takes_path {
        Some("path")
    } else if original.is_some_and(|o| o.contains_key("savePath")) {
        Some("savePath")
    } else {
        None
    };
    if let Some(key) = key
        && let Some(Value::String(file_path)) = result.get("file_path").cloned()
    {
        let should_replace = !updated.contains_key(key) || updated.get(key) == original.and_then(|o| o.get(key));
        if should_replace {
            result.insert(key.to_owned(), Value::String(file_path));
        }
        result.remove("file_path");
    }
    result
}

/// The file a tool call touches, when its input names one.
pub fn tool_input_file(input: Option<&Map<String, Value>>) -> Option<&str> {
    let input = input?;
    for key in ["path", "file_path"] {
        if let Some(Value::String(value)) = input.get(key)
            && !value.trim().is_empty()
            && !value.contains('\0')
        {
            return Some(value.as_str());
        }
    }
    None
}
