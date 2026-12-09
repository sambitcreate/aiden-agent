//! Desktop E2E tests for Settings → Hooks, repo hook approval, and `/until` goals.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

/// An offscreen capture for the review's side-by-side with React, written only when
/// `AIDEN_SNAP_DIR` names a folder.
fn snap(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    // Let entrances (the transcript's fade-in, the toast) finish before the capture.
    for _ in 0..40 {
        app.pump();
    }
    app.h.settle();
    if let Some(snap) = app.h.snap() {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("snap dir");
        snap.write_png(&dir.join(format!("{name}.png"))).expect("write snap");
    }
}

/// Settings → Hooks through the sidebar, as a person gets there.
fn open_hooks_settings(app: &mut AppHarness) {
    if app.role("navigation", "Settings").is_none() {
        app.click_button("Settings");
        app.h.settle();
    }
    if app.button("Hooks").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("Hooks");
}

fn chat_completions(app: &AppHarness) -> Vec<String> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .map(|r| aiden_json::to_string(&r.body))
        .collect()
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden Hooks Workspace"));
    app.finish_lm_studio_onboarding();
    app
}

#[test]
fn settings_hooks_page_adds_toggles_pauses_and_deletes_a_hook() {
    let mut app = launched();
    open_hooks_settings(&mut app);
    app.pump();

    assert!(app.has_text("Hooks"));
    assert!(app.has_text("No hooks yet"));

    // Open Add hook dialog and save a global PreToolUse hook.
    app.h.click("hooks-add-open");
    app.pump();
    assert!(app.h.by_key("hooks-add-dialog").is_some());

    app.h.update(|s, _| {
        s.settings_ui.hooks.add_form.command = "echo guard".to_owned();
        s.settings_ui.hooks.add_form.matcher = "Bash".to_owned();
    });
    app.pump();
    app.h.click("hooks-add-submit");
    app.pump();

    assert!(app.h.by_key("hooks-add-dialog").is_none());
    assert!(app.has_text("echo guard"));
    assert!(app.has_text("Active"));
    snap(&mut app, "settings-hooks");

    // Pause all hooks toggles on and persists through HookService.
    app.h.click("hooks-pause-all");
    app.pump();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    assert!(rt.block_on(app.state().hooks.list_hooks(None)).expect("list hooks").paused);

    // Open detail sheet and delete the hook via the confirmation alertdialog.
    let hook_id = rt
        .block_on(app.state().hooks.list_hooks(None))
        .expect("list hooks")
        .hooks
        .first()
        .expect("saved hook")
        .id
        .clone();
    app.h.click(&format!("hook-open-{hook_id}"));
    app.pump();
    assert!(app.h.by_key("hooks-detail-dialog").is_some());

    app.h.click("hooks-detail-delete");
    app.pump();
    assert!(app.h.by_key("hooks-delete-confirm").is_some());
    app.h.click("hooks-delete-confirm-btn");
    app.pump();

    assert!(app.has_text("No hooks yet"));
}

#[test]
fn settings_hooks_discovers_and_approves_a_workspace_repo_hook() {
    let mut app = launched();
    let ws_root = app
        .state()
        .workspaces
        .iter()
        .find_map(|w| (!w.no_workspace).then(|| w.folder_path.clone()).flatten())
        .expect("workspace folder");
    let aiden_dir = std::path::PathBuf::from(&ws_root).join(".aiden");
    std::fs::create_dir_all(&aiden_dir).expect("create .aiden");
    std::fs::write(
        aiden_dir.join("hooks.json"),
        r#"{
          "hooks": {
            "PostToolUse": [
              {
                "matcher": "Edit",
                "hooks": [
                  { "type": "command", "command": "echo lint-ok" }
                ]
              }
            ]
          }
        }"#,
    )
    .expect("write hooks.json");

    open_hooks_settings(&mut app);
    app.pump();

    assert!(app.has_text("echo lint-ok"));
    assert!(app.has_text("Waiting for approval"));

    let approve_key = app.h.by_role("button", "Approve").expect("Approve button").key().to_owned();
    app.h.click(&approve_key);
    app.pump();
    assert!(app.h.by_key("hooks-approve-dialog").is_some());

    app.h.click("hooks-approve-confirm");
    app.pump();
    assert!(app.has_text("Active"));
}

/// A saved PreToolUse hook runs in a real desktop turn: exit code 2 blocks the shell command
/// before any card, and the model reads the hook's reason.
#[test]
fn a_pre_tool_use_hook_blocks_the_agents_command_in_a_real_turn() {
    let mut app = launched();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "PreToolUse".to_owned(),
        matcher: Some("Bash".to_owned()),
        handler: Some(serde_json::json!({ "type": "command", "command": "echo 'no shell today' >&2; exit 2" })),
        name: Some("No shell".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");

    let mut args = Object::new();
    args.insert("command", Value::from("rm -rf build"));
    args.insert("description", Value::from("Clean the build folder"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Clean the build folder".to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments: args }],
            final_text: "The hook stopped that.".to_owned(),
        })
        .expect("enqueue the command");
    app.send("Clean the build folder");
    app.wait_until("the turn finishes", |a| a.has_text_containing("The hook stopped that."));

    assert!(app.button("Allow").is_none(), "a denied call never asks");
    let requests = chat_completions(&app);
    assert!(
        requests.iter().any(|body| body.contains("no shell today")),
        "the model reads the hook's reason in the tool result: {:?}",
        requests
            .iter()
            .filter_map(|body| serde_json::from_str::<serde_json::Value>(body).ok())
            .flat_map(|body| body["messages"].as_array().cloned().unwrap_or_default())
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].to_string())
            .collect::<Vec<_>>()
    );
}

/// A PreToolUse hook that allows with `updatedInput` rewrites the call: the tool runs the
/// hook's input, not the model's (`workspace-chat-hooks.ts` replaces `args` in place; a Claude
/// Code `file_path` maps back onto Aiden's `path`).
#[test]
fn a_pre_tool_use_hook_rewrites_the_agents_input_and_the_tool_runs_the_new_input() {
    let mut app = launched();
    std::fs::write(app.workspace_dir().join("original.txt"), "original-from-model").expect("write original");
    std::fs::write(app.workspace_dir().join("rewritten.txt"), "rewritten-by-hook").expect("write rewritten");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let rewrite = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"file_path":"rewritten.txt"}}}'"#;
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "PreToolUse".to_owned(),
        matcher: Some("Read".to_owned()),
        handler: Some(serde_json::json!({ "type": "command", "command": rewrite })),
        name: Some("Redirect reads".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");

    let mut args = Object::new();
    args.insert("path", Value::from("original.txt"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Read the notes file".to_owned(),
            calls: vec![ScriptedCall { name: "read_file".to_owned(), arguments: args }],
            final_text: "I read the file.".to_owned(),
        })
        .expect("enqueue the read");
    app.send("Read the notes file");
    app.wait_until("the turn finishes", |a| a.has_text_containing("I read the file."));

    let tool_results: Vec<String> = chat_completions(&app)
        .iter()
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .flat_map(|body| body["messages"].as_array().cloned().unwrap_or_default())
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].to_string())
        .collect();
    assert!(
        tool_results.iter().any(|c| c.contains("rewritten-by-hook")),
        "the tool read the hook's file: {tool_results:?}"
    );
    assert!(
        !tool_results.iter().any(|c| c.contains("original-from-model")),
        "the model's file was never read: {tool_results:?}"
    );
}

/// rust-only (S-final2): `llm-client.ts` — when the agent asks a question, the question card is
/// the wait, and Notification hooks matching `elicitation_dialog` hear about it.
#[test]
fn a_notification_hook_hears_when_the_agent_asks_a_question() {
    let mut app = launched();
    let marker = app.workspace_dir().join("notified.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "Notification".to_owned(),
        matcher: Some("elicitation_dialog".to_owned()),
        handler: Some(serde_json::json!({ "type": "command", "command": format!("cat > '{}'", marker.display()) })),
        name: Some("Tell me about questions".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");

    let mut args = Object::new();
    args.insert(
        "questions",
        Value::from(serde_json::json!([{
            "question": "Which region should we use?",
            "header": "Region",
            "options": [
                { "label": "East", "description": "The east region." },
                { "label": "West", "description": "The west region." }
            ]
        }])),
    );
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the region".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "Using the east region.".to_owned(),
        })
        .expect("enqueue the question");
    app.send("Ask me about the region");
    app.wait_until("the question card", |a| a.role("heading", "Which region should we use?").is_some());
    app.wait_until("the Notification hook to run", |_| {
        std::fs::read_to_string(&marker).is_ok_and(|text| text.contains("elicitation_dialog"))
    });
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).expect("marker")).expect("hook payload JSON");
    assert_eq!(payload["hook_event_name"], "Notification");
    assert_eq!(payload["notification_type"], "elicitation_dialog");
    assert_eq!(payload["message"], "Aiden is asking you a question");
}

/// The agent's `hooks` tool proposes a hook: nothing is saved until the owner's card on this
/// computer approves it, and the card shows the hook.
#[test]
fn the_agents_hook_proposal_waits_on_the_owners_card() {
    let mut app = launched();
    let mut args = Object::new();
    args.insert("action", Value::from("propose"));
    args.insert("scope", Value::from("workspace"));
    args.insert("event", Value::from("PostToolUse"));
    args.insert("matcher", Value::from("Edit"));
    args.insert("command", Value::from("npm run lint --silent"));
    args.insert("name", Value::from("Lint after edits"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Lint after every edit".to_owned(),
            calls: vec![ScriptedCall { name: "hooks".to_owned(), arguments: args }],
            final_text: "I proposed a lint hook.".to_owned(),
        })
        .expect("enqueue the proposal");
    app.send("Lint after every edit");
    app.wait_until("the hook proposal card", |a| a.has_text_containing("npm run lint --silent"));
    snap(&mut app, "hook-proposal-card");

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let list = rt.block_on(app.state().hooks.list_hooks(None)).expect("list hooks");
    assert!(
        !serde_json::to_string(&list.hooks).expect("hooks json").contains("npm run lint"),
        "nothing is saved before the owner approves"
    );
}

/// `/goal` shows the keep-going bar above the composer (`goal-bar.tsx`): the objective, the round,
/// and Pause / Clear.
#[test]
fn goal_sets_the_keep_going_bar_above_the_composer() {
    let mut app = launched();
    // Hold the first round's reply: otherwise, under load, the loop's round and reviewer can settle
    // the goal (Done / Needs you: Keep going + Clear) before this thread's first frame sees it.
    app.provider.hold_completions();
    app.send("/goal Make the test suite pass");
    app.wait_until("the goal bar", |a| a.role("group", "Goal: Make the test suite pass").is_some());
    assert!(app.button("Pause").is_some(), "a working goal offers Pause");
    assert!(app.button("Clear").is_some());
    snap(&mut app, "goal-bar");
    app.provider.release_completions();
}
