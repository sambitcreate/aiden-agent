//! port-of: main/services/aiden-remote-chat-progress.test.ts
//!
//! The 30 roster cases (`agentRoster`, the `agents:*` opt-ins and subagent controls) need the
//! v0.4 subagent-run model (`renderer/shared/subagent-runs.ts`); see the ledger's excluded cases.
//! The task-progress and SSE cases below are the v0.3 half and port 1:1 with the TS assertions
//! where the TS drives a Node `ServerResponse`: the Rust service exposes the same resumable cursor
//! the SSE pump drives (`pull`/`changed`), so frame text and coalescing are asserted directly.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService, ProgressPull};
use aiden_remote_host::chat_progress_authorize::AuthorizedProgressChat;
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};

fn todo() -> Value {
    let mut task = Object::new();
    task.insert("id", 1.into());
    task.insert("subject", "Verify changes".into());
    task.insert("status", "pending".into());
    let mut snapshot = Object::new();
    snapshot.insert("version", 1.into());
    snapshot.insert("chatId", "chat-1".into());
    snapshot.insert("availability", "ready".into());
    snapshot.insert("tasks", Value::Array(vec![Value::Object(task)]));
    Value::Object(snapshot)
}

fn authorized(chat_id: &str) -> AuthorizedProgressChat {
    AuthorizedProgressChat { id: chat_id.to_owned(), latest_generation_id: Some("generation-1".to_owned()) }
}

type Authorize =
    Arc<dyn Fn(String, String, Capability) -> BoxFut<'static, HostResult<AuthorizedProgressChat>> + Send + Sync>;
type ReadTodo = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Value>> + Send + Sync>;
type Enabled = Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync>;

struct Options {
    instance_id: String,
    events: Option<Arc<ChatProgressEvents>>,
    authorize: Option<Authorize>,
    read_todo: Option<ReadTodo>,
    app_controls_enabled: Option<Enabled>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            instance_id: "instance-1".to_owned(),
            events: None,
            authorize: None,
            read_todo: None,
            app_controls_enabled: None,
        }
    }
}

struct Fixture {
    service: Arc<ChatProgressService>,
    events: Arc<ChatProgressEvents>,
}

fn fixture(overrides: Options) -> Fixture {
    let events = overrides.events.unwrap_or_default();
    let service = Arc::new(ChatProgressService::new(
        ChatProgressPorts {
            instance_id: overrides.instance_id,
            authorize: overrides.authorize.unwrap_or_else(|| {
                Arc::new(|device_id, chat_id, _capability| {
                    assert_eq!(device_id, "device-1");
                    assert_eq!(chat_id, "chat-1");
                    Box::pin(async move { Ok(authorized("chat-1")) })
                })
            }),
            app_controls_enabled: overrides.app_controls_enabled,
            read_todo: overrides.read_todo.unwrap_or_else(|| {
                Arc::new(|_chat_id| {
                    let todo = todo();
                    Box::pin(async move { Ok(todo) })
                })
            }),
            events: Arc::clone(&events),
            now: Arc::new(|| 1000.0),
        },
        "epoch-1",
    ));
    Fixture { service, events }
}

fn frames(pull: ProgressPull) -> String {
    match pull {
        ProgressPull::Frames(frames) => frames.join(""),
        ProgressPull::Wait => String::new(),
        ProgressPull::Abort => panic!("the stream was aborted"),
    }
}

fn last_frame_id(frames: &str) -> u64 {
    frames
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .filter_map(|id| id.parse::<u64>().ok())
        .next_back()
        .expect("a frame id")
}

/// ts: idle task reads replay durable state and unchanged reads retain revisions
#[tokio::test]
async fn idle_task_reads_replay_durable_state_and_unchanged_reads_retain_revisions() {
    let Fixture { service, .. } = fixture(Options::default());
    let first = service.task_snapshot("device-1", "chat-1").await.unwrap();
    assert_eq!(first.get("tasks"), todo().get("tasks"));
    let second = service.task_snapshot("device-1", "chat-1").await.unwrap();
    assert_eq!(second, first);
}

/// ts: escaped task text and dense dependencies cannot exceed native frame budgets
#[tokio::test]
async fn escaped_task_text_and_dense_dependencies_cannot_exceed_native_frame_budgets() {
    let ids: Vec<f64> = (0..256).map(|index| aiden_remote_host::util::MAX_SAFE_INTEGER - f64::from(index)).collect();
    let tasks: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let mut task = Object::new();
            task.insert("id", Value::from(*id));
            task.insert("subject", "\"".repeat(512).as_str().into());
            task.insert("activeForm", "\"".repeat(512).as_str().into());
            task.insert("status", "pending".into());
            task.insert("blockedBy", Value::Array(ids[..index].iter().map(|id| Value::from(*id)).collect()));
            Value::Object(task)
        })
        .collect();
    let oversized = {
        let mut snapshot = todo().as_object().unwrap().clone();
        snapshot.insert("tasks", Value::Array(tasks));
        Value::Object(snapshot)
    };
    let Fixture { service, .. } = fixture(Options {
        read_todo: Some(Arc::new(move |_chat_id| {
            let snapshot = oversized.clone();
            Box::pin(async move { Ok(snapshot) })
        })),
        ..Options::default()
    });
    let snapshot = service.task_snapshot("device-1", "chat-1").await.unwrap();
    assert_eq!(snapshot.get("availability").and_then(Value::as_str), Some("unavailable"));
    assert_eq!(snapshot.get("unavailableReason").and_then(Value::as_str), Some("invalid_snapshot"));
    assert_eq!(snapshot.get("tasks"), Some(&Value::Array(Vec::new())));
}

/// ts: running task state is exposed only by a durable publication, not in-memory journal reads
#[tokio::test]
async fn running_task_state_is_exposed_only_by_a_durable_publication() {
    let reads = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&reads);
    let Fixture { service, events } = fixture(Options {
        read_todo: Some(Arc::new(move |_chat_id| {
            counter.fetch_add(1, Ordering::SeqCst);
            let todo = todo();
            Box::pin(async move { Ok(todo) })
        })),
        ..Options::default()
    });
    events.begin("chat-1", "generation-1");
    assert_eq!(
        service.task_snapshot("device-1", "chat-1").await.unwrap().get("availability").and_then(Value::as_str),
        Some("unavailable")
    );
    events.durable_todo("chat-1", "generation-1", todo());
    assert_eq!(service.task_snapshot("device-1", "chat-1").await.unwrap().get("tasks"), todo().get("tasks"));
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    events.settle("chat-1", "generation-1");
    service.task_snapshot("device-1", "chat-1").await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// ts: a slow idle read cannot replace a newly started turn's durable task state
#[tokio::test]
async fn a_slow_idle_read_cannot_replace_a_newly_started_turns_durable_task_state() {
    let (sender, receiver) = tokio::sync::oneshot::channel::<Value>();
    let receiver = Arc::new(Mutex::new(Some(receiver)));
    let Fixture { service, events } = fixture(Options {
        read_todo: Some(Arc::new(move |_chat_id| {
            let receiver = Arc::clone(&receiver);
            Box::pin(async move {
                let pending = receiver.lock().unwrap().take().expect("one read");
                let value = pending.await.unwrap_or_else(|_| todo());
                Ok(value)
            })
        })),
        ..Options::default()
    });
    let service_for_read = Arc::clone(&service);
    let pending = tokio::spawn(async move { service_for_read.task_snapshot("device-1", "chat-1").await });
    tokio::task::yield_now().await;
    events.begin("chat-1", "generation-2");
    let mut empty = todo().as_object().unwrap().clone();
    empty.insert("tasks", Value::Array(Vec::new()));
    events.durable_todo("chat-1", "generation-2", Value::Object(empty));
    sender.send(todo()).unwrap();
    assert_eq!(pending.await.unwrap().unwrap().get("tasks"), Some(&Value::Array(Vec::new())));
}

/// ts: authorization is rechecked after asynchronous storage before returning data
#[tokio::test]
async fn authorization_is_rechecked_after_asynchronous_storage_before_returning_data() {
    let revoked = Arc::new(AtomicBool::new(false));
    let revoke_on_read = Arc::clone(&revoked);
    let authorize_revoked = Arc::clone(&revoked);
    let Fixture { service, .. } = fixture(Options {
        authorize: Some(Arc::new(move |device_id, chat_id, _capability| {
            assert_eq!(device_id, "device-1");
            assert_eq!(chat_id, "chat-1");
            let revoked = Arc::clone(&authorize_revoked);
            Box::pin(async move {
                if revoked.load(Ordering::SeqCst) {
                    return Err(HostError::msg("revoked"));
                }
                Ok(authorized("chat-1"))
            })
        })),
        read_todo: Some(Arc::new(move |_chat_id| {
            revoke_on_read.store(true, Ordering::SeqCst);
            let todo = todo();
            Box::pin(async move { Ok(todo) })
        })),
        ..Options::default()
    });
    let error = service.task_snapshot("device-1", "chat-1").await.unwrap_err();
    assert_eq!(error.to_string(), "revoked");
}

/// ts: SSE is scoped by read grants, publishes fresh state on reconnect, and closes on revocation
#[tokio::test]
async fn sse_is_scoped_by_read_grants_and_closes_on_revocation() {
    let Fixture { service, events } = fixture(Options::default());
    let mut stream = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 99_999, None).await.unwrap();
    let text = frames(stream.pull());
    assert!(text.contains("event: task_update"), "{text}");
    assert!(!text.contains("agents_update"), "{text}");
    events.changed("chat-1");
    assert!(stream.changed().await);
    assert_eq!(stream.pull(), ProgressPull::Wait, "unchanged state does not emit duplicate snapshots");
    service.revoke_device("device-1");
    assert!(stream.is_closed(), "revocation drops the socket instead of flushing to it");
    assert_eq!(service.events().current("chat-1"), None);
    service.close();
}

/// ts: clients that disconnect before the stream opens do not hold progress connection slots
#[tokio::test]
async fn clients_that_disconnect_before_the_stream_opens_do_not_hold_progress_connection_slots() {
    let Fixture { service, .. } = fixture(Options::default());
    // Eight is the per-device cap: each early drop must release its slot.
    for _attempt in 0..8 {
        let mut stream = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
        stream.close();
    }
    let mut healthy = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
    assert!(frames(healthy.pull()).contains("event: task_update"));
    service.close();
}

/// ts: late publications and old turn settlement cannot change the active chat
#[tokio::test]
async fn late_publications_and_old_turn_settlement_cannot_change_the_active_chat() {
    let events = ChatProgressEvents::new();
    events.begin("chat-1", "generation-2");
    events.durable_todo("chat-1", "generation-1", todo());
    events.settle("chat-1", "generation-1");
    let current = events.current("chat-1").expect("the active generation");
    assert_eq!(current.generation_id, "generation-2");
    assert_eq!(current.todo, None);
}

/// ts: a device's newest progress stream replaces its oldest once it reaches its stream cap
#[tokio::test]
async fn a_devices_newest_progress_stream_replaces_its_oldest_once_it_reaches_its_stream_cap() {
    let Fixture { service, .. } = fixture(Options::default());
    let mut streams = Vec::new();
    for _index in 0..9 {
        streams.push(service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap());
    }
    assert!(streams[0].is_closed(), "the stalest stream is dropped");
    assert!(streams[1..].iter().all(|stream| !stream.is_closed()));
    assert!(frames(streams[8].pull()).contains("event: task_update"));
    service.close();
}

/// ts: a host at its total progress stream cap asks the client to retry shortly
#[tokio::test]
async fn a_host_at_its_total_progress_stream_cap_asks_the_client_to_retry_shortly() {
    let Fixture { service, .. } = fixture(Options {
        authorize: Some(Arc::new(|_device_id, _chat_id, _capability| Box::pin(async { Ok(authorized("chat-1")) }))),
        ..Options::default()
    });
    let mut streams = Vec::new();
    for device in 0..8 {
        for _index in 0..8 {
            streams.push(
                service
                    .open_events(&format!("device-{device}"), "chat-1", &[Capability::TasksRead], 0, None)
                    .await
                    .unwrap(),
            );
        }
    }
    assert!(streams.iter().all(|stream| !stream.is_closed()));
    let Err(error) = service.open_events("device-8", "chat-1", &[Capability::TasksRead], 0, None).await else {
        panic!("the cap refuses");
    };
    let service_error = error.as_service_error();
    assert_eq!(service_error.code, ErrorCode::RateLimited);
    assert_eq!(service_error.status, 429);
    assert!(service_error.retryable);
    assert!(
        service_error
            .details
            .as_ref()
            .and_then(|details| details.get("retryAfterSeconds"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            > 0.0
    );
    streams[0].close();
    let mut after_release = service.open_events("device-8", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
    assert!(frames(after_release.pull()).contains("event: task_update"));
    service.close();
}

fn app_controls_enabled(allowed: Arc<AtomicBool>) -> Enabled {
    Arc::new(move || {
        let allowed = Arc::clone(&allowed);
        Box::pin(async move { allowed.load(Ordering::SeqCst) })
    })
}

/// ts: foreground control invalidations reach every subscribed client without exposing preferences
#[tokio::test]
async fn foreground_control_invalidations_reach_every_subscribed_client() {
    let allowed = Arc::new(AtomicBool::new(true));
    let Fixture { service, events } = fixture(Options {
        app_controls_enabled: Some(app_controls_enabled(Arc::clone(&allowed))),
        read_todo: Some(Arc::new(|_chat_id| {
            let todo = todo();
            Box::pin(async move { Ok(todo) })
        })),
        ..Options::default()
    });
    let mut first = service.open_events("device-1", "chat-1", &[Capability::AppControlsRead], 0, None).await.unwrap();
    let mut second = service.open_events("device-1", "chat-1", &[Capability::AppControlsRead], 0, None).await.unwrap();
    let mut legacy = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
    assert!(frames(first.pull()).contains("app_controls_changed"));
    events.app_controls_changed(); // same path used by normal Settings and another client
    let first_update = {
        assert!(first.changed().await);
        frames(first.pull())
    };
    let second_update = {
        assert!(second.changed().await);
        frames(second.pull())
    };
    for update in [&first_update, &second_update] {
        assert!(update.contains("\"revision\":1"), "{update}");
        assert!(!update.contains("memory") && !update.contains("value"), "{update}");
    }
    assert!(!frames(legacy.pull()).contains("app_controls_changed"));
    allowed.store(false, Ordering::SeqCst);
    events.app_controls_changed();
    assert!(first.changed().await);
    assert!(first.is_closed());
    assert_eq!(first.pull(), ProgressPull::Abort);
    service.close();
}

/// ts: a warm reconnect re-announces controls so native cards cleared on disconnect reload
#[tokio::test]
async fn a_warm_reconnect_re_announces_controls() {
    let allowed = Arc::new(AtomicBool::new(true));
    let Fixture { service, .. } =
        fixture(Options { app_controls_enabled: Some(app_controls_enabled(allowed)), ..Options::default() });
    let grants = [Capability::TasksRead, Capability::AppControlsRead];
    let mut first = service.open_events("device-1", "chat-1", &grants, 0, None).await.unwrap();
    let cursor = last_frame_id(&frames(first.pull()));
    first.close();

    let mut resumed = service.open_events("device-1", "chat-1", &grants, cursor, None).await.unwrap();
    let replay = frames(resumed.pull());
    assert!(!replay.contains("event: task_update"), "unchanged task snapshots stay deduplicated: {replay}");
    assert!(replay.contains("event: app_controls_changed"), "an unchanged controls revision is re-announced: {replay}");
    service.close();
}
