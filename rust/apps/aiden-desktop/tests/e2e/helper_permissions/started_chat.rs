//! F-B: a chat that another chat started runs under the lead's approval limit
//! (`links-main.ts` `startedChatApprovalCeiling`), and so do its helpers and workflow stages:
//! TS `parentPermission = generationPermission === "full" ? "full" : "ask"`.

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID};
use aiden_json::Value;

use super::{Mode, allow_until, call, launch, scenario};

/// Starts a chat from a lead in an Ask workspace, then gives the workspace full access. The
/// started chat keeps the Ask limit it was started with.
fn started_chat_with_a_lower_limit() -> AppHarness {
    let mut app = launch(Mode::Ask);
    let task = "E2E started chat: say hello and wait.";
    let started = scenario(&app, task, Vec::new(), "Hello from the started chat.");
    let prompt = "Helper permissions: start one chat.";
    scenario(
        &app,
        prompt,
        vec![call(
            "child_chats",
            aiden_json::json!({ "action": "start", "chats": [{ "title": "Lower limit", "task": task }] }),
        )],
        "Started the chat.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "Started the chat.");
    assert_eq!(cards.len(), 1, "{cards:?}");
    app.wait_until("started chat finishes", |_| started.state().completed);
    app.wait_until("started chats chip", |a| a.button("1 started chat").is_some());
    app.click_button("1 started chat");
    app.wait_until("open button", |a| a.button("Open “Lower limit”").is_some());
    app.click_button("Open “Lower limit”");
    app.wait_until("started chat open", |a| a.h.by_key("chat-started-by-chat-source").is_some());
    app.h.update(|s, _| {
        s.services
            .stores
            .local
            .mutate(|config| {
                let list = config.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut);
                for w in list.into_iter().flatten() {
                    if w.get("id").and_then(Value::as_str) == Some(E2E_WORKSPACE_ID)
                        && let Some(obj) = w.as_object_mut()
                    {
                        obj.remove("approvalMode");
                        obj.insert("permission", Value::from("full"));
                    }
                }
                Ok(())
            })
            .expect("full access");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    app
}

/// The started chat's implementer asks for its run, though the workspace is Full.
#[test]
fn a_started_chats_helper_keeps_the_leads_lower_limit() {
    let mut app = started_chat_with_a_lower_limit();
    let calls = vec![call("run_command", aiden_json::json!({ "command": "echo started-chat-helper" }))];
    let (cards, _child) = super::run_helper(&mut app, "implementer", super::shell_only(), calls);
    assert_eq!(cards.len(), 1, "the lead's Ask limit reaches the helper: {cards:?}");
    assert_eq!(cards[0].0, "Allow for run");
}

/// The same for a helper that works in the background: its grants ask before it starts.
#[test]
fn a_started_chats_background_helper_keeps_the_leads_lower_limit() {
    let mut app = started_chat_with_a_lower_limit();
    let marker = "E2E started chat background child";
    let child = scenario(
        &app,
        marker,
        vec![call("run_command", aiden_json::json!({ "command": "echo started-chat-background" }))],
        "Background child finished.",
    );
    let prompt = "Helper permissions: work in the background.";
    scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "background",
                "capabilities": super::shell_only(),
                "tasks": [{ "role": "implementer", "label": "Work quietly", "task": marker, "acceptance": "none" }]
            }),
        )],
        "The background helper is on it.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "The background helper is on it.");
    assert_eq!(cards.len(), 1, "the lead's Ask limit reaches the background helper: {cards:?}");
    app.wait_until("background child finishes", |_| child.state().completed);
}

/// The same for a workflow stage.
#[test]
fn a_started_chats_workflow_stage_keeps_the_leads_lower_limit() {
    let mut app = started_chat_with_a_lower_limit();
    let marker = "E2E started chat stage";
    scenario(
        &app,
        marker,
        vec![call("run_command", aiden_json::json!({ "command": "echo started-chat-stage" }))],
        "Stage finished.",
    );
    let prompt = "Helper permissions: run a stage here.";
    scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "action": "run_pipeline",
                "pipeline": {
                    "label": "Started chat pipeline",
                    "capabilities": { "workspaceRead": true, "workspaceWrite": true, "shell": true },
                    "lanes": [{ "laneId": "lane-a", "label": "Lane A", "stages": [{
                        "key": "run", "role": "implementer", "label": "Run it", "task": marker, "acceptance": "none"
                    }] }]
                }
            }),
        )],
        "The started chat's pipeline settled.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "The started chat's pipeline settled.");
    assert_eq!(cards.len(), 1, "the lead's Ask limit reaches the stage: {cards:?}");
}

/// The same for a background helper that the started chat runs again: it asks for its grant anew.
#[test]
fn a_started_chats_helper_run_again_keeps_the_leads_lower_limit() {
    let mut app = started_chat_with_a_lower_limit();
    let task = "E2E started chat helper to run twice";
    scenario(&app, task, Vec::new(), "First pass done.");
    let prompt = "Helper permissions: start one in the background.";
    let settled = "The helper is on it.";
    scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "background",
                "capabilities": super::shell_only(),
                "tasks": [{ "role": "implementer", "label": "Run twice", "task": task, "acceptance": "none" }]
            }),
        )],
        settled,
    );
    app.send_with_button(prompt);
    assert_eq!(allow_until(&mut app, settled).len(), 1, "its commands were allowed once");
    let first_run = |a: &AppHarness| {
        a.state()
            .open_chat_subagent_views()
            .iter()
            .find(|v| v.label == "Run twice" && v.terminal)
            .map(|v| v.run_id.clone())
    };
    app.wait_until("the first run ends", |a| first_run(a).is_some());
    let run_id = first_run(&app).expect("the first run");

    let prompt = "Helper permissions: run it once more.";
    scenario(
        &app,
        prompt,
        vec![call("subagent", aiden_json::json!({ "action": "retry", "runId": run_id }))],
        "That is settled.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "That is settled.");
    assert_eq!(cards.len(), 1, "the second run asks again: {cards:?}");
    assert_eq!(cards[0].0, "Allow for run");
}

/// A page the started chat saves runs its commands only after a card, as its lead's chat would.
#[test]
fn a_started_chats_page_keeps_the_leads_lower_limit() {
    let mut app = started_chat_with_a_lower_limit();
    let prompt = "Save a page that runs a command.";
    scenario(
        &app,
        prompt,
        vec![call(
            "workspace_artifact",
            aiden_json::json!({
                "operation": "create", "title": "Counts",
                "markup": "<Visual title=\"Counts\"><Text>{$sources.counts}</Text></Visual>",
                "sources": [{ "name": "counts", "kind": "shell", "command": "echo started-chat-page", "parse": "text" }]
            }),
        )],
        "Saved the counts.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "Saved the counts.");
    assert_eq!(cards.len(), 1, "the lead's Ask limit reaches the page: {cards:?}");
    assert!(cards[0].1.contains("echo started-chat-page"), "{cards:?}");
}
