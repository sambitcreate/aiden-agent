//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The four Bot session router cases that run the real `AidenRemoteBotSessionService` over the
//! real router and ledger.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::aiden_remote_bot_session_support::*;
use crate::aiden_remote_router_v05::{Bots, Host, Index, Registry};
use crate::support::error_code;
use aiden_bot_runtime::bot_approvals::BotApprovalRequest;
use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, create_bot_handoffs};
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffOutcome, BotHandoffSource};
use aiden_bot_runtime::error::BotSignal;
use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionError, BotSessionState,
    BotTurnIntents, IssuesPort, Subscription,
};
use aiden_remote_server::bots::{RemoteBotSessionHost, RemoteBotsHost};
use aiden_remote_server::http::{Reply, ReplyBody};
use serde_json::json as sjson;

async fn host_with_async(
    capabilities: &[&'static str],
    harness: BotsHarness,
    service: AidenRemoteBotSessionService,
) -> Host {
    let capabilities: Vec<&'static str> = capabilities.to_vec();
    let bots_port = harness.service.clone() as Arc<dyn RemoteBotsHost>;
    let sessions = Arc::new(service) as Arc<dyn RemoteBotSessionHost>;
    let more: Box<dyn FnOnce(&mut aiden_remote_server::router::RouterExtensions)> = Box::new(move |ext| {
        ext.bots.bots = Some(bots_port);
        ext.bots.sessions = Some(sessions);
    });
    Host::new(
        &capabilities,
        Bots { registry: Registry::default(), sessions: None, more: Some(more), ..Bots::default() },
    )
    .await
}

async fn first_sse_json(reply: Reply) -> Value {
    let ReplyBody::Sse(mut body) = reply.body else { panic!("not an event stream") };
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), body.next_frame())
        .await
        .expect("frame timeout")
        .expect("a frame");
    let text = String::from_utf8_lossy(&bytes);
    let data = text.lines().find_map(|line| line.strip_prefix("data: ")).expect("data line");
    aiden_json::parse(data).expect("frame JSON")
}

fn harness_bot1(chat_activity: bool) -> BotsHarness {
    bots_harness_with(
        vec![bot_with("bot-1", "Planner")],
        chat_activity,
        Arc::new(|_| Box::pin(async { Ok(HashMap::new()) })),
        Arc::new(|_| 0),
        None,
        None,
    )
}

/// ts: a bubble's submissionId reaches only a device holding bot:activity, on a fetch and on the stream's snapshot
#[tokio::test]
async fn a_bubbles_submissionid_reaches_only_a_device_holding_botactivity_on_a_fetch_and_on_the_streams_snapshot() {
    let placed = sjson!({
        "id": 1, "kind": "pi.user",
        "model": [{ "role": "user", "content": [{ "type": "text", "text": "Plan dinners" }], "timestamp": 1_700_000_000_000u64 }],
    });
    let driven = TestConversation::from_entries(vec![placed]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "17".to_owned() });
    let runtime = runtime_variant(&fake, Some(driven), |hooks| {
        hooks.placed =
            Some(Arc::new(|_, _| Box::pin(async { Ok(HashMap::from([("1".to_owned(), "17".to_owned())])) })));
        hooks.send = Some(Arc::new(|_, _, _| {
            Box::pin(async {
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: "17".to_owned(),
                    deduped: false,
                })
            })
        }));
    });
    let harness = harness_bot1(true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots.clone(), runtime_fn(runtime))
            .with_turn_intents(BotTurnIntents::new())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let seen = Arc::new(Mutex::new(HashMap::<String, [Option<String>; 2]>::new()));
    for (label, caps) in [
        ("plain", vec!["server:read", "bot:read", "chat:read"]),
        ("holder", vec!["server:read", "bot:read", "chat:read", "bot:activity"]),
    ] {
        let host = Host::new(
            caps.as_slice(),
            Bots {
                registry: Registry { chat_activity: true, ..Registry::default() },
                sessions: None,
                more: Some({
                    let harness = harness_bot1(true);
                    let service = service.clone();
                    Box::new(move |ext| {
                        ext.bots.bots = Some(harness.service.clone() as Arc<dyn RemoteBotsHost>);
                        ext.bots.sessions = Some(Arc::new(service.clone()) as Arc<dyn RemoteBotSessionHost>);
                    })
                }),
                ..Bots::default()
            },
        )
        .await;
        let fetched = host.get("/bots/bot-1/session").await;
        assert_eq!(fetched.status, 200);
        let fetched_json = fetched.json().unwrap();
        let stream = host.get("/bots/bot-1/session/events").await;
        assert_eq!(stream.status, 200);
        let snapshot = first_sse_json(stream).await;
        let fetched_sj = sj(&fetched_json);
        let stream_sj = sj(&snapshot);
        let fetched_id = fetched_sj["entries"][0].get("submissionId").and_then(|v| v.as_str()).map(str::to_owned);
        let stream_id = stream_sj["payload"]["session"]["entries"][0]
            .get("submissionId")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        if label == "plain" {
            assert!(fetched_id.is_none() && stream_id.is_none());
            assert!(
                !aiden_json::to_string(&aiden_json::json!({ "fetched": fetched_json, "snapshot": snapshot }))
                    .contains("submissionId")
            );
        }
        seen.lock().unwrap().insert(label.to_owned(), [fetched_id, stream_id]);
    }
    assert_eq!(seen.lock().unwrap()["plain"], [None, None]);
    assert_eq!(seen.lock().unwrap()["holder"], [Some("17".to_owned()), Some("17".to_owned())]);
    service.close().await;
}

/// ts: a send the paused Bot refused is not recorded: once resumed, the same key sends, and a real failure still replays
#[tokio::test]
async fn a_send_the_paused_bot_refused_is_not_recorded_once_resumed_the_same_key_sends_and_a_real_failure_still_replays()
 {
    let harness = harness_bot1(false);
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "16".to_owned(), blocked: None });
    let model_broken = Arc::new(Mutex::new(true));
    let paused = Arc::new(Mutex::new(true));
    let sent: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let resume_paused = Arc::clone(&paused);
    let runtime = runtime_variant(&fake, None, |hooks| {
        let model_broken = Arc::clone(&model_broken);
        let paused = Arc::clone(&paused);
        let sent = Arc::clone(&sent);
        hooks.send = Some(Arc::new(move |handle, _bot, input| {
            let model_broken = Arc::clone(&model_broken);
            let paused = Arc::clone(&paused);
            let sent = Arc::clone(&sent);
            Box::pin(async move {
                if *model_broken.lock().unwrap() {
                    return Err(BotSessionError::new("model_error"));
                }
                if *paused.lock().unwrap() {
                    return Err(BotSessionError::new("bot_paused"));
                }
                sent.lock().unwrap().push(input.request_id.clone());
                if input.text == "explode" {
                    return Err(BotSessionError::with_message("", "The input was written, then the session failed."));
                }
                let next = BotSessionState::Running { submission_id: "17".to_owned() };
                handle.set_state(next.clone());
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: "17".to_owned(),
                    deduped: false,
                })
            })
        }));
        hooks.resume = Some(Arc::new(move |handle, _bot, _req, _opts| {
            let paused = Arc::clone(&resume_paused);
            Box::pin(async move {
                *paused.lock().unwrap() = false;
                let next = BotSessionState::Running { submission_id: "16".to_owned() };
                handle.set_state(next.clone());
                Ok(next)
            })
        }));
    });
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots.clone(), runtime_fn(runtime))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let host = host_with_async(
        &["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
        harness_bot1(false),
        service.clone(),
    )
    .await;
    let message = aiden_json::json!({ "text": "Plan dinners" });
    let unusable = host.post("/bots/bot-1/messages", "message-key-000000001", &message).await;
    assert_eq!((unusable.status, error_code(&unusable).as_str()), (409, "operation_stale"));
    *model_broken.lock().unwrap() = false;
    let refused = host.post("/bots/bot-1/messages", "message-key-000000001", &message).await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (409, "operation_stale"));
    assert_eq!(host.post("/bots/bot-1/resume", "resume-key-0000000001", &aiden_json::json!({})).await.status, 200);
    let accepted = host.post("/bots/bot-1/messages", "message-key-000000001", &message).await;
    assert_eq!(accepted.status, 200);
    let receipt = accepted.json().unwrap();
    assert_eq!(sj(&receipt)["submissionId"].as_str(), Some("17"));
    let replayed = host.post("/bots/bot-1/messages", "message-key-000000001", &message).await;
    assert_eq!(replayed.json().unwrap(), receipt);
    assert_eq!(sent.lock().unwrap().len(), 1);
    let exploded = aiden_json::json!({ "text": "explode" });
    let failed = host.post("/bots/bot-1/messages", "message-key-000000002", &exploded).await;
    assert_eq!(failed.status, 500);
    let retried = host.post("/bots/bot-1/messages", "message-key-000000002", &exploded).await;
    assert_eq!(retried.status, 500);
    assert_eq!(error_code(&retried), "internal_error");
    assert_eq!(sent.lock().unwrap().len(), 2, "the failed send ran once");
    service.close().await;
}

/// ts: a phone answers a real hand-off and pauses its Bot over HTTP, while a legacy phone keeps the codes it knows
#[tokio::test]
async fn a_phone_answers_a_real_handoff_and_pauses_its_bot_over_http_while_a_legacy_phone_keeps_the_codes_it_knows() {
    let harness = harness_bot1(false);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "16".to_owned() });
    let handoffs = create_bot_handoffs();
    let opened: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sent_state = Arc::new(Mutex::new(BotSessionState::Running { submission_id: "16".to_owned() }));
    let runtime = runtime_variant(&fake, None, |hooks| {
        let sent_state = Arc::clone(&sent_state);
        hooks.send = Some(Arc::new(move |handle, _bot, _input| {
            let state = handle.state();
            if matches!(state, BotSessionState::Paused { .. }) {
                return Box::pin(async { Err(BotSessionError::new("paused_by_person")) });
            }
            Box::pin(async {
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: "17".to_owned(),
                    deduped: false,
                })
            })
        }));
        let state_hook = Arc::clone(&sent_state);
        hooks.pause = Some(Arc::new(move |handle, _bot, by| {
            let state_hook = Arc::clone(&state_hook);
            Box::pin(async move {
                let current = handle.state();
                if matches!(current, BotSessionState::Paused { .. }) {
                    return Ok(current);
                }
                let next = BotSessionState::Paused { since: 1, by: by.clone(), interrupted: Some("16".to_owned()) };
                handle.set_state(next.clone());
                *state_hook.lock().unwrap() = next.clone();
                Ok(next)
            })
        }));
        hooks.unpause = Some(Arc::new(|handle, _bot| {
            Box::pin(async move {
                let next = BotSessionState::Idle;
                handle.set_state(next.clone());
                Ok(next)
            })
        }));
    });
    let opened_log = Arc::clone(&opened);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots.clone(), runtime_fn(runtime))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_handoffs(
                handoffs_port(&handoffs),
                Arc::new(move |bot_id, wait_id| {
                    opened_log.lock().unwrap().push(format!("{bot_id}:{wait_id}"));
                    Box::pin(async { Ok("focused".to_owned()) })
                }),
            ),
    );
    let holder = host_with_async(
        &["server:read", "bot:read", "bot:write", "chat:read", "chat:write", "bot:handoffs"],
        harness_bot1(false),
        service.clone(),
    )
    .await;
    let legacy = host_with_async(
        &["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
        harness_bot1(false),
        service.clone(),
    )
    .await;
    let future = handoffs.request(BotHandoffRequest {
        bot_id: "bot-1".to_owned(),
        wait_id: "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f".to_owned(),
        tool_call_id: "call_1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    let asked = tokio::spawn(async move { future.await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handoffs.pending(None).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let session_reply = holder.get("/bots/bot-1/session").await;
    assert_eq!(session_reply.status, 200);
    let session = sj(&session_reply.json().unwrap());
    assert_eq!(
        session["handoff"],
        sjson!({ "waitId": "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f", "kind": "action", "action": "Enter the 2FA code" })
    );
    let legacy_session = sj(&legacy.get("/bots/bot-1/session").await.json().unwrap());
    assert!(legacy_session.get("handoff").is_none());
    assert_eq!(
        legacy_session["entries"].as_array().unwrap().last().and_then(|e| e.get("text")).and_then(|t| t.as_str()),
        Some("Planner needs you on your computer: Enter the 2FA code"),
    );
    let shown = holder
        .post(
            "/bots/bot-1/handoffs/4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f/open-on-mac",
            "open-request-000036",
            &aiden_json::json!({}),
        )
        .await;
    assert_eq!(
        shown.json().unwrap(),
        aiden_json::json!({ "waitId": "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f", "opened": true })
    );
    assert_eq!(*opened.lock().unwrap(), vec!["bot-1:4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f"]);
    let answered = holder
        .post(
            "/bots/bot-1/handoffs/4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f/answer",
            "handoff-request-0036",
            &aiden_json::json!({ "outcome": "done" }),
        )
        .await;
    assert_eq!(answered.status, 200);
    assert_eq!(asked.await.unwrap().unwrap().outcome, BotHandoffOutcome::Done);
    let late = holder
        .post(
            "/bots/bot-1/handoffs/4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f/answer",
            "handoff-request-0037",
            &aiden_json::json!({ "outcome": "skipped" }),
        )
        .await;
    assert_eq!(late.status, 409);
    assert_eq!(error_code(&late), "handoff_expired");
    let paused = holder.post("/bots/bot-1/pause", "pause-request-000036", &aiden_json::json!({})).await;
    assert_eq!(paused.json().unwrap(), aiden_json::json!({ "state": "paused", "interrupted": false }));
    {
        let state = sent_state.lock().unwrap().clone();
        assert!(matches!(state, BotSessionState::Paused { by, .. } if by == "phone"));
    }
    for (host, code) in [(&holder, "bot_paused"), (&legacy, "operation_stale")] {
        let key = format!("message-key-{code}").chars().chain(std::iter::repeat('0')).take(24).collect::<String>();
        let refused = host.post("/bots/bot-1/messages", &key, &aiden_json::json!({ "text": "hi" })).await;
        assert_eq!(refused.status, 409);
        assert_eq!(error_code(&refused), code);
    }
    let legacy_paused = sj(&legacy.get("/bots/bot-1/session").await.json().unwrap());
    assert_eq!(legacy_paused["state"].as_str(), Some("unavailable"));
    let legacy_pause = legacy.post("/bots/bot-1/pause", "pause-request-000037", &aiden_json::json!({})).await;
    assert_eq!(legacy_pause.status, 403);
    let unpaused =
        holder.send("DELETE", "/bots/bot-1/pause", &[("idempotency-key", "unpause-request-0036")], None).await;
    assert_eq!(unpaused.json().unwrap(), aiden_json::json!({ "state": "idle", "interrupted": false }));
    service.close().await;
}

struct RecordingIssues {
    calls: Arc<Mutex<Vec<(String, String, String)>>>,
    answer: Arc<Mutex<String>>,
}
impl IssuesPort for RecordingIssues {
    fn list(
        &self,
        _bot_id: String,
    ) -> BoxFut<'static, HostResult<Vec<aiden_remote_server::bots::issues::StoredBotIssue>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn act(&self, bot_id: String, issue_id: String, action: Value) -> BoxFut<'static, HostResult<String>> {
        let kind = action.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        self.calls.lock().unwrap().push((bot_id, issue_id, kind));
        let answer = self.answer.lock().unwrap().clone();
        Box::pin(async move { Ok(answer) })
    }
    fn on_change(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        Subscription::new(|| {})
    }
}

/// ts: the issue act route runs one action per key, answers not_open, and refuses an action the card never offers
#[tokio::test]
async fn the_issue_act_route_runs_one_action_per_key_answers_not_open_and_refuses_an_action_the_card_never_offers() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let answer = Arc::new(Mutex::new("done".to_owned()));
    let issues = Arc::new(RecordingIssues { calls: Arc::clone(&calls), answer: Arc::clone(&answer) });
    let harness = harness_bot1(false);
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, None, |_| {});
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots.clone(), runtime_fn(runtime))
            .with_issues(issues)
            .with_projector_idle_ms(60_000),
    );
    let host =
        host_with_async(&["server:read", "bot:read", "bot:write", "bot:issues"], harness_bot1(false), service.clone())
            .await;
    let url = "/bots/bot-1/issues/issue_card_1/act";
    let first =
        host.post(url, "issue-act-request-0001", &aiden_json::json!({ "action": { "kind": "stop_run" } })).await;
    assert_eq!(first.status, 200);
    assert_eq!(first.json().unwrap(), aiden_json::json!({ "result": "done" }));
    let replay =
        host.post(url, "issue-act-request-0001", &aiden_json::json!({ "action": { "kind": "stop_run" } })).await;
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json().unwrap(), aiden_json::json!({ "result": "done" }));
    assert_eq!(*calls.lock().unwrap(), vec![("bot-1".to_owned(), "issue_card_1".to_owned(), "stop_run".to_owned())]);
    *answer.lock().unwrap() = "not_open".to_owned();
    let gone =
        host.post(url, "issue-act-request-0002", &aiden_json::json!({ "action": { "kind": "open_chat" } })).await;
    assert_eq!(gone.status, 200);
    assert_eq!(gone.json().unwrap(), aiden_json::json!({ "result": "not_open" }));
    *answer.lock().unwrap() = "invalid".to_owned();
    let stale =
        host.post(url, "issue-act-request-0003", &aiden_json::json!({ "action": { "kind": "keep_waiting" } })).await;
    assert_eq!(stale.status, 409);
    assert_eq!(error_code(&stale), "operation_stale");
    *answer.lock().unwrap() = "done".to_owned();
    let retried =
        host.post(url, "issue-act-request-0003", &aiden_json::json!({ "action": { "kind": "keep_waiting" } })).await;
    assert_eq!(retried.status, 200);
    assert_eq!(retried.json().unwrap(), aiden_json::json!({ "result": "done" }));
    let before = calls.lock().unwrap().len();
    for body in [
        aiden_json::json!({ "action": { "kind": "surprise" } }),
        aiden_json::json!({ "action": { "kind": "open_settings", "section": "model" } }),
        aiden_json::json!({ "action": { "kind": "resume_routine" } }),
        aiden_json::json!({ "action": { "kind": "stop_run" }, "extra": true }),
    ] {
        let response = host.post(url, "issue-act-request-0004", &body).await;
        assert_eq!(response.status, 400);
        assert_eq!(error_code(&response), "invalid_request");
    }
    assert_eq!(calls.lock().unwrap().len(), before);
    let missing_key = host.post(url, "", &aiden_json::json!({ "action": { "kind": "stop_run" } })).await;
    assert_eq!(missing_key.status, 400);
    let refused =
        host_with_async(&["server:read", "bot:read", "bot:write"], harness_bot1(false), service.clone()).await;
    let response =
        refused.post(url, "issue-act-request-0005", &aiden_json::json!({ "action": { "kind": "stop_run" } })).await;
    assert_eq!(response.status, 403);
    assert_eq!(error_code(&response), "capability_denied");
    let unwired_harness = harness_bot1(false);
    let unwired_runtime = runtime_variant(&fake, None, |_| {});
    let unwired_service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(unwired_harness.bots.clone(), runtime_fn(unwired_runtime))
            .with_projector_idle_ms(60_000),
    );
    let unwired = host_with_async(
        &["server:read", "bot:read", "bot:write", "bot:issues"],
        harness_bot1(false),
        unwired_service.clone(),
    )
    .await;
    let response =
        unwired.post(url, "issue-act-request-0006", &aiden_json::json!({ "action": { "kind": "stop_run" } })).await;
    assert_eq!(response.status, 404);
    assert_eq!(error_code(&response), "not_found");
    service.close().await;
    unwired_service.close().await;
}
