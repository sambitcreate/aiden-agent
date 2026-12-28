//! Every helper's model calls appear in Usage as `subagent`
//! (`main/services/subagents/subagent-child-runtime.ts:42`).

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Value, json};
use aiden_limits::usage_store::normalize_usage_database;

use super::{object, run_blocked_pipeline};

/// The finished requests Usage has for helpers.
fn recorded(app: &AppHarness) -> f64 {
    let Ok(raw) = std::fs::read_to_string(app.paths().user_data.join("usage.json")) else { return 0.0 };
    let saved = normalize_usage_database(aiden_json::parse(&raw).ok().as_ref());
    saved.buckets.iter().filter(|bucket| bucket.source == "subagent").map(|bucket| bucket.completed_requests).sum()
}

/// The requests whose conversation starts with a helper's own task.
fn sent(app: &AppHarness, task: &str, prompt: &str) -> usize {
    let asks = |request: &aiden_fake_provider::CapturedRequest| {
        let messages = aiden_json::to_string(request.body.get("messages").unwrap_or(&Value::Null));
        request.url.ends_with("/chat/completions") && messages.contains(task) && !messages.contains(prompt)
    };
    app.provider.requests().iter().filter(|request| asks(request)).count()
}

/// rust-only: a chat's foreground and background helpers
#[test]
fn the_calls_of_a_chats_helpers_count_in_usage() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    for execution in ["foreground", "background"] {
        let task = format!("USAGE_E2E_{execution}_TASK");
        let child = app.provider.enqueue_streamed_reply(&task).expect("the helper's reply");
        child.push("Looked around.");
        child.finish(false);
        let prompt = format!("Usage E2E: send a {execution} helper.");
        let before = recorded(&app);
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.clone(),
                calls: vec![ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(json!({
                        "execution": execution,
                        "tasks": [{ "role": "scout", "label": "Look around", "task": task }],
                    })),
                }],
                final_text: format!("The {execution} helper went."),
            })
            .expect("enqueue the parent turn");
        app.send_with_button(&prompt);
        app.wait_until("the helper's call in Usage", |a| recorded(a) > before);
        app.wait_until("every reply to end", |a| a.state().turns.live.is_empty());
        assert_eq!(sent(&app, &task, &prompt), 1, "the helper asked once");
        assert_eq!(recorded(&app), before + 1.0, "and counts once");
    }
}

/// rust-only: a workflow's stages
#[test]
fn the_calls_of_a_workflows_helpers_count_in_usage() {
    let mut app = run_blocked_pipeline();
    let asked = sent(&app, "WF_E2E_", "Workflow E2E:");
    assert!(asked >= 3, "three stages ran: {asked}");
    app.wait_until("each stage's calls in Usage", |a| recorded(a) == asked as f64);
}
