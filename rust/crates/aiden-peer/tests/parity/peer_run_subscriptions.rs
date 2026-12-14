//! port-of: main/services/peer-run-subscriptions.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_peer::hosts::remote_stream_translator::{
    RemoteRunStatus, apply_remote_run_subscription, initial_remote_run_view,
};
use aiden_peer::run_subscriptions::{
    PEER_LIVE_RUNS_PER_HOST, PEER_LIVE_STREAMS_TOTAL, PEER_RUN_BUFFER_EVENTS, PEER_RUN_EVICT_MS, PeerRunStream,
    PeerRunSubscriptions, PeerRunTimers, peer_run_target,
};
use aiden_peer::types::{PeerRunEvent, PeerRunTarget};

struct SubTimers {
    now: Mutex<u64>,
    next_id: Mutex<u64>,
    pending: Mutex<Vec<(u64, u64, Box<dyn FnOnce() + Send + 'static>)>>,
}

impl SubTimers {
    fn new() -> Self {
        Self { now: Mutex::new(0), next_id: Mutex::new(1), pending: Mutex::new(Vec::new()) }
    }
    fn len(&self) -> usize {
        self.pending.lock().unwrap().len()
    }
    fn advance(&self, ms: u64) {
        let target = {
            let mut n = self.now.lock().unwrap();
            *n += ms;
            *n
        };
        loop {
            let due = {
                let mut list = self.pending.lock().unwrap();
                let pos = list
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, at, _))| *at <= target)
                    .min_by_key(|(_, (_, at, _))| *at)
                    .map(|(i, _)| i);
                pos.map(|i| list.remove(i))
            };
            let Some((_, _, cb)) = due else { break };
            cb();
        }
    }
}

impl PeerRunTimers for SubTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64 {
        let id = {
            let mut n = self.next_id.lock().unwrap();
            let id = *n;
            *n += 1;
            id
        };
        let at = *self.now.lock().unwrap() + ms;
        self.pending.lock().unwrap().push((id, at, callback));
        id
    }
    fn clear(&self, handle: u64) {
        self.pending.lock().unwrap().retain(|(id, _, _)| *id != handle);
    }
}

fn setup(feeds: usize) -> (Arc<SubTimers>, Arc<Mutex<Vec<String>>>, PeerRunSubscriptions) {
    let timers = Arc::new(SubTimers::new());
    let dropped = Arc::new(Mutex::new(Vec::<String>::new()));
    let dropped_c = Arc::clone(&dropped);
    let subs = PeerRunSubscriptions::new(
        timers.clone(),
        Arc::new(move |stream| {
            let s = stream.lock().unwrap();
            dropped_c.lock().unwrap().push(format!("{}/{}", s.host_id, s.key));
        }),
        Arc::new(move || feeds),
        None,
    );
    (timers, dropped, subs)
}

fn event(run_id: &str, sequence: u64, kind: &str, extra: Value) -> PeerRunEvent {
    let mut payload = json!({ "chatId": "chat-1" });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos((sequence as i128) * 1_000_000).unwrap();
    PeerRunEvent {
        protocol_version: 1,
        stream_id: run_id.to_owned(),
        sequence,
        timestamp: dt.format(&time::format_description::well_known::Rfc3339).unwrap(),
        event_type: kind.to_owned(),
        terminal: kind == "run.ended" || kind == "done",
        payload: payload.as_object().cloned().unwrap_or_default(),
    }
}

fn approval_payload() -> Value {
    json!({
        "approvalId": "ap-1",
        "summary": "Run the release script",
        "toolCallId": "call-1",
        "toolName": "run_shell",
    })
}

fn question_payload() -> Value {
    json!({
        "promptId": "q-1",
        "toolCallId": "call-2",
        "questions": [{
            "question": "Which branch should I tag?",
            "header": "Branch",
            "multiSelect": false,
            "options": [
                { "label": "main", "description": "The default branch" },
                { "label": "release", "description": "The release branch" },
            ],
        }],
    })
}

fn overflowed(head: Vec<PeerRunEvent>, tail: Vec<PeerRunEvent>) -> PeerRunStream {
    let mut stream =
        PeerRunStream::new("host-a".into(), "run:run-1".into(), PeerRunTarget::Run { run_id: "run-1".into() }, 0);
    let mut seq = 0u64;
    let mut next = || {
        seq += 1;
        seq
    };
    stream.accept(event("run-1", next(), "run.started", json!({ "runId": "run-1" })));
    for mut item in head {
        item.sequence = next();
        stream.accept(item);
    }
    for _ in 0..(PEER_RUN_BUFFER_EVENTS + 50) {
        stream.accept(event("run-1", next(), "message.delta", json!({ "text": "x" })));
    }
    for mut item in tail {
        item.sequence = next();
        stream.accept(item);
    }
    stream
}

/// ts: windows share one stream that closes five minutes after its last viewer leaves
#[test]
fn windows_share_one_stream_that_closes_five_minutes_after_its_last_viewer_leaves() {
    let (timers, dropped, subs) = setup(0);
    let first = subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-1".into() }, "window-1", 0).unwrap();
    let second = subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-1".into() }, "window-2", 0).unwrap();
    assert!(first.created);
    assert!(!second.created);
    assert!(Arc::ptr_eq(&first.stream, &second.stream));
    assert_ne!(first.subscription_id, second.subscription_id);

    assert!(subs.release(&first.subscription_id, "window-1"));
    assert_eq!(timers.len(), 0);
    assert!(subs.release(&second.subscription_id, "window-2"));
    timers.advance(PEER_RUN_EVICT_MS - 1);
    assert_eq!(subs.size(), 1);

    let returning = subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-1".into() }, "window-1", 0).unwrap();
    assert!(!returning.created);
    timers.advance(PEER_RUN_EVICT_MS * 2);
    assert!(dropped.lock().unwrap().is_empty());

    subs.release(&returning.subscription_id, "window-1");
    timers.advance(PEER_RUN_EVICT_MS);
    assert_eq!(*dropped.lock().unwrap(), vec!["host-a/run:run-1"]);
    assert_eq!(subs.size(), 0);

    let other = subs.acquire("host-b", PeerRunTarget::Run { run_id: "run-1".into() }, "window-1", 0).unwrap();
    assert!(other.created);
}

/// ts: only the owning document releases a subscription and a closed document releases all of its own
#[test]
fn only_the_owning_document_releases_a_subscription_and_a_closed_document_releases_all_of_its_own() {
    let (timers, dropped, subs) = setup(0);
    let mine = subs.acquire("host-a", PeerRunTarget::Chat { chat_id: "chat-1".into() }, "window-1", 0).unwrap();
    let also = subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-9".into() }, "window-1", 0).unwrap();
    let theirs = subs.acquire("host-a", PeerRunTarget::Chat { chat_id: "chat-1".into() }, "window-2", 0).unwrap();
    assert!(!subs.release(&mine.subscription_id, "window-2"));
    assert!(!subs.release("not-a-subscription", "window-1"));

    subs.release_owner("window-1");
    timers.advance(PEER_RUN_EVICT_MS);
    assert_eq!(*dropped.lock().unwrap(), vec!["host-a/run:run-9"]);
    assert!(!subs.release(&also.subscription_id, "window-1"));
    assert!(subs.release(&theirs.subscription_id, "window-2"));
}

/// ts: live streams are capped per host and overall, closing idle streams before refusing
#[test]
fn live_streams_are_capped_per_host_and_overall_closing_idle_streams_before_refusing() {
    let (_, dropped, subs) = setup(3);
    let held: Vec<_> = (0..PEER_LIVE_RUNS_PER_HOST)
        .map(|i| subs.acquire("host-a", PeerRunTarget::Run { run_id: format!("run-{i}") }, "window-1", 0).unwrap())
        .collect();
    assert!(subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-extra".into() }, "window-1", 0).is_err());

    subs.acquire("host-b", PeerRunTarget::Run { run_id: "run-0".into() }, "window-1", 0).unwrap();
    subs.release(&held[4].subscription_id, "window-1");
    subs.acquire("host-a", PeerRunTarget::Run { run_id: "run-extra".into() }, "window-1", 0).unwrap();
    assert_eq!(*dropped.lock().unwrap(), vec!["host-a/run:run-4"]);
    assert_eq!(subs.for_host("host-a").len(), PEER_LIVE_RUNS_PER_HOST);

    let mut opened = subs.size();
    for host_id in ["host-c", "host-d", "host-e"] {
        for i in 0..PEER_LIVE_RUNS_PER_HOST {
            if opened + 3 >= PEER_LIVE_STREAMS_TOTAL {
                break;
            }
            subs.acquire(host_id, PeerRunTarget::Run { run_id: format!("run-{i}") }, "window-1", 0).unwrap();
            opened += 1;
        }
    }
    assert_eq!(subs.size() + 3, PEER_LIVE_STREAMS_TOTAL);
    assert!(subs.acquire("host-f", PeerRunTarget::Run { run_id: "run-0".into() }, "window-1", 0).is_err());
}

/// ts: reconnect replays are deduplicated while run.ended is delivered once at its repeated sequence
#[test]
fn reconnect_replays_are_deduplicated_while_run_ended_is_delivered_once_at_its_repeated_sequence() {
    let mut stream =
        PeerRunStream::new("host-a".into(), "run:run-1".into(), PeerRunTarget::Run { run_id: "run-1".into() }, 0);
    let accepted: Vec<bool> =
        [1, 2, 3, 2, 3, 4].into_iter().map(|s| stream.accept(event("run-1", s, "message.delta", json!({})))).collect();
    assert_eq!(accepted, vec![true, true, true, false, false, true]);
    assert!(stream.accept(event("run-1", 5, "run.completed", json!({}))));
    assert!(stream.accept(event("run-1", 5, "run.ended", json!({}))));
    assert!(!stream.accept(event("run-1", 5, "run.ended", json!({}))));
    assert!(!stream.accept(event("other-run", 6, "message.delta", json!({}))));
    assert!(stream.ended);

    let late = stream.view("sub".into(), 5);
    assert_eq!(late.events.iter().map(|e| e.event_type.as_str()).collect::<Vec<_>>(), vec!["run.ended"]);
    assert_eq!(stream.view("sub".into(), 2).events.iter().map(|e| e.sequence).collect::<Vec<_>>(), vec![3, 4, 5, 5]);
    assert!(!stream.view("sub".into(), 0).truncated);
}

/// ts: a chat target adopts its run without discarding the caller's cursor and restarts on a newer run
#[test]
fn a_chat_target_adopts_its_run_without_discarding_the_callers_cursor_and_restarts_on_a_newer_run() {
    let target = peer_run_target(&json!({ "chatId": "chat-1" })).unwrap();
    let mut stream = PeerRunStream::new("host-a".into(), "chat:chat-1".into(), target, 7);
    assert!(stream.run_id.is_none());
    assert!(!stream.accept(event("run-1", 7, "message.delta", json!({}))));
    assert_eq!(stream.run_id.as_deref(), Some("run-1"));
    assert!(stream.accept(event("run-1", 8, "message.delta", json!({}))));
    assert_eq!(stream.view("sub".into(), 7).events.iter().map(|e| e.sequence).collect::<Vec<_>>(), vec![8]);

    stream.switch_run("run-2");
    assert_eq!(stream.cursor, 0);
    assert!(!stream.accept(event("run-1", 9, "message.delta", json!({}))));
    assert!(stream.accept(event("run-2", 1, "message.delta", json!({}))));
    let v = stream.view("sub".into(), 0);
    let seen: Vec<_> = v.events.iter().map(|e| (e.stream_id.as_str(), e.sequence)).collect();
    assert_eq!(seen, vec![("run-2", 1)]);
}

/// ts: a gap snapshot or a full buffer tells viewers behind it that history was truncated
#[test]
fn a_gap_snapshot_or_a_full_buffer_tells_viewers_behind_it_that_history_was_truncated() {
    let mut stream =
        PeerRunStream::new("host-a".into(), "run:run-1".into(), PeerRunTarget::Run { run_id: "run-1".into() }, 0);
    stream.accept(event("run-1", 1, "message.delta", json!({})));
    stream.accept(event("run-1", 2, "message.delta", json!({})));
    assert!(stream.accept(event("run-1", 40, "snapshot", json!({ "reason": "gap", "nextSequence": 41 }))));
    let behind = stream.view("sub".into(), 2);
    assert!(behind.truncated);
    assert_eq!(behind.events.iter().map(|e| e.event_type.as_str()).collect::<Vec<_>>(), vec!["snapshot"]);
    assert!(!stream.view("sub".into(), 39).truncated);

    for seq in 41..=(41 + PEER_RUN_BUFFER_EVENTS as u64) {
        stream.accept(event("run-1", seq, "message.delta", json!({})));
    }
    let recent = stream.view("sub".into(), 39);
    assert!(recent.truncated);
    assert_eq!(recent.events.len(), PEER_RUN_BUFFER_EVENTS + 1);
    assert_eq!(recent.events[0].event_type, "snapshot");
    assert!(!stream.view("sub".into(), recent.events[1].sequence - 1).truncated);
}

/// ts: a viewer joining after the buffer dropped an approval or question still sees it pending
#[test]
fn a_viewer_joining_after_the_buffer_dropped_an_approval_or_question_still_sees_it_pending() {
    let stream = overflowed(
        vec![
            event("run-1", 0, "approval_required", approval_payload()),
            event("run-1", 0, "question_required", question_payload()),
        ],
        Vec::new(),
    );
    let sub = stream.view("late".into(), 0);
    let step = apply_remote_run_subscription(&initial_remote_run_view(None, Some("chat-1".into())), &sub);
    assert!(sub.truncated);
    assert!(sub.events.len() <= PEER_RUN_BUFFER_EVENTS + 1);
    assert_eq!(step.view.approvals.iter().map(|a| a.approval_id.as_str()).collect::<Vec<_>>(), vec!["ap-1"]);
    assert_eq!(step.view.questions.iter().map(|q| q.prompt_id.as_str()).collect::<Vec<_>>(), vec!["q-1"]);
    assert_eq!(step.view.status, RemoteRunStatus::Running);
    assert!(step.refetch);
}

/// ts: a dropped prompt that was later resolved, or a run that settled, leaves nothing pending
#[test]
fn a_dropped_prompt_that_was_later_resolved_or_a_run_that_settled_leaves_nothing_pending() {
    let s1 = overflowed(
        vec![
            event("run-1", 0, "approval_required", approval_payload()),
            event("run-1", 0, "question_required", question_payload()),
            event("run-1", 0, "approval_resolved", json!({ "approvalId": "ap-1" })),
        ],
        Vec::new(),
    );
    let v1 = apply_remote_run_subscription(
        &initial_remote_run_view(None, Some("chat-1".into())),
        &s1.view("late".into(), 0),
    );
    assert!(v1.view.approvals.is_empty());
    assert_eq!(v1.view.questions.iter().map(|q| q.prompt_id.as_str()).collect::<Vec<_>>(), vec!["q-1"]);

    let s2 = overflowed(
        vec![event("run-1", 0, "question_required", question_payload())],
        vec![event("run-1", 0, "question_resolved", json!({ "promptId": "q-1" }))],
    );
    let v2 = apply_remote_run_subscription(
        &initial_remote_run_view(None, Some("chat-1".into())),
        &s2.view("late".into(), 0),
    );
    assert!(v2.view.questions.is_empty());

    let s3 = overflowed(
        vec![event("run-1", 0, "approval_required", approval_payload())],
        vec![
            event("run-1", 0, "done", json!({ "messageId": "m-1" })),
            event("run-1", 0, "run.ended", json!({ "state": "done" })),
        ],
    );
    let v3 = apply_remote_run_subscription(
        &initial_remote_run_view(None, Some("chat-1".into())),
        &s3.view("late".into(), 0),
    );
    assert!(v3.view.approvals.is_empty());
    assert!(v3.view.ended);
}

/// ts: a viewer that saw a prompt before resubscribing drops it once the resolution was evicted
#[test]
fn a_viewer_that_saw_a_prompt_before_resubscribing_drops_it_once_the_resolution_was_evicted() {
    let mut stream =
        PeerRunStream::new("host-a".into(), "run:run-1".into(), PeerRunTarget::Run { run_id: "run-1".into() }, 0);
    stream.accept(event("run-1", 1, "run.started", json!({ "runId": "run-1" })));
    stream.accept(event("run-1", 2, "approval_required", approval_payload()));
    let before = apply_remote_run_subscription(
        &initial_remote_run_view(None, Some("chat-1".into())),
        &stream.view("sub".into(), 0),
    )
    .view;
    assert_eq!(before.approvals.iter().map(|a| a.approval_id.as_str()).collect::<Vec<_>>(), vec!["ap-1"]);

    stream.accept(event("run-1", 3, "approval_resolved", json!({ "approvalId": "ap-1" })));
    for seq in 4..(4 + PEER_RUN_BUFFER_EVENTS as u64 + 10) {
        stream.accept(event("run-1", seq, "message.delta", json!({ "text": "x" })));
    }
    let after = apply_remote_run_subscription(&before, &stream.view("sub".into(), 2)).view;
    assert!(after.approvals.is_empty());
    assert_eq!(after.status, RemoteRunStatus::Running);
}

/// ts: renderer run targets name exactly one valid chat or run id
#[test]
fn renderer_run_targets_name_exactly_one_valid_chat_or_run_id() {
    assert_eq!(peer_run_target(&json!({ "runId": "run-1" })).unwrap(), PeerRunTarget::Run { run_id: "run-1".into() });
    for bad in [
        Value::Null,
        json!([]),
        json!({}),
        json!({ "runId": "run-1", "chatId": "chat-1" }),
        json!({ "runId": "../x" }),
        json!({ "chatId": 4 }),
        json!({ "hostId": "h" }),
    ] {
        let err = peer_run_target(&bad).unwrap_err();
        assert!(err.contains("Invalid run target"), "got {err}");
    }
}
