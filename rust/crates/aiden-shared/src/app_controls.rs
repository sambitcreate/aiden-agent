//! The settings cards a stored reply can carry (`renderer/shared/app-controls.ts`): the topics, the
//! ones a paired phone understands, and `parseAppControlPanels`.

use aiden_json::{JsString, Object, Value};

/// `APP_CONTROL_TOPICS`.
pub const APP_CONTROL_TOPICS: [&str; 6] =
    ["appearance", "appearance-details", "memory", "web-search", "skills", "models"];
/// The panels phones know (Remote `chat-ui-panels-v1`). A phone refuses a whole card that has a row
/// or a topic it does not know, so the later ones stay off the Remote surface.
pub const REMOTE_APP_CONTROL_TOPICS: [&str; 4] = ["appearance", "memory", "web-search", "skills"];

/// A reply shows at most this many cards.
pub const MAX_APP_CONTROL_PANELS: usize = 4;
const MAX_FALLBACK_CHARS: usize = 500;

fn is_id(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A card of a topic this version does not have, which a newer Aiden wrote.
fn is_newer(entry: &Value) -> bool {
    entry.get("topic").and_then(Value::as_str).is_some_and(|topic| !APP_CONTROL_TOPICS.contains(&topic))
}

fn parse_panel(entry: &Value) -> Option<Value> {
    let panel = entry.as_object()?;
    let text = |key: &str| panel.get(key).and_then(Value::as_str);
    let id = text("id").filter(|id| is_id(id))?;
    let topic = text("topic").filter(|topic| APP_CONTROL_TOPICS.contains(topic))?;
    let fallback = text("fallback").filter(|text| JsString::from(*text).utf16_len() <= MAX_FALLBACK_CHARS)?;
    let workspace = match panel.get("workspaceId") {
        None => None,
        Some(value) => Some(value.as_str().filter(|id| is_id(id))?),
    };
    if panel.get("version")?.as_f64()? != 1.0
        || panel.keys().any(|key| !["version", "id", "topic", "fallback", "workspaceId"].contains(&key.as_str()))
    {
        return None;
    }
    let mut out = Object::new();
    out.insert("version", 1.into());
    out.insert("id", id.into());
    out.insert("topic", topic.into());
    out.insert("fallback", fallback.into());
    if let Some(workspace) = workspace {
        out.insert("workspaceId", workspace.into());
    }
    Some(Value::Object(out))
}

/// The cards of a reply: `(card, known)`, or `None` when a card is malformed (the whole list is
/// refused, as `parseAppControlPanels` does) or there is none.
fn panels(value: Option<&Value>) -> Option<Vec<(Value, bool)>> {
    let entries = value?.as_array().filter(|entries| (1..=MAX_APP_CONTROL_PANELS).contains(&entries.len()))?;
    let mut ids = std::collections::HashSet::new();
    entries
        .iter()
        .map(|entry| {
            if is_newer(entry) {
                return Some((entry.clone(), false));
            }
            let panel = parse_panel(entry)?;
            ids.insert(panel.get("id")?.as_str()?.to_owned()).then_some((panel, true))
        })
        .collect()
}

/// `parseAppControlPanels(value)`: the cards to act on or show. A card of a topic this version does
/// not have is left out by itself; Electron drops the good cards beside it too.
#[must_use]
pub fn parse_app_control_panels(value: Option<&Value>) -> Option<Vec<Value>> {
    let known: Vec<Value> = panels(value)?.into_iter().filter_map(|(panel, known)| known.then_some(panel)).collect();
    (!known.is_empty()).then_some(known)
}

/// The cards a chat file keeps: what [`parse_app_control_panels`] reads, and the cards of a newer
/// version just as they are, so saving the chat here does not remove them.
#[must_use]
pub fn stored_app_control_panels(value: Option<&Value>) -> Option<Vec<Value>> {
    panels(value).map(|panels| panels.into_iter().map(|(panel, _)| panel).collect())
}
