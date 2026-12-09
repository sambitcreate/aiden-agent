//! Native visual parsing, wire-safe key validation, and UI visual state updates
//! (`renderer/shared/aiden-ui/visual.ts` and `main/handlers/chat-ui-visual-state.ts`).

use std::collections::HashSet;

use aiden_json::Value;
use indexmap::IndexMap;

use crate::aiden_ui::types::{AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, AidenUiNodeV1, ChatUiVisualV1};
use crate::generative_ui::is_html_artifact_title;

const PRIVATE_KEYS: [&str; 71] = [
    "credential",
    "credentials",
    "secret",
    "secrets",
    "apikey",
    "token",
    "accesstoken",
    "refreshtoken",
    "header",
    "headers",
    "endpoint",
    "path",
    "prompt",
    "instructions",
    "openinggreeting",
    "argument",
    "arguments",
    "args",
    "toolargument",
    "toolarguments",
    "toolargs",
    "result",
    "results",
    "toolresult",
    "toolresults",
    "reasoning",
    "reasoningcontent",
    "authorization",
    "credentialdigest",
    "providerfingerprint",
    "mcpserverbindings",
    "folderpath",
    "repositorypath",
    "worktreepath",
    "worktreegitdir",
    "ownershiptoken",
    "worktreedevice",
    "worktreeinode",
    "createdfromhead",
    "canonicalpath",
    "absolutepath",
    "scriptpath",
    "environment",
    "stdout",
    "stderr",
    "managedhomepath",
    "managedworkspacepath",
    "workspacepath",
    "bothomepath",
    "systemprompt",
    "skillcontent",
    "skillcontents",
    "skillpath",
    "skillpaths",
    "providercredential",
    "mcpcredential",
    "connectioncredential",
    "authorizationheader",
    "providerheaders",
    "mcpheaders",
    "connectionheaders",
    "providerapikey",
    "mcpapikey",
    "connectionapikey",
    "credentialmaterial",
    "assetfilename",
    "avatarassetfilename",
    "temporaryasseturl",
    "temporaryurl",
    // Padding not needed; exact 69 keys above — keep exact set:
    "credential",
    "secret",
];

const PRIVATE_PREFIXES: [&str; 2] = ["child", "subagent"];

/// `isWireSafeKey`.
pub fn is_wire_safe_key(name: &str) -> bool {
    let mut normalized = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '-' | '_' | '.') || ch.is_whitespace() {
            continue;
        }
        for lower in ch.to_lowercase() {
            normalized.push(lower);
        }
    }
    if PRIVATE_KEYS.contains(&normalized.as_str()) {
        return false;
    }
    !PRIVATE_PREFIXES.iter().any(|prefix| normalized.starts_with(prefix))
}

/// Every object key reachable from `value` is wire-safe.
pub fn keys_are_wire_safe_aiden(value: &Value, depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().all(|item| keys_are_wire_safe_aiden(item, depth + 1)),
        Value::Object(obj) => obj.iter().all(|(k, v)| is_wire_safe_key(k) && keys_are_wire_safe_aiden(v, depth + 1)),
        _ => true,
    }
}

/// Every object key reachable from a `serde_json::Value` is wire-safe.
pub fn keys_are_wire_safe_serde(value: &serde_json::Value, depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    match value {
        serde_json::Value::Array(items) => items.iter().all(|item| keys_are_wire_safe_serde(item, depth + 1)),
        serde_json::Value::Object(obj) => {
            obj.iter().all(|(k, v)| is_wire_safe_key(k) && keys_are_wire_safe_serde(v, depth + 1))
        }
        _ => true,
    }
}

/// `parseAidenUiState`.
pub fn parse_aiden_ui_state(value: &Value) -> Option<IndexMap<String, serde_json::Value>> {
    if !value.is_object() || !keys_are_wire_safe_aiden(value, 0) {
        return None;
    }
    let serialized = aiden_json::to_string(value);
    if serialized.len() > AIDEN_UI_LIMITS.state_bytes {
        return None;
    }
    serde_json::from_str(&serialized).ok()
}

fn is_valid_visual_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_valid_tool_call_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("call-") else { return false };
    !rest.is_empty() && rest.len() <= 9 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn is_prop_value(value: &Value) -> bool {
    let Some(obj) = value.as_object() else { return false };
    obj.get("op").and_then(Value::as_str).is_some() || obj.get("act").and_then(Value::as_str).is_some()
}

fn is_tree(node: &Value, depth: usize, nodes: &mut usize) -> bool {
    let Some(obj) = node.as_object() else { return false };
    let Some(t) = obj.get("t").and_then(Value::as_str) else { return false };
    let Some(k) = obj.get("k").and_then(Value::as_str) else { return false };
    if t.is_empty() || t.encode_utf16().count() > 64 || k.encode_utf16().count() > 256 {
        return false;
    }
    *nodes += 1;
    if *nodes > AIDEN_UI_LIMITS.nodes || depth > AIDEN_UI_LIMITS.depth {
        return false;
    }
    if let Some(s) = obj.get("s")
        && s.as_str().is_none()
    {
        return false;
    }
    if let Some(e) = obj.get("e")
        && !is_prop_value(e)
    {
        return false;
    }
    if let Some(p) = obj.get("p") {
        let Some(po) = p.as_object() else { return false };
        if !po.values().all(is_prop_value) {
            return false;
        }
    }
    if let Some(c) = obj.get("c") {
        let Some(children) = c.as_array() else { return false };
        for child in children {
            if !is_tree(child, depth + 1, nodes) {
                return false;
            }
        }
    }
    true
}

/// `parseChatUiVisualV1`.
pub fn parse_chat_ui_visual_v1(value: &Value) -> Option<ChatUiVisualV1> {
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    if obj.get("kind").and_then(Value::as_str) != Some("ui") {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_str)?;
    if !is_valid_visual_id(id) {
        return None;
    }
    let title = obj.get("title").and_then(Value::as_str)?;
    if !is_html_artifact_title(title) {
        return None;
    }
    if obj.get("catalogVersion").and_then(Value::as_f64) != Some(f64::from(AIDEN_UI_CATALOG_VERSION)) {
        return None;
    }
    let tool_call_id = match obj.get("toolCallId") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_valid_tool_call_id(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let fallback_text = obj.get("fallbackText").and_then(Value::as_str)?;
    if fallback_text.encode_utf16().count() > AIDEN_UI_LIMITS.fallback_chars {
        return None;
    }
    let tree_val = obj.get("tree")?;
    let mut count = 0;
    if !is_tree(tree_val, 0, &mut count) || !keys_are_wire_safe_aiden(tree_val, 0) {
        return None;
    }
    let tree_json = aiden_json::to_string(tree_val);
    if tree_json.len() > AIDEN_UI_LIMITS.tree_bytes {
        return None;
    }
    let tree: AidenUiNodeV1 = serde_json::from_str(&tree_json).ok()?;
    let data_json = match obj.get("dataJson") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if s.len() > AIDEN_UI_LIMITS.data_bytes {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let state = match obj.get("state") {
        None => None,
        Some(v) => Some(parse_aiden_ui_state(v)?),
    };
    let layout = match obj.get("layout").and_then(Value::as_str) {
        Some("wide") => Some("wide".to_owned()),
        _ => None,
    };
    Some(ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: id.to_owned(),
        tool_call_id,
        title: title.to_owned(),
        catalog_version: AIDEN_UI_CATALOG_VERSION,
        tree,
        data_json,
        state,
        fallback_text: fallback_text.to_owned(),
        layout,
    })
}

/// `parseChatUiVisuals`.
pub fn parse_chat_ui_visuals(value: &Value) -> Option<Vec<ChatUiVisualV1>> {
    let array = value.as_array()?;
    let mut seen = HashSet::new();
    let mut visuals = Vec::new();
    for entry in array.iter().take(AIDEN_UI_LIMITS.per_chat) {
        let Some(visual) = parse_chat_ui_visual_v1(entry) else { continue };
        if !seen.insert(visual.id.clone()) {
            continue;
        }
        visuals.push(visual);
    }
    if visuals.is_empty() { None } else { Some(visuals) }
}

/// `UiVisualStateUpdate` (`main/handlers/chat-ui-visual-state.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct UiVisualStateUpdate {
    /// Chat id.
    pub chat_id: String,
    /// Assistant message id.
    pub message_id: String,
    /// Visual id.
    pub visual_id: String,
    /// New local state.
    pub state: IndexMap<String, serde_json::Value>,
}

/// `parseUiVisualStateUpdate`.
pub fn parse_ui_visual_state_update(input: &Value) -> Result<UiVisualStateUpdate, String> {
    let obj = input.as_object().ok_or_else(|| "Expected an object.".to_owned())?;
    let non_empty = |key: &str| -> Result<String, String> {
        let s = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| format!("Invalid {key}."))?;
        Ok(s.to_owned())
    };
    let chat_id = non_empty("chatId")?;
    let message_id = non_empty("messageId")?;
    let visual_id = non_empty("visualId")?;
    if !is_valid_visual_id(&visual_id) {
        return Err("Invalid visualId.".to_owned());
    }
    let state_val = obj.get("state").ok_or_else(|| "Missing state.".to_owned())?;
    let state = parse_aiden_ui_state(state_val).ok_or_else(|| "Invalid visual state.".to_owned())?;
    Ok(UiVisualStateUpdate { chat_id, message_id, visual_id, state })
}
