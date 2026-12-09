//! port-of: main/services/aiden-remote-host-feed.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_remote_host::error::HostError;
use aiden_remote_host::host_feed::{
    BotLiveSignals, FeedLiveRun, HOST_FEED_BOT_PREVIEW_MAX, HostFeedBotSignalsCache, HostFeedDevice, HostFeedOptions,
    HostFeedService, HostFeedSink, HostFeedSource, HostFeedState, clip_attention_summary, host_feed_bot_signals,
    is_failed_bot_session,
};
use aiden_remote_host::host_runs::{HostRunState, HostRunSummary};
use aiden_remote_host::util::BoxFut;
use pretty_assertions::assert_eq;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).expect("iso")
}

fn summary(id: &str, overrides: &[(&str, Value)]) -> Value {
    let mut row = Object::new();
    row.insert("id", id.into());
    row.insert("workspaceId", "workspace-1".into());
    row.insert("title", format!("Chat {id}").as_str().into());
    row.insert("titlePending", false.into());
    row.insert("createdAt", iso(1_000).as_str().into());
    row.insert("updatedAt", iso(2_000).as_str().into());
    row.insert("revision", format!("rev_{id}").as_str().into());
    row.insert("activity", "idle".into());
    for (key, value) in overrides {
        row.insert(*key, value.clone());
    }
    Value::Object(row)
}

fn workspace(id: &str) -> Value {
    let mut row = Object::new();
    row.insert("id", id.into());
    row.insert("name", "Project".into());
    row.insert("permission", "ask".into());
    row.insert("memoryEnabled", true.into());
    row.insert("hasFolder", true.into());
    row.insert("isManagedWorktree", false.into());
    row.insert("createdAt", iso(1_000).as_str().into());
    row.insert("updatedAt", iso(2_000).as_str().into());
    row.insert("revision", format!("rev_{id}").as_str().into());
    let mut repository = Object::new();
    repository.insert("canonicalKey", "github.com/example/aiden".into());
    repository.insert("relativePath", "".into());
    row.insert("repository", Value::Object(repository));
    Value::Object(row)
}

fn run(run_id: &str, chat_id: &str, state: HostRunState) -> HostRunSummary {
    HostRunSummary {
        run_id: run_id.to_owned(),
        chat_id: chat_id.to_owned(),
        origin: aiden_remote_host::host_runs::HostRunOrigin::Renderer,
        state,
        started_at: iso(1_000),
        updated_at: iso(1_000),
        last_sequence: 1.0,
        pending_approval_ids: Vec::new(),
        pending_question_ids: Vec::new(),
    }
}

fn desktop(id: &str, bot_visible: bool, observer: bool, bot_handoffs: bool) -> HostFeedDevice {
    HostFeedDevice { id: id.to_owned(), bot_visible, observer, bot_handoffs }
}

fn plain(id: &str) -> HostFeedDevice {
    desktop(id, false, false, false)
}

#[derive(Debug, Clone)]
struct Frame {
    id: Option<String>,
    event: String,
    data: Value,
}

#[derive(Default)]
struct RecordingInner {
    status: u16,
    body: String,
    destroyed: bool,
}

#[derive(Default)]
struct RecordingResponse {
    inner: Mutex<RecordingInner>,
}

impl HostFeedSink for RecordingResponse {
    fn write_head(&self, status: u16, _headers: &[(String, String)]) {
        lock(&self.inner).status = status;
    }

    fn write(&self, frame: &str) -> bool {
        lock(&self.inner).body.push_str(frame);
        true
    }

    fn end(&self) {}

    fn destroy(&self) {
        lock(&self.inner).destroyed = true;
    }

    fn is_destroyed(&self) -> bool {
        lock(&self.inner).destroyed
    }
}

impl RecordingResponse {
    fn status(&self) -> u16 {
        lock(&self.inner).status
    }

    fn body(&self) -> String {
        lock(&self.inner).body.clone()
    }

    fn destroyed(&self) -> bool {
        lock(&self.inner).destroyed
    }

    fn frames(&self) -> Vec<Frame> {
        let body = self.body();
        body.split("\n\n")
            .filter(|block| !block.is_empty() && !block.starts_with(':'))
            .map(|block| {
                let field = |name: &str| {
                    block
                        .split('\n')
                        .find(|line| line.starts_with(&format!("{name}: ")))
                        .map(|line| line[name.len() + 2..].to_owned())
                };
                Frame {
                    id: field("id"),
                    event: field("event").expect("event"),
                    data: aiden_json::parse_bytes(field("data").expect("data").as_bytes()).expect("json"),
                }
            })
            .collect()
    }
}

struct Gate {
    hold: AtomicBool,
    started: tokio::sync::mpsc::UnboundedSender<()>,
    started_rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<()>>>,
    release: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl Gate {
    fn new() -> Self {
        let (started, started_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            hold: AtomicBool::new(false),
            started,
            started_rx: Mutex::new(Some(started_rx)),
            release: Mutex::new(None),
        }
    }
}

struct Harness {
    feed: Arc<HostFeedService>,
    state: Arc<Mutex<HostFeedState>>,
    reads: Arc<AtomicUsize>,
    gate: Arc<Gate>,
    _started_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
}

impl Harness {
    fn new(options: HarnessOptions) -> Self {
        let state = Arc::new(Mutex::new(HostFeedState {
            summaries: vec![summary("chat-1", &[])],
            bot_chat_ids: ["bot-chat-1".to_owned()].into_iter().collect(),
            workspaces: vec![workspace("workspace-1")],
            bots: vec![bot("bot-1", "Planner")],
            handoff_bots: None,
        }));
        let reads = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Gate::new());
        let source_state = Arc::clone(&state);
        let source_reads = Arc::clone(&reads);
        let source_gate = Arc::clone(&gate);
        let source = Arc::new(HarnessSource { state: source_state, reads: source_reads, gate: source_gate });
        let feed = Arc::new(HostFeedService::new(HostFeedOptions {
            source,
            now: Arc::new(|| 5_000),
            heartbeat_ms: options.heartbeat_ms,
            drain_timeout_ms: None,
            debounce_ms: Some(options.debounce_ms.unwrap_or(60_000)),
            max_events: options.max_events,
            max_bytes: options.max_bytes,
            snapshot_chunk_bytes: options.snapshot_chunk_bytes,
            epoch: Some("epoch_feed_01".to_owned()),
            attention_summary: options.attention_summary,
            live_runs: options.live_runs,
        }));
        let _started_rx = lock(&gate.started_rx).take().expect("receiver");
        Self { feed, state, reads, gate, _started_rx }
    }

    async fn started(&mut self) {
        let _ = self._started_rx.recv().await;
    }

    fn release_read(&self) {
        if let Some(sender) = lock(&self.gate.release).take() {
            let _ = sender.send(());
        }
    }
}

struct HarnessOptions {
    heartbeat_ms: Option<u64>,
    debounce_ms: Option<u64>,
    max_events: Option<usize>,
    max_bytes: Option<usize>,
    snapshot_chunk_bytes: Option<usize>,
    attention_summary: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    live_runs: Option<Arc<dyn Fn() -> Vec<FeedLiveRun> + Send + Sync>>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            heartbeat_ms: None,
            debounce_ms: None,
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            attention_summary: None,
            live_runs: None,
        }
    }
}

struct HarnessSource {
    state: Arc<Mutex<HostFeedState>>,
    reads: Arc<AtomicUsize>,
    gate: Arc<Gate>,
}

impl HostFeedSource for HarnessSource {
    fn read(&self) -> BoxFut<'_, aiden_remote_host::HostResult<HostFeedState>> {
        Box::pin(async move {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let captured = lock(&self.state).clone();
            if self.gate.hold.swap(false, Ordering::SeqCst) {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                *lock(&self.gate.release) = Some(sender);
                let _ = self.gate.started.send(());
                let _ = receiver.await;
            }
            Ok(captured)
        })
    }
}

async fn open(feed: &Arc<HostFeedService>, device: &HostFeedDevice, cursor: Option<&str>) -> Arc<RecordingResponse> {
    let sink = Arc::new(RecordingResponse::default());
    let sink_for_open: Arc<dyn HostFeedSink> = sink.clone();
    feed.open(device, cursor, sink_for_open, Box::new(|| Ok(()))).await.expect("open");
    sink
}

fn bot(id: &str, name: &str) -> Value {
    let mut row = Object::new();
    row.insert("id", id.into());
    row.insert("name", name.into());
    Value::Object(row)
}

fn bot_with_state(id: &str, name: &str, session_state: &str, paused: bool) -> Value {
    let mut row = bot(id, name);
    let object = row.as_object_mut().expect("object");
    object.insert("sessionState", session_state.into());
    if paused {
        object.insert("paused", true.into());
    }
    row
}

fn payload(frame: &Frame) -> &Value {
    frame.data.get("payload").expect("payload")
}

fn payload_id(frame: &Frame) -> Option<String> {
    payload(frame).get("id").and_then(Value::as_str).map(str::to_owned)
}

/// ts: a new subscriber receives a snapshot, then upserts, removals and run states in order
#[tokio::test]
async fn a_new_subscriber_receives_a_snapshot_then_upserts_removals_and_run_states_in_order() {
    let harness = Harness::new(HarnessOptions::default());
    let response = open(&harness.feed, &plain("device-a"), None).await;
    assert_eq!(response.status(), 200);
    let frames = response.frames();
    let snapshot = &frames[0];
    assert_eq!(snapshot.event, "snapshot");
    assert_eq!(snapshot.id.as_deref(), Some("epoch_feed_01:0"));
    let data = &snapshot.data;
    assert_eq!(data.get("protocolVersion").and_then(Value::as_f64), Some(1.0));
    assert_eq!(data.get("streamId").and_then(Value::as_str), Some("host"));
    assert_eq!(data.get("sequence").and_then(Value::as_f64), Some(0.0));
    assert_eq!(data.get("type").and_then(Value::as_str), Some("snapshot"));
    assert_eq!(data.get("terminal").and_then(Value::as_bool), Some(false));
    assert_eq!(
        payload(snapshot),
        &aiden_json::json!({
            "epoch": "epoch_feed_01",
            "sequence": 0,
            "summaries": [summary("chat-1", &[])],
            "workspaces": [workspace("workspace-1")],
            "bots": [],
        })
    );

    {
        let mut state = lock(&harness.state);
        state.summaries =
            vec![summary("chat-1", &[("title", "Renamed".into()), ("unread", true.into())]), summary("chat-2", &[])];
        state.workspaces = Vec::new();
    }
    harness.feed.note_run(&run("run-1", "chat-1", HostRunState::Working), false);
    harness.feed.refresh().await.expect("refresh");

    let live: Vec<Frame> = response.frames().into_iter().skip(1).collect();
    assert_eq!(
        live.iter().map(|frame| (frame.id.clone(), frame.event.clone())).collect::<Vec<_>>(),
        vec![
            (Some("epoch_feed_01:1".to_owned()), "chat.upsert".to_owned()),
            (Some("epoch_feed_01:2".to_owned()), "chat.upsert".to_owned()),
            (Some("epoch_feed_01:3".to_owned()), "workspace.remove".to_owned()),
            (Some("epoch_feed_01:4".to_owned()), "run.state".to_owned()),
        ]
    );
    assert_eq!(payload(&live[0]).get("title").and_then(Value::as_str), Some("Renamed"));
    assert_eq!(payload(&live[2]), &aiden_json::json!({ "id": "workspace-1" }));
    assert_eq!(
        payload(&live[3]),
        &aiden_json::json!({
            "chatId": "chat-1",
            "runId": "run-1",
            "state": "working",
            "unread": true,
        })
    );
    assert_eq!(
        live.iter().map(|frame| frame.data.get("sequence").and_then(Value::as_f64).unwrap()).collect::<Vec<_>>(),
        vec![1.0, 2.0, 3.0, 4.0]
    );
    harness.feed.close();
}

/// ts: Last-Event-ID resumes after the last delivered event without a snapshot
#[tokio::test]
async fn last_event_id_resumes_after_the_last_delivered_event_without_a_snapshot() {
    let harness = Harness::new(HarnessOptions::default());
    harness.feed.refresh().await.expect("refresh");
    for id in ["chat-2", "chat-3", "chat-4"] {
        {
            let mut state = lock(&harness.state);
            state.summaries.push(summary(id, &[]));
        }
        harness.feed.invalidate();
        harness.feed.refresh().await.expect("refresh");
    }
    assert_eq!(harness.feed.sequence(), 3);

    let resumed = open(&harness.feed, &plain("device-a"), Some("epoch_feed_01:1")).await;
    assert_eq!(
        resumed
            .frames()
            .iter()
            .map(|frame| (frame.id.clone(), frame.event.clone(), payload_id(frame)))
            .collect::<Vec<_>>(),
        vec![
            (Some("epoch_feed_01:2".to_owned()), "chat.upsert".to_owned(), Some("chat-3".to_owned())),
            (Some("epoch_feed_01:3".to_owned()), "chat.upsert".to_owned(), Some("chat-4".to_owned())),
        ]
    );
    let current = open(&harness.feed, &plain("device-b"), Some("epoch_feed_01:3")).await;
    assert!(current.frames().is_empty());
    harness.feed.close();
}

/// ts: a cursor behind retention, from another epoch, malformed or ahead gets a fresh snapshot
#[tokio::test]
async fn a_cursor_behind_retention_from_another_epoch_malformed_or_ahead_gets_a_fresh_snapshot() {
    let harness = Harness::new(HarnessOptions { max_events: Some(2), ..HarnessOptions::default() });
    harness.feed.refresh().await.expect("refresh");
    for id in ["chat-2", "chat-3", "chat-4", "chat-5"] {
        {
            let mut state = lock(&harness.state);
            state.summaries.push(summary(id, &[]));
        }
        harness.feed.invalidate();
        harness.feed.refresh().await.expect("refresh");
    }
    assert_eq!(harness.feed.sequence(), 4);

    for cursor in ["epoch_feed_01:1", "other_epoch:3", "not-a-cursor", "epoch_feed_01:99"] {
        let response = open(&harness.feed, &plain(&format!("device-{cursor}")), Some(cursor)).await;
        let frames = response.frames();
        assert_eq!(frames.len(), 1, "{cursor}");
        assert_eq!(frames[0].event, "snapshot", "{cursor}");
        assert_eq!(frames[0].id.as_deref(), Some("epoch_feed_01:4"), "{cursor}");
        assert_eq!(payload(&frames[0]).get("summaries").and_then(Value::as_array).map(Vec::len), Some(5), "{cursor}");
    }

    let replay = open(&harness.feed, &plain("device-replay"), Some("epoch_feed_01:2")).await;
    assert_eq!(
        replay.frames().iter().map(|frame| frame.event.clone()).collect::<Vec<_>>(),
        vec!["chat.upsert", "chat.upsert"]
    );
    harness.feed.close();
}

/// ts: a byte budget overflow also forces a snapshot instead of a partial replay
#[tokio::test]
async fn a_byte_budget_overflow_also_forces_a_snapshot_instead_of_a_partial_replay() {
    let harness = Harness::new(HarnessOptions { max_bytes: Some(2_000), ..HarnessOptions::default() });
    harness.feed.refresh().await.expect("refresh");
    for index in 0..6 {
        {
            let mut state = lock(&harness.state);
            state.summaries = vec![summary("chat-1", &[("title", format!("{}{index}", "x".repeat(400)).into())])];
        }
        harness.feed.invalidate();
        harness.feed.refresh().await.expect("refresh");
    }
    let response = open(&harness.feed, &plain("device-a"), Some("epoch_feed_01:1")).await;
    assert_eq!(response.frames().iter().map(|frame| frame.event.clone()).collect::<Vec<_>>(), vec!["snapshot"]);
    harness.feed.close();
}

/// ts: a run-state backlog nobody drained moves every reader onto a snapshot
#[tokio::test]
async fn a_run_state_backlog_nobody_drained_moves_every_reader_onto_a_snapshot() {
    let harness = Harness::new(HarnessOptions { max_events: Some(3), ..HarnessOptions::default() });
    harness.feed.refresh().await.expect("refresh");
    let before = harness.feed.sequence();
    for index in 0..5 {
        harness.feed.note_run(&run(&format!("run-{index}"), "chat-1", HostRunState::Working), false);
    }
    let response = open(&harness.feed, &plain("device-a"), Some(&format!("epoch_feed_01:{before}"))).await;
    assert_eq!(response.frames()[0].event, "snapshot");
    harness.feed.close();
}

/// ts: Bots and Bot-chat run states reach only devices that also hold bot:read
#[tokio::test]
async fn bots_and_bot_chat_run_states_reach_only_devices_that_also_hold_bot_read() {
    let harness = Harness::new(HarnessOptions::default());
    let response_plain = open(&harness.feed, &plain("device-plain"), None).await;
    let response_bots = open(&harness.feed, &desktop("device-bots", true, false, false), None).await;
    assert_eq!(payload(&response_plain.frames()[0]).get("bots"), Some(&Value::Array(Vec::new())));
    assert_eq!(
        payload(&response_bots.frames()[0]).get("bots"),
        Some(&aiden_json::json!([{ "id": "bot-1", "name": "Planner" }]))
    );

    {
        let mut state = lock(&harness.state);
        state.bots = vec![bot("bot-1", "Renamed")];
    }
    harness.feed.note_run(&run("run-bot", "bot-chat-1", HostRunState::NeedsApproval), false);
    harness.feed.note_run(&run("run-plain", "chat-1", HostRunState::Done), false);
    harness.feed.note_run(&run("run-hidden", "chat-unknown", HostRunState::Working), false);
    harness.feed.refresh().await.expect("refresh");

    assert_eq!(
        response_plain
            .frames()
            .iter()
            .skip(1)
            .map(|frame| (frame.event.clone(), payload(frame).get("runId").and_then(Value::as_str).map(str::to_owned)))
            .collect::<Vec<_>>(),
        vec![("run.state".to_owned(), Some("run-plain".to_owned()))]
    );
    assert_eq!(
        response_bots
            .frames()
            .iter()
            .skip(1)
            .map(|frame| (frame.event.clone(), payload(frame).get("runId").and_then(Value::as_str).map(str::to_owned)))
            .collect::<Vec<_>>(),
        vec![
            ("bot.upsert".to_owned(), None),
            ("run.state".to_owned(), Some("run-bot".to_owned())),
            ("run.state".to_owned(), Some("run-plain".to_owned())),
        ]
    );
    harness.feed.close();
}

/// ts: a paused Bot reads as paused only on desktops that hold bot:handoffs
#[tokio::test]
async fn a_paused_bot_reads_as_paused_only_on_desktops_that_hold_bot_handoffs() {
    let harness = Harness::new(HarnessOptions::default());
    let idle = bot_with_state("bot-1", "Planner", "idle", false);
    {
        let mut state = lock(&harness.state);
        state.bots = vec![idle.clone()];
        state.handoff_bots = Some(vec![idle.clone()]);
    }
    let legacy = open(&harness.feed, &desktop("device-legacy", true, false, false), None).await;
    let holder_device = desktop("device-holder", true, false, true);
    let holder = open(&harness.feed, &holder_device, None).await;
    let bot_events = |response: &Arc<RecordingResponse>| {
        response.frames().iter().skip(1).map(|frame| (frame.event.clone(), payload(frame).clone())).collect::<Vec<_>>()
    };
    let last_id = |response: &Arc<RecordingResponse>| response.frames().last().and_then(|frame| frame.id.clone());

    let before_pause = last_id(&holder);
    {
        let mut state = lock(&harness.state);
        state.bots = vec![bot_with_state("bot-1", "Planner", "unavailable", false)];
        state.handoff_bots = Some(vec![bot_with_state("bot-1", "Planner", "paused", true)]);
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(
        bot_events(&legacy),
        vec![("bot.upsert".to_owned(), bot_with_state("bot-1", "Planner", "unavailable", false))]
    );
    assert_eq!(
        bot_events(&holder),
        vec![("bot.upsert".to_owned(), bot_with_state("bot-1", "Planner", "paused", true))]
    );

    let renamed = bot_with_state("bot-1", "Renamed", "idle", false);
    {
        let mut state = lock(&harness.state);
        state.bots = vec![renamed.clone()];
        state.handoff_bots = Some(vec![renamed.clone()]);
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(
        bot_events(&legacy).into_iter().skip(1).collect::<Vec<_>>(),
        vec![("bot.upsert".to_owned(), renamed.clone())]
    );
    assert_eq!(
        bot_events(&holder).into_iter().skip(1).collect::<Vec<_>>(),
        vec![("bot.upsert".to_owned(), renamed.clone())]
    );

    let resumed = open(&harness.feed, &holder_device, before_pause.as_deref()).await;
    assert_eq!(
        resumed.frames().iter().map(|frame| (frame.event.clone(), payload(frame).clone())).collect::<Vec<_>>(),
        bot_events(&holder)
    );

    {
        let mut state = lock(&harness.state);
        state.bots = vec![bot_with_state("bot-1", "Renamed", "unavailable", false)];
        state.handoff_bots = Some(vec![bot_with_state("bot-1", "Renamed", "paused", true)]);
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    let snapshot_bots =
        |response: &Arc<RecordingResponse>| payload(&response.frames()[0]).get("bots").cloned().unwrap_or(Value::Null);
    assert_eq!(
        snapshot_bots(&open(&harness.feed, &holder_device, None).await),
        aiden_json::json!([bot_with_state("bot-1", "Renamed", "paused", true)])
    );
    assert_eq!(
        snapshot_bots(&open(&harness.feed, &desktop("device-legacy-2", true, false, false), None).await),
        aiden_json::json!([bot_with_state("bot-1", "Renamed", "unavailable", false)])
    );

    {
        let mut state = lock(&harness.state);
        state.bots = Vec::new();
        state.handoff_bots = Some(Vec::new());
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(bot_events(&legacy).last(), Some(&("bot.remove".to_owned(), aiden_json::json!({ "id": "bot-1" }))));
    assert_eq!(bot_events(&holder).last(), Some(&("bot.remove".to_owned(), aiden_json::json!({ "id": "bot-1" }))));
    assert_eq!(bot_events(&holder).iter().filter(|(event, _)| event == "bot.remove").count(), 1);
    harness.feed.close();
}

/// ts: a desktop that gains bot:handoffs on reconnect gets a fresh snapshot instead of replaying its old Bot rows
#[tokio::test]
async fn a_desktop_that_gains_bot_handoffs_on_reconnect_gets_a_fresh_snapshot_instead_of_replaying_its_old_bot_rows() {
    let harness = Harness::new(HarnessOptions::default());
    {
        let mut state = lock(&harness.state);
        state.bots = vec![bot_with_state("bot-1", "Planner", "unavailable", false)];
        state.handoff_bots = Some(vec![bot_with_state("bot-1", "Planner", "paused", true)]);
    }
    let legacy_device = desktop("device-1", true, false, false);
    let first = open(&harness.feed, &legacy_device, None).await;
    let cursor = first.frames().last().and_then(|frame| frame.id.clone());

    let upgraded_device = desktop("device-1", true, false, true);
    let upgraded = open(&harness.feed, &upgraded_device, cursor.as_deref()).await;
    let frames = upgraded.frames();
    assert_eq!(frames[0].event, "snapshot");
    assert_eq!(
        payload(&frames[0]).get("bots"),
        Some(&aiden_json::json!([bot_with_state("bot-1", "Planner", "paused", true)]))
    );

    let retried = open(&harness.feed, &upgraded_device, cursor.as_deref()).await;
    let retried_frames = retried.frames();
    assert_eq!(retried_frames[0].event, "snapshot");
    assert_eq!(
        payload(&retried_frames[0]).get("bots"),
        Some(&aiden_json::json!([bot_with_state("bot-1", "Planner", "paused", true)]))
    );

    let back = open(&harness.feed, &legacy_device, retried_frames.last().and_then(|frame| frame.id.as_deref())).await;
    assert_eq!(
        payload(&back.frames()[0]).get("bots"),
        Some(&aiden_json::json!([bot_with_state("bot-1", "Planner", "unavailable", false)]))
    );

    let resumed = open(&harness.feed, &legacy_device, back.frames().last().and_then(|frame| frame.id.as_deref())).await;
    assert!(!resumed.frames().iter().any(|frame| frame.event == "snapshot"));
    harness.feed.close();
}

/// ts: revocation closes only the revoked device's feeds
#[tokio::test]
async fn revocation_closes_only_the_revoked_devices_feeds() {
    let harness = Harness::new(HarnessOptions::default());
    let revoked = open(&harness.feed, &plain("device-revoked"), None).await;
    let second = open(&harness.feed, &plain("device-revoked"), None).await;
    let kept = open(&harness.feed, &plain("device-kept"), None).await;
    harness.feed.revoke_device("device-revoked");
    assert!(revoked.destroyed());
    assert!(second.destroyed());
    assert!(!kept.destroyed());

    {
        let mut state = lock(&harness.state);
        state.summaries = vec![summary("chat-1", &[]), summary("chat-2", &[])];
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(kept.frames().iter().skip(1).map(|frame| frame.event.clone()).collect::<Vec<_>>(), vec!["chat.upsert"]);
    assert_eq!(revoked.frames().len(), 1);
    harness.feed.close();
}

/// ts: an unchanged host costs one transcript-free read per refresh and emits nothing
#[tokio::test]
async fn an_unchanged_host_costs_one_transcript_free_read_per_refresh_and_emits_nothing() {
    let harness = Harness::new(HarnessOptions::default());
    let response = open(&harness.feed, &plain("device-a"), None).await;
    let reads = harness.reads.load(Ordering::SeqCst);
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(harness.reads.load(Ordering::SeqCst), reads + 1);
    assert_eq!(response.frames().len(), 1);
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(harness.reads.load(Ordering::SeqCst), reads + 1);
    harness.feed.close();
}

/// ts: an idle feed sends heartbeat comments
#[tokio::test]
async fn an_idle_feed_sends_heartbeat_comments() {
    let harness = Harness::new(HarnessOptions { heartbeat_ms: Some(5), ..HarnessOptions::default() });
    let response = open(&harness.feed, &plain("device-a"), None).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(response.body().contains("\n\n: heartbeat\n\n"), "body: {}", response.body());
    harness.feed.close();
}

/// ts: a revocation that lands while a feed is opening refuses the subscription
#[tokio::test]
async fn a_revocation_that_lands_while_a_feed_is_opening_refuses_the_subscription() {
    let mut harness = Harness::new(HarnessOptions::default());
    let revoked = Arc::new(AtomicBool::new(false));
    let admit = {
        let revoked = Arc::clone(&revoked);
        Box::new(move || {
            if revoked.load(Ordering::SeqCst) {
                Err(HostError::service(
                    aiden_remote_proto::ErrorCode::CredentialRevoked,
                    "This device was revoked.",
                    403,
                ))
            } else {
                Ok(())
            }
        })
    };
    let sink = Arc::new(RecordingResponse::default());
    let sink_for_open: Arc<dyn HostFeedSink> = sink.clone();
    harness.gate.hold.store(true, Ordering::SeqCst);
    let opening = {
        let feed = Arc::clone(&harness.feed);
        let device = plain("device-a");
        tokio::spawn(async move { feed.open(&device, None, sink_for_open, admit).await })
    };
    harness.started().await;
    revoked.store(true, Ordering::SeqCst);
    harness.feed.revoke_device("device-a");
    harness.release_read();
    let error = opening.await.expect("joined").expect_err("revoked");
    assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::CredentialRevoked));
    assert_eq!(sink.status(), 0);
    assert_eq!(sink.body(), "");

    {
        let mut state = lock(&harness.state);
        state.summaries = vec![summary("chat-1", &[]), summary("chat-2", &[])];
    }
    harness.feed.invalidate();
    harness.feed.refresh().await.expect("refresh");
    assert_eq!(sink.body(), "");
    harness.feed.close();
}

/// ts: a client that disconnects during the opening read leaves no subscriber reading the host
#[tokio::test]
async fn a_client_that_disconnects_during_the_opening_read_leaves_no_subscriber_reading_the_host() {
    let mut harness = Harness::new(HarnessOptions { debounce_ms: Some(1), ..HarnessOptions::default() });
    let sink = Arc::new(RecordingResponse::default());
    let sink_for_open: Arc<dyn HostFeedSink> = sink.clone();
    harness.gate.hold.store(true, Ordering::SeqCst);
    let opening = {
        let feed = Arc::clone(&harness.feed);
        let device = plain("device-a");
        tokio::spawn(async move { feed.open(&device, None, sink_for_open, Box::new(|| Ok(()))).await })
    };
    harness.started().await;
    sink.destroy();
    harness.release_read();
    opening.await.expect("joined").expect("open");
    assert_eq!(sink.status(), 0, "nothing is written to the dropped client");
    let reads = harness.reads.load(Ordering::SeqCst);
    {
        let mut state = lock(&harness.state);
        state.summaries = vec![summary("chat-1", &[]), summary("chat-2", &[])];
    }
    harness.feed.invalidate();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(harness.reads.load(Ordering::SeqCst), reads, "with no live subscriber, changes are not re-read");
    harness.feed.close();
}

/// ts: a change signalled during the opening read reaches the new subscriber
#[tokio::test]
async fn a_change_signalled_during_the_opening_read_reaches_the_new_subscriber() {
    let mut harness = Harness::new(HarnessOptions { debounce_ms: Some(1), ..HarnessOptions::default() });
    let response = Arc::new(RecordingResponse::default());
    let sink_for_open: Arc<dyn HostFeedSink> = response.clone();
    harness.gate.hold.store(true, Ordering::SeqCst);
    let opening = {
        let feed = Arc::clone(&harness.feed);
        let device = plain("device-a");
        tokio::spawn(async move { feed.open(&device, None, sink_for_open, Box::new(|| Ok(()))).await })
    };
    harness.started().await;
    {
        let mut state = lock(&harness.state);
        state.summaries = vec![summary("chat-1", &[("title", "Renamed".into())])];
    }
    harness.feed.invalidate();
    harness.release_read();
    opening.await.expect("joined").expect("open");
    let mut attempts = 0;
    while !response.frames().iter().any(|frame| frame.event == "chat.upsert") {
        attempts += 1;
        assert!(attempts < 200, "timed out waiting for chat.upsert");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let frames = response.frames();
    assert_eq!(frames[0].event, "snapshot");
    assert_eq!(
        payload(&frames[0])
            .get("summaries")
            .and_then(Value::as_array)
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("title"))
            .and_then(Value::as_str),
        Some("Chat chat-1")
    );
    assert_eq!(payload(&frames[1]).get("title").and_then(Value::as_str), Some("Renamed"));
    harness.feed.close();
}

/// ts: a large host snapshot arrives as bounded frames that reassemble every row
#[tokio::test]
async fn a_large_host_snapshot_arrives_as_bounded_frames_that_reassemble_every_row() {
    let harness = Harness::new(HarnessOptions::default());
    let ids: Vec<String> = (0..4_000).map(|index| format!("chat-{index:04}")).collect();
    {
        let mut state = lock(&harness.state);
        state.summaries = ids
            .iter()
            .map(|id| {
                summary(
                    id,
                    &[
                        (
                            "title",
                            format!("{id} ").chars().chain(std::iter::repeat('t')).take(50).collect::<String>().into(),
                        ),
                        ("revision", "a".repeat(40).into()),
                    ],
                )
            })
            .collect();
    }
    let response = open(&harness.feed, &desktop("device-a", true, false, false), None).await;
    assert!(response.body().len() > 1_048_576, "the host is larger than one SSE frame");
    let frames = response.frames();
    assert!(frames.len() > 1);
    assert!(frames.iter().all(|frame| frame.event == "snapshot"));
    for frame in &frames {
        let bytes = aiden_json::to_string(&frame.data);
        assert!(bytes.len() < 1_048_576, "every frame stays under the peer 1 MiB limit");
    }

    let partial = &frames[..frames.len() - 1];
    let final_frame = frames.last().expect("final");
    assert!(
        partial
            .iter()
            .all(|frame| frame.id.is_none() && payload(frame).get("partial").and_then(Value::as_bool) == Some(true))
    );
    assert_eq!(final_frame.id.as_deref(), Some("epoch_feed_01:0"));
    assert_eq!(payload(final_frame).get("partial"), None);

    let mut merged_summaries: Vec<String> = Vec::new();
    let mut merged_workspaces: Vec<String> = Vec::new();
    let mut merged_bots: Vec<String> = Vec::new();
    for frame in &frames {
        let payload = payload(frame);
        assert_eq!(payload.get("epoch").and_then(Value::as_str), Some("epoch_feed_01"));
        assert_eq!(payload.get("sequence").and_then(Value::as_f64), Some(0.0));
        for item in payload.get("summaries").and_then(Value::as_array).into_iter().flatten() {
            merged_summaries.push(item.get("id").and_then(Value::as_str).unwrap_or_default().to_owned());
        }
        for item in payload.get("workspaces").and_then(Value::as_array).into_iter().flatten() {
            merged_workspaces.push(item.get("id").and_then(Value::as_str).unwrap_or_default().to_owned());
        }
        for item in payload.get("bots").and_then(Value::as_array).into_iter().flatten() {
            merged_bots.push(item.get("id").and_then(Value::as_str).unwrap_or_default().to_owned());
        }
    }
    assert_eq!(merged_summaries, ids);
    assert_eq!(merged_workspaces, vec!["workspace-1"]);
    assert_eq!(merged_bots, vec!["bot-1"]);
    harness.feed.close();
}

/// ts: a waiting run's ask reaches only runs:observe desktops, clipped, and only while it waits
#[tokio::test]
async fn a_waiting_runs_ask_reaches_only_runs_observe_desktops_clipped_and_only_while_it_waits() {
    let mut asks = HashMap::new();
    asks.insert("run-ask".to_owned(), format!("Allow   writing\n{}", "x".repeat(400)));
    asks.insert("run-busy".to_owned(), "Should not leak".to_owned());
    let harness = Harness::new(HarnessOptions {
        attention_summary: Some(Arc::new(move |run_id: &str| asks.get(run_id).cloned())),
        ..HarnessOptions::default()
    });
    let response_plain = open(&harness.feed, &plain("device-plain"), None).await;
    let response_observer = open(&harness.feed, &desktop("device-observer", false, true, false), None).await;
    harness.feed.note_run(&run("run-ask", "chat-1", HostRunState::NeedsApproval), false);
    harness.feed.note_run(&run("run-busy", "chat-1", HostRunState::Working), false);
    harness.feed.refresh().await.expect("refresh");

    let run_states = |response: &Arc<RecordingResponse>| {
        response
            .frames()
            .into_iter()
            .filter(|frame| frame.event == "run.state")
            .map(|frame| payload(&frame).clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run_states(&response_plain)
            .iter()
            .map(|payload| (
                payload.get("runId").and_then(Value::as_str).map(str::to_owned),
                payload.get("attentionSummary").is_some()
            ))
            .collect::<Vec<_>>(),
        vec![(Some("run-ask".to_owned()), false), (Some("run-busy".to_owned()), false)]
    );
    let observer_states = run_states(&response_observer);
    let ask = &observer_states[0];
    let busy = &observer_states[1];
    assert_eq!(ask.get("runId").and_then(Value::as_str), Some("run-ask"));
    let summary_text = ask.get("attentionSummary").and_then(Value::as_str).expect("attentionSummary");
    assert!(summary_text.chars().count() <= 200, "clipped to 200 characters, got {}", summary_text.chars().count());
    assert!(summary_text.starts_with("Allow writing x"), "whitespace collapses onto one line");
    assert_eq!(busy.get("runId").and_then(Value::as_str), Some("run-busy"));
    assert!(busy.get("attentionSummary").is_none());

    let cursor = response_observer.frames()[0].id.clone();
    let replay_plain = open(&harness.feed, &plain("device-plain"), cursor.as_deref()).await;
    let replay_observer = open(&harness.feed, &desktop("device-observer", false, true, false), cursor.as_deref()).await;
    assert!(run_states(&replay_plain)[0].get("attentionSummary").is_none());
    assert_eq!(run_states(&replay_observer)[0].get("attentionSummary").and_then(Value::as_str), Some(summary_text));
    harness.feed.close();
}

/// ts: a run already waiting when an observer connects reaches it after the snapshot, and no other device
#[tokio::test]
async fn a_run_already_waiting_when_an_observer_connects_reaches_it_after_the_snapshot_and_no_other_device() {
    let live = vec![
        FeedLiveRun { chat_id: "chat-1".into(), run_id: "run-ask".into(), state: "needs_approval".into() },
        FeedLiveRun { chat_id: "chat-1".into(), run_id: "run-busy".into(), state: "working".into() },
        FeedLiveRun { chat_id: "bot-chat-1".into(), run_id: "run-bot-ask".into(), state: "needs_input".into() },
        FeedLiveRun { chat_id: "chat-unknown".into(), run_id: "run-hidden".into(), state: "needs_approval".into() },
    ];
    let mut asks = HashMap::new();
    asks.insert("run-ask".to_owned(), "Allow writing notes.md".to_owned());
    asks.insert("run-bot-ask".to_owned(), "Which branch?".to_owned());
    let harness = Harness::new(HarnessOptions {
        attention_summary: Some(Arc::new(move |run_id: &str| asks.get(run_id).cloned())),
        live_runs: Some(Arc::new(move || live.clone())),
        ..HarnessOptions::default()
    });
    let run_states = |response: &Arc<RecordingResponse>| {
        response
            .frames()
            .into_iter()
            .filter(|frame| frame.event == "run.state")
            .map(|frame| payload(&frame).clone())
            .collect::<Vec<_>>()
    };
    let response_plain = open(&harness.feed, &plain("device-plain"), None).await;
    let response_observer = open(&harness.feed, &desktop("device-observer", false, true, false), None).await;
    let response_bot = open(&harness.feed, &desktop("device-bot-observer", true, true, false), None).await;

    assert!(run_states(&response_plain).is_empty());
    assert_eq!(response_observer.frames()[0].event, "snapshot");
    assert_eq!(
        run_states(&response_observer),
        vec![aiden_json::json!({
            "chatId": "chat-1",
            "runId": "run-ask",
            "state": "needs_approval",
            "unread": false,
            "attentionSummary": "Allow writing notes.md",
        })]
    );
    assert_eq!(
        run_states(&response_bot)
            .iter()
            .map(|payload| (
                payload.get("runId").and_then(Value::as_str).map(str::to_owned),
                payload.get("attentionSummary").and_then(Value::as_str).map(str::to_owned)
            ))
            .collect::<Vec<_>>(),
        vec![
            (Some("run-ask".to_owned()), Some("Allow writing notes.md".to_owned())),
            (Some("run-bot-ask".to_owned()), Some("Which branch?".to_owned())),
        ]
    );

    // A paired desktop's feed cache applies them on top of the snapshot.
    let mut cached: HashMap<String, Value> = HashMap::new();
    for frame in response_observer.frames() {
        if frame.event == "run.state" {
            let payload = payload(&frame);
            if let Some(chat_id) = payload.get("chatId").and_then(Value::as_str) {
                cached.insert(chat_id.to_owned(), payload.clone());
            }
        }
    }
    assert_eq!(
        cached.get("chat-1").and_then(|row| row.get("attentionSummary")).and_then(Value::as_str),
        Some("Allow writing notes.md")
    );

    let cursor = response_plain.frames()[0].id.clone();
    harness.feed.note_run(&run("run-busy", "chat-1", HostRunState::Done), false);
    harness.feed.refresh().await.expect("refresh");
    let resumed = open(&harness.feed, &plain("device-plain"), cursor.as_deref()).await;
    assert_eq!(
        run_states(&resumed)
            .iter()
            .map(|payload| (
                payload.get("runId").and_then(Value::as_str).map(str::to_owned),
                payload.get("state").and_then(Value::as_str).map(str::to_owned),
                payload.get("attentionSummary").is_some()
            ))
            .collect::<Vec<_>>(),
        vec![(Some("run-busy".to_owned()), Some("done".to_owned()), false)]
    );
    harness.feed.close();
}

/// ts: an observer's waiting-run announcements never push a cursor taken at the snapshot out of the journal
#[tokio::test]
async fn an_observers_waiting_run_announcements_never_push_a_cursor_taken_at_the_snapshot_out_of_the_journal() {
    let live: Vec<FeedLiveRun> = (0..20)
        .map(|index| FeedLiveRun {
            chat_id: "chat-1".into(),
            run_id: format!("run-ask-{index}"),
            state: "needs_approval".into(),
        })
        .collect();
    let ask = "Allow writing the release notes and the migration guide for this change. ".repeat(3);
    let harness = Harness::new(HarnessOptions {
        max_bytes: Some(4_000),
        attention_summary: Some(Arc::new(move |_run_id: &str| Some(ask.clone()))),
        live_runs: Some(Arc::new(move || live.clone())),
        ..HarnessOptions::default()
    });
    let response_plain = open(&harness.feed, &plain("device-plain"), None).await;
    let cursor = response_plain.frames()[0].id.clone();
    let response_observer = open(&harness.feed, &desktop("device-observer", false, true, false), None).await;
    let announced = response_observer.frames().iter().filter(|frame| frame.event == "run.state").count();
    assert!(announced > 0 && announced < 20, "announced {announced}");

    let resumed = open(&harness.feed, &plain("device-plain"), cursor.as_deref()).await;
    assert!(!resumed.frames().iter().any(|frame| frame.event == "snapshot"));
    harness.feed.close();
}

/// ts: a Bot row's Inbox signals hold only what its live summary says
#[tokio::test]
async fn a_bot_rows_inbox_signals_hold_only_what_its_live_summary_says() {
    let idle = BotLiveSignals { state_kind: "idle".into(), needs_you: false, last_reply_at: None, preview: None };
    assert_eq!(
        host_feed_bot_signals(None),
        Object::new(),
        "an unread summary says nothing, not even that the Bot is empty"
    );
    assert_eq!(
        host_feed_bot_signals(Some(&idle)),
        aiden_json::json!({ "summarized": true }).as_object().cloned().unwrap(),
        "a Bot with no message yet is still marked summarized"
    );
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals { needs_you: true, last_reply_at: Some(3_000.0), ..idle.clone() })),
        aiden_json::json!({ "needsYou": true, "lastReplyAt": iso(3_000), "summarized": true })
            .as_object()
            .cloned()
            .unwrap()
    );
    for kind in ["interrupted", "model_error"] {
        assert_eq!(
            host_feed_bot_signals(Some(&BotLiveSignals { state_kind: kind.into(), ..idle.clone() })),
            aiden_json::json!({ "failed": true, "summarized": true }).as_object().cloned().unwrap(),
            "{kind}"
        );
    }
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals { last_reply_at: Some(-1.0), ..idle.clone() })),
        aiden_json::json!({ "summarized": true }).as_object().cloned().unwrap(),
        "a negative time is unknown"
    );
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals { last_reply_at: Some(1.5), ..idle })),
        aiden_json::json!({ "summarized": true }).as_object().cloned().unwrap(),
        "a fractional time is unknown"
    );
}

/// ts: a refresh reads again only the Bots whose own change arrived, and never keeps a failed or overtaken read
#[tokio::test]
async fn a_refresh_reads_again_only_the_bots_whose_own_change_arrived_and_never_keeps_a_failed_or_overtaken_read() {
    struct SummaryHarness {
        reads: Mutex<HashMap<String, usize>>,
        replies: Mutex<HashMap<String, f64>>,
        fail_next: Mutex<Option<String>>,
        hold: Mutex<Option<String>>,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }
    let harness = Arc::new(SummaryHarness {
        reads: Mutex::new(HashMap::new()),
        replies: Mutex::new(HashMap::from([("a".to_owned(), 1_000.0), ("b".to_owned(), 2_000.0)])),
        fail_next: Mutex::new(None),
        hold: Mutex::new(None),
        entered: Mutex::new(None),
        release: Mutex::new(None),
    });
    let summary_source: aiden_remote_host::host_feed::BotSummarySource = {
        let harness = Arc::clone(&harness);
        Arc::new(move |bot_id: &str| {
            let harness = Arc::clone(&harness);
            let bot_id = bot_id.to_owned();
            Box::pin(async move {
                *lock(&harness.reads).entry(bot_id.clone()).or_insert(0) += 1;
                if lock(&harness.fail_next).as_deref() == Some(bot_id.as_str()) {
                    *lock(&harness.fail_next) = None;
                    return Err(HostError::msg("busy"));
                }
                let last_reply_at = lock(&harness.replies).get(&bot_id).copied();
                if lock(&harness.hold).as_deref() == Some(bot_id.as_str()) {
                    let entered = { lock(&harness.entered).take() };
                    if let Some(entered) = entered {
                        let _ = entered.send(());
                    }
                    let release = { lock(&harness.release).take() };
                    if let Some(release) = release {
                        let _ = release.await;
                    }
                }
                Ok(Some(BotLiveSignals { state_kind: "idle".into(), needs_you: false, last_reply_at, preview: None }))
            })
        })
    };
    let cache = Arc::new(HostFeedBotSignalsCache::new(summary_source, None));
    let bots = vec!["a".to_owned(), "b".to_owned()];
    async fn reply_of(cache: &HostFeedBotSignalsCache, bots: &[String], bot_id: &str) -> Option<String> {
        let signals = cache.signals(bots).await;
        signals.get(bot_id).and_then(|row| row.get("lastReplyAt")).and_then(Value::as_str).map(str::to_owned)
    }

    assert_eq!(reply_of(&cache, &bots, "a").await, Some(iso(1_000)));
    cache.signals(&bots).await;
    cache.signals(&bots).await;
    assert_eq!(
        *lock(&harness.reads),
        HashMap::from([("a".to_owned(), 1), ("b".to_owned(), 1)]),
        "unchanged Bots are not read again"
    );

    lock(&harness.replies).insert("a".to_owned(), 5_000.0);
    assert_eq!(reply_of(&cache, &bots, "a").await, Some(iso(1_000)), "kept until the Bot itself changes");
    cache.invalidate(Some("a"));
    assert_eq!(reply_of(&cache, &bots, "a").await, Some(iso(5_000)));
    assert_eq!(
        *lock(&harness.reads),
        HashMap::from([("a".to_owned(), 2), ("b".to_owned(), 1)]),
        "only the changed Bot is read again"
    );

    cache.invalidate(None);
    cache.signals(&bots).await;
    assert_eq!(
        *lock(&harness.reads),
        HashMap::from([("a".to_owned(), 3), ("b".to_owned(), 2)]),
        "a change naming no Bot reads every Bot"
    );

    cache.invalidate(Some("b"));
    *lock(&harness.fail_next) = Some("b".to_owned());
    assert_eq!(
        cache.signals(&bots).await.get("b"),
        Some(&Object::new()),
        "a failed read sends the row without signals"
    );
    assert_eq!(reply_of(&cache, &bots, "b").await, Some(iso(2_000)), "and is read again next refresh");

    cache.invalidate(Some("a"));
    *lock(&harness.hold) = Some("a".to_owned());
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    *lock(&harness.entered) = Some(entered_tx);
    *lock(&harness.release) = Some(release_rx);
    let overtaken = tokio::spawn({
        let cache = Arc::clone(&cache);
        let bots = bots.clone();
        async move { cache.signals(&bots).await }
    });
    entered_rx.await.expect("entered");
    lock(&harness.replies).insert("a".to_owned(), 9_000.0);
    cache.invalidate(Some("a"));
    let _ = release_tx.send(());
    let overtaken = overtaken.await.expect("joined");
    assert_eq!(
        overtaken.get("a").and_then(|row| row.get("lastReplyAt")).and_then(Value::as_str),
        Some(iso(5_000).as_str())
    );
    assert_eq!(reply_of(&cache, &bots, "a").await, Some(iso(9_000)), "a read a change overtook is not kept");
}

/// ts: a Bot row's preview is the host's own row line, as one plain line a paired Mac can trust
#[tokio::test]
async fn a_bot_rows_preview_is_the_hosts_own_row_line_as_one_plain_line_a_paired_mac_can_trust() {
    let idle = BotLiveSignals { state_kind: "idle".into(), needs_you: false, last_reply_at: None, preview: None };
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals { preview: None, ..idle.clone() })),
        aiden_json::json!({ "summarized": true }).as_object().cloned().unwrap(),
        "no preview, no key"
    );
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals { preview: Some("  \n ".into()), ..idle.clone() })),
        aiden_json::json!({ "summarized": true }).as_object().cloned().unwrap(),
        "a blank preview sends no key"
    );
    assert_eq!(
        host_feed_bot_signals(Some(&BotLiveSignals {
            preview: Some("Release moved\nto Friday".into()),
            ..idle.clone()
        }))
        .get("preview")
        .and_then(Value::as_str),
        Some("Release moved to Friday")
    );
    let long = host_feed_bot_signals(Some(&BotLiveSignals {
        preview: Some(format!("{}\u{202E}end", "word ".repeat(60))),
        ..idle.clone()
    }))
    .get("preview")
    .and_then(Value::as_str)
    .expect("preview")
    .to_owned();
    assert_eq!(long.chars().count(), 140);
    assert!(long.ends_with('\u{2026}'));

    // Whatever the transcript held, the row it makes passes the contract's own preview rule.
    for preview in
        ["\u{0000}\u{0007}bell", "tab\there", &"😀".repeat(200), "\u{2028}para\u{2029}graph", "\u{200B}zero width"]
    {
        let signals =
            host_feed_bot_signals(Some(&BotLiveSignals { preview: Some(preview.to_owned()), ..idle.clone() }));
        let text = signals.get("preview").and_then(Value::as_str).unwrap_or_default();
        assert!(text.chars().count() <= HOST_FEED_BOT_PREVIEW_MAX, "{preview:?}");
        assert_eq!(text.trim(), text, "{preview:?}");
        for character in text.chars().filter(|c| !matches!(*c, '\u{200C}' | '\u{200D}')) {
            let code = character as u32;
            assert!(!(character.is_control() || (0x200B..=0x200F).contains(&code)), "{preview:?}: {character:?}");
            assert!(!matches!(character, '\u{2028}' | '\u{2029}'), "{preview:?}");
        }
    }

    // `isFailedBotSession` recognizes exactly the two cut-short states.
    assert!(is_failed_bot_session("interrupted"));
    assert!(is_failed_bot_session("model_error"));
    assert!(!is_failed_bot_session("idle"));
    // The shared clip never leaves a dangling space.
    assert_eq!(clip_attention_summary(Some("  a\n\tb  "), 200), "a b");
}
