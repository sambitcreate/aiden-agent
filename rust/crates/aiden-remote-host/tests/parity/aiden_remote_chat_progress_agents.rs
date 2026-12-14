//! port-of: main/services/aiden-remote-chat-progress.test.ts
//!
//! All 30 v0.4 agent-roster, control, question, acceptance, custom-agent, usage, watchdog,
//! workflow, workflow-resume, SSE-cursor/drain, and Bot-controls-isolation cases ported 1:1.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService, ProgressPull};
use aiden_remote_host::chat_progress_agents::{
    AgentProgressPorts, AgentRosterProjectionOptions, AgentSnapshotList, PendingAgentQuestion,
    TrustedSubagentSnapshots, bounded_unicode_prefix,
};
use aiden_remote_host::chat_progress_authorize::{
    AuthorizedProgressChat, ChatProgressAuthorizePorts, ChatProgressAuthorizer, ProgressAuthorizeDevice,
    ProgressChatMeta,
};
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::agent_roster::parse_chat_agent_roster;
use aiden_remote_proto::{Capability, ErrorCode};

fn todo() -> Value {
    json!({
        "version": 1,
        "chatId": "chat-1",
        "availability": "ready",
        "tasks": [{"id": 1, "subject": "Verify changes", "status": "pending"}]
    })
}

fn run_v1() -> Value {
    json!({
        "version": 1,
        "runId": "private-run",
        "groupId": "private-group",
        "childId": "private-child",
        "generationId": "generation-1",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "reviewer",
        "label": "Review changes",
        "taskPreview": "Private child instruction",
        "state": "completed",
        "startedAt": 10,
        "updatedAt": 20,
        "finishedAt": 20,
        "modelId": "test-model",
        "turns": 1,
        "tools": 2,
        "tokens": 30,
        "warnings": [],
        "terminalMarkdown": "Private child result"
    })
}

fn live_v2_run() -> Value {
    json!({
        "version": 2,
        "runId": "private-live-run",
        "groupId": "private-group",
        "generationId": "generation-live",
        "childId": "private-child",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 2,
        "role": "implementer",
        "label": "Implement the change",
        "taskPreview": "Private child instruction",
        "state": "running",
        "startedAt": 10,
        "updatedAt": 20,
        "modelId": "test-model",
        "turns": 1,
        "tools": 1,
        "tokens": 10,
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1
    })
}

fn with_obj(mut base: Value, f: impl FnOnce(&mut Object)) -> Value {
    f(base.as_object_mut().unwrap());
    base
}

fn authorized(chat_id: &str) -> AuthorizedProgressChat {
    AuthorizedProgressChat { id: chat_id.to_owned(), latest_generation_id: Some("generation-1".to_owned()) }
}

type Authorize =
    Arc<dyn Fn(String, String, Capability) -> BoxFut<'static, HostResult<AuthorizedProgressChat>> + Send + Sync>;
type ReadTodo = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Value>> + Send + Sync>;
type Enabled = Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync>;

struct Opts {
    instance_id: String,
    epoch: String,
    events: Option<Arc<ChatProgressEvents>>,
    authorize: Option<Authorize>,
    read_todo: Option<ReadTodo>,
    app_controls_enabled: Option<Enabled>,
    agents: AgentProgressPorts,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            instance_id: "instance-1".to_owned(),
            epoch: "epoch-1".to_owned(),
            events: None,
            authorize: None,
            read_todo: None,
            app_controls_enabled: None,
            agents: AgentProgressPorts::default(),
        }
    }
}

struct Fix {
    service: Arc<ChatProgressService>,
    events: Arc<ChatProgressEvents>,
}

fn fixture(mut opts: Opts) -> Fix {
    let events = opts.events.unwrap_or_default();
    if opts.agents.read_agents.is_none() {
        opts.agents.read_agents = Some(Arc::new(|_| {
            let r = run_v1();
            Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
        }));
    }
    let service = Arc::new(
        ChatProgressService::new(
            ChatProgressPorts {
                instance_id: opts.instance_id,
                authorize: opts.authorize.unwrap_or_else(|| {
                    Arc::new(|device_id, chat_id, _| {
                        assert_eq!(device_id, "device-1");
                        assert_eq!(chat_id, "chat-1");
                        Box::pin(async move { Ok(authorized("chat-1")) })
                    })
                }),
                app_controls_enabled: opts.app_controls_enabled,
                read_todo: opts.read_todo.unwrap_or_else(|| {
                    Arc::new(|_| {
                        let t = todo();
                        Box::pin(async move { Ok(t) })
                    })
                }),
                events: Arc::clone(&events),
                now: Arc::new(|| 1000.0),
            },
            opts.epoch,
        )
        .with_agent_ports(opts.agents),
    );
    Fix { service, events }
}

fn frames(pull: ProgressPull) -> String {
    match pull {
        ProgressPull::Frames(list) => list.join(""),
        ProgressPull::Wait => String::new(),
        ProgressPull::Abort => panic!("stream aborted unexpectedly"),
    }
}

fn last_id(text: &str) -> u64 {
    text.lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .filter_map(|n| n.parse::<u64>().ok())
        .next_back()
        .expect("at least one SSE id")
}

fn assert_service_err(err: HostError, code: ErrorCode, status: u16) {
    match err {
        HostError::Service(svc) => {
            assert_eq!(svc.code, code, "unexpected error code: {svc:?}");
            assert_eq!(svc.status, status, "unexpected status: {svc:?}");
        }
        other => panic!("expected Service error ({code:?}, {status}), got {other:?}"),
    }
}

/// ts: remote-issued public turn identities round-trip through roster selection
#[tokio::test]
async fn remote_issued_public_turn_identities_round_trip_through_roster_selection() {
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            public_turn_id: Some(Arc::new(|chat_id, gen_id| {
                (chat_id == "chat-1" && gen_id == "generation-1").then(|| "turn_public_01".to_owned())
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(roster.get("turnId").and_then(Value::as_str), Some("turn_public_01"));
    let selected =
        service.agent_roster("device-1", "chat-1", Some("turn_public_01"), Default::default()).await.unwrap();
    assert_eq!(selected.get("turnId").and_then(Value::as_str), Some("turn_public_01"));
    let err =
        service.agent_roster("device-1", "chat-1", Some("turn_missing_01"), Default::default()).await.unwrap_err();
    assert!(err.to_string().contains("unavailable"), "unexpected err: {err}");
}

/// ts: roster dedupes milestone kinds and projects closed producer notices
#[tokio::test]
async fn roster_dedupes_milestone_kinds_and_projects_closed_producer_notices() {
    let custom = with_obj(run_v1(), |o| {
        o.insert("milestones", json!(["reading", "searching", "reading"]));
        o.insert("projectionNotices", json!(["task_truncated", "report_truncated"]));
    });
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let c = custom.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![c])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let a0 = &roster.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(a0.get("milestones"), Some(&json!(["reading", "searching"])));
    assert_eq!(a0.get("notices"), Some(&json!(["task_truncated", "report_truncated"])));
}

/// ts: generations without an issued public turn get a stable minted identity
#[tokio::test]
async fn generations_without_an_issued_public_turn_get_a_stable_minted_identity() {
    let Fix { service, .. } = fixture(Opts::default());
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let turn_id = roster.get("turnId").and_then(Value::as_str).unwrap();
    assert!(turn_id.starts_with("turn_"));
    assert!(turn_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')));
    let selected = service.agent_roster("device-1", "chat-1", Some(turn_id), Default::default()).await.unwrap();
    assert_eq!(selected.get("turnId").and_then(Value::as_str), Some(turn_id));
    assert_eq!(
        selected.get("agents").unwrap().as_array().unwrap().len(),
        roster.get("agents").unwrap().as_array().unwrap().len()
    );
}

/// ts: inactive background coordinator runs do not appear in foreground mobile rosters
#[tokio::test]
async fn inactive_background_coordinator_runs_do_not_appear_in_foreground_mobile_rosters() {
    let bg = with_obj(run_v1(), |o| {
        o.insert("version", 2.into());
        o.insert("execution", "background".into());
        o.insert("context", "fresh".into());
        o.insert("depth", 1.into());
        o.insert("authorityRevision", 1.into());
    });
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let b = bg.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![b])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(roster.get("agents"), Some(&json!([])));
    assert!(roster.get("previousTurns").is_none());
}

/// ts: public agents retain display facts but omit private identities, instructions and results
#[tokio::test]
async fn public_agents_retain_display_facts_but_omit_private_identities_instructions_and_results() {
    let Fix { service, .. } = fixture(Opts::default());
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let a0 = &roster.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(a0.get("label").and_then(Value::as_str), Some("Review changes"));
    assert_eq!(a0.get("state").and_then(Value::as_str), Some("completed"));
    assert!(a0.get("agentId").and_then(Value::as_str).unwrap().starts_with("agent_"));
    let turn_id = roster.get("turnId").and_then(Value::as_str).unwrap();
    assert!(turn_id.starts_with("turn_"));

    let serialized = aiden_json::to_string(&roster);
    for private in [
        "private-run",
        "private-child",
        "private-group",
        "generation-1",
        "workspace-1",
        "Private child instruction",
        "Private child result",
    ] {
        assert!(!serialized.contains(private), "leaked private value: {private}");
    }
    let selected = service.agent_roster("device-1", "chat-1", Some(turn_id), Default::default()).await.unwrap();
    let mut expected = roster.clone();
    let rev = roster.get("revision").and_then(Value::as_f64).unwrap();
    expected.as_object_mut().unwrap().insert("revision", Value::from(rev + 1.0));
    assert_eq!(selected, expected);

    let err = service.agent_roster("device-1", "chat-1", Some("turn_other"), Default::default()).await.unwrap_err();
    assert!(err.to_string().contains("unavailable"));
}

/// ts: public agent text keeps surrogate pairs at the protocol bounds
#[tokio::test]
async fn public_agent_text_keeps_surrogate_pairs_at_the_protocol_bounds() {
    let label_at_boundary = format!("{}😀", "l".repeat(119));
    let model_id_at_boundary = format!("{}🚀", "m".repeat(159));
    let bounded_label = bounded_unicode_prefix(&label_at_boundary, 120);
    let bounded_model_id = bounded_unicode_prefix(&model_id_at_boundary, 160);

    assert_eq!(label_at_boundary.encode_utf16().count(), 121);
    assert_eq!(model_id_at_boundary.encode_utf16().count(), 161);
    assert_eq!(bounded_label.chars().count(), 120);
    assert_eq!(bounded_model_id.chars().count(), 160);
    assert_eq!(bounded_label, label_at_boundary);
    assert_eq!(bounded_model_id, model_id_at_boundary);

    let wire_roster = json!({
        "version": 1,
        "chatId": "chat-1",
        "turnId": "turn_boundary",
        "availability": "ready",
        "epoch": "epoch_boundary",
        "revision": 1,
        "updatedAt": "2026-09-14T00:00:00.000Z",
        "agents": [{
            "agentId": "agent_boundary",
            "depth": 1,
            "revision": 1,
            "role": "reviewer",
            "label": bounded_label,
            "taskPreview": "Reviewer task",
            "state": "completed",
            "startedAt": "2026-09-14T00:00:00.000Z",
            "updatedAt": "2026-09-14T00:00:01.000Z",
            "finishedAt": "2026-09-14T00:00:01.000Z",
            "modelId": bounded_model_id,
            "turns": 1,
            "tools": 1,
            "tokens": 1
        }]
    });
    assert!(parse_chat_agent_roster(Some(&wire_roster), "Chat agent roster").is_ok());

    // TS: `labelAtBoundary.slice(0, 120)` / `modelIdAtBoundary.slice(0, 160)` end in a lone high
    // surrogate and are refused with /characters/.
    let cut = |text: &str, units: usize| {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        Value::String(aiden_json::JsString::from_utf16(&utf16[..units]))
    };
    let mut cut_label = wire_roster.clone();
    cut_label.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("label", cut(&label_at_boundary, 120));
    let err = parse_chat_agent_roster(Some(&cut_label), "Chat agent roster").unwrap_err();
    assert!(err.to_string().contains("characters"), "{err}");

    let mut cut_model = wire_roster.clone();
    cut_model.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("modelId", cut(&model_id_at_boundary, 160));
    let err = parse_chat_agent_roster(Some(&cut_model), "Chat agent roster").unwrap_err();
    assert!(err.to_string().contains("characters"), "{err}");
    assert!(parse_chat_agent_roster(Some(&wire_roster), "Chat agent roster").is_ok());

    let source_label = format!("{}😀", "l".repeat(118));
    let source_model_id = format!("{}🚀", "m".repeat(158));
    let src = with_obj(run_v1(), |o| {
        o.insert("label", source_label.as_str().into());
        o.insert("modelId", source_model_id.as_str().into());
    });
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let s = src.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![s])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let a0 = &roster.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(a0.get("label").and_then(Value::as_str), Some(source_label.as_str()));
    assert_eq!(a0.get("modelId").and_then(Value::as_str), Some(source_model_id.as_str()));
    assert!(parse_chat_agent_roster(Some(&roster), "Chat agent roster").is_ok());
}

/// ts: new parent turns reset the roster instead of showing the prior agents
#[tokio::test]
async fn new_parent_turns_reset_the_roster_instead_of_showing_the_prior_agents() {
    let Fix { service, events } = fixture(Opts::default());
    let prior = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    events.begin("chat-1", "generation-2");
    let current = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_ne!(prior.get("turnId"), current.get("turnId"));
    assert_eq!(current.get("agents"), Some(&json!([])));
    let prior_turn_id = prior.get("turnId").and_then(Value::as_str).unwrap();
    let replayed = service.agent_roster("device-1", "chat-1", Some(prior_turn_id), Default::default()).await.unwrap();
    assert_eq!(replayed.get("agents").unwrap().as_array().unwrap().len(), 1);
}

/// ts: a valid roster recovers with a newer revision after a corrupt read
#[tokio::test]
async fn a_valid_roster_recovers_with_a_newer_revision_after_a_corrupt_read() {
    let corrupt = Arc::new(AtomicBool::new(false));
    let corrupt_flag = Arc::clone(&corrupt);
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let is_corrupt = corrupt_flag.load(Ordering::SeqCst);
                let r = if is_corrupt {
                    with_obj(run_v1(), |o| {
                        o.insert("chatId", "other-chat".into());
                    })
                } else {
                    run_v1()
                };
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let before = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    corrupt.store(true, Ordering::SeqCst);
    let invalid = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(invalid.get("availability").and_then(Value::as_str), Some("unavailable"));
    corrupt.store(false, Ordering::SeqCst);
    let recovered = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(recovered.get("availability").and_then(Value::as_str), Some("ready"));
    let r1 = before.get("revision").and_then(Value::as_f64).unwrap();
    let r2 = invalid.get("revision").and_then(Value::as_f64).unwrap();
    let r3 = recovered.get("revision").and_then(Value::as_f64).unwrap();
    assert!(r1 < r2 && r2 < r3);
}

/// ts: public identities are scoped to the Mac and prior turns are discoverable after reopening
#[tokio::test]
async fn public_identities_are_scoped_to_the_mac_and_prior_turns_are_discoverable_after_reopening() {
    let prior = with_obj(run_v1(), |o| {
        o.insert("generationId", "older-generation".into());
        o.insert("runId", "older-run".into());
        o.insert("startedAt", 1.into());
    });
    let make_reader = |prior: Value| -> aiden_remote_host::chat_progress_agents::ReadAgentsFn {
        Arc::new(move |_: String| {
            let list = vec![run_v1(), prior.clone()];
            Box::pin(async move { Ok(AgentSnapshotList::Untrusted(list)) })
        })
    };
    let first = fixture(Opts {
        agents: AgentProgressPorts { read_agents: Some(make_reader(prior.clone())), ..Default::default() },
        ..Default::default()
    })
    .service;
    let other_mac = fixture(Opts {
        instance_id: "other-mac".to_owned(),
        agents: AgentProgressPorts { read_agents: Some(make_reader(prior)), ..Default::default() },
        ..Default::default()
    })
    .service;

    let current = first.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let other = other_mac.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_ne!(current.get("turnId"), other.get("turnId"));
    assert_ne!(
        current.get("agents").unwrap().as_array().unwrap()[0].get("agentId"),
        other.get("agents").unwrap().as_array().unwrap()[0].get("agentId")
    );
    let prev_turns = current.get("previousTurns").unwrap().as_array().unwrap();
    assert_eq!(prev_turns.len(), 1);
    let prev_turn_id = prev_turns[0].get("turnId").and_then(Value::as_str).unwrap();
    let previous = first.agent_roster("device-1", "chat-1", Some(prev_turn_id), Default::default()).await.unwrap();
    assert_eq!(previous.get("agents").unwrap().as_array().unwrap().len(), 1);
    assert_ne!(
        previous.get("agents").unwrap().as_array().unwrap()[0].get("agentId"),
        current.get("agents").unwrap().as_array().unwrap()[0].get("agentId")
    );
}

/// ts: restart preserves terminal failures and marks abandoned active runs interrupted
#[tokio::test]
async fn restart_preserves_terminal_failures_and_marks_abandoned_active_runs_interrupted() {
    let failed = with_obj(run_v1(), |o| {
        o.insert("state", "failed".into());
        o.insert("error", "private provider error".into());
    });
    let abandoned = with_obj(run_v1(), |o| {
        o.insert("runId", "run-2".into());
        o.insert("state", "running".into());
        o.remove("finishedAt");
        o.remove("terminalMarkdown");
    });
    let Fix { service, .. } = fixture(Opts {
        epoch: "epoch-a".to_owned(),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let items = vec![failed.clone(), abandoned.clone()];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let states: Vec<&str> = roster
        .get("agents")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.get("state").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(states, vec!["failed", "interrupted"]);
    assert!(!aiden_json::to_string(&roster).contains("private provider error"));
    let next_host = fixture(Opts { epoch: "epoch-b".to_owned(), ..Default::default() }).service;
    let next_roster = next_host.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_ne!(roster.get("epoch"), next_roster.get("epoch"));
}

/// ts: a cursor from another host epoch hydrates despite colliding sequence numbers
#[tokio::test]
async fn a_cursor_from_another_host_epoch_hydrates_despite_colliding_sequence_numbers() {
    let first_host = fixture(Opts { epoch: "epoch-1".to_owned(), ..Default::default() }).service;
    let next_host = fixture(Opts { epoch: "epoch-2".to_owned(), ..Default::default() }).service;
    let grants = [Capability::TasksRead, Capability::AgentsRead];

    let mut before = first_host.open_events("device-1", "chat-1", &grants, 0, None).await.unwrap();
    let before_text = frames(before.pull());
    let old_epoch = first_host
        .task_snapshot("device-1", "chat-1")
        .await
        .unwrap()
        .get("epoch")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let cursor = last_id(&before_text);
    before.close();

    let mut collision = next_host.open_events("device-1", "chat-1", &grants, 0, None).await.unwrap();
    let _ = frames(collision.pull());
    collision.close();

    let mut restored = next_host.open_events("device-1", "chat-1", &grants, cursor, Some(&old_epoch)).await.unwrap();
    let restored_frames = match restored.pull() {
        ProgressPull::Frames(f) => f,
        other => panic!("expected Frames, got {other:?}"),
    };
    assert_eq!(restored_frames.len(), 2, "a restart must deliver fresh task and roster state");
    let current_cursor = last_id(&restored_frames.join(""));
    restored.close();

    let current_epoch =
        next_host.task_snapshot("device-1", "chat-1").await.unwrap().get("epoch").unwrap().as_str().unwrap().to_owned();
    let mut resumed =
        next_host.open_events("device-1", "chat-1", &grants, current_cursor, Some(&current_epoch)).await.unwrap();
    assert_eq!(resumed.pull(), ProgressPull::Wait, "a current epoch resumes unchanged snapshots");
    resumed.close();
    first_host.close();
    next_host.close();
}

/// ts: a reconnect cursor resumes without resending snapshots the device already received
#[tokio::test]
async fn a_reconnect_cursor_resumes_without_resending_snapshots_the_device_already_received() {
    let Fix { service, events } = fixture(Opts {
        authorize: Some(Arc::new(|_, chat_id, _| Box::pin(async move { Ok(authorized(&chat_id)) }))),
        ..Default::default()
    });
    let grants = [Capability::TasksRead, Capability::AgentsRead];

    let mut first = service.open_events("device-1", "chat-1", &grants, 0, None).await.unwrap();
    let first_frames = match first.pull() {
        ProgressPull::Frames(f) => f,
        other => panic!("expected Frames, got {other:?}"),
    };
    assert_eq!(first_frames.len(), 2, "a fresh stream hydrates both projections");
    let cursor = last_id(&first_frames.join(""));
    first.close();

    let mut resumed = service.open_events("device-1", "chat-1", &grants, cursor, None).await.unwrap();
    assert_eq!(resumed.pull(), ProgressPull::Wait, "unchanged snapshots are not resent");

    events.begin("chat-1", "generation-1");
    let completed_todo = json!({
        "version": 1,
        "chatId": "chat-1",
        "availability": "ready",
        "tasks": [{"id": 1, "subject": "Verify changes", "status": "completed"}]
    });
    events.durable_todo("chat-1", "generation-1", completed_todo);
    tokio::time::sleep(Duration::from_millis(160)).await;
    let delta = frames(resumed.pull());
    assert!(delta.contains("event: task_update"));
    assert!(delta.contains("\"status\":\"completed\""));
    resumed.close();

    let mut other_device = service.open_events("device-2", "chat-1", &grants, cursor, None).await.unwrap();
    let other_text = frames(other_device.pull());
    assert!(other_text.contains("event: task_update"));
    assert!(other_text.contains("event: agents_update"));
    other_device.close();
    service.close();
}

/// ts: disconnect removes the observer without ending Mac-owned work
#[tokio::test]
async fn disconnect_removes_the_observer_without_ending_mac_owned_work() {
    let Fix { service, events } = fixture(Opts::default());
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo());
    let mut stream = service
        .open_events("device-1", "chat-1", &[Capability::TasksRead, Capability::AgentsRead], 0, None)
        .await
        .unwrap();
    stream.close();
    assert_eq!(events.current("chat-1").map(|c| c.generation_id), Some("generation-1".to_owned()));
    service.close();
}

/// ts: a blocked subscriber stays open and receives only the newest snapshot once the socket drains
#[tokio::test]
async fn a_blocked_subscriber_stays_open_and_receives_only_the_newest_snapshot_once_the_socket_drains() {
    let Fix { service, events } = fixture(Opts::default());
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo());
    let mut stream = service
        .open_events("device-1", "chat-1", &[Capability::TasksRead, Capability::AgentsRead], 0, None)
        .await
        .unwrap();
    let initial = frames(stream.pull());
    assert!(!stream.is_closed());
    assert!(initial.contains("agents_update"));
    assert_eq!(initial.matches("event: task_update").count(), 1);

    // Do NOT pull while updates arrive (simulates blocked socket).
    for status in ["in_progress", "completed"] {
        events.durable_todo(
            "chat-1",
            "generation-1",
            json!({
                "version": 1,
                "chatId": "chat-1",
                "availability": "ready",
                "tasks": [{"id": 1, "subject": "Verify changes", "status": status}]
            }),
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    // Now drain once: intermediate snapshots must have coalesced into one task_update frame.
    let drained = frames(stream.pull());
    assert_eq!(drained.matches("event: task_update").count(), 1, "intermediate snapshots coalesce into one frame");
    assert!(drained.contains("\"status\":\"completed\""));
    assert!(!stream.is_closed());
    stream.close();
    service.close();
}

/// ts: interrupt resolves the public agent to its private run and returns the stopped roster
#[tokio::test]
async fn interrupt_resolves_the_public_agent_to_its_private_run_and_returns_the_stopped_roster() {
    let current = Arc::new(Mutex::new(live_v2_run()));
    let stops = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let read_cur = Arc::clone(&current);
    let stop_cur = Arc::clone(&current);
    let stop_log = Arc::clone(&stops);

    let Fix { service, events } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let c = read_cur.lock().unwrap().clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![c])) })
            })),
            stop_agent: Some(Arc::new(move |chat_id, run_id| {
                stop_log.lock().unwrap().push((chat_id, run_id));
                *stop_cur.lock().unwrap() = with_obj(live_v2_run(), |o| {
                    o.insert("state", "stopped".into());
                    o.insert("revision", 3.into());
                    o.insert("updatedAt", 30.into());
                    o.insert("finishedAt", 30.into());
                });
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    events.begin("chat-1", "generation-live");
    assert!(service.supports_agent_interrupt());

    let before = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let agent_id =
        before.get("agents").unwrap().as_array().unwrap()[0].get("agentId").unwrap().as_str().unwrap().to_owned();
    assert_eq!(
        before.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("running")
    );

    let after = service.interrupt_agent("device-1", "chat-1", &agent_id, Default::default()).await.unwrap();
    assert_eq!(*stops.lock().unwrap(), vec![("chat-1".to_owned(), "private-live-run".to_owned())]);
    assert_eq!(
        after.get("agents").unwrap().as_array().unwrap()[0].get("agentId").and_then(Value::as_str),
        Some(agent_id.as_str())
    );
    assert_eq!(
        after.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("stopped")
    );
    assert!(
        after.get("revision").and_then(Value::as_f64).unwrap()
            > before.get("revision").and_then(Value::as_f64).unwrap()
    );
    assert!(!aiden_json::to_string(&after).contains("private-live-run"));

    let repeated = service.interrupt_agent("device-1", "chat-1", &agent_id, Default::default()).await.unwrap();
    assert_eq!(
        repeated.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("stopped")
    );
    assert_eq!(stops.lock().unwrap().len(), 1);
}

/// ts: interrupt rejects unknown agents and runs whose control binding is gone
#[tokio::test]
async fn interrupt_rejects_unknown_agents_and_runs_whose_control_binding_is_gone() {
    let calls = Arc::new(AtomicU64::new(0));
    let calls_cb = Arc::clone(&calls);
    let Fix { service, events } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(|_| {
                let r = live_v2_run();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            stop_agent: Some(Arc::new(move |_, _| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(false) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    events.begin("chat-1", "generation-live");
    let err =
        service.interrupt_agent("device-1", "chat-1", "agent_not_in_this_chat", Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::NotFound, 404);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let agent_id = service
        .agent_roster("device-1", "chat-1", None, Default::default())
        .await
        .unwrap()
        .get("agents")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .get("agentId")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let err = service.interrupt_agent("device-1", "chat-1", &agent_id, Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: abandoned agents are reported without a stop and legacy runs are not controllable
#[tokio::test]
async fn abandoned_agents_are_reported_without_a_stop_and_legacy_runs_are_not_controllable() {
    let calls = Arc::new(AtomicU64::new(0));
    let calls_cb = Arc::clone(&calls);
    let old_v2 = with_obj(live_v2_run(), |o| {
        o.insert("generationId", "generation-old".into());
    });
    let legacy = with_obj(run_v1(), |o| {
        o.insert("runId", "legacy-run".into());
        o.insert("generationId", "generation-live".into());
        o.insert("state", "running".into());
        o.remove("finishedAt");
        o.remove("terminalMarkdown");
    });
    let Fix { service, events } = fixture(Opts {
        authorize: Some(Arc::new(|_, _, _| {
            Box::pin(async {
                Ok(AuthorizedProgressChat {
                    id: "chat-1".to_owned(),
                    latest_generation_id: Some("generation-old".to_owned()),
                })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let items = vec![old_v2.clone(), legacy.clone()];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            stop_agent: Some(Arc::new(move |_, _| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let idle = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let a0 = &idle.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(a0.get("state").and_then(Value::as_str), Some("interrupted"));
    let idle_id = a0.get("agentId").unwrap().as_str().unwrap();
    let unchanged = service.interrupt_agent("device-1", "chat-1", idle_id, Default::default()).await.unwrap();
    assert_eq!(
        unchanged.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("interrupted")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    events.begin("chat-1", "generation-live");
    let live_roster = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    let legacy_id = live_roster.get("agents").unwrap().as_array().unwrap()[0].get("agentId").unwrap().as_str().unwrap();
    let err = service.interrupt_agent("device-1", "chat-1", legacy_id, Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// ts: interrupt is unavailable when the host does not wire subagent control
#[tokio::test]
async fn interrupt_is_unavailable_when_the_host_does_not_wire_subagent_control() {
    let Fix { service, .. } = fixture(Opts::default());
    assert!(!service.supports_agent_interrupt());
    let err = service.interrupt_agent("device-1", "chat-1", "agent_any", Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::NotFound, 404);
}

/// ts: Bot progress remains live with an unrelated controls grant
#[tokio::test]
async fn bot_progress_remains_live_with_an_unrelated_controls_grant() {
    let events = Arc::new(ChatProgressEvents::default());
    let meta = ProgressChatMeta {
        id: "chat-1".to_owned(),
        workspace_id: Some("workspace-1".to_owned()),
        bot_id: Some("bot-1".to_owned()),
        owner: None,
        ephemeral: false,
        updated_at: 2.0,
    };
    let authorizer = Arc::new(ChatProgressAuthorizer::new(ChatProgressAuthorizePorts {
        events: Arc::clone(&events),
        acquire_device_authorization: Arc::new(|_| Ok(Box::new(|| {}))),
        device: Arc::new(|_| {
            Box::pin(async {
                Ok(Some(ProgressAuthorizeDevice {
                    id: "device-1".to_owned(),
                    revoked_at: None,
                    capabilities: vec![
                        Capability::ChatRead,
                        Capability::BotRead,
                        Capability::TasksRead,
                        Capability::AgentsRead,
                        Capability::AppControlsRead,
                    ],
                    accepts_progress_capabilities: true,
                }))
            })
        }),
        chat_metadata: Arc::new({
            let m = meta.clone();
            move || {
                let m = m.clone();
                Box::pin(async move { Ok(vec![m]) })
            }
        }),
        read_chat: Arc::new(move |_| Box::pin(async { Ok(Some(json!({"id": "chat-1", "messages": []}))) })),
        authorize_retained_bot_chat: Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
    }));

    let subject = Arc::new(Mutex::new("Initial task".to_owned()));
    let label = Arc::new(Mutex::new("Initial reviewer".to_owned()));
    let subj_read = Arc::clone(&subject);
    let lbl_read = Arc::clone(&label);
    let auth_ref = Arc::clone(&authorizer);

    let Fix { service, .. } = fixture(Opts {
        events: Some(Arc::clone(&events)),
        authorize: Some(Arc::new(move |d, c, cap| {
            let a = Arc::clone(&auth_ref);
            Box::pin(async move { a.authorize(&d, &c, cap).await })
        })),
        app_controls_enabled: Some(Arc::new(|| Box::pin(async { true }))),
        read_todo: Some(Arc::new(move |_| {
            let s = subj_read.lock().unwrap().clone();
            Box::pin(async move {
                Ok(json!({
                    "version": 1,
                    "chatId": "chat-1",
                    "availability": "ready",
                    "tasks": [{"id": 1, "subject": s, "status": "pending"}]
                }))
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let l = lbl_read.lock().unwrap().clone();
                let r = with_obj(run_v1(), |o| {
                    o.insert("label", l.as_str().into());
                });
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let mut stream = service
        .open_events(
            "device-1",
            "chat-1",
            &[Capability::TasksRead, Capability::AgentsRead, Capability::AppControlsRead],
            0,
            None,
        )
        .await
        .unwrap();
    let first = frames(stream.pull());
    assert!(!stream.is_closed());
    assert!(!first.contains("app_controls_changed"));
    assert!(first.contains("Initial task"));
    assert!(first.contains("Initial reviewer"));

    *subject.lock().unwrap() = "Updated task".to_owned();
    *label.lock().unwrap() = "Updated reviewer".to_owned();
    events.changed("chat-1");
    tokio::time::sleep(Duration::from_millis(160)).await;
    let next = frames(stream.pull());
    assert!(next.contains("Updated task"));
    assert!(next.contains("Updated reviewer"));
    assert!(!stream.is_closed());
    assert!(!next.contains("app_controls_changed"));
    stream.close();
    service.close();
}

/// ts: trusted store projections skip redundant snapshot re-parsing once while enforcing chat ownership and untrusted validation
#[tokio::test]
async fn trusted_store_projections_skip_redundant_snapshot_re_parsing_once_while_enforcing_chat_ownership_and_untrusted_validation()
 {
    let reusable = TrustedSubagentSnapshots::new(vec![live_v2_run()]);
    let reusable_cb = Arc::clone(&reusable);
    let reads = Arc::new(AtomicU64::new(0));
    let reads_cb = Arc::clone(&reads);
    let stops = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let stops_cb = Arc::clone(&stops);

    let Fix { service, events } = fixture(Opts {
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("generation-live".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let n = reads_cb.fetch_add(1, Ordering::SeqCst) + 1;
                let list = match n {
                    1 => AgentSnapshotList::Trusted(Arc::clone(&reusable_cb)),
                    2 => AgentSnapshotList::Trusted(TrustedSubagentSnapshots::new(vec![live_v2_run()])),
                    3 => {
                        AgentSnapshotList::Trusted(TrustedSubagentSnapshots::new(vec![with_obj(live_v2_run(), |o| {
                            o.insert("state", "stopped".into());
                            o.insert("revision", 3.into());
                            o.insert("updatedAt", 30.into());
                            o.insert("finishedAt", 30.into());
                        })]))
                    }
                    _ => {
                        reusable_cb.mutate(|items| {
                            items[0].as_object_mut().unwrap().insert("state", "not-a-valid-state".into());
                        });
                        AgentSnapshotList::Trusted(Arc::clone(&reusable_cb))
                    }
                };
                Box::pin(async move { Ok(list) })
            })),
            stop_agent: Some(Arc::new(move |chat_id, run_id| {
                stops_cb.lock().unwrap().push((chat_id, run_id));
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    events.begin("chat-1", "generation-live");

    let initial = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(initial.get("agents").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(
        initial.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("running")
    );

    let agent_id = initial.get("agents").unwrap().as_array().unwrap()[0].get("agentId").unwrap().as_str().unwrap();
    let interrupted = service.interrupt_agent("device-1", "chat-1", agent_id, Default::default()).await.unwrap();
    assert_eq!(*stops.lock().unwrap(), vec![("chat-1".to_owned(), "private-live-run".to_owned())]);
    assert_eq!(
        interrupted.get("agents").unwrap().as_array().unwrap()[0].get("state").and_then(Value::as_str),
        Some("stopped")
    );

    let unvalidated_reuse = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(unvalidated_reuse.get("availability").and_then(Value::as_str), Some("unavailable"));
    assert_eq!(unvalidated_reuse.get("agents"), Some(&json!([])));

    let mismatched = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(|_| {
                let wrong = with_obj(run_v1(), |o| {
                    o.insert("chatId", "chat-other".into());
                });
                let list = AgentSnapshotList::Trusted(TrustedSubagentSnapshots::new(vec![wrong]));
                Box::pin(async move { Ok(list) })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .service;
    let mismatched_roster = mismatched.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(mismatched_roster.get("availability").and_then(Value::as_str), Some("unavailable"));
    assert_eq!(mismatched_roster.get("agents"), Some(&json!([])));
}

/// ts: revision 71: worktree summary is projected only for agents:worktrees holders and never thrashes legacy revisions
#[tokio::test]
async fn revision_71_worktree_summary_is_projected_only_for_agents_worktrees_holders_and_never_thrashes_legacy_revisions()
 {
    let with_wt = json!({
        "version": 2,
        "runId": "run-wt-1",
        "groupId": "group-wt-1",
        "generationId": "generation-1",
        "childId": "child-wt-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "revision": 4,
        "role": "implementer",
        "label": "Isolated writer",
        "taskPreview": "Edit files",
        "state": "completed",
        "startedAt": 1000,
        "updatedAt": 2000,
        "finishedAt": 2000,
        "modelId": "model-1",
        "turns": 2,
        "tools": 3,
        "tokens": 900,
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1,
        "worktreeSummary": {
            "branch": "aiden/subagent-wt-1",
            "disposition": "retained_dirty",
            "changedFileCount": 2,
            "aheadCommitCount": 0,
            "changedFiles": ["src/a.ts", "src/b.ts"],
            "statLine": "2 files changed, 8 insertions(+)"
        }
    });
    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let w = with_wt.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![w])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let legacy_first = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert!(legacy_first.get("agents").unwrap().as_array().unwrap()[0].get("worktree").is_none());

    let modern = service
        .agent_roster(
            "device-1",
            "chat-1",
            None,
            AgentRosterProjectionOptions { include_worktrees: true, ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(
        modern.get("agents").unwrap().as_array().unwrap()[0].get("worktree"),
        Some(&json!({
            "branch": "aiden/subagent-wt-1",
            "disposition": "retained_dirty",
            "changedFileCount": 2,
            "aheadCommitCount": 0,
            "changedFiles": ["src/a.ts", "src/b.ts"],
            "truncated": false,
            "statLine": "2 files changed, 8 insertions(+)"
        }))
    );

    let legacy_second = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(legacy_second.get("revision"), legacy_first.get("revision"));
}

/// ts: revision 72: background agents stay live after parent turn ends, project execution only for agents:background-v1, and support remote interrupt
#[tokio::test]
async fn revision_72_background_agents_stay_live_after_parent_turn_ends_project_execution_only_for_agents_background_v1_and_support_remote_interrupt()
 {
    let stopped_calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let bg_stopped = Arc::new(AtomicBool::new(false));
    let bg_read = Arc::clone(&bg_stopped);
    let bg_stop = Arc::clone(&bg_stopped);
    let calls_cb = Arc::clone(&stopped_calls);

    let older_bg = json!({
        "version": 2,
        "runId": "run-bg-older-live",
        "groupId": "group-bg-older",
        "generationId": "generation-old",
        "childId": "child-bg-older",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "revision": 2,
        "role": "scout",
        "label": "Older background scan",
        "taskPreview": "Scan older turn",
        "state": "running",
        "startedAt": 900,
        "updatedAt": 1600,
        "modelId": "model-1",
        "turns": 1,
        "tools": 1,
        "tokens": 200,
        "warnings": [],
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1
    });

    let Fix { service, .. } = fixture(Opts {
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let is_stopped = bg_read.load(Ordering::SeqCst);
                let mut bg = json!({
                    "version": 2,
                    "runId": "run-bg-remote-1",
                    "groupId": "group-bg-remote-1",
                    "generationId": "generation-1",
                    "childId": "child-bg-remote-1",
                    "chatId": "chat-1",
                    "workspaceId": "ws-1",
                    "revision": if is_stopped { 3 } else { 2 },
                    "role": "implementer",
                    "label": "Background refactor",
                    "taskPreview": "Refactor in background",
                    "state": if is_stopped { "stopped" } else { "running" },
                    "startedAt": 1000,
                    "updatedAt": if is_stopped { 2500 } else { 1500 },
                    "modelId": "model-1",
                    "turns": 1,
                    "tools": 2,
                    "tokens": 500,
                    "warnings": [],
                    "depth": 1,
                    "execution": "background",
                    "context": "fresh",
                    "authorityRevision": 1
                });
                if is_stopped {
                    bg.as_object_mut().unwrap().insert("finishedAt", 2500.into());
                }
                let items = vec![bg, older_bg.clone()];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            stop_agent: Some(Arc::new(move |chat_id, run_id| {
                calls_cb.lock().unwrap().push((chat_id, run_id));
                bg_stop.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let legacy_first = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(legacy_first.get("agents"), Some(&json!([])));

    let modern = service
        .agent_roster(
            "device-1",
            "chat-1",
            None,
            AgentRosterProjectionOptions { include_background: true, ..Default::default() },
        )
        .await
        .unwrap();
    let agents = modern.get("agents").unwrap().as_array().unwrap();
    assert_eq!(agents.len(), 2);
    let current_bg =
        agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Background refactor")).unwrap();
    let older_bg_a =
        agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Older background scan")).unwrap();
    assert_eq!(current_bg.get("state").and_then(Value::as_str), Some("running"));
    assert_eq!(current_bg.get("execution").and_then(Value::as_str), Some("background"));
    assert_eq!(older_bg_a.get("state").and_then(Value::as_str), Some("running"));
    assert_eq!(older_bg_a.get("execution").and_then(Value::as_str), Some("background"));

    let bg_id = current_bg.get("agentId").unwrap().as_str().unwrap();
    let err = service.interrupt_agent("device-1", "chat-1", bg_id, Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::NotFound, 404);
    assert!(stopped_calls.lock().unwrap().is_empty());

    let interrupted = service
        .interrupt_agent(
            "device-1",
            "chat-1",
            bg_id,
            AgentRosterProjectionOptions { include_background: true, ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(*stopped_calls.lock().unwrap(), vec![("chat-1".to_owned(), "run-bg-remote-1".to_owned())]);
    let stopped_bg = interrupted
        .get("agents")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a.get("label").and_then(Value::as_str) == Some("Background refactor"))
        .unwrap();
    assert_eq!(stopped_bg.get("state").and_then(Value::as_str), Some("stopped"));
    assert_eq!(stopped_bg.get("execution").and_then(Value::as_str), Some("background"));

    let legacy_second = service.agent_roster("device-1", "chat-1", None, Default::default()).await.unwrap();
    assert_eq!(legacy_second.get("revision"), legacy_first.get("revision"));
}

/// ts: revision 73: steerAgent, retryAgent, detachAgent, and discardAgentWorktree enforce public agentId, preconditions, and pre-side-effect re-authorization
#[tokio::test]
async fn revision_73_steer_retry_detach_and_discard_worktree_enforce_public_agent_id_preconditions_and_reauth() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let auth_caps = Arc::new(Mutex::new(Vec::<Capability>::new()));
    let auth_count = Arc::new(AtomicU64::new(0));
    let revoke_on_second = Arc::new(AtomicBool::new(false));
    let wt_discarded = Arc::new(AtomicBool::new(false));

    let fg_run = json!({
        "version": 2,
        "runId": "run-fg-ctrl",
        "groupId": "group-ctrl",
        "generationId": "gen-ctrl",
        "childId": "child-fg",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1,
        "revision": 2,
        "role": "scout",
        "label": "Live foreground scout",
        "taskPreview": "Scan repo",
        "state": "running",
        "activity": "Searching",
        "startedAt": 1000,
        "updatedAt": 2000,
        "modelId": "model-1",
        "turns": 1,
        "tools": 1,
        "tokens": 100,
        "warnings": []
    });

    let auth_caps_cb = Arc::clone(&auth_caps);
    let auth_count_cb = Arc::clone(&auth_count);
    let revoke_cb = Arc::clone(&revoke_on_second);
    let wt_read = Arc::clone(&wt_discarded);
    let wt_set = Arc::clone(&wt_discarded);
    let calls_steer = Arc::clone(&calls);
    let calls_retry = Arc::clone(&calls);
    let calls_detach = Arc::clone(&calls);
    let calls_discard = Arc::clone(&calls);

    let Fix { service, events } = fixture(Opts {
        authorize: Some(Arc::new(move |_, chat_id, cap| {
            let n = auth_count_cb.fetch_add(1, Ordering::SeqCst) + 1;
            auth_caps_cb.lock().unwrap().push(cap);
            let should_revoke = revoke_cb.load(Ordering::SeqCst) && n >= 2;
            Box::pin(async move {
                if should_revoke {
                    return Err(HostError::service(ErrorCode::CapabilityDenied, "Revoked mid-flight.", 403));
                }
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: None })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let discarded = wt_read.load(Ordering::SeqCst);
                let bg = json!({
                    "version": 2,
                    "runId": "run-bg-ctrl",
                    "groupId": "group-ctrl",
                    "generationId": "gen-ctrl",
                    "childId": "child-bg",
                    "chatId": "chat-1",
                    "workspaceId": "ws-1",
                    "depth": 1,
                    "execution": "background",
                    "context": "fresh",
                    "authorityRevision": 1,
                    "revision": if discarded { 4 } else { 3 },
                    "role": "implementer",
                    "label": "Finished background writer",
                    "taskPreview": "Refactor auth",
                    "state": "completed",
                    "startedAt": 1000,
                    "updatedAt": 3000,
                    "finishedAt": 3000,
                    "modelId": "model-1",
                    "turns": 2,
                    "tools": 4,
                    "tokens": 500,
                    "warnings": [],
                    "worktreeSummary": {
                        "branch": "aiden/subagent-ctrl",
                        "disposition": if discarded { "discarded" } else { "retained_dirty" },
                        "changedFileCount": if discarded { 0 } else { 1 },
                        "aheadCommitCount": 0,
                        "changedFiles": if discarded { json!([]) } else { json!(["src/auth.ts"]) }
                    }
                });
                let items = vec![fg_run.clone(), bg];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            steer_agent: Some(Arc::new(move |_, run_id, instruction| {
                calls_steer.lock().unwrap().push(format!("steer:{run_id}:{instruction}"));
                Box::pin(async { Ok(true) })
            })),
            retry_agent: Some(Arc::new(move |_, run_id| {
                calls_retry.lock().unwrap().push(format!("retry:{run_id}"));
                Box::pin(async { Ok(true) })
            })),
            detach_agent: Some(Arc::new(move |_, run_id| {
                calls_detach.lock().unwrap().push(format!("detach:{run_id}"));
                Box::pin(async { Ok(true) })
            })),
            discard_agent_worktree: Some(Arc::new(move |_, run_id, confirmed| {
                calls_discard.lock().unwrap().push(format!("discard:{run_id}:{confirmed}"));
                wt_set.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    events.begin("chat-1", "gen-ctrl");
    assert!(service.supports_agent_control());

    let both = AgentRosterProjectionOptions { include_background: true, include_worktrees: true, ..Default::default() };
    let roster = service.agent_roster("device-1", "chat-1", None, both).await.unwrap();
    let agents = roster.get("agents").unwrap().as_array().unwrap();
    let fg_id = agents
        .iter()
        .find(|a| a.get("label").and_then(Value::as_str) == Some("Live foreground scout"))
        .unwrap()
        .get("agentId")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let bg_id = agents
        .iter()
        .find(|a| a.get("label").and_then(Value::as_str) == Some("Finished background writer"))
        .unwrap()
        .get("agentId")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();

    let bg_only = AgentRosterProjectionOptions { include_background: true, ..Default::default() };
    service.steer_agent("device-1", "chat-1", &fg_id, "Check edge cases", bg_only).await.unwrap();
    service.detach_agent("device-1", "chat-1", &fg_id, bg_only).await.unwrap();
    service.retry_agent("device-1", "chat-1", &bg_id, both).await.unwrap();
    let after_discard = service.discard_agent_worktree("device-1", "chat-1", &bg_id, true, both).await.unwrap();
    let discarded_disp = after_discard
        .get("agents")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a.get("agentId").and_then(Value::as_str) == Some(bg_id.as_str()))
        .unwrap()
        .get("worktree")
        .unwrap()
        .get("disposition")
        .and_then(Value::as_str);
    assert_eq!(discarded_disp, Some("discarded"));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            "steer:run-fg-ctrl:Check edge cases".to_owned(),
            "detach:run-fg-ctrl".to_owned(),
            "retry:run-bg-ctrl".to_owned(),
            "discard:run-bg-ctrl:true".to_owned(),
        ]
    );

    let err = service.steer_agent("device-1", "chat-1", &bg_id, "Too late", bg_only).await.unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);
    let err = service.retry_agent("device-1", "chat-1", &fg_id, bg_only).await.unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);

    let ctrl_auth_count = auth_caps.lock().unwrap().iter().filter(|c| **c == Capability::AgentsControlV1).count();
    assert_eq!(ctrl_auth_count, 4);

    let err = service.detach_agent("device-1", "chat-1", &fg_id, Default::default()).await.unwrap_err();
    assert_service_err(err, ErrorCode::CapabilityDenied, 403);
    let err = service.discard_agent_worktree("device-1", "chat-1", &bg_id, true, bg_only).await.unwrap_err();
    assert_service_err(err, ErrorCode::CapabilityDenied, 403);

    auth_count.store(0, Ordering::SeqCst);
    revoke_on_second.store(true, Ordering::SeqCst);
    let err = service.steer_agent("device-1", "chat-1", &fg_id, "Should block", bg_only).await.unwrap_err();
    assert_service_err(err, ErrorCode::CapabilityDenied, 403);
    assert_eq!(calls.lock().unwrap().len(), 4);
}

/// ts: revision 74: pendingQuestion projects only for includeQuestions with opaque questionId, isolated versionKey, and single-winner answer
#[tokio::test]
async fn revision_74_pending_question_projects_only_for_include_questions_with_opaque_question_id_and_single_winner() {
    let events = Arc::new(ChatProgressEvents::default());
    events.begin("chat-1", "gen-1");
    let pending = Arc::new(Mutex::new(vec![PendingAgentQuestion {
        escalation_id: "esc-private-secret-id".to_owned(),
        run_id: "run-bg-q1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        kind: "interview_request".to_owned(),
        summary: "Which target should I migrate?".to_owned(),
        options: Some(vec!["Staging".to_owned(), "Hold".to_owned()]),
        created_at: 2_000.0,
        expires_at: 1_802_000.0,
    }]));
    let auth_caps = Arc::new(Mutex::new(Vec::<Capability>::new()));
    let answered_replies = Arc::new(Mutex::new(Vec::<String>::new()));

    let p_read_agents = Arc::clone(&pending);
    let p_read_q = Arc::clone(&pending);
    let p_ans_q = Arc::clone(&pending);
    let caps_cb = Arc::clone(&auth_caps);
    let replies_cb = Arc::clone(&answered_replies);

    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-q1".to_owned(),
        events: Some(Arc::clone(&events)),
        authorize: Some(Arc::new(move |_, chat_id, cap| {
            caps_cb.lock().unwrap().push(cap);
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let has_pending = !p_read_agents.lock().unwrap().is_empty();
                let r = json!({
                    "version": 2,
                    "runId": "run-bg-q1",
                    "groupId": "group-bg-q1",
                    "childId": "child-bg-q1",
                    "chatId": "chat-1",
                    "workspaceId": "ws-1",
                    "generationId": "gen-1",
                    "depth": 1,
                    "execution": "background",
                    "context": "fresh",
                    "authorityRevision": 1,
                    "role": "implementer",
                    "label": "Migration helper",
                    "taskPreview": "Migrate",
                    "state": if has_pending { "needs_attention" } else { "running" },
                    "activity": if has_pending { "Waiting for your answer" } else { "Running" },
                    "modelId": "model-1",
                    "startedAt": 1000,
                    "updatedAt": 2000,
                    "revision": 2,
                    "turns": 2,
                    "tools": 3,
                    "tokens": 1000,
                    "warnings": []
                });
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            read_agent_questions: Some(Arc::new(move |_| {
                let list = p_read_q.lock().unwrap().clone();
                Box::pin(async move { Ok(list) })
            })),
            answer_agent_question: Some(Arc::new(move |_, _, esc_id, reply| {
                let mut guard = p_ans_q.lock().unwrap();
                let found = guard.iter().position(|e| e.escalation_id == esc_id);
                let ok = if found.is_some() {
                    guard.clear();
                    replies_cb.lock().unwrap().push(reply);
                    true
                } else {
                    false
                };
                Box::pin(async move { Ok(ok) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let bg_opts = AgentRosterProjectionOptions { include_background: true, ..Default::default() };
    let q_opts =
        AgentRosterProjectionOptions { include_background: true, include_questions: true, ..Default::default() };

    let legacy_roster = service.agent_roster("device-legacy", "chat-1", None, bg_opts).await.unwrap();
    assert!(legacy_roster.get("agents").unwrap().as_array().unwrap()[0].get("pendingQuestion").is_none());

    let q_roster = service.agent_roster("device-q", "chat-1", None, q_opts).await.unwrap();
    let q_agent = &q_roster.get("agents").unwrap().as_array().unwrap()[0];
    let pq = q_agent.get("pendingQuestion").unwrap();
    let q_id = pq.get("questionId").unwrap().as_str().unwrap().to_owned();
    assert_ne!(q_id, "esc-private-secret-id");
    assert!(q_id.starts_with("question_"));
    assert_eq!(pq.get("summary").and_then(Value::as_str), Some("Which target should I migrate?"));
    assert_eq!(pq.get("options"), Some(&json!(["Staging", "Hold"])));

    let legacy_again = service.agent_roster("device-legacy", "chat-1", None, bg_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy_roster.get("revision"));
    assert!(legacy_again.get("agents").unwrap().as_array().unwrap()[0].get("pendingQuestion").is_none());

    let agent_id = q_agent.get("agentId").unwrap().as_str().unwrap();
    let after_answer =
        service.answer_agent_question("device-q", "chat-1", agent_id, &q_id, "Staging", q_opts).await.unwrap();
    assert_eq!(*answered_replies.lock().unwrap(), vec!["Staging".to_owned()]);
    assert!(after_answer.get("agents").unwrap().as_array().unwrap()[0].get("pendingQuestion").is_none());
    assert!(auth_caps.lock().unwrap().iter().filter(|c| **c == Capability::AgentsQuestionsV1).count() >= 2);

    let err = service.answer_agent_question("device-q", "chat-1", agent_id, &q_id, "Hold", q_opts).await.unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);

    // Mismatched workspaceId escalation is neither projected nor answerable; matching workspaceId projects needs_attention.
    let fg_pending = Arc::new(Mutex::new(vec![PendingAgentQuestion {
        escalation_id: "esc-wrong-ws".to_owned(),
        run_id: "run-fg-q2".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-other".to_owned(),
        kind: "interview_request".to_owned(),
        summary: "Wrong workspace question".to_owned(),
        options: None,
        created_at: 3_000.0,
        expires_at: 1_803_000.0,
    }]));
    let fg_p_read = Arc::clone(&fg_pending);
    let fg_service = fixture(Opts {
        instance_id: "inst-q2".to_owned(),
        events: Some(Arc::clone(&events)),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(|_| {
                let r = json!({
                    "version": 2,
                    "runId": "run-fg-q2",
                    "groupId": "group-fg-q2",
                    "childId": "child-fg-q2",
                    "chatId": "chat-1",
                    "workspaceId": "ws-1",
                    "generationId": "gen-1",
                    "depth": 1,
                    "execution": "foreground",
                    "context": "fresh",
                    "authorityRevision": 1,
                    "role": "scout",
                    "label": "Foreground scout",
                    "taskPreview": "Inspect repo",
                    "state": "running",
                    "activity": "Inspecting",
                    "modelId": "model-1",
                    "startedAt": 1000,
                    "updatedAt": 2000,
                    "revision": 2,
                    "turns": 1,
                    "tools": 2,
                    "tokens": 500,
                    "warnings": []
                });
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            read_agent_questions: Some(Arc::new(move |_| {
                let list = fg_p_read.lock().unwrap().clone();
                Box::pin(async move { Ok(list) })
            })),
            answer_agent_question: Some(Arc::new(|_, _, _, _| Box::pin(async { Ok(true) }))),
            ..Default::default()
        },
        ..Default::default()
    })
    .service;

    let fg_q_opts = AgentRosterProjectionOptions { include_questions: true, ..Default::default() };
    let mismatched = fg_service.agent_roster("device-q", "chat-1", None, fg_q_opts).await.unwrap();
    let fg_agent = &mismatched.get("agents").unwrap().as_array().unwrap()[0];
    assert!(fg_agent.get("pendingQuestion").is_none());
    assert_eq!(fg_agent.get("state").and_then(Value::as_str), Some("running"));

    let wrong_ws_q_id = fg_service.public_id("question", "chat-1", "esc-wrong-ws");
    let fg_agent_id = fg_agent.get("agentId").unwrap().as_str().unwrap();
    let err = fg_service
        .answer_agent_question("device-q", "chat-1", fg_agent_id, &wrong_ws_q_id, "Yes", fg_q_opts)
        .await
        .unwrap_err();
    assert_service_err(err, ErrorCode::OperationStale, 409);

    {
        let mut g = fg_pending.lock().unwrap();
        g[0].workspace_id = "ws-1".to_owned();
        g[0].summary = "Keep v1 endpoint?".to_owned();
    }
    let matched = fg_service.agent_roster("device-q", "chat-1", None, fg_q_opts).await.unwrap();
    let ma = &matched.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(ma.get("state").and_then(Value::as_str), Some("needs_attention"));
    assert_eq!(ma.get("pendingQuestion").unwrap().get("summary").and_then(Value::as_str), Some("Keep v1 endpoint?"));
}

/// ts: revision 75: agents:acceptance-v1 gates verifying milestone, activity, acceptanceStatus, and isolates rev <= 74 versionKey cache
#[tokio::test]
async fn revision_75_agents_acceptance_v1_gates_verifying_milestone_activity_acceptance_status_and_isolates_cache() {
    let a1 = json!({
        "version": 2, "runId": "run-acc-1", "groupId": "group-acc-1", "childId": "child-acc-1",
        "chatId": "chat-1", "workspaceId": "ws-1", "generationId": "gen-acc", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Verify changes", "taskPreview": "Edit files",
        "state": "completed", "activity": "Verifying work", "modelId": "model-1",
        "startedAt": 1000, "updatedAt": 3000, "finishedAt": 3000, "revision": 4,
        "turns": 2, "tools": 3, "tokens": 800, "milestones": ["reading", "verifying"],
        "warnings": [], "acceptanceStatus": "accepted"
    });
    let a2 = json!({
        "version": 2, "runId": "run-acc-only-verifying", "groupId": "group-acc-1", "childId": "child-acc-2",
        "chatId": "chat-1", "workspaceId": "ws-1", "generationId": "gen-acc", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Only verifying", "taskPreview": "Edit files",
        "state": "running", "activity": "Verifying work", "modelId": "model-1",
        "startedAt": 1100, "updatedAt": 2500, "revision": 2,
        "turns": 1, "tools": 1, "tokens": 200, "milestones": ["verifying"],
        "warnings": [], "acceptanceStatus": "pending_review"
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-acc-75".to_owned(),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-acc".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let items = vec![a1.clone(), a2.clone()];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let legacy_opts = AgentRosterProjectionOptions { include_background: true, ..Default::default() };
    let modern_opts =
        AgentRosterProjectionOptions { include_background: true, include_acceptance: true, ..Default::default() };

    let legacy = service.agent_roster("dev-74", "chat-1", None, legacy_opts).await.unwrap();
    let l_agents = legacy.get("agents").unwrap().as_array().unwrap();
    let l_comp = l_agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Verify changes")).unwrap();
    assert!(l_comp.get("acceptanceStatus").is_none());
    assert_eq!(l_comp.get("milestones"), Some(&json!(["reading"])));
    assert_eq!(l_comp.get("activity").and_then(Value::as_str), Some("Reading"));
    let l_only = l_agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Only verifying")).unwrap();
    assert!(l_only.get("acceptanceStatus").is_none());
    assert!(l_only.get("milestones").is_none());
    assert!(l_only.get("activity").is_none());

    let modern = service.agent_roster("dev-75", "chat-1", None, modern_opts).await.unwrap();
    assert_ne!(modern.get("revision"), legacy.get("revision"));
    let m_agents = modern.get("agents").unwrap().as_array().unwrap();
    let m_comp = m_agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Verify changes")).unwrap();
    assert_eq!(m_comp.get("acceptanceStatus").and_then(Value::as_str), Some("accepted"));
    assert_eq!(m_comp.get("milestones"), Some(&json!(["reading", "verifying"])));
    assert_eq!(m_comp.get("activity").and_then(Value::as_str), Some("Verifying work"));
    let m_only = m_agents.iter().find(|a| a.get("label").and_then(Value::as_str) == Some("Only verifying")).unwrap();
    assert_eq!(m_only.get("acceptanceStatus").and_then(Value::as_str), Some("pending_review"));
    assert_eq!(m_only.get("milestones"), Some(&json!(["verifying"])));
    assert_eq!(m_only.get("activity").and_then(Value::as_str), Some("Verifying work"));

    let legacy_again = service.agent_roster("dev-74", "chat-1", None, legacy_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy.get("revision"));
}

/// ts: revision 76: agents:custom-v1 gates sanitized agentName and isolates rev <= 75 versionKey cache
#[tokio::test]
async fn revision_76_agents_custom_v1_gates_sanitized_agent_name_and_isolates_cache() {
    let run = json!({
        "version": 2, "runId": "run-custom-1", "groupId": "group-1", "generationId": "gen-1",
        "childId": "child-1", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "reviewer", "label": "Audit auth boundaries", "taskPreview": "Review auth",
        "state": "running", "modelId": "claude-sonnet-4-6", "startedAt": 1000, "updatedAt": 2000,
        "revision": 2, "turns": 1, "tools": 2, "tokens": 300, "milestones": ["reading"],
        "warnings": [], "agentName": "security-auditor"
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-custom-76".to_owned(),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let r = run.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let legacy_opts =
        AgentRosterProjectionOptions { include_background: true, include_acceptance: true, ..Default::default() };
    let modern_opts = AgentRosterProjectionOptions { include_custom_agents: true, ..legacy_opts };

    let legacy = service.agent_roster("dev-75", "chat-1", None, legacy_opts).await.unwrap();
    assert!(legacy.get("agents").unwrap().as_array().unwrap()[0].get("agentName").is_none());

    let modern = service.agent_roster("dev-76", "chat-1", None, modern_opts).await.unwrap();
    assert_ne!(modern.get("revision"), legacy.get("revision"));
    assert_eq!(
        modern.get("agents").unwrap().as_array().unwrap()[0].get("agentName").and_then(Value::as_str),
        Some("security-auditor")
    );

    let legacy_again = service.agent_roster("dev-75", "chat-1", None, legacy_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy.get("revision"));
}

/// ts: revision 77: agents:usage-v1 gates modelLabel, effort, and usage and isolates rev <= 76 versionKey cache
#[tokio::test]
async fn revision_77_agents_usage_v1_gates_model_label_effort_and_usage_and_isolates_cache() {
    let run = json!({
        "version": 2, "runId": "run-usage-1", "groupId": "group-1", "generationId": "gen-1",
        "childId": "child-1", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Apply auth fix", "taskPreview": "Implementer task",
        "state": "completed", "modelId": "claude-sonnet-4-6", "thinkingLevel": "high",
        "startedAt": 1000, "updatedAt": 2000, "finishedAt": 2000, "revision": 3,
        "turns": 2, "tools": 4, "tokens": 14200, "milestones": ["reading", "composing"],
        "warnings": [],
        "usage": {
            "inputTokens": 4200, "outputTokens": 1200, "cacheReadTokens": 8400,
            "cacheWriteTokens": 400, "turns": 2, "estimatedCostUsd": 0.0215
        }
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-usage-77".to_owned(),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let r = run.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let legacy_opts = AgentRosterProjectionOptions {
        include_background: true,
        include_acceptance: true,
        include_custom_agents: true,
        ..Default::default()
    };
    let modern_opts = AgentRosterProjectionOptions { include_usage: true, ..legacy_opts };

    let legacy = service.agent_roster("dev-76", "chat-1", None, legacy_opts).await.unwrap();
    let la = &legacy.get("agents").unwrap().as_array().unwrap()[0];
    assert!(la.get("modelLabel").is_none());
    assert!(la.get("effort").is_none());
    assert!(la.get("usage").is_none());

    let modern = service.agent_roster("dev-77", "chat-1", None, modern_opts).await.unwrap();
    assert_ne!(modern.get("revision"), legacy.get("revision"));
    let ma = &modern.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(ma.get("modelLabel").and_then(Value::as_str), Some("claude-sonnet-4-6"));
    assert_eq!(ma.get("effort").and_then(Value::as_str), Some("high"));
    assert_eq!(ma.get("usage").unwrap().get("turns").and_then(Value::as_f64), Some(2.0));
    assert_eq!(ma.get("usage").unwrap().get("estimatedCostUsd").and_then(Value::as_f64), Some(0.0215));

    let legacy_again = service.agent_roster("dev-76", "chat-1", None, legacy_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy.get("revision"));
}

/// ts: revision 78: agents:watchdog-v1 gates closed watchdogStatus and isolates rev <= 77 versionKey cache
#[tokio::test]
async fn revision_78_agents_watchdog_v1_gates_closed_watchdog_status_and_isolates_cache() {
    let run = json!({
        "version": 2, "runId": "run-watchdog-1", "groupId": "group-1", "generationId": "gen-1",
        "childId": "child-1", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Verify auth fix", "taskPreview": "Implementer task",
        "state": "completed", "modelId": "claude-sonnet-4-6", "startedAt": 1000, "updatedAt": 2000,
        "finishedAt": 2000, "revision": 4, "turns": 2, "tools": 4, "tokens": 8200,
        "milestones": ["reading", "verifying", "composing"], "warnings": [],
        "acceptanceStatus": "accepted", "watchdogStatus": "passed"
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-watchdog-78".to_owned(),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let r = run.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let legacy_opts = AgentRosterProjectionOptions {
        include_background: true,
        include_acceptance: true,
        include_usage: true,
        ..Default::default()
    };
    let modern_opts = AgentRosterProjectionOptions { include_watchdog: true, ..legacy_opts };

    let legacy = service.agent_roster("dev-77", "chat-1", None, legacy_opts).await.unwrap();
    assert!(legacy.get("agents").unwrap().as_array().unwrap()[0].get("watchdogStatus").is_none());

    let modern = service.agent_roster("dev-78", "chat-1", None, modern_opts).await.unwrap();
    assert_ne!(modern.get("revision"), legacy.get("revision"));
    assert_eq!(
        modern.get("agents").unwrap().as_array().unwrap()[0].get("watchdogStatus").and_then(Value::as_str),
        Some("passed")
    );

    let legacy_again = service.agent_roster("dev-77", "chat-1", None, legacy_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy.get("revision"));
    assert!(legacy_again.get("agents").unwrap().as_array().unwrap()[0].get("watchdogStatus").is_none());
}

/// ts: revision 79: agents:workflows-v1 gates closed workflow summary and 4 workflow milestones while isolating rev <= 78 cache
#[tokio::test]
async fn revision_79_agents_workflows_v1_gates_closed_workflow_summary_and_4_workflow_milestones_while_isolating_cache()
{
    let s0 = json!({
        "version": 2, "runId": "run-wf-stage-0", "groupId": "group-wf-1", "generationId": "gen-1",
        "childId": "child-wf-0", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "foreground", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Build API", "taskPreview": "Implementer task",
        "state": "completed", "modelId": "claude-sonnet-4-6", "startedAt": 1000, "updatedAt": 2000,
        "finishedAt": 2000, "revision": 3, "turns": 2, "tools": 3, "tokens": 5000,
        "milestones": ["workflow_started", "reading", "stage_completed"], "warnings": [],
        "workflow": {
            "workflowId": "wf-internal-secret-id", "workflowLabel": "Release Pipeline",
            "laneId": "lane-api", "laneLabel": "API Lane", "laneIndex": 0,
            "stageKey": "implement", "stageIndex": 0, "stageCount": 2,
            "laneStatus": "completed", "isolation": "lane-worktree"
        }
    });
    let s1 = json!({
        "version": 2, "runId": "run-wf-stage-1", "groupId": "group-wf-1", "generationId": "gen-1",
        "childId": "child-wf-1", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "foreground", "context": "fresh", "authorityRevision": 0,
        "role": "reviewer", "label": "Review API", "taskPreview": "Reviewer task",
        "state": "stopped", "activity": "Skipped: blocked", "modelId": "claude-sonnet-4-6",
        "startedAt": 2000, "updatedAt": 2000, "finishedAt": 2000, "revision": 1,
        "turns": 0, "tools": 0, "tokens": 0, "milestones": ["stage_skipped"], "warnings": [],
        "workflow": {
            "workflowId": "wf-internal-secret-id", "workflowLabel": "Release Pipeline",
            "laneId": "lane-api", "laneLabel": "API Lane", "laneIndex": 0,
            "stageKey": "review", "stageIndex": 1, "stageCount": 2,
            "laneStatus": "skipped", "blockedByStageKey": "implement",
            "skipReason": "Private local error text that must never cross Remote",
            "isolation": "lane-worktree"
        }
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-workflows-79".to_owned(),
        authorize: Some(Arc::new(|_, chat_id, _| {
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let items = vec![s0.clone(), s1.clone()];
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(items)) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });
    let legacy_opts = AgentRosterProjectionOptions {
        include_background: true,
        include_acceptance: true,
        include_usage: true,
        include_watchdog: true,
        ..Default::default()
    };
    let modern_opts = AgentRosterProjectionOptions { include_workflows: true, ..legacy_opts };

    let legacy = service.agent_roster("dev-78", "chat-1", None, legacy_opts).await.unwrap();
    let la = legacy.get("agents").unwrap().as_array().unwrap();
    assert!(la[0].get("workflow").is_none());
    assert_eq!(la[0].get("milestones"), Some(&json!(["reading"])));
    assert!(la[1].get("workflow").is_none());
    assert!(la[1].get("milestones").is_none());

    let modern = service.agent_roster("dev-79", "chat-1", None, modern_opts).await.unwrap();
    assert_ne!(modern.get("revision"), legacy.get("revision"));
    let ma = modern.get("agents").unwrap().as_array().unwrap();
    let wf0 = ma[0].get("workflow").unwrap();
    let wf1 = ma[1].get("workflow").unwrap();
    assert_ne!(wf0.get("workflowId").and_then(Value::as_str), Some("wf-internal-secret-id"));
    assert_eq!(wf0.get("workflowId"), wf1.get("workflowId"));
    assert_eq!(ma[0].get("milestones"), Some(&json!(["workflow_started", "reading", "stage_completed"])));
    assert_eq!(wf1.get("laneStatus").and_then(Value::as_str), Some("skipped"));
    assert_eq!(wf1.get("blockedByStageKey").and_then(Value::as_str), Some("implement"));
    assert!(wf1.get("skipReason").is_none());
    assert_eq!(ma[1].get("milestones"), Some(&json!(["stage_skipped"])));

    let legacy_again = service.agent_roster("dev-78", "chat-1", None, legacy_opts).await.unwrap();
    assert_eq!(legacy_again.get("revision"), legacy.get("revision"));
    assert!(legacy_again.get("agents").unwrap().as_array().unwrap()[0].get("workflow").is_none());
    assert_eq!(legacy_again.get("agents").unwrap().as_array().unwrap()[0].get("milestones"), Some(&json!(["reading"])));
}

/// ts: revision 80: agents:workflow-resume-v1 gates stage_reused & canResumeWorkflow with isolated cache and enforces pre-mutation TOCTOU re-auth on resumeWorkflow
#[tokio::test]
async fn revision_80_agents_workflow_resume_v1_gates_stage_reused_and_can_resume_workflow_with_toctou_reauth() {
    let auth_caps = Arc::new(Mutex::new(Vec::<Capability>::new()));
    let resumed_calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let caps_cb = Arc::clone(&auth_caps);
    let resumed_cb = Arc::clone(&resumed_calls);

    let run = json!({
        "version": 2, "runId": "run-wf-res-0", "groupId": "group-wf-res-1", "generationId": "gen-1",
        "childId": "child-wf-res-0", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
        "execution": "foreground", "context": "fresh", "authorityRevision": 1,
        "role": "implementer", "label": "Build API", "taskPreview": "Implementer task",
        "state": "interrupted", "modelId": "claude-sonnet-4-6", "startedAt": 1000, "updatedAt": 2000,
        "finishedAt": 2000, "revision": 2, "turns": 1, "tools": 2, "tokens": 1500,
        "milestones": ["workflow_started", "stage_reused"], "warnings": [],
        "workflow": {
            "workflowId": "wf-internal-real-id", "workflowLabel": "Release Pipeline",
            "laneId": "lane-api", "laneLabel": "API Lane", "laneIndex": 0,
            "stageKey": "implement", "stageIndex": 0, "stageCount": 2,
            "laneStatus": "completed", "isolation": "lane-worktree"
        },
        "canResumeWorkflow": true
    });
    let Fix { service, .. } = fixture(Opts {
        instance_id: "inst-workflow-resume-80".to_owned(),
        authorize: Some(Arc::new(move |_, chat_id, cap| {
            caps_cb.lock().unwrap().push(cap);
            Box::pin(async move {
                Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: Some("gen-1".to_owned()) })
            })
        })),
        agents: AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let r = run.clone();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(vec![r])) })
            })),
            resume_workflow: Some(Arc::new(move |chat_id, wf_id| {
                resumed_cb.lock().unwrap().push((chat_id, wf_id));
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        },
        ..Default::default()
    });

    let rev79_opts = AgentRosterProjectionOptions { include_workflows: true, ..Default::default() };
    let rev80_opts =
        AgentRosterProjectionOptions { include_workflows: true, include_workflow_resume: true, ..Default::default() };

    let rev79 = service.agent_roster("dev-79", "chat-1", None, rev79_opts).await.unwrap();
    assert!(rev79.get("agents").unwrap().as_array().unwrap()[0].get("canResumeWorkflow").is_none());
    assert_eq!(
        rev79.get("agents").unwrap().as_array().unwrap()[0].get("milestones"),
        Some(&json!(["workflow_started"]))
    );

    let rev80 = service.agent_roster("dev-80", "chat-1", None, rev80_opts).await.unwrap();
    assert_ne!(rev80.get("revision"), rev79.get("revision"));
    let a0 = &rev80.get("agents").unwrap().as_array().unwrap()[0];
    assert_eq!(a0.get("canResumeWorkflow"), Some(&Value::Bool(true)));
    assert_eq!(a0.get("milestones"), Some(&json!(["workflow_started", "stage_reused"])));
    let public_wf_id = a0.get("workflow").unwrap().get("workflowId").unwrap().as_str().unwrap().to_owned();
    assert_ne!(public_wf_id, "wf-internal-real-id");

    let rev79_again = service.agent_roster("dev-79", "chat-1", None, rev79_opts).await.unwrap();
    assert_eq!(rev79_again.get("revision"), rev79.get("revision"));
    assert!(rev79_again.get("agents").unwrap().as_array().unwrap()[0].get("canResumeWorkflow").is_none());

    auth_caps.lock().unwrap().clear();
    service.resume_workflow("dev-80", "chat-1", &public_wf_id, rev80_opts).await.unwrap();
    assert_eq!(*resumed_calls.lock().unwrap(), vec![("chat-1".to_owned(), "wf-internal-real-id".to_owned())]);
    assert_eq!(auth_caps.lock().unwrap().iter().filter(|c| **c == Capability::AgentsWorkflowResumeV1).count(), 2);

    let err = service.resume_workflow("dev-80", "chat-1", "wf-internal-real-id", rev80_opts).await.unwrap_err();
    assert!(err.to_string().to_lowercase().contains("unavailable"));
}
