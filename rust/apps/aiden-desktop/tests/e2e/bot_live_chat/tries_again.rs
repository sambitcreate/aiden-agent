//! What a Bot sends again and what it never leaves out, through the app's own chat. Main:
//! `harness-host.ts:55-58` (`retry`), `screenshot-trimming.ts:98-120`.

use aiden_bot_runtime::bot_session_service::{BotInputAttachment, BotSendInput};
use aiden_e2e::{AppHarness, CutOffEnd, CutOffPart, Options};
use aiden_json::json;

use super::completion_bodies;
use super::outside_content::{ask, call, create_bot, launch, open};
use super::pause_and_stop::{on_app, running};

const BOT: &str = "bot-steady";

fn asked(app: &AppHarness, question: &str) -> usize {
    completion_bodies(app).iter().filter(|body| body.contains(question)).count()
}

/// rust-only: a model that fails twice is asked a third time. The note is saved once, nobody hears of the
/// failures, and what will not pass is the answer at once
#[test]
fn a_bot_whose_model_fails_twice_still_answers() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    app.provider.fail_completions("I like tea.", 2, 502).expect("scripted failures");
    let add = json!({ "target": "memory", "operations": [{ "action": "add", "content": "Likes tea." }] });
    let answers = ask(&mut app, "I like tea.", vec![call("bot_memory", add)]);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(asked(&app, "I like tea."), 4, "two failures, the call and the answer");
    assert!(!app.has_text_containing("Bad Gateway") && !app.has_text_containing("Try again"));

    app.provider.fail_completions("And milk?", 9, 401).expect("scripted refusals");
    app.fill("bcp-composer", "And milk?");
    app.press("Enter");
    app.wait_until("the refusal", |a| asked(a, "And milk?") == 1 && !a.state().bots_ui.chat_pane.is_running());
    assert!(!app.try_wait_until(2_500, &|a| asked(a, "And milk?") > 1), "a refused key is not tried again");
}

/// rust-only: a reply whose connection breaks after the first words is asked for again. Those words stay in
/// the chat, as in main (pi-durable's `appendAssistant` before a retry)
#[test]
fn a_bot_whose_connection_breaks_still_answers() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let part = |text: &str, end| CutOffPart { text: text.to_owned(), end };
    let parts = [part("Half an", CutOffEnd::Break), part("The whole answer.", CutOffEnd::Stop)];
    app.provider.cut_off_completions("Tell me.", &parts).expect("scripted break");
    app.fill("bcp-composer", "Tell me.");
    app.press("Enter");
    app.wait_until("the answer", |a| a.has_text_containing("The whole answer.") && !running(a, BOT));
    assert_eq!(asked(&app, "Tell me."), 2);
    assert!(!app.has_text_containing("Connection lost"));
    assert!(completion_bodies(&app).iter().all(|body| !body.contains("Half an")), "the same request goes again");
}

/// rust-only: Stop ends the wait before the next try, and nothing more goes to the model
#[test]
fn stop_ends_the_wait_for_another_try() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    app.provider.fail_completions("Are you there?", 9, 503).expect("scripted failures");
    app.fill("bcp-composer", "Are you there?");
    app.press("Enter");
    app.wait_until("the first try", |a| asked(a, "Are you there?") == 1 && a.button("Stop generating").is_some());
    app.click_button("Stop generating");
    app.wait_until("the turn to end", |a| !running(a, BOT) && !a.state().bots_ui.chat_pane.is_running());
    assert!(!app.try_wait_until(2_500, &|a| asked(a, "Are you there?") > 1), "a stopped turn asked again");
}

/// rust-only: of four pictures from before and five new ones, all five new ones reach the model (main
/// sends three of them, see ELECTRON-DEFECTS.md)
#[test]
fn every_picture_of_a_new_message_reaches_the_model() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let picture = |index: u8| format!("iVBORw0KGgo{}", format!("{index}").repeat(9));
    for (text, pictures) in [("The old ones.", 0..4), ("The new ones.", 4..9)] {
        let mut input = BotSendInput::new(text);
        input.attachments = pictures
            .map(|index| BotInputAttachment { mime_type: "image/png".to_owned(), data: picture(index) })
            .collect();
        let sessions = sessions.clone();
        on_app(&app, async move { sessions.send(BOT, input).await }).expect("send the pictures");
        app.wait_until("the reply", |a| asked(a, text) >= 1 && !running(a, BOT));
    }
    let bodies = completion_bodies(&app);
    let sent = bodies.iter().rfind(|body| body.contains("The new ones.")).expect("the request");
    for index in 0..9 {
        assert_eq!(sent.contains(&picture(index)), index >= 4, "picture {index}");
    }
}
