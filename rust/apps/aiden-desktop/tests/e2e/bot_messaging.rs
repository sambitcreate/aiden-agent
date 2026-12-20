//! port-of: tests/e2e/bot-messaging.spec.ts
//!
//! Bot messages name their sender and saved replies stay visible without starting a turn. Writes
//! real durable Bot-to-Bot transcript entries (`aiden.bot-message-input`, `pi.assistant`, and
//! `aiden.bot-message-status`) into Planner's SQLite conversation through `DesktopBots`
//! (`services.bots.runtime.sessions`), then opens Planner through the real `Bots` navigation so
//! `SessionBotLiveProjection` -> `BotLiveFeed` -> `bots::live::poll` projects and delivers the
//! snapshot into the mounted `/bots/<id>` chat pane without injecting a `BotLiveSnapshot`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::path::Path;

use aiden_bot_runtime::bot_input_entry::BOT_MESSAGE_INPUT_KIND;
use aiden_bot_runtime::durable_harness::ASSISTANT_ENTRY_KIND;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::messages::framing::{bot_message_input_text, bot_reply_input_text};
use aiden_bots::types::BotCreateInput;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost as _;
use aiden_shared::bots::messages::BOT_MESSAGE_STATUS_ENTRY_KIND;
use aiden_theme::{AppearanceMode, ReduceMotionPref, Scheme};
use serde_json::json;

const BOT_PLANNER: &str = "bot-planner";
const BOT_JESTER: &str = "bot-jester";
const BOT_COS: &str = "bot-cos";
const DEADLINE_MS: u64 = 1_800_000_000_000;

fn seed_bot(app: &AppHarness, id: &str, name: &str, description: Option<&str>) {
    let mut input = BotCreateInput::new(name, "Plan trips.");
    if let Some(description) = description {
        input = input.description(description);
    }
    app.state()
        .services
        .bots
        .runtime
        .bot_store
        .create_with_id(id, &input)
        .unwrap_or_else(|e| panic!("seed Bot {id}: {e}"));
}

fn texts_under(app: &AppHarness, path: &str) -> Vec<String> {
    let prefix = format!("{path}/");
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && (e.path == path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.text)
        .collect()
}

fn set_appearance_mode(app: &mut AppHarness, mode: AppearanceMode) {
    app.h.update(|s, _| {
        let mut next = s.appearance.clone();
        next.mode = mode;
        next.reduce_motion = ReduceMotionPref::On;
        s.preview_appearance(&next);
        s.sync();
    });
    app.pump();
}

/// The Rune layout equivalent of `document.documentElement.scrollWidth <= window.innerWidth`:
/// every laid-out, visible chat element stays inside the window width.
fn assert_no_horizontal_overflow(app: &AppHarness, width: f32) {
    let mut offenders = Vec::new();
    for e in app.h.elements() {
        if e.inert || e.exiting || e.rect[2] <= 0.0 {
            continue;
        }
        let key = e.key.clone().unwrap_or_else(|| e.path.clone());
        if !(key.contains("bcp-") || key.contains("bot-chat-pane")) {
            continue;
        }
        let right = e.rect[0] + e.rect[2];
        if e.rect[0] < -1.0 || right > width + 2.0 {
            offenders.push(format!("{key}: rect={:?}", e.rect));
        }
    }
    assert!(offenders.is_empty(), "chat overflows viewport width {width}: {offenders:?}");
}

fn snap_if_requested(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    let path = Path::new(&dir).join(format!("{name}.png"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    app.h.settle();
    drop(app.h.snap_to(path));
}

fn open_planner_via_ui(app: &mut AppHarness) {
    if app.button("Show sidebar").is_some() {
        app.click_button("Show sidebar");
        app.wait_until("sidebar opens", |a| a.button("Bots").is_some());
    }
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation opens", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Planner");
    app.wait_until("Planner chat opens and projects saved Bot messages", |a| {
        a.state().bots_ui.active_bot_id.as_deref() == Some(BOT_PLANNER) && a.has_text("Saved answer while paused")
    });
}

fn seed_saved_bot_messages(app: &AppHarness, rt: &tokio::runtime::Runtime) {
    let runtime = &app.state().services.bots.runtime;
    runtime.app_service.initialize().expect("Bot application initializes");
    let sessions = runtime.sessions.clone();

    rt.block_on(async move {
        let conversation = sessions.conversation(BOT_PLANNER).await.expect("open Planner durable conversation");

        // 1. Incoming Bot request from Jester.
        conversation
            .append_entry(
                BOT_MESSAGE_INPUT_KIND,
                Some(json!({
                    "kind": "request",
                    "deliveryId": "asked",
                    "botId": BOT_JESTER,
                    "botName": "Jester",
                    "text": "Could you check the plan?",
                    "deadline": DEADLINE_MS,
                })),
                vec![json!({
                    "role": "user",
                    "content": [{ "type": "text", "text": bot_message_input_text("Jester", 1, "Could you check the plan?") }],
                    "timestamp": 1000,
                })],
            )
            .expect("append Jester request");

        // 2. Planner's saved assistant reply.
        conversation
            .append_entry(
                ASSISTANT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "I checked it." }],
                    "stopReason": "stop",
                    "timestamp": 1001,
                })],
            )
            .expect("append Planner answer");

        // 3. Incoming Bot reply from COS.
        conversation
            .append_entry(
                BOT_MESSAGE_INPUT_KIND,
                Some(json!({
                    "kind": "reply",
                    "deliveryId": "reply",
                    "botId": BOT_COS,
                    "botName": "COS",
                    "text": "The appointments are ready.",
                    "deadline": DEADLINE_MS,
                })),
                vec![json!({
                    "role": "user",
                    "content": [{ "type": "text", "text": bot_reply_input_text("COS", "The appointments are ready.") }],
                    "timestamp": 1002,
                })],
            )
            .expect("append COS reply");

        // 4. Waiting-approval status from COS written through BotSessionService::append_entry.
        let waiting_appended = sessions
            .append_entry(
                BOT_PLANNER,
                BOT_MESSAGE_STATUS_ENTRY_KIND,
                Some(json!({
                    "deliveryId": "waiting",
                    "botId": BOT_COS,
                    "botName": "COS",
                    "outcome": "waiting_approval",
                    "waitId": "events",
                    "summary": "Create 3 events",
                })),
                Some("waiting"),
            )
            .await
            .expect("append waiting_approval status");
        assert!(waiting_appended, "first waiting_approval effect writes once");

        // 5. Replied-while-paused status from COS, plus idempotent dedup check.
        let saved_data = json!({
            "deliveryId": "saved",
            "botId": BOT_COS,
            "botName": "COS",
            "outcome": "replied_while_paused",
            "text": "Saved answer while paused",
        });
        let saved_first = sessions
            .append_entry(BOT_PLANNER, BOT_MESSAGE_STATUS_ENTRY_KIND, Some(saved_data.clone()), Some("saved"))
            .await
            .expect("append replied_while_paused status");
        assert!(saved_first, "first replied_while_paused effect writes once");
        let saved_dup = sessions
            .append_entry(BOT_PLANNER, BOT_MESSAGE_STATUS_ENTRY_KIND, Some(saved_data), Some("saved"))
            .await
            .expect("duplicate effect is idempotent");
        assert!(!saved_dup, "duplicate dedup_key does not append a second row");
    });
}

/// ts: Bot messages name their sender and saved replies stay visible without starting a turn
#[test]
fn bot_messages_name_their_sender_and_saved_replies_stay_visible_without_starting_a_turn() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    app.wait_until("Bot storage ready", |a| a.state().services.bots.access_notice().is_ok());
    seed_bot(&app, BOT_PLANNER, "Planner", Some("Plans trips"));
    seed_bot(&app, BOT_JESTER, "Jester", None);
    seed_bot(&app, BOT_COS, "COS", None);
    seed_saved_bot_messages(&app, &rt);

    open_planner_via_ui(&mut app);

    // Confirm the snapshot came from the real live projection feed rather than direct injection.
    let live_epoch = app.state().bots_ui.chat_pane.snapshot().expect("live snapshot").epoch.clone();
    assert!(
        app.state().bots_ui.live_epochs.contains(&live_epoch),
        "chat pane snapshot must arrive through BotLiveFeed (epoch={live_epoch})"
    );
    let summary =
        rt.block_on(app.state().services.bots.runtime.live_projection.summary(BOT_PLANNER)).expect("real live summary");
    assert_eq!(summary.bot_id, BOT_PLANNER);
    assert_eq!(summary.state.kind_str(), "idle");
    assert!(!summary.needs_you);

    let conversation = app.role("region", "Chat").expect("Conversation transcript region");
    let conversation_text = texts_under(&app, &conversation.info.path);
    let has = |text: &str| conversation_text.iter().any(|t| t == text);
    assert!(has("Jester asked"), "request names its sender: {conversation_text:?}");
    assert!(has("Could you check the plan?"), "request body visible: {conversation_text:?}");
    assert!(has("I checked it."), "assistant reply visible: {conversation_text:?}");
    assert!(has("COS replied"), "reply names its sender: {conversation_text:?}");
    assert!(has("The appointments are ready."), "reply body visible: {conversation_text:?}");
    assert!(has("COS is waiting for you to approve: Create 3 events"), "waiting status visible: {conversation_text:?}");
    assert!(has("Saved answer while paused"), "saved answer visible while paused: {conversation_text:?}");

    // No generic retry/approval action is attached to the display-only transcript rows.
    for name in ["Allow once", "Approve", "Retry"] {
        assert!(
            app.h.all_by_role("button").into_iter().all(|b| b.name() != Some(name)),
            "no {name:?} button on display-only Bot message rows"
        );
    }
    assert!(app.role("textbox", "Message Planner").is_some(), "composer placeholder names the Bot");
    assert!(!app.has_text("LM Studio (local) added."), "onboarding toast not lingering");

    for (scheme, width) in [("light", 1280.0_f32), ("dark", 600.0_f32)] {
        let mode = if scheme == "light" { AppearanceMode::Light } else { AppearanceMode::Dark };
        set_appearance_mode(&mut app, mode);
        assert_eq!(
            app.state().applied.scheme,
            if scheme == "light" { Scheme::Light } else { Scheme::Dark },
            "applied scheme matches {scheme}"
        );
        assert!(app.state().applied.reduce_motion, "Reduce Motion is on");
        app.resize((width, 900.0));
        assert!(app.has_text("Saved answer while paused"), "saved answer stays visible at {width}px");
        assert_no_horizontal_overflow(&app, width);
        snap_if_requested(&mut app, &format!("bot-messaging-{scheme}"));
    }

    // An e2e profile must never write a Keychain rollback checkpoint.
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never touch the real Keychain");

    let completions = app.provider.requests().into_iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    assert_eq!(completions, 0, "showing saved messages starts no model turn");

    // Relaunching still projects the durable Bot messages from SQLite without starting a turn.
    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    app.wait_until("Bot storage ready after relaunch", |a| a.state().services.bots.access_notice().is_ok());
    open_planner_via_ui(&mut app);
    assert!(app.has_text("Jester asked"));
    assert!(app.has_text("COS is waiting for you to approve: Create 3 events"));
    assert!(app.has_text("Saved answer while paused"));
    let completions_after =
        app.provider.requests().into_iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    assert_eq!(completions_after, 0, "reopening saved messages after restart starts no model turn");
    drop(app);
    drop(rt);
}
