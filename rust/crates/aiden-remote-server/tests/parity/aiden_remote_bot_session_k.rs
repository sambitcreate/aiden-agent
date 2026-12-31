//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
use aiden_bot_runtime::bot_approvals::{BotApprovalRequest, BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::live_projection::{BotLeftOutConnector, connectors_left_out_notice};
use aiden_json::Value;
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotRunStarts, BotSessionError,
    BotSessionState, BotTurnIntents, PresetCreateOutcome, PresetData, PresetsPort, Subscription,
    project_bot_session_entries,
};
use serde_json::json as sjson;

use crate::aiden_remote_bot_session_support::*;

struct StarterPresets {
    presets: Vec<PresetData>,
    state: Arc<tokio::sync::Mutex<Option<String>>>,
    created: Arc<Mutex<Vec<String>>>,
    introduced: Arc<Mutex<Vec<String>>>,
}
impl PresetsPort for StarterPresets {
    fn list(&self) -> Vec<PresetData> {
        self.presets.clone()
    }
    fn create(
        &self,
        _preset_id: String,
        audience_id: String,
        _version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>> {
        let state = Arc::clone(&self.state);
        let created = Arc::clone(&self.created);
        let introduced = Arc::clone(&self.introduced);
        Box::pin(async move {
            let mut guard = state.lock().await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if let Some(bot_id) = guard.clone() {
                return Ok(PresetCreateOutcome { bot_id, created: false });
            }
            created.lock().unwrap().push(audience_id);
            *guard = Some(BOT_ID.to_owned());
            introduced.lock().unwrap().push(BOT_ID.to_owned());
            Ok(PresetCreateOutcome { bot_id: BOT_ID.to_owned(), created: true })
        })
    }
    fn introduce(&self, bot_id: String) {
        self.introduced.lock().unwrap().push(bot_id);
    }
}

/// ts: Start Chat from phones with different request keys and the Mac makes one Bot and one self-intro
#[tokio::test]
async fn start_chat_from_phones_with_different_request_keys_and_the_mac_makes_one_bot_and_one_selfintro() {
    let presets = preset_list();
    let state = Arc::new(tokio::sync::Mutex::new(None));
    let created = Arc::new(Mutex::new(Vec::new()));
    let introduced = Arc::new(Mutex::new(Vec::new()));
    let port = Arc::new(StarterPresets {
        presets: presets.clone(),
        state: Arc::clone(&state),
        created: Arc::clone(&created),
        introduced: Arc::clone(&introduced),
    });
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(port)
            .with_notify_bots_changed(Arc::new(|_| {})),
    );
    let preset_id = presets[0].id.clone();
    let body = aiden_json::json!({ "presetId": preset_id });
    let (phone_a, phone_b) = tokio::join!(
        service.create_from_preset("device_a", "preset-request-0001", &body, false),
        service.create_from_preset("device_b", "preset-request-0002", &body, false),
    );
    let a = phone_a.unwrap();
    let b = phone_b.unwrap();
    let later = service.create_from_preset("device_a", "preset-request-0003", &body, false).await.unwrap();
    assert_eq!(created.lock().unwrap().len(), 1, "one Bot");
    let bot_id_of = |v: &Value| v.get("bot").and_then(|b| b.get("id")).and_then(Value::as_str).map(str::to_owned);
    let ids: std::collections::HashSet<String> =
        [bot_id_of(&a), bot_id_of(&b), bot_id_of(&later)].into_iter().flatten().collect();
    assert_eq!(ids.len(), 1, "every caller gets the same Bot");
    let created_flags = [a.get("created"), b.get("created"), later.get("created")]
        .into_iter()
        .filter_map(|v| v.and_then(Value::as_bool))
        .filter(|created| *created)
        .count();
    assert_eq!(created_flags, 1);
    assert_eq!(introduced.lock().unwrap().len(), 1, "only the creating call sends the self-intro");
    service.close().await;
}

fn interrupted_service(
    conversation: TestConversation,
    fake: &Arc<TestRuntime>,
    extra: impl FnOnce(AidenRemoteBotSessionOptions) -> AidenRemoteBotSessionOptions,
) -> AidenRemoteBotSessionService {
    let runtime = runtime_variant(fake, Some(conversation), |_| {});
    let harness = bots_harness(None, true);
    let options = AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
        .with_presets(empty_presets())
        .with_notify_bots_changed(Arc::new(|_| {}))
        .with_projector_idle_ms(60_000);
    AidenRemoteBotSessionService::new(extra(options))
}

/// ts: two phones tapping Resume at once on a turn killed mid-stream make one provider request
#[tokio::test]
async fn two_phones_tapping_resume_at_once_on_a_turn_killed_midstream_make_one_provider_request() {
    let conversation = TestConversation::from_entries(vec![user(1, "hello")]);
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None });
    let provider_calls = Arc::new(AtomicUsize::new(0));
    let provider_calls_hook = Arc::clone(&provider_calls);
    let conv = conversation.clone();
    let runtime = runtime_variant(&fake, Some(conversation.clone()), |hooks| {
        let conversation = conv.clone();
        hooks.resume = Some(Arc::new(move |handle, _bot, _req, _opts| {
            let provider_calls = Arc::clone(&provider_calls_hook);
            let conversation = conversation.clone();
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let current = handle.state();
                if let BotSessionState::Interrupted { submission_id, .. } = current {
                    provider_calls.fetch_add(1, Ordering::SeqCst);
                    handle.calls.resume.fetch_add(1, Ordering::SeqCst);
                    let next = BotSessionState::Running { submission_id };
                    handle.set_state(next.clone());
                    conversation.emit_partial(vec![user(1, "hello")], Some("resum")).await;
                    return Ok(next);
                }
                handle.calls.resume.fetch_add(1, Ordering::SeqCst);
                Ok(current)
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let paused = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(paused.get("state").and_then(Value::as_str), Some("interrupted"));
    assert_eq!(paused.get("interrupted"), Some(&Value::from(true)));
    let resume_body = aiden_json::json!({});
    let (first, second) = tokio::join!(
        service.resume("device_a", BOT_ID, "resume-request-000a", &resume_body, AudienceOptions::default(), false),
        service.resume("device_b", BOT_ID, "resume-request-000b", &resume_body, AudienceOptions::default(), false),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.get("state").and_then(Value::as_str), Some("running"));
    assert_eq!(second, first);
    assert_eq!(provider_calls.load(Ordering::SeqCst), 1, "one provider request");
    fake.set_state(BotSessionState::Idle);
    conversation.emit(vec![user(1, "hello"), assistant(2, "resumed answer")]).await;
    let settled = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(settled.get("state").and_then(Value::as_str), Some("idle"));
    assert!(
        settled
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("text").and_then(Value::as_str) == Some("resumed answer"))
    );
    service.close().await;
}

/// ts: a paused Bot reads as unavailable to phones on every surface the shipped contract decodes, and its writes are stale
#[tokio::test]
async fn a_paused_bot_reads_as_unavailable_to_phones_on_every_surface_the_shipped_contract_decodes_and_its_writes_are_stale()
 {
    let conversation = TestConversation::from_entries(vec![user(1, "hello")]);
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None });
    let state_listener: Arc<Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>> = Arc::new(Mutex::new(None));
    let listener_hook = Arc::clone(&state_listener);
    let runtime = runtime_variant(&fake, Some(conversation.clone()), |hooks| {
        hooks.resume = Some(Arc::new(|handle, _bot, _req, _opts| {
            Box::pin(async move {
                if matches!(handle.state(), BotSessionState::Paused { .. }) {
                    return Err(BotSessionError::new("paused_by_person"));
                }
                let current = handle.state();
                if let BotSessionState::Interrupted { submission_id, .. } = current {
                    let next = BotSessionState::Running { submission_id };
                    handle.set_state(next.clone());
                    return Ok(next);
                }
                Ok(current)
            })
        }));
        hooks.dismiss = Some(Arc::new(|handle, _bot, _req| {
            Box::pin(async move {
                if matches!(handle.state(), BotSessionState::Paused { .. }) {
                    return Err(BotSessionError::new("paused_by_person"));
                }
                handle.set_state(BotSessionState::Idle);
                Ok(BotSessionState::Idle)
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000)
            .with_state_changes(Arc::new(move |listener| {
                *listener_hook.lock().unwrap() = Some(listener);
                Subscription::new(|| {})
            })),
    );
    let mut stream = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    fake.set_state(BotSessionState::Paused { since: 1, by: "mac".to_owned(), interrupted: Some("1".to_owned()) });
    if let Some(listener) = state_listener.lock().unwrap().clone() {
        listener(BOT_ID);
    }
    let session = aiden_remote_proto::bot::session::parse_bot_session(
        &service.session(BOT_ID, AudienceOptions::default()).await.unwrap(),
    )
    .unwrap();
    assert_eq!(session.get("state").and_then(Value::as_str), Some("unavailable"));
    assert_eq!(session.get("interrupted"), Some(&Value::from(false)));
    assert!(
        session
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("message")
                && e.get("text").and_then(Value::as_str) == Some("hello"))
    );
    let stopped = service
        .stop("device_a", BOT_ID, "stop-request-00p1", &aiden_json::json!({}), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(stopped, aiden_json::json!({ "state": "unavailable", "interrupted": false }));
    stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    (frame_type(f) == "state"
                        && f.get("payload").and_then(|p| p.get("state")).and_then(Value::as_str) == Some("unavailable"))
                        || (frame_type(f) == "snapshot"
                            && snapshot_session(f).get("state").and_then(Value::as_str) == Some("unavailable"))
                })
            },
            "the paused state on the stream",
        )
        .await;
    for frame in &stream.frames {
        assert!(
            !aiden_json::to_string(frame).contains("\"paused\""),
            "no frame names a state shipped clients cannot decode"
        );
    }
    for (key, body) in [
        ("send-request-00p1", body("are you there?")),
        ("resume-request-0p1", aiden_json::json!({})),
        ("dismiss-request-0p1", aiden_json::json!({})),
    ] {
        let result = match key {
            "send-request-00p1" => service.send("device_a", BOT_ID, key, &body, AudienceOptions::default()).await,
            "resume-request-0p1" => {
                service.resume("device_a", BOT_ID, key, &body, AudienceOptions::default(), false).await
            }
            _ => service.dismiss("device_a", BOT_ID, key, &body, AudienceOptions::default()).await,
        };
        expect_error(result, ErrorCode::OperationStale, 409);
    }
    fake.set_state(BotSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None });
    if let Some(listener) = state_listener.lock().unwrap().clone() {
        listener(BOT_ID);
    }
    let unpaused = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(unpaused.get("state").and_then(Value::as_str), Some("interrupted"));
    let resumed = service
        .resume("device_a", BOT_ID, "resume-request-0p1", &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();
    assert_eq!(resumed.get("state").and_then(Value::as_str), Some("running"));
    stream.close().await;
    service.close().await;
}

/// ts: deleting a durable Bot while a phone streams its chat closes the stream
#[tokio::test]
async fn deleting_a_durable_bot_while_a_phone_streams_its_chat_closes_the_stream() {
    let conversation = TestConversation::from_entries(vec![user(1, "hello")]);
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None });
    let harness = bots_harness(None, false);
    let application = Arc::clone(&harness.application);
    let runtime = runtime_variant(&fake, Some(conversation.clone()), |_| {});
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let mut stream = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    assert_eq!(snapshot_session(&stream.frames[0]).get("state").and_then(Value::as_str), Some("interrupted"));
    application.set_exists(BOT_ID, false);
    conversation.end();
    stream.until(|s| s.ended, "the stream to end").await;
    assert_eq!(frame_type(stream.frames.last().unwrap()), "closed");
    expect_error(service.session(BOT_ID, AudienceOptions::default()).await, ErrorCode::NotFound, 404);
    stream.close().await;
    service.close().await;
}

async fn wait_approval(approvals: &aiden_bot_runtime::bot_approvals::BotApprovals) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while approvals.pending(Some(BOT_ID)).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
}

/// ts: a phone sees a Bot's waiting approval and allowing it runs the tool and finishes the turn
#[tokio::test]
async fn a_phone_sees_a_bots_waiting_approval_and_allowing_it_runs_the_tool_and_finishes_the_turn() {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_approvals(approvals_port(&approvals)),
    );
    let mut stream = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    assert_eq!(snapshot_session(&stream.frames[0]).get("approval"), Some(&Value::Null));
    let mut request = BotApprovalRequest::new(
        BOT_ID,
        "wait-approval-0001",
        "call_1",
        "send_note",
        "Send a note: lunch on Friday",
        "fp",
    );
    let wait = approvals.request(request);
    let handle = tokio::spawn(async move { wait.await });
    wait_approval(&approvals).await;
    let waiting = service.session(BOT_ID, AudienceOptions::default()).await.unwrap().get("approval").cloned().unwrap();
    assert_eq!(waiting.get("summary").and_then(Value::as_str), Some("Send a note: lunch on Friday"));
    assert_eq!(waiting.get("toolName").and_then(Value::as_str), Some("send_note"));
    assert_eq!(waiting.get("canAllow"), Some(&Value::from(true)));
    let mut keys: Vec<&str> = waiting.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["canAllow", "summary", "toolCallId", "toolName", "waitId"]);
    stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "approval"
                        && f.get("payload").and_then(|p| p.get("approval")).is_some_and(|a| !a.is_null())
                })
            },
            "the approval frame",
        )
        .await;
    let wait_id = waiting.get("waitId").and_then(Value::as_str).unwrap().to_owned();
    assert!(service.owns_approval(&wait_id));
    let resolved =
        service.respond_approval(DEVICE_ID, &wait_id, "allow", "approve-request-0001", None, false).await.unwrap();
    assert_eq!(resolved.get("decision").and_then(Value::as_str), Some("allow"));
    assert_eq!(waiting.get("waitId"), resolved.get("approvalId"));
    assert_eq!(handle.await.unwrap().unwrap().answer, BotApprovalAnswer::Allow);
    stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "approval"
                        && f.get("payload").and_then(|p| p.get("approval")).is_some_and(Value::is_null)
                })
            },
            "the approval to clear",
        )
        .await;
    assert_eq!(service.session(BOT_ID, AudienceOptions::default()).await.unwrap().get("approval"), Some(&Value::Null));
    assert_eq!(
        service.respond_approval(DEVICE_ID, &wait_id, "allow", "approve-request-0001", None, false).await.unwrap(),
        resolved
    );
    expect_error(
        service.respond_approval("device_2", &wait_id, "deny", "approve-request-0002", None, false).await,
        ErrorCode::ApprovalExpired,
        409,
    );
    stream.close().await;
    service.close().await;
}

/// ts: a phone can deny a Bot approval but only the Mac can allow Computer Use
#[tokio::test]
async fn a_phone_can_deny_a_bot_approval_but_only_the_mac_can_allow_computer_use() {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_approvals(approvals_port(&approvals)),
    );
    let request = BotApprovalRequest::new(BOT_ID, "wait-computer-01", "call_cu", "computer_use", "Click it", "fp");
    let wait = approvals.request(request);
    let handle = tokio::spawn(async move { wait.await });
    wait_approval(&approvals).await;
    let waiting = service.session(BOT_ID, AudienceOptions::default()).await.unwrap().get("approval").cloned().unwrap();
    assert_eq!(waiting.get("canAllow"), Some(&Value::from(false)));
    for _ in 0..2 {
        expect_error(
            service.respond_approval(DEVICE_ID, "wait-computer-01", "allow", "approve-request-0003", None, true).await,
            ErrorCode::CapabilityDenied,
            403,
        );
    }
    expect_error(
        service
            .respond_approval(DEVICE_ID, "wait-computer-01", "deny", "approve-request-0004", Some("always"), false)
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert_eq!(approvals.pending(Some(BOT_ID)).len(), 1, "a refused answer leaves it waiting");
    service.respond_approval(DEVICE_ID, "wait-computer-01", "deny", "approve-request-0005", None, false).await.unwrap();
    assert_eq!(handle.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);
    service.close().await;
}

/// ts: a phone holding bot:activity follows a real turn's phases and never sees what the tool was given
#[tokio::test]
async fn a_phone_holding_botactivity_follows_a_real_turns_phases_and_never_sees_what_the_tool_was_given() {
    let planted = "cat /Users/dana/Documents/plan.md && echo sk-live-0123456789abcdef";
    let entries = vec![
        user(1, "Tidy my notes"),
        assistant_with(
            2,
            "",
            "toolUse",
            Some(
                sjson!([{ "type": "toolCall", "id": "call_1", "name": "run_command", "arguments": { "text": planted } }]),
            ),
            None,
        ),
    ];
    let driven = TestConversation::new(
        entries.clone(),
        docs(&[(
            "pi.live",
            sjson!({ "run": { "inputs": [1] }, "tools": [{ "callId": "call_1", "name": "run_command", "status": "running" }] }),
        )]),
    );
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new()),
    );
    let mut stream =
        open_audience_stream(&service, AudienceOptions { activity: true, ..AudienceOptions::default() }, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let phase = |frames: &[Value]| -> Option<String> {
        frames.iter().rev().find_map(|f| {
            let activity = if frame_type(f) == "activity" {
                f.get("payload").and_then(|p| p.get("activity")).cloned()
            } else if frame_type(f) == "snapshot" {
                snapshot_session(f).get("activity").cloned()
            } else {
                None
            };
            activity.and_then(|a| a.get("phase").and_then(Value::as_str).map(str::to_owned))
        })
    };
    stream.until(|s| phase(&s.frames).is_some(), "a live activity phase").await;
    let phases: Vec<String> = stream
        .frames
        .iter()
        .filter_map(|f| {
            if frame_type(f) == "activity" {
                f.get("payload")
                    .and_then(|p| p.get("activity"))
                    .and_then(|a| a.get("phase"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            } else {
                None
            }
        })
        .collect();
    let allowed: Vec<&str> = aiden_remote_proto::bot::BOT_ACTIVITY_PHASES.iter().map(|(k, _, _)| *k).collect();
    for p in &phases {
        assert!(allowed.contains(&p.as_str()), "phase {p}");
    }
    for raw in &stream.raw {
        for secret in ["/Users/dana", "plan.md", "sk-live", "echo "] {
            assert!(!raw.contains(secret), "{secret} reached the phone");
        }
    }
    driven.emit_view(entries, HashMap::new()).await;
    fake.set_state(BotSessionState::Idle);
    driven.emit(vec![user(1, "Tidy my notes"), assistant(3, "Tidied.")]).await;
    stream
        .until(|s| phase(&s.frames).is_none() || s.frames.iter().any(|f| frame_type(f) == "entry"), "the turn to move")
        .await;
    assert!(gapless(&stream.frames));
    stream.close().await;
    service.close().await;
}

/// ts: a phone or desktop chat that opens mid-run, or after the projector's idle close, sees when the run really started
#[tokio::test]
async fn a_phone_or_desktop_chat_that_opens_midrun_or_after_the_projectors_idle_close_sees_when_the_run_really_started()
{
    let driven = TestConversation::new(
        vec![user(1, "Plan dinners")],
        docs(&[("pi.live", sjson!({ "run": { "inputs": [1] } }))]),
    );
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let clock = Arc::new(Mutex::new(1_000i64));
    let clock_hook = Arc::clone(&clock);
    let run_starts = BotRunStarts::default();
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new())
            .with_now(Arc::new(move || *clock_hook.lock().unwrap()))
            .with_run_starts(run_starts)
            .with_projector_idle_ms(20),
    );
    let mut stream =
        open_audience_stream(&service, AudienceOptions { activity: true, ..AudienceOptions::default() }, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    let first = snapshot_session(&stream.frames[0]);
    assert_eq!(first.get("activity"), Some(&aiden_json::json!({ "phase": "preparing", "startedAt": 1_000 })));
    stream.close().await;
    *clock.lock().unwrap() = 91_000;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut reopened =
        service.session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() }).await.unwrap();
    while reopened.get("epoch") == first.get("epoch") {
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for the idle close");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        reopened =
            service.session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() }).await.unwrap();
    }
    assert_eq!(reopened.get("activity"), Some(&aiden_json::json!({ "phase": "preparing", "startedAt": 1_000 })));
    fake.set_state(BotSessionState::Idle);
    assert_eq!(
        service
            .session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() })
            .await
            .unwrap()
            .get("activity"),
        Some(&Value::Null)
    );
    fake.set_state(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    *clock.lock().unwrap() = 120_000;
    assert_eq!(
        service
            .session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() })
            .await
            .unwrap()
            .get("activity"),
        Some(&aiden_json::json!({ "phase": "preparing", "startedAt": 120_000 })),
    );
    service.close().await;
}

/// ts: a device without bot:activity gets each tagged ${kind} bubble without its id, at the same seq
#[tokio::test]
async fn a_device_without_botactivity_gets_each_tagged_kind_bubble_without_its_id_at_the_same_seq() {
    for kind in ["pi.user", BOT_PERSON_INPUT_KIND] {
        let driven = TestConversation::from_entries(Vec::new());
        let fake = fake_runtime(BotSessionState::Running { submission_id: "17".to_owned() });
        let placed: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let placed_hook = Arc::clone(&placed);
        let runtime = runtime_variant(&fake, Some(driven.clone()), move |hooks| {
            hooks.placed = Some(Arc::new(move |_handle, _bot| {
                let placed = Arc::clone(&placed_hook);
                Box::pin(async move { Ok(placed.lock().unwrap_or_else(|e| e.into_inner()).clone()) })
            }));
        });
        let harness = bots_harness(None, true);
        let service = AidenRemoteBotSessionService::new(
            AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
                .with_presets(empty_presets())
                .with_notify_bots_changed(Arc::new(|_| {}))
                .with_projector_idle_ms(60_000)
                .with_turn_intents(BotTurnIntents::new()),
        );
        let mut holder =
            open_audience_stream(&service, AudienceOptions { activity: true, ..AudienceOptions::default() }, BOT_ID)
                .await;
        let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
        holder.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
        legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
        *placed.lock().unwrap_or_else(|e| e.into_inner()) = HashMap::from([("1".to_owned(), "17".to_owned())]);
        let mut tagged = user(1, "Plan dinners");
        tagged.as_object_mut().unwrap().insert("kind".to_owned(), sjson!(kind));
        driven.emit(vec![tagged.clone()]).await;

        *placed.lock().unwrap_or_else(|e| e.into_inner()) = HashMap::new();
        fake.set_state(BotSessionState::Idle);
        driven.emit(vec![tagged, assistant(2, "Monday: soup.")]).await;
        holder
            .until(
                |s| {
                    s.frames.iter().any(|frame| {
                        frame_type(frame) == "entry"
                            && frame.get("payload").and_then(|p| p.get("entry")).and_then(|e| e.get("role"))
                                == Some(&Value::from("assistant"))
                    })
                },
                "the reply",
            )
            .await;
        let holder_len = holder.frames.len();
        legacy.until(|s| s.frames.len() >= holder_len, "the same frames").await;

        let bubbles = |frames: &[Value]| -> Vec<Value> {
            frames
                .iter()
                .filter(|frame| frame_type(frame) == "entry")
                .filter_map(|frame| frame.get("payload").and_then(|p| p.get("entry")).cloned())
                .filter(|entry| entry.get("role") == Some(&Value::from("user")))
                .collect()
        };
        let holder_bubbles = bubbles(&holder.frames);
        assert_eq!(
            holder_bubbles
                .iter()
                .map(|e| e.get("submissionId").and_then(Value::as_str).map(str::to_owned))
                .collect::<Vec<_>>(),
            vec![Some("17".to_owned())],
            "one entry frame, never updated (kind {kind})"
        );
        let legacy_bubbles = bubbles(&legacy.frames);
        let mut untagged = holder_bubbles[0].clone();
        untagged.as_object_mut().unwrap().remove("submissionId");
        assert_eq!(legacy_bubbles, vec![untagged], "the same bubble, without its id (kind {kind})");
        assert_eq!(
            legacy.frames.iter().map(frame_seq).collect::<Vec<_>>(),
            holder.frames.iter().map(frame_seq).collect::<Vec<_>>(),
            "every device stays on one seq"
        );
        assert!(!legacy.raw.iter().any(|data| data.contains("submissionId")));

        let activity_session =
            service.session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() }).await.unwrap();
        let user_entries: Vec<(String, Option<String>)> = activity_session
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|entry| entry.get("role") == Some(&Value::from("user")))
            .map(|entry| {
                (
                    entry.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
                    entry.get("submissionId").and_then(Value::as_str).map(str::to_owned),
                )
            })
            .collect();
        assert_eq!(user_entries, vec![("Plan dinners".to_owned(), Some("17".to_owned()))]);
        let plain = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
        assert!(
            !aiden_json::to_string(&plain).contains("submissionId"),
            "a fetch without bot:activity has no submissionId"
        );
        holder.close().await;
        legacy.close().await;
        service.close().await;
    }
}

/// ts: a person's send carries its submissionId on its bubble in frames and on a reconnect snapshot, and a routine's input never does
#[tokio::test]
async fn a_persons_send_carries_its_submissionid_on_its_bubble_in_frames_and_on_a_reconnect_snapshot_and_a_routines_input_never_does()
 {
    let driven = TestConversation::from_entries(Vec::new());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.send = Some(Arc::new(|_handle, _bot, _input| {
            Box::pin(async {
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: "sub_person".to_owned(),
                    deduped: false,
                })
            })
        }));
        hooks.placed = Some(Arc::new(|_handle, _bot| {
            Box::pin(async { Ok(HashMap::from([("1".to_owned(), "sub_person".to_owned())])) })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new()),
    );
    let mut holder =
        open_audience_stream(&service, AudienceOptions { activity: true, ..AudienceOptions::default() }, BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let receipt = service
        .send(DEVICE_ID, BOT_ID, "send-request-submission-0001", &body("Tidy my notes"), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(receipt.get("submissionId").and_then(Value::as_str), Some("sub_person"));
    let person = sjson!({ "id": 1, "kind": BOT_PERSON_INPUT_KIND, "model": [{ "role": "user", "content": [{ "type": "text", "text": "Tidy my notes" }], "timestamp": 1 }] });
    let routine = sjson!({ "id": 2, "kind": BOT_ROUTINE_INPUT_KIND, "model": [{ "role": "user", "content": [{ "type": "text", "text": "Check my inbox." }], "timestamp": 2 }] });
    driven.emit(vec![person, routine]).await;
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "entry"
                        && f.get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("text"))
                            .and_then(Value::as_str)
                            == Some("Check my inbox.")
                })
            },
            "the routine input",
        )
        .await;
    let bubbles: Vec<(String, Option<String>)> = holder
        .frames
        .iter()
        .filter_map(|f| {
            (frame_type(f) == "entry").then(|| f.get("payload").and_then(|p| p.get("entry")).cloned()).flatten()
        })
        .filter(|e| e.get("role").and_then(Value::as_str) == Some("user"))
        .map(|e| {
            (
                e.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
                e.get("submissionId").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        bubbles,
        vec![("Tidy my notes".to_owned(), Some("sub_person".to_owned())), ("Check my inbox.".to_owned(), None)]
    );
    let reconnect =
        service.session(BOT_ID, AudienceOptions { activity: true, ..AudienceOptions::default() }).await.unwrap();
    assert_eq!(
        reconnect
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|e| e.get("role").and_then(Value::as_str) == Some("user"))
            .map(|e| (
                e.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
                e.get("submissionId").and_then(Value::as_str).map(str::to_owned)
            ))
            .collect::<Vec<_>>(),
        bubbles,
    );
    assert!(!legacy.raw.iter().any(|d| d.contains("submissionId")));
    assert!(
        !aiden_json::to_string(&service.session(BOT_ID, AudienceOptions::default()).await.unwrap())
            .contains("submissionId")
    );
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: a steer and a follow-up placed mid-turn take their queued ids, two at one boundary each their own, in the publish that drops them from Queued
#[tokio::test]
async fn a_steer_and_a_followup_placed_midturn_take_their_queued_ids_two_at_one_boundary_each_their_own_in_the_publish_that_drops_them_from_queued()
 {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let sends = Arc::new(Mutex::new(0usize));
    let sends_hook = Arc::clone(&sends);
    let placed_now: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let placed_hook = Arc::clone(&placed_now);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.send = Some(Arc::new(move |_handle, _bot, _input| {
            let sends = Arc::clone(&sends_hook);
            Box::pin(async move {
                let mut n = sends.lock().unwrap();
                *n += 1;
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: (17 + *n).to_string(),
                    deduped: false,
                })
            })
        }));
        hooks.placed = Some(Arc::new(move |_handle, _bot| {
            let placed = Arc::clone(&placed_hook);
            Box::pin(async move { Ok(placed.lock().unwrap().clone()) })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new()),
    );
    let mut stream =
        open_audience_stream(&service, AudienceOptions { activity: true, ..AudienceOptions::default() }, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let first = service
        .send(DEVICE_ID, BOT_ID, "send-request-placed-0001", &body("Plan dinners"), AudienceOptions::default())
        .await
        .unwrap();
    let follow_up = service
        .send(
            DEVICE_ID,
            BOT_ID,
            "send-request-placed-0002",
            &aiden_json::json!({ "text": "Also a shopping list.", "whenBusy": "queue" }),
            AudienceOptions::default(),
        )
        .await
        .unwrap();
    let steer = service
        .send(
            DEVICE_ID,
            BOT_ID,
            "send-request-placed-0003",
            &aiden_json::json!({ "text": "Keep it vegetarian.", "whenBusy": "steer" }),
            AudienceOptions::default(),
        )
        .await
        .unwrap();
    let ids = [
        first.get("submissionId").and_then(Value::as_str).unwrap().to_owned(),
        follow_up.get("submissionId").and_then(Value::as_str).unwrap().to_owned(),
        steer.get("submissionId").and_then(Value::as_str).unwrap().to_owned(),
    ];
    let mut inbox = HashMap::from([(
        "pi.inbox".to_owned(),
        sjson!({ "items": [
            { "id": 20, "mode": "steer", "content": [{ "type": "text", "text": "Keep it vegetarian." }] },
            { "id": 19, "mode": "followUp", "content": [{ "type": "text", "text": "Also a shopping list." }] },
        ] }),
    )]);
    inbox.insert("pi.live".to_owned(), sjson!({ "run": { "inputs": [1] } }));
    driven.emit_view(vec![user(1, "Plan dinners")], inbox.clone()).await;
    stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "queued"
                        && f.get("payload")
                            .and_then(|p| p.get("queued"))
                            .and_then(Value::as_array)
                            .is_some_and(|q| q.len() == 2)
                })
            },
            "both waiting",
        )
        .await;
    let queued = stream
        .frames
        .iter()
        .rev()
        .find(|f| frame_type(f) == "queued")
        .unwrap()
        .get("payload")
        .and_then(|p| p.get("queued"))
        .and_then(Value::as_array)
        .unwrap()
        .clone();
    assert_eq!(queued.len(), 2);
    let queued_ids: Vec<String> =
        queued.iter().filter_map(|q| q.get("submissionId").and_then(Value::as_str).map(str::to_owned)).collect();
    assert!(queued_ids.contains(&ids[1]) && queued_ids.contains(&ids[2]), "{queued_ids:?} vs {ids:?}");
    placed_now.lock().unwrap().insert("2".to_owned(), ids[1].clone());
    placed_now.lock().unwrap().insert("3".to_owned(), ids[2].clone());
    driven
        .emit_view(
            vec![user(1, "Plan dinners"), user(2, "Also a shopping list."), user(3, "Keep it vegetarian.")],
            HashMap::new(),
        )
        .await;
    stream
        .until(
            |s| {
                s.frames
                    .iter()
                    .filter(|f| {
                        frame_type(f) == "entry"
                            && f.get("payload")
                                .and_then(|p| p.get("entry"))
                                .and_then(|e| e.get("role"))
                                .and_then(Value::as_str)
                                == Some("user")
                    })
                    .count()
                    >= 2
            },
            "the placed bubbles",
        )
        .await;
    let user_frames: Vec<Value> = stream
        .frames
        .iter()
        .filter_map(|f| {
            (frame_type(f) == "entry"
                && f.get("payload").and_then(|p| p.get("entry")).and_then(|e| e.get("role")).and_then(Value::as_str)
                    == Some("user"))
            .then(|| f.get("payload").and_then(|p| p.get("entry")).cloned())
            .flatten()
        })
        .collect();
    assert_eq!(user_frames.len(), 2);
    for (frame, expected_id) in user_frames.iter().zip([ids[1].clone(), ids[2].clone()]) {
        assert_eq!(frame.get("submissionId").and_then(Value::as_str), Some(expected_id.as_str()));
    }
    let queued_dropped = stream
        .frames
        .iter()
        .skip_while(|f| {
            !(frame_type(f) == "entry"
                && f.get("payload").and_then(|p| p.get("entry")).and_then(|e| e.get("role")).and_then(Value::as_str)
                    == Some("user"))
        })
        .any(|f| frame_type(f) == "queued");
    assert!(queued_dropped, "queued dropped in the publish that placed them");
    assert!(gapless(&stream.frames));
    stream.close().await;
    service.close().await;
}

/// ts: a phone's pause holds a real Bot: holders read paused and bot_paused, other devices unavailable and operation_stale, and nothing runs
#[tokio::test]
async fn a_phones_pause_holds_a_real_bot_holders_read_paused_and_botpaused_other_devices_unavailable_and_operationstale_and_nothing_runs()
 {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let handoffs = aiden_bot_runtime::bot_handoffs::create_bot_handoffs();
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) }))),
    );
    let holder = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    let paused =
        service.pause(DEVICE_ID, BOT_ID, "pause-request-000001", &aiden_json::json!({}), holder.clone()).await.unwrap();
    assert_eq!(paused.get("state").and_then(Value::as_str), Some("paused"));
    assert_eq!(paused.get("interrupted"), Some(&Value::from(false)));
    let holder_session = service.session(BOT_ID, holder.clone()).await.unwrap();
    assert_eq!(holder_session.get("state").and_then(Value::as_str), Some("paused"));
    let legacy_session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(legacy_session.get("state").and_then(Value::as_str), Some("unavailable"));
    let holder_error = expect_error(
        service.send(DEVICE_ID, BOT_ID, "send-paused-request-1", &body("hi"), holder.clone()).await,
        ErrorCode::BotPaused,
        409,
    );
    assert_eq!(holder_error.as_service_error().message, "This Bot is paused. Resume it to continue.");
    let legacy_error = expect_error(
        service.send(DEVICE_ID, BOT_ID, "send-paused-request-1", &body("hi"), AudienceOptions::default()).await,
        ErrorCode::OperationStale,
        409,
    );
    assert_eq!(legacy_error.as_service_error().message, "This Bot is paused. Resume it to continue.");
    assert!(fake.calls.resume() == 0);
    let unpaused = service.unpause(DEVICE_ID, BOT_ID, "unpause-request-0001", holder).await.unwrap();
    assert_eq!(unpaused.get("state").and_then(Value::as_str), Some("idle"));
    service.close().await;
}

/// ts: revision 69: a Bot's command approval carries its plain words only to approval:plain-words holders
#[tokio::test]
async fn revision_69_a_bots_command_approval_carries_its_plain_words_only_to_approvalplainwords_holders() {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_approvals(approvals_port(&approvals)),
    );
    let mut request =
        BotApprovalRequest::new(BOT_ID, "wait-command-69", "call_69", "run_command", "Run command: rm -rf build", "fp");
    request.reading = Some(
        sjson!({ "explanation": "Deletes the old build folder", "tags": [{ "label": "Deletes files", "tone": "risk" }] }),
    );
    let wait = approvals.request(request);
    let handle = tokio::spawn(async move { wait.await });
    wait_approval(&approvals).await;
    let words_options =
        AudienceOptions { approval_cards: true, approval_plain_words: true, ..AudienceOptions::default() };
    let words = service.session(BOT_ID, words_options.clone()).await.unwrap().get("approval").cloned().unwrap();
    let card = words.get("card").unwrap();
    assert_eq!(card.get("explanation").and_then(Value::as_str), Some("Deletes the old build folder"));
    assert_eq!(card.get("tags"), Some(&aiden_json::json!([{ "label": "Deletes files", "tone": "risk" }])));
    let session = service.session(BOT_ID, words_options).await.unwrap();
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&session).unwrap(), session);
    let cards_only = service
        .session(BOT_ID, AudienceOptions { approval_cards: true, ..AudienceOptions::default() })
        .await
        .unwrap()
        .get("approval")
        .cloned()
        .unwrap();
    assert!(cards_only.get("card").is_some());
    assert!(cards_only.get("card").unwrap().get("explanation").is_none());
    assert!(cards_only.get("card").unwrap().get("tags").is_none());
    let unopted = service
        .session(BOT_ID, AudienceOptions { approval_plain_words: true, ..AudienceOptions::default() })
        .await
        .unwrap()
        .get("approval")
        .cloned()
        .unwrap();
    assert!(unopted.get("card").is_none());
    let wait_id = words.get("waitId").and_then(Value::as_str).unwrap().to_owned();
    service.respond_approval(DEVICE_ID, &wait_id, "deny", "approve-request-69", None, false).await.unwrap();
    assert_eq!(handle.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);
    service.close().await;
}

/// ts: the person takes back a queued message before its turn: it never runs, and a routine's input is not theirs to take
#[tokio::test]
async fn the_person_takes_back_a_queued_message_before_its_turn_it_never_runs_and_a_routines_input_is_not_theirs_to_take()
 {
    let driven = TestConversation::from_entries(vec![user(1, "Tidy my notes")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_hook = Arc::clone(&calls);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.withdraw = Some(Arc::new(move |_handle, _bot, submission_id, person_only| {
            let calls = Arc::clone(&calls_hook);
            Box::pin(async move {
                let mut calls = calls.lock().unwrap();
                let already = calls.iter().any(|c: &String| c.starts_with("18:"));
                calls.push(format!("{submission_id}:{person_only}"));
                Ok(if submission_id == "18" && !already { "withdrawn".to_owned() } else { "gone".to_owned() })
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new()),
    );
    let body = aiden_json::json!({});
    let receipt = service.withdraw_queued(DEVICE_ID, BOT_ID, "18", "withdraw-request-0000001", &body).await.unwrap();
    assert_eq!(receipt, aiden_json::json!({ "submissionId": "18", "outcome": "withdrawn" }));
    assert_eq!(
        service.withdraw_queued(DEVICE_ID, BOT_ID, "18", "withdraw-request-0000001", &body).await.unwrap(),
        receipt
    );
    assert_eq!(
        service
            .withdraw_queued(DEVICE_ID, BOT_ID, "18", "withdraw-request-0000002", &body)
            .await
            .unwrap()
            .get("outcome")
            .and_then(Value::as_str),
        Some("gone")
    );
    assert_eq!(
        service
            .withdraw_queued(DEVICE_ID, BOT_ID, "20", "withdraw-request-0000003", &body)
            .await
            .unwrap()
            .get("outcome")
            .and_then(Value::as_str),
        Some("gone"),
        "a routine's input stays queued"
    );
    expect_error(
        service.withdraw_queued(DEVICE_ID, BOT_ID, "not a submission", "withdraw-request-0000004", &body).await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert_eq!(calls.lock().unwrap().len(), 3, "the replayed key did not call the runtime again");
    assert!(calls.lock().unwrap().iter().all(|c| c.ends_with(":true")), "withdraw is person-only");
    service.close().await;
}

/// rust-only: a phone that knows no such notice shows what the Bot went without as a message of the Bot.
/// It is not taken for the answer that was cut off, and a routine that had nothing to say stays hidden.
#[test]
fn a_phone_is_told_what_the_bot_went_without_in_a_message_it_can_show() {
    let left_out = |id| {
        let away = |name: &str| BotLeftOutConnector { name: name.into(), reason: "It did not answer in time.".into() };
        notice(id, connectors_left_out_notice(&[away("Mail"), away("Notes")]))
    };
    let shown = project_bot_session_entries(
        &[user(1, "Any mail?"), left_out(2), notice(3, sjson!({ "notice": "interrupted" }))],
        &HashMap::new(),
    );
    let [_, told] = &shown[..] else { panic!("{shown:?}") };
    let text = "Mail was left out of this reply: It did not answer in time.\n\n\
                Notes was left out of this reply: It did not answer in time.";
    let id = told.get("id").cloned().expect("an id");
    assert_eq!(told, &aiden_json::json!({ "type": "message", "id": id, "role": "assistant", "text": text }));

    let routine = sjson!({ "id": 2, "kind": BOT_ROUTINE_INPUT_KIND, "model": [{ "role": "user", "content": [{ "type": "text", "text": "Check my inbox." }], "timestamp": 2 }] });
    let silent = project_bot_session_entries(&[routine, left_out(3), assistant(4, "[SILENT]")], &HashMap::new());
    assert!(silent.is_empty(), "{silent:?}");
}

/// rust-only: Electron v0.75.0 sends phones nothing of a routine's report (#1204). Here it is a message of the
/// Bot in fields every app reads; it is no answer that was cut off, and a silent reply does not hide it.
#[test]
fn a_phone_reads_a_routines_report_as_a_message_of_the_bot() {
    let report = |id: u64, unverified: &[&str]| {
        notice(
            id,
            sjson!({
                "notice": "routine_report", "routineId": "r-1", "routineName": "Morning brief", "runId": "run-1",
                "text": "All checks passed.", "unverifiedTools": unverified, "at": 1_700_000_000_000_i64,
            }),
        )
    };
    let said = "Morning brief: All checks passed.";
    let shown = project_bot_session_entries(
        &[
            user(1, "Any mail?"),
            assistant(2, "Let me look"),
            report(3, &["gmail_send"]),
            notice(4, sjson!({ "notice": "interrupted" })),
        ],
        &HashMap::new(),
    );
    let [_, cut_off, told] = &shown[..] else { panic!("{shown:?}") };
    assert_eq!(cut_off.get("interrupted"), Some(&true.into()), "{cut_off:?}");
    let id = told.get("id").cloned().expect("an id");
    let text = format!("{said}\n\nUnverified claim: gmail_send failed during this run.");
    let message = aiden_json::json!({
        "type": "message", "id": id, "role": "assistant", "text": text, "createdAt": "2023-11-14T22:13:20.000Z",
        "label": "Morning brief",
    });
    assert_eq!(told, &message);

    let routine = sjson!({ "id": 2, "kind": BOT_ROUTINE_INPUT_KIND, "model": [{ "role": "user", "content": [{ "type": "text", "text": "Check my inbox." }], "timestamp": 2 }] });
    let quiet = project_bot_session_entries(&[routine, report(3, &[]), assistant(4, "[SILENT]")], &HashMap::new());
    let texts: Vec<_> = quiet.iter().map(|entry| entry.get("text").and_then(|text| text.as_str())).collect();
    assert_eq!(texts, [Some(said)]);
}

/// rust-only: the phones offer Retry only while the failed turn is the last entry (AidenBotSessionModel.swift:3556,
/// AidenBotSessionController.kt:659). A routine's report that comes later is shown in front of it.
#[tokio::test]
async fn a_routines_report_after_a_failed_turn_keeps_retry_on_the_phone() {
    let report = || {
        let data = sjson!({
            "notice": "routine_report", "routineId": "r-1", "routineName": "Morning brief", "runId": "run-1",
            "text": "All checks passed.", "unverifiedTools": [], "at": 1_700_000_000_000_i64,
        });
        notice(3, data)
    };
    let failed = sjson!({ "id": 2, "kind": "pi.assistant", "model": [{
        "role": "assistant", "content": [], "stopReason": "error", "errorMessage": "down", "timestamp": 2,
    }] });
    let kinds = |session: &Value| -> Vec<String> {
        let entries = session.get("entries").and_then(Value::as_array).unwrap();
        let text = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        entries.iter().map(|entry| format!("{} {}", text(entry, "type"), text(entry, "retryText"))).collect()
    };
    let driven = TestConversation::from_entries(vec![user(1, "Any mail?"), failed.clone()]);
    let fake = fake_runtime(BotSessionState::Idle);
    let service = session_service(runtime_variant(&fake, Some(driven.clone()), |_| {}));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;

    driven.emit(vec![user(1, "Any mail?"), failed.clone(), report()]).await;
    // An open chat adds a single entry at its end, so it gets the whole list again.
    stream
        .until(|s| s.frames.iter().filter(|frame| frame_type(frame) == "snapshot").count() == 2, "the new order")
        .await;
    let expected = ["message ", "message ", "failed_turn Any mail?"];
    assert_eq!(kinds(&snapshot_session(stream.frames.last().unwrap())), expected);
    assert_eq!(kinds(&service.session(BOT_ID, AudienceOptions::default()).await.unwrap()), expected);

    // The next message ends the offer, and everything stands in the order it happened in.
    driven.emit(vec![user(1, "Any mail?"), failed, report(), user(4, "Never mind")]).await;
    let session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(kinds(&session), ["message ", "failed_turn Any mail?", "message ", "message "]);
    service.close().await;
}
