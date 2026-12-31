//! port-of: renderer/main/chat-transition.test.tsx
//!
//! The cases about what a person sees when moving between chats are ported against the real app
//! through the in-process harness: switching, drafts, composer keying, an Agent Slider stop's
//! model and effort, per-chat model picking, a revisited live generation's Stop/queue/steer,
//! failure-card compaction, a pending Resume and a stale send settling under another chat.
//! Image recovery, append reconciliation, a detached stream's responding window, a late chat copy
//! and the post-append send guards run against the real app; the copy and post-append races use
//! pause seams whose release goes through the same production guard an unheld send or copy uses.
//! Cases the TS suite states through React remounts, effects or its query cache are ported for what
//! the person sees: no frame carries the outgoing chat, and a chat opens with its messages shown.
//! Races over awaits the synchronous Rune send path does not have, and unit checks of the React
//! Query helpers themselves, are `n/a` in the desktop ledger shard with their reasons.

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;

/// The stop button.
const STOP: &str = "Stop generating";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn chat_files(app: &AppHarness) -> usize {
    std::fs::read_dir(app.paths().user_data.join("chats"))
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".json") && n != "index.json"))
                .count()
        })
        .unwrap_or(0)
}

fn composer_text(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

/// The queued rows in send order, from the composer snapshot the view draws.
fn queued(app: &AppHarness) -> Vec<String> {
    app.state().composer_snap.queued.iter().map(|row| row.text.clone()).collect()
}

/// Live elements showing `text` exactly (exiting rows and inert subtrees excluded).
fn live_texts(app: &AppHarness, text: &str) -> usize {
    app.h.elements().iter().filter(|e| !e.exiting && !e.inert && e.text.as_deref() == Some(text)).count()
}

/// [`live_texts`] in the conversation only: a chat named after its message shows it in its title too.
fn transcript_texts(app: &AppHarness, text: &str) -> usize {
    let shown = |e: &&rune::ElementInfo| !e.exiting && !e.inert && e.text.as_deref() == Some(text);
    app.h.elements().iter().filter(shown).filter(|e| e.path.split('/').any(|s| s == "transcript-rows")).count()
}

/// `lastUserText(request)`: the prompt the fake provider saw.
fn last_user_text(request: &aiden_fake_provider::CapturedRequest) -> Option<String> {
    let messages = request.body.get("messages").and_then(Value::as_array)?;
    let text = |content: &Value| match content {
        Value::String(s) => s.to_string(),
        Value::Array(parts) => {
            parts.iter().map(|part| part.get("text").and_then(Value::as_str).unwrap_or("")).collect::<String>()
        }
        other => aiden_json::to_string(other),
    };
    let carrier = |body: &str| {
        body.contains("<state_update>")
            || body.contains("<turn_note>")
            || body.contains("Attached image(s) from tool result:")
    };
    messages
        .iter()
        .rev()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| m.get("content").map(text).unwrap_or_default())
        .find(|body| !carrier(body))
}

/// Completions whose latest prompt is `text`.
fn requests_with(app: &AppHarness, text: &str) -> usize {
    app.provider
        .requests()
        .iter()
        .filter(|request| request.url.ends_with("/chat/completions"))
        .filter(|request| last_user_text(request).as_deref() == Some(text))
        .count()
}

/// The first saved chat's id.
fn first_chat(app: &AppHarness) -> String {
    app.state().sidebar.chats.iter().find(|chat| !chat.draft).map(|chat| chat.id.clone()).expect("a saved chat")
}

/// Opens a saved chat through the sidebar host.
/// TS chat-pane `forkDisabledReason`: the settled reply's Fork from here is aria-disabled and its
/// tooltip says why, or enabled with its own label when `reason` is `None`.
#[track_caller]
fn assert_fork_reason(app: &AppHarness, reason: Option<&str>) {
    assert_eq!(app.is_disabled("button", "Fork from here"), reason.is_some(), "Fork from here disabled state");
    let tip = reason.unwrap_or("Fork from here");
    assert!(
        app.h.elements().iter().any(|e| !e.inert && e.help.as_deref() == Some(tip)),
        "expected a fork control with tooltip {tip:?}"
    );
}

fn open_chat(app: &mut AppHarness, id: &str) {
    let id = id.to_owned();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.pump();
}

/// The app's new-chat model (`providers.selection`), set without touching the saved settings, so
/// the chat-scoped pick is the only thing that moves a chat's model.
fn set_app_model(app: &mut AppHarness, model: &str) {
    let model = model.to_owned();
    app.h.update(move |s, _| {
        s.providers.selection = aiden_feature_models::ModelSelection {
            provider_id: aiden_fake_provider::LM_STUDIO_PROVIDER_ID.to_owned(),
            model,
            thinking_level: None,
        };
        s.sync();
    });
    app.pump();
}

/// One saved chat's `providerId` from its JSON (`chats/<id>.json`).
fn chat_provider_id(app: &AppHarness, id: &str) -> Option<String> {
    let chat = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{id}.json")));
    chat.get("providerId").and_then(Value::as_str).map(str::to_owned)
}

/// One saved chat's `model` from its JSON (`chats/<id>.json`).
fn chat_model(app: &AppHarness, id: &str) -> Option<String> {
    let chat = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{id}.json")));
    chat.get("model").and_then(Value::as_str).map(str::to_owned)
}

/// One saved chat's `thinkingLevel` from its JSON.
fn chat_thinking_level(app: &AppHarness, id: &str) -> Option<String> {
    let chat = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{id}.json")));
    chat.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned)
}

/// One saved chat's `updatedAt` timestamp from its JSON.
fn chat_updated_at(app: &AppHarness, id: &str) -> Option<i64> {
    let chat = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{id}.json")));
    chat.get("updatedAt").and_then(Value::as_i64)
}

/// The model trigger's accessible name (`Selected model: <label>, <stop> on the Agent Slider…`).
fn trigger_name(app: &AppHarness) -> String {
    app.starting_with("button", "Selected model:")
        .map(|n| n.name().unwrap_or_default().to_owned())
        .expect("model trigger")
}

/// Whether the model trigger's name contains `text`.
fn trigger_has(app: &AppHarness, text: &str) -> bool {
    app.starting_with("button", "Selected model:")
        .and_then(|n| n.name().map(str::to_owned))
        .is_some_and(|name| name.contains(text))
}

/// The trigger's key, to open the picker.
fn trigger_key(app: &AppHarness) -> String {
    app.starting_with("button", "Selected model:").expect("model trigger").key().to_owned()
}

/// `settings.agentSlider`: everyday -> model-a, deep -> model-b (high), spare names no model.
fn seed_agent_slider(app: &mut AppHarness) {
    app.h.update(|s, _| {
        s.services
            .stores
            .portable
            .mutate(|document| {
                if let Some(root) = document.as_object_mut() {
                    root.insert(
                        "agentSlider".to_owned(),
                        aiden_json::json!({
                            "version": 1,
                            "homeStopId": "everyday",
                            "stops": [
                                { "id": "everyday", "label": "Everyday", "providerId": aiden_fake_provider::LM_STUDIO_PROVIDER_ID, "model": "model-a" },
                                { "id": "deep", "label": "Deep", "providerId": aiden_fake_provider::LM_STUDIO_PROVIDER_ID, "model": "model-b", "thinkingLevel": "high" },
                                { "id": "spare", "label": "Spare" }
                            ]
                        }),
                    );
                }
                Ok(())
            })
            .expect("seed the Agent Slider");
        s.reload_agent_slider();
        s.sync();
    });
    app.pump();
}

/// The harness's fake LM Studio with the TS case's three models (first display name renames the
/// deterministic model; the rest are its own ids).
fn slider_launched() -> AppHarness {
    let options = Options {
        catalog: Some(vec!["app-model".to_owned(), "model-a".to_owned(), "model-b".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace")
    };
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

/// ts: an Agent Slider stop moves this chat to its model and effort, and a stop without one clears it
#[test]
fn an_agent_slider_stop_moves_this_chat_to_its_model_and_effort_and_a_stop_without_one_clears_it() {
    let mut app = slider_launched();
    // `chat-a` reads with its own model (model-a) and no effort.
    set_app_model(&mut app, "model-a");
    app.send("Chat A first prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().expect("chat A opened").to_owned();
    assert_eq!(chat_provider_id(&app, &chat).as_deref(), Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID));
    assert_eq!(chat_model(&app, &chat).as_deref(), Some("model-a"));
    assert_eq!(chat_thinking_level(&app, &chat), None);
    // Restore the app's new-chat model to the onboarding pick (displayed as `app-model`), so
    // both in-memory `providers.selection` and persisted `settings.last_model` differ from chat A.
    set_app_model(&mut app, "aiden-e2e-vision");
    let app_model = app.state().settings.as_ref().and_then(|settings| settings.last_model.clone());
    assert_eq!(app_model.as_deref(), Some("aiden-e2e-vision"));
    assert_eq!(app.state().providers.selection.model, "aiden-e2e-vision");
    seed_agent_slider(&mut app);
    assert!(trigger_name(&app).contains("Everyday on the Agent Slider"), "{}", trigger_name(&app));

    // ArrowRight moves the slider to the Deep stop: this chat's model and effort.
    app.h.click(&trigger_key(&app));
    app.wait_until("the Agent Slider", |a| a.role("slider", "Agent Slider").is_some());
    app.h.focus("agent-slider-thumb");
    app.press("ArrowRight");
    app.wait_until("chat A on model-b", |a| chat_model(a, &chat).as_deref() == Some("model-b"));
    assert_eq!(chat_provider_id(&app, &chat).as_deref(), Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID));
    assert_eq!(chat_thinking_level(&app, &chat).as_deref(), Some("high"));
    // The open popover is modal, so the trigger behind it is checked once it closes (the TS
    // popover leaves its trigger in the accessibility tree; Rune's modal hides it).
    app.press("Escape");
    app.wait_until("the picker to close", |a| a.role("dialog", "Choose agent").is_none());
    app.wait_until("the Deep stop label", |a| trigger_has(a, "Deep on the Agent Slider"));
    assert_eq!(
        app.state().settings.as_ref().and_then(|settings| settings.last_model.clone()).as_deref(),
        Some("aiden-e2e-vision"),
        "the new-chat model moved with a chat's stop"
    );
    assert_eq!(app.state().providers.selection.model, "aiden-e2e-vision", "in-memory new-chat model moved");
    assert_eq!(app.state().providers.selection.thinking_level, None, "in-memory new-chat effort moved");

    // Back on the home stop, which names no effort: the chat's own level is cleared.
    app.h.click(&trigger_key(&app));
    app.wait_until("the Agent Slider again", |a| a.role("slider", "Agent Slider").is_some());
    app.h.focus("agent-slider-thumb");
    app.press("Home");
    app.wait_until("chat A back on model-a", |a| chat_model(a, &chat).as_deref() == Some("model-a"));
    assert_eq!(chat_provider_id(&app, &chat).as_deref(), Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID));
    assert_eq!(chat_thinking_level(&app, &chat), None, "a stop without an effort kept the old level");
    app.press("Escape");
    app.wait_until("the picker to close again", |a| a.role("dialog", "Choose agent").is_none());
    app.wait_until("the Everyday stop label", |a| trigger_has(a, "Everyday on the Agent Slider"));
    assert_eq!(app.state().providers.selection.model, "aiden-e2e-vision");
    assert_eq!(app.state().providers.selection.thinking_level, None);

    // Opening a new chat proves new chats keep the app model (`app-model`).
    app.click_button("New Agent");
    app.wait_until("new chat on app-model", |a| trigger_has(a, "app-model"));
}

/// ts: picking a model in one chat leaves other chats and the new-chat model alone
#[test]
fn picking_a_model_in_one_chat_leaves_other_chats_and_the_new_chat_model_alone() {
    let mut app = slider_launched();
    set_app_model(&mut app, "model-a");
    app.send("Chat A first prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A opened").to_owned();
    app.click_button("New Agent");
    app.send("Chat B first prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_b = app.state().open_chat_id().expect("chat B opened").to_owned();
    assert_ne!(chat_a, chat_b);
    assert_eq!(chat_model(&app, &chat_a).as_deref(), Some("model-a"));
    assert_eq!(chat_model(&app, &chat_b).as_deref(), Some("model-a"));
    // The new-chat model is the onboarding pick, and stays it.
    set_app_model(&mut app, "aiden-e2e-vision");
    let app_model = app.state().settings.as_ref().and_then(|settings| settings.last_model.clone());
    assert_eq!(app_model.as_deref(), Some("aiden-e2e-vision"));

    // A list pick in chat A saves that chat's model and shows it.
    open_chat(&mut app, &chat_a);
    app.wait_until("chat A's trigger", |a| trigger_has(a, "model-a"));
    app.h.click(&trigger_key(&app));
    app.wait_until("the Agent Slider", |a| a.role("slider", "Agent Slider").is_some());
    app.click_starting("button", "Other models");
    app.wait_until("the model list", |a| a.role("combobox", "Chat model").is_some());
    app.click_starting("option", "model-b");
    app.wait_until("chat A on model-b", |a| chat_model(a, &chat_a).as_deref() == Some("model-b"));
    assert_eq!(chat_provider_id(&app, &chat_a).as_deref(), Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID));
    app.wait_until("chat A's trigger on model-b", |a| trigger_has(a, "model-b"));
    assert_eq!(chat_model(&app, &chat_b).as_deref(), Some("model-a"), "chat B's model moved");
    assert_eq!(
        app.state().settings.as_ref().and_then(|settings| settings.last_model.clone()).as_deref(),
        Some("aiden-e2e-vision"),
        "the new-chat model moved with a chat's pick"
    );
    assert_eq!(app.state().providers.selection.model, "aiden-e2e-vision", "in-memory new-chat model moved");

    // Opening another chat changes no model.
    let chat_b_before = chat_model(&app, &chat_b);
    let chat_b_updated_before = chat_updated_at(&app, &chat_b);
    open_chat(&mut app, &chat_b);
    app.wait_until("chat B's prompt", |a| a.has_text("Chat B first prompt"));
    app.wait_until("chat B's trigger", |a| trigger_has(a, "model-a"));
    assert_eq!(chat_model(&app, &chat_b), chat_b_before);
    assert_eq!(chat_updated_at(&app, &chat_b), chat_b_updated_before, "opening chat B wrote a model change");
    assert_eq!(chat_model(&app, &chat_a).as_deref(), Some("model-b"));

    // New chats still open on the untouched new-chat model (`app-model`).
    app.click_button("New Agent");
    app.wait_until("new chat on app-model", |a| trigger_has(a, "app-model"));
    assert_eq!(app.state().providers.selection.model, "aiden-e2e-vision");
}

/// ts: switching chats keeps the routed ChatPane mounted and shows the new chat
#[test]
fn switching_chats_keeps_the_routed_chat_pane_mounted_and_shows_the_new_chat() {
    let mut app = launched();
    app.send("First chat prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let first = app.state().open_chat_id().map(str::to_owned).expect("the first chat opened");
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| {
        a.state().open_chat_id().is_none() && a.state().transcript.messages.is_empty()
    });
    app.send("Second chat prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let second = app.state().open_chat_id().map(str::to_owned).expect("the second chat opened");
    assert_ne!(first, second);

    app.click_key(&format!("chat-{first}"));
    app.wait_until("the first chat", |a| a.state().open_chat_id() == Some(first.as_str()));
    assert!(app.has_text("First chat prompt"));
    let transcript = &app.state().transcript;
    assert_eq!(transcript.chat_id, first);
    let shown = format!("{:?}", transcript.messages);
    assert!(shown.contains("First chat prompt") && !shown.contains("Second chat prompt"), "{shown}");
    app.click_key(&format!("chat-{second}"));
    app.wait_until("the second chat", |a| a.state().open_chat_id() == Some(second.as_str()));
}

/// ts: every ordinary new-agent entry opens a draft without eager creation
#[test]
fn every_ordinary_new_agent_entry_opens_a_draft_without_eager_creation() {
    let mut app = launched();
    app.send("A sent conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let before = chat_files(&app);

    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    app.press("Cmd+N");
    app.pump();
    assert!(app.state().open_chat_id().is_none());
    assert_eq!(chat_files(&app), before, "opening a draft created a conversation");
}

/// ts: composer resets state in place across chat switches without remounting
#[test]
fn composer_stays_keyed_so_drafts_and_attachments_do_not_leak_between_chats() {
    let mut app = launched();
    app.send("Keep this chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Unsent words for the first chat");
    assert_eq!(composer_text(&app), "Unsent words for the first chat");

    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    assert_eq!(composer_text(&app), "", "the first chat's draft leaked into the new one");
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Words for the new draft");

    app.press("Cmd+[");
    app.wait_until("the first chat again", |a| a.state().open_chat_id().is_some());
    assert_eq!(composer_text(&app), "Unsent words for the first chat");
    app.press("Cmd+]");
    app.wait_until("the draft again", |a| a.state().open_chat_id().is_none());
    assert_eq!(composer_text(&app), "Words for the new draft");
}

/// ts: revisited generations expose Stop and queue/steer without admitting a second turn early
///
/// The TS case reads `chat-pane.tsx` and pins the pane's admission rules: a revisited live
/// generation still shows Stop, Steer goes into that response, a queued follow-up waits, and Stop
/// closes the busy state without sending the queue. The Rune port drives the same rules through
/// the real app: hold a response, leave the chat, return, then steer, queue and stop it.
#[test]
fn revisited_generations_expose_stop_and_queue_steer_without_admitting_a_second_turn_early() {
    let mut app = launched();
    app.provider.hold_completions();
    app.fill(COMPOSER_INPUT_KEY, "Revisited generation stays live");
    app.press("Enter");
    app.wait_until("the held response", |a| {
        a.button(STOP).is_some() && requests_with(a, "Revisited generation stays live") == 1
    });
    let chat = first_chat(&app);

    // Leaving hides the reply; returning exposes Stop and the busy composer again.
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    assert!(app.button(STOP).is_none(), "the draft shows another chat's Stop");
    open_chat(&mut app, &chat);
    app.wait_until("the revisited generation's Stop", |a| a.button(STOP).is_some());
    assert!(!app.is_disabled("button", STOP));
    assert!(!app.is_disabled("button", "Choose message action"));
    assert_eq!(requests_with(&app, "Revisited generation stays live"), 1, "revisiting admitted an extra turn");

    // Steer guidance joins the running response and does not finish it.
    app.fill(COMPOSER_INPUT_KEY, "Steer after revisiting");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the steer receipt", |a| a.has_text_containing("Guidance sent"));
    assert_eq!(composer_text(&app), "");
    app.wait_until("the guidance in the transcript", |a| live_texts(a, "Steer after revisiting") == 1);
    assert_eq!(requests_with(&app, "Steer after revisiting"), 0, "steering started a separate completion");
    assert!(app.button(STOP).is_some(), "steering ended the revisited response");

    // A queued follow-up waits instead of being admitted as a second turn. The busy pill still
    // holds Steer from the step above, so the mode menu chooses Queue (the TS queueMessage path).
    app.fill(COMPOSER_INPUT_KEY, "Queue after revisiting");
    app.click_button("Choose message action");
    app.wait_until("the mode menu", |a| a.role("menu", "Choose message action").is_some());
    app.click_role("menuitemradio", "Queue Run after this response");
    app.wait_until("the queued row", |a| queued(a).iter().any(|text| text == "Queue after revisiting"));
    assert_eq!(composer_text(&app), "");
    assert_eq!(requests_with(&app, "Queue after revisiting"), 0, "the queued turn started early");
    assert!(
        !app.state().transcript.messages.iter().any(|m| m.content.as_str().contains("Queue after revisiting")),
        "the queued turn was admitted as a transcript message"
    );
    assert!(app.button(STOP).is_some());

    // Stop closes the busy state synchronously; the queue stays paused and unsent.
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    assert!(queued(&app).iter().any(|text| text == "Queue after revisiting"), "Stop erased the queue");
    assert!(app.has_text_containing("Paused"), "the queue does not say Paused");
    assert_eq!(requests_with(&app, "Queue after revisiting"), 0, "Stop released the queue early");
    assert_eq!(requests_with(&app, "Revisited generation stays live"), 1, "Stop re-admitted the first turn");
    assert_eq!(live_texts(&app, "Steer after revisiting"), 1, "the accepted steer guidance was lost");
}

fn seed_failed_chat(app: &mut AppHarness, chat_id: &str, category: &str, title: &str) {
    let now = 1_767_225_600_000.0;
    let chats_dir = app.paths().user_data.join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let chat = aiden_json::json!({
        "id": chat_id,
        "workspaceId": "default",
        "title": title,
        "providerId": aiden_fake_provider::LM_STUDIO_PROVIDER_ID,
        "model": aiden_fake_provider::E2E_MODEL_ID,
        "createdAt": now,
        "updatedAt": now,
        "messages": [
            { "id": format!("{chat_id}-u1"), "role": "user", "content": "Continue please", "createdAt": now },
            {
                "id": format!("failure-{chat_id}"),
                "role": "assistant",
                "content": "",
                "createdAt": now + 1.0,
                "providerFailure": {
                    "version": 1,
                    "category": category,
                    "attempts": 1,
                    "retryExhausted": false
                }
            }
        ]
    });
    std::fs::write(chats_dir.join(format!("{chat_id}.json")), aiden_json::to_string(&chat)).unwrap();
    let idx_path = chats_dir.join("index.json");
    let mut rows = match aiden_e2e::read_optional_json(&idx_path) {
        Some(Value::Array(arr)) => arr,
        _ => Vec::new(),
    };
    rows.retain(|r| r.get("id").and_then(Value::as_str) != Some(chat_id));
    rows.push(aiden_json::json!({
        "id": chat_id,
        "workspaceId": "default",
        "title": title,
        "providerId": aiden_fake_provider::LM_STUDIO_PROVIDER_ID,
        "model": aiden_fake_provider::E2E_MODEL_ID,
        "createdAt": now,
        "updatedAt": now,
    }));
    std::fs::write(&idx_path, aiden_json::to_string(&Value::Array(rows))).unwrap();
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
}

/// ts: a persisted provider failure replaces the transient stream error
#[test]
fn a_persisted_provider_failure_replaces_the_transient_stream_error() {
    let mut app = launched();
    seed_failed_chat(&mut app, "chat-persisted-fail", "network", "Persisted fail");
    open_chat(&mut app, "chat-persisted-fail");
    // Even if a transient stream error was recorded for this chat, the persisted providerFailure
    // card replaces it so only the persisted callout is shown.
    app.h.update(|s, _| {
        s.turns.turn_errors.insert("chat-persisted-fail".to_owned(), "Transient stream error".to_owned());
        s.sync();
    });
    app.pump();
    assert!(app.state().transcript.error.is_none(), "persisted providerFailure clears transient stream error");
    assert!(app.button("Try again").is_some(), "persisted failure card renders Try again");
    assert!(!app.has_text_containing("Transient stream error"));
}

/// ts: a pending failure-card compaction keeps its chat busy while another chat starts one
#[test]
fn a_pending_failure_card_compaction_keeps_its_chat_busy_while_another_chat_starts_one() {
    let mut app = launched();
    seed_failed_chat(&mut app, "chat-a", "context_window", "Chat chat-a");
    seed_failed_chat(&mut app, "chat-b", "context_window", "Chat chat-b");

    // Hold chat-a's compaction in flight, then visit chat-b.
    open_chat(&mut app, "chat-a");
    assert!(app.button("Compact and try again").is_some());
    assert!(!app.is_disabled("button", "Compact and try again"));
    // The compaction's summary request is held, so chat A's compaction stays in flight.
    app.provider.hold_completions();
    app.click_button("Compact and try again");
    app.wait_until("chat A's compaction is running", |a| a.state().turns.manual_compacting.contains_key("chat-a"));
    assert!(app.is_disabled("button", "Compact and try again"), "Chat A's compaction disables its button");

    open_chat(&mut app, "chat-b");
    assert!(!app.is_disabled("button", "Compact and try again"), "Chat B is not busy");
    app.click_button("Compact and try again");
    app.wait_until("chat B's compaction is running", |a| a.state().turns.manual_compacting.contains_key("chat-b"));
    assert!(app.is_disabled("button", "Compact and try again"), "Chat B is now compacting");

    // Revisiting chat-a still sees its own compaction busy.
    open_chat(&mut app, "chat-a");
    assert!(app.is_disabled("button", "Compact and try again"), "Chat A's compaction is still running");
    assert!(app.state().turns.manual_compacting.contains_key("chat-a"));
    assert!(app.state().turns.manual_compacting.contains_key("chat-b"));
    app.provider.release_completions();
    app.wait_until("both compactions settle", |a| a.state().turns.manual_compacting.is_empty());
}

/// ts: a failure-card compaction that settles (${compacted ? "compacted" : "not compacted"}) after leaving the chat leaves the next chat alone
#[test]
fn a_failure_card_compaction_that_settles_after_leaving_the_chat_leaves_the_next_chat_alone() {
    for compacted in [true, false] {
        let mut app = launched();
        seed_failed_chat(&mut app, "chat-a", "context_window", "Chat chat-a");
        seed_failed_chat(&mut app, "chat-b", "network", "Chat chat-b");

        open_chat(&mut app, "chat-a");
        app.h.update(|s, _| {
            s.turns.manual_compacting.insert("chat-a".to_owned(), None);
            s.sync();
        });
        app.pump();

        open_chat(&mut app, "chat-b");
        assert!(!app.is_disabled("button", "Try again"), "Chat B must not inherit chat A's pending action");

        // Settle chat-a's compaction while viewing chat-b.
        app.h.update(move |s, _| {
            aiden_desktop::turns::apply_event(
                s,
                aiden_desktop::turns::Event::Compacted {
                    chat_id: "chat-a".to_owned(),
                    timeline: None,
                    model: aiden_fake_provider::E2E_MODEL_ID.to_owned(),
                    result: Ok(compacted),
                },
            );
            s.sync();
        });
        app.pump();

        assert_eq!(app.state().open_chat_id(), Some("chat-b"));
        assert_eq!(app.state().top.title, "Chat chat-b");
        assert!(!app.is_disabled("button", "Try again"), "Chat B's Try again stays enabled");
        assert!(
            app.provider.requests().iter().all(|r| !r.url.ends_with("/chat/completions")),
            "Chat A's follow-up must not be sent from chat B's pane"
        );
    }
}

/// The visible follow-up a Resume sends (`RESUME_TURN`).
const RESUME_TURN: &str = "Continue where you left off.";

/// Streams one reply into a new chat and returns the chat's id once its first words show, with
/// the still-open reply.
fn stream_into_new_chat(
    app: &mut AppHarness,
    prompt: &str,
    words: &str,
) -> (String, aiden_fake_provider::StreamedReplyController) {
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue streamed reply");
    app.send(prompt);
    reply.push(words);
    app.wait_until("streamed text visible", |a| a.has_text_containing(words));
    (app.state().open_chat_id().map(str::to_owned).expect("the streamed chat opened"), reply)
}

/// ts: a pending Resume in one chat leaves another interrupted chat's Resume usable
#[test]
fn a_pending_resume_in_one_chat_leaves_another_interrupted_chats_resume_usable() {
    let mut app = launched();
    let (chat_a, _) = stream_into_new_chat(&mut app, "Write the long report for chat A", "First section for chat A");
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    let (chat_b, _) = stream_into_new_chat(&mut app, "Write the long report for chat B", "First section for chat B");
    assert_ne!(chat_a, chat_b);
    // A crash cuts both replies short, so both chats offer Resume after relaunch.
    let mut app = app.relaunch_after_crash(|_| {});

    open_chat(&mut app, &chat_a);
    app.wait_until("chat A offers Resume", |a| a.button("Resume").is_some());
    // Chat A's Resume stays pending: its follow-up generation is held mid-flight.
    app.provider.hold_completions();
    app.click_button("Resume");
    app.wait_until("chat A's Resume turn is in flight", |a| a.has_text_containing(RESUME_TURN));

    app.click_key(&format!("chat-{chat_b}"));
    app.wait_until("chat B", |a| a.state().open_chat_id() == Some(chat_b.as_str()));
    app.wait_until("chat B offers Resume", |a| a.button("Resume").is_some());
    assert!(!app.is_disabled("button", "Resume"), "Chat B must not inherit chat A's pending Resume");
    assert!(!app.has_text_containing(RESUME_TURN), "chat A's follow-up leaked into chat B");

    // Chat A's pending Resume settles while chat B is showing.
    app.provider.release_completions();
    app.wait_until("chat A's Resume settles", |a| !a.state().turns.live.contains_key(&chat_a));
    assert_eq!(app.state().open_chat_id(), Some(chat_b.as_str()), "settling chat A navigated away from chat B");
    assert!(app.button("Resume").is_some());
    assert!(!app.is_disabled("button", "Resume"));
}

/// ts: a stale send cannot clear the next chat's starting-generation guard
#[test]
fn a_stale_send_cannot_clear_the_next_chats_starting_generation_guard() {
    let mut app = launched();
    let (chat_a, reply_a) = stream_into_new_chat(&mut app, "Chat A keeps streaming", "Chat A is answering");
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    let (chat_b, reply_b) = stream_into_new_chat(&mut app, "Chat B starts its own reply", "Chat B is answering");
    assert!(app.button(STOP).is_some(), "chat B's generation owns the pane");

    // Chat A's older send settles while chat B is showing: chat B stays busy and in place.
    reply_a.push(" and is done");
    reply_a.finish(false);
    app.wait_until("chat A settles", |a| !a.state().turns.live.contains_key(&chat_a));
    assert_eq!(app.state().open_chat_id(), Some(chat_b.as_str()), "chat A's settle navigated away");
    assert!(app.button(STOP).is_some(), "chat A's settle cleared chat B's busy guard");
    assert!(app.state().turns.live.contains_key(&chat_b));
    assert!(!app.has_text_containing("Chat A is answering"), "chat A's reply leaked into chat B");

    reply_b.finish(false);
    app.wait_until("chat B settles", |a| a.button(STOP).is_none());
    open_chat(&mut app, &chat_a);
    app.wait_until("chat A's settled reply", |a| a.has_text_containing("Chat A is answering and is done"));
    assert!(app.button(STOP).is_none());
}

/// ts: an unpersisted image response blocks sends, copies, and the composer until deletion
#[test]
fn an_unpersisted_image_response_blocks_sends_copies_and_the_composer_until_deletion() {
    let mut app = launched();
    app.send("Generate a diagram");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();

    // Stage an unrecovered image artifact in the real DisplayImageArtifactStore for this chat.
    let chat_for_stage = chat_id.clone();
    app.h.update(move |s, _| {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
        let artifact = aiden_chats::chat_artifacts::ChatImageArtifact {
            attachment: aiden_chats::chat_artifacts::ChatImageAttachment {
                id: "staged-img-1".to_owned(),
                name: "diagram.png".to_owned(),
                mime_type: "image/png".to_owned(),
                size: 70,
                data: png_b64.to_owned(),
            },
        };
        s.services
            .display_image_artifacts
            .stage(&chat_for_stage, "gen-1", Some("aiden-e2e-vision"), &artifact, 1)
            .expect("stage image artifact");
        s.sync();
    });
    app.pump();

    // Composer is blocked, readiness message tells the user to delete this chat, and transcript shows error.
    assert!(!app.state().composer_snap.ready, "composer must be disabled while image recovery is pending");
    assert_fork_reason(&app, Some("Recover this chat's visual artifacts before forking"));
    assert!(
        app.state()
            .composer_snap
            .readiness_message
            .as_deref()
            .is_some_and(|m| m.contains("Delete this chat to discard it")),
        "expected Delete-to-discard readiness message, got {:?}",
        app.state().composer_snap.readiness_message
    );
    assert!(
        app.state().transcript.error.as_deref().is_some_and(|m| m.contains("Delete this chat to discard it")),
        "expected Delete-to-discard transcript error, got {:?}",
        app.state().transcript.error
    );

    // Send and copy are both refused with the pending-recovery messages.
    let send_err = std::sync::Arc::new(std::sync::Mutex::new(None));
    let copy_err = std::sync::Arc::new(std::sync::Mutex::new(None));
    let send_err_c = send_err.clone();
    let copy_err_c = copy_err.clone();
    let chat_for_ops = chat_id.clone();
    app.h.update(move |s, _| {
        *send_err_c.lock().unwrap() = s.send_message("Should be blocked").err();
        *copy_err_c.lock().unwrap() = aiden_desktop::turns::fork::fork_or_duplicate(s, &chat_for_ops, None).err();
    });
    assert!(
        send_err.lock().unwrap().as_deref().is_some_and(|e| e.contains("Delete this chat to discard it")),
        "send must be blocked: {:?}",
        *send_err.lock().unwrap()
    );
    assert!(
        copy_err.lock().unwrap().as_deref().is_some_and(|e| e.contains("Delete this chat to discard it")),
        "copy must be blocked: {:?}",
        *copy_err.lock().unwrap()
    );

    // Unavailable staging surfaces the Diagnostics Reveal guidance and also blocks send, copy, and composer.
    app.h.update(|s, _| {
        s.turns.test_seams.image_staging_unavailable = true;
        s.sync();
    });
    app.pump();
    assert!(!app.state().composer_snap.ready);
    assert!(
        app.state()
            .composer_snap
            .readiness_message
            .as_deref()
            .is_some_and(|m| m.contains("Settings → Storage & About → About → Diagnostics and choose Reveal")),
        "expected Diagnostics Reveal message, got {:?}",
        app.state().composer_snap.readiness_message
    );
    let send_unavail = std::sync::Arc::new(std::sync::Mutex::new(None));
    let copy_unavail = std::sync::Arc::new(std::sync::Mutex::new(None));
    let su = send_unavail.clone();
    let cu = copy_unavail.clone();
    let chat_for_unavail = chat_id.clone();
    app.h.update(move |s, _| {
        *su.lock().unwrap() = s.send_message("Blocked while unavailable").err();
        *cu.lock().unwrap() = aiden_desktop::turns::fork::fork_or_duplicate(s, &chat_for_unavail, None).err();
        s.turns.test_seams.image_staging_unavailable = false;
        s.sync();
    });
    assert!(
        send_unavail
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|e| e.contains("Settings → Storage & About → About → Diagnostics and choose Reveal"))
    );
    assert!(
        copy_unavail
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|e| e.contains("Settings → Storage & About → About → Diagnostics and choose Reveal"))
    );

    // Deleting the chat discards the staged image artifact and returns to a ready draft.
    let chat_for_del = chat_id.clone();
    app.h.update(move |s, _| {
        aiden_shell::host::SidebarHost::delete_chat(s, &chat_for_del).expect("delete chat");
    });
    app.pump();
    assert!(!app.state().services.display_image_artifacts.has_pending(&chat_id).unwrap_or(true));
    assert!(app.state().composer_snap.ready, "composer is ready again on a fresh draft after deletion");
}

/// ts: an indeterminate append blocks retries until an application reload reconciles storage
#[test]
fn an_indeterminate_append_blocks_retries_until_an_application_reload_reconciles_storage() {
    let mut app = launched();
    app.send("Chat A initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();
    app.click_button("New Agent");
    app.send("Chat B initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_b = app.state().open_chat_id().expect("chat B").to_owned();

    open_chat(&mut app, &chat_a);
    let err = std::sync::Arc::new(std::sync::Mutex::new(None));
    let err_c = err.clone();
    app.h.update(move |s, _| {
        s.turns.test_seams.fail_next_append_indeterminate = true;
        *err_c.lock().unwrap() = s.send_message("Indeterminate prompt").err();
    });
    app.pump();
    assert!(err.lock().unwrap().is_some(), "indeterminate append must fail");
    assert!(app.state().turns.append_reconciliation_chats.contains(&chat_a));
    assert!(!app.state().composer_snap.ready, "composer blocked after indeterminate append");
    assert_eq!(
        app.state().composer_snap.readiness_message.as_deref(),
        Some(aiden_desktop::turns::recovery::APPEND_RECONCILIATION_COMPOSER)
    );
    assert_fork_reason(&app, Some("Reload Aiden before forking this chat"));

    // Switching to chat B and back to chat A does NOT clear append reconciliation.
    open_chat(&mut app, &chat_b);
    assert!(app.state().turns.append_reconciliation_chats.contains(&chat_a));
    open_chat(&mut app, &chat_a);
    assert!(app.state().turns.append_reconciliation_chats.contains(&chat_a));
    assert!(!app.state().composer_snap.ready, "retry remains blocked after switching chats");
    let retry_err = std::sync::Arc::new(std::sync::Mutex::new(None));
    let retry_err_c = retry_err.clone();
    app.h.update(move |s, _| {
        *retry_err_c.lock().unwrap() = s.send_message("Retry prompt").err();
    });
    assert!(retry_err.lock().unwrap().is_some(), "retry must stay blocked until reload");

    // Reloading (relaunching) the app reconciles storage and unblocks chat A.
    let mut app = app.relaunch();
    open_chat(&mut app, &chat_a);
    assert!(!app.state().turns.append_reconciliation_required);
    assert!(app.state().composer_snap.ready, "reloaded app reconciles and unlocks composer");
    assert_fork_reason(&app, None);
}

/// ts: append reconciliation is surfaced across route remounts and chat creation paths
#[test]
fn append_reconciliation_is_surfaced_across_route_remounts_and_chat_creation_paths() {
    let mut app = launched();
    app.send("Chat A initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();

    app.h.update(|s, _| {
        s.turns.test_seams.fail_next_append_indeterminate = true;
        // The append is forced indeterminate; the outcome is checked through the toast below.
        drop(s.send_message("Trigger reconciliation"));
    });
    app.pump();

    // Persistent root toast (infinite duration) is surfaced.
    assert!(
        app.state().live_toasts().iter().any(|t| t == aiden_desktop::turns::recovery::APPEND_RECONCILIATION_TOAST),
        "expected persistent reconciliation toast, got {:?}",
        app.state().live_toasts()
    );
    let has_infinite_toast = app.state().toasts.ids().into_iter().any(|id| {
        app.state().toasts.spec(id).is_some_and(|spec| {
            spec.title == aiden_desktop::turns::recovery::APPEND_RECONCILIATION_TOAST
                && spec.duration_ms == Some(f64::INFINITY)
        })
    });
    assert!(has_infinite_toast, "reconciliation toast must have infinite duration");

    // Sidebar New Agent is disabled, new_chat refuses to create a draft, and copy refuses.
    assert!(app.state().sidebar.new_agent_disabled, "sidebar New Agent must be disabled");
    let before_route = app.state().route().clone();
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    assert_eq!(app.state().route(), &before_route, "new_chat must not navigate when reconciliation is required");
    let copy_err = std::sync::Arc::new(std::sync::Mutex::new(None));
    let copy_err_c = copy_err.clone();
    let chat_a_c = chat_a.clone();
    app.h.update(move |s, _| {
        *copy_err_c.lock().unwrap() = aiden_desktop::turns::fork::fork_or_duplicate(s, &chat_a_c, None).err();
    });
    assert_eq!(copy_err.lock().unwrap().as_deref(), Some(aiden_desktop::turns::recovery::APPEND_RECONCILIATION_COPY));

    // Navigating to Settings and back preserves the reconciliation block across route changes.
    app.click_button("Settings");
    app.wait_until("settings open", |a| matches!(a.state().route(), aiden_shell_core::route::Route::Settings { .. }));
    open_chat(&mut app, &chat_a);
    assert!(app.state().turns.append_reconciliation_required);
    assert!(!app.state().composer_snap.ready);
    assert!(app.state().sidebar.new_agent_disabled);
}

/// ts: a revisited detached stream restores the responding window from its last text delta
#[test]
fn a_revisited_detached_stream_restores_the_responding_window_from_its_last_text_delta() {
    let mut app = launched();
    let (chat_a, reply_a) = stream_into_new_chat(&mut app, "Stream into A", "Partial detached prose");
    // Leave chat A while its stream is still running (detaching the pane from chat A).
    app.click_button("New Agent");
    app.wait_until("draft route", |a| a.state().open_chat_id().is_none());

    // Push a fresh text delta while away, then revisit chat A within TEXT_STREAMING_IDLE_MS.
    reply_a.push(" and more");
    app.wait_until("detached delta absorbed", |a| {
        a.state().turns.live.get(&chat_a).is_some_and(|l| l.text.contains("and more") && l.last_text_delta_at.is_some())
    });
    open_chat(&mut app, &chat_a);
    app.wait_until("revisited streaming text", |a| a.has_text_containing("Partial detached prose and more"));
    let now_on_revisit = app.state().now() as f64;
    let remaining = aiden_desktop::turns::recovery::detached_text_streaming_remaining(
        app.state().turns.live.get(&chat_a).and_then(|l| l.last_text_delta_at),
        now_on_revisit,
        aiden_desktop::turns::TEXT_STREAMING_IDLE_MS,
    );
    assert!(remaining > 0.0, "revisited detached stream must restore remaining responding window");
    assert!(app.state().turns.live.get(&chat_a).is_some_and(|l| l.text_streaming(now_on_revisit)));

    // Once the idle window elapses without another delta, text_streaming transitions to false while
    // streaming_text remains visible.
    let expired_now = now_on_revisit + aiden_desktop::turns::TEXT_STREAMING_IDLE_MS + 100.0;
    assert_eq!(
        aiden_desktop::turns::recovery::detached_text_streaming_remaining(
            app.state().turns.live.get(&chat_a).and_then(|l| l.last_text_delta_at),
            expired_now,
            aiden_desktop::turns::TEXT_STREAMING_IDLE_MS,
        ),
        0.0
    );
    assert!(!app.state().turns.live.get(&chat_a).unwrap().text_streaming(expired_now));
    assert!(
        app.state().transcript.streaming_text.as_deref().is_some_and(|t| t.contains("Partial detached prose and more"))
    );

    reply_a.finish(false);
    app.wait_until("chat A settles", |a| !a.state().turns.live.contains_key(&chat_a));
}

/// ts: a committed append is not presented as unsent when generation start later fails
#[test]
fn a_committed_append_is_not_presented_as_unsent_when_generation_start_later_fails() {
    let mut app = launched();
    app.send("Initial message");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();

    // Inject a generation-start failure after the user message append commits.
    app.h.update(|s, _| {
        s.turns.test_seams.fail_next_generation_start = Some("Generation failed to start.".to_owned());
    });
    app.send("Committed even if start fails");
    app.pump();

    // The committed prompt is NOT restored to the composer as unsent; it is in the transcript,
    // and the start failure is surfaced as the transcript error.
    assert_eq!(composer_text(&app), "", "committed append must not be presented back in the composer as unsent");
    assert!(app.has_text_containing("Committed even if start fails"), "committed prompt stays in transcript");
    assert_eq!(app.state().transcript.error.as_deref(), Some("Generation failed to start."));
    assert!(!app.state().turns.live.contains_key(&chat_id));
}

/// ts: a completed chat copy cannot override newer navigation
#[test]
fn a_completed_chat_copy_cannot_override_newer_navigation() {
    let mut app = launched();
    app.send("Chat A to copy");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();
    app.click_button("New Agent");
    app.send("Chat B destination");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_b = app.state().open_chat_id().expect("chat B").to_owned();

    open_chat(&mut app, &chat_a);
    let copied_id = std::sync::Arc::new(std::sync::Mutex::new(None));
    let copied_c = copied_id.clone();
    let chat_a_c = chat_a.clone();
    app.h.update(move |s, _| {
        s.turns.test_seams.hold_copy_visible_history = true;
        *copied_c.lock().unwrap() =
            aiden_desktop::turns::fork::fork_or_duplicate(s, &chat_a_c, None).expect("hold copy");
    });
    assert!(copied_id.lock().unwrap().is_some());

    // User navigates to chat B before the copy completes.
    open_chat(&mut app, &chat_b);
    assert_eq!(app.state().open_chat_id(), Some(chat_b.as_str()));

    // Now the copy completes: it must NOT override navigation to chat B.
    app.h.update(|s, _| aiden_desktop::turns::recovery::complete_pending_copies(s));
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some(chat_b.as_str()), "late copy must not override newer navigation");
    let new_id = copied_id.lock().unwrap().clone().unwrap();
    assert!(app.state().sidebar.chats.iter().any(|c| c.id == new_id), "copied chat is still listed in the sidebar");

    // Control: a held copy that settles while the person is still on its source chat opens it.
    open_chat(&mut app, &chat_a);
    let second = std::sync::Arc::new(std::sync::Mutex::new(None));
    let second_c = second.clone();
    let source = chat_a.clone();
    app.h.update(move |s, _| {
        s.turns.test_seams.hold_copy_visible_history = true;
        *second_c.lock().unwrap() = aiden_desktop::turns::fork::fork_or_duplicate(s, &source, None).expect("hold copy");
    });
    assert_eq!(app.state().open_chat_id(), Some(chat_a.as_str()), "a held copy has not navigated yet");
    app.h.update(|s, _| aiden_desktop::turns::recovery::complete_pending_copies(s));
    app.pump();
    let second_id = second.lock().unwrap().clone().expect("second copy id");
    assert_eq!(app.state().open_chat_id(), Some(second_id.as_str()), "an undisturbed copy opens its new chat");
}

/// ts: ordinary sends retain their generation-intent guard while draft promotion also checks its view owner
#[test]
fn ordinary_sends_retain_their_generation_intent_guard_while_draft_promotion_also_checks_its_view_owner() {
    let mut app = launched();
    app.send("Ordinary chat setup");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();

    // 1) Ordinary send: held after append, user switches to a draft (without cancelling intent),
    //    then releases -> ordinary send STILL starts generation because generation_intent matches.
    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("Ordinary background start");
    app.click_button("New Agent");
    app.wait_until("on draft", |a| a.state().open_chat_id().is_none());
    app.h.update(|s, _| s.release_pending_post_append_starts());
    app.wait_until("ordinary send ran in background", |a| requests_with(a, "Ordinary background start") == 1);
    app.wait_until("chat A settles", |a| !a.state().turns.live.contains_key(&chat_a));

    // 2) Ordinary send whose intent IS bumped (Stop) does NOT start generation.
    open_chat(&mut app, &chat_a);
    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("Cancelled intent prompt");
    app.h.update(|s, _| s.stop());
    app.h.update(|s, _| s.release_pending_post_append_starts());
    app.pump();
    assert_eq!(requests_with(&app, "Cancelled intent prompt"), 0, "bumped generation_intent must block start");

    // 3) Draft promotion: held after create+append, user moves away to chat A (losing draft view
    //    owner), then releases -> draft promotion does NOT start generation or navigate back.
    app.click_button("New Agent");
    app.wait_until("fresh draft", |a| a.state().open_chat_id().is_none());
    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("Draft losing view owner");
    open_chat(&mut app, &chat_a);
    app.h.update(|s, _| s.release_pending_post_append_starts());
    app.pump();
    assert_eq!(requests_with(&app, "Draft losing view owner"), 0, "lost draft view owner must block generation start");
    assert_eq!(app.state().open_chat_id(), Some(chat_a.as_str()), "late draft receipt must not navigate back");
}

fn show_completed_side_question(app: &mut AppHarness, chat_id: &str, request_id: &str, answer: &str) {
    use aiden_extensions::btw_shared::{BtwEventPayload, BtwEventV1, BtwTerminalStatus};
    let cid = chat_id.to_owned();
    let rid = request_id.to_owned();
    let ans = answer.to_owned();
    app.h.update(move |s, _| {
        s.inject_btw_event_for_tests(BtwEventV1 {
            version: 1,
            chat_id: cid.clone(),
            request_id: rid.clone(),
            sequence: 0,
            payload: BtwEventPayload::Started {
                question: format!("Question in {cid}"),
                has_history: false,
                context_trimmed: false,
            },
        });
        s.inject_btw_event_for_tests(BtwEventV1 {
            version: 1,
            chat_id: cid,
            request_id: rid,
            sequence: 1,
            payload: BtwEventPayload::Terminal {
                status: BtwTerminalStatus::Completed,
                answer: Some(ans),
                message: None,
                context_trimmed: false,
            },
        });
    });
    app.pump();
}

/// ts: a refused follow-up side question keeps the card and the typed text
#[test]
fn a_refused_follow_up_side_question_keeps_the_card_and_the_typed_text() {
    let mut app = launched();
    app.send("Chat A initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();

    // Refuse btwStart on the host.
    app.h.update(|s, _| {
        s.turns.btw.test_seams.refuse_start = Some("The side question could not start.".to_owned());
    });

    // A completed side question is on screen with its follow-up box.
    show_completed_side_question(&mut app, &chat_a, "btw-1", "It parses the config.");
    assert!(app.has_text_containing("It parses the config."), "completed side-question answer must be rendered");

    // Type a follow-up into the mounted BtwCard input and press Enter.
    app.h.focus(aiden_feature_composer::BTW_INPUT_KEY);
    app.type_text("And the defaults?");
    app.press("Enter");
    app.pump();

    // The previous completed card stays visible and the typed follow-up text is preserved.
    assert!(app.has_text_containing("It parses the config."), "refusal must keep the completed side-question card");
    assert_eq!(
        app.state().turns.btw.draft_for(&chat_a).text,
        "And the defaults?",
        "refusal must restore the typed follow-up text"
    );
    assert!(
        app.state().live_toasts().iter().any(|t| t.contains("The side question could not start.")),
        "refusal must surface an error toast, got {:?}",
        app.state().live_toasts()
    );
}

/// ts: a late refusal from the previous chat cannot restore its side question into the next chat
#[test]
fn a_late_refusal_from_the_previous_chat_cannot_restore_its_side_question_into_the_next_chat() {
    let mut app = launched();
    app.send("Chat A initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();
    app.click_button("New Agent");
    app.send("Chat B initial");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_b = app.state().open_chat_id().expect("chat B").to_owned();

    // Hold btwStart calls so we can reject chat A's start after navigating to chat B.
    app.h.update(|s, _| {
        s.turns.btw.test_seams.hold_starts = true;
    });

    open_chat(&mut app, &chat_a);
    show_completed_side_question(&mut app, &chat_a, "btw-a", "Answer from chat A.");
    app.h.focus(aiden_feature_composer::BTW_INPUT_KEY);
    app.type_text("A follow-up");
    app.press("Enter");
    app.pump();
    assert!(app.state().turns.btw.test_seams.held_starts.contains_key(&chat_a), "chat A start should be held");

    // Navigate to chat B, show its completed side question, and start a follow-up there.
    open_chat(&mut app, &chat_b);
    show_completed_side_question(&mut app, &chat_b, "btw-b", "Answer from chat B.");
    app.h.focus(aiden_feature_composer::BTW_INPUT_KEY);
    app.type_text("B follow-up");
    app.press("Enter");
    app.pump();
    assert!(app.state().turns.btw.test_seams.held_starts.contains_key(&chat_b), "chat B start should be held");

    // Reject chat A's start late while chat B is open.
    let chat_a_for_reject = chat_a.clone();
    app.h.update(move |s, _| {
        s.settle_held_btw_start_for_tests(&chat_a_for_reject, Err("The side question could not start.".to_owned()));
    });
    app.pump();

    assert_eq!(app.state().open_chat_id(), Some(chat_b.as_str()));
    assert!(!app.has_text_containing("Answer from chat A."), "Chat A's answer must not appear in chat B");
    assert_eq!(
        app.state().turns.btw.view_for(&chat_b).map(|v| v.status),
        Some(aiden_feature_composer::BtwCardStatus::Starting),
        "Chat B's pending side question must stay in Starting state"
    );
}

/// ts: leaving a chat releases its Environment subagent owner before paint
#[test]
fn leaving_a_chat_releases_its_environment_subagent_owner_before_paint() {
    let mut app = launched();
    app.send("Chat A with subagents");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_a = app.state().open_chat_id().expect("chat A").to_owned();

    // Open chat A owns the Environment subagent panel and has an expanded helper & open tray.
    assert_eq!(app.state().subagents_ui.owner.as_ref().map(|(c, _)| c.as_str()), Some(chat_a.as_str()));
    app.h.update(|s, _| {
        s.subagents_ui.selected_run_id = Some("run-a".to_owned());
        s.subagents_ui.pill_ui.open = true;
        s.subagents_ui.helper_store.expand("run-a", None);
    });

    // Leaving chat A (navigating to Home) releases the subagent owner synchronously inside
    // navigation BEFORE any subsequent paint/pump frame.
    let owner_before_paint = std::sync::Arc::new(std::sync::Mutex::new(None));
    let expanded_before_paint = std::sync::Arc::new(std::sync::Mutex::new(None));
    let pill_before_paint = std::sync::Arc::new(std::sync::Mutex::new(true));
    let owner_c = owner_before_paint.clone();
    let expanded_c = expanded_before_paint.clone();
    let pill_c = pill_before_paint.clone();
    app.h.update(move |s, _| {
        s.navigate(aiden_shell_core::route::Route::Home);
        *owner_c.lock().unwrap() = s.subagents_ui.owner.clone();
        *expanded_c.lock().unwrap() = s.subagents_ui.helper_store.expanded_run_id().map(str::to_owned);
        *pill_c.lock().unwrap() = s.subagents_ui.pill_ui.open;
    });
    assert!(owner_before_paint.lock().unwrap().is_none(), "subagent owner must be released synchronously before paint");
    assert!(expanded_before_paint.lock().unwrap().is_none(), "expanded helper must collapse before paint");
    assert!(!*pill_before_paint.lock().unwrap(), "pill tray must close before paint");
}

/// Opens a saved chat by clicking its sidebar row, and stops at the first frame after the click.
fn click_chat(app: &mut AppHarness, id: &str) {
    assert!(app.h.click(&format!("chat-{id}")), "chat {id} is listed");
    assert_eq!(app.state().open_chat_id(), Some(id), "the click opened {id}");
}

/// Everything the window draws now, rows still leaving included.
fn drawn(app: &AppHarness) -> String {
    app.h.elements().iter().filter_map(|e| e.text.as_deref()).collect::<Vec<_>>().join("\n")
}

/// Where the window draws `text` now, for a failure message.
fn drawn_at(app: &AppHarness, text: &str) -> Vec<(String, bool, f32)> {
    let holds = |e: &rune::ElementInfo| e.text.as_deref().is_some_and(|t| t.contains(text));
    app.h.elements().into_iter().filter(holds).map(|e| (e.path, e.exiting, e.opacity)).collect()
}

/// A settled chat holding `prompt`, left for a new draft.
fn settled_chat(app: &mut AppHarness, prompt: &str) -> String {
    app.send(prompt);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let id = app.state().open_chat_id().expect("the chat opened").to_owned();
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    id
}

/// ts: chat pane owns its own per-chat reset instead of relying on a remount
#[test]
fn chat_pane_owns_its_own_per_chat_reset_instead_of_relying_on_a_remount() {
    let mut app = launched();
    let settled = settled_chat(&mut app, "A settled chat");
    let failed = settled_chat(&mut app, "A chat whose next send fails");
    open_chat(&mut app, &failed);
    app.h.update(|s, _| {
        s.turns.test_seams.fail_next_generation_start = Some("Generation failed to start.".to_owned());
    });
    app.send("This one fails");
    app.wait_until("the failure", |a| a.state().transcript.error.is_some());

    // The failure, like a live reply and its Stop, belongs to its own chat.
    open_chat(&mut app, &settled);
    assert_eq!(app.state().transcript.error, None);
    assert!(!app.has_text_containing("Generation failed to start."));
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    let (live, reply) = stream_into_new_chat(&mut app, "Stream while away", "Partial reply");
    assert!(app.button(STOP).is_some());
    open_chat(&mut app, &settled);
    assert!(app.button(STOP).is_none(), "another chat's Stop is showing");
    assert_eq!(app.state().transcript.streaming_text, None);
    assert!(!app.has_text_containing("Partial reply"));

    // Leaving did not stop it: the reply finishes in the background and is whole on return.
    reply.push(" finished in the background");
    reply.finish(false);
    app.wait_until("the background reply to settle", |a| !a.state().turns.live.contains_key(&live));
    assert!(!app.has_text_containing("finished in the background"));
    open_chat(&mut app, &live);
    app.wait_until("the whole reply", |a| a.has_text_containing("Partial reply finished in the background"));
}

/// ts: per-chat reset runs before paint so no frame carries the outgoing chat
#[test]
fn per_chat_reset_runs_before_paint_so_no_frame_carries_the_outgoing_chat() {
    let mut app = launched();
    let settled = settled_chat(&mut app, "The incoming chat");
    let (_live, reply) = stream_into_new_chat(&mut app, "The outgoing chat", "Outgoing partial words");
    click_chat(&mut app, &settled);
    let frame = drawn(&app);
    assert!(frame.contains("The incoming chat"), "{frame}");
    let outgoing = drawn_at(&app, "Outgoing partial words");
    assert!(outgoing.is_empty(), "the first frame still draws the outgoing reply: {outgoing:?}");
    assert!(app.button(STOP).is_none(), "the first frame still offers the outgoing chat's Stop");
    assert!(!app.state().transcript.messages.iter().any(|m| m.content.contains("The outgoing chat")));
    reply.finish(false);
    app.wait_until("the reply to settle", |a| a.state().turns.live.is_empty());
}

/// ts: chat-scoped transcript UI remounts so previews cannot cross navigation
#[test]
fn chat_scoped_transcript_ui_remounts_so_previews_cannot_cross_navigation() {
    let mut app = launched();
    let other = settled_chat(&mut app, "Another chat");
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png");
    let bytes = std::fs::read(icon).expect("the app icon");
    app.h.update(move |s, _| aiden_feature_composer::ComposerHost::paste_image(s, &bytes));
    app.wait_until("the pasted image", |a| a.button("Remove Pasted image.png").is_some());
    app.send("Look at this picture");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let with_image = app.state().open_chat_id().expect("the chat with the picture").to_owned();

    app.wait_until("the picture in the transcript", |a| a.button("Open Pasted image.png preview").is_some());
    app.click_button("Open Pasted image.png preview");
    app.wait_until("the full view", |a| a.role("dialog", "Pasted image.png").is_some());
    // Opened while the preview shows (a shortcut or a notification does this).
    open_chat(&mut app, &other);
    assert!(app.role("dialog", "Pasted image.png").is_none(), "the preview followed the person to another chat");
    open_chat(&mut app, &with_image);
    assert!(app.role("dialog", "Pasted image.png").is_none(), "the preview came back by itself");
}

/// ts: first-message promotion seeds the real cache before releasing draft state without navigation
#[test]
fn first_message_promotion_seeds_the_real_cache_before_releasing_draft_state_without_navigation() {
    let mut app = launched();
    let chats = |app: &AppHarness| app.state().services.chats.list(None).expect("the chats").len();
    let before = chats(&app);
    let (history, index) = (app.state().history.len(), app.state().history_index);
    app.provider.hold_completions();
    app.fill(COMPOSER_INPUT_KEY, "The first message");
    app.h.press("Enter");
    // The frame that sends it already shows the saved chat, its message and an empty message box.
    assert!(drawn(&app).contains("The first message"), "a blank frame between the draft and its chat");
    assert_eq!(composer_text(&app), "");
    app.wait_until("the request", |a| requests_with(a, "The first message") == 1);
    let chat = app.state().open_chat_id().expect("the promoted chat").to_owned();
    assert_eq!(chats(&app), before + 1, "one chat for one message");
    assert_eq!(transcript_texts(&app, "The first message"), 1);
    assert_eq!((app.state().history.len(), app.state().history_index), (history, index), "promotion is no navigation");
    app.provider.release_completions();
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    // Leaving and revisiting reads the same saved chat.
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    open_chat(&mut app, &chat);
    assert_eq!(transcript_texts(&app, "The first message"), 1);
    assert!(app.has_text_containing(E2E_ASSISTANT_RESPONSE));
    assert_eq!(requests_with(&app, "The first message"), 1, "revisiting sent the first message again");
}

/// ts: session navigation seeds caches, respects route intent, and restores destination focus
///
/// Navigation that happens while a copy is being made is
/// [`a_completed_chat_copy_cannot_override_newer_navigation`].
#[test]
fn session_navigation_seeds_caches_respects_route_intent_and_restores_destination_focus() {
    use aiden_desktop::environment_ui::NEW_WORKTREE_NAME_KEY;
    let mut app = launched();
    app.send("Copy this chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let source = app.state().open_chat_id().expect("the source").to_owned();

    // The copy is listed and readable at once, and its message box takes focus.
    app.click_button("Fork from here");
    app.wait_until("the copy", |a| a.state().open_chat_id().is_some_and(|id| id != source));
    let copy = app.state().open_chat_id().expect("the copy").to_owned();
    assert!(app.h.by_key(&format!("chat-{copy}")).is_some(), "the copy is listed in the sidebar");
    assert!(app.has_text("Copy this chat") && app.has_text_containing(E2E_ASSISTANT_RESPONSE));
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));

    // A worktree created from a started chat opens a new draft there, without saving a chat yet.
    let folder = app.workspace_dir().to_path_buf();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&folder).args(args).output().expect("git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-b", "main"]);
    git(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "init"]);
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    let files = chat_files(&app);
    app.h.focus(COMPOSER_INPUT_KEY);
    // A name Git refuses: it says why, once, and the words stay.
    app.type_text("/worktree not..a name");
    app.press("Enter");
    app.pump();
    let said = app.state().live_toasts();
    assert_eq!(said[0], "Enter a valid Git branch name, such as feature/my-change.");
    assert!(said.iter().all(|line| line != "That app action is unavailable right now."), "{said:?}");
    assert_eq!(composer_text(&app), "/worktree not..a name");
    app.fill(COMPOSER_INPUT_KEY, "");
    app.type_text("/worktree");
    app.press("Enter");
    app.press("Enter");
    app.wait_until("the worktree form", |a| a.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());
    app.fill(NEW_WORKTREE_NAME_KEY, "feature/from-chat");
    app.press("Enter");
    app.wait_until("the new chat in the worktree", |a| {
        let active = a.state().composer_snap.active_workspace_id.clone();
        a.state().open_chat_id().is_none()
            && a.state().workspaces.iter().any(|w| w.managed_worktree && Some(&w.id) == active.as_ref())
    });
    assert_eq!(chat_files(&app), files, "the new chat is a draft until its first message");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    assert_eq!(composer_text(&app), "");
    assert!(app.h.by_key(&format!("chat-{copy}")).is_some(), "the chat it came from stays");
}

/// ts: sidebar prefetches a chat before the click so the pane does not blank
#[test]
fn sidebar_prefetches_a_chat_before_the_click_so_the_pane_does_not_blank() {
    let mut app = launched();
    let first = settled_chat(&mut app, "Read this one first");
    let second = settled_chat(&mut app, "Then this one");
    for (id, prompt) in [(&first, "Read this one first"), (&second, "Then this one"), (&first, "Read this one first")] {
        click_chat(&mut app, id);
        // The frame the click draws, with nothing awaited.
        let frame = drawn(&app);
        assert!(frame.contains(prompt) && frame.contains(E2E_ASSISTANT_RESPONSE), "the pane blanked:\n{frame}");
    }
}

/// ts: terminal chat snapshots reach cache before visual stream handoff awaits
#[test]
fn terminal_chat_snapshots_reach_cache_before_visual_stream_handoff_awaits() {
    let mut app = launched();
    let other = settled_chat(&mut app, "Somewhere to go");
    let (chat, reply) = stream_into_new_chat(&mut app, "Finish while I move", "First half");
    reply.push(" and second half");
    reply.finish(false);
    // Leave as soon as the reply ends, while its last words are still being revealed.
    app.wait_until("the reply to end", |a| !a.state().turns.live.contains_key(&chat));
    open_chat(&mut app, &other);
    click_chat(&mut app, &chat);
    let frame = drawn(&app);
    assert!(frame.contains("First half and second half"), "the settled reply is missing:\n{frame}");
    let replies = app.state().transcript.messages.iter().filter(|m| m.content.contains("First half")).count();
    assert_eq!(replies, 1, "the settled reply is there once");
    assert!(app.button(STOP).is_none());
}
