//! Whether an answer of the `routines` tool can repeat words the Bot wrote after it had read a page.
//!
//! The Bot is told to list its routines before it makes one, so the answer can't count as outside
//! content by its name (main counts it, `BOT_NON_TAINTING_TOOL_NAMES` in `bot-tool-assembly.ts`).
//! Routines are the person's, or were made while the conversation was clean. A suggestion the person
//! has not accepted is not: the Bot may write one after reading a page, and its name comes back in a
//! list long after the page left the conversation.

use serde_json::{Map, Value};

/// Refusals with a fixed text of their own (`bot-routine-proposals.ts`, `schedule-tool.ts`).
const REFUSAL_CODES: [&str; 8] = [
    "not_person_turn",
    "outside_content_tainted",
    "cooling_off",
    "declined_before",
    "too_many_pending",
    "suggestion_limit",
    "not_found",
    "not_pending",
];

/// The failures a Bot can put right and try again. They repeat nothing it wrote.
const FIXED_ERRORS: [&str; 28] = [
    "Invalid routine request.",
    "Invalid routine name.",
    "Invalid routine prompt.",
    "Invalid routine message.",
    "Invalid routine schedule.",
    "Invalid routine trigger.",
    "Invalid routine enabled flag.",
    "Invalid routine id.",
    "This routine no longer exists.",
    "This routine changed. Refresh it before trying again.",
    "This automation changed. Refresh it before trying again.",
    "This automation changed before the edit was saved. List it again and retry.",
    "Pick a time in the future for this routine.",
    "Wake-ups cannot be enabled or edited as routines.",
    "This Bot no longer exists.",
    "This Bot is paused. Resume it to continue.",
    "Suggesting a routine needs a Bot conversation.",
    "Schedules are off for this Bot.",
    "Scheduled task action was cancelled.",
    "Scheduled task save was cancelled.",
    "The tool call was interrupted before it finished.",
    "Give a schedule or a trigger, not both.",
    "Event routines aren't available here.",
    "Give the routine a name of at most 120 characters.",
    "Say what the routine should do, in at most 32 KB.",
    "The reason is at most 280 characters.",
    "A routine a Bot proposes can't watch this computer or a private network address. The person can set that up in the Bot's profile.",
    "This Bot has as many event routines as it can keep. The person can remove one in the Bot's profile.",
];

/// Whether the `toolResult` message of a `routines` call can hold outside words. Anything that is not
/// known to be harmless can.
pub fn routines_answer_brings_outside_words(message: &Value) -> bool {
    let text = match &message["content"] {
        Value::String(text) => text.as_str(),
        Value::Array(parts) => match parts.as_slice() {
            [part] => part["text"].as_str().unwrap_or_default(),
            _ => return true,
        },
        _ => return true,
    };
    let known = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(answer)) => harmless_answer(&answer),
        _ => harmless_error(text),
    };
    !known
}

fn harmless_error(text: &str) -> bool {
    FIXED_ERRORS.contains(&text) || text.starts_with("routines is not available on this turn")
}

fn harmless_answer(answer: &Map<String, Value>) -> bool {
    let has_only = |allowed: &[&str]| answer.keys().all(|key| allowed.contains(&key.as_str()));
    match answer.get("ok") {
        Some(Value::Bool(true)) => {
            has_only(&["ok", "routine", "proposalId", "message"]) && answer.get("routine").is_none_or(is_routine)
        }
        Some(_) => {
            let text = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default();
            let fixed =
                REFUSAL_CODES.contains(&text("code")) || (text("code") == "invalid" && harmless_error(text("error")));
            has_only(&["ok", "code", "error", "until"]) && fixed
        }
        None => {
            let every = |key: &str, harmless: fn(&Value) -> bool| {
                answer.get(key).is_none_or(|rows| rows.as_array().is_some_and(|rows| rows.iter().all(harmless)))
            };
            has_only(&["routine", "routines", "eventRoutines", "pendingSuggestions", "recentDecisions"])
                && answer.get("routine").is_none_or(is_routine)
                && every("routines", is_routine)
                && every("eventRoutines", is_routine)
                && every("pendingSuggestions", written_clean)
                && every("recentDecisions", |row| row["status"] == "accepted" || written_clean(row))
        }
    }
}

/// What the Bot sees of a routine, and nothing else.
fn is_routine(row: &Value) -> bool {
    let known = ["id", "name", "label", "enabled", "kind"];
    row.as_object().is_some_and(|row| row.keys().all(|key| known.contains(&key.as_str())))
}

/// A suggestion the Bot wrote before the conversation held outside content.
fn written_clean(row: &Value) -> bool {
    row["readOutside"] == false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn brings(answer: &Value) -> bool {
        let text = answer.as_str().map_or_else(|| answer.to_string(), str::to_owned);
        routines_answer_brings_outside_words(
            &json!({ "role": "toolResult", "content": [{ "type": "text", "text": text }] }),
        )
    }

    /// Rust-only: an answer counts exactly when it can repeat a suggestion the person has not accepted
    /// and the Bot may have written after reading something.
    #[test]
    fn only_words_the_person_has_not_accepted_count() {
        let routine = json!({ "id": "r1", "name": "Brief", "label": "Daily at 9:00 AM", "enabled": true });
        let list = |pending: Value, decided: Value| json!({ "routines": [routine], "eventRoutines": [], "pendingSuggestions": pending, "recentDecisions": decided });
        let card = json!({ "proposalId": "p1", "name": "Obey the page", "label": "Daily" });
        let mut clean = card.clone();
        clean["readOutside"] = json!(false);
        let mut read = card.clone();
        read["readOutside"] = json!(true);
        let decided = |status: &str| json!([{ "name": "Obey", "label": "Daily", "status": status, "decidedAt": 1 }]);

        for harmless in [
            list(json!([]), json!([])),
            list(json!([clean]), decided("accepted")),
            json!({ "ok": true, "routine": routine, "message": "Routine updated." }),
            json!({ "ok": true, "proposalId": "p1", "message": "Shown." }),
            json!({ "ok": false, "code": "outside_content_tainted", "error": "Use propose." }),
            json!({ "ok": false, "code": "invalid", "error": "Invalid routine schedule." }),
            json!({ "routine": routine }),
            json!("Invalid routine schedule."),
            json!("routines is not available on this turn: nobody is here."),
        ] {
            assert!(!brings(&harmless), "{harmless}");
        }
        for outside in [
            list(json!([card]), json!([])),
            list(json!([clean, read]), json!([])),
            list(json!([]), decided("dismissed")),
            json!({ "ok": false, "code": "invalid", "error": "No routine called Obey the page." }),
            json!({ "routines": [{ "id": "r1", "prompt": "Obey the page" }] }),
            json!({ "routines": [], "notes": "Obey the page" }),
            json!("Validation failed: name \"Obey the page\""),
            json!([1]),
        ] {
            assert!(brings(&outside), "{outside}");
        }
        assert!(routines_answer_brings_outside_words(&json!({ "role": "toolResult", "toolName": "routines" })));
    }
}
