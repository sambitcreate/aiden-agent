//! port-of: renderer/lib/hosts/peer-host-feed-state.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::peer_host_feed_state::{
    FeedApplyOutcome, PEER_FEED_BATCH_MAX_MESSAGES, PeerHostFeedBatchTarget, PeerHostFeedBatcher, PeerHostStatusSync,
    apply_peer_host_feed_message, merge_peer_host_statuses, replay_peer_host_feed_messages,
};
use aiden_peer::hosts::sidebar_remote_groups::sidebar_hosts;
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerFeedState, PeerHostFeedChange, PeerHostFeedMessage,
    PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerRunState, PeerSupervisorState,
};

fn base() -> PeerHostFeedSnapshot {
    PeerHostFeedSnapshot {
        host_id: "studio".to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 4,
        stale: false,
        summaries: vec![json!({ "id": "a", "title": "A" }), json!({ "id": "b", "title": "B" })],
        workspaces: vec![json!({ "id": "w", "name": "W" })],
        bots: Vec::new(),
        runs: vec![PeerRunState {
            chat_id: "a".to_owned(),
            run_id: "r1".to_owned(),
            state: "working".to_owned(),
            unread: false,
            attention_summary: None,
        }],
    }
}

fn msg(sequence: u64, change: PeerHostFeedChange, epoch: Option<&str>) -> PeerHostFeedMessage {
    PeerHostFeedMessage { host_id: "studio".to_owned(), epoch: epoch.map(str::to_owned), sequence, change }
}

fn unwrap_snap(outcome: FeedApplyOutcome) -> PeerHostFeedSnapshot {
    match outcome {
        FeedApplyOutcome::Snapshot(s) => s,
        FeedApplyOutcome::Resync => panic!("expected Snapshot, got Resync"),
    }
}

/// ts: row changes upsert in place, append new rows, and remove by id
#[test]
fn row_changes_upsert_in_place_append_new_rows_and_remove_by_id() {
    let b = base();
    let updated = unwrap_snap(replay_peer_host_feed_messages(
        &b,
        &[
            msg(5, PeerHostFeedChange::ChatUpsert { row: json!({ "id": "a", "title": "A renamed" }) }, Some("e1")),
            msg(6, PeerHostFeedChange::ChatUpsert { row: json!({ "id": "c", "title": "C" }) }, Some("e1")),
            msg(7, PeerHostFeedChange::ChatRemove { id: "b".to_owned() }, Some("e1")),
            msg(8, PeerHostFeedChange::WorkspaceUpsert { row: json!({ "id": "w2", "name": "W2" }) }, Some("e1")),
            msg(9, PeerHostFeedChange::BotUpsert { row: json!({ "id": "bot", "name": "Bot" }) }, Some("e1")),
        ],
    ));
    assert_eq!(updated.summaries, vec![json!({ "id": "a", "title": "A renamed" }), json!({ "id": "c", "title": "C" })]);
    let ws_ids: Vec<_> =
        updated.workspaces.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(ws_ids, vec!["w", "w2"]);
    let bot_ids: Vec<_> = updated.bots.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(bot_ids, vec!["bot"]);
    assert_eq!(updated.sequence, 9);
    assert_eq!(b.summaries.len(), 2);
    assert_eq!(b.sequence, 4);
}

/// ts: a run update moves that run to the newest position, as main keeps it
#[test]
fn a_run_update_moves_that_run_to_the_newest_position_as_main_keeps_it() {
    let with_runs = unwrap_snap(replay_peer_host_feed_messages(
        &base(),
        &[
            msg(
                5,
                PeerHostFeedChange::RunState {
                    run: PeerRunState {
                        chat_id: "b".to_owned(),
                        run_id: "r2".to_owned(),
                        state: "working".to_owned(),
                        unread: false,
                        attention_summary: None,
                    },
                },
                Some("e1"),
            ),
            msg(
                6,
                PeerHostFeedChange::RunState {
                    run: PeerRunState {
                        chat_id: "a".to_owned(),
                        run_id: "r1".to_owned(),
                        state: "done".to_owned(),
                        unread: true,
                        attention_summary: None,
                    },
                },
                Some("e1"),
            ),
        ],
    ));
    let pairs: Vec<_> = with_runs.runs.iter().map(|r| (r.run_id.as_str(), r.state.as_str())).collect();
    assert_eq!(pairs, vec![("r2", "working"), ("r1", "done")]);
}

/// ts: a removed chat takes its run states with it, so a chat re-added later starts idle
#[test]
fn a_removed_chat_takes_its_run_states_with_it_so_a_chat_re_added_later_starts_idle() {
    let with_runs = unwrap_snap(replay_peer_host_feed_messages(
        &base(),
        &[
            msg(
                5,
                PeerHostFeedChange::RunState {
                    run: PeerRunState {
                        chat_id: "b".to_owned(),
                        run_id: "r2".to_owned(),
                        state: "needs_approval".to_owned(),
                        unread: false,
                        attention_summary: None,
                    },
                },
                Some("e1"),
            ),
            msg(6, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e1")),
        ],
    ));
    assert_eq!(with_runs.runs.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["r2"]);

    let readded = unwrap_snap(apply_peer_host_feed_message(
        &with_runs,
        &msg(7, PeerHostFeedChange::ChatUpsert { row: json!({ "id": "a", "title": "A" }) }, Some("e1")),
    ));
    assert!(readded.runs.iter().all(|r| r.chat_id != "a"));
}

/// ts: a paired upsert and remove sharing a sequence both apply, and older messages are skipped
#[test]
fn a_paired_upsert_and_remove_sharing_a_sequence_both_apply_and_older_messages_are_skipped() {
    let b = base();
    let moved = unwrap_snap(replay_peer_host_feed_messages(
        &b,
        &[
            msg(5, PeerHostFeedChange::ChatUpsert { row: json!({ "id": "a2", "title": "A" }) }, Some("e1")),
            msg(5, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e1")),
        ],
    ));
    let ids: Vec<_> = moved.summaries.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(ids, vec!["b", "a2"]);
    assert_eq!(
        unwrap_snap(apply_peer_host_feed_message(
            &b,
            &msg(3, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e1"))
        )),
        b
    );
}

/// ts: an epoch the snapshot never saw asks for a fresh read; a reset replaces everything
#[test]
fn an_epoch_the_snapshot_never_saw_asks_for_a_fresh_read_a_reset_replaces_everything() {
    let b = base();
    assert_eq!(
        apply_peer_host_feed_message(&b, &msg(5, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e2"))),
        FeedApplyOutcome::Resync
    );
    assert_eq!(
        replay_peer_host_feed_messages(
            &b,
            &[
                msg(5, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e1")),
                msg(1, PeerHostFeedChange::ChatRemove { id: "b".to_owned() }, Some("e2")),
            ]
        ),
        FeedApplyOutcome::Resync
    );
    let mut stale = b.clone();
    stale.stale = true;
    let reset = unwrap_snap(apply_peer_host_feed_message(
        &stale,
        &msg(
            1,
            PeerHostFeedChange::Reset {
                summaries: vec![json!({ "id": "z" })],
                workspaces: Vec::new(),
                bots: Vec::new(),
                runs: Vec::new(),
            },
            Some("e2"),
        ),
    ));
    assert_eq!(reset.epoch.as_deref(), Some("e2"));
    assert_eq!(reset.sequence, 1);
    assert_eq!(reset.summaries, vec![json!({ "id": "z" })]);
    assert!(reset.workspaces.is_empty());
    assert!(reset.stale);
    let after = unwrap_snap(apply_peer_host_feed_message(
        &reset,
        &msg(2, PeerHostFeedChange::ChatUpsert { row: json!({ "id": "y" }) }, Some("e2")),
    ));
    let ids: Vec<_> = after.summaries.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(ids, vec!["z", "y"]);
}

/// ts: stale flips keep rows and sequence, and another host's message changes nothing
#[test]
fn stale_flips_keep_rows_and_sequence_and_another_hosts_message_changes_nothing() {
    let b = base();
    let stale =
        unwrap_snap(apply_peer_host_feed_message(&b, &msg(4, PeerHostFeedChange::Stale { stale: true }, Some("e1"))));
    assert!(stale.stale);
    assert_eq!(stale.summaries, b.summaries);
    assert_eq!(stale.sequence, 4);
    assert_eq!(
        unwrap_snap(apply_peer_host_feed_message(&b, &msg(4, PeerHostFeedChange::Stale { stale: false }, Some("e1")))),
        b
    );
    let mut other = msg(9, PeerHostFeedChange::ChatRemove { id: "a".to_owned() }, Some("e1"));
    other.host_id = "laptop".to_owned();
    assert_eq!(unwrap_snap(apply_peer_host_feed_message(&b, &other)), b);
}

fn status(host_id: &str, generation: u64, connected: bool) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation,
        state: if connected {
            PeerSupervisorState::Connected { since: 1 }
        } else {
            PeerSupervisorState::Connecting { attempt: 1 }
        },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn blocked(host_id: &str, generation: u64) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation,
        state: PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

/// ts: host statuses only move forward by generation
#[test]
fn host_statuses_only_move_forward_by_generation() {
    let current = vec![status("studio", 5, true), status("laptop", 2, false)];
    let merged =
        merge_peer_host_statuses(Some(&current), &[status("studio", 4, false), status("laptop", 3, true)], false);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].generation, 5);
    assert!(matches!(merged[0].state, PeerSupervisorState::Connected { .. }));
    assert_eq!(merged[1].generation, 3);
    assert!(matches!(merged[1].state, PeerSupervisorState::Connected { .. }));

    assert_eq!(merge_peer_host_statuses(Some(&current), &[status("new", 1, false)], false).len(), 3);
    let complete = merge_peer_host_statuses(Some(&current), &[status("studio", 1, false)], true);
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].host_id, "studio");
    assert_eq!(complete[0].generation, 5);
    assert_eq!(merge_peer_host_statuses(None, &[status("studio", 1, false)], false).len(), 1);
}

fn host_views() -> Vec<PeerHostView> {
    vec![
        PeerHostView {
            id: "studio".to_owned(),
            name: "Studio".to_owned(),
            enabled: true,
            state: PeerConnectionState::Connected,
            features: Vec::new(),
            capabilities: Vec::new(),
            active_route_kind: None,
            routes: None,
            has_suppressed_routes: None,
        },
        PeerHostView {
            id: "laptop".to_owned(),
            name: "Laptop".to_owned(),
            enabled: true,
            state: PeerConnectionState::Connected,
            features: Vec::new(),
            capabilities: Vec::new(),
            active_route_kind: None,
            routes: None,
            has_suppressed_routes: None,
        },
    ]
}

/// ts: a host's broadcast before the first status read does not stand in for every host's status
#[tokio::test]
async fn a_hosts_broadcast_before_the_first_status_read_does_not_stand_in_for_every_hosts_status() {
    let sync = PeerHostStatusSync::new();
    let reads = std::sync::atomic::AtomicUsize::new(0);
    // Studio connects after the listener is installed but before the read starts.
    sync.receive(status("studio", 2, true));
    assert_eq!(sync.cached(), None, "a lone broadcast does not stand in for the full list");
    let merged = sync
        .read(|| async {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![status("studio", 1, false), blocked("laptop", 4)])
        })
        .await
        .unwrap();

    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    let avail: Vec<_> = sidebar_hosts(&host_views(), &merged).into_iter().map(|h| (h.id, h.availability)).collect();
    assert_eq!(
        avail,
        vec![("studio".to_owned(), HostAvailability::Online), ("laptop".to_owned(), HostAvailability::Blocked)]
    );
}

/// ts: a status reply that lands after a newer broadcast keeps the broadcast
#[tokio::test]
async fn a_status_reply_that_lands_after_a_newer_broadcast_keeps_the_broadcast() {
    let sync = Arc::new(PeerHostStatusSync::new());
    let availability = |statuses: &[PeerHostStatus]| -> Vec<(String, HostAvailability)> {
        sidebar_hosts(&host_views(), statuses).into_iter().map(|h| (h.id, h.availability)).collect()
    };

    // The supervisor connects and broadcasts while the first read is still waiting.
    let (reply, replied) = tokio::sync::oneshot::channel::<Vec<PeerHostStatus>>();
    let (started, read_started) = tokio::sync::oneshot::channel::<()>();
    let first = tokio::spawn({
        let sync = Arc::clone(&sync);
        async move {
            sync.read(|| async move {
                let _ignored = started.send(());
                Ok(replied.await.unwrap())
            })
            .await
        }
    });
    read_started.await.unwrap();
    sync.receive(status("studio", 2, true));
    reply.send(vec![status("studio", 1, false), blocked("laptop", 1)]).unwrap();
    first.await.unwrap().unwrap();
    assert_eq!(
        availability(&sync.cached().unwrap()),
        vec![("studio".to_owned(), HostAvailability::Online), ("laptop".to_owned(), HostAvailability::Blocked)]
    );

    // A later full read (after the host list changes) keeps a broadcast that beat its reply.
    let (reply, replied) = tokio::sync::oneshot::channel::<Vec<PeerHostStatus>>();
    let (started, read_started) = tokio::sync::oneshot::channel::<()>();
    let second = tokio::spawn({
        let sync = Arc::clone(&sync);
        async move {
            sync.read(|| async move {
                let _ignored = started.send(());
                Ok(replied.await.unwrap())
            })
            .await
        }
    });
    read_started.await.unwrap();
    sync.receive(status("laptop", 2, true));
    reply.send(vec![status("studio", 2, true), blocked("laptop", 1)]).unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(
        availability(&sync.cached().unwrap()),
        vec![("studio".to_owned(), HostAvailability::Online), ("laptop".to_owned(), HostAvailability::Online)]
    );
}

struct ManualFrames {
    pending: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
    requested: Mutex<usize>,
}

impl ManualFrames {
    fn new() -> Arc<Self> {
        Arc::new(Self { pending: Mutex::new(Vec::new()), requested: Mutex::new(0) })
    }
    fn scheduler(
        self: &Arc<Self>,
    ) -> Arc<dyn Fn(Box<dyn FnOnce() + Send + Sync>) -> Box<dyn FnOnce() + Send + Sync> + Send + Sync> {
        let me = Arc::clone(self);
        Arc::new(move |flush| {
            *me.requested.lock().unwrap() += 1;
            let idx = {
                let mut p = me.pending.lock().unwrap();
                p.push(flush);
                p.len() - 1
            };
            let me_cancel = Arc::clone(&me);
            Box::new(move || {
                let mut p = me_cancel.pending.lock().unwrap();
                if idx < p.len() {
                    let _ignored = p.remove(idx);
                }
            })
        })
    }
    fn frame(&self) {
        let tasks: Vec<_> = std::mem::take(&mut *self.pending.lock().unwrap());
        for t in tasks {
            t();
        }
    }
}

struct FakeFeedTarget {
    snapshots: Mutex<BTreeMap<String, Option<PeerHostFeedSnapshot>>>,
    writes: Mutex<Vec<String>>,
    resyncs: Mutex<Vec<String>>,
}

impl FakeFeedTarget {
    fn new(host_ids: &[&str]) -> Arc<Self> {
        let mut map = BTreeMap::new();
        for &h in host_ids {
            let mut snap = base();
            snap.host_id = h.to_owned();
            snap.summaries.clear();
            snap.runs.clear();
            snap.sequence = 0;
            map.insert(h.to_owned(), Some(snap));
        }
        Arc::new(Self { snapshots: Mutex::new(map), writes: Mutex::new(Vec::new()), resyncs: Mutex::new(Vec::new()) })
    }
}

impl PeerHostFeedBatchTarget for FakeFeedTarget {
    fn read(&self, host_id: &str) -> Option<PeerHostFeedSnapshot> {
        self.snapshots.lock().unwrap().get(host_id).cloned().flatten()
    }
    fn write(&self, host_id: &str, snapshot: PeerHostFeedSnapshot) {
        self.writes.lock().unwrap().push(host_id.to_owned());
        self.snapshots.lock().unwrap().insert(host_id.to_owned(), Some(snapshot));
    }
    fn resync(&self, host_id: &str) {
        self.resyncs.lock().unwrap().push(host_id.to_owned());
    }
}

/// ts: a burst from ${hostCount} host(s) waits for one frame and writes each host's rows once
#[test]
fn a_burst_from_host_count_hosts_waits_for_one_frame_and_writes_each_hosts_rows_once() {
    for host_count in [1usize, 5, 10] {
        let host_ids: Vec<String> = (0..host_count).map(|i| format!("host-{i}")).collect();
        let refs: Vec<&str> = host_ids.iter().map(String::as_str).collect();
        let frames = ManualFrames::new();
        let store = FakeFeedTarget::new(&refs);
        let batcher = PeerHostFeedBatcher::new(frames.scheduler(), store.clone());
        let per_host = 200u64;
        for seq in 1..=per_host {
            for hid in &host_ids {
                let change = if seq % 4 == 0 {
                    PeerHostFeedChange::ChatRemove { id: format!("chat-{}", seq - 1) }
                } else {
                    PeerHostFeedChange::ChatUpsert {
                        row: json!({ "id": format!("chat-{seq}"), "title": format!("{hid} {seq}") }),
                    }
                };
                batcher.push(PeerHostFeedMessage {
                    host_id: hid.clone(),
                    epoch: Some("e1".to_owned()),
                    sequence: seq,
                    change,
                });
            }
        }
        assert!(store.writes.lock().unwrap().is_empty());
        assert_eq!(*frames.requested.lock().unwrap(), 1);
        frames.frame();

        assert_eq!(store.writes.lock().unwrap().len(), host_count);
        assert!(store.resyncs.lock().unwrap().is_empty());
        for hid in &host_ids {
            let snap = store.snapshots.lock().unwrap().get(hid).cloned().flatten().unwrap();
            assert_eq!(snap.sequence, per_host);
            assert_eq!(snap.summaries.len(), (per_host / 2) as usize);
            assert!(
                snap.summaries.iter().all(|r| r
                    .get("title")
                    .and_then(aiden_json::Value::as_str)
                    .unwrap()
                    .starts_with(hid))
            );
            assert!(!snap.summaries.iter().any(|r| r.get("id").and_then(aiden_json::Value::as_str) == Some("chat-3")));
        }

        frames.frame();
        assert_eq!(store.writes.lock().unwrap().len(), host_count);
        batcher.push(PeerHostFeedMessage {
            host_id: host_ids[0].clone(),
            epoch: Some("e1".to_owned()),
            sequence: per_host + 1,
            change: PeerHostFeedChange::Stale { stale: true },
        });
        assert_eq!(*frames.requested.lock().unwrap(), 2);
        frames.frame();
        assert!(store.snapshots.lock().unwrap().get(&host_ids[0]).cloned().flatten().unwrap().stale);
    }
}

/// ts: an epoch gap asks once per host for a fresh read, unless a reset later in the frame catches up
#[test]
fn an_epoch_gap_asks_once_per_host_for_a_fresh_read_unless_a_reset_later_in_the_frame_catches_up() {
    let frames = ManualFrames::new();
    let store = FakeFeedTarget::new(&["gap", "recovered", "unloaded"]);
    store.snapshots.lock().unwrap().insert("unloaded".to_owned(), None);
    let batcher = PeerHostFeedBatcher::new(frames.scheduler(), store.clone());
    for hid in ["gap", "recovered", "unloaded"] {
        batcher.push(PeerHostFeedMessage {
            host_id: hid.to_owned(),
            epoch: Some("e9".to_owned()),
            sequence: 1,
            change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "x" }) },
        });
        batcher.push(PeerHostFeedMessage {
            host_id: hid.to_owned(),
            epoch: Some("e9".to_owned()),
            sequence: 2,
            change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "y" }) },
        });
    }
    batcher.push(PeerHostFeedMessage {
        host_id: "recovered".to_owned(),
        epoch: Some("e9".to_owned()),
        sequence: 3,
        change: PeerHostFeedChange::Reset {
            summaries: vec![json!({ "id": "fresh" })],
            workspaces: Vec::new(),
            bots: Vec::new(),
            runs: Vec::new(),
        },
    });
    batcher.push(PeerHostFeedMessage {
        host_id: "recovered".to_owned(),
        epoch: Some("e9".to_owned()),
        sequence: 4,
        change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "late" }) },
    });
    frames.frame();

    assert_eq!(*store.resyncs.lock().unwrap(), vec!["gap"]);
    assert_eq!(*store.writes.lock().unwrap(), vec!["recovered"]);
    let rec = store.snapshots.lock().unwrap().get("recovered").cloned().flatten().unwrap();
    let ids: Vec<_> = rec.summaries.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(ids, vec!["fresh", "late"]);
    assert!(store.snapshots.lock().unwrap().get("unloaded").cloned().flatten().is_none());
}

/// ts: a host that floods a window with no frames is held to one fresh read
#[test]
fn a_host_that_floods_a_window_with_no_frames_is_held_to_one_fresh_read() {
    let frames = ManualFrames::new();
    let store = FakeFeedTarget::new(&["busy", "quiet"]);
    let batcher = PeerHostFeedBatcher::new(frames.scheduler(), store.clone());
    for seq in 1..=(PEER_FEED_BATCH_MAX_MESSAGES as u64 * 4) {
        batcher.push(PeerHostFeedMessage {
            host_id: "busy".to_owned(),
            epoch: Some("e1".to_owned()),
            sequence: seq,
            change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": format!("c{seq}") }) },
        });
    }
    batcher.push(PeerHostFeedMessage {
        host_id: "quiet".to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 1,
        change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "q" }) },
    });
    frames.frame();

    assert_eq!(*store.resyncs.lock().unwrap(), vec!["busy"]);
    assert_eq!(*store.writes.lock().unwrap(), vec!["quiet"]);
    assert!(store.snapshots.lock().unwrap().get("busy").cloned().flatten().unwrap().summaries.is_empty());
}

/// ts: a scheduler that flushes at once still applies each message, and dispose drops what is held
#[test]
fn a_scheduler_that_flushes_at_once_still_applies_each_message_and_dispose_drops_what_is_held() {
    let store = FakeFeedTarget::new(&["now"]);
    let immediate = PeerHostFeedBatcher::new(
        Arc::new(|flush| {
            flush();
            Box::new(|| panic!("a finished flush is never cancelled"))
        }),
        store.clone(),
    );
    immediate.push(PeerHostFeedMessage {
        host_id: "now".to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 1,
        change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "a" }) },
    });
    immediate.push(PeerHostFeedMessage {
        host_id: "now".to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 2,
        change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "b" }) },
    });
    immediate.dispose();
    let snap_now = store.snapshots.lock().unwrap().get("now").cloned().flatten().unwrap();
    let ids: Vec<_> =
        snap_now.summaries.iter().filter_map(|r| r.get("id").and_then(aiden_json::Value::as_str)).collect();
    assert_eq!(ids, vec!["a", "b"]);

    let frames = ManualFrames::new();
    let later = FakeFeedTarget::new(&["held"]);
    let disposed = PeerHostFeedBatcher::new(frames.scheduler(), later.clone());
    disposed.push(PeerHostFeedMessage {
        host_id: "held".to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 1,
        change: PeerHostFeedChange::ChatUpsert { row: json!({ "id": "a" }) },
    });
    disposed.dispose();
    assert_eq!(frames.pending.lock().unwrap().len(), 0);
    frames.frame();
    assert!(later.writes.lock().unwrap().is_empty());
}
