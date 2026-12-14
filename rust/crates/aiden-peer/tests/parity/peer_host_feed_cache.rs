//! port-of: main/services/peer-host-feed-cache.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    PEER_FEED_MAX_CHATS, PeerEventFrames, PeerHostFeedCache, PeerHostFeedChange, PeerRunEvent, PeerRunState,
    PeerTransportErrorCode, parse_peer_sse_frame, parse_peer_stream_envelope,
};
use aiden_remote_host::HostResult;
use aiden_remote_host::host_feed::{
    HostFeedDevice, HostFeedOptions, HostFeedService, HostFeedSink, HostFeedSource, HostFeedState,
};
use aiden_remote_host::host_runs::{HostRunOrigin, HostRunState, HostRunSummary};
use aiden_remote_host::util::BoxFut;
use pretty_assertions::assert_eq;

#[derive(Default)]
struct WireState {
    body: String,
    read: usize,
    destroyed: bool,
}

struct Wire(Mutex<WireState>);

impl Wire {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(WireState::default())))
    }

    fn drain(&self) -> Vec<String> {
        let slice = {
            let mut st = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let s = st.body[st.read..].to_owned();
            st.read = st.body.len();
            s
        };
        let mut frames = Vec::new();
        let mut parser = PeerEventFrames::new();
        parser.push(slice.as_bytes(), &mut |frame: &str| frames.push(frame.to_owned()), &mut || {}).unwrap();
        frames
    }
}

impl HostFeedSink for Wire {
    fn write_head(&self, _status: u16, _headers: &[(String, String)]) {}

    fn write(&self, frame: &str) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).body.push_str(frame);
        true
    }

    fn end(&self) {}

    fn destroy(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).destroyed = true;
    }

    fn is_destroyed(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).destroyed
    }
}

struct StateSource(Arc<Mutex<HostFeedState>>);

impl HostFeedSource for StateSource {
    fn read(&self) -> BoxFut<'_, HostResult<HostFeedState>> {
        let snap = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { Ok(snap) })
    }
}

fn iso(ms: i64) -> String {
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000).unwrap();
    dt.format(&time::format_description::well_known::Rfc3339).unwrap()
}

fn summary(id: &str, updated_at: i64, title: Option<&str>) -> Value {
    let t = title.map(str::to_owned).unwrap_or_else(|| format!("Chat {id}"));
    let rev = format!("rev_{id}_{}", t.len());
    json!({
        "id": id,
        "workspaceId": "workspace-1",
        "title": t,
        "titlePending": false,
        "createdAt": iso(1_000),
        "updatedAt": iso(updated_at),
        "revision": rev,
        "activity": "idle",
    })
}

fn run_summary(run_id: &str, chat_id: &str, state: HostRunState) -> HostRunSummary {
    HostRunSummary {
        run_id: run_id.to_owned(),
        chat_id: chat_id.to_owned(),
        origin: HostRunOrigin::Renderer,
        state,
        started_at: iso(1_000),
        updated_at: iso(1_000),
        last_sequence: 1.0,
        pending_approval_ids: Vec::new(),
        pending_question_ids: Vec::new(),
    }
}

fn initial_state() -> HostFeedState {
    HostFeedState {
        summaries: (0..30).map(|i| summary(&format!("chat-{i}"), 2_000 + i, None)).collect(),
        bot_chat_ids: HashSet::new(),
        workspaces: vec![json!({
            "id": "workspace-1",
            "name": "Project",
            "permission": "ask",
            "memoryEnabled": true,
            "hasFolder": true,
            "isManagedWorktree": false,
            "createdAt": iso(1_000),
            "updatedAt": iso(2_000),
            "revision": "rev_ws",
        })],
        bots: Vec::new(),
        handoff_bots: None,
    }
}

fn make_host(
    epoch: &str,
    current: HostFeedState,
    max_events: Option<usize>,
    snapshot_chunk_bytes: Option<usize>,
    attention_summary: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
) -> (Arc<HostFeedService>, Arc<Mutex<HostFeedState>>) {
    let state = Arc::new(Mutex::new(current));
    let feed = Arc::new(HostFeedService::new(HostFeedOptions {
        source: Arc::new(StateSource(state.clone())),
        now: Arc::new(|| 5_000),
        heartbeat_ms: None,
        drain_timeout_ms: None,
        debounce_ms: Some(60_000),
        max_events,
        max_bytes: None,
        snapshot_chunk_bytes,
        epoch: Some(epoch.to_owned()),
        attention_summary,
        live_runs: None,
    }));
    (feed, state)
}

async fn subscribe(feed: &Arc<HostFeedService>, cursor: Option<&str>, observer: bool) -> Arc<Wire> {
    let wire = Wire::new();
    let device = HostFeedDevice { id: "desktop".to_owned(), bot_visible: false, observer, bot_handoffs: false };
    feed.open(&device, cursor, wire.clone(), Box::new(|| Ok(()))).await.unwrap();
    wire
}

fn feed_into(cache: &mut PeerHostFeedCache, frames: &[String]) -> Vec<PeerHostFeedChange> {
    let mut out = Vec::new();
    for frame in frames {
        let sse = parse_peer_sse_frame(frame).unwrap();
        let env = parse_peer_stream_envelope(&sse, "host feed").unwrap();
        out.extend(cache.apply(&env).unwrap());
    }
    out
}

fn sorted_ids(rows: &[Value]) -> Vec<String> {
    let mut out: Vec<String> =
        rows.iter().filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    out.sort();
    out
}

fn sse_frame(id: &str, event: &str, data: &Value) -> String {
    format!("id: {id}\nevent: {event}\ndata: {}\n\n", aiden_json::to_string(data))
}

fn envelope(
    epoch: &str,
    sequence: u64,
    kind: &str,
    payload: Value,
    protocol_version: i64,
) -> Result<PeerRunEvent, aiden_peer::PeerTransportError> {
    let frame = sse_frame(
        &format!("{epoch}:{sequence}"),
        kind,
        &json!({
            "protocolVersion": protocol_version,
            "streamId": "host",
            "sequence": sequence as i64,
            "timestamp": iso(0),
            "type": kind,
            "terminal": false,
            "payload": payload,
        }),
    );
    let sse = parse_peer_sse_frame(frame.trim_end_matches('\n'))?;
    parse_peer_stream_envelope(&sse, "host feed")
}

/// ts: a chunked snapshot applies only when complete and then mirrors the host's live changes
#[tokio::test]
async fn a_chunked_snapshot_applies_only_when_complete_and_then_mirrors_the_hosts_live_changes() {
    let (feed, state) = make_host("epoch_a", initial_state(), None, Some(1_024), None);
    let wire = subscribe(&feed, None, false).await;

    let mut cache = PeerHostFeedCache::new("host-1");
    let frames = wire.drain();
    assert!(frames.len() > 2, "the snapshot spans several frames");
    assert_eq!(feed_into(&mut cache, &frames[..frames.len() - 1]), vec![]);
    assert_eq!(cache.cursor(), None);
    assert_eq!(cache.snapshot().summaries.len(), 0);

    let last = feed_into(&mut cache, &frames[frames.len() - 1..]);
    assert!(matches!(last.first(), Some(PeerHostFeedChange::Reset { .. })));
    assert_eq!(cache.cursor().as_deref(), Some("epoch_a:0"));
    assert_eq!(sorted_ids(&cache.snapshot().summaries), sorted_ids(&state.lock().unwrap().summaries));

    feed.note_run(&run_summary("run-0", "chat-3", HostRunState::Done), false);
    feed.refresh().await.unwrap();
    feed_into(&mut cache, &wire.drain());
    assert_eq!(cache.run("run-0").map(|r| r.chat_id.as_str()), Some("chat-3"));

    {
        let mut cur = state.lock().unwrap();
        let mut next: Vec<Value> = cur
            .summaries
            .iter()
            .filter(|v| v.get("id").and_then(Value::as_str) != Some("chat-3"))
            .map(|v| {
                if v.get("id").and_then(Value::as_str) == Some("chat-1") {
                    summary("chat-1", 9_500, Some("Renamed"))
                } else {
                    v.clone()
                }
            })
            .collect();
        next.push(summary("chat-new", 9_000, None));
        cur.summaries = next;
        cur.workspaces = Vec::new();
    }
    feed.note_run(&run_summary("run-1", "chat-1", HostRunState::Working), false);
    feed.invalidate();
    feed.refresh().await.unwrap();
    let live = wire.drain();
    let changes = feed_into(&mut cache, &live);
    let mut kinds: Vec<&str> = changes
        .iter()
        .map(|c| match c {
            PeerHostFeedChange::Reset { .. } => "reset",
            PeerHostFeedChange::ChatUpsert { .. } => "chat.upsert",
            PeerHostFeedChange::ChatRemove { .. } => "chat.remove",
            PeerHostFeedChange::WorkspaceUpsert { .. } => "workspace.upsert",
            PeerHostFeedChange::WorkspaceRemove { .. } => "workspace.remove",
            PeerHostFeedChange::BotUpsert { .. } => "bot.upsert",
            PeerHostFeedChange::BotRemove { .. } => "bot.remove",
            PeerHostFeedChange::RunState { .. } => "run.state",
            PeerHostFeedChange::Stale { .. } => "stale",
        })
        .collect();
    kinds.sort();
    assert_eq!(kinds, vec!["chat.remove", "chat.upsert", "chat.upsert", "run.state", "workspace.remove"]);

    let view = cache.snapshot();
    assert_eq!(sorted_ids(&view.summaries), sorted_ids(&state.lock().unwrap().summaries));
    assert_eq!(
        view.summaries
            .iter()
            .find(|v| v.get("id").and_then(Value::as_str) == Some("chat-1"))
            .and_then(|v| v.get("title"))
            .and_then(Value::as_str),
        Some("Renamed")
    );
    assert_eq!(view.workspaces, vec![]);
    assert_eq!(
        view.runs,
        vec![PeerRunState {
            chat_id: "chat-1".to_owned(),
            run_id: "run-1".to_owned(),
            state: "working".to_owned(),
            unread: false,
            attention_summary: None,
        }]
    );
    assert_eq!(cache.run_for_chat("chat-3"), None);
    assert_eq!(cache.run_for_chat("chat-1").map(|r| r.run_id.as_str()), Some("run-1"));
    assert_eq!(cache.cursor().as_deref(), Some(format!("epoch_a:{}", feed.sequence()).as_str()));

    assert_eq!(feed_into(&mut cache, &live), vec![]);
    feed.close();
}

/// ts: an interrupted snapshot restarts whole and a same-epoch resync keeps known runs
#[tokio::test]
async fn an_interrupted_snapshot_restarts_whole_and_a_same_epoch_resync_keeps_known_runs() {
    let (feed, state) = make_host("epoch_a", initial_state(), Some(1), Some(1_024), None);
    let mut cache = PeerHostFeedCache::new("host-1");
    let first = subscribe(&feed, None, false).await;
    feed_into(&mut cache, &first.drain());
    feed.note_run(&run_summary("run-1", "chat-1", HostRunState::NeedsApproval), false);
    feed.refresh().await.unwrap();
    feed_into(&mut cache, &first.drain());
    assert_eq!(cache.run("run-1").map(|r| r.state.as_str()), Some("needs_approval"));

    for idx in [40, 41, 42] {
        state.lock().unwrap().summaries.push(summary(&format!("chat-{idx}"), 3_000 + idx, None));
        feed.invalidate();
        feed.refresh().await.unwrap();
    }
    let resumed = subscribe(&feed, cache.cursor().as_deref(), false).await;
    let frames = resumed.drain();
    assert!(frames.len() > 1);
    feed_into(&mut cache, &frames[..1]);
    cache.abandon_partial();
    let retry = subscribe(&feed, cache.cursor().as_deref(), false).await;
    let changes = feed_into(&mut cache, &retry.drain());
    assert!(matches!(changes.first(), Some(PeerHostFeedChange::Reset { .. })));
    assert_eq!(sorted_ids(&cache.snapshot().summaries), sorted_ids(&state.lock().unwrap().summaries));
    assert_eq!(
        cache.run("run-1").map(|r| r.state.as_str()),
        Some("needs_approval"),
        "runs survive a same-epoch resync"
    );
    feed.close();
}

/// ts: a restarted host (new epoch) replaces every row and forgets runs
#[tokio::test]
async fn a_restarted_host_new_epoch_replaces_every_row_and_forgets_runs() {
    let (before_feed, _) = make_host("epoch_a", initial_state(), None, None, None);
    let mut cache = PeerHostFeedCache::new("host-1");
    let w1 = subscribe(&before_feed, None, false).await;
    feed_into(&mut cache, &w1.drain());
    let wire = subscribe(&before_feed, None, false).await;
    before_feed.note_run(&run_summary("run-1", "chat-1", HostRunState::Working), false);
    before_feed.refresh().await.unwrap();
    feed_into(&mut cache, &wire.drain());
    assert_eq!(cache.snapshot().runs.len(), 1);
    before_feed.close();

    let mut after_state = initial_state();
    after_state.summaries = vec![summary("chat-only", 2_000, None)];
    let (after_feed, _) = make_host("epoch_b", after_state, None, None, None);
    let w2 = subscribe(&after_feed, cache.cursor().as_deref(), false).await;
    let changes = feed_into(&mut cache, &w2.drain());
    assert!(matches!(changes.first(), Some(PeerHostFeedChange::Reset { .. })));
    assert_eq!(cache.epoch.as_deref(), Some("epoch_b"));
    assert_eq!(sorted_ids(&cache.snapshot().summaries), vec!["chat-only"]);
    assert_eq!(cache.snapshot().runs, vec![]);
    after_feed.close();
}

/// ts: the cache keeps the newest 2,000 chats and evicts the least recently updated
#[tokio::test]
async fn the_cache_keeps_the_newest_2000_chats_and_evicts_the_least_recently_updated() {
    let many: Vec<Value> =
        (0..PEER_FEED_MAX_CHATS + 50).map(|i| summary(&format!("chat-{i}"), 10_000 + i as i64, None)).collect();
    let mut init = initial_state();
    init.summaries = many.clone();
    let (feed, state) = make_host("epoch_a", init, None, None, None);
    let wire = subscribe(&feed, None, false).await;

    let mut cache = PeerHostFeedCache::new("host-1");
    feed_into(&mut cache, &wire.drain());
    let kept = cache.snapshot().summaries;
    assert_eq!(kept.len(), PEER_FEED_MAX_CHATS);
    assert!(!kept.iter().any(|v| v.get("id").and_then(Value::as_str) == Some("chat-49")));
    assert!(kept.iter().any(|v| v.get("id").and_then(Value::as_str) == Some("chat-50")));

    feed.note_run(&run_summary("run-50", "chat-50", HostRunState::Done), false);
    feed.refresh().await.unwrap();
    feed_into(&mut cache, &wire.drain());
    assert_eq!(cache.run("run-50").map(|r| r.chat_id.as_str()), Some("chat-50"));

    {
        let mut cur = state.lock().unwrap();
        let mut next = many;
        next.push(summary("fresh", 99_999, None));
        cur.summaries = next;
    }
    feed.invalidate();
    feed.refresh().await.unwrap();
    let changes = feed_into(&mut cache, &wire.drain());
    let fresh_row =
        cache.snapshot().summaries.into_iter().find(|v| v.get("id").and_then(Value::as_str) == Some("fresh")).unwrap();
    assert_eq!(
        changes,
        vec![
            PeerHostFeedChange::ChatUpsert { row: fresh_row },
            PeerHostFeedChange::ChatRemove { id: "chat-50".to_owned() },
        ]
    );
    assert_eq!(cache.snapshot().summaries.len(), PEER_FEED_MAX_CHATS);
    assert_eq!(cache.snapshot().runs, vec![]);
    feed.close();
}

#[derive(Default)]
struct WindowMirror {
    summaries: HashMap<String, Value>,
    runs: HashMap<String, PeerRunState>,
}

impl WindowMirror {
    fn apply(&mut self, changes: &[PeerHostFeedChange]) {
        for change in changes {
            match change {
                PeerHostFeedChange::Reset { summaries, runs, .. } => {
                    self.summaries = summaries
                        .iter()
                        .filter_map(|v| v.get("id").and_then(Value::as_str).map(|id| (id.to_owned(), v.clone())))
                        .collect();
                    self.runs = runs.iter().map(|r| (r.run_id.clone(), r.clone())).collect();
                }
                PeerHostFeedChange::ChatUpsert { row } => {
                    if let Some(id) = row.get("id").and_then(Value::as_str) {
                        self.summaries.insert(id.to_owned(), row.clone());
                    }
                }
                PeerHostFeedChange::ChatRemove { id } => {
                    self.summaries.remove(id);
                    self.runs.retain(|_, r| r.chat_id != *id);
                }
                PeerHostFeedChange::RunState { run } => {
                    self.runs.insert(run.run_id.clone(), run.clone());
                }
                _ => {}
            }
        }
    }
}

/// ts: a window rebuilt from broadcast changes matches the cache when it drops runs of chats it never kept
#[tokio::test]
async fn a_window_rebuilt_from_broadcast_changes_matches_the_cache_when_it_drops_runs_of_chats_it_never_kept() {
    let many: Vec<Value> =
        (0..PEER_FEED_MAX_CHATS + 50).map(|i| summary(&format!("chat-{i}"), 10_000 + i as i64, None)).collect();
    let mut init = initial_state();
    init.summaries = many;
    let (feed, state) = make_host("epoch_a", init, None, None, None);
    let wire = subscribe(&feed, None, false).await;

    let mut cache = PeerHostFeedCache::new("host-1");
    let mut window = WindowMirror::default();

    async fn step(feed: &HostFeedService, wire: &Wire, cache: &mut PeerHostFeedCache, window: &mut WindowMirror) {
        feed.refresh().await.unwrap();
        let changes = feed_into(cache, &wire.drain());
        window.apply(&changes);
        let view = cache.snapshot();
        let mut w_ids: Vec<String> = window.summaries.keys().cloned().collect();
        w_ids.sort();
        assert_eq!(w_ids, sorted_ids(&view.summaries));
        let mut w_runs: Vec<PeerRunState> = window.runs.values().cloned().collect();
        let mut c_runs = view.runs.clone();
        w_runs.sort_by(|a, b| a.run_id.cmp(&b.run_id));
        c_runs.sort_by(|a, b| a.run_id.cmp(&b.run_id));
        assert_eq!(w_runs, c_runs, "the window's runs match the cache's");
    }

    step(&feed, &wire, &mut cache, &mut window).await;
    feed.note_run(&run_summary("run-10", "chat-10", HostRunState::Working), false);
    feed.note_run(&run_summary("run-20", "chat-20", HostRunState::Working), false);
    step(&feed, &wire, &mut cache, &mut window).await;
    assert_eq!(cache.run("run-10").map(|r| r.chat_id.as_str()), Some("chat-10"));
    assert_eq!(cache.run("run-20").map(|r| r.chat_id.as_str()), Some("chat-20"));

    state.lock().unwrap().summaries.retain(|v| v.get("id").and_then(Value::as_str) != Some("chat-10"));
    feed.invalidate();
    step(&feed, &wire, &mut cache, &mut window).await;
    assert_eq!(cache.run("run-10"), None);

    {
        let mut cur = state.lock().unwrap();
        for item in &mut cur.summaries {
            if item.get("id").and_then(Value::as_str) == Some("chat-20") {
                *item = summary("chat-20", 10_020, Some("Renamed chat"));
            }
        }
    }
    feed.invalidate();
    step(&feed, &wire, &mut cache, &mut window).await;
    assert_eq!(cache.run("run-20"), None);
    assert_eq!(cache.snapshot().summaries.len(), PEER_FEED_MAX_CHATS);
    feed.close();
}

/// ts: future vocabulary is skipped in place and a different protocol version blocks
#[test]
fn future_vocabulary_is_skipped_in_place_and_a_different_protocol_version_blocks() {
    let mut cache = PeerHostFeedCache::new("host-1");
    cache
        .apply(
            &envelope(
                "epoch_a",
                0,
                "snapshot",
                json!({ "epoch": "epoch_a", "sequence": 0, "summaries": [], "workspaces": [], "bots": [] }),
                1,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        cache.apply(&envelope("epoch_a", 4, "chat.pinned", json!({ "id": "chat-1" }), 1).unwrap()).unwrap(),
        vec![]
    );
    assert_eq!(cache.cursor().as_deref(), Some("epoch_a:4"));

    let err = envelope("epoch_a", 5, "chat.upsert", json!({ "id": "x" }), 2).unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::UnsupportedProtocol);

    let err =
        cache.apply(&envelope("epoch_a", 6, "chat.upsert", json!({ "id": "../escape" }), 1).unwrap()).unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::InvalidResponse);

    let sse = parse_peer_sse_frame(r#"data: {"protocolVersion":1,"authorization":"x"}"#).unwrap();
    assert!(parse_peer_stream_envelope(&sse, "host feed").is_err());
}

/// ts: a waiting run keeps the ask its host sent, and a malformed ask is dropped rather than refusing the frame
#[tokio::test]
async fn a_waiting_run_keeps_the_ask_its_host_sent_and_a_malformed_ask_is_dropped_rather_than_refusing_the_frame() {
    let (feed, _) = make_host(
        "epoch_a",
        initial_state(),
        None,
        None,
        Some(Arc::new(|run_id: &str| (run_id == "run-ask").then(|| "Allow writing to notes.md".to_owned()))),
    );
    let wire = subscribe(&feed, None, true).await;
    let mut cache = PeerHostFeedCache::new("host-1");
    feed_into(&mut cache, &wire.drain());
    feed.note_run(&run_summary("run-ask", "chat-1", HostRunState::NeedsApproval), false);
    feed.note_run(&run_summary("run-busy", "chat-2", HostRunState::Working), false);
    feed.refresh().await.unwrap();
    feed_into(&mut cache, &wire.drain());
    assert_eq!(cache.run("run-ask").and_then(|r| r.attention_summary.as_deref()), Some("Allow writing to notes.md"));
    assert_eq!(cache.run("run-busy").and_then(|r| r.attention_summary.as_deref()), None);
    feed.close();

    let mut cache2 = PeerHostFeedCache::new("host-1");
    cache2
        .apply(
            &envelope(
                "epoch_b",
                0,
                "snapshot",
                json!({ "epoch": "epoch_b", "sequence": 0, "summaries": [], "workspaces": [], "bots": [] }),
                1,
            )
            .unwrap(),
        )
        .unwrap();
    cache2
        .apply(
            &envelope(
                "epoch_b",
                1,
                "run.state",
                json!({
                    "chatId": "chat-1",
                    "state": "needs_input",
                    "unread": false,
                    "runId": "run-odd",
                    "attentionSummary": { "text": "x" }
                }),
                1,
            )
            .unwrap(),
        )
        .unwrap();
    let long_ask = format!("Pick\n{}", "y".repeat(500));
    cache2
        .apply(
            &envelope(
                "epoch_b",
                2,
                "run.state",
                json!({
                    "chatId": "chat-1",
                    "state": "needs_input",
                    "unread": false,
                    "runId": "run-long",
                    "attentionSummary": long_ask
                }),
                1,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(cache2.run("run-odd").map(|r| r.state.as_str()), Some("needs_input"));
    assert_eq!(cache2.run("run-odd").and_then(|r| r.attention_summary.as_deref()), None);
    let long = cache2.run("run-long").and_then(|r| r.attention_summary.as_deref()).unwrap_or("");
    assert!(long.chars().count() <= 200 && long.starts_with("Pick y"), "a long ask is clipped to one line: {long:?}");
}
