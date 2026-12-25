//! Rust-only: the second model that checks a finished helper (`createWatchdogControllerForRun`,
//! main/services/llm-client.ts:2829), through the real desktop: which model it asks and how, what
//! the check costs the chat, and which chats have none.

use aiden_chat_orchestration::notice_delivery::{AgentNoticePost, StartTurnResult};
use aiden_desktop::notice_delivery::NoticeOp;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::StreamedReplyController;
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::{ScopeKind, SpendingOwner};
use aiden_limits::usage_store::normalize_usage_database;
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentWatchdogStatus};

use crate::agent_flows::LoopbackServer;

const TASK: &str = "WATCHDOG_E2E_TASK";
const VERDICT: &str = r#"{"severity":"pass","scopeDrift":false,"findings":[]}"#;
/// In every check's request and in no other.
const CHECK: &str = "Review trigger: boundary";

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn launched(watchdog: Value) -> AppHarness {
    let mut app = AppHarness::launch(Options {
        catalog: Some(vec!["aiden-e2e-default".to_owned(), "aiden-e2e-second".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full")
    });
    app.finish_lm_studio_onboarding();
    app.h.update(move |s, _| {
        aiden_feature_settings::SettingsHost::set_subagent_watchdog(s, Some(watchdog)).expect("the settings");
    });
    app.provider.answer_tool_free_completions(CHECK, VERDICT, None).expect("the check's answer");
    app
}

/// Scripts the turn `prompt` starts: one `subagent` call, whose scout's held answer this returns.
fn script_scout(app: &AppHarness, prompt: &str, call: Value) -> StreamedReplyController {
    let child = app.provider.enqueue_streamed_reply(TASK).expect("the scout's answer");
    let calls = vec![ScriptedCall { name: "subagent".to_owned(), arguments: object(call) }];
    let turn = ToolScenario { prompt: prompt.to_owned(), calls, final_text: "The scout reported back.".to_owned() };
    app.provider.enqueue_tool_scenario(turn).expect("the turn");
    child
}

/// Sends a turn that starts one scout, and returns the scout's held answer once it was asked.
fn start_scout(app: &mut AppHarness, prompt: &str, model: Option<&str>) -> StreamedReplyController {
    let mut task = object(json!({ "role": "scout", "label": "Look around", "task": TASK }));
    if let Some(model) = model {
        task.insert("model", Value::from(model));
    }
    let call = json!({ "execution": "foreground", "tasks": [Value::Object(task)] });
    let child = script_scout(app, prompt, call);
    app.send_with_button(prompt);
    let prompt = prompt.to_owned();
    app.wait_until("the scout's request", move |a| {
        a.provider.requests().iter().any(|request| {
            let body = aiden_json::to_string(&request.body);
            body.contains(TASK) && !body.contains(&prompt)
        })
    });
    child
}

fn answer(child: &StreamedReplyController) {
    child.push("Looked around.");
    child.finish(false);
}

/// The status of the scout's check, once the helper ended.
fn checked(app: &mut AppHarness) -> Option<SubagentWatchdogStatus> {
    app.wait_until("the scout and its turn to end", |a| {
        a.state().turns.live.is_empty() && a.state().open_chat_subagent_views().iter().any(|view| view.terminal)
    });
    match app.state().open_chat_subagent_views().into_iter().find_map(|view| view.snapshot) {
        Some(SubagentRunSnapshot::V2(snapshot)) => snapshot.watchdog_status,
        _ => None,
    }
}

/// The checks LM Studio was asked for.
fn local_checks(app: &AppHarness) -> Vec<Value> {
    let requests = app.provider.requests().into_iter().map(|request| request.body);
    requests.filter(|body| aiden_json::to_string(body).contains(CHECK)).collect()
}

/// The helper requests Usage has for `provider`.
fn recorded(app: &AppHarness, provider: &str) -> f64 {
    let Ok(raw) = std::fs::read_to_string(app.paths().user_data.join("usage.json")) else { return 0.0 };
    let saved = normalize_usage_database(aiden_json::parse(&raw).ok().as_ref());
    let of_helpers = saved.buckets.iter().filter(|b| b.source == "subagent" && b.provider_id == provider);
    of_helpers.map(|bucket| bucket.requests).sum()
}

/// A hosted endpoint that bills each answer $0.02, as OpenRouter reports it, saved as `custom:paid`.
fn paid_provider(app: &mut AppHarness) -> LoopbackServer {
    let server = LoopbackServer::start(|_target, _body| {
        let chunk = |delta: Value, finish: Value, usage: Value| {
            let choices = json!([{ "index": 0, "delta": delta, "finish_reason": finish }]);
            let chunk = json!({
                "id": "check", "object": "chat.completion.chunk", "created": 0, "model": "judge",
                "choices": choices, "usage": usage,
            });
            format!("data: {}\n\n", aiden_json::to_string(&chunk))
        };
        let billed = json!({
            "prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110, "cost": 0.02, "is_byok": false,
        });
        let text = chunk(json!({ "role": "assistant", "content": VERDICT }), Value::Null, Value::Null);
        let end = chunk(json!({}), json!("stop"), billed);
        (200, vec![("Content-Type", "text/event-stream".to_owned())], format!("{text}{end}data: [DONE]\n\n"))
    });
    let provider = json!({
        "id": "custom:paid", "kind": "openai", "label": "Paid", "baseUrl": server.url("/openrouter.ai/v1"),
        "models": ["judge"], "needsKey": false, "hasKey": false, "deployment": "hosted",
        "modelMetadata": { "judge": { "source": "provider", "overrides": { "reasoning": true } } },
    });
    app.h.update(move |s, _| {
        let provider = aiden_json::from_value(provider).expect("a provider");
        aiden_desktop::providers::save_provider(&s.services.stores, &provider).expect("saved");
        s.reload_providers();
    });
    server
}

/// Settings → Subagents → Watchdog & Verification keeps what the person chose.
#[test]
fn the_switch_in_settings_is_saved() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let saved = |app: &AppHarness| {
        let settings = aiden_e2e::read_json(&app.paths().user_data.join("settings.json"));
        settings.get("settings").and_then(|settings| settings.get("subagentWatchdog").cloned())
    };
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::SubagentWatchdog);
    app.click_role("switch", "Enable second-model watchdog");
    assert_eq!(saved(&app), Some(json!({ "enabled": true })));
    app.click_role("switch", "Enable second-model watchdog");
    assert_eq!(saved(&app), None);
    app.h.update(|s, _| {
        let refused = aiden_feature_settings::SettingsHost::set_subagent_watchdog(s, Some(json!({ "model": "judge" })));
        assert_eq!(refused, Err("subagentWatchdog.model must be a valid providerId/modelId string.".to_owned()));
    });
}

/// The model chosen in Settings is asked once, briefly and with the chosen effort; the answer
/// counts in Usage and its price toward the chat's limit.
#[test]
fn a_check_by_the_chosen_model_is_short_and_counted() {
    let mut app = launched(json!({ "enabled": true, "model": "custom:paid/judge", "effort": "low" }));
    let paid = paid_provider(&mut app);
    let child = start_scout(&mut app, "Watchdog E2E: a scout checked by the paid model.", None);
    answer(&child);
    assert_eq!(checked(&mut app), Some(SubagentWatchdogStatus::Passed));

    let checks = paid.requests();
    assert_eq!(checks.len(), 1, "one check: {checks:?}");
    let body = aiden_json::parse(&checks[0].1).expect("a JSON body");
    let limit = body.get("max_tokens").or_else(|| body.get("max_completion_tokens"));
    assert_eq!(limit.and_then(Value::as_f64), Some(600.0), "{body:?}");
    let sent = aiden_json::to_string(&body);
    assert!(sent.contains(CHECK) && sent.contains(TASK), "{sent}");
    let effort = body.get("reasoning_effort").or_else(|| body.get("reasoning")?.get("effort"));
    assert_eq!(effort.and_then(Value::as_str), Some("low"), "{sent}");
    assert!(!sent.contains("cache_control"), "a one-off request caches nothing: {sent}");
    assert!(local_checks(&app).is_empty(), "the helper's own model is not asked too");

    app.wait_until("the check in Usage", |a| recorded(a, "custom:paid") == 1.0);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    app.h.update(|s, _| {
        s.services.stores.patch_settings(object(json!({ "spendingLimits": { "chatUsd": 1 } }))).expect("a limit");
        s.reload_settings();
    });
    let status = app.state().services.limits.spending.status(ScopeKind::Chat, &chat_id).expect("the ledger");
    let spent = status.expect("the chat has a limit").spent_usd;
    assert!((spent - 0.02).abs() < 1e-9, "the check's price once, and nothing for LM Studio: {spent}");
}

/// A chat at its limit pays for no further check.
#[test]
fn a_chat_at_its_limit_sends_no_check() {
    let mut app = launched(json!({ "enabled": true, "model": "custom:paid/judge" }));
    let paid = paid_provider(&mut app);
    let child = start_scout(&mut app, "Watchdog E2E: a scout in a chat that runs out.", None);
    app.h.update(|s, _| {
        s.services.stores.patch_settings(object(json!({ "spendingLimits": { "chatUsd": 0.01 } }))).expect("a limit");
        s.reload_settings();
        let owner = SpendingOwner::chat(s.open_chat_id().expect("an open chat"));
        s.services.limits.spending.record(&owner, 0.02).expect("recorded");
    });
    answer(&child);
    assert_eq!(checked(&mut app), Some(SubagentWatchdogStatus::Unavailable));
    assert_eq!(paid.requests(), [], "a refused check reached the provider");
}

/// Without a model of its own the check uses the helper's, not the chat's.
#[test]
fn a_check_without_a_model_uses_the_helpers() {
    let mut app = launched(json!({ "enabled": true }));
    let provider = {
        let list = &app.state().providers.list;
        list.iter().find(|p| p.models.iter().any(|m| m == "aiden-e2e-second")).expect("LM Studio").id.clone()
    };
    let model = format!("{provider}/aiden-e2e-second");
    let before = recorded(&app, &provider);
    let child = start_scout(&mut app, "Watchdog E2E: a scout on the second model.", Some(&model));
    answer(&child);
    assert_eq!(checked(&mut app), Some(SubagentWatchdogStatus::Passed));
    let checks = local_checks(&app);
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].get("model").and_then(Value::as_str), Some("aiden-e2e-second"));
    app.wait_until("the scout's answer and its check in Usage", |a| recorded(a, &provider) == before + 2.0);
}

/// `options.unattended !== true`: a helper of a turn that a notice started is not checked.
#[test]
fn a_helper_of_a_woken_turn_is_not_checked() {
    let mut app = launched(json!({ "enabled": true }));
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let text = "WATCHDOG_E2E_WAKE look around";
    let task = json!({ "role": "scout", "label": "Look around", "task": TASK });
    answer(&script_scout(&app, text, json!({ "tasks": [task] })));
    let (source, tone) = (AgentNoticeSource::CheckBack, AgentNoticeTone::Info);
    let notice = agent_notice(source, tone, "Checking back", "Look around", false).expect("a notice").to_value();
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let post = AgentNoticePost { chat_id: chat_id.clone(), notice, text: text.to_owned(), wake: true };
    let (reply, mut started) = tokio::sync::oneshot::channel();
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(s, NoticeOp::StartTurn(chat_id, Some(post), reply));
    });
    let woken = started.try_recv();
    assert!(matches!(woken, Ok(Ok(StartTurnResult::Started { .. }))), "{woken:?}");
    app.wait_until("the woken turn's scout", |a| !a.state().open_chat_subagent_views().is_empty());
    assert_eq!(checked(&mut app), None);
    assert_eq!(local_checks(&app), Vec::<Value>::new());
}
