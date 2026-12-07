//! `renderer/shared/chat-metadata-update.ts`: the pure reducer for `chats:metadata-updated`
//! notifications, so the main window and Quick Chat keep `ephemeral` and `thinkingLevel`
//! accurate across auto-titling, manual renames, Save and Attach to workspace.

use aiden_json::{Object, Value};

/// Apply a level the way TS does: `None` clears it, `Some(level)` sets it, and an absent update
/// leaves the row's own level alone.
fn apply_thinking_level(target: &mut Object, update: Option<&Value>) {
    match update {
        Some(Value::Null) => {
            target.remove("thinkingLevel");
        }
        Some(level) => {
            target.insert("thinkingLevel", level.clone());
        }
        None => {}
    }
}

/// The update's `thinkingLevel`; `None` when the field is absent, `Some(Value::Null)` when it is
/// explicitly cleared.
fn thinking_level(update: &Object) -> Option<Value> {
    update.get("thinkingLevel").map(|value| if value.is_null() { Value::Null } else { value.clone() })
}

/// `applyChatMetadataUpdate(current, update)`: the notification applied to one cached chat.
pub fn apply_chat_metadata_update(current: &Object, update: &Object) -> Object {
    let mut next = current.clone();
    if let Some(title) = update.get("title") {
        next.insert("title", title.clone());
    }
    if let Some(workspace) = update.get("workspaceId") {
        next.insert("workspaceId", workspace.clone());
    }
    if let Some(updated_at) = update.get("updatedAt") {
        next.insert("updatedAt", updated_at.clone());
    }
    apply_thinking_level(&mut next, thinking_level(update).as_ref());
    match update.get("ephemeral") {
        Some(Value::Bool(false)) => {
            next.remove("ephemeral");
        }
        Some(Value::Bool(true)) => {
            next.insert("ephemeral", true.into());
        }
        _ => {}
    }
    next
}

/// `applyChatMetaListUpdate(rows, update)`: the matching row takes the new title, workspace, time
/// and thinking level, and the list stays newest first. Other rows are returned as they were.
pub fn apply_chat_meta_list_update(rows: &[Value], update: &Object) -> Vec<Value> {
    let chat_id = update.get("chatId").and_then(Value::as_str);
    let mut next: Vec<Value> = rows
        .iter()
        .map(|row| {
            let is_match = row.get("id").and_then(Value::as_str) == chat_id;
            match row.as_object().filter(|_| is_match) {
                Some(object) => {
                    let mut row = object.clone();
                    if let Some(title) = update.get("title") {
                        row.insert("title", title.clone());
                    }
                    if let Some(workspace) = update.get("workspaceId") {
                        row.insert("workspaceId", workspace.clone());
                    }
                    if let Some(updated_at) = update.get("updatedAt") {
                        row.insert("updatedAt", updated_at.clone());
                    }
                    apply_thinking_level(&mut row, thinking_level(update).as_ref());
                    Value::Object(row)
                }
                None => row.clone(),
            }
        })
        .collect();
    // `Array.prototype.sort` is stable; newest first.
    next.sort_by(|a, b| {
        let at = |value: &Value| value.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
        at(b).total_cmp(&at(a))
    });
    next
}
