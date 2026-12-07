//! The app-control panel card a reply can carry (`renderer/shared/app-controls.ts`):
//! `parseAppControlPanels`.

use aiden_json::{JsString, Object, Value};

/// `APP_CONTROL_TOPICS`.
pub const APP_CONTROL_TOPICS: [&str; 5] = ["appearance", "memory", "web-search", "skills", "models"];
const MAX_PANELS: usize = 4;
const MAX_FALLBACK_CHARS: usize = 500;

fn is_id(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_topic(value: &str) -> bool {
    APP_CONTROL_TOPICS.contains(&value)
}

/// `parseAppControlPanels(value)`: the valid cards, or `None` when any entry is malformed (the
/// whole card is refused).
pub fn parse_app_control_panels(value: Option<&Value>) -> Option<Vec<Value>> {
    let entries = value?.as_array()?;
    if entries.len() > MAX_PANELS {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    let mut panels = Vec::with_capacity(entries.len());
    for entry in entries {
        let panel = entry.as_object()?;
        let id = panel.get("id")?.as_str()?;
        if panel.get("version")?.as_f64()? != 1.0 || !is_id(id) || !ids.insert(id.to_owned()) {
            return None;
        }
        let topic = panel.get("topic")?.as_str()?;
        if !is_topic(topic) {
            return None;
        }
        let fallback = panel.get("fallback")?.as_str()?;
        if JsString::from(fallback).utf16_len() > MAX_FALLBACK_CHARS {
            return None;
        }
        let workspace_id = match panel.get("workspaceId") {
            None => None,
            Some(value) => {
                let workspace = value.as_str()?;
                if !is_id(workspace) {
                    return None;
                }
                Some(workspace)
            }
        };
        if panel.keys().any(|key| !["version", "id", "topic", "fallback", "workspaceId"].contains(&key.as_str())) {
            return None;
        }
        let mut out = Object::new();
        out.insert("version", 1.into());
        out.insert("id", id.into());
        out.insert("topic", topic.into());
        out.insert("fallback", fallback.into());
        if let Some(workspace) = workspace_id {
            out.insert("workspaceId", workspace.into());
        }
        panels.push(Value::Object(out));
    }
    Some(panels)
}
