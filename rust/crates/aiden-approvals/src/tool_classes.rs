//! The gate's tool classes: fixed sets in code, never settings (port of
//! `main/services/approval-gate/tool-classes.ts`).

use aiden_json::Value;

use crate::approval_mode::MacGrantClass;

/// `MAC_TOOL_CLASSES`.
pub fn mac_tool_class(tool_name: &str) -> Option<MacGrantClass> {
    match tool_name {
        "run_command" => Some(MacGrantClass::Shell),
        "write_file" | "edit_file" => Some(MacGrantClass::Files),
        "computer_use" | "form_fill" => Some(MacGrantClass::ComputerUse),
        _ => None,
    }
}

/// `DISCLOSURE_TOOL_NAMES`: sending the person's data elsewhere asks in every mode.
pub const DISCLOSURE_TOOL_NAMES: [&str; 3] = ["share_image", "generate_image", "classify"];

/// `BOT_EXEMPT_TOOL_NAMES`.
pub const BOT_EXEMPT_TOOL_NAMES: [&str; 6] =
    ["bot_memory", "routine_notes", "wake_up", "subagent", "computer", "computer_shell"];

const TAINT_SOURCE_TOOL_NAMES: [&str; 8] = [
    "web_fetch",
    "web_search",
    "web_search_exa",
    "device_screenshot",
    "subagent",
    "follow_pull_request",
    "pull_request",
    "codemode",
];
const BROWSER_WINDOW_ONLY_TOOL_NAMES: [&str; 2] = ["browser_resize", "browser_set_appearance"];

/// `bringsOutsideContent`.
pub fn brings_outside_content(tool_name: &str) -> bool {
    TAINT_SOURCE_TOOL_NAMES.contains(&tool_name)
        || (tool_name.starts_with("browser_") && !BROWSER_WINDOW_ONLY_TOOL_NAMES.contains(&tool_name))
}

/// `FETCH_TOOL_NAMES`.
pub const FETCH_TOOL_NAMES: [&str; 3] = ["web_fetch", "browser_open", "browser_navigate"];

const WRITE_VERBS: &[&str] = &[
    "send",
    "create",
    "delete",
    "pay",
    "remove",
    "update",
    "publish",
    "write",
    "edit",
    "modify",
    "set",
    "add",
    "put",
    "patch",
    "upload",
    "share",
    "invite",
    "move",
    "archive",
    "cancel",
    "buy",
    "purchase",
    "transfer",
    "submit",
    "reply",
    "forward",
    "approve",
    "reject",
    "merge",
    "execute",
    "insert",
    "replace",
    "rename",
    "trash",
    "destroy",
    "revoke",
    "grant",
    "charge",
    "refund",
    "subscribe",
    "unsubscribe",
    "deploy",
    "restart",
    "kill",
    "commit",
    "push",
    "assign",
    "accept",
    "decline",
    "withdraw",
    "deposit",
    "sell",
    "upsert",
    "erase",
    "purge",
];

const LEADING_WRITE_VERBS: &[&str] = &[
    "post",
    "order",
    "label",
    "star",
    "like",
    "comment",
    "draft",
    "block",
    "unblock",
    "message",
    "text",
    "email",
    "call",
    "dial",
    "link",
    "unlink",
    "schedule",
    "run",
    "start",
    "stop",
    "mark",
    "book",
    "save",
    "sync",
    "import",
    "apply",
    "close",
    "complete",
    "resolve",
    "reopen",
    "pin",
    "unpin",
    "mute",
    "notify",
    "tweet",
    "trade",
    "clear",
    "reset",
    "enable",
    "disable",
    "toggle",
    "connect",
    "disconnect",
    "follow",
    "unfollow",
    "react",
    "drop",
    "play",
    "record",
    "fill",
    "click",
    "type",
    "press",
    "open",
    "launch",
    "install",
    "uninstall",
    "restore",
    "duplicate",
    "copy",
    "convert",
    "generate",
    "make",
    "do",
    "perform",
    "trigger",
    "invoke",
    "process",
    "handle",
    "request",
];

const READ_VERBS: [&str; 5] = ["get", "list", "search", "find", "read"];

fn name_words(name: &str) -> Vec<String> {
    // `([a-z0-9])([A-Z])` -> `$1 $2`, lowercase, split on non `[a-z0-9]`.
    let chars: Vec<char> = name.chars().collect();
    let mut spaced = String::with_capacity(name.len() + 8);
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && c.is_ascii_uppercase() && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(*c);
    }
    spaced
        .to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn listed(list: &[&str], word: &str) -> bool {
    list.contains(&word)
}

/// `ConnectorToolEffect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorToolEffect {
    /// Only reads.
    Read,
    /// Changes or sends.
    Write,
}

/// `connectorToolEffect`: Rakazo's name heuristic. `read_only_hint` is the declared annotation.
pub fn connector_tool_effect(name: &str, read_only_hint: Option<bool>) -> ConnectorToolEffect {
    if read_only_hint == Some(false) {
        return ConnectorToolEffect::Write;
    }
    let words = name_words(name);
    if words.iter().any(|w| listed(WRITE_VERBS, w)) {
        return ConnectorToolEffect::Write;
    }
    if words.first().is_some_and(|w| listed(LEADING_WRITE_VERBS, w)) {
        return ConnectorToolEffect::Write;
    }
    if words.iter().any(|w| READ_VERBS.contains(&w.as_str())) {
        return ConnectorToolEffect::Read;
    }
    ConnectorToolEffect::Write
}

/// `declaredReadOnlyHint`: the annotation, only when it is an own boolean.
pub fn declared_read_only_hint(annotations: Option<&Value>) -> Option<bool> {
    annotations?.as_object()?.get("readOnlyHint")?.as_bool()
}
