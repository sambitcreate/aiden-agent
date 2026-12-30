//! Cases of `renderer/main/chat-transition.test.tsx` that main added in #1161; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.
//!
//! Stopping a reply before it showed anything gives the prompt back to the composer. The held fake
//! provider keeps the run silent, so each case stops a real run with nothing to show.
//!
//! The race of typing while `chats:takeBackUserMessage` is on its way has no Rust shape: the
//! window takes the prompt out and fills the composer in one step.

use std::time::Duration;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_feature_composer::SubmittedDraft;
use aiden_generation_core::contracts::{AgentCommand, GenerationOwner, GenerationOwnerKind};
use aiden_json::Value;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::browser_element_grab::{GrabbedElementContextV1, GrabbedElementsParseMode, parse_grabbed_elements};
use aiden_slash::catalog::SkillInvocationV1;
use aiden_slash::core::SelectedSkillInvocation;

const STOP: &str = "Stop generating";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
/// [`PNG`], decoded: a send checks an image's stated size.
const PNG_BYTES: f64 = 70.0;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// Waits until the chat's reply runs and its silent request is out. Returns the chat.
fn running(app: &mut AppHarness) -> String {
    app.wait_until("the running reply", |a| {
        a.button(STOP).is_some() && a.provider.requests().iter().any(|r| r.url.ends_with("/chat/completions"))
    });
    app.state().composer_chat_id()
}

fn stop(app: &mut AppHarness, chat: &str) {
    app.click_button(STOP);
    settled(app, chat);
}

fn settled(app: &mut AppHarness, chat: &str) {
    app.wait_until("the stop to settle", |a| !a.state().turns.live.contains_key(chat));
    app.pump();
}

fn messages(app: &AppHarness, chat: &str) -> Vec<Value> {
    let saved = app.state().services.chats.get(chat).expect("the store reads").expect("the chat");
    saved.get("messages").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn roles(app: &AppHarness, chat: &str) -> Vec<String> {
    let role = |message: &Value| message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
    messages(app, chat).iter().map(role).collect()
}

fn title(app: &AppHarness, chat: &str) -> Option<String> {
    let meta = app.state().services.chats.get_meta(chat).expect("the store reads").expect("the chat");
    meta.get("title").and_then(Value::as_str).map(str::to_owned)
}

fn draft(app: &AppHarness) -> &str {
    &app.state().composer.edit.text
}

/// rust-only: #1161: ChatPane early Stop opts in to take-back, pops the submitted prompt, restores it, and flushes localStorage
///
/// The Rune port keeps drafts in memory only, so there is no storage to flush.
#[test]
fn early_stop_takes_the_prompt_out_of_the_chat_and_back_into_the_composer() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    app.send("Explain quantum tunneling");
    let chat = running(&mut app);
    assert_eq!(draft(&app), "");

    stop(&mut app, &chat);
    assert_eq!(draft(&app), "Explain quantum tunneling");
    assert_eq!(roles(&app, &chat), Vec::<String>::new());
    assert_eq!(title(&app, &chat).as_deref(), Some("New agent"));
    assert!(app.state().transcript.messages.is_empty(), "the transcript still shows the prompt");
    assert!(!app.state().turns.turn_errors.contains_key(&chat));
    assert!(app.h.focused().is_some_and(|path| path.ends_with(COMPOSER_INPUT_KEY)), "{:?}", app.h.focused());

    // The prompt is an ordinary draft again.
    app.provider.release_completions();
    app.press("Enter");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert_eq!(roles(&app, &chat), ["user", "assistant"]);
}

/// rust-only: #1161: ChatPane Stop after a committed steer does not arm take-back or pop the steer
#[test]
fn stop_after_a_committed_steer_takes_nothing_back() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    app.send("Original prompt");
    let chat = running(&mut app);
    app.fill(COMPOSER_INPUT_KEY, "Focus on performance");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the steer is saved", |a| roles(a, &chat).len() == 2);
    assert_eq!(draft(&app), "");

    stop(&mut app, &chat);
    let users: Vec<Value> = messages(&app, &chat)
        .into_iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|message| message.get("content").cloned())
        .collect();
    assert_eq!(users, [Value::from("Original prompt"), Value::from("Focus on performance")]);
    assert_eq!(draft(&app), "");
}

/// rust-only: #1161: ChatPane typing before Stop omits takeBackOnEmpty and typing before chat:done skips take-back
#[test]
fn typing_before_stop_or_before_the_reply_settles_keeps_the_prompt_in_the_chat() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    app.send("First question");
    let chat = running(&mut app);
    app.fill(COMPOSER_INPUT_KEY, "Already typing next draft");
    stop(&mut app, &chat);
    assert_eq!(draft(&app), "Already typing next draft");
    assert_eq!(roles(&app, &chat), ["user", "assistant"], "an ordinary Stop keeps its stopped reply");

    // Typed after Stop, before the run says it is over.
    app.fill(COMPOSER_INPUT_KEY, "");
    app.send("Second question");
    app.wait_until("the second reply", |a| a.state().turns.live.contains_key(&chat));
    app.h.update(|s, _| {
        s.stop();
        s.composer.edit = rune::TextEdit::new("New prompt typed while stopping");
    });
    settled(&mut app, &chat);
    assert_eq!(draft(&app), "New prompt typed while stopping");
    assert_eq!(roles(&app, &chat), ["user", "assistant", "user"]);
}

fn grabbed() -> GrabbedElementContextV1 {
    let element = aiden_json::json!([{
        "version": 1,
        "id": "hero",
        "label": "Hero",
        "framework": "react",
        "componentName": "Hero",
        "tagName": "section",
        "selector": "section.hero",
        "htmlSnippet": "<section class=\"hero\"><h1>Hero</h1></section>",
        "boundingBox": { "x": 10, "y": 20, "width": 640, "height": 240 },
        "pageUrl": "http://localhost:3000/",
        "capturedAt": 1_700_000_000_000_i64,
    }]);
    parse_grabbed_elements(Some(&element), GrabbedElementsParseMode::Stored).unwrap().unwrap().remove(0)
}

fn attachment(id: &str, name: &str, kind: AttachmentKind, body: &str) -> Attachment {
    let image = kind == AttachmentKind::Image;
    Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: if image { "image/png" } else { "text/plain" }.to_owned(),
        kind,
        size: if image { PNG_BYTES } else { body.len() as f64 },
        data: image.then(|| body.to_owned()),
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: (!image).then(|| body.into()),
        extra: Default::default(),
    }
}

/// Saves a skill and picks it in the open workspace.
fn skill(app: &mut AppHarness) -> SelectedSkillInvocation {
    let saved = aiden_json::json!({
        "id": "early-stop-review",
        "name": "Early stop review",
        "description": "Reviews the supplied code.",
        "instructions": "Review the supplied code.",
        "enabled": true,
    });
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(s, &saved).expect("the skill saves");
        s.sync();
    });
    app.pump();
    let workspace_id = app.state().composer_snap.active_workspace_id.clone().expect("a workspace");
    let skills = app.state().services.skills.as_ref().expect("skills");
    let catalog = skills.catalog(&workspace_id).expect("the catalog");
    let entry = catalog.into_iter().find(|entry| entry.name == "Early stop review").expect("the saved skill");
    SelectedSkillInvocation {
        workspace_id,
        invocation: SkillInvocationV1 {
            invocation_id: entry.invocation_id,
            display_name: entry.name,
            source: entry.source.as_str(),
        },
    }
}

/// rust-only: `composer-restore-unsent.test.tsx`'s image case, through a real early Stop
#[test]
fn an_image_and_a_grabbed_element_come_back_with_their_prompt() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    let image = attachment("shot", "shot.png", AttachmentKind::Image, PNG);
    let draft = SubmittedDraft {
        attachments: vec![image],
        grabbed_elements: vec![grabbed()],
        ..SubmittedDraft::text_only("Look at this")
    };
    app.h.update(|s, _| s.send_draft(draft).expect("sent"));
    app.pump();
    let chat = running(&mut app);

    stop(&mut app, &chat);
    let composer = &app.state().composer;
    assert_eq!(composer.edit.text, "Look at this");
    let [image] = composer.attachments.as_slice() else { panic!("{:?}", composer.attachments) };
    assert_eq!((image.name.as_str(), image.data.as_deref()), ("shot.png", Some(PNG)));
    assert_eq!(composer.grabbed_elements.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["hero"]);
    assert_eq!(roles(&app, &chat), Vec::<String>::new());
}

/// rust-only: `composer-restore-unsent.test.tsx`'s skill chip and voice source, through a real
/// early Stop. A restored voice message sent again word for word is still
/// a voice message, and an edited one is not.
#[test]
fn a_skill_chip_and_a_voice_source_come_back_with_their_prompt() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    let chosen = skill(&mut app);
    let sent = chosen.clone();
    app.h.update(|s, _| s.send_message_with_skill("Use it here", Vec::new(), Some(sent)).expect("sent"));
    app.pump();
    let chat = running(&mut app);
    stop(&mut app, &chat);
    assert_eq!(draft(&app), "Use it here");
    assert_eq!(app.state().composer.skill_selection.selected, Some(chosen));

    let source = |app: &AppHarness| messages(app, &chat).last().and_then(|m| m.get("inputSource").cloned());
    for (resent, expected) in [("Said aloud", Some(Value::from("voice"))), ("Said aloud, then edited", None)] {
        app.h.update(|s, _| {
            s.composer.skill_selection.selected = None;
            s.composer.edit = rune::TextEdit::new("");
            s.turns.next_input_source = Some("voice".to_owned());
            s.send_message("Said aloud").expect("sent");
        });
        app.pump();
        assert_eq!(source(&app), Some(Value::from("voice")));
        app.wait_until("Stop", |a| a.button(STOP).is_some());
        stop(&mut app, &chat);
        assert_eq!(draft(&app), "Said aloud");
        app.fill(COMPOSER_INPUT_KEY, resent);
        app.press("Enter");
        app.wait_until("sent again", |a| a.state().turns.live.contains_key(&chat));
        assert_eq!(source(&app), expected, "{resent}");
        stop(&mut app, &chat);
    }
}

/// rust-only: what cannot return whole, or has no composer waiting for it, stays in the chat
#[test]
fn design_context_goal_objectives_and_left_chats_keep_their_prompt() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    let comments = attachment("comments", "Design comments.txt", AttachmentKind::Text, "1. Calmer");
    app.h.update(|s, _| s.send_message_with("Apply these", vec![comments]).expect("sent"));
    app.pump();
    let chat = running(&mut app);
    stop(&mut app, &chat);
    assert_eq!((draft(&app), roles(&app, &chat).len()), ("", 2), "design comments cannot return to the canvas");

    app.click_button("New Agent");
    app.wait_until("a draft", |a| a.state().open_chat_id().is_none());
    app.send("/goal Make every test pass");
    let goal = running(&mut app);
    stop(&mut app, &goal);
    assert_eq!((draft(&app), roles(&app, &goal).first().map(String::as_str)), ("", Some("user")));

    // Stop, then away before the run ends: the prompt stays there without a reply, and the draft
    // that opened instead stays empty.
    app.click_button("New Agent");
    app.wait_until("a draft", |a| a.state().open_chat_id().is_none());
    app.send("Left behind");
    let left = running(&mut app);
    app.h.update(|s, _| {
        s.stop();
        s.new_chat(None);
    });
    settled(&mut app, &left);
    assert_ne!(app.state().composer_chat_id(), left);
    assert_eq!((draft(&app), roles(&app, &left)), ("", vec!["user".to_owned()]));
}

/// rust-only: a start that failed for a reason of its own says so, even with Stop pressed before
/// its answer was read
#[test]
fn a_failed_start_shows_its_error_under_an_early_stop() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.providers.selection.provider_id = "removed-provider".to_owned();
        s.send_message("Explain quantum tunneling").expect("sent");
        // A Stop that comes before the failure is a stopped turn (llm-client.ts:6992-7009), so wait
        // until the start was read, and then until it has ended.
        let background = s.services.background.as_ref().expect("the reply service");
        let (read, is_read) = std::sync::mpsc::channel();
        background.commands.send(AgentCommand::SetThinkingLevel {
            chat_id: "another-chat".to_owned(),
            level: None,
            owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "test".to_owned() },
            reply: Box::new(move |_| {
                read.send(()).ok();
            }),
        });
        is_read.recv_timeout(Duration::from_secs(10)).expect("the start is read");
        let service = background.service.clone();
        let ended = async move {
            while service.has_unsettled_runs() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let ended = background.runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), ended).await });
        ended.expect("the start ends");
        s.stop();
        // Asked here: the frame that ends this update may already read the failure.
        assert!(s.turns.live.contains_key(&s.composer_chat_id()), "the failure was read before the Stop");
    });
    let chat = app.state().composer_chat_id();
    settled(&mut app, &chat);

    let error = app.state().turns.turn_errors.get(&chat).cloned();
    assert_eq!(error.as_deref(), Some("The response could not start. Try again."));
    assert!(app.has_text_containing("The response could not start. Try again."), "the chat shows no error");
    assert_eq!((draft(&app), roles(&app, &chat)), ("", vec!["user".to_owned(), "assistant".to_owned()]));
    let reply = messages(&app, &chat).pop().unwrap();
    assert_eq!(reply.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
}

/// rust-only: a queued follow-up is the person's prompt too, and a second Stop changes nothing
#[test]
fn a_delivered_queued_follow_up_comes_back_too() {
    let mut app = launched();
    app.provider.hold_completions_silently();
    app.send("First");
    let chat = running(&mut app);
    app.fill(COMPOSER_INPUT_KEY, "Queued next");
    app.press("Enter");
    app.wait_until("the queued row", |a| !a.state().composer_snap.queued.is_empty());
    stop(&mut app, &chat);
    assert_eq!((draft(&app), roles(&app, &chat).len()), ("First", 0), "the queue waits, paused");

    app.fill(COMPOSER_INPUT_KEY, "");
    app.h.update(|s, _| {
        let chat = s.composer_chat_id();
        aiden_desktop::turns::queue::resume(s, &chat);
    });
    app.wait_until("the follow-up runs", |a| a.state().turns.live.contains_key(&chat));
    app.h.update(|s, _| {
        s.stop();
        s.stop();
    });
    settled(&mut app, &chat);
    assert_eq!((draft(&app), roles(&app, &chat).len()), ("Queued next", 0));
}
