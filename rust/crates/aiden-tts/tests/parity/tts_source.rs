//! port-of: main/services/tts/source.test.ts

use aiden_tts::{
    TtsSourceDeps, TtsSourceError, TtsSourceIneligibilityReason, TtsSourceRef, TtsStoredChat, TtsStoredMessage,
    compute_tts_source_revision, resolve_latest_tts_source, revalidate_tts_source,
};
use pretty_assertions::assert_eq;
use std::sync::Mutex;

struct FixtureDeps {
    busy: bool,
    missing: bool,
    messages: Mutex<Vec<TtsStoredMessage>>,
}

impl FixtureDeps {
    fn new(messages: Vec<TtsStoredMessage>) -> Self {
        Self { busy: false, missing: false, messages: Mutex::new(messages) }
    }
}

impl TtsSourceDeps for FixtureDeps {
    fn get_chat(&self, _chat_id: &str) -> Option<TtsStoredChat> {
        if self.missing { None } else { Some(TtsStoredChat { messages: self.messages.lock().unwrap().clone() }) }
    }

    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        self.busy
    }
}

/// ts: resolves the last assistant message after the latest user turn
#[test]
fn resolves_the_last_assistant_message_after_the_latest_user_turn() {
    let deps = FixtureDeps::new(vec![
        TtsStoredMessage::user("u1", "?"),
        TtsStoredMessage::assistant("a1", "Old answer"),
        TtsStoredMessage::user("u2", "?"),
        TtsStoredMessage::assistant("a2", "Newest answer"),
    ]);
    let result = resolve_latest_tts_source(&deps, "chat-1");
    assert_eq!(result.reason, TtsSourceIneligibilityReason::Ok);
    let src = result.source.unwrap();
    assert_eq!(src.message_id, "a2");
    assert_eq!(src.chat_id, "chat-1");
    assert_eq!(src.source_revision.len(), 32);
    assert!(src.source_revision.chars().all(|c| c.is_ascii_hexdigit()));
}

/// ts: does not scan backward past a newer failed response
#[test]
fn does_not_scan_backward_past_a_newer_failed_response() {
    let mut failed = TtsStoredMessage::assistant("a2", "");
    failed.provider_failure = true;
    let deps = FixtureDeps::new(vec![
        TtsStoredMessage::user("u1", "?"),
        TtsStoredMessage::assistant("a1", "Older success"),
        TtsStoredMessage::user("u2", "?"),
        failed,
    ]);
    let result = resolve_latest_tts_source(&deps, "chat-1");
    assert_eq!(result.reason, TtsSourceIneligibilityReason::Failed);
    assert_eq!(result.source, None);
}

/// ts: tool-only or empty newest responses are not eligible
#[test]
fn tool_only_or_empty_newest_responses_are_not_eligible() {
    let empty_deps =
        FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "   ")]);
    assert_eq!(resolve_latest_tts_source(&empty_deps, "chat-1").reason, TtsSourceIneligibilityReason::Empty);

    let none_deps = FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?")]);
    assert_eq!(resolve_latest_tts_source(&none_deps, "chat-1").reason, TtsSourceIneligibilityReason::NoResponse);
}

/// ts: a busy chat with a queued or active turn is ineligible
#[test]
fn a_busy_chat_with_a_queued_or_active_turn_is_ineligible() {
    let mut deps = FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Done")]);
    deps.busy = true;
    let result = resolve_latest_tts_source(&deps, "chat-1");
    assert_eq!(result.reason, TtsSourceIneligibilityReason::Busy);
    assert_eq!(result.source, None);
}

/// ts: a missing chat is ineligible
#[test]
fn a_missing_chat_is_ineligible() {
    let mut deps = FixtureDeps::new(vec![]);
    deps.missing = true;
    assert_eq!(resolve_latest_tts_source(&deps, "gone").reason, TtsSourceIneligibilityReason::ChatMissing);
}

/// ts: revalidation returns the canonical body and rejects stale revisions
#[test]
fn revalidation_returns_the_canonical_body_and_rejects_stale_revisions() {
    let deps =
        FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Body text")]);
    let projected = resolve_latest_tts_source(&deps, "chat-1");
    let src = projected.source.unwrap();
    assert_eq!(revalidate_tts_source(&deps, &src).unwrap(), "Body text");

    let mutated =
        FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Edited body")]);
    assert_eq!(revalidate_tts_source(&mutated, &src).unwrap_err(), TtsSourceError::Changed);
}

/// ts: revalidation rejects busy chats, missing messages, and failures
#[test]
fn revalidation_rejects_busy_chats_missing_messages_and_failures() {
    let messages = vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Body")];
    let deps = FixtureDeps::new(messages.clone());
    let src = resolve_latest_tts_source(&deps, "chat-1").source.unwrap();

    let mut busy_deps = FixtureDeps::new(messages.clone());
    busy_deps.busy = true;
    assert_eq!(revalidate_tts_source(&busy_deps, &src).unwrap_err(), TtsSourceError::Busy);

    let mut missing_deps = FixtureDeps::new(messages);
    missing_deps.missing = true;
    assert_eq!(revalidate_tts_source(&missing_deps, &src).unwrap_err(), TtsSourceError::ChatMissing);

    let mut failed_msg = TtsStoredMessage::assistant("a1", "Body");
    failed_msg.provider_failure = true;
    let failed_deps = FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), failed_msg]);
    assert_eq!(resolve_latest_tts_source(&failed_deps, "chat-1").reason, TtsSourceIneligibilityReason::Failed);
    // A response that failed after it was chosen is refused too.
    assert_eq!(revalidate_tts_source(&failed_deps, &src).unwrap_err(), TtsSourceError::Failed);
}

/// ts: revalidation rejects a forged revision for different content
#[test]
fn revalidation_rejects_a_forged_revision_for_different_content() {
    let deps =
        FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Actual body")]);
    let forged = compute_tts_source_revision("chat-1", "a1", "Different body", false, 1);
    assert_eq!(
        revalidate_tts_source(
            &deps,
            &TtsSourceRef { chat_id: "chat-1".into(), message_id: "a1".into(), source_revision: forged }
        )
        .unwrap_err(),
        TtsSourceError::Changed
    );
}

/// ts: historical assistant messages without a newer user turn keep identity
#[test]
fn historical_assistant_messages_without_a_newer_user_turn_keep_identity() {
    let deps = FixtureDeps::new(vec![TtsStoredMessage::assistant("orphan", "Orphan answer before any user turn")]);
    let result = resolve_latest_tts_source(&deps, "chat-1");
    assert_eq!(result.reason, TtsSourceIneligibilityReason::Ok);
    assert_eq!(result.source.unwrap().message_id, "orphan");
}

/// ts: a once-valid response cannot be replayed after a newer response or user turn
#[test]
fn a_once_valid_response_cannot_be_replayed_after_a_newer_response_or_user_turn() {
    let deps = FixtureDeps::new(vec![TtsStoredMessage::user("u1", "?"), TtsStoredMessage::assistant("a1", "Original")]);
    let src = resolve_latest_tts_source(&deps, "chat-1").source.unwrap();
    deps.messages.lock().unwrap().push(TtsStoredMessage::user("u2", "?"));
    assert_eq!(revalidate_tts_source(&deps, &src).unwrap_err(), TtsSourceError::Changed);
    deps.messages.lock().unwrap().push(TtsStoredMessage::assistant("a2", "New response"));
    assert_eq!(revalidate_tts_source(&deps, &src).unwrap_err(), TtsSourceError::Changed);
}

/// ts: cancelled, failed or running persisted responses are never eligible while idle
#[test]
fn cancelled_failed_or_running_persisted_responses_are_never_eligible_while_idle() {
    let cases: Vec<Box<dyn Fn(&mut TtsStoredMessage)>> = vec![
        Box::new(|m| m.timeline_status = Some("cancelled".into())),
        Box::new(|m| m.timeline_status = Some("failed".into())),
        Box::new(|m| m.timeline_status = Some("running".into())),
        Box::new(|m| m.pi_stop_reason = Some("aborted".into())),
        Box::new(|m| m.pi_stop_reason = Some("length".into())),
        Box::new(|m| m.pi_stop_reason = Some("error".into())),
    ];
    for mutate in cases {
        let deps = FixtureDeps::new(vec![
            TtsStoredMessage::user("u1", "?"),
            TtsStoredMessage::assistant("a1", "Partial response"),
        ]);
        let src = resolve_latest_tts_source(&deps, "chat-1").source.unwrap();
        {
            let mut msgs = deps.messages.lock().unwrap();
            mutate(&mut msgs[1]);
        }
        assert_eq!(resolve_latest_tts_source(&deps, "chat-1").reason, TtsSourceIneligibilityReason::Failed);
        assert_eq!(revalidate_tts_source(&deps, &src).unwrap_err(), TtsSourceError::Failed);
    }
}
