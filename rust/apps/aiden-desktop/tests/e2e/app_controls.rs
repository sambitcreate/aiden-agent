//! port-of: tests/e2e/app-controls.spec.ts

use aiden_desktop::app_controls::app_control_revision;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, LM_STUDIO_PROVIDER_ID, Options, read_json};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

mod proposals;

fn call(name: &str, args: Value) -> ScriptedCall {
    let arguments = args.as_object().cloned().unwrap_or_else(Object::new);
    ScriptedCall { name: name.to_owned(), arguments }
}

fn read_settings(app: &AppHarness) -> Value {
    read_json(&app.paths().user_data.join("settings.json"))
}

fn mutate_settings(app: &mut AppHarness, f: impl FnOnce(&mut Object) + Send + 'static) {
    app.h.update(|s, _| {
        s.services
            .stores
            .settings
            .mutate(move |doc| {
                let root = doc.as_object_mut().expect("settings root");
                if !root.contains_key("settings") {
                    root.insert("settings", Value::Object(Object::new()));
                }
                let inner = root.get_mut("settings").and_then(Value::as_object_mut).expect("settings object");
                f(inner);
                Ok(())
            })
            .expect("settings:set");
        s.reload_settings();
        s.sync();
    });
}

/// ts: owned help and inert settings cards work with no workspace file access; clicks save without inference
#[test]
fn owned_help_and_inert_settings_cards_work_with_no_workspace_file_access_clicks_save_without_inference() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("none"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("memoryEnabled", Value::Bool(true));
        s.insert("appControlPolicy", Value::from("safe"));
        s.insert("remoteAppControlsEnabled", Value::Bool(false));
    });
    assert_eq!(app.state().workspace_permission_for(E2E_WORKSPACE_ID), "none");

    let prompt = "App control test: explain Aiden memory and show its settings and appearance here.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("aiden_help", json!({ "query": "memory" })),
                call("aiden_show_controls", json!({ "topic": "memory" })),
                call("aiden_show_controls", json!({ "topic": "appearance" })),
            ],
            final_text: "Your Aiden settings are below. Turning memory off keeps saved facts.".to_owned(),
        })
        .expect("enqueue tool scenario");
    app.fill(COMPOSER_INPUT_KEY, prompt);
    app.click_button("Send message");
    app.wait_until("memory controls card visible", |a| {
        scenario.state().completed && a.role("region", "memory controls").is_some()
    });
    let st = scenario.state();
    assert_eq!(st.error, None);
    assert_eq!(st.issued_tool_names, vec!["aiden_help", "aiden_show_controls", "aiden_show_controls"]);

    let mem_switch_name = app
        .all("switch")
        .into_iter()
        .find_map(|s| s.name().filter(|n| n.starts_with("Memory \u{2014} This ")).map(str::to_owned))
        .expect("Memory switch");
    assert!(app.has_state("switch", &mem_switch_name, "checked"));

    let model_requests = app.provider.requests().len();
    click_on_card(&mut app, "switch", &mem_switch_name);
    app.pump();
    assert!(!app.has_state("switch", &mem_switch_name, "checked"));
    assert!(app.has_text_containing("Saved"));
    assert_eq!(app.provider.requests().len(), model_requests, "click saves without inference");
    assert_eq!(
        read_settings(&app).get("settings").and_then(|s| s.get("memoryEnabled")).and_then(Value::as_bool),
        Some(false)
    );

    // Turning Memory back ON requires confirmation dialog.
    click_on_card(&mut app, "switch", &mem_switch_name);
    app.pump();
    assert!(app.role("dialog", "Change Memory?").is_some());
    app.click_button("Apply change");
    app.pump();
    assert!(app.has_state("switch", &mem_switch_name, "checked"));
    assert_eq!(app.provider.requests().len(), model_requests);

    // Appearance card Color mode -> Dark repaints live without inference.
    let mode_combo = app
        .all("combobox")
        .into_iter()
        .find_map(|c| c.name().filter(|n| n.starts_with("Color mode \u{2014} This ")).map(str::to_owned))
        .expect("Color mode combobox");
    click_on_card(&mut app, "combobox", &mode_combo);
    app.pump();
    app.click_role("option", "Dark");
    app.pump();
    assert!(app.state().applied.dark(), "window repaints dark without visiting Settings");
    assert_eq!(app.provider.requests().len(), model_requests);

    // Turn Memory off again and relaunch.
    click_on_card(&mut app, "switch", &mem_switch_name);
    app.pump();
    assert!(!app.has_state("switch", &mem_switch_name, "checked"));
    assert_eq!(app.provider.requests().len(), model_requests);

    let mut app = app.relaunch();
    let persisted = read_settings(&app);
    assert_eq!(persisted.get("settings").and_then(|s| s.get("memoryEnabled")).and_then(Value::as_bool), Some(false));
    assert_eq!(
        persisted.get("settings").and_then(|s| s.get("appearance")).and_then(|a| a.get("mode")).and_then(Value::as_str),
        Some("dark")
    );
    assert!(app.role("region", "memory controls").is_some());
    assert!(!app.has_state("switch", &mem_switch_name, "checked"));
    assert!(app.state().applied.dark());

    // Agent switches Aiden to light mode via aiden_set_preference.
    let theme_prompt = "App control test: switch Aiden to light mode.";
    let rev = app_control_revision(&persisted, "appearance.mode", None);
    let theme = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: theme_prompt.to_owned(),
            calls: vec![call(
                "aiden_set_preference",
                json!({
                    "control": "appearance.mode",
                    "value": "light",
                    "expectedRevision": rev,
                    "operationId": "e2e-theme-light",
                }),
            )],
            final_text: "Aiden is in light mode now.".to_owned(),
        })
        .expect("enqueue theme scenario");
    app.fill(COMPOSER_INPUT_KEY, theme_prompt);
    app.click_button("Send message");
    app.wait_until("theme scenario completed", |a| theme.state().completed && !a.state().applied.dark());
    let theme_st = theme.state();
    assert_eq!(theme_st.error, None);
    assert!(format!("{:?}", theme_st.results).contains("applied"));
    assert!(!app.state().applied.dark());

    // Agent opens provider settings via aiden_open.
    let nav_prompt = "App control test: open my provider settings.";
    let nav = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: nav_prompt.to_owned(),
            calls: vec![call("aiden_open", json!({ "destination": "providers" }))],
            final_text: "Opened provider settings.".to_owned(),
        })
        .expect("enqueue nav scenario");
    app.fill(COMPOSER_INPUT_KEY, nav_prompt);
    app.click_button("Send message");
    app.wait_until("Providers tab visible", |a| {
        nav.state().completed
            && a.role("heading", "Models & Providers").is_some()
            && a.has_state("tab", "Providers", "selected")
    });
    let nav_st = nav.state();
    assert_eq!(nav_st.error, None);
    let results_str = format!("{:?}", nav_st.results);
    assert!(results_str.contains("opened"));
    assert!(!results_str.contains("unavailable"));
}

/// ts: turning Skills off from chat finishes that reply and applies from the next skill call
#[test]
fn turning_skills_off_from_chat_finishes_that_reply_and_applies_from_the_next_skill_call() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("appControlPolicy", Value::from("safe"));
        s.insert("skillsEnabled", Value::Bool(true));
    });
    let settings = read_settings(&app);
    let rev = app_control_revision(&settings, "skills.enabled", None);
    let prompt = "App control test: turn skills off.";
    let reply = "Skills are off from your next message.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call(
                "aiden_set_preference",
                json!({
                    "control": "skills.enabled",
                    "value": false,
                    "expectedRevision": rev,
                    "operationId": "e2e-skills-off",
                }),
            )],
            final_text: reply.to_owned(),
        })
        .expect("enqueue skills scenario");
    app.fill(COMPOSER_INPUT_KEY, prompt);
    app.click_button("Send message");
    app.wait_until("skills off reply finished", |a| scenario.state().completed && a.has_text_containing(reply));
    let st = scenario.state();
    assert_eq!(st.error, None);
    assert!(format!("{:?}", st.results).contains("applied"), "{:?}", st.results);
    assert_eq!(
        read_settings(&app).get("settings").and_then(|s| s.get("skillsEnabled")).and_then(Value::as_bool),
        Some(false)
    );
}

/// ts: Aiden changes the color theme and the model for new chats from chat, and the app follows at once
#[test]
fn aiden_changes_the_color_theme_and_the_model_for_new_chats_from_chat_and_the_app_follows_at_once() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("appControlPolicy", Value::from("safe"));
    });
    // A second ready model so there is somewhere to switch to (TS `providers:save`).
    app.h.update(|s, _| {
        let providers = aiden_desktop::providers::load_providers(&s.services.stores, &|_| true).expect("providers");
        let mut lm_studio =
            providers.into_iter().find(|p| p.id == LM_STUDIO_PROVIDER_ID).expect("the LM Studio provider");
        lm_studio.models.push("aiden-e2e-second".to_owned());
        aiden_desktop::providers::save_provider(&s.services.stores, &lm_studio).expect("providers:save");
    });
    let settings = read_settings(&app);
    let theme_rev = app_control_revision(&settings, "appearance.theme", None);
    let model_rev = app_control_revision(&settings, "models.newChat", None);
    let prompt = "App control test: use the Moss theme and the second model for new chats.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call(
                    "aiden_set_preference",
                    json!({
                        "control": "appearance.theme",
                        "value": "moss",
                        "expectedRevision": theme_rev,
                        "operationId": "e2e-theme-moss",
                    }),
                ),
                call(
                    "aiden_set_preference",
                    json!({
                        "control": "models.newChat",
                        "value": format!("{LM_STUDIO_PROVIDER_ID}::aiden-e2e-second"),
                        "expectedRevision": model_rev,
                        "operationId": "e2e-new-chat-model",
                    }),
                ),
            ],
            final_text: "Done: Moss theme, and new chats use the second model.".to_owned(),
        })
        .expect("enqueue moss scenario");
    app.fill(COMPOSER_INPUT_KEY, prompt);
    app.click_button("Send message");
    app.wait_until("moss theme applied", |a| {
        scenario.state().completed
            && a.state().appearance.light.preset == aiden_theme::ThemeSelection::Preset(aiden_theme::PresetId::Moss)
    });
    let st = scenario.state();
    assert_eq!(st.error, None);
    assert!(!format!("{:?}", st.results).contains("error"));
    assert_eq!(app.state().appearance.light.preset, aiden_theme::ThemeSelection::Preset(aiden_theme::PresetId::Moss));
    // The window's own new-chat model follows, without a reload.
    assert_eq!(
        aiden_desktop::ui_state::load(app.state()).get("aiden-agent.model").and_then(Value::as_str),
        Some("aiden-e2e-second")
    );
    assert_eq!(
        read_settings(&app).get("settings").and_then(|s| s.get("lastModel")).and_then(Value::as_str),
        Some("aiden-e2e-second")
    );

    // Follow-up in this chat leaves lastModel alone.
    let follow_up = "App control test: thanks, one more question in this chat.";
    let reply = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: follow_up.to_owned(),
            calls: vec![],
            final_text: "Sure.".to_owned(),
        })
        .expect("enqueue follow-up");
    app.fill(COMPOSER_INPUT_KEY, follow_up);
    app.click_button("Send message");
    app.wait_until("follow-up reply", |_| reply.state().completed);
    assert_eq!(
        read_settings(&app).get("settings").and_then(|s| s.get("lastModel")).and_then(Value::as_str),
        Some("aiden-e2e-second")
    );
    assert_eq!(
        aiden_desktop::ui_state::load(app.state()).get("aiden-agent.model").and_then(Value::as_str),
        Some("aiden-e2e-second")
    );
}

/// Scrolls the transcript to a control of a card, as a person does, until it rests there.
fn show_on_card(app: &mut AppHarness, role: &str, name: &str) {
    let key = app.role(role, name).unwrap_or_else(|| panic!("no {role} {name}")).key().to_owned();
    app.h.update(|_, tx| tx.scroll_center(key));
    let seen = std::cell::Cell::new([f32::NAN; 4]);
    app.wait_until(name, |a| {
        a.role(role, name).is_some_and(|node| seen.replace(node.info.rect) == node.info.rect && a.hittable(&node))
    });
}

/// Clicks a control of a card. `click_role` alone scrolls it to the nearest edge, which is under the
/// chat's toolbar.
fn click_on_card(app: &mut AppHarness, role: &str, name: &str) {
    show_on_card(app, role, name);
    app.click_role(role, name);
}

/// Sends `prompt`, plays `calls` and waits for the reply; what each call was answered.
fn play(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>, reply: &str) -> Vec<String> {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: reply.to_owned() })
        .expect("enqueue the scenario");
    // Someone who read further up stays there (`chat-pane.tsx:5625` at main).
    app.h.update(|_, tx| tx.scroll_to_bottom_instant(aiden_feature_transcript::list::SCROLL_KEY));
    app.fill(COMPOSER_INPUT_KEY, prompt);
    app.click_button("Send message");
    app.wait_until(reply, |a| {
        scenario.state().completed && a.has_text_containing(reply) && a.state().turns.live.is_empty()
    });
    let played = scenario.state();
    assert_eq!(played.error, None);
    played.results.iter().map(|(_, answer)| aiden_json::to_string(answer)).collect()
}

fn control(app: &AppHarness, role: &str, name: &str) -> String {
    let starts = format!("{name} \u{2014} This ");
    app.all(role)
        .into_iter()
        .find_map(|node| node.name().filter(|shown| shown.starts_with(&starts)).map(str::to_owned))
        .unwrap_or_else(|| panic!("no {role} {name}"))
}

/// The rest of the Appearance controls (`app-controls-core.test.ts:171-260` at main): the chat's
/// cards show and save them, and the window follows without Settings being opened.
#[test]
fn every_appearance_control_works_from_a_chats_cards() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("appControlPolicy", Value::from("safe"));
    });
    let shown = play(
        &mut app,
        "App control test: show me every look setting.",
        vec![
            call("aiden_show_controls", json!({ "topic": "appearance" })),
            call("aiden_show_controls", json!({ "topic": "appearance-details" })),
        ],
        "Both cards are below.",
    );
    assert!(shown.iter().all(|answer| !answer.contains("error")), "{shown:?}");
    assert!(app.role("region", "appearance controls").is_some());
    assert!(app.role("region", "appearance-details controls").is_some());

    // Pointer cursors: the hand over a control, in this window, at once.
    let cursors = control(&app, "switch", "Pointer cursors");
    click_on_card(&mut app, "switch", &cursors);
    app.pump();
    assert!(app.has_state("switch", &cursors, "checked"));
    assert!(app.state().appearance.pointer_cursors, "the window follows the card");
    show_on_card(&mut app, "switch", &cursors);
    let (x, y) = app.role("switch", &cursors).expect("the switch").center();
    app.h.rt.pointer_move(x, y);
    app.pump();
    assert_eq!(app.h.rt.cursor(), rune::Cursor::Pointer);

    let markers = control(&app, "combobox", "Diff markers");
    click_on_card(&mut app, "combobox", &markers);
    app.pump();
    app.click_role("option", "Color");
    app.pump();
    assert_eq!(app.state().appearance.diff_markers, aiden_theme::DiffMarkers::Color);

    // A colour is typed whole; Return saves it.
    let field = control(&app, "textbox", "Light accent");
    let key = app.role("textbox", &field).expect("the field").key().to_owned();
    app.h.focus(&key);
    app.h.press("mod+a");
    app.type_text("#085c3a");
    app.press("Enter");
    app.pump();
    let saved = read_settings(&app);
    let look = saved.get("settings").and_then(|s| s.get("appearance")).cloned().expect("the saved look");
    let accent = look.get("light").and_then(|v| v.get("accent")).and_then(Value::as_str).expect("the saved color");
    assert!(accent.eq_ignore_ascii_case("#085c3a"), "{accent}");
    assert_eq!(look.get("diffMarkers").and_then(Value::as_str), Some("color"));
    assert_eq!(look.get("pointerCursors").and_then(Value::as_bool), Some(true));
    assert!(app.all("dialog").is_empty(), "no look needs a second question");

    // Aiden sets one itself, and the open card follows.
    let revision = app_control_revision(&read_settings(&app), "appearance.pointerCursors", None);
    let set = json!({
        "control": "appearance.pointerCursors",
        "value": false,
        "expectedRevision": revision,
        "operationId": "e2e-cursors-off",
    });
    let answers =
        play(&mut app, "App control test: cursors off.", vec![call("aiden_set_preference", set)], "Cursors are off.");
    assert!(answers[0].contains("applied"), "{answers:?}");
    assert!(!app.state().appearance.pointer_cursors);
}

/// `app-controls-core.test.ts` at main ("one call shows the card"): what only the person's click may
/// do puts the card in the reply at once, and nothing is saved until they click.
#[test]
fn a_change_that_needs_a_click_shows_its_card_in_one_call() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("appControlPolicy", Value::from("ask"));
    });
    let revision = app_control_revision(&read_settings(&app), "appearance.mode", None);
    let set = json!({
        "control": "appearance.mode",
        "value": "dark",
        "expectedRevision": revision,
        "operationId": "e2e-ask-dark",
    });
    let answers =
        play(&mut app, "App control test: go dark.", vec![call("aiden_set_preference", set)], "Click to confirm.");
    assert!(answers[0].contains("foreground_required") && answers[0].contains("one-click"), "{answers:?}");
    assert!(app.role("region", "appearance controls").is_some(), "the card is there without a second call");
    assert!(!app.state().applied.dark(), "nothing changed yet");
}

/// rust-only: every call puts its own card in its own reply, for the workspace the chat is in at that
/// time (`aiden-app-tools.ts` `present` at main), and a card of the workspace the chat left changes nothing
#[test]
fn a_card_asked_for_again_after_the_chat_moved_changes_only_the_new_workspace() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    mutate_settings(&mut app, |s| {
        s.insert("appControlPolicy", Value::from("safe"));
    });
    let show = |topic: &str| call("aiden_show_controls", json!({ "topic": topic }));
    let state = call("aiden_get_state", json!({ "topic": "memory" }));
    let answers = play(&mut app, "Show my memory settings.", vec![state, show("memory")], "The first card.");
    // Main tells the agent what it runs on (`llm-client.ts:4256`).
    let runs_on =
        format!("\\\"providerId\\\":\\\"{LM_STUDIO_PROVIDER_ID}\\\",\\\"modelId\\\":\\\"{}", aiden_e2e::E2E_MODEL_ID);
    assert!(answers[0].contains(&runs_on), "{answers:?}");

    let chat_id = app.state().open_chat_id().expect("the open chat").to_owned();
    let mut other = String::new();
    app.h.update(|s, _| {
        other = aiden_desktop::workspaces::create(s, "Another workspace", None).expect("another workspace");
        s.move_empty_chat_to_workspace(&chat_id, &other).expect("the chat moves");
    });
    app.pump();
    assert!(app.role("region", "memory controls").is_some(), "the card stays where it was shown");
    assert!(app.all("switch").iter().all(|node| !node.name().unwrap_or_default().starts_with("Workspace memory")));
    assert!(app.has_text_containing("These settings are for “Aiden E2E workspace”"));

    play(&mut app, "Show them again.", vec![show("memory")], "The second card.");
    let cards = app.all("region").into_iter().filter(|node| node.name() == Some("memory controls")).count();
    assert_eq!(cards, 2);
    let memory_of = |app: &AppHarness, id: &str| {
        let local = app.state().services.stores.local.load().expect("the workspaces");
        let listed = local.get("workspaces").and_then(Value::as_array).cloned().expect("a list");
        let found = listed.iter().find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id));
        found.expect("the workspace").get("memoryEnabled").and_then(Value::as_bool)
    };
    let before = memory_of(&app, E2E_WORKSPACE_ID);
    let workspace_memory: Vec<String> = app
        .all("switch")
        .iter()
        .filter_map(|node| node.name().filter(|name| name.starts_with("Workspace memory")).map(str::to_owned))
        .collect();
    assert_eq!(workspace_memory.len(), 1, "{workspace_memory:?}");
    let on = app.has_state("switch", &workspace_memory[0], "checked");
    click_on_card(&mut app, "switch", &workspace_memory[0]);
    app.pump();
    if app.button("Apply change").is_some() {
        app.click_button("Apply change");
    }
    app.wait_until("the change is saved", |app| memory_of(app, &other) == Some(!on));
    assert_eq!(memory_of(&app, E2E_WORKSPACE_ID), before, "the first workspace keeps its setting");
}
