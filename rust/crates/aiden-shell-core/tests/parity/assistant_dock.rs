//! port-of: renderer/lib/assistant-dock.test.ts

use aiden_shell_core::automation_compose::{ASSISTANT_AUTOMATION_DRAFT, AutomationComposer};

/// ts: automation entry point seeds a bounded sentence the user can complete
#[test]
fn automation_entry_point_seeds_a_bounded_sentence_the_user_can_complete() {
    assert_eq!(ASSISTANT_AUTOMATION_DRAFT, "Create an automation that ");
    assert!(ASSISTANT_AUTOMATION_DRAFT.len() < 80);
}

/// ts: schedule suggestions pass editable text to chat and stop after unsubscribe
#[test]
fn schedule_suggestions_pass_editable_text_to_chat_and_stop_after_unsubscribe() {
    let mut composer = AutomationComposer::default();
    composer.subscribe();
    composer.request(None);
    composer.request(Some("Summarize my workspace each Friday at 4 PM.".to_owned()));
    composer.unsubscribe();
    composer.request(Some("Must not open a second draft".to_owned()));
    let drafts: Vec<String> = std::iter::from_fn(|| composer.take()).collect();
    assert_eq!(drafts, ["Create an automation that ", "Summarize my workspace each Friday at 4 PM."]);
}
