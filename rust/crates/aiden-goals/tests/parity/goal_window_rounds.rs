//! port-of: main/services/goal/goal-window-rounds.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_goals::{
    ClosedMidRound, GOAL_WINDOW_ROUND_CLAIM_MS, GoalWindowDocument, GoalWindowRoundRequest, GoalWindowRoundResult,
    GoalWindowRoundSettle, GoalWindowRounds, GoalWindowRoundsDeps, GoalWindowView, TimerCancel,
};

struct FakeTimer {
    run: Option<Box<dyn FnOnce() + Send>>,
    ms: u64,
    cancelled: Arc<AtomicBool>,
}

struct FakeDoc {
    id: String,
    requests: Arc<Mutex<Vec<GoalWindowRoundRequest>>>,
}

impl GoalWindowDocument for FakeDoc {
    fn document_id(&self) -> &str {
        &self.id
    }
    fn send(&self, request: GoalWindowRoundRequest) -> Result<(), String> {
        self.requests.lock().expect("lock").push(request);
        Ok(())
    }
}

struct FakeDeps {
    tokens: AtomicUsize,
    locked: Arc<AtomicBool>,
    timers: Arc<Mutex<Vec<FakeTimer>>>,
    lost: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl GoalWindowRoundsDeps<u32> for FakeDeps {
    fn new_token(&self) -> String {
        let n = self.tokens.fetch_add(1, Ordering::SeqCst) + 1;
        format!("token-{n}")
    }
    fn screen_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel {
        let cancelled = Arc::new(AtomicBool::new(false));
        let c_clone = Arc::clone(&cancelled);
        self.timers.lock().expect("lock").push(FakeTimer { run: Some(run), ms, cancelled });
        Box::new(move || {
            c_clone.store(true, Ordering::SeqCst);
        })
    }
    fn closed_mid_round(&self, round: ClosedMidRound<u32>) {
        self.lost.lock().expect("lock").push((round.chat_id, round.stream_id, round.document_id));
    }
}

struct Harness {
    rounds: Arc<GoalWindowRounds<u32>>,
    locked: Arc<AtomicBool>,
    timers: Arc<Mutex<Vec<FakeTimer>>>,
    lost: Arc<Mutex<Vec<(String, String, String)>>>,
    docs: Mutex<BTreeMap<String, Arc<FakeDoc>>>,
}

impl Harness {
    fn new() -> Self {
        let locked = Arc::new(AtomicBool::new(false));
        let timers = Arc::new(Mutex::new(Vec::new()));
        let lost = Arc::new(Mutex::new(Vec::new()));
        let deps = Arc::new(FakeDeps {
            tokens: AtomicUsize::new(0),
            locked: Arc::clone(&locked),
            timers: Arc::clone(&timers),
            lost: Arc::clone(&lost),
        });
        Self { rounds: GoalWindowRounds::new(deps), locked, timers, lost, docs: Mutex::new(BTreeMap::new()) }
    }

    fn doc(&self, id: &str) -> Arc<FakeDoc> {
        let mut guard = self.docs.lock().expect("lock");
        Arc::clone(
            guard
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(FakeDoc { id: id.to_owned(), requests: Arc::new(Mutex::new(Vec::new())) })),
        )
    }

    fn show(&self, doc_id: &str, chat_id: Option<&str>, focused: bool) {
        let d = self.doc(doc_id);
        self.rounds.report(d, GoalWindowView { chat_id: chat_id.map(str::to_owned), focused });
    }

    fn requests(&self, doc_id: &str) -> Vec<GoalWindowRoundRequest> {
        self.doc(doc_id).requests.lock().expect("lock").clone()
    }
}

/// ts: a due round goes to the focused window showing the chat, which starts it
#[tokio::test]
async fn due_round_goes_to_focused_window_showing_chat() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), false);
    h.show("doc-b", Some("chat-1"), true);
    h.show("doc-c", Some("chat-2"), true);

    let rounds_c = Arc::clone(&h.rounds);
    let offer_task = tokio::spawn(async move { rounds_c.offer("chat-1", 2).await });
    tokio::task::yield_now().await;

    assert!(h.requests("doc-a").is_empty());
    assert!(h.requests("doc-c").is_empty());
    let reqs = h.requests("doc-b");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].chat_id, "chat-1");

    assert!(h.rounds.claim(&reqs[0].token, "doc-a").is_none());
    let claim = h.rounds.claim(&reqs[0].token, "doc-b").expect("claim");
    assert_eq!(claim.payload, 2);
    assert!(h.rounds.claim(&reqs[0].token, "doc-b").is_none());
    claim.settle(GoalWindowRoundSettle::Started { stream_id: "stream-1".to_owned() });
    assert_eq!(offer_task.await.expect("join"), GoalWindowRoundResult::Started);
    assert!(h.timers.lock().expect("lock")[0].cancelled.load(Ordering::SeqCst));
}

/// ts: with no focused window on the chat, or the screen locked, the round runs without a window at once
#[tokio::test]
async fn no_focused_window_or_screen_locked_returns_no_window() {
    let h = Harness::new();
    assert_eq!(h.rounds.offer("chat-1", 2).await, GoalWindowRoundResult::NoWindow);
    h.show("doc-a", Some("chat-1"), false);
    assert_eq!(h.rounds.offer("chat-1", 2).await, GoalWindowRoundResult::NoWindow);
    h.show("doc-a", Some("chat-1"), true);
    h.locked.store(true, Ordering::SeqCst);
    assert_eq!(h.rounds.offer("chat-1", 2).await, GoalWindowRoundResult::NoWindow);
    assert!(h.requests("doc-a").is_empty());
}

/// ts: a window that declines, doesn't answer in time, or reports another chat leaves the round to run without it
#[tokio::test]
async fn declined_timed_out_or_switched_window_falls_back() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), true);

    let r1 = Arc::clone(&h.rounds);
    let declined = tokio::spawn(async move { r1.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    h.rounds.decline(&h.requests("doc-a")[0].token, "doc-a");
    assert_eq!(declined.await.expect("join"), GoalWindowRoundResult::NoWindow);

    let r2 = Arc::clone(&h.rounds);
    let silent = tokio::spawn(async move { r2.offer("chat-1", 3).await });
    tokio::task::yield_now().await;
    let (ms, run) = {
        let mut timers = h.timers.lock().expect("lock");
        let last = timers.last_mut().expect("timer");
        (last.ms, last.run.take().expect("run"))
    };
    assert_eq!(ms, GOAL_WINDOW_ROUND_CLAIM_MS);
    run();
    assert_eq!(silent.await.expect("join"), GoalWindowRoundResult::NoWindow);
    assert!(h.rounds.claim(&h.requests("doc-a")[1].token, "doc-a").is_none());

    let r3 = Arc::clone(&h.rounds);
    let moved = tokio::spawn(async move { r3.offer("chat-1", 4).await });
    tokio::task::yield_now().await;
    h.show("doc-a", Some("chat-2"), true);
    assert_eq!(moved.await.expect("join"), GoalWindowRoundResult::NoWindow);
}

/// ts: a window that couldn't start the round says so
#[tokio::test]
async fn window_that_could_not_start_reports_busy() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), true);
    let r = Arc::clone(&h.rounds);
    let offered = tokio::spawn(async move { r.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    h.rounds.claim(&h.requests("doc-a")[0].token, "doc-a").expect("claim").settle(GoalWindowRoundSettle::Busy);
    assert_eq!(offered.await.expect("join"), GoalWindowRoundResult::Busy);
    h.rounds.gone("doc-a");
    assert!(h.lost.lock().expect("lock").is_empty());
}

/// ts: the window closing or showing another chat mid-round stops that round; losing focus doesn't
#[tokio::test]
async fn closing_or_switching_mid_round_stops_but_blur_does_not() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), true);
    let r1 = Arc::clone(&h.rounds);
    let first = tokio::spawn(async move { r1.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    h.rounds
        .claim(&h.requests("doc-a")[0].token, "doc-a")
        .expect("claim")
        .settle(GoalWindowRoundSettle::Started { stream_id: "stream-1".to_owned() });
    let _ = first.await;
    h.show("doc-a", Some("chat-1"), false);
    assert!(h.lost.lock().expect("lock").is_empty());
    h.show("doc-a", Some("chat-2"), false);
    assert_eq!(*h.lost.lock().expect("lock"), vec![("chat-1".to_owned(), "stream-1".to_owned(), "doc-a".to_owned())]);

    h.show("doc-a", Some("chat-1"), true);
    let r2 = Arc::clone(&h.rounds);
    let second = tokio::spawn(async move { r2.offer("chat-1", 3).await });
    tokio::task::yield_now().await;
    h.rounds
        .claim(&h.requests("doc-a")[1].token, "doc-a")
        .expect("claim")
        .settle(GoalWindowRoundSettle::Started { stream_id: "stream-2".to_owned() });
    let _ = second.await;
    h.rounds.gone("doc-a");
    assert_eq!(
        h.lost.lock().expect("lock").last(),
        Some(&("chat-1".to_owned(), "stream-2".to_owned(), "doc-a".to_owned()))
    );
    assert_eq!(h.rounds.offer("chat-1", 4).await, GoalWindowRoundResult::NoWindow);
}

/// ts: a round that settles is no longer the window's, so closing afterwards stops nothing
#[tokio::test]
async fn settled_round_closing_afterwards_stops_nothing() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), true);
    let r = Arc::clone(&h.rounds);
    let offered = tokio::spawn(async move { r.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    h.rounds
        .claim(&h.requests("doc-a")[0].token, "doc-a")
        .expect("claim")
        .settle(GoalWindowRoundSettle::Started { stream_id: "stream-1".to_owned() });
    let _ = offered.await;
    h.rounds.settled("stream-1");
    h.rounds.gone("doc-a");
    assert!(h.lost.lock().expect("lock").is_empty());
}

/// ts: a window that switches chats while the round is starting stops it as soon as it starts
#[tokio::test]
async fn window_switching_chats_while_starting_stops_immediately() {
    let h = Harness::new();
    h.show("doc-a", Some("chat-1"), true);
    let r = Arc::clone(&h.rounds);
    let offered = tokio::spawn(async move { r.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    let claim = h.rounds.claim(&h.requests("doc-a")[0].token, "doc-a").expect("claim");
    h.show("doc-a", Some("chat-2"), true);
    claim.settle(GoalWindowRoundSettle::Started { stream_id: "stream-1".to_owned() });
    assert_eq!(offered.await.expect("join"), GoalWindowRoundResult::Started);
    assert_eq!(*h.lost.lock().expect("lock"), vec![("chat-1".to_owned(), "stream-1".to_owned(), "doc-a".to_owned())]);
}
