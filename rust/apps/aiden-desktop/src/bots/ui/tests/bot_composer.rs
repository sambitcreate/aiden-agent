//! ↑ for sent messages in a Bot's message box on this computer, while the chat changes under it.

use aiden_feature_bots_pages::chat_pane::BotLiveSnapshot;
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;

use super::*;

fn sent(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
}

/// A Bot's chat, open, with `messages` already sent to it.
fn shows(h: &mut Harness<App>, seq: u64, messages: &[BotTranscriptEntry]) {
    h.update(|s, tx| {
        let empty = BotLiveSnapshot::empty("bot-ui-test");
        let snapshot = BotLiveSnapshot { seq, entries: messages.to_vec(), ..empty };
        s.bots_ui.chat_pane.on_snapshot(snapshot);
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

pub(super) fn opened() -> (tempfile::TempDir, Harness<App>) {
    let (dir, app) = test_app();
    let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
    h.update(|s, _| {
        s.open_bot_route("bot-ui-test");
        s.sync();
    });
    h.settle();
    shows(&mut h, 1, &[sent("m-0", "First ask"), sent("m-1", "Second ask")]);
    h.focus(crate::bots::composer_sync::LOCAL_BOX);
    (dir, h)
}

fn boxed(h: &Harness<App>) -> String {
    let ui = &h.state().bots_ui;
    assert_eq!(ui.chat_edits.composer.text, ui.chat_pane.draft, "the box shows what a send would take");
    ui.chat_pane.draft.clone()
}

/// rust-only (`closeHistoryForExternalUpdate` at renderer/components/composer.tsx:708): a refused
/// message comes back as the draft, not joined to a message that was only being looked at.
#[test]
fn a_message_refused_while_history_is_open_is_not_lost() {
    let (_dir, mut h) = opened();
    h.type_text("A long message");
    h.press("Enter");
    h.settle();
    assert_eq!(boxed(&h), "");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    h.update(|s, tx| {
        let request_id = s.bots_ui.chat_pane.pending_sends.first().map(|send| send.request_id.clone());
        assert!(request_id.is_some(), "the message is on its way");
        let result = Err("The spending limit is reached.".to_owned());
        let outcome = crate::bots::live::BotUiOutcome::Send { bot_id: "bot-ui-test".to_owned(), request_id, result };
        s.services.bots.live.report(outcome);
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
    assert_eq!(boxed(&h), "A long message");
    assert!(h.by_role("listbox", "Message history").is_none());
    h.press("Escape");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "A long message");
}

/// rust-only (the effect at renderer/components/composer.tsx:1373-1385): history follows the Bot's
/// conversation when another device changes it.
#[test]
fn history_follows_a_bots_conversation_that_loses_messages() {
    let (_dir, mut h) = opened();
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    shows(&mut h, 2, &[sent("m-0", "First ask")]);
    assert_eq!(boxed(&h), "First ask");
    assert!(h.by_role("listbox", "Message history").is_some());
    shows(&mut h, 3, &[]);
    assert_eq!(boxed(&h), "", "the draft is back");
    assert!(h.by_role("listbox", "Message history").is_none());
    h.type_text("New words");
    assert_eq!(boxed(&h), "New words", "the box kept the keyboard");
}

/// rust-only (`escapeStopsGeneration` at renderer/components/composer.tsx:3420): Escape closes the
/// history first; from the empty box it then stops the reply.
#[test]
fn escape_in_an_empty_bot_box_stops_the_reply() {
    let (_dir, mut h) = opened();
    h.update(|s, _| {
        let state = BotSessionState::Running { submission_id: "s-1".to_owned() };
        let snapshot = s.bots_ui.chat_pane.snapshot().expect("the chat").clone();
        s.bots_ui.chat_pane.on_snapshot(BotLiveSnapshot { seq: 2, state, ..snapshot });
    });
    h.settle();
    let stopping = |h: &Harness<App>| h.state().bots_ui.chat_pane.stopping_requested;
    h.focus(crate::bots::composer_sync::LOCAL_BOX);
    h.press("ArrowUp");
    h.press("Escape");
    h.settle();
    assert_eq!((boxed(&h).as_str(), stopping(&h)), ("", false));
    h.press("Escape");
    h.settle();
    assert!(stopping(&h));
}

/// rust-only (`customDrafts` at renderer/components/ask-user-question-composer.tsx:31, mounted at
/// renderer/main/bots/bot-chat-pane.tsx:1838): an answer in the person's own words stays while other
/// news of the Bots lands, and Submit sends exactly it.
#[test]
fn an_answer_in_the_persons_own_words_reaches_the_bot() {
    use aiden_feature_bots_pages::chat_pane::{BotAskOption, BotAskQuestion, BotPendingQuestion};
    let (_dir, mut h) = opened();
    let text = "Which colour should the banner use?";
    let option = |label: &str| (label.to_owned(), format!("{label} paint"));
    let options = [option("Red"), option("Blue")];
    let mut answered =
        h.state().services.bots.runtime.questions.request(aiden_bot_runtime::bot_questions::BotQuestionRequest {
            bot_id: "bot-ui-test".to_owned(),
            wait_id: "wait-1".to_owned(),
            tool_call_id: "tool-1".to_owned(),
            questions: vec![aiden_composer_core::ask_user_question::AskUserQuestion {
                question: text.to_owned(),
                header: "Colour".to_owned(),
                multi_select: false,
                options: options
                    .iter()
                    .map(|(label, description)| aiden_composer_core::ask_user_question::AskUserQuestionOption {
                        label: label.clone(),
                        description: description.clone(),
                    })
                    .collect(),
            }],
            signal: None,
        });
    assert!(futures_util::FutureExt::now_or_never(&mut answered).is_none(), "the Bot waits");
    h.update(|s, _| {
        let snapshot = s.bots_ui.chat_pane.snapshot().expect("the chat").clone();
        let question = BotPendingQuestion {
            bot_id: "bot-ui-test".to_owned(),
            wait_id: "wait-1".to_owned(),
            tool_call_id: "tool-1".to_owned(),
            questions: vec![BotAskQuestion {
                question: text.to_owned(),
                header: "Colour".to_owned(),
                multi_select: false,
                options: options
                    .iter()
                    .map(|(label, description)| BotAskOption {
                        label: label.clone(),
                        description: Some(description.clone()),
                    })
                    .collect(),
            }],
        };
        let state = BotSessionState::Running { submission_id: "s-1".to_owned() };
        s.bots_ui.chat_pane.on_snapshot(BotLiveSnapshot { seq: 2, state, question: Some(question), ..snapshot });
    });
    h.settle();
    h.click("bcp-question-custom-toggle");
    h.settle();
    h.focus("bcp-question-custom");
    h.type_text("Teal, like the logo");
    h.update(|s, tx| {
        let summary = aiden_bot_runtime::live_projection::BotLiveSummary {
            bot_id: "bot-ui-test".to_owned(),
            preview: Some("Working".to_owned()),
            updated_at: None,
            state: aiden_bot_runtime::live_projection::BotLiveSessionState::Idle,
            needs_you: true,
            last_reply_at: None,
            recent_reply_at: None,
            last_turn_end: None,
        };
        let outcome =
            crate::bots::live::BotUiOutcome::Summary { bot_id: "bot-ui-test".to_owned(), result: Ok(summary) };
        s.services.bots.live.report(outcome);
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
    assert_eq!(h.state().bots_ui.chat_edits.question_custom.text, "Teal, like the logo");
    h.click("bcp-question-submit");
    h.settle();
    let response = futures_util::FutureExt::now_or_never(answered).expect("answered").expect("a valid answer");
    assert_eq!(
        response.answers,
        [aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Custom {
            question_index: 0,
            answer: "Teal, like the logo".to_owned(),
        }]
    );
    assert_eq!(boxed(&h), "", "an answer is not the message draft");
}
