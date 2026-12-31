//! rust-only: what a second model's review costs its chat, and why a review gave no verdict
//! (`subagent-watchdog-runner.ts` `checkSpendingRefusal`, `recordSpending`, `logWatchdogFailure`).

use aiden_desktop::app::App;
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::StreamedReplyController;
use aiden_feature_settings::SettingsHost;
use aiden_json::{Value, json};
use aiden_limits::spending_core::ScopeKind;
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentWatchdogStatus};

use super::{call, script};
use crate::agent_flows::LoopbackServer;

const VERDICT: &str = r#"{"severity":"pass","scopeDrift":false,"findings":[]}"#;

/// A hosted endpoint, saved as `custom:paid`, that reviews with `verdict` and bills each answer
/// $0.02 as OpenRouter reports it.
fn paid_reviewer(app: &mut AppHarness, verdict: &'static str) -> LoopbackServer {
    let server = LoopbackServer::start(move |_target, _body| {
        let chunk = |delta: Value, finish: Value, usage: Value| {
            let choices = json!([{ "index": 0, "delta": delta, "finish_reason": finish }]);
            let chunk = json!({
                "id": "review", "object": "chat.completion.chunk", "created": 0, "model": "judge",
                "choices": choices, "usage": usage,
            });
            format!("data: {}\n\n", aiden_json::to_string(&chunk))
        };
        let billed = json!({
            "prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110, "cost": 0.02, "is_byok": false,
        });
        let text = chunk(json!({ "role": "assistant", "content": verdict }), Value::Null, Value::Null);
        let end = chunk(json!({}), json!("stop"), billed);
        (200, vec![("Content-Type", "text/event-stream".to_owned())], format!("{text}{end}data: [DONE]\n\n"))
    });
    let provider = json!({
        "id": "custom:paid", "kind": "openai", "label": "Paid", "baseUrl": server.url("/openrouter.ai/v1"),
        "models": ["judge"], "needsKey": false, "hasKey": false, "deployment": "hosted",
    });
    app.h.update(move |s, _| {
        let provider = aiden_json::from_value(provider).expect("a provider");
        aiden_desktop::providers::save_provider(&s.services.stores, &provider).expect("saved");
        s.reload_providers();
        s.set_subagent_watchdog(Some(json!({ "enabled": true, "model": "custom:paid/judge" }))).expect("saved");
    });
    server
}

fn launch() -> AppHarness {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

/// Sends a turn that starts the scout `label`, and gives its held answer once it was asked.
fn start_scout(app: &mut AppHarness, label: &'static str) -> StreamedReplyController {
    let task = format!("E2E scout task {label}");
    let child = app.provider.enqueue_streamed_reply(&task).expect("the scout's answer");
    let prompt = format!("Review spending: start {label}.");
    let arguments = json!({ "tasks": [{ "role": "scout", "label": label, "task": task.clone() }] });
    drop(script(app, &prompt, vec![call("subagent", arguments)], "The scout reported back."));
    app.send_with_button(&prompt);
    app.wait_until("the scout's request", move |a| {
        a.provider.requests().iter().any(|request| {
            let body = aiden_json::to_string(&request.body);
            body.contains(&task) && !body.contains(&prompt)
        })
    });
    child
}

/// Lets the scout answer, and gives the status of its review once its turn has ended.
fn finish(app: &mut AppHarness, child: &StreamedReplyController, label: &str) -> Option<SubagentWatchdogStatus> {
    child.push("Looked around.");
    child.finish(false);
    let ended = |a: &AppHarness| {
        let views = a.state().open_chat_subagent_views();
        views.into_iter().filter(|view| view.terminal).find_map(|view| match view.snapshot {
            Some(SubagentRunSnapshot::V2(snapshot)) if snapshot.label == label => Some(snapshot.watchdog_status),
            _ => None,
        })
    };
    app.wait_until("the scout and its turn end", |a| a.state().turns.live.is_empty() && ended(a).is_some());
    ended(app).expect("the scout")
}

fn limit_chats(app: &mut AppHarness, usd: f64) {
    app.h.update(|s: &mut App, _| {
        let patch = json!({ "spendingLimits": { "chatUsd": usd } });
        s.services.stores.patch_settings(patch.as_object().expect("an object").clone()).expect("a limit");
        s.reload_settings();
    });
}

/// The failure, code and text of each journal line about a review.
fn journal(app: &AppHarness) -> Vec<[String; 3]> {
    assert!(app.state().services.subagents_core.runtime_diagnostics.flush(None));
    let log = app.paths().user_data.join("logs/subagent-runtime.log");
    let lines = std::fs::read_to_string(log).unwrap_or_default();
    let records = lines.lines().filter_map(|line| aiden_json::parse(&line[line.find('{')?..]).ok());
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
    records
        .filter_map(|record| {
            let diagnostic = record.get("diagnostics")?.as_array()?.first()?.clone();
            let detail = text(diagnostic.get("detail"));
            detail
                .starts_with("watchdog: ")
                .then(|| [text(record.get("failure")), text(diagnostic.get("code")), detail])
        })
        .collect()
}

#[test]
fn a_review_counts_toward_the_chats_limit_and_a_chat_at_its_limit_gets_none() {
    let mut app = launch();
    let paid = paid_reviewer(&mut app, VERDICT);
    let child = start_scout(&mut app, "first");
    let first = finish(&mut app, &child, "first");
    // Only the journal says why a review gave no verdict.
    assert_eq!((first, journal(&app)), (Some(SubagentWatchdogStatus::Passed), Vec::new()));
    assert_eq!(paid.requests().len(), 1, "{:?}", paid.requests());

    limit_chats(&mut app, 1.0);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let status = app.state().services.limits.spending.status(ScopeKind::Chat, &chat_id).expect("the ledger");
    let spent = status.expect("the chat has a limit").spent_usd;
    assert!((spent - 0.02).abs() < 1e-9, "the review's price, once: {spent}");

    // The limit is reached while the second scout works.
    let child = start_scout(&mut app, "second");
    limit_chats(&mut app, 0.01);
    assert_eq!(finish(&mut app, &child, "second"), Some(SubagentWatchdogStatus::Unavailable));
    assert_eq!(paid.requests().len(), 1, "a refused review reached the provider: {:?}", paid.requests());
    let why = ["policy", "unknown", "watchdog: spending limit reached before watchdog dispatch"];
    assert_eq!(journal(&app), [why.map(str::to_owned)]);
}

#[test]
fn a_review_without_a_verdict_is_journaled_as_an_invalid_message() {
    let mut app = launch();
    let paid = paid_reviewer(&mut app, "Looks fine to me.");
    let child = start_scout(&mut app, "only");
    assert_eq!(finish(&mut app, &child, "only"), Some(SubagentWatchdogStatus::Unavailable));
    assert_eq!(paid.requests().len(), 1);
    let logged = journal(&app);
    let [[failure, code, _]] = &logged[..] else { panic!("one line: {logged:?}") };
    assert_eq!([&**failure, &**code], ["policy", "invalid_message"], "{logged:?}");
}
