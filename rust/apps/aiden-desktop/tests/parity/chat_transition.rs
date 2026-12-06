//! port-of: renderer/main/chat-transition.test.tsx
//!
//! The cases about what a person sees when moving between chats are ported against the real app
//! through the in-process harness: switching, drafts, composer keying, an Agent Slider stop's
//! model and effort, per-chat model picking, and a revisited live generation's Stop/queue/steer.
//! React cache, remount and effect-ordering internals, Remote, side questions, Resume, images,
//! subagents, compaction and desktop handoff cases are excluded in the desktop ledger shard with
//! their milestones.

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

/// ts: composer stays keyed so drafts and attachments do not leak between chats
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
    app.click_role("menuitemradio", "Steer");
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
    app.click_role("menuitemradio", "Queue");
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
