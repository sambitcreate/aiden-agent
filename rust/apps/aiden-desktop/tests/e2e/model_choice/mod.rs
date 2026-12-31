//! The person's own model choice: which model a chat, a task and Quick Chat use, and that Aiden never moves
//! that choice to a provider nobody chose (`renderer/lib/use-model-selection.ts:304-326`, v0.75.0).

use aiden_desktop::command_palette::{PALETTE_INPUT_KEY, PaletteAction, PaletteMode, items_for};
use aiden_desktop::providers::{remove_provider, save_provider};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::LM_STUDIO_PROVIDER_ID;
use aiden_feature_models::{ModelSelection, ModelsHost as _};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_json::{Value, json};

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task};

/// The model that answers.
const FIRST: &str = aiden_fake_provider::E2E_MODEL_ID;
/// A listed model that never answers.
const SECOND: &str = "second-model";
/// A second provider, which the person chose and which then goes away.
const PROXY: &str = "my-proxy";

/// LM Studio with two chat models, the first one chosen in setup.
fn launched() -> AppHarness {
    let catalog = Some(vec!["First model".to_owned(), "Second model".to_owned()]);
    let mut app = AppHarness::launch(Options { catalog, ..Options::default().with_workspace("Model choice") });
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| s.choose_model(LM_STUDIO_PROVIDER_ID, FIRST));
    app.pump();
    app
}

fn send_and_wait(app: &mut AppHarness, text: &str) {
    app.send(text);
    app.wait_until("the reply", |a| {
        a.has_text_containing(E2E_ASSISTANT_RESPONSE)
            && a.state().open_chat_id().is_some()
            && a.state().turns.live.is_empty()
    });
}

fn open_chat(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("an open chat").to_owned()
}

/// `providerId` and `model` of a saved chat.
fn model_of(app: &AppHarness, chat_id: &str) -> (String, String) {
    let chat = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{chat_id}.json")));
    let of = |key: &str| chat.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    (of("providerId"), of("model"))
}

/// The new-chat model in the settings file (`lastProviderId`, `lastModel`).
fn saved_choice(app: &AppHarness) -> (String, String) {
    let settings = app.state().services.settings.get().expect("the settings");
    (settings.last_provider_id.unwrap_or_default(), settings.last_model.unwrap_or_default())
}

fn pair(provider: &str, model: &str) -> (String, String) {
    (provider.to_owned(), model.to_owned())
}

/// Changes `settings` in the settings file of a closed app.
fn edit_settings(profile: &aiden_e2e::Profile, edit: impl FnOnce(&mut aiden_json::Object)) {
    let path = profile.paths.user_data.join("settings.json");
    let mut document = aiden_e2e::read_json(&path);
    let settings = document.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut);
    edit(settings.expect("settings"));
    std::fs::write(&path, aiden_json::to_string(&document)).expect("write the settings");
}

/// The model shown in the composer.
fn shown(app: &AppHarness) -> (String, String) {
    let selection = app.state().model_selection();
    (selection.provider_id, selection.model)
}

/// Requests that carried `text`, for any purpose.
fn asked(app: &AppHarness, text: &str) -> usize {
    app.provider.requests().iter().filter(|request| aiden_json::to_string(&request.body).contains(text)).count()
}

/// Saves [`PROXY`] as a copy of LM Studio with one model of its own.
fn add_proxy(app: &mut AppHarness) {
    app.h.update(|s, _| {
        let known = s.providers.list.iter().find(|p| p.id == LM_STUDIO_PROVIDER_ID).cloned().expect("LM Studio");
        let mut proxy = known;
        proxy.id = PROXY.to_owned();
        proxy.label = "My proxy".to_owned();
        proxy.models = vec!["proxy-model".to_owned()];
        proxy.default_model = None;
        proxy.model_metadata = None;
        save_provider(&s.services.stores, &proxy).expect("save the second provider");
        s.reload_providers();
    });
    app.pump();
}

/// The person chose [`PROXY`]; it is gone when the app starts again.
fn launched_without_the_chosen_provider() -> AppHarness {
    let mut app = launched();
    add_proxy(&mut app);
    app.h.update(|s, _| s.choose_model(PROXY, "proxy-model"));
    app.pump();
    assert_eq!(saved_choice(&app), pair(PROXY, "proxy-model"));
    remove_provider(&app.state().services.stores, PROXY).expect("remove the provider");
    let mut app = app.relaunch();
    app.wait_until("the providers", |a| a.state().providers.loaded);
    app
}

fn open_model_list(app: &mut AppHarness) {
    app.press("mod+k");
    app.wait_until("the palette", |a| a.h.by_key(PALETTE_INPUT_KEY).is_some());
    app.fill(PALETTE_INPUT_KEY, "Change model");
    app.click_role("option", "Change model");
    app.wait_until("the models", |a| a.state().command_palette.as_ref().is_some_and(|p| p.mode == PaletteMode::Models));
}

/// The palette's models: the row's accessible name, its model and whether it carries the check.
fn palette_models(app: &AppHarness) -> Vec<(String, String, bool)> {
    let palette = app.state().command_palette.as_ref().expect("the palette");
    let rows = items_for(app.state(), palette).0.into_iter().filter_map(|item| match item.action {
        PaletteAction::SelectModel { model, .. } => {
            Some((format!("{} {}", item.label, item.secondary.unwrap_or_default()), model, item.current))
        }
        _ => None,
    });
    rows.collect()
}

/// `command-palette.tsx:722-756`: with a chat open that has a model of its own, the palette shows and
/// changes that model, not the one for new chats.
#[test]
fn the_palette_changes_the_model_of_the_open_chat() {
    let mut app = launched();
    send_and_wait(&mut app, "A chat on the first model.");
    let chat = open_chat(&app);
    app.press("mod+n");
    app.h.update(|s, _| s.choose_model(LM_STUDIO_PROVIDER_ID, SECOND));
    app.pump();
    let id = chat.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.pump();
    assert_eq!(shown(&app), pair(LM_STUDIO_PROVIDER_ID, FIRST), "the chat keeps its own model");

    open_model_list(&mut app);
    let checked = |app: &AppHarness| -> Vec<String> {
        palette_models(app).into_iter().filter(|(_, _, current)| *current).map(|(_, model, _)| model).collect()
    };
    assert_eq!(checked(&app), [FIRST], "the check is on the open chat's model");
    let row = palette_models(&app).into_iter().find(|(_, model, _)| model == SECOND).expect("the second model").0;
    app.click_role("option", &row);
    app.pump();
    assert_eq!(model_of(&app, &chat), pair(LM_STUDIO_PROVIDER_ID, SECOND), "the open chat changed");
    assert_eq!(shown(&app), pair(LM_STUDIO_PROVIDER_ID, SECOND));
    assert_eq!(saved_choice(&app), pair(LM_STUDIO_PROVIDER_ID, SECOND));
    assert!(app.has_text_containing("Model changed to"));

    open_model_list(&mut app);
    let row = palette_models(&app).into_iter().find(|(_, model, _)| model == FIRST).expect("the first model").0;
    app.click_role("option", &row);
    app.pump();
    assert_eq!(model_of(&app, &chat), pair(LM_STUDIO_PROVIDER_ID, FIRST));
    assert_eq!(saved_choice(&app), pair(LM_STUDIO_PROVIDER_ID, SECOND), "new chats keep theirs");
}

/// `use-model-selection.ts:304-326` ("never silently reroutes an existing selection").
#[test]
fn a_saved_model_whose_provider_is_gone_stays_chosen_and_nothing_is_sent_elsewhere() {
    let mut app = launched_without_the_chosen_provider();
    assert_eq!(shown(&app), pair(PROXY, "proxy-model"), "the composer keeps the choice");
    assert_eq!(saved_choice(&app), pair(PROXY, "proxy-model"));
    assert!(app.button("Selected model is unavailable. Choose a model.").is_some(), "and says it does not work");
    assert!(!app.state().composer_snap.ready);
    app.send("Nobody chose LM Studio for this.");
    app.pump();
    assert!(
        !app.try_wait_until(700, &|a| asked(a, "Nobody chose LM Studio") > 0),
        "the prompt went to another provider"
    );
    assert_eq!(app.state().open_chat_id(), None, "no chat was started");

    app.h.update(|s, _| s.choose_model(LM_STUDIO_PROVIDER_ID, FIRST));
    app.pump();
    assert!(app.state().composer_snap.ready, "{:?}", app.state().composer_snap.readiness_message);
    app.press("Enter");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert_ne!(asked(&app, "Nobody chose LM Studio"), 0);
}

/// A change to the providers in Settings is no choice of a model for new chats.
#[test]
fn removing_a_provider_in_settings_does_not_write_another_model_over_the_choice() {
    let mut app = launched();
    add_proxy(&mut app);
    app.h.update(|s, _| s.choose_model(PROXY, "proxy-model"));
    app.pump();
    app.h.update(|s, _| {
        use aiden_feature_providers::host::{ProvidersHost as _, ProvidersRequest};
        s.request(ProvidersRequest::Remove { provider_id: PROXY.to_owned() });
    });
    app.wait_until("the provider to go", |a| a.state().providers.list.iter().all(|p| p.id != PROXY));
    app.pump();
    assert_eq!(saved_choice(&app), pair(PROXY, "proxy-model"));
    assert_eq!(shown(&app), pair(PROXY, "proxy-model"));
}

/// The one pick Aiden makes itself: nothing was ever saved. It is saved, so later changes to the
/// provider list don't move it.
#[test]
fn a_model_picked_because_none_was_saved_is_saved() {
    let app = launched();
    let mut app = app.relaunch_with(|profile| {
        edit_settings(profile, |settings| {
            for key in ["lastProviderId", "lastModel", "lastThinkingLevel"] {
                settings.remove(key);
            }
            settings.insert("hiddenModelsByProvider", json!({ LM_STUDIO_PROVIDER_ID: [FIRST] }));
        });
    });
    app.wait_until("the providers", |a| a.state().providers.loaded);
    assert_eq!(shown(&app), pair(LM_STUDIO_PROVIDER_ID, SECOND), "the first model that is not hidden");
    assert_eq!(saved_choice(&app), pair(LM_STUDIO_PROVIDER_ID, SECOND));
}

#[test]
fn quick_chat_keeps_a_choice_that_does_not_work_and_sends_nothing() {
    let mut app = launched_without_the_chosen_provider();
    app.h.update(|s, _| {
        assert!(aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Command));
    });
    app.pump();
    let chosen = app.quick_chat_state().selected_model.clone();
    assert_eq!((chosen.provider_id, chosen.model), pair(PROXY, "proxy-model"));
    app.quick_chat.focus(aiden_desktop::quick_chat::view::INPUT_KEY);
    app.quick_chat.type_text("Nobody chose this one either.");
    app.quick_chat.press("Enter");
    app.pump();
    assert!(
        !app.try_wait_until(700, &|a| asked(a, "Nobody chose this one") > 0),
        "the prompt went to another provider"
    );
}

/// Saves settings the person made for a model in Settings → Providers.
fn save_overrides(app: &mut AppHarness, model: &str, overrides: Value) {
    let model = model.to_owned();
    app.h.update(move |s, _| {
        let known = s.providers.list.iter().find(|p| p.id == LM_STUDIO_PROVIDER_ID);
        let mut provider = known.cloned().expect("LM Studio");
        let metadata = provider.model_metadata.as_mut().expect("discovered models");
        metadata.get_mut(&model).expect("the model").overrides = Some(overrides);
        save_provider(&s.services.stores, &provider).expect("save the model's settings");
        s.reload_providers();
    });
    app.pump();
}

/// What the composer says about its model is about the open chat's own one (`chat-pane.tsx:634-700`).
#[test]
fn the_meter_and_the_image_note_follow_the_open_chats_own_model() {
    let mut app = launched();
    save_overrides(&mut app, FIRST, json!({ "contextLength": 65_536 }));
    save_overrides(&mut app, SECOND, json!({ "contextLength": 32_768, "vision": false }));
    send_and_wait(&mut app, "A chat on the first model.");
    let window = |a: &AppHarness| a.state().composer_snap.context.as_ref().map(|context| context.context_window);
    app.wait_until("the meter", |a| window(a).is_some());
    assert_eq!(window(&app), Some(65_536.0));
    // Another window, a phone or a new chat moves the model for new chats; this chat keeps its own.
    app.h.update(|s, _| {
        s.providers.selection = ModelSelection {
            provider_id: LM_STUDIO_PROVIDER_ID.to_owned(),
            model: SECOND.to_owned(),
            thinking_level: None,
        };
        s.sync();
    });
    app.pump();
    assert_eq!(shown(&app), pair(LM_STUDIO_PROVIDER_ID, FIRST));
    assert_eq!(window(&app), Some(65_536.0), "the meter is about the chat's model");
    assert!(!app.state().composer_snap.text_only_model, "the chat's model reads images");
}

/// `context-pressure.ts:256-380`: the meter counts the journal, with what tools gave back, for every chat and
/// not only for one that was shortened.
#[test]
fn the_meter_counts_what_tools_gave_back() {
    let mut app = launched();
    save_overrides(&mut app, FIRST, json!({ "contextLength": 65_536 }));
    let text = "A line of notes that the model has to read.\n".repeat(400);
    std::fs::write(app.workspace_dir().join("notes.md"), &text).expect("write the notes");
    let prompt = "Read the notes.";
    let read = ScriptedCall {
        name: "read_file".to_owned(),
        arguments: json!({ "path": "notes.md" }).as_object().cloned().expect("an object"),
    };
    let _scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![read],
            final_text: "I read them.".to_owned(),
        })
        .expect("the scenario");
    app.send(prompt);
    app.wait_until("the answer", |a| a.has_text_containing("I read them.") && a.state().turns.live.is_empty());
    let read = f64::from(u32::try_from(text.len() / 4).expect("a count"));
    let counted = |a: &AppHarness| a.state().composer_snap.context.as_ref().map_or(0.0, |c| c.message_tokens);
    app.wait_until("the meter to count the file", |a| counted(a) >= read);
    let before = counted(&app);
    let mut app = app.relaunch();
    app.wait_until("the meter after the relaunch", |a| counted(a) > 0.0);
    assert!((counted(&app) - before).abs() < 1.0, "{before} -> {}", counted(&app));
}

/// Starts the app again with `task` posting into `chat`, pinned to `model` when there is one. `edit` changes the
/// closed profile further.
fn post_task_into(
    app: AppHarness,
    task: &str,
    chat: &str,
    model: Option<(String, String)>,
    edit: impl FnOnce(&aiden_e2e::Profile),
) -> AppHarness {
    let workspace = app.state().composer_snap.active_workspace_id.clone().expect("the workspace");
    app.relaunch_with(move |profile| {
        let path = profile.paths.user_data.join("schedules.json");
        let mut file = aiden_e2e::read_json(&path);
        let tasks = file.as_object_mut().and_then(|root| root.get_mut("tasks")).and_then(Value::as_array_mut);
        let saved = tasks.expect("tasks").iter_mut().find(|t| t.get("id").and_then(Value::as_str) == Some(task));
        let saved = saved.and_then(Value::as_object_mut).expect("the task");
        saved.insert("workspaceId", workspace.as_str().into());
        saved.insert("originChatId", chat.into());
        saved.remove("providerId");
        saved.remove("model");
        if let Some((provider, model)) = model {
            saved.insert("providerId", provider.into());
            saved.insert("model", model.into());
        }
        std::fs::write(&path, aiden_json::to_string(&file)).expect("write the task");
        edit(profile);
    })
}

/// `keepChatModel` (`llm-client.ts:7587`, `schedule-execution.ts:478-505`): a task that posts into a chat runs on
/// its own model and leaves the chat's alone.
#[test]
fn a_task_that_posts_into_a_chat_leaves_the_chats_model_alone() {
    let mut app = launched();
    send_and_wait(&mut app, "A chat on the first model.");
    let chat = open_chat(&app);
    app.h.update(|s, _| s.choose_model(LM_STUDIO_PROVIDER_ID, SECOND));
    app.pump();
    assert_eq!(model_of(&app, &chat), pair(LM_STUDIO_PROVIDER_ID, SECOND));
    assert_eq!(saved_choice(&app), pair(LM_STUDIO_PROVIDER_ID, FIRST));
    for pinned in [true, false] {
        let prompt = if pinned { "Pinned task prompt." } else { "Unpinned task prompt." };
        let (task, _) = save_scheduled_task(&mut app, prompt, prompt);
        let model = pinned.then(|| pair(LM_STUDIO_PROVIDER_ID, FIRST));
        app = post_task_into(app, &task, &chat, model, |_| {});
        app.wait_until("the providers", |a| a.state().providers.loaded);
        let id = task.clone();
        app.h.update(move |s, _| s.scheduled_run_now(id));
        app.wait_until("the run", |a| {
            recorded_runs(a, &task).iter().any(|run| run_field(run, "result") == Some("success"))
        });
        let run = recorded_runs(&app, &task).remove(0);
        assert_eq!(run_field(&run, "chatId"), Some(chat.as_str()), "{run:?}");
        let models: Vec<String> = app
            .provider
            .requests()
            .iter()
            .filter(|request| request.body.get("tools").is_some())
            .filter(|request| aiden_json::to_string(&request.body).contains(prompt))
            .filter_map(|request| request.body.get("model").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(!models.is_empty() && models.iter().all(|model| model == FIRST), "{prompt} ran on {models:?}");
        assert_eq!(model_of(&app, &chat), pair(LM_STUDIO_PROVIDER_ID, SECOND), "{prompt} changed the chat's model");
    }
}

/// `chatStoreInitializationTerminalAppend(chatStore, params.chatId, options.keepChatModel)` (`llm-client.ts:6834-6838`):
/// the failed reply of a task that could not start leaves the chat's model and effort alone too.
#[test]
fn a_task_that_cannot_start_leaves_the_chats_model_alone() {
    let mut app = launched();
    send_and_wait(&mut app, "A chat on the first model.");
    let chat = open_chat(&app);
    let (task, _) = save_scheduled_task(&mut app, "Broken task", "Broken task prompt.");
    let id = chat.clone();
    // Nobody is signed in to ChatGPT here.
    let mut app = post_task_into(app, &task, &chat, Some(pair("openai-codex", "gpt-5.5")), move |profile| {
        let path = profile.paths.user_data.join("chats").join(format!("{id}.json"));
        let mut saved = aiden_e2e::read_json(&path);
        saved.as_object_mut().expect("the chat").insert("thinkingLevel", "high".into());
        std::fs::write(&path, aiden_json::to_string(&saved)).expect("write the chat");
    });
    app.wait_until("the providers", |a| a.state().providers.loaded);
    let id = task.clone();
    app.h.update(move |s, _| s.scheduled_run_now(id));
    app.wait_until("the failed run", |a| {
        recorded_runs(a, &task).iter().any(|run| run_field(run, "result").is_some_and(|result| result != "success"))
    });
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{chat}.json")));
    let messages = saved.get("messages").and_then(Value::as_array).expect("messages");
    assert!(aiden_json::to_string(&messages[messages.len() - 2]).contains("Broken task prompt."), "{messages:?}");
    let reply = messages.last().expect("the failed reply");
    assert_eq!(reply.get("role").and_then(Value::as_str), Some("assistant"), "{reply:?}");
    assert_eq!(model_of(&app, &chat), pair(LM_STUDIO_PROVIDER_ID, FIRST));
    assert_eq!(saved.get("thinkingLevel").and_then(Value::as_str), Some("high"));
}

/// A new chat on another computer whose chosen provider does not work: that computer names the provider without a
/// model, and the page asks for one (`docs/aiden-remote-api-v1.md`, `GET /models`).
#[test]
fn a_new_chat_on_a_paired_computer_asks_for_a_model_when_the_one_chosen_there_is_gone() {
    use crate::peers_remote_new_chat as peers;
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = peers::launch("Studio project");
    add_proxy(&mut mac_b);
    mac_b.h.update(|s, _| s.choose_model(PROXY, "proxy-model"));
    mac_b.pump();
    remove_provider(&mac_b.state().services.stores, PROXY).expect("remove the provider");
    mac_b.h.update(|s, _| s.reload_providers());
    mac_b.pump();
    assert_eq!(saved_choice(&mac_b), pair(PROXY, "proxy-model"));
    let mut mac_a = peers::launch("Laptop project");
    let (_, label) = peers::new_chat_on_mac_b(&mut mac_a, &mut mac_b);
    let page = |a: &AppHarness| a.state().peers.active_new_chat.clone().expect("the new-chat page");
    peers::wait_both(&mut mac_a, &mut mac_b, "Mac B's models", |a, _| page(a).models.is_some());
    assert_eq!(page(&mac_a).model, None, "Mac A chose a model nobody chose");
    let reason = format!("Choose a model on {label} first.");
    peers::wait_both(&mut mac_a, &mut mac_b, "the reason", |a, _| {
        a.state().composer_snap.readiness_message.as_deref() == Some(reason.as_str())
    });
    assert!(mac_a.button(&format!("Model on {label}: Choose a model")).is_some());
    mac_a.send("Nobody chose LM Studio for this.");
    for _ in 0..100 {
        mac_a.pump();
        mac_b.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    assert_eq!(asked(&mac_b, "Nobody chose LM Studio"), 0, "the prompt went to another provider");

    mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MODEL_TRIGGER_KEY);
    mac_a.wait_until("the model menu", |a| !a.all("menuitemradio").is_empty());
    let first = mac_a.all("menuitemradio")[0].name().expect("a model").to_owned();
    mac_a.click_role("menuitemradio", &first);
    mac_a.wait_until("the page to be ready", |a| a.state().composer_snap.ready);
    mac_a.h.focus("composer-input");
    mac_a.press("Enter");
    peers::wait_both(&mut mac_a, &mut mac_b, "the chat on Mac B", |a, b| {
        a.h.by_key("remote-chat-view").is_some() && asked(b, "Nobody chose LM Studio") > 0
    });
}

/// The tools the request that carries `prompt` offered, declared or behind `load_tools`, once it
/// was sent.
fn tools_offered(app: &AppHarness, prompt: &str) -> Option<Vec<String>> {
    let requests = app.provider.requests();
    let request = requests
        .iter()
        .find(|request| request.body.get("tools").is_some() && aiden_json::to_string(&request.body).contains(prompt))?;
    let tools = request.body.get("tools").and_then(Value::as_array)?;
    let functions = || tools.iter().filter_map(|tool| tool.get("function"));
    let text = |function: &Value, key: &str| function.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut offered: Vec<String> = functions().map(|function| text(function, "name")).collect();
    for catalog in functions().filter(|function| text(function, "name") == "load_tools") {
        let listed = text(catalog, "description");
        let names = listed.lines().filter_map(|line| line.trim().strip_prefix("- ")?.split_once(':'));
        offered.extend(names.map(|(name, _)| name.to_owned()));
    }
    Some(offered)
}

/// rust-only: chat ids say nothing about which app they come from, and the tests run many apps in
/// one process. A task that runs in one app takes no tool from a turn of another.
#[test]
fn a_task_in_another_app_takes_no_tool_from_a_turn_in_a_chat_of_the_same_id() {
    let mut here = launched();
    send_and_wait(&mut here, "A chat here.");
    let mut other = launched();
    send_and_wait(&mut other, "A chat there.");
    let chat = open_chat(&here);
    assert_eq!(open_chat(&other), chat, "the ids of the two apps repeat");

    let prompt = "Held task prompt.";
    let (task, _) = save_scheduled_task(&mut other, "Held task", prompt);
    let mut other = post_task_into(other, &task, &chat, None, |_| {});
    other.wait_until("the providers", |a| a.state().providers.loaded);
    let held = other.provider.enqueue_streamed_reply(prompt).expect("the task's reply");
    let id = task.clone();
    other.h.update(move |s, _| s.scheduled_run_now(id));
    other.wait_until("the task asks its model", |a| tools_offered(a, prompt).is_some());
    let of_task = tools_offered(&other, prompt).unwrap_or_default();
    assert!(!of_task.iter().any(|tool| tool == "subagent"), "a task starts no helpers: {of_task:?}");

    let question = "Which tools are there?";
    here.send(question);
    here.wait_until("this app asks its model", |a| tools_offered(a, question).is_some());
    let of_turn = tools_offered(&here, question).unwrap_or_default();
    assert!(of_turn.iter().any(|tool| tool == "subagent"), "the turn of a person has it: {of_turn:?}");

    held.push("Done.");
    held.finish(false);
    other.wait_until("the run", |a| recorded_runs(a, &task).iter().any(|run| run_field(run, "result").is_some()));
}
