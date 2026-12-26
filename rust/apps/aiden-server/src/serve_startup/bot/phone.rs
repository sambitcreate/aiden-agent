//! A durable Bot's conversation as a paired phone gets it from `aiden serve`: a failed reply is a
//! `failed_turn` with the message to retry (`live-projection.ts:1283-1300`), what the provider said stays
//! on this computer (`aiden-remote-bot-session.ts`), and which connections a turn went without is a
//! message, which every phone app shows.

use aiden_bot_runtime::bot_input_entry::BOT_PERSON_INPUT_KIND;
use aiden_bot_runtime::durable_harness::USER_ENTRY_KIND;
use aiden_bot_runtime::live_projection::{bot_failed_turn_id, connectors_left_out_text, left_out_connectors};
use aiden_bots::open_work::provenance::words_to_retry;
use serde_json::{Value, json};

use super::snapshot::by_hook;
use crate::serve_parity::iso_utc;

/// The saved conversation without what a phone must not get.
pub(in crate::serve_startup) fn phone_view(mut session: Value) -> Value {
    let Some(doc) = session.as_object_mut() else { return session };
    // The message being answered, when its turn still runs, is not among the running entries.
    let running = doc.get("runningInput").and_then(retry_text);
    for (key, mut asked) in [("entries", None), ("runningEntries", running)] {
        let Some(Value::Array(entries)) = doc.get_mut(key) else { continue };
        let mut shown = Vec::with_capacity(entries.len());
        for mut entry in std::mem::take(entries) {
            // A Stop hook's words belong to the turn of the message before them.
            if entry["role"] == "user" && !by_hook(&entry) {
                asked = retry_text(&entry);
            }
            let created_at = iso_utc(entry["createdAt"].as_i64().unwrap_or_default());
            if let Some(left_out) = left_out_connectors(entry["kind"].as_str().unwrap_or_default(), entry.get("data")) {
                shown.push(json!({
                    "type": "message",
                    "id": entry["id"],
                    "role": "assistant",
                    "text": connectors_left_out_text(&left_out),
                    "createdAt": created_at,
                }));
                continue;
            }
            if entry["stopReason"] != "error" {
                shown.push(entry);
                continue;
            }
            let mut failed = json!({
                "type": "failed_turn",
                "id": bot_failed_turn_id(entry["id"].as_str().unwrap_or_default()),
                "createdAt": created_at,
            });
            if let Some(text) = &asked {
                failed["retryText"] = json!(text);
            }
            // Any text it wrote before failing stays above it.
            if entry["content"].as_str().is_some_and(|text| !text.trim().is_empty()) {
                entry.as_object_mut().and_then(|fields| fields.remove("errorMessage"));
                shown.push(entry);
            }
            shown.push(failed);
        }
        *entries = shown;
    }
    session
}

/// The conversation as one event of the phone's live stream.
pub(in crate::serve_startup) fn snapshot_frame(session: Value) -> String {
    format!("event: snapshot\ndata: {}\n\n", phone_view(session))
}

/// A person's own message, which can be sent again.
fn retry_text(input: &Value) -> Option<String> {
    let text = input.get("content").or_else(|| input.get("text")).and_then(Value::as_str)?;
    let own = input["kind"] == USER_ENTRY_KIND || input["kind"] == BOT_PERSON_INPUT_KIND;
    own.then(|| words_to_retry(input.get("data"), text)).flatten()
}
