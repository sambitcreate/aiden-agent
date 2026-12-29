//! Answers that only look like `[SILENT]`, on a phone.

use std::collections::HashMap;

use aiden_json::Value;
use aiden_remote_server::bots::session::{BotSessionState, project_bot_session_entries};
use serde_json::json as sjson;

use crate::aiden_remote_bot_session_support::*;

/// rust-only: what only looks like `[SILENT]` hides a routine's or another Bot's turn, never the person's
/// (`projectBotTranscript`, live-projection.ts:292)
#[tokio::test]
async fn phones_hide_routine_turns_whose_answer_only_looks_silent() {
    let routine = |id: u64| notice(id, sjson!({ "notice": "routine", "label": "Check", "requestId": "routine:t:1" }));
    let entries = vec![
        routine(1),
        user(2, "Check my inbox."),
        assistant(3, "[NO_UPDATE]"),
        notice(4, sjson!({ "notice": "hidden_input" })),
        user(5, "Hidden check"),
        assistant(6, "(no update)"),
        routine(7),
        user(8, "Any reply from Alex?"),
        assistant(9, "No reply."),
        user(10, "What token did the other Bot send?"),
        assistant(11, "[NO_UPDATE]"),
        user(12, "Say nothing"),
        assistant(13, "[SILENT]"),
    ];
    let projected = project_bot_session_entries(&entries, &HashMap::new());
    let texts: Vec<_> = projected.iter().filter_map(|entry| entry.get("text").and_then(Value::as_str)).collect();
    assert_eq!(texts, ["Any reply from Alex?", "No reply.", "What token did the other Bot send?", "[NO_UPDATE]"]);
}

/// rust-only: v0.75.0 "livePartialText holds marker-opener silent prefixes and releases diverging or non-marker partials"
#[tokio::test]
async fn a_phone_sees_no_partial_that_may_become_silent() {
    let driven = TestConversation::new(vec![user(1, "Hi")], HashMap::new());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = session_service(runtime_variant(&fake, Some(driven.clone()), |_| {}));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    for text in ["[NO_UP", "<!-- routine_no", "(no update)"] {
        driven.emit_partial(vec![user(1, "Hi")], Some(text)).await;
    }
    driven.emit_partial(vec![user(1, "Hi")], Some("[Done] All set")).await;
    let partials = |s: &[Value]| -> Vec<String> {
        let partials = s.iter().filter(|frame| frame_type(frame) == "partial");
        partials.filter_map(|frame| Some(frame.get("payload")?.get("text")?.as_str()?.to_owned())).collect()
    };
    stream.until(|s| partials(&s.frames).iter().any(|text| !text.is_empty()), "the partial").await;
    assert_eq!(partials(&stream.frames), ["[Done] All set"]);
    stream.close().await;
}
