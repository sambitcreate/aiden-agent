//! port-of: tests/e2e/workspace-panel.spec.ts

use aiden_desktop::environment_ui::{ENVIRONMENT_PANEL_KEY, ENVIRONMENT_RESIZE_KEY, ENVIRONMENT_SURFACE_MODE_KEY};
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

fn args_obj(pairs: &[(&str, &str)]) -> Object {
    let mut obj = Object::new();
    for (k, v) in pairs {
        obj.insert(*k, Value::from(*v));
    }
    obj
}

fn texts_under(app: &AppHarness, path: &str) -> String {
    let prefix = format!("{path}/");
    app.h
        .elements()
        .into_iter()
        .filter(|n| n.path == path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_environment_panel(app: &mut AppHarness) {
    let toggle = app.h.by_key(ENVIRONMENT_TOGGLE_KEY).expect("environment toggle button");
    app.h.click_node(&toggle);
    app.pump();
}

fn tab_names(app: &AppHarness) -> Vec<String> {
    let panel = app.role("complementary", "Environment work surface").expect("Environment work surface");
    app.within(&panel.info.path, "tab").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn separator_valuenow(app: &AppHarness) -> Option<f64> {
    fn find(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        match v {
            serde_json::Value::Array(items) => items.iter().find_map(|i| find(i, key)),
            serde_json::Value::Object(o) => o.values().find_map(|i| find(i, key)),
            _ => None,
        }
    }
    find(&app.h.a11y(), ENVIRONMENT_RESIZE_KEY).and_then(|n| n["range"][0].as_f64())
}

/// ts: workspace launcher opens tools on demand and returns after closing the last tab
#[test]
fn workspace_launcher_opens_tools_on_demand_and_returns_after_closing_the_last_tab() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("Environment work surface");
    assert!(
        app.within(&panel.info.path, "tabpanel").iter().any(|n| n.name() == Some("New tab")),
        "New tab launcher visible"
    );

    let files_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Files"))
        .expect("Files launcher button");
    app.h.click_node(&files_btn);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    assert!(app.within(&panel.info.path, "tab").iter().any(|n| n.name() == Some("Files")));
    assert!(app.has_state("tab", "Files", "selected"));

    let new_tab_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab button");
    app.h.click_node(&new_tab_btn);
    app.pump();

    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let context_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Context"))
        .expect("Context launcher button");
    app.h.click_node(&context_btn);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let context_panel = app
        .within(&panel.info.path, "tabpanel")
        .into_iter()
        .find(|n| n.name() == Some("Context"))
        .expect("Context tabpanel");
    assert!(
        texts_under(&app, &context_panel.info.path).contains("Send a message"),
        "Context empty state prompts to send a message"
    );

    // Opening Files again focuses the existing Files tab without creating a duplicate.
    let new_tab_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab button");
    app.h.click_node(&new_tab_btn);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let files_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Files"))
        .expect("Files launcher button");
    app.h.click_node(&files_btn);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let files_tabs = app.within(&panel.info.path, "tab").into_iter().filter(|n| n.name() == Some("Files")).count();
    assert_eq!(files_tabs, 1);

    // Closing and reopening returns to the New tab launcher.
    let close_panel_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Close environment panel"))
        .expect("Close environment panel button");
    app.h.click_node(&close_panel_btn);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_none());

    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    assert!(
        app.within(&panel.info.path, "tabpanel").iter().any(|n| n.name() == Some("New tab")),
        "reopened panel starts on New tab launcher"
    );

    for width in [900.0_f32, 1600.0_f32] {
        app.resize((width, 900.0));
        let panel_node = app.h.by_key(ENVIRONMENT_PANEL_KEY).expect("panel visible at width");
        assert!(panel_node.info.rect[2] > 0.0 && panel_node.info.rect[2] <= width);
    }

    let mode = app.h.by_key(ENVIRONMENT_SURFACE_MODE_KEY).expect("surface mode marker");
    assert_eq!(mode.info.description.as_deref(), Some("tools-pinned"));
    let composer = app.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).expect("composer");
    let tools = app.h.by_key(ENVIRONMENT_PANEL_KEY).expect("panel");
    assert!(
        composer.info.rect[0] + composer.info.rect[2] <= tools.info.rect[0] + 1.0,
        "composer sits to the left of pinned panel: composer={:?}, tools={:?}",
        composer.info.rect,
        tools.info.rect
    );

    // Closing both real tabs returns to the single New tab launcher.
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let close_files = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Close Files tab"))
        .expect("Close Files tab");
    app.h.click_node(&close_files);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let close_context = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Close Context tab"))
        .expect("Close Context tab");
    app.h.click_node(&close_context);
    app.pump();

    assert_eq!(tab_names(&app), vec!["New tab".to_owned()]);
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    assert!(app.within(&panel.info.path, "tabpanel").iter().any(|n| n.name() == Some("New tab")));
}

/// ts: the Files panel shows the agent's edits and new files while it is open
#[test]
fn the_files_panel_shows_the_agents_edits_and_new_files_while_it_is_open() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    std::fs::write(workspace_dir.join("notes.md"), "first draft\n").expect("seed notes.md");
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));

    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let files_btn =
        app.within(&panel.info.path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&files_btn);
    app.pump();

    let tree = app.role("region", "Workspace files").expect("Workspace files region");
    let notes_btn = app
        .within(&tree.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("notes.md"))
        .expect("notes.md in tree");
    app.h.click_node(&notes_btn);
    app.pump();
    assert_eq!(app.state().environment_ui.file_editor.text, "first draft\n");
    assert!(app.role("textbox", "Edit notes.md").is_some());

    let prompt = "Files panel test: update my notes and add a list.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "edit_file".to_owned(),
                    arguments: args_obj(&[
                        ("path", "notes.md"),
                        ("old_string", "first draft"),
                        ("new_string", "second draft"),
                    ]),
                },
                ScriptedCall {
                    name: "write_file".to_owned(),
                    arguments: args_obj(&[("path", "added.md"), ("content", "- one\n")]),
                },
            ],
            final_text: "Updated notes.md and added added.md.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_until("tool scenario completed", |_| scenario.state().completed);
    assert_eq!(scenario.state().error, None);
    app.wait_until("Files panel updates live", |a| a.state().environment_ui.file_editor.text == "second draft\n");
    let tree = app.role("region", "Workspace files").expect("Workspace files region");
    assert!(
        app.within(&tree.info.path, "button").iter().any(|n| n.name() == Some("added.md")),
        "added.md appears in tree without manual refresh"
    );
}

/// ts: a file the Files panel couldn't open opens once the agent writes it
#[test]
fn a_file_the_files_panel_couldnt_open_opens_once_the_agent_writes_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    std::fs::write(workspace_dir.join("notes.md"), "first draft\n").expect("seed notes.md");
    std::fs::write(workspace_dir.join("plan.md"), "the plan\n").expect("seed plan.md");
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));

    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let files_btn =
        app.within(&panel.info.path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&files_btn);
    app.pump();

    let tree = app.role("region", "Workspace files").expect("Workspace files region");
    let plan_btn =
        app.within(&tree.info.path, "button").into_iter().find(|n| n.name() == Some("plan.md")).expect("plan.md");
    app.h.click_node(&plan_btn);
    app.pump();
    assert_eq!(app.state().environment_ui.file_editor.text, "the plan\n");

    // The tree still lists notes.md, but it is gone from disk when it is opened.
    std::fs::remove_file(workspace_dir.join("notes.md")).expect("delete notes.md");
    let tree = app.role("region", "Workspace files").expect("Workspace files region");
    let notes_btn =
        app.within(&tree.info.path, "button").into_iter().find(|n| n.name() == Some("notes.md")).expect("notes.md");
    app.h.click_node(&notes_btn);
    app.pump();
    assert!(app.button("Try again").is_some(), "Try again shown for missing file");

    let prompt = "Files panel test: write my notes again.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "write_file".to_owned(),
                arguments: args_obj(&[("path", "notes.md"), ("content", "rewritten\n")]),
            }],
            final_text: "Wrote notes.md.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_until("tool scenario completed", |_| scenario.state().completed);
    assert_eq!(scenario.state().error, None);
    app.wait_until("notes.md editor opens with rewritten content", |a| {
        a.role("textbox", "Edit notes.md").is_some() && a.state().environment_ui.file_editor.text == "rewritten\n"
    });
}

/// ts: Never ask writes and edits files on first use without saving a grant
#[test]
fn never_ask_writes_and_edits_files_on_first_use_without_saving_a_grant() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    app.finish_lm_studio_onboarding();

    // Set workspace approvalMode = "never" and clear macGrants.
    app.h.update(|s, _| {
        s.services
            .stores
            .local
            .mutate(|config| {
                if let Some(list) =
                    config.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut)
                {
                    for w in list.iter_mut() {
                        if w.get("id").and_then(Value::as_str) == Some(E2E_WORKSPACE_ID)
                            && let Some(obj) = w.as_object_mut()
                        {
                            obj.insert("approvalMode", Value::from("never"));
                            obj.remove("macGrants");
                        }
                    }
                }
                Ok(())
            })
            .expect("set workspace approvalMode=never");
        s.reload_workspaces();
        s.sync();
    });
    // `chat:approvalRules:add` with `{ target: { kind: "tool", tool: "write_file" }, decision: "ask" }`:
    // the rules page's own file (`approval-rules.json`, a Mac-wide rule) so Never ask must win over it.
    std::fs::write(
        app.paths().user_data.join("approval-rules.json"),
        r#"{"version":1,"rules":[{"id":"e2e-ask-write-file","target":{"kind":"tool","tool":"write_file"},"decision":"ask","owner":{"kind":"mac"},"createdAt":"2026-01-01T00:00:00.000Z"}]}"#,
    )
    .expect("seed approval rule");
    app.pump();
    assert!(
        app.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Approvals: Never ask"))),
        "Approvals: Never ask chip visible"
    );

    let created = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Create hello.txt with a greeting.".to_owned(),
            calls: vec![ScriptedCall {
                name: "write_file".to_owned(),
                arguments: args_obj(&[("path", "hello.txt"), ("content", "Hello\n")]),
            }],
            final_text: "The file is ready.".to_owned(),
        })
        .expect("enqueue created scenario");
    app.send("Create hello.txt with a greeting.");
    app.wait_for_reply("The file is ready.");
    assert_eq!(created.state().error, None);
    assert_eq!(std::fs::read_to_string(workspace_dir.join("hello.txt")).unwrap(), "Hello\n");
    assert!(app.role("region", "Change files on your Mac?").is_none());

    let edited = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Change the greeting in hello.txt.".to_owned(),
            calls: vec![ScriptedCall {
                name: "edit_file".to_owned(),
                arguments: args_obj(&[("path", "hello.txt"), ("old_string", "Hello"), ("new_string", "Hi")]),
            }],
            final_text: "The greeting is updated.".to_owned(),
        })
        .expect("enqueue edited scenario");
    app.send("Change the greeting in hello.txt.");
    app.wait_for_reply("The greeting is updated.");
    assert_eq!(edited.state().error, None);
    assert_eq!(std::fs::read_to_string(workspace_dir.join("hello.txt")).unwrap(), "Hi\n");
    assert!(app.role("region", "Change files on your Mac?").is_none());

    // Switch composer approvals chip to Ask.
    let mode_btn = app
        .all("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Approvals: Never ask")))
        .expect("Approvals: Never ask button");
    app.h.click_node(&mode_btn);
    app.pump();
    let ask_radio = app.role("radio", "Approvals: Ask").expect("Approvals: Ask radio");
    app.h.click_node(&ask_radio);
    app.pump();
    assert!(
        app.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Approvals: Ask."))),
        "Approvals chip switched to Ask"
    );

    let declined = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Change the greeting again.".to_owned(),
            calls: vec![ScriptedCall {
                name: "edit_file".to_owned(),
                arguments: args_obj(&[("path", "hello.txt"), ("old_string", "Hi"), ("new_string", "Hello again")]),
            }],
            final_text: "Handled the decision.".to_owned(),
        })
        .expect("enqueue declined scenario");
    app.send("Change the greeting again.");
    app.wait_until("approval card appears", |a| {
        a.all("button").iter().any(|n| n.name().is_some_and(|name| name.contains("Allow once")))
    });
    app.click_button("Deny");
    app.wait_until("declined scenario completes", |_| declined.state().completed);
    assert_eq!(declined.state().error, None);
    assert_eq!(std::fs::read_to_string(workspace_dir.join("hello.txt")).unwrap(), "Hi\n");
}

/// ts: Environment keeps its tabs, width and open state across a relaunch and answers its toggle command
#[test]
fn environment_keeps_its_tabs_width_and_open_state_across_a_relaunch_and_answers_its_toggle_command() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Remember the Environment tools in this saved chat.");
    app.wait_until("chat saved and settled", |a| {
        a.h.by_key("chat-title").is_some_and(|n| n.info.role == "button") && a.button("Stop generating").is_none()
    });

    app.resize((1600.0, 900.0));
    open_environment_panel(&mut app);
    let panel = app.h.by_key(ENVIRONMENT_PANEL_KEY).expect("panel visible");
    assert!(panel.info.rect[2] > 0.0);

    let panel_node = app.role("complementary", "Environment work surface").expect("panel");
    let files_btn =
        app.within(&panel_node.info.path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&files_btn);
    app.pump();
    let panel_node = app.role("complementary", "Environment work surface").expect("panel");
    let new_tab = app
        .within(&panel_node.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab");
    app.h.click_node(&new_tab);
    app.pump();
    let panel_node = app.role("complementary", "Environment work surface").expect("panel");
    let ctx_btn =
        app.within(&panel_node.info.path, "button").into_iter().find(|n| n.name() == Some("Context")).expect("Context");
    app.h.click_node(&ctx_btn);
    app.pump();

    assert_eq!(tab_names(&app), vec!["Files".to_owned(), "Context".to_owned()]);
    assert_eq!(separator_valuenow(&app), Some(560.0));
    app.h.focus(ENVIRONMENT_RESIZE_KEY);
    app.press("ArrowRight");
    assert_eq!(separator_valuenow(&app), Some(544.0));

    let mut app = app.relaunch();
    app.resize((1600.0, 900.0));
    let panel_node = app.role("complementary", "Environment work surface").expect("panel restored open");
    assert_eq!(tab_names(&app), vec!["Files".to_owned(), "Context".to_owned()]);
    assert!(app.within(&panel_node.info.path, "tabpanel").iter().any(|n| n.name() == Some("Context")));
    assert_eq!(separator_valuenow(&app), Some(544.0));

    // Select Files so reopening on New tab is a real oracle.
    let files_tab =
        app.within(&panel_node.info.path, "tab").into_iter().find(|n| n.name() == Some("Files")).expect("Files tab");
    app.h.click_node(&files_tab);
    app.pump();

    // Toggle closed then open via environment.toggle.
    app.h.update(|s, tx| {
        let kernel = s.kernel.clone();
        assert!(kernel.commands.dispatch(aiden_keymap::CommandId::EnvironmentToggle, s, tx));
    });
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_none());

    app.h.update(|s, tx| {
        let kernel = s.kernel.clone();
        assert!(kernel.commands.dispatch(aiden_keymap::CommandId::EnvironmentToggle, s, tx));
    });
    app.pump();
    let panel_node = app.role("complementary", "Environment work surface").expect("panel reopened");
    assert!(app.within(&panel_node.info.path, "tabpanel").iter().any(|n| n.name() == Some("New tab")));
    assert_eq!(tab_names(&app), vec!["Files".to_owned(), "Context".to_owned()]);
}

/// ts: the Environment panel mounts no Subagents panel when the capability is off
#[test]
fn the_environment_panel_mounts_no_subagents_panel_when_the_capability_is_off() {
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_env("AIDEN_SUBAGENTS_ENABLED", "0"),
    );
    app.finish_lm_studio_onboarding();
    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("Environment work surface");
    assert!(app.within(&panel.info.path, "tabpanel").iter().any(|n| n.name() == Some("New tab")));
    assert!(app.h.by_key("environment-subagents-panel").is_none());
}

/// Settings → Appearance from the Settings nav. Playwright's click scrolls the target into
/// view first, so the button is scrolled into view before it is clicked.
fn open_appearance(app: &mut AppHarness) {
    fn appearance(app: &AppHarness) -> aiden_rune_test::Node {
        let nav = app.role("navigation", "Settings").expect("Settings nav");
        app.within(&nav.info.path, "button")
            .into_iter()
            .find(|n| n.name() == Some("Appearance"))
            .expect("Appearance nav button")
    }
    if let Some(key) = appearance(app).info.key.clone() {
        app.h.update(|_, tx| tx.scroll_into_view(key));
        app.pump();
    }
    let node = appearance(app);
    app.h.click_node(&node);
    app.pump();
}

/// ts: context is available with the composer meter hidden and preference survives restart
#[test]
fn context_is_available_with_the_composer_meter_hidden_and_preference_survives_restart() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Context inspector test");
    app.wait_until("context usage meter visible", |a| {
        a.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Context usage,")))
    });

    app.click_button("Settings");
    open_appearance(&mut app);

    let pref = app.role("switch", "Show context usage in composer").expect("context meter switch");
    assert!(app.has_state("switch", "Show context usage in composer", "checked"));
    let pref_key = pref.key().to_owned();
    app.h.update(|_, tx| tx.scroll_into_view(pref_key));
    app.pump();
    app.click_role("switch", "Show context usage in composer");
    assert!(!app.has_state("switch", "Show context usage in composer", "checked"));

    app.click_button("Back to app");
    assert!(
        !app.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Context usage,"))),
        "composer context meter hidden"
    );

    open_environment_panel(&mut app);
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let ctx_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Context"))
        .expect("Context button");
    app.h.click_node(&ctx_btn);
    app.pump();

    let ctx_panel = app.role("tabpanel", "Context").expect("Context tabpanel");
    assert!(texts_under(&app, &ctx_panel.info.path).contains("Recorded usage"));
    let tile_grid = app
        .within(&ctx_panel.info.path, "img")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.contains("Free space")))
        .expect("Free space tile grid");
    let category_list = app
        .within(&ctx_panel.info.path, "list")
        .into_iter()
        .find(|n| n.name() == Some("Context by category"))
        .expect("Context by category list");
    assert!(
        (tile_grid.info.rect[2] - category_list.info.rect[2]).abs() <= 2.0,
        "tile grid width {} should match category list width {}",
        tile_grid.info.rect[2],
        category_list.info.rect[2]
    );

    let mut app = app.relaunch();
    assert!(
        !app.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Context usage,"))),
        "composer context meter stays hidden after relaunch"
    );
    app.click_button("Settings");
    open_appearance(&mut app);
    assert!(app.role("switch", "Show context usage in composer").is_some());
    assert!(!app.has_state("switch", "Show context usage in composer", "checked"));
}

/// ts: Quick View docks beside the chat on a narrower window and floats over it when there is no room
#[test]
fn quick_view_docks_beside_the_chat_on_a_narrower_window_and_floats_over_it_when_there_is_no_room() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let clearance = |a: &AppHarness| -> Option<f32> {
        let field = a.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY)?;
        let qv = a.h.by_key(aiden_desktop::environment_ui::QUICK_VIEW_SURFACE_KEY)?;
        Some((qv.info.rect[0] - (field.info.rect[0] + field.info.rect[2])).round())
    };

    app.resize((1400.0, 900.0));
    app.h.settle();
    let centered = app.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).expect("composer at 1400").info.rect;

    app.h.click(aiden_shell::top_bar::QUICK_VIEW_TOGGLE_KEY);
    app.h.settle();
    assert!(app.role("complementary", "Quick View").is_some());
    // The chat moves left just enough for the card to sit beside it.
    let gap = clearance(&app).expect("composer and Quick View rects");
    assert!(gap >= 0.0, "expected Quick View to sit beside composer at 1400px, clearance={gap}");
    let docked = app.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).expect("docked composer").info.rect;
    assert!(docked[0] < centered[0], "expected composer to move left: docked={} centered={}", docked[0], centered[0]);

    // Too narrow to dock without crushing the chat: the card floats over it.
    app.resize((1000.0, 900.0));
    app.h.settle();
    let narrow_gap = clearance(&app).expect("composer and Quick View rects at 1000");
    assert!(narrow_gap < 0.0, "expected Quick View to float over composer at 1000px, clearance={narrow_gap}");

    // Closing Quick View centers the chat again.
    app.resize((1400.0, 900.0));
    app.h.settle();
    app.h.click(aiden_shell::top_bar::QUICK_VIEW_TOGGLE_KEY);
    app.h.settle();
    assert!(app.role("complementary", "Quick View").is_none());
    let recentered = app.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).expect("recentered composer").info.rect;
    assert_eq!(recentered[0].round(), centered[0].round(), "closing Quick View centers composer again");
}

fn terminal_output_text(app: &AppHarness) -> String {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "log" && e.label.as_deref() == Some("Terminal output"))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn terminal_screen_keys(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with("terminal-screen-"))
        .collect()
}

fn terminal_drawer_node(app: &AppHarness) -> Option<rune::ElementInfo> {
    app.h
        .elements()
        .into_iter()
        .find(|e| !e.inert && !e.exiting && e.key.as_deref() == Some(aiden_desktop::terminal::TERMINAL_DRAWER_KEY))
}

fn open_terminal_ready(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    app.click_key(aiden_desktop::terminal::TERMINAL_TOGGLE_KEY);
    app.wait_until("terminal prompt rendered", |a| terminal_output_text(a).chars().any(|c| !c.is_whitespace()));
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::terminal::TERMINAL_INPUT_KEY));
}

fn run_terminal_command(app: &mut AppHarness, command: &str) {
    app.h.focus(aiden_desktop::terminal::TERMINAL_INPUT_KEY);
    app.type_text(command);
    app.press("Enter");
}

fn press_select_all(app: &mut AppHarness) {
    app.h.focus(aiden_desktop::terminal::TERMINAL_INPUT_KEY);
    app.press(if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+shift+a" });
}

fn press_scroll_key(app: &mut AppHarness, key: rune::Key, primary_mod: bool) {
    app.h.focus(aiden_desktop::terminal::TERMINAL_INPUT_KEY);
    app.h.rt.key(rune::KeyEvent {
        key,
        mods: rune::Mods {
            shift: true,
            cmd: primary_mod && cfg!(target_os = "macos"),
            ctrl: primary_mod && !cfg!(target_os = "macos"),
            ..rune::Mods::default()
        },
    });
    app.pump();
}

fn contains_word_300(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "300")
}

/// Attachment chips on screen whose text reads `Terminal 1 line(s) N(-M).txt`.
fn shown_terminal_attachments(app: &AppHarness) -> usize {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter(|e| e.text.as_deref().is_some_and(is_terminal_attachment_name))
        .count()
}

fn is_terminal_attachment_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("Terminal 1 line") else { return false };
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    let Some(rest) = rest.strip_prefix(' ') else { return false };
    let Some(digits) = rest.strip_suffix(".txt") else { return false };
    let mut parts = digits.split('-');
    let first_ok = parts.next().is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    let second_ok = match parts.next() {
        None => true,
        Some(p) => !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()),
    };
    first_ok && second_ok && parts.next().is_none()
}

/// ts: terminal docking retains the same live surface, screen state and shell
#[test]
fn terminal_docking_retains_the_same_live_surface_screen_state_and_shell() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, "export AIDEN_DOCK_CHECK=314159; echo ready-$AIDEN_DOCK_CHECK");
    app.wait_until("ready-314159 printed", |a| terminal_output_text(a).contains("ready-314159"));
    let original_pane_id = app.state().terminal.active_pane_id.expect("active pane id");
    let original_screens = terminal_screen_keys(&app);
    assert_eq!(original_screens.len(), 1);

    let move_side = app.button("Move terminal to side panel").expect("Move terminal to side panel button");
    app.h.click_node(&move_side);
    app.pump();
    let drawer = terminal_drawer_node(&app).expect("side drawer visible");
    assert_eq!(drawer.description.as_deref(), Some("side"));
    let panel = app.role("complementary", "Environment work surface").expect("Environment panel open");
    assert!(
        drawer.path.starts_with(&format!("{}/", panel.info.path)),
        "terminal drawer mounted inside Environment panel: drawer={} panel={}",
        drawer.path,
        panel.info.path
    );
    assert_eq!(app.state().terminal.active_pane_id, Some(original_pane_id));
    assert_eq!(terminal_screen_keys(&app), original_screens);

    let new_tab = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab");
    app.h.click_node(&new_tab);
    app.pump();
    assert!(terminal_drawer_node(&app).is_none(), "terminal hidden while New tab launcher is active");

    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let term_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Terminal")))
        .expect("Terminal launcher button");
    app.h.click_node(&term_btn);
    app.pump();
    assert!(terminal_drawer_node(&app).is_some(), "terminal revealed again");

    let move_bottom = app.button("Move terminal to bottom").expect("Move terminal to bottom button");
    app.h.click_node(&move_bottom);
    app.pump();
    let drawer = terminal_drawer_node(&app).expect("bottom drawer visible");
    assert_eq!(drawer.description.as_deref(), Some("bottom"));
    assert_eq!(app.state().terminal.active_pane_id, Some(original_pane_id));
    assert_eq!(terminal_screen_keys(&app), original_screens);

    run_terminal_command(&mut app, "echo still-$AIDEN_DOCK_CHECK");
    app.wait_until("still-314159 proves same shell", |a| terminal_output_text(a).contains("still-314159"));

    app.click_key(aiden_desktop::terminal::TERMINAL_SPLIT_H_KEY);
    assert_eq!(terminal_screen_keys(&app).len(), 2);

    let move_side = app.button("Move terminal to side panel").expect("Move terminal to side panel");
    app.h.click_node(&move_side);
    app.pump();
    assert_eq!(terminal_screen_keys(&app).len(), 2);

    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let close_term_tab = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Close Terminal tab"))
        .expect("Close Terminal tab");
    app.h.click_node(&close_term_tab);
    app.pump();
    assert!(terminal_drawer_node(&app).is_none());

    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let new_tab = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab");
    app.h.click_node(&new_tab);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let term_btn = app
        .within(&panel.info.path, "button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Terminal")))
        .expect("Terminal launcher button");
    app.h.click_node(&term_btn);
    app.pump();
    assert_eq!(terminal_screen_keys(&app).len(), 2, "split panes preserved after reopening Terminal tab");
}

/// ts: terminal screen reaches every edge of its area in both placements
#[test]
fn terminal_screen_reaches_every_edge_of_its_area_in_both_placements() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    let edge_gaps = |a: &AppHarness| -> (i32, i32, i32, i32) {
        let area = terminal_drawer_node(a).expect("drawer").rect;
        let header = a.h.by_key(aiden_desktop::terminal::TERMINAL_HEADER_KEY).expect("header").info.rect;
        let screen =
            a.h.elements()
                .into_iter()
                .find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("terminal-screen-")))
                .expect("screen")
                .rect;
        let top = (screen[1] - (header[1] + header[3])).round() as i32;
        let right = ((area[0] + area[2]) - (screen[0] + screen[2])).round() as i32;
        let bottom = ((area[1] + area[3]) - (screen[1] + screen[3])).round() as i32;
        let left = (screen[0] - area[0]).round() as i32;
        (top, right, bottom, left)
    };

    assert_eq!(edge_gaps(&app), (0, 0, 0, 0), "bottom terminal screen must reach every edge");
    assert_eq!(terminal_drawer_node(&app).expect("drawer").rect[3].round() as i32, 232);

    let move_side = app.button("Move terminal to side panel").expect("Move terminal to side panel");
    app.h.click_node(&move_side);
    app.pump();
    assert_eq!(terminal_drawer_node(&app).expect("side drawer").description.as_deref(), Some("side"));
    assert_eq!(edge_gaps(&app), (0, 0, 0, 0), "side terminal screen must reach every edge");
}

/// ts: a program's synchronized redraw appears whole, and an unfinished one still appears
#[test]
fn a_programs_synchronized_redraw_appears_whole_and_an_unfinished_one_still_appears() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(
        &mut app,
        r#"M=frame; printf "\033[?2026h$M-begun"; sleep 0.25; printf " $M-finished\033[?2026l\n""#,
    );
    let frames = std::cell::RefCell::new(Vec::new());
    app.wait_until("synchronized redraw completed", |a| {
        let out = terminal_output_text(a);
        frames.borrow_mut().push(out.clone());
        out.contains("frame-begun frame-finished")
    });
    let frames = frames.into_inner();
    let half_drawn: Vec<&String> =
        frames.iter().filter(|f| f.contains("frame-begun") && !f.contains("frame-finished")).collect();
    assert!(half_drawn.is_empty(), "synchronized redraw leaked partial frame: {half_drawn:?}");

    run_terminal_command(&mut app, r#"M=stuck; printf "\033[?2026h$M-output\n""#);
    app.wait_until("unfinished synchronized redraw flushed after timeout", |a| {
        terminal_output_text(a).contains("stuck-output")
    });
}

/// ts: back-to-back synchronized redraws still reach the screen
#[test]
fn back_to_back_synchronized_redraws_still_reach_the_screen() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(
        &mut app,
        r#"M=tick; printf "\033[?2026h"; for i in $(seq 1 40); do sleep 0.05; printf "$M-$i\n\033[?2026l\033[?2026h"; done"#,
    );
    app.wait_until("tick-3 reaches screen during back-to-back sync groups", |a| {
        terminal_output_text(a).contains("tick-3")
    });
}

/// ts: a hidden terminal keeps its output and shows it when revealed
#[test]
fn a_hidden_terminal_keeps_its_output_and_shows_it_when_revealed() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, r#"M=caught; sleep 0.8; echo "$M-up""#);
    app.click_key(aiden_desktop::terminal::TERMINAL_HIDE_KEY);
    app.advance_clock(200);
    app.wait_until("terminal hidden", |a| terminal_drawer_node(a).is_none());

    // Wait for the background shell command to finish while the drawer stays hidden.
    app.wait_until("hidden pane received caught-up", |a| {
        a.state().terminal.panes.first().is_some_and(|p| p.with_screen(|vt| vt.visible_text().contains("caught-up")))
    });

    app.click_key(aiden_desktop::terminal::TERMINAL_TOGGLE_KEY);
    app.wait_until("caught-up visible after revealing terminal", |a| terminal_output_text(a).contains("caught-up"));
}

/// ts: scrollback keys move through history without reaching the shell
#[test]
fn scrollback_keys_move_through_history_without_reaching_the_shell() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, r#"M=lines; seq 1 300; echo "$M-done"; sleep 60"#);
    app.wait_until("lines-done visible", |a| terminal_output_text(a).contains("lines-done"));

    press_scroll_key(&mut app, rune::Key::PageUp, false);
    assert!(!contains_word_300(&terminal_output_text(&app)), "Shift+PageUp should move above 300");

    press_scroll_key(&mut app, rune::Key::PageDown, false);
    assert!(contains_word_300(&terminal_output_text(&app)), "Shift+PageDown should return to 300");

    press_scroll_key(&mut app, rune::Key::Home, true);
    assert!(
        terminal_output_text(&app).contains("seq 1 300"),
        "Jump to top should show seq 1 300: {}",
        terminal_output_text(&app)
    );

    press_scroll_key(&mut app, rune::Key::End, true);
    assert!(contains_word_300(&terminal_output_text(&app)), "Jump to bottom should show 300 again");
}

/// ts: selected terminal output reaches the composer as an attachment
#[test]
fn selected_terminal_output_reaches_the_composer_as_an_attachment() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, r#"M=build; echo "$M-failed""#);
    app.wait_until("build-failed visible", |a| terminal_output_text(a).contains("build-failed"));
    assert!(app.button("Add to chat").is_none(), "Add to chat hidden before selection");

    // Select all and click the floating "Add to chat" action.
    let mut attached = false;
    for _ in 0..10 {
        press_select_all(&mut app);
        if let Some(btn) = app.button("Add to chat") {
            app.h.click_node(&btn);
            app.pump();
            if app.state().composer.attachments.iter().any(|att| is_terminal_attachment_name(att.name.as_str())) {
                attached = true;
                break;
            }
        }
        app.pump();
    }
    assert!(attached, "Add to chat should attach terminal selection");
    assert_eq!(shown_terminal_attachments(&app), 1, "the attachment shows in the composer");
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
    assert!(app.button("Add to chat").is_none());

    // Right-click menu offers the same action, disabled until there is a selection.
    let screen_key = terminal_screen_keys(&app).into_iter().next().expect("terminal screen");
    assert!(app.h.context_click(&screen_key));
    app.pump();
    let menu = app.role("menu", "Terminal menu").expect("context menu open");
    assert!(
        app.has_state("menuitem", "Add to chat", "disabled"),
        "Add to chat menuitem must be disabled with no selection"
    );

    let select_all_item = app
        .within(&menu.info.path, "menuitem")
        .into_iter()
        .find(|n| n.name() == Some("Select all"))
        .expect("Select all menuitem");
    app.h.click_node(&select_all_item);
    app.pump();

    assert!(app.h.context_click(&screen_key));
    app.pump();
    let menu = app.role("menu", "Terminal menu").expect("context menu reopened");
    let add_item = app
        .within(&menu.info.path, "menuitem")
        .into_iter()
        .find(|n| n.name() == Some("Add to chat"))
        .expect("Add to chat menuitem");
    assert!(!app.has_state("menuitem", "Add to chat", "disabled"), "Add to chat menuitem enabled after Select all");
    app.h.click_node(&add_item);
    app.pump();

    let count =
        app.state().composer.attachments.iter().filter(|att| is_terminal_attachment_name(att.name.as_str())).count();
    assert_eq!(count, 2);
    assert_eq!(shown_terminal_attachments(&app), 2, "both attachments show in the composer");
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
}

/// ts: a terminal program that reports the mouse keeps right-click
#[test]
fn a_terminal_program_that_reports_the_mouse_keeps_right_click() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, r#"M=mouse; printf "\033[?1000h$M-on\n""#);
    app.wait_until("mouse-on visible", |a| terminal_output_text(a).contains("mouse-on"));

    let screen_key = terminal_screen_keys(&app).into_iter().next().expect("terminal screen");
    assert!(app.h.context_click(&screen_key));
    app.pump();
    assert!(app.all("menu").is_empty(), "mouse-reporting program must suppress context menu");
}

/// ts: the selection action leaves when its text moves or goes away
#[test]
fn the_selection_action_leaves_when_its_text_moves_or_goes_away() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    run_terminal_command(&mut app, r#"M=lines; seq 1 300; echo "$M-done"; sleep 60"#);
    app.wait_until("lines-done visible", |a| terminal_output_text(a).contains("lines-done"));

    press_select_all(&mut app);
    assert!(app.button("Add to chat").is_some(), "Add to chat shown after Select all");
    press_scroll_key(&mut app, rune::Key::PageUp, false);
    assert!(app.button("Add to chat").is_none(), "Add to chat leaves after scrolling");

    press_select_all(&mut app);
    assert!(app.button("Add to chat").is_some(), "Add to chat shown after second Select all");
    app.click_key(aiden_desktop::terminal::TERMINAL_CLEAR_KEY);
    assert!(app.button("Add to chat").is_none(), "Add to chat leaves after clearing view");
}

/// ts: closing a terminal asks first only while a program is running
#[test]
fn closing_a_terminal_asks_first_only_while_a_program_is_running() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_terminal_ready(&mut app);

    let tab_has_sleep = |a: &AppHarness| -> bool {
        a.all("button")
            .into_iter()
            .any(|n| n.name().is_some_and(|name| name.starts_with("Terminal 1") && name.contains("sleep")))
    };

    run_terminal_command(&mut app, "sleep 60");
    app.wait_until("Terminal 1 tab shows running sleep", tab_has_sleep);

    let close_tab = app.button("Close Terminal 1").expect("Close Terminal 1 button");
    app.h.click_node(&close_tab);
    app.pump();

    let dialog = app.role("alertdialog", "Close Terminal 1?").expect("close confirm alertdialog");
    assert!(texts_under(&app, &dialog.info.path).contains("sleep is still running"));
    let cancel_btn = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Cancel"))
        .expect("Cancel button");
    app.h.click_node(&cancel_btn);
    app.pump();
    assert!(tab_has_sleep(&app), "Cancel keeps sleep running");

    // Interrupt sleep with Ctrl+C and verify the tab clears.
    let screen_key = terminal_screen_keys(&app).into_iter().next().expect("terminal screen");
    assert!(app.h.click(&screen_key));
    app.pump();
    app.h.focus(aiden_desktop::terminal::TERMINAL_INPUT_KEY);
    app.h.rt.key(rune::KeyEvent {
        key: rune::Key::Text("c".into()),
        mods: rune::Mods { ctrl: true, ..rune::Mods::default() },
    });
    app.pump();
    app.wait_until("sleep cleared after Ctrl+C", |a| !tab_has_sleep(a));

    // Run sleep again, confirm close in alertdialog -> tab closes.
    run_terminal_command(&mut app, "sleep 60");
    app.wait_until("sleep shown again", tab_has_sleep);
    let close_tab = app.button("Close Terminal 1").expect("Close Terminal 1 button");
    app.h.click_node(&close_tab);
    app.pump();
    let dialog = app.role("alertdialog", "Close Terminal 1?").expect("close confirm alertdialog");
    let confirm_btn = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Close terminal"))
        .expect("Close terminal button");
    app.h.click_node(&confirm_btn);
    app.pump();
    assert!(app.button("Close Terminal 1").is_none(), "Terminal 1 closed after confirming");

    // Open a brand new terminal and immediately close it without typing: no dialog!
    let new_btn = app.button("New terminal").expect("New terminal button in empty state");
    app.h.click_node(&new_btn);
    app.pump();
    assert_eq!(terminal_screen_keys(&app).len(), 1);
    let close_tab = app.button("Close Terminal 1").expect("Close Terminal 1 button");
    app.h.click_node(&close_tab);
    app.pump();
    assert!(app.button("Close Terminal 1").is_none(), "idle terminal closes immediately");
    assert!(app.all("alertdialog").is_empty(), "idle terminal close must not show alertdialog");
}
