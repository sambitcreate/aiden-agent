//! port-of: main/services/aiden-remote-host-runs.test.ts

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_remote_host::HostError;
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunCursor, HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService,
    HostRunServiceOptions, InputAdmission, RunChatAccess, RunDevice, RunInputMode, RunPull,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::{Capability, ErrorCode};

#[derive(Debug, Clone)]
pub(crate) struct Frame {
    id: String,
    pub(crate) event: String,
    sequence: f64,
    terminal: bool,
    pub(crate) payload: Object,
}

fn controller(id: &str) -> RunDevice {
    RunDevice {
        id: id.to_owned(),
        capabilities: vec![Capability::RunsObserve, Capability::RunsControl],
        device_type: None,
    }
}

fn observer(id: &str) -> RunDevice {
    RunDevice { id: id.to_owned(), capabilities: vec![Capability::RunsObserve], device_type: None }
}

pub(crate) fn phone(id: &str) -> RunDevice {
    RunDevice {
        id: id.to_owned(),
        capabilities: vec![Capability::RunsObserve, Capability::RunsControl],
        device_type: Some("iphone".to_owned()),
    }
}

fn parse_frames(frames: &[String]) -> Vec<Frame> {
    frames
        .iter()
        .filter_map(|block| {
            let mut id = String::new();
            let mut event = String::new();
            let mut data = String::new();
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("id: ") {
                    id = rest.to_owned();
                } else if let Some(rest) = line.strip_prefix("event: ") {
                    event = rest.to_owned();
                } else if let Some(rest) = line.strip_prefix("data: ") {
                    data = rest.to_owned();
                }
            }
            let value = aiden_json::parse(&data).ok()?;
            Some(Frame {
                id,
                event,
                sequence: value.get("sequence").and_then(Value::as_f64)?,
                terminal: value.get("terminal").and_then(Value::as_bool)?,
                payload: value.get("payload")?.as_object()?.clone(),
            })
        })
        .collect()
}

/// `drain`: every frame the cursor has ready, without waiting.
pub(crate) fn drain(cursor: &mut HostRunCursor) -> Vec<Frame> {
    let mut frames = Vec::new();
    loop {
        match cursor.pull() {
            RunPull::Frames(batch) => frames.extend(parse_frames(&batch)),
            RunPull::Wait => break,
            RunPull::End | RunPull::Abort => break,
        }
    }
    frames
}

fn schedule_details() -> Value {
    aiden_json::json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": Value::Null,
        "expectedUpdatedAt": Value::Null,
        "enabled": true,
        "name": "Nightly tests",
        "prompt": "Run npm test.",
        "script": Value::Null,
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "nextRunAt": 2_000_000_000_000.0,
        "notify": true,
        "mode": "llm",
        "permission": "full",
        "workspaceId": Value::Null,
        "workspaceName": Value::Null,
        "mcpServerIds": [],
        "mcpServerNames": [],
        "providerId": "local-provider",
        "providerName": "Local Provider",
        "model": "local-model",
        "modelName": "Local Model",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true
    })
}

pub(crate) fn approval(id: &str, extra: &[(&str, Value)]) -> Value {
    let mut object = Object::new();
    object.insert("approvalId", id.into());
    object.insert("summary", "Run npm test".into());
    object.insert("toolCallId", "call-a".into());
    object.insert("toolName", "run_command".into());
    object.insert("scopes", aiden_json::json!(["once", "chat"]));
    object.insert("details", schedule_details());
    for (key, value) in extra {
        object.insert(*key, value.clone());
    }
    Value::Object(object)
}

pub(crate) fn questionnaire(prompt_id: &str, _run_id: &str) -> Value {
    aiden_json::json!({
        "version": 1,
        "promptId": prompt_id,
        "streamId": "run-1",
        "toolCallId": "call-q",
        "questions": [{
            "question": "Which branch should I target?",
            "header": "Branch",
            "options": [
                { "label": "main", "description": "The default branch." },
                { "label": "release", "description": "The release branch." }
            ]
        }],
        "expiresAt": "2026-10-02T12:00:00.000Z"
    })
}

struct Effects {
    cancels: AtomicI64,
    approvals: Mutex<Vec<String>>,
    answers: AtomicI64,
    inputs: Mutex<Vec<String>>,
}

pub(crate) struct Harness {
    pub(crate) registry: Arc<HostRunRegistry>,
    pub(crate) service: Arc<HostRunService>,
    effects: Arc<Effects>,
    accessed: Arc<Mutex<Vec<String>>>,
    access: RunChatAccess,
}

fn access(accessed: Arc<Mutex<Vec<String>>>) -> RunChatAccess {
    Arc::new(move |chat_id: &str| {
        let chat_id = chat_id.to_owned();
        let accessed = Arc::clone(&accessed);
        Box::pin(async move {
            accessed.lock().unwrap().push(chat_id);
            Ok(())
        }) as BoxFut<'static, aiden_remote_host::HostResult<()>>
    })
}

pub(crate) fn harness(options: impl FnOnce(&mut HostRunOptions)) -> Harness {
    let clock = Arc::new(AtomicI64::new(10_000));
    let mut options_value = HostRunOptions::new({
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.load(Ordering::SeqCst) as f64)
    });
    options_value.epoch = Some("epoch-runs".to_owned());
    options(&mut options_value);
    let registry = Arc::new(HostRunRegistry::new(options_value));
    let effects = Arc::new(Effects {
        cancels: AtomicI64::new(0),
        approvals: Mutex::new(Vec::new()),
        answers: AtomicI64::new(0),
        inputs: Mutex::new(Vec::new()),
    });
    let controls = {
        let effects = Arc::clone(&effects);
        let registry = Arc::clone(&registry);
        HostRunControls {
            cancel: {
                let effects = Arc::clone(&effects);
                let registry = Arc::clone(&registry);
                Arc::new(move |run_id: &str| {
                    effects.cancels.fetch_add(1, Ordering::SeqCst);
                    let Some(summary) = registry.summary(run_id) else { return false };
                    if summary.state == aiden_remote_host::host_runs::HostRunState::Done
                        || summary.state == aiden_remote_host::host_runs::HostRunState::Cancelled
                    {
                        return false;
                    }
                    registry.publish(run_id, "chat:done", &aiden_json::json!({ "cancelled": true }));
                    true
                })
            },
            approve: {
                let effects = Arc::clone(&effects);
                let registry = Arc::clone(&registry);
                Arc::new(move |_run_id: &str, _chat_id: &str, approval_id: &str, allow: bool, _scope| {
                    if registry.pending_prompt(approval_id).is_none() {
                        return false;
                    }
                    effects
                        .approvals
                        .lock()
                        .unwrap()
                        .push(format!("{approval_id}:{}", if allow { "allow" } else { "deny" }));
                    registry.resolve_attention(
                        approval_id,
                        Some(aiden_remote_host::host_runs::HostRunPromptResolution::Approval {
                            decision: if allow { "allow" } else { "deny" },
                        }),
                    );
                    true
                })
            },
            answer: {
                let effects = Arc::clone(&effects);
                let registry = Arc::clone(&registry);
                Arc::new(move |_run_id: &str, _chat_id: &str, prompt_id: &str, _response: &Value| {
                    if registry.pending_prompt(prompt_id).is_none() {
                        return AskOutcome::Rejected;
                    }
                    effects.answers.fetch_add(1, Ordering::SeqCst);
                    registry.resolve_attention(
                        prompt_id,
                        Some(aiden_remote_host::host_runs::HostRunPromptResolution::Question { outcome: "answered" }),
                    );
                    AskOutcome::Answered
                })
            },
            admit_input: {
                let effects = Arc::clone(&effects);
                Arc::new(move |_stream_id: &str, _chat_id: &str, mode: RunInputMode, text: &str| {
                    effects.inputs.lock().unwrap().push(format!("{}:{text}", mode.as_str()));
                    Box::pin(async move {
                        Ok(InputAdmission {
                            admitted: true,
                            queue: Some(if mode == RunInputMode::Steer { "steer" } else { "follow-up" }.to_owned()),
                            reason: None,
                            committed: true,
                            message_id: Some("message-1".to_owned()),
                        })
                    }) as BoxFut<'static, aiden_remote_host::HostResult<InputAdmission>>
                })
            },
        }
    };
    let service = Arc::new(HostRunService::new(HostRunServiceOptions {
        registry: Arc::clone(&registry),
        controls,
        now: Arc::new(move || clock.load(Ordering::SeqCst) as f64),
        idempotency_ttl_ms: 600_000.0,
    }));
    let accessed = Arc::new(Mutex::new(Vec::new()));
    let access = access(Arc::clone(&accessed));
    registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    Harness { registry, service, effects, accessed, access }
}

pub(crate) fn open(
    service: &HostRunService,
    device: &RunDevice,
    run_id: &str,
    after: f64,
    checkpoint: bool,
) -> HostRunCursor {
    service.open_run_events(device, run_id, after, None, checkpoint).unwrap()
}

fn rejection<T: std::fmt::Debug>(result: Result<T, HostError>) -> aiden_remote_host::ServiceError {
    match result {
        Ok(value) => panic!("expected the request to be rejected: {value:?}"),
        Err(HostError::Service(error)) => error,
        Err(other) => panic!("expected a service error: {other:?}"),
    }
}

const KEY_A: &str = "key-controller-a-0001";
const KEY_B: &str = "key-controller-b-0001";

/// ts: a run stream replays the journal, follows live events and ends with run.ended
#[tokio::test]
async fn a_run_stream_replays_the_journal_follows_live_events_and_ends_with_run_ended() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": "Hello" }));
    let mut cursor = open(&harness.service, &controller("device-a"), "run-1", 0.0, false);
    let first = drain(&mut cursor);
    assert_eq!(
        first[0].payload,
        *aiden_json::json!({ "runId": "run-1", "chatId": "chat-1", "origin": "renderer" }).as_object().unwrap()
    );
    assert_eq!(first[0].event, "run.started");

    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": " there" }));
    harness.registry.publish(
        "run-1",
        "chat:done",
        &aiden_json::json!({ "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] } }),
    );
    let frames: Vec<Frame> = first.into_iter().chain(drain(&mut cursor)).collect();
    let tail = &frames[frames.len() - 2..];
    assert_eq!(tail[0].event, "done");
    assert!(tail[0].terminal);
    assert_eq!(tail[1].event, "run.ended");
    assert!(tail[1].terminal);
    assert_eq!(tail[1].id, tail[0].id);
    assert_eq!(
        tail[1].payload,
        *aiden_json::json!({ "runId": "run-1", "chatId": "chat-1", "state": "done" }).as_object().unwrap()
    );
    let sequences: Vec<f64> = frames.iter().map(|frame| frame.sequence).collect();
    let mut expected: Vec<f64> = (1..frames.len()).map(|index| index as f64).collect();
    expected.push(tail[0].sequence);
    assert_eq!(sequences, expected);
    assert_eq!(cursor.pull(), RunPull::End);
}

/// ts: Last-Event-ID resumes after the cursor, and a cursor ahead of the journal is refused
#[tokio::test]
async fn last_event_id_resumes_after_the_cursor_and_a_cursor_ahead_of_the_journal_is_refused() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    harness.registry.publish("run-1", "chat:questionnaire", &questionnaire("prompt-1", "run-1"));
    let head = harness.registry.summary("run-1").unwrap().last_sequence;
    let mut resumed = open(&harness.service, &controller("device-a"), "run-1", head - 1.0, false);
    let frames = drain(&mut resumed);
    assert_eq!(
        frames.iter().map(|frame| (frame.sequence, frame.event.as_str())).collect::<Vec<_>>(),
        vec![(head, "question_required")]
    );
    let error = harness.service.open_run_events(&controller("device-a"), "run-1", head + 1.0, None, false);
    let error = match error {
        Ok(_) => panic!("expected the request to be rejected"),
        Err(HostError::Service(error)) => error,
        Err(other) => panic!("expected a service error: {other:?}"),
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.status, 400);
}

/// ts: a cursor behind retention gets a gap snapshot carrying every pending prompt
#[tokio::test]
async fn a_cursor_behind_retention_gets_a_gap_snapshot_carrying_every_pending_prompt() {
    let harness = harness(|options| {
        options.max_events_per_run = 3;
        options.delta_coalesce_ms = 0.0;
    });
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    for delta in ["a", "b", "c", "d"] {
        harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": delta }));
    }
    let mut cursor = open(&harness.service, &controller("device-a"), "run-1", 0.0, false);
    let frames = drain(&mut cursor);
    let snapshot = &frames[0];
    assert_eq!(snapshot.event, "snapshot");
    let payload = &snapshot.payload;
    assert_eq!(payload.get("reason").and_then(Value::as_str), Some("gap"));
    assert_eq!(payload.get("epoch").and_then(Value::as_str), Some("epoch-runs"));
    assert_eq!(payload.get("state").and_then(Value::as_str), Some("needs_approval"));
    assert_eq!(payload.get("pendingApprovalIds"), Some(&aiden_json::json!(["approval-1"])));
    let approvals = payload.get("approvals").and_then(Value::as_array).unwrap();
    assert_eq!(approvals[0].get("approvalId").and_then(Value::as_str), Some("approval-1"));
    assert_eq!(approvals[0].get("details"), Some(&schedule_details()));
    let next_sequence = payload.get("nextSequence").and_then(Value::as_f64).unwrap();
    assert_eq!(snapshot.sequence, next_sequence - 1.0);
    let rest = &frames[1..];
    let expected: Vec<f64> = rest.iter().enumerate().map(|(index, _)| next_sequence + index as f64).collect();
    assert_eq!(rest.iter().map(|frame| frame.sequence).collect::<Vec<_>>(), expected);
    assert_eq!(rest.last().map(|frame| frame.sequence), Some(harness.registry.summary("run-1").unwrap().last_sequence));
}

/// ts: an unknown run is run_gone on every run route
#[tokio::test]
async fn an_unknown_run_is_run_gone_on_every_run_route() {
    let harness = harness(|_| {});
    let missing = match harness.service.open_run_events(&controller("device-a"), "run-missing", 0.0, None, false) {
        Ok(_) => panic!("expected the request to be rejected"),
        Err(HostError::Service(error)) => error,
        Err(other) => panic!("expected a service error: {other:?}"),
    };
    let mut errors = vec![missing];
    errors.push(rejection::<String>(harness.service.chat_id_for_run("run-missing")));
    errors.push(rejection::<String>(harness.service.current_run_id("chat-missing")));
    errors.push(rejection::<Value>(
        harness.service.cancel("device-a", "run-missing", KEY_A, Arc::clone(&harness.access)).await,
    ));
    errors.push(rejection::<Value>(
        harness
            .service
            .submit_input(
                "device-a",
                "run-missing",
                &aiden_json::json!({ "mode": "queue", "text": "hi" }),
                KEY_A,
                Arc::clone(&harness.access),
            )
            .await,
    ));
    errors.push(rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-missing",
                "approval-1",
                &aiden_json::json!({ "decision": "deny" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    ));
    for error in errors {
        assert_eq!(error.code, ErrorCode::RunGone);
        assert_eq!(error.status, 404);
    }
}

/// ts: observers without runs:control see the approval summary but not its tool details
#[tokio::test]
async fn observers_without_runs_control_see_the_approval_summary_but_not_its_tool_details() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    let mut observed = open(&harness.service, &observer("device-observe"), "run-1", 0.0, false);
    let mut controlled = open(&harness.service, &controller("device-control"), "run-1", 0.0, false);
    let observed_prompt = drain(&mut observed).into_iter().find(|frame| frame.event == "approval_required").unwrap();
    let controlled_prompt =
        drain(&mut controlled).into_iter().find(|frame| frame.event == "approval_required").unwrap();
    assert_eq!(observed_prompt.payload.get("summary").and_then(Value::as_str), Some("Run npm test"));
    assert!(!observed_prompt.payload.contains_key("details"));
    assert_eq!(controlled_prompt.payload.get("details"), Some(&schedule_details()));
}

/// ts: a phone attached to a foreign run sees the phone projection: summary, canAllow and no tool details
#[tokio::test]
async fn a_phone_attached_to_a_foreign_run_sees_the_phone_projection_summary_can_allow_and_no_tool_details() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:tool",
        &aiden_json::json!({ "toolName": "run_command", "phase": "call", "args": { "command": "secret" } }),
    );
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-2", &[("details", aiden_json::json!({ "kind": "unrecognized", "secret": "x" }))]),
    );
    let mut cursor = open(&harness.service, &phone("device-phone"), "run-1", 0.0, false);
    let frames = drain(&mut cursor);
    assert_eq!(
        frames[0].payload,
        *aiden_json::json!({ "runId": "run-1", "chatId": "chat-1", "origin": "renderer" }).as_object().unwrap()
    );
    let tool = frames.iter().find(|frame| frame.event == "tool_started").unwrap();
    assert_eq!(tool.payload, *aiden_json::json!({ "toolId": "tool_1", "name": "run_command" }).as_object().unwrap());
    let prompts: Vec<&Object> =
        frames.iter().filter(|frame| frame.event == "approval_required").map(|frame| &frame.payload).collect();
    // A scheduled-task approval may be allowed from the phone with its scopes, but its details never travel.
    assert_eq!(
        prompts[0],
        aiden_json::json!({
            "approvalId": "approval-1",
            "summary": "Run npm test",
            "toolCallId": "call-a",
            "toolName": "run_command",
            "canAllow": true,
            "scopes": ["once", "chat"]
        })
        .as_object()
        .unwrap()
    );
    // Withheld details make the approval deny-only on a phone, without scopes.
    assert_eq!(
        prompts[1],
        aiden_json::json!({
            "approvalId": "approval-2",
            "summary": "Run npm test",
            "toolCallId": "call-a",
            "toolName": "run_command",
            "canAllow": false
        })
        .as_object()
        .unwrap()
    );
}

/// ts: a hook the agent proposed can be denied from a paired Mac but allowed only on the host
#[tokio::test]
async fn a_hook_the_agent_proposed_can_be_denied_from_a_paired_mac_but_allowed_only_on_the_host() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval(
            "approval-1",
            &[("toolName", "hooks".into()), ("details", aiden_json::json!({ "kind": "hook-proposal" }))],
        ),
    );
    let mut controlled = open(&harness.service, &controller("device-mac"), "run-1", 0.0, false);
    let prompt = drain(&mut controlled).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload;
    assert_eq!(prompt.get("detailsOmitted").and_then(Value::as_bool), Some(true));
    assert!(!prompt.contains_key("details"));

    let refused = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-mac"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    assert_eq!(refused.status, 403);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());

    let denied = harness
        .service
        .respond_approval(
            &controller("device-mac"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            KEY_B,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    assert_eq!(denied.get("decision").and_then(Value::as_str), Some("deny"));
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:deny".to_owned()]);
}

/// ts: cancel stops a live run once and a finished run is operation_stale
#[tokio::test]
async fn cancel_stops_a_live_run_once_and_a_finished_run_is_operation_stale() {
    let harness = harness(|_| {});
    let cancelled = harness.service.cancel("device-a", "run-1", KEY_A, Arc::clone(&harness.access)).await.unwrap();
    assert_eq!(
        cancelled,
        aiden_json::json!({ "runId": "run-1", "chatId": "chat-1", "state": "cancelled", "cancelRequested": true })
    );
    assert_eq!(*harness.accessed.lock().unwrap(), vec!["chat-1".to_owned()]);
    assert_eq!(harness.registry.summary("run-1").unwrap().state, aiden_remote_host::host_runs::HostRunState::Cancelled);

    assert_eq!(
        harness.service.cancel("device-a", "run-1", KEY_A, Arc::clone(&harness.access)).await.unwrap(),
        cancelled
    );
    let stale =
        rejection::<Value>(harness.service.cancel("device-b", "run-1", KEY_B, Arc::clone(&harness.access)).await);
    assert_eq!(stale.code, ErrorCode::OperationStale);
    assert_eq!(harness.effects.cancels.load(Ordering::SeqCst), 1);
}

/// ts: revocation closes a device's run streams but never cancels the run
#[tokio::test]
async fn revocation_closes_a_devices_run_streams_but_never_cancels_the_run() {
    let harness = harness(|_| {});
    let mut revoked = open(&harness.service, &controller("device-revoked"), "run-1", 0.0, false);
    let mut kept = open(&harness.service, &controller("device-kept"), "run-1", 0.0, false);
    let revoked_first = drain(&mut revoked);
    let _ = drain(&mut kept);

    harness.service.revoke_device("device-revoked");
    assert_eq!(revoked.pull(), RunPull::Abort);
    assert_eq!(harness.effects.cancels.load(Ordering::SeqCst), 0);
    assert_eq!(harness.registry.summary("run-1").unwrap().state, aiden_remote_host::host_runs::HostRunState::Working);

    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": "still running" }));
    let kept_frames = drain(&mut kept);
    assert_eq!(kept_frames.last().unwrap().event, "text_delta");
    assert_eq!(revoked_first.len(), 1);
    assert!(drain(&mut revoked).is_empty());
}

/// ts: a run stream refused at admission writes nothing and never follows the run
#[tokio::test]
async fn a_run_stream_refused_at_admission_writes_nothing_and_never_follows_the_run() {
    let harness = harness(|_| {});
    let refused = harness.service.open_run_events(
        &controller("device-revoked"),
        "run-1",
        0.0,
        Some(&|| Err(HostError::service(ErrorCode::CredentialRevoked, "This device was revoked.", 403))),
        false,
    );
    let error = match refused {
        Ok(_) => panic!("expected the request to be rejected"),
        Err(HostError::Service(error)) => error,
        Err(other) => panic!("expected a service error: {other:?}"),
    };
    assert_eq!(error.code, ErrorCode::CredentialRevoked);
    assert_eq!(harness.service.stream_count("device-revoked"), 0);

    let mut kept = open(&harness.service, &controller("device-kept"), "run-1", 0.0, false);
    let _ = drain(&mut kept);
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": "after revocation" }));
    let kept_frames = drain(&mut kept);
    assert_eq!(kept_frames.last().unwrap().event, "text_delta");
    assert_eq!(harness.registry.summary("run-1").unwrap().state, aiden_remote_host::host_runs::HostRunState::Working);
}

/// ts: inputs are admitted once per key and malformed inputs are refused
#[tokio::test]
async fn inputs_are_admitted_once_per_key_and_malformed_inputs_are_refused() {
    let harness = harness(|_| {});
    let admitted = harness
        .service
        .submit_input(
            "device-a",
            "run-1",
            &aiden_json::json!({ "mode": "steer", "text": "Use pnpm" }),
            KEY_A,
            Arc::clone(&harness.access),
        )
        .await
        .unwrap();
    assert_eq!(
        admitted,
        aiden_json::json!({
            "runId": "run-1",
            "chatId": "chat-1",
            "mode": "steer",
            "status": "admitted",
            "queue": "steer",
            "committed": true,
            "messageId": "message-1"
        })
    );
    harness
        .service
        .submit_input(
            "device-a",
            "run-1",
            &aiden_json::json!({ "mode": "steer", "text": "Use pnpm" }),
            KEY_A,
            Arc::clone(&harness.access),
        )
        .await
        .unwrap();
    assert_eq!(*harness.effects.inputs.lock().unwrap(), vec!["steer:Use pnpm".to_owned()]);

    for body in [
        aiden_json::json!({ "mode": "steer", "text": "   " }),
        aiden_json::json!({ "mode": "shout", "text": "hi" }),
        aiden_json::json!({ "mode": "queue", "text": "hi", "extra": 1 }),
    ] {
        let invalid = rejection::<Value>(
            harness.service.submit_input("device-a", "run-1", &body, KEY_B, Arc::clone(&harness.access)).await,
        );
        assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    }
}

/// ts: chat access is checked inside the control and a refusal causes no effect
#[tokio::test]
async fn chat_access_is_checked_inside_the_control_and_a_refusal_causes_no_effect() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    let deny: RunChatAccess = Arc::new(|_chat_id: &str| {
        Box::pin(async { Err(HostError::service(ErrorCode::CapabilityDenied, "Bot chats need bot:write.", 403)) })
            as BoxFut<'static, aiden_remote_host::HostResult<()>>
    });
    let error = rejection::<Value>(harness.service.cancel("device-a", "run-1", KEY_A, Arc::clone(&deny)).await);
    assert_eq!(error.code, ErrorCode::CapabilityDenied);
    let approval_error = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_B,
                deny,
                false,
            )
            .await,
    );
    assert_eq!(approval_error.code, ErrorCode::CapabilityDenied);
    assert_eq!(harness.effects.cancels.load(Ordering::SeqCst), 0);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());
    assert_eq!(
        harness.registry.summary("run-1").unwrap().state,
        aiden_remote_host::host_runs::HostRunState::NeedsApproval
    );
}

pub(crate) fn carded(id: &str, caps: &[Capability]) -> RunDevice {
    RunDevice { id: id.to_owned(), capabilities: caps.to_vec(), device_type: Some("iphone".to_owned()) }
}

/// ts: a phone that opted into schedule cards sees the card on run approvals and gap snapshots, nothing else changes
#[tokio::test]
async fn a_phone_that_opted_into_schedule_cards_sees_the_card_on_run_approvals_and_gap_snapshots() {
    let harness = harness(|options| {
        options.max_events_per_run = 3;
        options.delta_coalesce_ms = 0.0;
    });
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    let carded_device = carded(
        "device-cards",
        &[Capability::RunsObserve, Capability::RunsControl, Capability::ScheduleRead, Capability::ScheduleCards],
    );
    // The opt-in alone is not enough: the card carries the task's instructions.
    let unreadable =
        carded("device-no-read", &[Capability::RunsObserve, Capability::RunsControl, Capability::ScheduleCards]);
    let live = |device: &RunDevice| {
        let harness = &harness;
        let device = device.clone();
        async move {
            let mut cursor = open(&harness.service, &device, "run-1", 0.0, false);
            drain(&mut cursor).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload
        }
    };

    let plain = live(&phone("device-plain")).await;
    let with_card = live(&carded_device).await;
    let mut rest = with_card.clone();
    let schedule = rest.remove("schedule").expect("the card");
    assert_eq!(rest, plain, "the card is the only difference");
    assert_eq!(with_card.get("canAllow").and_then(Value::as_bool), Some(true));
    assert!(!with_card.contains_key("details"));
    assert_eq!(schedule.get("name").and_then(Value::as_str), Some("Nightly tests"));
    assert_eq!(schedule.get("prompt").and_then(Value::as_str), Some("Run npm test."));
    assert!(!live(&unreadable).await.contains_key("schedule"));
    // A desktop controller decides from the full details, so it never needs the card.
    let mac =
        live(&RunDevice { id: "device-mac".to_owned(), device_type: Some("mac".to_owned()), ..carded_device.clone() })
            .await;
    assert!(!mac.contains_key("schedule"));
    assert_eq!(mac.get("details"), Some(&schedule_details()));

    // Pushed out of retention, the approval comes back in the gap snapshot with the same card.
    for delta in ["a", "b", "c", "d"] {
        harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": delta }));
    }
    let mut cursor = open(&harness.service, &carded_device, "run-1", 0.0, false);
    let snapshot = drain(&mut cursor).remove(0);
    assert_eq!(snapshot.event, "snapshot");
    let approvals = snapshot.payload.get("approvals").and_then(Value::as_array).unwrap();
    assert_eq!(approvals[0].get("schedule"), Some(&schedule));
    assert_eq!(approvals[0].get("canAllow").and_then(Value::as_bool), Some(true));
}

/// ts: a phone may allow the Computer Use access card from a foreign run with its scopes
#[tokio::test]
async fn a_phone_may_allow_the_computer_use_access_card_from_a_foreign_run_with_its_scopes() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval(
            "approval-1",
            &[
                ("toolName", "computer_use".into()),
                ("details", aiden_json::json!({ "kind": "computer-use-access" })),
                ("scopes", aiden_json::json!(["chat", "always"])),
            ],
        ),
    );
    let mut cursor = open(&harness.service, &phone("device-phone"), "run-1", 0.0, false);
    let prompt = drain(&mut cursor).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload;
    assert_eq!(prompt.get("canAllow").and_then(Value::as_bool), Some(true));
    assert_eq!(prompt.get("scopes"), Some(&aiden_json::json!(["chat", "always"])));
    assert!(!prompt.contains_key("details"));
}

/// ts: a phone may deny a host-only approval but allowing it is refused with no effect
#[tokio::test]
async fn a_phone_may_deny_a_host_only_approval_but_allowing_it_is_refused_with_no_effect() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-1", &[("details", aiden_json::json!({ "kind": "unrecognized" }))]),
    );
    let refused = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &phone("device-phone"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                true,
            )
            .await,
    );
    assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    assert_eq!(refused.status, 403);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());

    let denied = harness
        .service
        .respond_approval(
            &phone("device-phone"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            KEY_B,
            Arc::clone(&harness.access),
            true,
        )
        .await
        .unwrap();
    assert_eq!(denied.get("decision").and_then(Value::as_str), Some("deny"));
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:deny".to_owned()]);
}

/// ts: a phone losing an approval race to the Mac learns the Mac's decision and when it was made
#[tokio::test]
async fn a_phone_losing_an_approval_race_to_the_mac_learns_the_macs_decision_and_when_it_was_made() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    let mut stream = open(&harness.service, &phone("device-phone"), "run-1", 0.0, false);
    let _ = drain(&mut stream);

    let mac = harness
        .service
        .respond_approval(
            &controller("device-mac"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "allow" }),
            KEY_A,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    let lost = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &phone("device-phone"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "deny" }),
                KEY_B,
                Arc::clone(&harness.access),
                true,
            )
            .await,
    );
    assert_eq!(lost.code, ErrorCode::ApprovalResolved);
    assert_eq!(lost.details.clone().unwrap().get("decision"), Some(&Value::from("allow")));
    assert_eq!(lost.details.clone().unwrap().get("resolvedAt"), mac.get("resolvedAt"));
    let resolved = drain(&mut stream).into_iter().find(|frame| frame.event == "approval_resolved").unwrap();
    assert_eq!(resolved.payload.get("approvalId").and_then(Value::as_str), Some("approval-1"));
    assert_eq!(resolved.payload.get("decision").and_then(Value::as_str), Some("allow"));
}

/// ts: two controllers racing one approval: one wins, the loser learns the winning decision
#[tokio::test]
async fn two_controllers_racing_one_approval_one_wins_the_loser_learns_the_winning_decision() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    let winner = harness
        .service
        .respond_approval(
            &controller("device-a"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "allow" }),
            KEY_A,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    assert_eq!(winner.get("decision").and_then(Value::as_str), Some("allow"));
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:allow".to_owned()]);

    let loser = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-b"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "deny" }),
                KEY_B,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(loser.code, ErrorCode::ApprovalResolved);
    assert_eq!(loser.status, 409);
    assert_eq!(loser.details.clone().unwrap().get("decision"), Some(&Value::from("allow")));
    assert_eq!(loser.details.clone().unwrap().get("resolvedAt"), winner.get("resolvedAt"));

    // Each replay returns its original result without a second effect.
    assert_eq!(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                false
            )
            .await
            .unwrap(),
        winner
    );
    let replayed = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-b"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "deny" }),
                KEY_B,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(replayed.code, ErrorCode::ApprovalResolved);
    assert_eq!(replayed.details, loser.details);
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:allow".to_owned()]);
}

/// ts: a reused Idempotency-Key with a different body is refused, and malformed keys are rejected
#[tokio::test]
async fn a_reused_idempotency_key_with_a_different_body_is_refused_and_malformed_keys_are_rejected() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    harness
        .service
        .respond_approval(
            &controller("device-a"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            KEY_A,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    let conflict = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(conflict.status, 409);
    assert_ne!(conflict.code, ErrorCode::ApprovalResolved);

    for key in ["", "short-key", "spaces are not allowed!", &"k".repeat(129), "naïve-key-0000000000"] {
        let invalid =
            rejection::<Value>(harness.service.cancel("device-a", "run-1", key, Arc::clone(&harness.access)).await);
        assert_eq!(invalid.code, ErrorCode::InvalidRequest, "{key}");
    }
    assert_eq!(harness.effects.cancels.load(Ordering::SeqCst), 0);
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:deny".to_owned()]);
}

/// ts: allowing an approval whose details were withheld must happen on the host
#[tokio::test]
async fn allowing_an_approval_whose_details_were_withheld_must_happen_on_the_host() {
    let harness = harness(|options| options.max_event_bytes_per_run = 2_048);
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-1", &[("details", aiden_json::json!({ "blob": "x".repeat(4_096) }))]),
    );
    assert_eq!(
        harness.registry.pending_prompt("approval-1").unwrap().payload.get("detailsOmitted").and_then(Value::as_bool),
        Some(true)
    );
    let refused = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    assert_eq!(refused.status, 403);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());

    let denied = harness
        .service
        .respond_approval(
            &controller("device-a"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            KEY_B,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    assert_eq!(denied.get("decision").and_then(Value::as_str), Some("deny"));
}

/// ts: a command whose summary was cut short can be denied remotely but allowed only on the host
#[tokio::test]
async fn a_command_whose_summary_was_cut_short_can_be_denied_remotely_but_allowed_only_on_the_host() {
    let harness = harness(|_| {});
    let command = format!("Run command: echo {}; rm -rf ~/work", "x".repeat(2_100));
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-1", &[("summary", command.as_str().into()), ("details", Value::Null)]),
    );
    let journaled = harness.registry.pending_prompt("approval-1").unwrap().payload;
    assert!(!journaled.get("summary").and_then(Value::as_str).unwrap_or_default().contains("rm -rf"));
    assert_eq!(journaled.get("detailsOmitted").and_then(Value::as_bool), Some(true));

    let refused = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());
    let denied = harness
        .service
        .respond_approval(
            &controller("device-a"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            KEY_B,
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    assert_eq!(denied.get("decision").and_then(Value::as_str), Some("deny"));
}

/// ts: a prompt from another run is not_found and an unoffered scope is invalid
#[tokio::test]
async fn a_prompt_from_another_run_is_not_found_and_an_unoffered_scope_is_invalid() {
    let harness = harness(|_| {});
    harness.registry.begin("run-2", "chat-2", HostRunOrigin::Remote);
    harness.registry.publish(
        "run-2",
        "chat:approval",
        &approval("approval-2", &[("scopes", aiden_json::json!(["once"]))]),
    );
    let foreign = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-1",
                "approval-2",
                &aiden_json::json!({ "decision": "deny" }),
                KEY_A,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(foreign.code, ErrorCode::NotFound);
    let scope = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &controller("device-a"),
                "run-2",
                "approval-2",
                &aiden_json::json!({ "decision": "allow", "scope": "workspace" }),
                KEY_B,
                Arc::clone(&harness.access),
                false,
            )
            .await,
    );
    assert_eq!(scope.code, ErrorCode::InvalidRequest);
}

/// ts: two controllers racing one question: the loser learns the outcome
#[tokio::test]
async fn two_controllers_racing_one_question_the_loser_learns_the_outcome() {
    let harness = harness(|_| {});
    harness.registry.publish("run-1", "chat:questionnaire", &questionnaire("prompt-1", "run-1"));
    let body = aiden_json::json!({ "cancelled": false, "answers": [{ "selected": ["main"] }] });
    let won = harness
        .service
        .respond_question("device-a", "run-1", "prompt-1", &body, KEY_A, Arc::clone(&harness.access))
        .await
        .unwrap();
    assert_eq!(won.get("outcome").and_then(Value::as_str), Some("answered"));
    let lost = rejection::<Value>(
        harness
            .service
            .respond_question("device-b", "run-1", "prompt-1", &body, KEY_B, Arc::clone(&harness.access))
            .await,
    );
    assert_eq!(lost.code, ErrorCode::QuestionAlreadyResolved);
    assert_eq!(lost.details.clone().unwrap().get("outcome"), Some(&Value::from("answered")));
    assert_eq!(lost.details.clone().unwrap().get("resolvedAt"), won.get("resolvedAt"));
    assert_eq!(harness.effects.answers.load(Ordering::SeqCst), 1);
}

/// ts: a late reader joins a long active run in one frame and the next token advances its cursor
#[tokio::test]
async fn a_late_reader_joins_a_long_active_run_in_one_frame_and_the_next_token_advances_its_cursor() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:timeline",
        &aiden_json::json!({ "timeline": {
            "version": 3, "generationId": "run-1", "startedAt": 1000, "status": "running", "steps": []
        } }),
    );
    for _ in 0..70 {
        harness.registry.publish("run-1", "chat:status", &aiden_json::json!({}));
    }
    harness.registry.publish("run-1", "chat:approval", &approval("approval-1", &[]));
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": "Before attach" }));
    let mut stream = open(&harness.service, &phone("phone"), "run-1", 0.0, true);
    let frames = drain(&mut stream);
    assert_eq!(frames.len(), 1);
    let sequence = frames[0].sequence;
    let payload = frames[0].payload.clone();
    assert_eq!(payload.get("replyText").and_then(Value::as_str), Some("Before attach"));
    assert_eq!(payload.get("nextSequence").and_then(Value::as_f64), Some(sequence + 1.0));
    let approvals = payload.get("approvals").and_then(Value::as_array).unwrap();
    assert_eq!(approvals[0].get("canAllow").and_then(Value::as_bool), Some(true));
    assert_eq!(approvals[0].get("details"), None);
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": " and after" }));
    let next: Vec<(String, f64, Option<String>)> = drain(&mut stream)
        .into_iter()
        .map(|frame| {
            (frame.event, frame.sequence, frame.payload.get("text").and_then(Value::as_str).map(str::to_owned))
        })
        .collect();
    assert_eq!(next, vec![("text_delta".to_owned(), sequence + 1.0, Some(" and after".to_owned()))]);
    let mut resumed = open(&harness.service, &phone("another"), "run-1", sequence, true);
    let events: Vec<String> = drain(&mut resumed).into_iter().map(|frame| frame.event).collect();
    assert_eq!(events, vec!["text_delta".to_owned()]);
}

/// ts: a capped channel preserves the other live content and a provider reset starts both over
#[tokio::test]
async fn a_capped_channel_preserves_the_other_live_content_and_a_provider_reset_starts_both_over() {
    let harness = harness(|options| {
        options.max_events_per_run = 2;
        options.delta_coalesce_ms = 0.0;
    });
    harness.registry.publish("run-1", "chat:reasoning-delta", &aiden_json::json!({ "delta": "x".repeat(32_769) }));
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "delta": "Visible answer" }));
    let mut gap = open(&harness.service, &observer("new"), "run-1", 0.0, true);
    let payload = drain(&mut gap).remove(0).payload;
    assert_eq!(payload.get("replyReasoning"), None);
    assert_eq!(payload.get("replyText").and_then(Value::as_str), Some("Visible answer"));
    let mut legacy = open(&harness.service, &observer("old"), "run-1", 0.0, false);
    let frames = drain(&mut legacy);
    assert_eq!(frames[0].payload.get("replyText"), None);
    assert_eq!(
        frames[1..].iter().map(|frame| frame.event.as_str()).collect::<Vec<_>>(),
        vec!["reasoning_delta", "text_delta"]
    );
    harness.registry.publish("run-1", "chat:delta", &aiden_json::json!({ "reset": true }));
    harness.registry.publish("run-1", "chat:reasoning-delta", &aiden_json::json!({ "delta": "Retrying" }));
    let mut retry = open(&harness.service, &observer("retry"), "run-1", 0.0, true);
    let payload = drain(&mut retry).remove(0).payload;
    assert_eq!(payload.get("replyText").and_then(Value::as_str), Some(""));
    assert_eq!(payload.get("replyReasoning").and_then(Value::as_str), Some("Retrying"));
}

/// ts: a Mac card's Allow in this workspace never reaches a Remote reader and cannot be answered from one
#[tokio::test]
async fn a_mac_cards_allow_in_this_workspace_never_reaches_a_remote_reader_and_cannot_be_answered_from_one() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval(
            "approval-1",
            &[
                ("toolName", "computer_use".into()),
                ("details", aiden_json::json!({ "kind": "computer-use-access" })),
                ("scopes", aiden_json::json!(["once", "chat", "workspace"])),
            ],
        ),
    );
    for device in [controller("device-a"), observer("device-o"), phone("device-phone")] {
        let mut cursor = open(&harness.service, &device, "run-1", 0.0, false);
        let prompt = drain(&mut cursor).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload;
        let scopes = prompt.get("scopes").and_then(Value::as_array);
        assert!(
            !scopes.is_some_and(|scopes| scopes.iter().any(|scope| scope.as_str() == Some("workspace"))),
            "{}",
            device.id
        );
    }
    for (key, phone_scoped) in [(KEY_A, false), (KEY_B, true)] {
        let refused = rejection::<Value>(
            harness
                .service
                .respond_approval(
                    &controller("device-a"),
                    "run-1",
                    "approval-1",
                    &aiden_json::json!({ "decision": "allow", "scope": "workspace" }),
                    key,
                    Arc::clone(&harness.access),
                    phone_scoped,
                )
                .await,
        );
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
    }
    assert!(harness.effects.approvals.lock().unwrap().is_empty());
    let denied = harness
        .service
        .respond_approval(
            &controller("device-a"),
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "deny" }),
            "key-controller-c-0001",
            Arc::clone(&harness.access),
            false,
        )
        .await
        .unwrap();
    assert_eq!(denied.get("decision").and_then(Value::as_str), Some("deny"));
}

/// ts: a Mac card left with only a one-time allow carries no scopes to any Remote reader
#[tokio::test]
async fn a_mac_card_left_with_only_a_one_time_allow_carries_no_scopes_to_any_remote_reader() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval(
            "approval-1",
            &[
                ("toolName", "computer_use".into()),
                ("details", aiden_json::json!({ "kind": "computer-use-access" })),
                ("scopes", aiden_json::json!(["once", "workspace"])),
            ],
        ),
    );
    for device in [controller("device-a"), observer("device-o"), phone("device-phone")] {
        let mut cursor = open(&harness.service, &device, "run-1", 0.0, false);
        let prompt = drain(&mut cursor).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload;
        assert!(!prompt.contains_key("scopes"), "{}", device.id);
    }
}

/// ts: revision 61: a phone holding approval:cards gets the typed card and may allow exactly what it offers
#[tokio::test]
async fn revision_61_a_phone_holding_approval_cards_gets_the_typed_card_and_may_allow_exactly_what_it_offers() {
    let harness = harness(|_| {});
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-1", &[("summary", "Run command: npm test".into()), ("details", Value::Null)]),
    );
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval("approval-2", &[("details", aiden_json::json!({ "kind": "unrecognized" }))]),
    );
    let carded_device =
        carded("device-cards", &[Capability::RunsObserve, Capability::RunsControl, Capability::ApprovalCards]);
    let mut cursor = open(&harness.service, &carded_device, "run-1", 0.0, false);
    let prompts: Vec<Object> = drain(&mut cursor)
        .into_iter()
        .filter(|frame| frame.event == "approval_required")
        .map(|frame| frame.payload)
        .collect();
    let card = prompts[0].get("card").and_then(Value::as_object).unwrap();
    assert_eq!(card.get("kind").and_then(Value::as_str), Some("mac"));
    assert_eq!(card.get("body"), Some(&aiden_json::json!({ "format": "command", "text": "npm test" })));
    let labels: Vec<&str> = card
        .get("buttons")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|button| button.get("label").and_then(Value::as_str))
        .collect();
    assert_eq!(labels, vec!["Deny", "Allow once", "Allow in this chat"]);
    assert_eq!(prompts[0].get("canAllow").and_then(Value::as_bool), Some(true));
    // A kind the card model does not know is deny-only, on the card and in canAllow.
    let decisions: Vec<&str> = prompts[1]
        .get("card")
        .and_then(|card| card.get("buttons"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|button| button.get("decision").and_then(Value::as_str))
        .collect();
    assert_eq!(decisions, vec!["deny"]);
    assert_eq!(prompts[1].get("canAllow").and_then(Value::as_bool), Some(false));
    // A phone without the opt-in sees no card.
    let mut plain = open(&harness.service, &phone("device-plain"), "run-1", 0.0, false);
    assert!(
        !drain(&mut plain).iter().any(|frame| frame.event == "approval_required" && frame.payload.contains_key("card"))
    );

    let always = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &carded_device,
                "run-1",
                "approval-1",
                &aiden_json::json!({ "decision": "allow", "scope": "always" }),
                KEY_A,
                Arc::clone(&harness.access),
                true,
            )
            .await,
    );
    assert_eq!(always.code, ErrorCode::CapabilityDenied, "a scope the card does not offer is refused");
    let refused = rejection::<Value>(
        harness
            .service
            .respond_approval(
                &carded_device,
                "run-1",
                "approval-2",
                &aiden_json::json!({ "decision": "allow" }),
                KEY_B,
                Arc::clone(&harness.access),
                true,
            )
            .await,
    );
    assert_eq!(refused.code, ErrorCode::CapabilityDenied);
    assert!(harness.effects.approvals.lock().unwrap().is_empty());
    harness
        .service
        .respond_approval(
            &carded_device,
            "run-1",
            "approval-1",
            &aiden_json::json!({ "decision": "allow", "scope": "chat" }),
            "key-controller-c-0001",
            Arc::clone(&harness.access),
            true,
        )
        .await
        .unwrap();
    assert_eq!(*harness.effects.approvals.lock().unwrap(), vec!["approval-1:allow".to_owned()]);
}

/// ts: revision 69: only a phone holding approval:plain-words gets the command's plain words, and no reader sees the raw reading
#[tokio::test]
async fn revision_69_only_a_phone_holding_approval_plain_words_gets_the_commands_plain_words() {
    let harness = harness(|_| {});
    let reading = aiden_json::json!({
        "explanation": "Runs the project's tests",
        "tags": [{ "label": "Uses the internet", "tone": "risk" }]
    });
    harness.registry.publish(
        "run-1",
        "chat:approval",
        &approval(
            "approval-1",
            &[("summary", "Run command: npm test".into()), ("details", Value::Null), ("reading", reading.clone())],
        ),
    );
    let prompt = |harness: &Harness, device: RunDevice| {
        let mut cursor = open(&harness.service, &device, "run-1", 0.0, false);
        drain(&mut cursor).into_iter().find(|frame| frame.event == "approval_required").unwrap().payload
    };
    let words = prompt(
        &harness,
        carded(
            "device-words",
            &[
                Capability::RunsObserve,
                Capability::RunsControl,
                Capability::ApprovalCards,
                Capability::ApprovalPlainWords,
            ],
        ),
    );
    let card = words.get("card").and_then(Value::as_object).unwrap();
    assert_eq!(card.get("explanation").and_then(Value::as_str), Some("Runs the project's tests"));
    assert_eq!(card.get("tags"), reading.get("tags"));
    assert_eq!(card.get("body"), Some(&aiden_json::json!({ "format": "command", "text": "npm test" })));

    let cards = prompt(
        &harness,
        carded("device-cards", &[Capability::RunsObserve, Capability::RunsControl, Capability::ApprovalCards]),
    );
    let card = cards.get("card").and_then(Value::as_object).unwrap();
    assert!(!card.contains_key("explanation"));
    assert!(!card.contains_key("tags"));

    for reader in [
        words,
        cards,
        prompt(&harness, phone("device-plain")),
        prompt(&harness, controller("device-a")),
        prompt(&harness, observer("device-o")),
    ] {
        assert!(!reader.contains_key("reading"));
    }
}
