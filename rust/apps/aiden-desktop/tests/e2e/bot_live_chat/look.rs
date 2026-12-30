//! rust-only: the look of a Bot's chat beside the Electron app's. Each state comes from the same
//! answers that `rust/tools/reference-shots` mounts the Electron app with
//! (`rust/parity/fixtures/bot-chat/stories`), so the two pictures show the same words. With
//! `AIDEN_SNAP_DIR` set, every state is drawn light and dark for a person to compare.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use aiden_bot_runtime::bot_approvals::BotApprovalRequest;
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::approvals::BotApprovalPrompt;
use aiden_feature_bots_pages::chat_pane::{BotActiveRoutine, BotChatAttachment, BotLiveSnapshot};
use aiden_feature_bots_pages::remote_bot_session::{BotPlanView, RemoteBotHandoff};
use serde::de::DeserializeOwned;
use serde_json::Value;

const BOT: &str = "bot-planner";

fn story(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../parity/fixtures/bot-chat/stories")
        .join(format!("bot-chat-{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).expect("the story's answers")).expect("valid answers")
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}: {value}"))
}

/// The conversation the Electron app is given, as this app's chat holds it.
fn snapshot(story: &Value) -> BotLiveSnapshot {
    let wire = &story["channels"]["bots:live:subscribe"];
    let some = |key: &str| Some(&wire[key]).filter(|value| !value.is_null());
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let handoff = some("handoff").map(|card| RemoteBotHandoff {
        origin: card["origin"].as_str().map(str::to_owned),
        target: card["target"].as_str().map(str::to_owned),
        ..RemoteBotHandoff::from_wire(card).expect("a hand-off")
    });
    let plan = some("plan").map(|plan| BotPlanView {
        plan_id: text(&plan["planId"]),
        bot_id: text(&plan["botId"]),
        status: text(&plan["status"]),
        title: text(&plan["title"]),
        why: text(&plan["why"]),
        steps: read(&plan["steps"]),
        items: plan["items"].as_array().unwrap().iter().map(|item| (text(&item["id"]), read(item))).collect(),
        revision: 1,
        expires_at: None,
        from: None,
    });
    let routines = wire["activeRoutines"].as_array().unwrap().iter().map(|routine| BotActiveRoutine {
        routine_id: text(&routine["routineId"]),
        name: text(&routine["name"]),
        submission_id: text(&routine["submissionId"]),
        started_at: routine["startedAt"].as_i64().unwrap(),
    });
    BotLiveSnapshot {
        seq: 9_000,
        entries: read(&wire["entries"]),
        partial: wire["partial"].as_str().map(str::to_owned),
        state: read(&wire["state"]),
        question: some("question").map(read),
        handoff,
        access_request: some("accessRequest").map(read),
        plan,
        activity: some("activity").map(read),
        queued: read(&wire["queued"]),
        active_routines: routines.collect(),
        ..BotLiveSnapshot::empty(BOT)
    }
}

/// The app with two Bots, at Planner's chat.
fn opened() -> AppHarness {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let service = app.state().services.bots.runtime.app_service.clone();
    service.initialize().expect("the Bot service");
    for (id, name, what) in [(BOT, "Planner", "Plans meals"), ("bot-inbox", "Inbox Helper", "Reads mail")] {
        let input = CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot: BotCreateInput::new(name, what).description(what),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        };
        service.create_bot(input).expect("the Bot is made");
    }
    app.click_role("button", "Bots");
    app.wait_until("Planner's row", |a| a.starting_with("button", "Planner").is_some());
    app.click_starting("button", "Planner");
    app.wait_until("Planner's chat", |a| a.h.by_key("bcp-composer").is_some());
    app.advance_clock(60_000);
    app
}

/// Puts the chat in a story's state. A tool call that waits for the person is asked for through the
/// app's own registry; the answer ends it.
fn show(app: &mut AppHarness, name: &str) {
    let story = story(name);
    let asked: Vec<BotApprovalPrompt> = read(&story["channels"]["bots:pendingApprovals"]);
    app.h.update(|s, _| {
        let pane = &mut s.bots_ui.chat_pane;
        pane.live_failed = None;
        pane.message_menu = None;
        pane.on_snapshot(snapshot(&story));
        s.sync();
    });
    let approvals = Arc::clone(&app.state().services.bots.runtime.approvals);
    let worker = app.state().services.background.as_ref().expect("the app's worker").runtime.handle().clone();
    for prompt in &asked {
        let request = BotApprovalRequest::new(
            &prompt.bot_id,
            &prompt.wait_id,
            &prompt.tool_call_id,
            &prompt.tool_name,
            &prompt.summary,
            "fp-story",
        );
        let approvals = Arc::clone(&approvals);
        worker.spawn(async move { approvals.request(request).await });
    }
    if !asked.is_empty() {
        app.wait_until("the approval card", |a| a.h.by_key("bcp-approval-card").is_some());
    }
    app.h.settle();
}

/// Answers what [`show`] asked for, so the next state starts without it.
fn answer_approvals(app: &mut AppHarness) {
    let approvals = Arc::clone(&app.state().services.bots.runtime.approvals);
    for waiting in approvals.pending(Some(BOT)) {
        approvals.decide(&waiting.wait_id, "deny", None, None);
    }
    app.wait_until("no approval card", |a| a.h.by_key("bcp-approval-card").is_none());
}

/// Draws the window light and dark, when the pictures are asked for.
fn pictures(app: &mut AppHarness, stem: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    for (mode, look) in [(aiden_theme::AppearanceMode::Dark, "dark"), (aiden_theme::AppearanceMode::Light, "light")] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
        });
        app.h.settle();
        app.h.snap_to(Path::new(&dir).join(format!("{stem}-{look}.png"))).expect("the picture");
    }
}

fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("{key} is on the page")).info.rect
}

/// `SafeMessageBubble` (`message-bubble.tsx:106`) and `.chat-content-column`: an own message ends at
/// the right of a centred column, the Bot's reply starts at its left, and the message box is as wide
/// as the column. A message's ••• waits for the pointer, and its menu copies and quotes.
#[test]
fn an_own_message_stands_right_and_the_reply_left_in_a_centred_column() {
    let mut app = opened();
    app.resize((1280.0, 900.0));
    show(&mut app, "conversation");
    let (page, composer) = (rect(&app, "bot-chat-pane"), rect(&app, "bcp-composer-card"));
    let middle = |rect: [f32; 4]| rect[0] + rect[2] / 2.0;
    assert!((middle(page) - middle(composer)).abs() <= 1.0, "{page:?} {composer:?}");
    assert!((composer[2] - 640.0).abs() <= 1.0, "{composer:?}");
    let (own, reply) = (rect(&app, "bcp-message-u1"), rect(&app, "bcp-message-a2"));
    let bubble = rect(&app, "bcp-message-text-u1");
    assert!((own[0] + own[2] - composer[0] - composer[2]).abs() <= 1.0, "{own:?} {composer:?}");
    // The bubble's own padding stands between its words and the column's end.
    assert!((bubble[0] + bubble[2] + 16.0 - composer[0] - composer[2]).abs() <= 1.0, "{bubble:?} {composer:?}");
    assert!((reply[0] - composer[0]).abs() <= 1.0, "{reply:?} {composer:?}");

    app.click_key("bcp-message-actions-u1");
    app.click_key("bcp-message-reply-u1");
    let draft = app.state().bots_ui.chat_pane.draft.clone();
    assert!(draft.starts_with("> Plan dinners"), "{draft}");
    assert!(app.h.by_key("bcp-message-reply-u1").is_none(), "an answer closes the menu");
}

/// `ScrollToBottomButton`: away from its end the chat offers the way back, which goes when taken.
#[test]
fn a_chat_scrolled_up_offers_the_way_back_to_its_end() {
    let mut app = opened();
    app.resize((1280.0, 600.0));
    show(&mut app, "scrolled");
    assert!(app.h.by_key("bcp-scroll-to-bottom").is_none(), "a chat opens at its end");
    app.h.wheel("bcp-transcript", 2_000.0);
    app.wait_until("the way back", |a| a.h.by_key("bcp-scroll-to-bottom").is_some());
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        // `pictures` settles the window, which takes a chat back to its end.
        app.h.snap_to(Path::new(&dir).join("scrolled-up-light.png")).expect("the picture");
    }
    app.click_key("bcp-scroll-to-bottom");
    app.wait_until("the end of the chat", |a| a.h.by_key("bcp-scroll-to-bottom").is_none());
}

/// Every state of the chat draws without a panic and keeps its composer or its one way on.
#[test]
fn a_bots_chat_in_every_state_beside_the_electron_apps() {
    let mut app = opened();
    app.resize((1280.0, 900.0));
    for name in [
        "conversation",
        "empty",
        "events",
        "scrolled",
        "working",
        "streaming",
        "question",
        "handoff",
        "sign-in",
        "access",
        "plan",
        "plan-active",
        "interrupted",
        "model-error",
        "paused",
        "needs-model",
    ] {
        show(&mut app, name);
        if name != "needs-model" {
            let foot = rect(&app, "needs-you-footer");
            assert!(foot[2] <= 640.5, "{name}: the foot of the chat is one column wide: {foot:?}");
        }
        if name == "working" {
            // A follow-up may have a file and be spoken while the Bot answers (`composer.tsx:4534`).
            assert!(app.h.by_key("bcp-attach").is_some() && app.h.by_key("bcp-voice").is_some());
        }
        pictures(&mut app, name);
    }
    app.h.update(|s, _| {
        s.bots_ui.chat_pane.snapshot = None;
        s.sync();
    });
    app.h.settle();
    pictures(&mut app, "loading");
    app.h.update(|s, _| {
        s.bots_ui.chat_pane.on_live_failed("The chat is locked");
        s.sync();
    });
    app.h.settle();
    pictures(&mut app, "open-failed");
    show(&mut app, "conversation");
    assert!(app.h.hover("bcp-message-u1"));
    app.h.settle();
    pictures(&mut app, "hover");
    app.click_key("bcp-message-actions-u1");
    pictures(&mut app, "menu");
    app.press("Escape");
    let picked = &story("attachments")["channels"]["attachments:pickAndRead"]["attachments"];
    let staged = picked.as_array().unwrap().iter().map(|file| BotChatAttachment {
        id: file["id"].as_str().unwrap().to_owned(),
        name: file["name"].as_str().unwrap().to_owned(),
        mime_type: file["mimeType"].as_str().unwrap().to_owned(),
        path: None,
        data: file["data"].as_str().or(file["text"].as_str()).map(str::to_owned),
    });
    let staged: Vec<_> = staged.collect();
    app.h.update(|s, _| {
        s.bots_ui.chat_pane.attached_photos = staged.len();
        s.bots_ui.chat_pane.attachments = staged;
        s.sync();
    });
    app.h.settle();
    assert!(app.role("img", "fridge.png").is_some(), "an attached picture shows itself");
    assert!(app.role("img", "pantry.md").is_none());
    let (chip, words) = (rect(&app, "bcp-attachment-at1"), rect(&app, "bcp-composer"));
    assert!(chip[1] + chip[3] <= words[1], "the files stand over the words: {chip:?} {words:?}");
    pictures(&mut app, "attachments");
    app.click_button("Remove fridge.png");
    app.click_button("Remove pantry.md");
    app.press("mod+f");
    app.type_text("list");
    let found = app.h.by_key("chat-find-status").and_then(|status| status.name().map(str::to_owned));
    assert_eq!(found.as_deref(), Some("1 of 4"), "the Bot's replies are looked through too");
    let painted = app.h.elements().into_iter().filter(|element| element.role == "mark").count();
    assert_eq!(painted, 4, "and every match is painted");
    pictures(&mut app, "find");
    app.press("Escape");
    app.resize((620.0, 800.0));
    for name in ["conversation", "working", "handoff"] {
        show(&mut app, name);
        pictures(&mut app, &format!("{name}-narrow"));
    }
    // An app of its own, as the answered card leaves its line in the chat.
    let mut app = opened();
    app.resize((1280.0, 900.0));
    show(&mut app, "approval");
    pictures(&mut app, "approval");
    answer_approvals(&mut app);
}

/// `SafeMessageBubble` (`message-bubble.tsx:106`): in a Bot's reply a link has its menu, where it
/// was right-clicked, and a code block its Copy.
#[test]
fn a_reply_s_link_has_its_menu_and_its_code_a_copy() {
    let mut app = opened();
    app.resize((1280.0, 900.0));
    let mut story = story("conversation");
    let entries = story["channels"]["bots:live:subscribe"]["entries"].as_array_mut().unwrap();
    let reply = entries.iter_mut().find(|entry| entry["id"] == "a2").unwrap();
    reply["text"] = "Read [the soup page](https://example.test/soup).\n\n```sh\nboil water\n```".into();
    app.h.update(|s, _| {
        s.bots_ui.chat_pane.on_snapshot(snapshot(&story));
        s.sync();
    });
    app.wait_until("the link", |a| a.role("link", "the soup page").is_some());
    let [x, y, w, h] = app.role("link", "the soup page").unwrap().info.rect;
    let at = (x + w / 2.0, y + h / 2.0);
    app.h.rt.secondary_down(at.0, at.1);
    app.h.rt.secondary_up(at.0, at.1);
    app.h.rt.frame(0.0);
    app.wait_until("the link's menu", |a| a.role("menuitem", "Copy link").is_some());
    let menu = rect(&app, aiden_feature_transcript::link_open::LINK_CONTEXT_MENU_KEY);
    assert!((menu[0] - at.0).abs() <= 8.0 && (menu[1] - at.1).abs() <= 24.0, "{menu:?} at {at:?}");
    app.press("Escape");
    app.wait_until("no menu", |a| a.role("menuitem", "Copy link").is_none());
    app.click_button("Copy code");
    app.wait_until("the copied code", |a| {
        a.state().transcript_ui.copied.as_ref().is_some_and(|(key, _)| key.ends_with("#code-0"))
    });
}
