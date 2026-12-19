//! port-of: main/handlers/chat-renderer-mutations.test.ts
//!
//! What the window may do to a chat (rename, model, design mode, delete, send, dismiss), on the
//! real app over its real stores. The image-read case is in `aiden-chat-orchestration`.

use std::sync::{Arc, Mutex};

use aiden_chats::application::{ChatMutationOptions, SetDesignModeOptions};
use aiden_chats::{NewChat, TriagePatch};
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Options};
use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;
use aiden_feature_models::ModelsHost as _;
use aiden_json::{Object, Value, json};
use aiden_shell::host::SidebarHost as _;
use aiden_shell_core::route::Route;

use crate::design_app_server::helpers;

const OWNED: &str = "belongs to another Aiden feature";
const PROVIDER: &str = "other-provider";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    create(&app, "design-chat", |chat| {
        chat.owner = Some(json!({ "kind": "design-project", "projectId": "project-1" }));
    });
    create(&app, "regular-chat", |_| {});
    app
}

fn create(app: &AppHarness, id: &str, with: impl FnOnce(&mut NewChat<'_>)) {
    let mut chat = NewChat {
        id: Some(id.to_owned()),
        title: Some("Regular".to_owned()),
        workspace_id: Some(E2E_WORKSPACE_ID.to_owned()),
        ..NewChat::default()
    };
    with(&mut chat);
    app.state().services.chats.create(chat).expect("the chat is created");
}

fn stored(app: &AppHarness, id: &str) -> Option<Object> {
    app.state().services.chats.get(id).expect("the store reads")
}

fn field(app: &AppHarness, id: &str, key: &str) -> Option<String> {
    stored(app, id)?.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn model_of(app: &AppHarness, id: &str) -> [Option<String>; 3] {
    ["providerId", "model", "thinkingLevel"].map(|key| field(app, id, key))
}

fn pick(provider: &str, model: &str, level: Option<&str>) -> [Option<String>; 3] {
    [Some(provider.to_owned()), Some(model.to_owned()), level.map(str::to_owned)]
}

fn design_mode(app: &AppHarness, id: &str) -> bool {
    stored(app, id).is_some_and(|chat| chat.get("designMode") == Some(&Value::Bool(true)))
}

/// Sends in the chat and waits for its answer.
fn say(app: &mut AppHarness, id: &str, text: &str) {
    app.with_app(|s| s.send_message_to_chat(id, text)).expect("the message is sent");
    let messages = |a: &AppHarness| {
        stored(a, id).and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned()).unwrap_or_default()
    };
    app.wait_until("the answer to be saved", |a| {
        messages(a).last().and_then(|m| m.get("content")).and_then(Value::as_str) == Some(E2E_ASSISTANT_RESPONSE)
            && !a.state().turns.live.contains_key(id)
    });
}

fn open(app: &mut AppHarness, id: &str) {
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: id.to_owned() }));
    app.pump();
    app.wait_until("the chat to open", |a| a.state().open_chat_id() == Some(id));
}

fn toggle(app: &mut AppHarness, id: &str, on: bool, source: DesignModeSource) -> bool {
    let changed = app.with_app(|s| s.set_chat_design_mode(id, on, source));
    app.pump();
    changed
}

/// Whether a live toast's title or description says `text`.
fn toast_says(app: &AppHarness, text: &str) -> bool {
    let toasts = &app.state().toasts;
    toasts
        .placements()
        .into_iter()
        .filter_map(|placement| toasts.spec(placement.id))
        .any(|spec| spec.title.contains(text) || spec.description.as_deref().is_some_and(|d| d.contains(text)))
}

/// ts: renderer chat channels refuse a Design project's hidden chat and leave it unchanged
#[test]
fn the_window_refuses_a_design_projects_hidden_chat_and_leaves_it_unchanged() {
    let mut app = launched();
    let before = stored(&app, "design-chat");
    let renamed = app.with_app(|s| s.rename_chat("design-chat", "Renamed"));
    assert!(renamed.expect_err("a rename").contains(OWNED));
    let model = app.state().set_open_chat_model("design-chat", PROVIDER, "model-b", None);
    assert!(model.expect_err("a model pick").contains(OWNED));
    let sent = app.with_app(|s| s.send_message_to_chat("design-chat", "Make it calmer"));
    assert!(sent.expect_err("a send").contains(OWNED));
    let deleted = app.with_app(|s| s.delete_chat("design-chat"));
    assert!(deleted.expect_err("a delete").contains(OWNED));
    assert_eq!(stored(&app, "design-chat"), before, "the hidden chat is exactly as it was");
}

/// ts: the same channels still rename, append to and delete an ordinary chat
#[test]
fn the_same_actions_still_rename_append_to_and_delete_an_ordinary_chat() {
    let mut app = launched();
    app.with_app(|s| s.rename_chat("regular-chat", "Renamed")).expect("renamed");
    assert_eq!(field(&app, "regular-chat", "title").as_deref(), Some("Renamed"));
    say(&mut app, "regular-chat", "Make it calmer");
    let chat = stored(&app, "regular-chat").expect("the chat");
    let first = &chat.get("messages").and_then(Value::as_array).expect("messages")[0];
    assert_eq!(first.get("role").and_then(Value::as_str), Some("user"));
    assert_eq!(first.get("content").and_then(Value::as_str), Some("Make it calmer"));
    app.with_app(|s| s.delete_chat("regular-chat")).expect("deleted");
    assert_eq!(stored(&app, "regular-chat"), None);
}

/// ts: sending in a snoozed chat brings it back once and leaves Pin alone; an unsnoozed chat is not written
#[test]
fn sending_in_a_snoozed_chat_brings_it_back_once_and_leaves_pin_alone() {
    let mut app = launched();
    create(&app, "other-chat", |_| {});
    let triage = Arc::clone(&app.state().inbox.triage_store);
    let later = app.state().now() as f64 + 3_600_000.0;
    let pinned = TriagePatch { pinned: Some(true), ..TriagePatch::default() };
    triage.set("regular-chat", &TriagePatch { snooze_until: Some(Some(later)), ..pinned.clone() }, None).unwrap();
    triage.set("other-chat", &pinned, None).unwrap();

    say(&mut app, "regular-chat", "I'm back");
    let woken = triage.get("regular-chat").unwrap().expect("an entry");
    assert_eq!(woken.snoozed_until, None);
    assert!(woken.pinned_at.is_some());
    assert_eq!(woken.revision, 2.0);

    say(&mut app, "other-chat", "Plain");
    say(&mut app, "regular-chat", "Again");
    assert_eq!(triage.get("other-chat").unwrap().expect("an entry").revision, 1.0, "no snooze, no write");
    assert_eq!(triage.get("regular-chat").unwrap().expect("an entry").revision, 2.0);
}

/// ts: deleting a chat drops its read marker and triage and keeps other chats'
#[test]
fn deleting_a_chat_drops_its_read_marker_and_triage_and_keeps_other_chats() {
    let mut app = launched();
    create(&app, "other-chat", |_| {});
    let triage = Arc::clone(&app.state().inbox.triage_store);
    let markers = Arc::clone(&app.state().read_marks.store);
    let through = app.state().now() as f64 + 5_000.0;
    for id in ["regular-chat", "other-chat"] {
        triage.set(id, &TriagePatch { pinned: Some(true), ..TriagePatch::default() }, None).unwrap();
        assert!(markers.mark_read(id, through, Some(0.0)).unwrap());
    }
    app.with_app(|s| s.delete_chat("regular-chat")).expect("deleted");
    assert_eq!(triage.get("regular-chat").unwrap(), None);
    let read = markers.snapshot().unwrap().read_through;
    assert!(!read.iter().any(|(id, _)| id == "regular-chat"));
    assert!(read.iter().any(|(id, at)| id == "other-chat" && *at == through));
    assert!(triage.get("other-chat").unwrap().expect("an entry").pinned_at.is_some());

    // A refused delete leaves the chat's Inbox state.
    triage.set("design-chat", &TriagePatch { done: Some(true), ..TriagePatch::default() }, None).unwrap();
    app.with_app(|s| s.delete_chat("design-chat")).expect_err("refused");
    assert!(triage.get("design-chat").unwrap().expect("an entry").done_at.is_some());
}

/// ts: picking a model in one chat changes only that chat
#[test]
fn picking_a_model_in_one_chat_changes_only_that_chat() {
    let mut app = launched();
    create(&app, "other-chat", |_| {});
    say(&mut app, "regular-chat", "First");
    say(&mut app, "other-chat", "Second");
    let before = stored(&app, "regular-chat").expect("the chat");
    let other = stored(&app, "other-chat");
    open(&mut app, "regular-chat");
    app.h.update(|s, _| s.choose_model(PROVIDER, "model-b"));

    assert_eq!(model_of(&app, "regular-chat"), pick(PROVIDER, "model-b", None));
    let after = stored(&app, "regular-chat").expect("the chat");
    assert_eq!(after.get("updatedAt"), before.get("updatedAt"), "a model pick does not move the chat in the sidebar");
    assert_eq!(after.get("messages"), before.get("messages"), "the history is untouched");
    assert_eq!(stored(&app, "other-chat"), other, "the other chat keeps its own model");
    let listed = app.state().services.chats.list(None).unwrap();
    let row = listed.iter().find(|m| m.get("id").and_then(Value::as_str) == Some("regular-chat")).expect("a row");
    assert_eq!(row.get("model").and_then(Value::as_str), Some("model-b"), "the sidebar index agrees");
}

/// ts: a chat's model cannot change mid-reply, for a Bot chat, or with an empty pick
#[test]
fn a_chats_model_cannot_change_mid_reply_for_a_bot_chat_or_with_an_empty_pick() {
    let mut app = launched();
    say(&mut app, "regular-chat", "First");
    let before = model_of(&app, "regular-chat");
    open(&mut app, "regular-chat");
    app.provider.hold_completions();
    app.with_app(|s| s.send_message_to_chat("regular-chat", "Keep going")).expect("sent");
    app.wait_until("the reply to run", |a| a.button("Stop generating").is_some());
    app.h.update(|s, _| s.choose_model(PROVIDER, "model-b"));
    assert!(toast_says(&app, "Finish or stop the current response"), "{:?}", app.state().live_toasts());
    assert_eq!(model_of(&app, "regular-chat"), before);

    create(&app, "bot-chat", |chat| {
        chat.bot_id = Some("bot-1".to_owned());
        chat.provider_id = Some(PROVIDER.to_owned());
        chat.model = Some("model-a".to_owned());
    });
    let set = |id: &str, provider: &str, model: &str| {
        app.state().set_open_chat_model(id, provider, model, None).expect_err("a refusal")
    };
    assert!(set("bot-chat", PROVIDER, "model-b").contains("Bot's settings"));
    assert_eq!(model_of(&app, "bot-chat"), pick(PROVIDER, "model-a", None));
    create(&app, "idle-chat", |_| {});
    assert!(set("idle-chat", PROVIDER, "   ").contains("requires a provider and model"));
    assert!(set("idle-chat", "", "model-b").contains("requires a provider and model"));
    assert!(set("missing-chat", PROVIDER, "model-b").contains("not found"));
}

/// ts: a chat's own thinking level is set, kept with its model, and cleared with null or a new model
#[test]
fn a_chats_own_thinking_level_is_set_kept_with_its_model_and_cleared_with_none_or_a_new_model() {
    let mut app = launched();
    say(&mut app, "regular-chat", "First");
    open(&mut app, "regular-chat");
    let [provider, model, _] = model_of(&app, "regular-chat");
    let (provider, model) = (provider.expect("a provider"), model.expect("a model"));
    let level = |app: &AppHarness| {
        let chats = &app.state().services.chats;
        let listed = chats.list(None).unwrap();
        let row = listed.iter().find(|m| m.get("id").and_then(Value::as_str) == Some("regular-chat")).cloned();
        let indexed = row.and_then(|m| m.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned));
        let [provider, model, level] = model_of(app, "regular-chat");
        assert_eq!(indexed, level, "the sidebar index agrees with the chat");
        [provider, model, level]
    };
    app.h.update(|s, _| s.choose_stop(&provider, &model, Some("high")));
    assert_eq!(level(&app), pick(&provider, &model, Some("high")), "a level-only change persists");
    app.h.update(|s, _| s.choose_stop(&provider, &model, Some("low")));
    assert_eq!(level(&app), pick(&provider, &model, Some("low")));
    app.h.update(|s, _| s.choose_model(&provider, &model));
    assert_eq!(level(&app), pick(&provider, &model, Some("low")), "the same model again keeps its level");
    app.h.update(|s, _| s.choose_stop(&provider, &model, None));
    assert_eq!(level(&app), pick(&provider, &model, None), "no level clears it");
    app.h.update(|s, _| s.choose_stop(&provider, &model, Some("max")));
    app.h.update(|s, _| s.choose_model(PROVIDER, "model-b"));
    assert_eq!(level(&app), pick(PROVIDER, "model-b", None), "another model starts without one");

    // A send recorded on another model drops the old model's level.
    app.h.update(|s, _| s.choose_stop(&provider, &model, Some("medium")));
    let meta = aiden_chats::AppendMeta {
        provider_id: Some(PROVIDER.to_owned()),
        model: Some("model-b".to_owned()),
        ..Default::default()
    };
    let message = json!({ "role": "user", "content": "Next" });
    app.state().services.chats.append_message("regular-chat", &message, meta).expect("appended");
    assert_eq!(level(&app), pick(PROVIDER, "model-b", None));
}

/// ts: an unknown thinking level is refused before anything changes, and a Bot chat takes none
#[test]
fn an_unknown_thinking_level_is_refused_before_anything_changes_and_a_bot_chat_takes_none() {
    let mut app = launched();
    say(&mut app, "regular-chat", "First");
    let before = stored(&app, "regular-chat");
    for invalid in ["turbo", "3", ""] {
        let refused = app.state().set_open_chat_model("regular-chat", PROVIDER, "model-b", Some(Some(invalid)));
        assert!(refused.expect_err(invalid).contains("Invalid thinking level"));
    }
    assert_eq!(stored(&app, "regular-chat"), before);
    create(&app, "bot-chat", |chat| {
        chat.bot_id = Some("bot-1".to_owned());
        chat.provider_id = Some(PROVIDER.to_owned());
        chat.model = Some("model-a".to_owned());
    });
    let refused = app.state().set_open_chat_model("bot-chat", PROVIDER, "model-a", Some(Some("high")));
    assert!(refused.expect_err("a Bot chat").contains("Bot's settings"));
    assert_eq!(field(&app, "bot-chat", "thinkingLevel"), None);
}

/// ts: dismissing the Computer Use continue callout clears only that chat's marker
#[test]
fn dismissing_the_computer_use_continue_callout_clears_only_that_chats_marker() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs).with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("Computer Use is on");
    create(&app, "regular-chat", |_| {});
    say(&mut app, "regular-chat", "First");
    create(&app, "other-chat", |_| {});
    for id in ["regular-chat", "other-chat"] {
        app.state().services.chats.set_computer_use_pending_continue(id, true).unwrap();
        app.state().services.chats.set_computer_use_allowed(id, true).unwrap();
    }
    open(&mut app, "regular-chat");
    app.wait_until("the callout", |a| a.role("region", "Computer Use is ready.").is_some());
    app.click_button("Dismiss");
    app.wait_until("the callout to go", |a| a.role("region", "Computer Use is ready.").is_none());
    let flag = |id: &str, key: &str| stored(&app, id).expect("the chat").get(key) == Some(&Value::Bool(true));
    assert!(!flag("regular-chat", "computerUsePendingContinue"));
    assert!(flag("regular-chat", "computerUseAllowed"), "dismissing does not revoke the chat's grant");
    assert!(flag("other-chat", "computerUsePendingContinue"));
    let missing = app.state().services.chats.set_computer_use_pending_continue("missing-chat", false);
    assert!(missing.expect_err("no chat").to_string().contains("not found"));
}

/// Waits until the run-app card for `id` is up.
fn wait_run_card(app: &mut AppHarness, id: &str) {
    helpers::wait_long(app, "the run-app card", 20_000, |a| run_cards(a, id) == 1);
}

fn run_cards(app: &AppHarness, id: &str) -> usize {
    app.state().design_pane.app_consent_store.waiting_for(Some(id)).len()
}

/// The app with a web project in its workspace and a chat there.
fn with_web_app(env: &[(&str, &str)]) -> AppHarness {
    let mut app = helpers::launch(env);
    app.finish_lm_studio_onboarding();
    helpers::seed_app(app.workspace_dir(), "node server.mjs", None);
    create(&app, "site-chat", |_| {});
    say(&mut app, "site-chat", "Landing hero");
    open(&mut app, "site-chat");
    app
}

/// ts: turning design mode on calls designModeEntered once with the sender's document owner; turning it on again or off does not
#[test]
fn turning_design_mode_on_asks_to_run_the_chats_app_once_and_again_or_off_does_not() {
    let mut app = with_web_app(&[]);
    assert!(toggle(&mut app, "site-chat", true, DesignModeSource::Toggle));
    wait_run_card(&mut app, "site-chat");
    let card = helpers::run_card(&app).expect("the card");
    helpers::click_in(&mut app, &card, "Not now");
    app.wait_until("the card to go", |a| run_cards(a, "site-chat") == 0);

    assert!(toggle(&mut app, "site-chat", true, DesignModeSource::Toggle), "asking again still succeeds");
    assert!(toggle(&mut app, "site-chat", false, DesignModeSource::Toggle));
    helpers::run_for(&mut app, 1_000);
    assert_eq!(run_cards(&app, "site-chat"), 0);
}

/// ts: with the live flag off, or from a subframe, designModeEntered is never called, and the toggle still succeeds
#[test]
fn with_the_live_flag_off_no_app_is_asked_about_and_the_toggle_still_succeeds() {
    let mut app = with_web_app(&[("AIDEN_DESIGN_LIVE", "0")]);
    assert!(toggle(&mut app, "site-chat", true, DesignModeSource::Toggle));
    assert!(design_mode(&app, "site-chat"));
    helpers::run_for(&mut app, 1_000);
    assert_eq!(run_cards(&app, "site-chat"), 0);
}

/// ts: the Design toggle starts no app for a chat the designApp:* channels refuse, even when the chat service lets design mode on
#[test]
fn design_mode_starts_no_app_for_a_bots_or_a_feature_owned_chat() {
    let mut app = with_web_app(&[]);
    create(&app, "bot-chat", |chat| chat.bot_id = Some("bot-1".to_owned()));
    create(&app, "owned-chat", |chat| {
        chat.owner = Some(json!({ "kind": "design-project", "projectId": "project-1" }));
    });
    // The service refuses design mode for these two today; this is the guard behind it.
    let design = Arc::clone(&app.state().services.design);
    for id in ["bot-chat", "owned-chat", "site-chat"] {
        design.design_mode_entered(id);
    }
    wait_run_card(&mut app, "site-chat");
    helpers::run_for(&mut app, 500);
    assert_eq!((run_cards(&app, "bot-chat"), run_cards(&app, "owned-chat")), (0, 0));
}

/// ts: design mode turns on for a project chat, tells every window, and turns off again
#[test]
fn design_mode_turns_on_for_a_project_chat_shows_in_the_window_and_turns_off_again() {
    // The analytics reporter is one per process.
    let _seams = aiden_e2e::hold_process_seams();
    let mut app = launched();
    let events: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&events);
    let reporter: aiden_analytics::report::Reporter = Arc::new(move |event, props| {
        if event.starts_with("design_mode") {
            let source = props.and_then(|p| p.get("source")).and_then(Value::as_str).unwrap_or("-").to_owned();
            sink.lock().unwrap().push(format!("{event} {source}"));
        }
    });
    open(&mut app, "regular-chat");
    aiden_analytics::report::set_analytics_reporter(Some(reporter), None);
    let shown = |app: &AppHarness| app.state().design_pane.is_design_mode_on("regular-chat");
    let updated = |app: &AppHarness| stored(app, "regular-chat").expect("the chat").get("updatedAt").cloned();
    let before = updated(&app);

    assert!(toggle(&mut app, "regular-chat", true, DesignModeSource::Shortcut));
    assert!(design_mode(&app, "regular-chat") && shown(&app));
    assert_eq!(updated(&app), before, "design mode does not move the chat in the sidebar");
    assert!(toggle(&mut app, "regular-chat", false, DesignModeSource::Toggle));
    assert!(!design_mode(&app, "regular-chat") && !shown(&app));
    assert!(toggle(&mut app, "regular-chat", true, DesignModeSource::Toggle));
    // Asking again for the state a chat already has counts nothing.
    assert!(toggle(&mut app, "regular-chat", true, DesignModeSource::Slash));
    aiden_analytics::report::set_analytics_reporter(None, None);
    assert_eq!(
        *events.lock().unwrap(),
        ["design_mode_entered shortcut", "design_mode_exited -", "design_mode_entered toggle"]
    );
}

/// ts: design mode is refused outside project chats and leaves them unchanged
#[test]
fn design_mode_is_refused_outside_project_chats_and_leaves_them_unchanged() {
    let mut app = launched();
    create(&app, "orphan-chat", |chat| chat.workspace_id = Some("deleted-workspace".to_owned()));
    create(&app, "bot-chat", |chat| chat.bot_id = Some("bot-1".to_owned()));
    create(&app, "assistant-chat", |chat| chat.workspace_id = Some("assistant".to_owned()));
    for id in ["orphan-chat", "bot-chat", "assistant-chat", "design-chat"] {
        assert!(!toggle(&mut app, id, true, DesignModeSource::Toggle), "{id}");
        assert!(!design_mode(&app, id), "{id}");
        assert!(!app.state().design_pane.is_design_mode_on(id), "{id}: a refusal changes no window");
        let wanted = if id == "design-chat" { OWNED } else { "project chats only" };
        assert!(toast_says(&app, wanted), "{id}: {:?}", app.state().live_toasts());
    }
}

/// ts: the design mode channel checks its arguments and does nothing while the flag is off
#[test]
fn design_mode_needs_a_real_chat_and_does_nothing_while_the_flag_is_off() {
    let mut app = launched();
    assert!(!toggle(&mut app, "missing-chat", true, DesignModeSource::Toggle));
    assert!(toast_says(&app, "not found"), "{:?}", app.state().live_toasts());
    drop(app);

    let mut off = AppHarness::launch(Options::default().with_workspace("Website").with_env("AIDEN_DESIGN_MODE", "0"));
    off.finish_lm_studio_onboarding();
    create(&off, "regular-chat", |_| {});
    assert!(!toggle(&mut off, "regular-chat", true, DesignModeSource::Toggle));
    assert!(!design_mode(&off, "regular-chat"));
    assert!(!off.state().design_pane.is_design_mode_on("regular-chat"));
}

/// ts: a rename and a design mode change racing on one chat both land
#[test]
fn a_rename_and_a_design_mode_change_racing_on_one_chat_both_land() {
    let app = launched();
    let service = app.state().chat_application();
    for round in 0..20 {
        let (title, on) = (format!("Pricing page {round}"), round % 2 == 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mutation = ChatMutationOptions { reject_feature_owned: true, ..ChatMutationOptions::default() };
                service.rename("regular-chat", &title, &mutation).expect("renamed")
            });
            scope.spawn(|| {
                let mutation = ChatMutationOptions { reject_feature_owned: true, ..ChatMutationOptions::default() };
                let options = SetDesignModeOptions { mutation, await_entry: true };
                service.set_design_mode("regular-chat", on, &options).expect("set")
            });
        });
        assert_eq!(field(&app, "regular-chat", "title"), Some(title));
        assert_eq!(design_mode(&app, "regular-chat"), on);
    }
}
