//! A question whose time runs out while its card is open (`renderer/main/chat-pane.tsx:3887-3963` and
//! the notices at 5776-5798): Aiden goes on, the card stays, and an answer given now is offered as a
//! follow-up message.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, option_key};
use aiden_json::{Object, json};

const QUESTION: &str = "Which format should we use?";
const LATE: &str = "Answering your earlier question, which expired before I replied:";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Late Answer E2E"));
    app.finish_lm_studio_onboarding();
    app
}

/// Sends `prompt`, whose reply asks a question that waits 30 seconds, and waits for its card.
fn ask(app: &mut AppHarness, prompt: &str, reply: &str) {
    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": QUESTION,
            "header": "Format",
            "options": [
                { "label": "JSON", "description": "Structured output." },
                { "label": "YAML", "description": "Human-friendly." }
            ]
        }]),
    );
    args.insert("timeoutSeconds", json!(30));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: reply.to_owned(),
        })
        .expect("enqueue the question");
    app.send(prompt);
    app.wait_until("the question", |a| a.role("heading", QUESTION).is_some());
    app.wait_until("the chat waits for the person", |a| a.state().turns.pending_questions.len() == 1);
}

/// Lets the question's time run out on the app's clock.
fn run_out(app: &mut AppHarness) {
    app.advance_clock(31_000);
    app.wait_until("the expired notice", |a| {
        a.has_text_containing("This question expired, so Aiden continued with its best judgement.")
    });
    assert!(app.state().turns.pending_questions.is_empty(), "the chat no longer waits for the person");
    assert!(app.role("heading", QUESTION).is_some(), "the card stays");
}

fn offered(a: &AppHarness) -> bool {
    a.has_text_containing("Your answer arrived after the question expired.")
}

fn user_messages(a: &AppHarness) -> Vec<String> {
    let messages = a.state().transcript.messages.iter();
    messages.filter(|m| m.role == aiden_protocol::ChatRole::User).map(|m| m.content.to_string()).collect()
}

/// A chat that offers to send an answer whose question expired.
pub(crate) fn with_a_late_answer() -> AppHarness {
    let mut app = launched();
    ask(&mut app, "Pick a format", "I went with JSON.");
    run_out(&mut app);
    app.wait_until("the reply ended", |a| a.has_text("I went with JSON.") && a.state().turns.live.is_empty());
    app.click_key(&option_key(0, 0));
    app.click_button("Submit");
    app.wait_until("the offer", offered);
    app
}

#[test]
fn an_answer_after_the_deadline_queues_behind_the_running_reply() {
    let mut app = launched();
    ask(&mut app, "Pick a format", "I went with JSON.");
    // What was picked before the time ran out is still picked after.
    app.click_key(&option_key(0, 1));
    app.provider.hold_completions();
    run_out(&mut app);
    app.click_button("Submit");
    app.wait_until("the offer", |a| offered(a) && a.role("heading", QUESTION).is_none());

    app.fill(COMPOSER_INPUT_KEY, "Something else I was typing");
    app.click_button("Queue follow-up");
    app.wait_until("the answer waits in the queue", |a| a.state().composer_snap.queued.len() == 1);
    let queued = app.state().composer_snap.queued[0].text.clone();
    assert!(queued.starts_with(LATE) && queued.contains("YAML"), "{queued}");
    assert!(!offered(&app), "the offer is settled");
    assert_eq!(app.state().composer.edit.text, "Something else I was typing");

    app.provider.release_completions();
    app.wait_until("the answer was sent after the reply", |a| user_messages(a).iter().any(|text| text.contains(LATE)));
    app.wait_until("both replies ended", |a| a.state().turns.live.is_empty());
}

#[test]
fn an_answer_after_the_reply_ended_is_sent_as_a_follow_up_or_dropped() {
    let mut app = launched();
    ask(&mut app, "Pick a format", "I went with JSON.");
    run_out(&mut app);
    app.wait_until("the reply ended", |a| a.has_text("I went with JSON.") && a.state().turns.live.is_empty());
    assert!(app.role("heading", QUESTION).is_some(), "the card outlives the reply");
    app.click_key(&option_key(0, 0));
    app.click_button("Submit");
    app.wait_until("the offer", offered);
    app.click_button("Send as follow-up");
    app.wait_until("the follow-up", |a| user_messages(a).len() == 2 && a.state().turns.live.is_empty());
    let sent = user_messages(&app).pop().expect("the follow-up");
    assert!(sent.starts_with(LATE) && sent.contains("JSON"), "{sent}");
    assert!(!offered(&app));

    // Discard sends nothing.
    ask(&mut app, "Ask again", "Still JSON.");
    run_out(&mut app);
    app.click_key(&option_key(0, 0));
    app.click_button("Submit");
    app.wait_until("the second offer", offered);
    app.click_button("Discard");
    app.wait_until("the offer closed", |a| !offered(a));

    // Skipping an expired question offers nothing.
    app.wait_until("the second reply ended", |a| a.has_text("Still JSON.") && a.state().turns.live.is_empty());
    ask(&mut app, "And again", "JSON it is.");
    run_out(&mut app);
    app.click_button("Skip");
    app.wait_until("the card closed", |a| a.role("heading", QUESTION).is_none());
    assert!(!offered(&app));
    app.wait_until("the third reply ended", |a| a.has_text("JSON it is.") && a.state().turns.live.is_empty());
    assert_eq!(user_messages(&app).len(), 4, "only the first answer was sent");
}

/// rust-only (renderer/main/chat-pane.tsx:3040, which `sendLateQuestionnaireAnswer` reaches through
/// `handleSend`): a new reply resumes the empty queue that Stop paused.
#[test]
fn a_message_queued_behind_a_late_answer_is_sent_after_a_stop() {
    let mut app = launched();
    ask(&mut app, "Pick a format", "I went with JSON.");
    app.provider.hold_completions();
    run_out(&mut app);
    app.click_key(&option_key(0, 1));
    app.click_button("Submit");
    app.wait_until("the offer", offered);
    app.click_button("Stop generating");
    app.wait_until("the reply stopped", |a| a.state().turns.live.is_empty());
    app.click_button("Send as follow-up");
    app.wait_until("the follow-up runs", |a| !a.state().turns.live.is_empty() && user_messages(a).len() == 2);
    app.fill(COMPOSER_INPUT_KEY, "Then write it down");
    app.press("Enter");
    app.wait_until("the message waits", |a| a.state().composer_snap.queued.len() == 1);
    app.provider.release_completions();
    app.wait_until("the message was sent", |a| {
        user_messages(a).last().is_some_and(|text| text == "Then write it down")
    });
    app.wait_until("the replies ended", |a| a.state().turns.live.is_empty());
}

#[test]
fn leaving_the_chat_drops_its_expired_question() {
    let mut app = launched();
    ask(&mut app, "Pick a format", "I went with JSON.");
    run_out(&mut app);
    app.wait_until("the reply ended", |a| a.has_text("I went with JSON.") && a.state().turns.live.is_empty());
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    app.click_button("Back to app");
    app.wait_until("the chat again", |a| {
        a.state().open_chat_id() == Some(chat.as_str()) && a.has_text("Pick a format")
    });
    assert!(app.role("heading", QUESTION).is_none());
    assert!(app.h.by_key(COMPOSER_INPUT_KEY).is_some(), "the message box is back");
}
