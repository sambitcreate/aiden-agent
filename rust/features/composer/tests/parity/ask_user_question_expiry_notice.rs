//! port-of: renderer/components/ask-user-question-expiry-notice.test.tsx

use aiden_feature_composer::ExpiryState;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use super::{button_names, mount, states, subtree_texts};

fn notice(state: ExpiryState, queued: bool, sending: bool) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.expiry = Some(state);
    host.snap.is_generating = queued;
    host.state.late_sending = sending;
    mount(host)
}

/// ts: an expired questionnaire explains that Aiden moved on without offering actions
#[test]
fn an_expired_questionnaire_explains_that_aiden_moved_on() {
    let h = notice(ExpiryState::Expired, false, false);
    let status = h.by_role("status", "Question expired").expect("a status");
    assert!(status.key().ends_with("ask-user-question-expiry"));
    assert!(subtree_texts(&h, "ask-user-question-expiry").join(" ").contains("continued with its best judgement"));
    assert!(button_names(&h, "ask-user-question-expiry").is_empty());
}

/// ts: a late answer offers to send or discard, and queues while a response streams
#[test]
fn a_late_answer_offers_to_send_or_discard_and_queues_while_streaming() {
    let mut idle = notice(ExpiryState::LateAnswer, false, false);
    assert_eq!(button_names(&idle, "ask-user-question-expiry"), ["Discard", "Send as follow-up"]);
    assert!(idle.click("late-answer-send"));
    idle.settle();
    assert_eq!(idle.state().late_answers, [true]);

    let streaming = notice(ExpiryState::LateAnswer, true, false);
    assert_eq!(button_names(&streaming, "ask-user-question-expiry"), ["Discard", "Queue follow-up"]);
    assert!(
        subtree_texts(&streaming, "ask-user-question-expiry").join(" ").contains("once the current response finishes")
    );

    let sending = notice(ExpiryState::LateAnswer, false, true);
    assert_eq!(button_names(&sending, "ask-user-question-expiry"), ["Discard", "Sending…"]);
    for name in ["Discard", "Sending…"] {
        assert!(states(&sending, "button", name).contains(&"disabled".to_owned()), "{name} is disabled");
    }
}

/// ts: an open question shows a quiet countdown and announces only near the deadline
#[test]
fn an_open_question_shows_a_quiet_countdown_and_announces_only_near_the_deadline() {
    let waiting = |ms_left: i64| {
        let mut host = FakeComposerHost::new();
        host.snap.question = Some(super::prompt(vec![super::question("Database", false)]));
        host.snap.question_ms_left = Some(ms_left);
        mount(host)
    };
    let early = waiting(84_000);
    assert!(
        subtree_texts(&early, "ask-user-question-countdown").iter().any(|s| s.contains("continues on its own in 1:24"))
    );
    let status = early.by_key("ask-user-question-countdown-status").expect("a status region");
    assert_eq!(status.info.role, "status");
    assert_eq!(status.info.text.as_deref().unwrap_or(""), "", "nothing is announced early");

    let late = waiting(20_000);
    assert!(
        subtree_texts(&late, "ask-user-question-countdown").iter().any(|s| s.contains("continues on its own in 0:20"))
    );
    let status = late.by_key("ask-user-question-countdown-status").expect("a status region");
    assert!(status.info.text.as_deref().unwrap_or("").starts_with("Less than 30 seconds left to answer"));

    let expired = waiting(-60_000);
    assert!(expired.by_key("ask-user-question-countdown").is_none());
}
