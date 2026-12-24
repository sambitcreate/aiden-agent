//! port-of: main/services/aiden-remote-inbox-hints.test.ts
//!
//! The phone invalidation hint feed and its chat tracker (contract revision 74). The SSE headers
//! and heartbeat the first test also reads belong to the server pump, so
//! `aiden-remote-server`'s `seamless_sync/router.rs` checks them.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::error::HostError;
use aiden_remote_host::inbox_hints::{
    InboxHintChatSource, InboxHintChats, InboxHintCursor, InboxHintOptions, InboxHintService, InboxHintTarget,
    InboxHintTracker, can_receive_inbox_hint_domain,
};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::seamless_sync::{INBOX_HINT_DOMAINS, InboxHintDomain, InboxHintEvent, parse_inbox_hint_event};
use aiden_remote_proto::{Capability, ErrorCode};
use tokio::sync::Semaphore;

const READY: &str = "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n";

fn service(debounce_ms: u64, max_pending_frames: usize) -> Arc<InboxHintService> {
    Arc::new(InboxHintService::new(InboxHintOptions {
        debounce: Duration::from_millis(debounce_ms),
        max_pending_frames,
        ..InboxHintOptions::default()
    }))
}

struct Phone {
    cursor: InboxHintCursor,
    dropped: Arc<AtomicBool>,
}

impl Phone {
    /// Every frame ready to send.
    fn frames(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Pull::Frames(frames) = self.cursor.pull() {
            out.extend(frames);
        }
        out
    }

    fn events(&mut self) -> Vec<InboxHintEvent> {
        self.frames().iter().map(|frame| parse_frame(frame)).collect()
    }

    fn disconnected(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }
}

fn parse_frame(frame: &str) -> InboxHintEvent {
    let (head, data) = frame.strip_suffix("\n\n").unwrap().split_once("\ndata: ").unwrap();
    let event = parse_inbox_hint_event(&aiden_json::parse(data).unwrap()).unwrap();
    assert_eq!(head, format!("event: {}", event.event_type()));
    event
}

fn try_open(service: &Arc<InboxHintService>, id: &str, grants: &[Capability]) -> HostResult<Phone> {
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let cursor = service.open(id, grants, || Ok(()), Arc::new(move || flag.store(true, Ordering::SeqCst)))?;
    Ok(Phone { cursor, dropped })
}

fn open(service: &Arc<InboxHintService>, id: &str, grants: &[Capability]) -> Phone {
    try_open(service, id, grants).unwrap()
}

async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// ts: open immediately emits a ready frame, sets SSE headers, and sends heartbeats
#[tokio::test(start_paused = true)]
async fn open_immediately_emits_a_ready_frame() {
    let service = service(10, 32);
    let mut phone = open(&service, "phone-1", &[Capability::InboxEvents, Capability::ChatRead]);
    assert_eq!(phone.frames(), [READY]);
    assert_eq!(phone.cursor.pull(), Pull::Wait);
}

/// ts: notify debounces rapid domain updates into one canonical hint frame and filters strictly by capability
#[tokio::test(start_paused = true)]
async fn notify_coalesces_a_burst_into_one_canonical_hint_filtered_by_grants() {
    use Capability::{BotRead, ChatRead, RunsObserve, ScheduleRead, WorkspaceRead};
    use InboxHintDomain::{Bots, Chats, Models, RoutineFeed, Runs};
    let service = service(20, 32);
    let mut chat_only = open(&service, "chat-only", &[ChatRead]);
    let mut bot_only = open(&service, "bot-only", &[BotRead]);
    let mut run_observer = open(&service, "run-obs", &[ChatRead, RunsObserve]);
    let mut run_without_chat = open(&service, "run-no-chat", &[RunsObserve]);
    let mut full = open(&service, "full-phone", &[ChatRead, BotRead, WorkspaceRead, RunsObserve, ScheduleRead]);

    for domain in INBOX_HINT_DOMAINS.into_iter().rev() {
        service.notify(domain);
        service.notify(domain);
    }
    sleep(55).await;

    let heard = |domains: &[InboxHintDomain]| vec![InboxHintEvent::Ready, InboxHintEvent::Hint(domains.to_vec())];
    assert_eq!(chat_only.events(), heard(&[Chats, Models]));
    assert_eq!(bot_only.events(), heard(&[Bots, RoutineFeed]));
    assert_eq!(run_observer.events(), heard(&[Chats, Runs, Models]));
    assert_eq!(run_without_chat.events(), [InboxHintEvent::Ready], "runs also needs chat:read");
    assert_eq!(full.events(), heard(&INBOX_HINT_DOMAINS));
}

/// ts: canReceiveInboxHintDomain enforces every domain capability grant
#[test]
fn every_domain_needs_all_of_its_grants() {
    let expected: [(InboxHintDomain, &[Capability]); 8] = [
        (InboxHintDomain::Chats, &[Capability::ChatRead]),
        (InboxHintDomain::Bots, &[Capability::BotRead]),
        (InboxHintDomain::Workspaces, &[Capability::WorkspaceRead]),
        (InboxHintDomain::Runs, &[Capability::RunsObserve, Capability::ChatRead]),
        (InboxHintDomain::Models, &[Capability::ChatRead]),
        (InboxHintDomain::Schedules, &[Capability::ScheduleRead]),
        (InboxHintDomain::KeepAwake, &[Capability::ScheduleRead]),
        (InboxHintDomain::RoutineFeed, &[Capability::BotRead]),
    ];
    assert_eq!(expected.map(|(domain, _)| domain), INBOX_HINT_DOMAINS);
    for (domain, grants) in expected {
        assert!(!can_receive_inbox_hint_domain(&[], domain), "{domain:?}");
        assert!(can_receive_inbox_hint_domain(grants, domain), "{domain:?}");
        if grants.len() > 1 {
            for single in grants {
                assert!(!can_receive_inbox_hint_domain(&[*single], domain), "{domain:?} with only {single:?}");
            }
        }
    }
}

/// ts: revocation fence aborts before writing, revokeDevice drops open streams, and close rejects future opens
#[tokio::test(start_paused = true)]
async fn revocation_refuses_drops_and_close_rejects_future_opens() {
    let grants = [Capability::InboxEvents, Capability::ChatRead];
    let service = service(40, 32);
    let refused = service.open(
        "revoked-phone",
        &grants,
        || Err(HostError::service(ErrorCode::CredentialRevoked, "Revoked", 403)),
        Arc::new(|| {}),
    );
    assert_eq!(refused.err().and_then(|error| error.code()), Some(ErrorCode::CredentialRevoked));
    assert!(!service.has_subscribers_for(InboxHintDomain::Chats), "a refused stream is never registered");

    let mut live = open(&service, "phone-a", &grants);
    assert_eq!(live.frames(), [READY]);
    service.notify(InboxHintDomain::Chats);
    service.revoke_device("phone-a");
    assert!(live.disconnected());
    assert!(!service.has_subscribers_for(InboxHintDomain::Chats));
    assert!(!live.cursor.changed().await, "a waiting stream learns it was closed");
    sleep(60).await;
    assert_eq!(live.cursor.pull(), Pull::Abort, "the pending hint is never sent");

    // disconnect_all drops current connections but allows reconnecting.
    let transient = open(&service, "phone-b", &grants);
    service.disconnect_all();
    assert!(transient.disconnected());
    let mut reconnected = open(&service, "phone-b", &grants);
    assert_eq!(reconnected.frames(), [READY]);

    service.close();
    assert!(reconnected.disconnected());
    let refused = try_open(&service, "phone-c", &grants).err().unwrap().as_service_error();
    assert_eq!((refused.code, refused.status, refused.retryable), (ErrorCode::ServerInterrupted, 503, true));
}

/// ts: bounded pending queue drops a stalled subscriber without affecting healthy subscribers
#[tokio::test(start_paused = true)]
async fn a_stalled_phone_is_dropped_without_affecting_a_healthy_one() {
    let service = service(5, 2);
    let mut stalled = open(&service, "stalled-phone", &[Capability::ChatRead]);
    let mut healthy = open(&service, "healthy-phone", &[Capability::ChatRead]);
    assert_eq!(stalled.frames(), [READY]);
    assert_eq!(healthy.frames(), [READY]);
    let mut hints = 0;
    for _ in 0..3 {
        assert!(!stalled.disconnected());
        service.notify(InboxHintDomain::Chats);
        sleep(18).await;
        hints += healthy.frames().len();
    }
    assert!(stalled.disconnected(), "the third unread hint is over the bound");
    assert!(!healthy.disconnected());
    assert_eq!(hints, 3);
}

// rust-only: a phone that closes its stream stops counting as a subscriber, so the tracker stops
// reading chats for it.
#[tokio::test(start_paused = true)]
async fn dropping_a_stream_unsubscribes_it_and_subscribing_runs_the_listener() {
    let service = service(5, 2);
    let subscribed = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&subscribed);
    service.on_subscribe(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let first = open(&service, "phone", &[Capability::ChatRead]);
    let second = open(&service, "phone", &[Capability::ChatRead]);
    assert_eq!(subscribed.load(Ordering::SeqCst), 2);
    drop(first);
    assert!(service.has_subscribers_for(InboxHintDomain::Chats), "the device's other stream stays");
    drop(second);
    assert!(!service.has_subscribers_for(InboxHintDomain::Chats));
}

/// The hint service and the chat store the tracker sits between.
struct World {
    summaries: Mutex<Value>,
    bots: Mutex<HashSet<String>>,
    subscribed: AtomicBool,
    emitted: Mutex<Vec<InboxHintDomain>>,
    reads: AtomicUsize,
    /// Reads that must wait for [`World::release`] before answering, counted from the next one.
    held: AtomicBool,
    entered: Semaphore,
    gate: Semaphore,
    /// Whether a held read answers with the state from before it was held.
    snapshot_first: bool,
}

impl World {
    fn new(title: &str, snapshot_first: bool) -> Arc<Self> {
        let world = Arc::new(Self {
            summaries: Mutex::new(Value::Null),
            bots: Mutex::new(HashSet::from(["chat-bot-1".to_owned()])),
            subscribed: AtomicBool::new(true),
            emitted: Mutex::default(),
            reads: AtomicUsize::new(0),
            held: AtomicBool::new(false),
            entered: Semaphore::new(0),
            gate: Semaphore::new(0),
            snapshot_first,
        });
        world.retitle(title);
        world
    }

    fn tracker(self: &Arc<Self>, debounce_ms: u64) -> Arc<InboxHintTracker> {
        InboxHintTracker::new(
            Arc::clone(self) as Arc<dyn InboxHintTarget>,
            Arc::clone(self) as Arc<dyn InboxHintChatSource>,
            Duration::from_millis(debounce_ms),
            tokio::runtime::Handle::current(),
        )
    }

    fn retitle(&self, title: &str) {
        *self.summaries.lock().unwrap() = json!([{ "id": "chat-user-1", "title": title }]);
    }

    fn emitted(&self) -> Vec<InboxHintDomain> {
        self.emitted.lock().unwrap().clone()
    }

    fn state(&self) -> InboxHintChats {
        (self.summaries.lock().unwrap().as_array().unwrap().clone(), self.bots.lock().unwrap().clone())
    }

    fn hold_next_read(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    async fn read_entered(&self) {
        self.entered.acquire().await.unwrap().forget();
    }

    fn release(&self) {
        self.gate.add_permits(1);
    }
}

impl InboxHintTarget for World {
    fn notify(&self, domain: InboxHintDomain) {
        self.emitted.lock().unwrap().push(domain);
    }

    fn has_subscribers_for(&self, _domain: InboxHintDomain) -> bool {
        self.subscribed.load(Ordering::SeqCst)
    }
}

impl InboxHintChatSource for World {
    fn host_feed_chats(&self) -> BoxFut<'_, HostResult<InboxHintChats>> {
        Box::pin(async {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let before = self.state();
            if self.held.swap(false, Ordering::SeqCst) {
                self.entered.add_permits(1);
                self.gate.acquire().await.unwrap().forget();
            }
            Ok(if self.snapshot_first { before } else { self.state() })
        })
    }
}

/// ts: createAidenRemoteInboxHintTracker suppresses Bot-only chat and run changes while emitting non-Bot hints
#[tokio::test(start_paused = true)]
async fn the_tracker_suppresses_bot_only_changes_and_emits_visible_ones() {
    use InboxHintDomain::{Chats, Runs};
    let world = World::new("User Chat", false);
    let tracker = world.tracker(50);
    tracker.seed_baseline();
    tracker.settled().await;
    assert_eq!(world.emitted(), [], "seeding the baseline hints nothing");

    world.bots.lock().unwrap().insert("chat-bot-2".into());
    tracker.note_chats_changed();
    tracker.settled().await;
    assert_eq!(world.emitted(), [], "a Bot-only change never hints chats");

    world.retitle("Renamed User Chat");
    tracker.note_chats_changed();
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats]);

    for (chat_id, removed) in [("chat-bot-1", false), ("chat-assistant-hidden", false), ("chat-user-1", true)] {
        tracker.note_run_changed(chat_id, removed);
        tracker.settled().await;
    }
    assert_eq!(world.emitted(), [Chats], "Bot, hidden and evicted runs stay quiet");

    tracker.note_run_changed("chat-user-1", false);
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats, Runs]);

    // With nobody subscribed nothing is read or hinted.
    world.subscribed.store(false, Ordering::SeqCst);
    let reads = world.reads.load(Ordering::SeqCst);
    world.retitle("Changed While Idle");
    tracker.note_chats_changed();
    tracker.note_run_changed("chat-user-1", false);
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats, Runs]);
    assert_eq!(world.reads.load(Ordering::SeqCst), reads);
}

/// ts: createAidenRemoteInboxHintTracker coalesces bursts and bounds in-flight hostFeedChats reads
#[tokio::test(start_paused = true)]
async fn the_tracker_reads_once_per_burst_and_at_most_once_more_while_a_read_runs() {
    use InboxHintDomain::{Chats, Runs};
    let world = World::new("v1", true);
    let tracker = world.tracker(10);
    tracker.seed_baseline();
    tracker.settled().await;
    assert_eq!(world.reads.load(Ordering::SeqCst), 1);

    let burst = |chat_ids: &[&str]| {
        for _ in 0..4 {
            tracker.note_chats_changed();
        }
        for chat_id in chat_ids {
            tracker.note_run_changed(chat_id, false);
        }
    };
    world.hold_next_read();
    world.retitle("v2");
    burst(&["chat-bot-1", "chat-user-1", "chat-user-1"]);
    world.read_entered().await;
    assert_eq!(world.reads.load(Ordering::SeqCst), 2);

    world.retitle("v3");
    burst(&["chat-user-1", "chat-user-1"]);
    world.release();
    tracker.settled().await;
    assert_eq!(world.reads.load(Ordering::SeqCst), 3, "two bursts perform two reads after the baseline");
    assert_eq!(world.emitted(), [Chats, Runs, Chats, Runs]);
}

/// ts: createAidenRemoteInboxHintTracker preserves chat hints when a change races initial or later baseline seeding
#[tokio::test(start_paused = true)]
async fn a_change_racing_a_baseline_seed_is_still_hinted() {
    use InboxHintDomain::Chats;
    // The first seed is in flight when a visible chat changes, and reads the changed state.
    let world = World::new("v1", false);
    let tracker = world.tracker(5);
    world.hold_next_read();
    tracker.seed_baseline();
    world.read_entered().await;
    world.retitle("v2");
    tracker.note_chats_changed();
    world.release();
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats]);

    // A second phone's seed is in flight when a visible chat changes again.
    world.hold_next_read();
    tracker.seed_baseline();
    world.read_entered().await;
    world.retitle("v3");
    tracker.note_chats_changed();
    world.release();
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats, Chats]);

    // A third seed races a Bot-only change, which stays quiet.
    world.hold_next_read();
    tracker.seed_baseline();
    world.read_entered().await;
    world.bots.lock().unwrap().insert("chat-bot-2".into());
    tracker.note_chats_changed();
    world.release();
    tracker.settled().await;
    assert_eq!(world.emitted(), [Chats, Chats]);
}
