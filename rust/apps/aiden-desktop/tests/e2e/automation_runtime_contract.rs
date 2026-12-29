//! port-of: main/services/assistant/automation-runtime-contract.test.ts
//!
//! The tool list each kind of turn really sends to the model.

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::ScheduledViewHost as _;

/// The tools declared by the requests whose body contains `needle`.
fn declared_tools(app: &AppHarness, needle: &str) -> Vec<String> {
    let mut names: Vec<String> = app
        .provider
        .requests()
        .iter()
        .map(|request| aiden_json::to_string(&request.body))
        .filter(|body| body.contains(needle))
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        .flat_map(|body| body["tools"].as_array().cloned().unwrap_or_default())
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// ts: ordinary chats can inspect project and MCP identities before scheduling external work
#[test]
fn ordinary_chats_can_inspect_project_and_mcp_identities_before_scheduling_external_work() {
    const IDENTITY_TOOLS: [&str; 3] = ["list_projects", "list_mcp_servers", "schedule_task"];
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let question = "Which projects can an automation use?";
    let scenario = app
        .provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: question.to_owned(),
            calls: vec![aiden_e2e::ScriptedCall {
                name: "list_projects".to_owned(),
                arguments: aiden_json::Object::new(),
            }],
            final_text: "Website.".to_owned(),
        })
        .expect("enqueue the listing");
    app.send(question);
    app.wait_until("the listing turn", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    let listed = state.results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(listed.contains("Website"), "{listed}");
    assert!(!listed.contains("folderPath"), "a listing never names the folder: {listed}");
    // The two the model loads first are named in the `load_tools` catalog
    // (ts: main/services/on-demand-tools.ts).
    let ordinary = reachable_tools(&app, question);
    for name in IDENTITY_TOOLS {
        assert!(ordinary.iter().any(|tool| tool == name), "missing {name}: {ordinary:?}");
    }

    let prompt = "Scheduled e2e: a background run.";
    let (task_id, _) = save_scheduled_task(&mut app, "Background", prompt);
    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the run", |a| !recorded_runs(a, &task_id).is_empty());
    let background = reachable_tools(&app, prompt);
    assert!(!background.is_empty(), "the run declared tools");
    for name in IDENTITY_TOOLS {
        assert!(!background.iter().any(|tool| tool == name), "{name} offered to a background run");
    }
}

/// The tools the turn that sent `prompt` could reach: the declared ones, and those the `load_tools`
/// catalog (`- <name>: <summary>`) names. Empty until the turn's request arrives: the title request
/// repeats the prompt too, but declares no tools.
fn reachable_tools(app: &AppHarness, prompt: &str) -> Vec<String> {
    let mut names = declared_tools(app, prompt);
    for request in app.provider.requests() {
        let body = aiden_json::to_string(&request.body);
        if !body.contains(prompt) {
            continue;
        }
        let body: serde_json::Value = serde_json::from_str(&body).expect("a JSON request");
        for tool in body["tools"].as_array().into_iter().flatten() {
            if tool["function"]["name"] == "load_tools" {
                let catalog = tool["function"]["description"].as_str().unwrap_or_default();
                names.extend(
                    catalog
                        .lines()
                        .filter_map(|line| line.strip_prefix("- ")?.split_once(':'))
                        .map(|(name, _)| name.to_owned()),
                );
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// rust-only: a read-only task in a Full access workspace reaches none of the tools that operate
/// Aiden, git or pull requests (`declaresAppTools`), that belong to ordinary chats
/// (`usageSource === "chat"`) or that need a window, while a chat there may use them all.
#[test]
fn a_read_only_run_in_a_full_access_workspace_cannot_change_git_pull_requests_or_aiden() {
    const CHAT_TOOLS: [&str; 19] = [
        "aiden_git",
        "pull_request",
        "aiden_manage_chats",
        "aiden_manage_mcp",
        "aiden_bots",
        "aiden_set_preference",
        "background_job",
        "follow_pull_request",
        "check_back",
        "child_chats",
        "propose_goal",
        "workspace_artifact",
        "browser",
        "remember_fact",
        "terminal_panel",
        "aiden_window",
        "aiden_voice",
        "create_images_studio",
        "design_mode",
    ];
    let offered = |app: &AppHarness, prompt: &str| -> Vec<&'static str> {
        let reachable = reachable_tools(app, prompt);
        assert!(!reachable.is_empty(), "{prompt:?} reached the model with tools");
        CHAT_TOOLS.into_iter().filter(|name| reachable.iter().any(|tool| tool == name)).collect()
    };
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Website").with_workspace_permission("full").with_own_ids(0x291),
    );
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&aiden_json::json!({ "memoryEnabled": true })).expect("memory setting");
        s.reload_settings();
    });
    app.pump();
    let question = "What changed in this project?";
    app.send(question);
    app.wait_until("the chat's answer", |a| {
        !reachable_tools(a, question).is_empty() && a.state().turns.live.is_empty()
    });
    assert_eq!(offered(&app, question), CHAT_TOOLS, "a chat may use them");

    let prompt = "Scheduled e2e: read the project.";
    let (task_id, _) = save_scheduled_task(&mut app, "Read the project", prompt);
    let workspace_id = app.state().composer_snap.active_workspace_id.clone().expect("the open workspace");
    let id = task_id.clone();
    let mut app = app.relaunch_with(move |profile| {
        let path = profile.paths.user_data.join("schedules.json");
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
        let tasks = file["tasks"].as_array_mut().expect("tasks");
        let task = tasks.iter_mut().find(|t| t["id"] == id.as_str()).and_then(|t| t.as_object_mut()).expect("task");
        task.insert("permission".into(), "read-only".into());
        task.insert("workspaceId".into(), workspace_id.as_str().into());
        std::fs::write(&path, serde_json::to_string(&file).expect("json")).expect("write schedules.json");
    });
    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the run", |a| !recorded_runs(a, &task_id).is_empty());
    assert_eq!(run_field(&recorded_runs(&app, &task_id)[0], "result"), Some("success"));
    let run = declared_tools(&app, prompt);
    assert!(run.iter().any(|tool| tool == "read_file"), "the run reads the project: {run:?}");
    assert!(!run.iter().any(|tool| tool == "write_file" || tool == "run_command"), "{run:?}");
    assert_eq!(offered(&app, prompt), Vec::<&str>::new());
}

/// rust-only: a task that posts into a chat whose design mode is on gets none of the canvas tools
/// (`designTurn.localRenderer`: no window owns a scheduled run), with Full access as with
/// Read-only, while the person's own message there has them.
#[test]
fn a_scheduled_run_in_a_design_chat_has_no_canvas_and_cannot_start_the_projects_app() {
    use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;

    const DESIGN_TOOLS: [&str; 6] =
        ["canvas_read", "canvas_place_frame", "design_system", "design_app", "design_inspect", "design_mode"];
    let offered = |app: &AppHarness, prompt: &str| -> Vec<&'static str> {
        let reachable = reachable_tools(app, prompt);
        DESIGN_TOOLS.into_iter().filter(|name| reachable.iter().any(|tool| tool == name)).collect()
    };
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Website").with_workspace_permission("full").with_own_ids(0x292),
    );
    app.finish_lm_studio_onboarding();
    app.send("Sketch the start page.");
    app.wait_until("the first answer", |a| a.state().open_chat_id().is_some() && a.state().turns.live.is_empty());
    let chat_id = app.state().open_chat_id().expect("a chat").to_owned();
    assert!(app.with_app(|s| s.set_chat_design_mode(&chat_id, true, DesignModeSource::Toggle)));
    app.pump();
    let question = "Put a note about the header on the canvas.";
    app.send(question);
    app.wait_until("the chat's answer", |a| {
        !reachable_tools(a, question).is_empty() && a.state().turns.live.is_empty()
    });
    assert_eq!(offered(&app, question), DESIGN_TOOLS, "the person's message has the canvas");

    for (permission, prompt) in
        [("read-only", "Scheduled e2e: look at the start page."), ("full", "Scheduled e2e: improve the start page.")]
    {
        let (task_id, _) = save_scheduled_task(&mut app, permission, prompt);
        let workspace_id = app.state().composer_snap.active_workspace_id.clone().expect("the open workspace");
        let (id, chat) = (task_id.clone(), chat_id.clone());
        app = app.relaunch_with(move |profile| {
            let path = profile.paths.user_data.join("schedules.json");
            let mut file: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
            let tasks = file["tasks"].as_array_mut().expect("tasks");
            let task = tasks.iter_mut().find(|t| t["id"] == id.as_str()).and_then(|t| t.as_object_mut()).expect("task");
            task.insert("permission".into(), permission.into());
            task.insert("workspaceId".into(), workspace_id.as_str().into());
            task.insert("originChatId".into(), chat.as_str().into());
            std::fs::write(&path, serde_json::to_string(&file).expect("json")).expect("write schedules.json");
        });
        let id = task_id.clone();
        app.h.update(|s, _| s.scheduled_run_now(id.clone()));
        app.wait_until("the run", |a| !recorded_runs(a, &task_id).is_empty());
        let run = &recorded_runs(&app, &task_id)[0];
        assert_eq!(run_field(run, "result"), Some("success"));
        assert_eq!(run_field(run, "chatId"), Some(chat_id.as_str()), "it ran in the design chat: {run:?}");
        let tools = reachable_tools(&app, prompt);
        assert!(tools.iter().any(|tool| tool == "read_file"), "the run reads the project: {tools:?}");
        assert_eq!(offered(&app, prompt), Vec::<&str>::new(), "{permission}");
    }
}

/// rust-only: "Chats can start other chats" (`settings.childChats`) decides whether a chat has
/// `child_chats`, from its next message on.
#[test]
fn chats_cannot_start_chats_once_the_person_turned_it_off() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    let mut offered = |question: &str, setting: Option<bool>| {
        if let Some(on) = setting {
            app.h.update(|s, _| {
                s.services.settings.set(&aiden_json::json!({ "childChats": on })).expect("the switch is saved");
                s.reload_settings();
            });
        }
        app.send(question);
        app.wait_until("the answer", |a| !reachable_tools(a, question).is_empty() && a.state().turns.live.is_empty());
        app.click_button("New chat in Website");
        app.pump();
        reachable_tools(&app, question).iter().any(|tool| tool == "child_chats")
    };
    assert!(offered("What is in this folder?", None), "on until the person turns it off");
    assert!(!offered("What changed here yesterday?", Some(false)), "off");
    assert!(offered("What is left to do here?", Some(true)), "on again");
}

/// rust-only: a project automation the Assistant made runs with its folder's coding tools and the
/// lane every project turn gets (`codemode`, `tool_search`, its own history), and not at all once the provider connection the person approved has changed.
#[test]
fn an_assistant_project_automation_runs_with_its_folder_tools_on_its_approved_provider_only() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: check the project.";
    let (task_id, _) = save_scheduled_task(&mut app, "Project check", prompt);
    let stored = app.h.state().scheduled_view_state().tasks.iter().find(|t| t.id == task_id).cloned().expect("task");
    let provider_id = stored.provider_id.expect("the task pins its provider");
    let provider = app.state().services.providers.get(&provider_id).expect("the provider");
    let fingerprint = aiden_schedule::scheduled_provider_fingerprint(&aiden_schedule::ProviderBindingInput {
        id: &provider.id,
        kind: &provider.kind,
        label: &provider.label,
        base_url: &provider.base_url,
        needs_key: provider.needs_key,
        deployment: provider.deployment.as_deref(),
        is_builtin: provider.is_builtin.unwrap_or(false),
    });
    let workspace_id = app.state().composer_snap.active_workspace_id.clone().expect("the open workspace");
    let become_automation = |app: AppHarness, fingerprint: String| {
        let (id, workspace_id) = (task_id.clone(), workspace_id.clone());
        app.relaunch_with(move |profile| {
            let path = profile.paths.user_data.join("schedules.json");
            let mut file: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
            let tasks = file["tasks"].as_array_mut().expect("tasks");
            let task = tasks.iter_mut().find(|t| t["id"] == id.as_str()).and_then(|t| t.as_object_mut()).expect("task");
            task.insert("executionProfile".into(), "assistant".into());
            task.insert("permission".into(), "full".into());
            task.insert("workspaceId".into(), workspace_id.as_str().into());
            task.insert("mcpServerIds".into(), serde_json::json!([]));
            task.insert("providerFingerprint".into(), fingerprint.as_str().into());
            std::fs::write(&path, serde_json::to_string(&file).expect("json")).expect("write schedules.json");
        })
    };
    let run = |app: &mut AppHarness, count: usize| {
        let id = task_id.clone();
        app.h.update(|s, _| s.scheduled_run_now(id.clone()));
        app.wait_until("the run to be recorded", |a| recorded_runs(a, &task_id).len() == count);
    };

    let mut app = become_automation(app, "0".repeat(64));
    run(&mut app, 1);
    let refused = recorded_runs(&app, &task_id);
    assert_eq!(run_field(&refused[0], "result"), Some("error"), "{refused:?}");
    let error = run_field(&refused[0], "error").unwrap_or_default();
    assert!(error.contains("approved provider connection changed"), "{error}");
    assert!(declared_tools(&app, prompt).is_empty(), "nothing was sent to the changed provider");

    let mut app = become_automation(app, fingerprint);
    run(&mut app, 2);
    assert!(recorded_runs(&app, &task_id).iter().any(|run| run_field(run, "result") == Some("success")));
    // Its own history (`vcc_recall`) is held back behind `load_tools` (ts: main/services/on-demand-tools.ts:71).
    assert_eq!(
        reachable_tools(&app, prompt),
        [
            "codemode",
            "edit_file",
            "glob",
            "grep",
            "list_dir",
            "load_tools",
            "read_file",
            "run_command",
            "tool_search",
            "vcc_recall",
            "write_file"
        ]
    );
}

/// rust-only: a run of a routine with chosen connectors fails with the name of the one that is away,
/// before the model is asked, and the next run has its tools as soon as it is back (`strict` in
/// tools.ts:34 and mcp-tool-discovery-core.ts:155)
#[test]
fn a_run_with_chosen_connectors_fails_with_the_name_of_the_one_that_is_away() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let connector = crate::mcp_turn::ShellConnector::add_that_needs_to_be_ready(&app);
    let prompt = "Scheduled e2e: echo the news.";
    let (task_id, _) = save_scheduled_task(&mut app, "Echo the news", prompt);
    let mut app = relaunch_with_connector(app, &task_id);
    let run = |app: &mut AppHarness, count: usize| {
        let id = task_id.clone();
        app.h.update(|s, _| s.scheduled_run_now(id.clone()));
        app.wait_until("the run to be recorded", |a| recorded_runs(a, &task_id).len() == count);
        let runs = recorded_runs(app, &task_id);
        let newest = runs.first().expect("the newest run");
        (run_field(newest, "result").map(str::to_owned), run_field(newest, "error").unwrap_or_default().to_owned())
    };

    let (result, error) = run(&mut app, 1);
    assert_eq!(result.as_deref(), Some("error"), "{error}");
    assert!(error.starts_with("MCP server \"Fixture\" is unavailable: "), "{error}");
    assert!(declared_tools(&app, prompt).is_empty(), "the model was not asked");
    app.wait_until("the person to hear why", |a| a.has_text_containing("MCP server \"Fixture\" is unavailable"));

    connector.set_ready(true);
    let (result, error) = run(&mut app, 2);
    assert_eq!(result.as_deref(), Some("success"), "tried again at once: {error}");
    assert!(declared_tools(&app, prompt).iter().any(|tool| tool == "fixture__echo"));
}

/// rust-only: Stop in the chat of a routine that waits for a connector that never answers ends the run at once,
/// and the start of the connector with it. Main passes no signal there (llm-client.ts:3567)
#[test]
fn stop_ends_a_run_that_waits_for_a_silent_connector() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let connector = crate::mcp_turn::ShellConnector::add_silent(&app);
    connector.set_ready(true);
    let prompt = "Scheduled e2e: echo the silence.";
    let (task_id, _) = save_scheduled_task(&mut app, "Echo the silence", prompt);
    let mut app = relaunch_with_connector(app, &task_id);
    // It goes quiet once Aiden's own start has connected and read it: only the run waits for it then.
    crate::mcp_turn::connect_as_a_save_does(&mut app, &connector.server.id);
    drop(app.state().services.bots.runtime.capability_catalog_snapshot().expect("the Bots' first look"));
    connector.set_ready(false);
    app.state().services.mcp.disconnect(&connector.server.id);
    let starts = connector.starts();
    app.h.update(|s, _| s.scheduled_run_now(task_id.clone()));
    app.wait_until("the run to wait for the connector", |a| {
        !a.state().turns.live.is_empty() && connector.starts() > starts
    });
    let chat_id = app.state().turns.live.keys().next().expect("the run's chat").clone();
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.clone() }));
    app.wait_until("Stop", |a| a.button("Stop generating").is_some());
    app.click_button("Stop generating");
    app.wait_until("the end of the run", |a| recorded_runs(a, &task_id).len() == 1);
    connector.wait_for_the_start_to_end(&mut app);
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(run_field(&runs[0], "result"), Some("blocked"), "{runs:?}");
    assert!(declared_tools(&app, prompt).is_empty(), "the model was not asked");
}

/// Restarts the app with the task on full access, without a workspace and with the connector chosen.
fn relaunch_with_connector(app: AppHarness, task_id: &str) -> AppHarness {
    let id = task_id.to_owned();
    app.relaunch_with(move |profile| {
        let path = profile.paths.user_data.join("schedules.json");
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
        let tasks = file["tasks"].as_array_mut().expect("tasks");
        let task = tasks.iter_mut().find(|t| t["id"] == id.as_str()).and_then(|t| t.as_object_mut()).expect("task");
        task.insert("permission".into(), "full".into());
        task.remove("workspaceId");
        task.insert("mcpServerIds".into(), serde_json::json!(["mcp-fixture"]));
        std::fs::write(&path, serde_json::to_string(&file).expect("json")).expect("write schedules.json");
    })
}

/// The tool names each request that carries `needle` declared, in the order the app sent them.
fn declared_per_request(app: &AppHarness, needle: &str) -> Vec<Vec<String>> {
    app.provider
        .requests()
        .iter()
        .map(|request| aiden_json::to_string(&request.body))
        .filter(|body| body.contains(needle))
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        .filter_map(|body| body["tools"].as_array().filter(|tools| !tools.is_empty()).cloned())
        .map(|tools| tools.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect())
        .collect()
}

/// Rarely used tools stay out of a chat's requests until the model loads them; a loaded tool then
/// stays declared for the rest of the chat (ts: main/services/on-demand-tools.ts, docs/tool-loading.md)
#[test]
fn a_held_back_tool_is_declared_once_loaded_and_stays_for_the_next_message() {
    const HELD: &str = "list_projects";
    let has = |tools: &[String], name: &str| tools.iter().any(|tool| tool == name);
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let question = "Held back: which projects are there?";
    let scenario = app
        .provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: question.to_owned(),
            calls: vec![aiden_e2e::ScriptedCall { name: HELD.to_owned(), arguments: aiden_json::Object::new() }],
            final_text: "Only Website.".to_owned(),
        })
        .expect("enqueue the listing");
    app.send(question);
    app.wait_until("the listing turn", |a| scenario.state().completed && a.has_text_containing("Only Website."));
    assert_eq!(scenario.state().error, None);
    let first_turn = declared_per_request(&app, question);
    let first = first_turn.first().expect("a request with tools");
    assert!(has(first, "load_tools") && !has(first, HELD), "held back at first: {first:?}");
    assert!(has(first, "read_file"), "everyday tools need no loading: {first:?}");
    let last = first_turn.last().expect("a request with tools");
    assert!(has(last, HELD), "declared once loaded: {last:?}");
    assert!(!has(last, "schedule_task"), "only what was loaded: {last:?}");

    let follow_up = "Held back: thank you.";
    app.send(follow_up);
    app.wait_until("the follow-up turn", |a| !declared_per_request(a, follow_up).is_empty());
    let next = declared_per_request(&app, follow_up).remove(0);
    assert!(has(&next, HELD), "stays declared for the next message: {next:?}");
}
