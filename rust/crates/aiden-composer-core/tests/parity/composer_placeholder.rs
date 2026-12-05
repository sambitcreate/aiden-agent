//! port-of: renderer/lib/composer-placeholder.test.ts

use std::collections::BTreeSet;

use aiden_composer_core::placeholder::{
    BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER, BACKGROUND_RESPONSE_READINESS_MESSAGE, ChatReadinessInput,
    FOLLOW_UP_COMPOSER_PLACEHOLDER, NEW_CHAT_COMPOSER_PLACEHOLDERS, PENDING_COMPOSER_PLACEHOLDER, PlaceholderInput,
    READINESS_COMPOSER_PLACEHOLDER, UNAVAILABLE_COMPOSER_PLACEHOLDER, chat_readiness_message, composer_placeholder,
};

fn input(ready: bool, readiness_message: Option<&str>, has_messages: bool) -> PlaceholderInput<'_> {
    PlaceholderInput { ready, readiness_message, has_messages, chat_id: "chat-6ea3b" }
}

/// ts: keeps ten distinct prompts available for empty chats
#[test]
fn keeps_ten_distinct_prompts_available_for_empty_chats() {
    assert_eq!(NEW_CHAT_COMPOSER_PLACEHOLDERS.len(), 10);
    assert_eq!(NEW_CHAT_COMPOSER_PLACEHOLDERS.iter().collect::<BTreeSet<_>>().len(), 10);
}

/// ts: uses a stable approved prompt for an empty ready chat
#[test]
fn uses_a_stable_approved_prompt_for_an_empty_ready_chat() {
    let placeholder = composer_placeholder(input(true, None, false));
    assert!(NEW_CHAT_COMPOSER_PLACEHOLDERS.contains(&placeholder));
    assert_eq!(composer_placeholder(input(true, None, false)), placeholder);
}

/// ts: shows Follow up after the chat has been initiated
#[test]
fn shows_follow_up_after_the_chat_has_been_initiated() {
    assert_eq!(composer_placeholder(input(true, None, true)), FOLLOW_UP_COMPOSER_PLACEHOLDER);
}

/// ts: keeps unavailable-model guidance ahead of conversational prompt copy
#[test]
fn keeps_unavailable_model_guidance_ahead_of_conversational_prompt_copy() {
    assert_eq!(composer_placeholder(input(false, None, false)), UNAVAILABLE_COMPOSER_PLACEHOLDER);
}

/// ts: a blocked composer never repeats its readiness message as the placeholder
#[test]
fn a_blocked_composer_never_repeats_its_readiness_message_as_the_placeholder() {
    for message in ["Sign in to continue", "Loading chat…", BACKGROUND_RESPONSE_READINESS_MESSAGE] {
        for has_messages in [false, true] {
            let placeholder = composer_placeholder(input(false, Some(message), has_messages));
            assert_ne!(placeholder, message);
            assert!(!placeholder.contains(message.strip_suffix('…').unwrap_or(message)));
        }
    }
}

/// ts: a response running in the background reads as waiting, not as a second notice
#[test]
fn a_response_running_in_the_background_reads_as_waiting_not_as_a_second_notice() {
    assert_eq!(
        composer_placeholder(input(false, Some(BACKGROUND_RESPONSE_READINESS_MESSAGE), true)),
        BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER
    );
    assert_eq!(composer_placeholder(input(false, Some("Sign in to continue"), true)), READINESS_COMPOSER_PLACEHOLDER);
}

/// ts: a state that is still loading reads as a short wait, not as an error
#[test]
fn a_state_that_is_still_loading_reads_as_a_short_wait_not_as_an_error() {
    for message in ["Loading chat…", "Loading chat models…"] {
        assert_eq!(composer_placeholder(input(false, Some(message), false)), PENDING_COMPOSER_PLACEHOLDER);
    }
    assert_ne!(PENDING_COMPOSER_PLACEHOLDER, READINESS_COMPOSER_PLACEHOLDER);
}

/// ts: chat readiness reports the first blocking reason in priority order
#[test]
fn chat_readiness_reports_the_first_blocking_reason_in_priority_order() {
    let clear = ChatReadinessInput::default();
    assert_eq!(chat_readiness_message(clear), None);
    assert_eq!(
        chat_readiness_message(ChatReadinessInput { draining_without_projection: true, ..clear }),
        Some(BACKGROUND_RESPONSE_READINESS_MESSAGE)
    );
    assert!(
        chat_readiness_message(ChatReadinessInput {
            append_reconciliation_required: true,
            draining_without_projection: true,
            ..clear
        })
        .unwrap_or_default()
        .contains("Reload Aiden")
    );
    assert_eq!(
        chat_readiness_message(ChatReadinessInput {
            loading: true,
            missing: true,
            draining_without_projection: true,
            ..clear
        }),
        Some("Loading chat…")
    );
    assert!(
        chat_readiness_message(ChatReadinessInput { missing: true, ..clear })
            .unwrap_or_default()
            .contains("no longer available")
    );
}
