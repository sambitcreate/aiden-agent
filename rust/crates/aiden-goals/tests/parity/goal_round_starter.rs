//! port-of: main/services/goal/goal-round-starter.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_goals::{
    AgentNoticeV1, AppendNoticeOptions, ChatGenerationOwner, GoalRoundLease, GoalRoundMessage, GoalRoundStarter,
    GoalRoundStarterDeps, GoalWindowRoundResult, OwedTurnContext, OwedTurnStartOptions, OwedTurnStartParams,
    StartTurnResult, WindowRoundPayload, make_goal_notice,
};
use async_trait::async_trait;

const CHAT: &str = "chat-1";

fn context() -> OwedTurnContext {
    OwedTurnContext {
        workspace_id: Some("ws-1".to_owned()),
        provider_id: "anthropic".to_owned(),
        model: "claude".to_owned(),
        ..OwedTurnContext::default()
    }
}

fn round_msg() -> GoalRoundMessage {
    GoalRoundMessage {
        text: "Keep going: write the changelog.".to_owned(),
        notice: make_goal_notice("Keep going · round 2 of 50", "Write the changelog"),
    }
}

struct FakeLease {
    released: Arc<AtomicUsize>,
}

impl GoalRoundLease for FakeLease {
    fn is_active(&self) -> bool {
        true
    }
    fn reserve_append_payload(&self, _bytes: usize) {}
    fn settle_async_work(&self) {}
    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

type OfferFn = Arc<dyn Fn(WindowRoundPayload) -> GoalWindowRoundResult + Send + Sync>;

struct FakeStarterDeps {
    offer_fn: Option<OfferFn>,
    saved: Arc<Mutex<Vec<(String, bool)>>>,
    started: Arc<Mutex<Vec<String>>>,
    leases_begun: Arc<AtomicUsize>,
    leases_released: Arc<AtomicUsize>,
    during_append: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
    after_append: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
}

#[async_trait]
impl GoalRoundStarterDeps for FakeStarterDeps {
    async fn offer(&self, _chat_id: &str, payload: WindowRoundPayload) -> GoalWindowRoundResult {
        if let Some(f) = &self.offer_fn { f(payload) } else { GoalWindowRoundResult::NoWindow }
    }
    fn new_stream_id(&self) -> String {
        "goal-stream".to_owned()
    }
    fn attended_turn_owner(&self, _chat_id: &str, _stream_id: &str) -> ChatGenerationOwner {
        ChatGenerationOwner { document_id: "attended".to_owned(), label: "attended".to_owned() }
    }
    fn begin_chat_turn(&self, _chat_id: &str, _stream_id: &str, _owner_id: &str) -> Option<Arc<dyn GoalRoundLease>> {
        self.leases_begun.fetch_add(1, Ordering::SeqCst);
        Some(Arc::new(FakeLease { released: Arc::clone(&self.leases_released) }))
    }
    async fn append_message(
        &self,
        _chat_id: &str,
        text: &str,
        _notice: &AgentNoticeV1,
        options: AppendNoticeOptions,
    ) -> Result<Option<String>, String> {
        if let Some(cb) = self.during_append.lock().expect("lock").as_ref() {
            cb();
        }
        let still_current = (options.is_current)();
        self.saved.lock().expect("lock").push((text.to_owned(), still_current));
        if !still_current {
            return Err("The goal changed before the message was saved.".to_owned());
        }
        if let Some(cb) = self.after_append.lock().expect("lock").as_ref() {
            cb();
        }
        Ok(Some("msg-1".to_owned()))
    }
    async fn start(
        &self,
        stream_id: &str,
        _params: OwedTurnStartParams,
        _owner: ChatGenerationOwner,
        _options: OwedTurnStartOptions,
    ) -> Result<bool, String> {
        self.started.lock().expect("lock").push(stream_id.to_owned());
        Ok(true)
    }
    fn transcript_changed(&self, _chat_id: &str) {}
    fn log(&self, _message: &str, _error: &str) {}
}

struct Harness {
    starter: GoalRoundStarter,
    saved: Arc<Mutex<Vec<(String, bool)>>>,
    started: Arc<Mutex<Vec<String>>>,
    leases_begun: Arc<AtomicUsize>,
    leases_released: Arc<AtomicUsize>,
    during_append: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
    after_append: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
}

fn harness(offer_fn: Option<OfferFn>) -> Harness {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Mutex::new(Vec::new()));
    let leases_begun = Arc::new(AtomicUsize::new(0));
    let leases_released = Arc::new(AtomicUsize::new(0));
    let during_append = Arc::new(Mutex::new(None));
    let after_append = Arc::new(Mutex::new(None));
    let deps = Arc::new(FakeStarterDeps {
        offer_fn,
        saved: Arc::clone(&saved),
        started: Arc::clone(&started),
        leases_begun: Arc::clone(&leases_begun),
        leases_released: Arc::clone(&leases_released),
        during_append: Arc::clone(&during_append),
        after_append: Arc::clone(&after_append),
    });
    Harness {
        starter: GoalRoundStarter::new(deps),
        saved,
        started,
        leases_begun,
        leases_released,
        during_append,
        after_append,
    }
}

/// ts: a goal paused while the offer waited for a window starts nothing without one
#[tokio::test]
async fn goal_paused_during_window_offer_starts_nothing() {
    let current = Arc::new(AtomicBool::new(true));
    let cur_c = Arc::clone(&current);
    let h = harness(Some(Arc::new(move |_| {
        cur_c.store(false, Ordering::SeqCst);
        GoalWindowRoundResult::NoWindow
    })));
    let cur_check = Arc::clone(&current);
    let result = h
        .starter
        .start_goal_round(CHAT, &context(), Some(&round_msg()), Arc::new(move || cur_check.load(Ordering::SeqCst)))
        .await;
    assert!(matches!(result, StartTurnResult::Unavailable { .. }));
    assert_eq!(h.leases_begun.load(Ordering::SeqCst), 0);
    assert!(h.saved.lock().expect("lock").is_empty());
    assert!(h.started.lock().expect("lock").is_empty());

    let idle = harness(None);
    let started = idle.starter.start_goal_round(CHAT, &context(), Some(&round_msg()), Arc::new(|| true)).await;
    assert_eq!(
        started,
        StartTurnResult::Started { stream_id: "goal-stream".to_owned(), message_id: Some("msg-1".to_owned()) }
    );
}

/// ts: a notice round goes through the window offer and returns the window's own outcome
#[tokio::test]
async fn notice_round_goes_through_window_offer() {
    let offered = Arc::new(Mutex::new(Vec::<Option<GoalRoundMessage>>::new()));
    let off_c = Arc::clone(&offered);
    let h = harness(Some(Arc::new(move |payload| {
        off_c.lock().expect("lock").push(payload.round.clone());
        payload.set_outcome(StartTurnResult::Started {
            stream_id: "window-stream".to_owned(),
            message_id: Some("msg-notice".to_owned()),
        });
        GoalWindowRoundResult::Started
    })));
    let result = h.starter.start_goal_round(CHAT, &context(), None, Arc::new(|| true)).await;
    assert_eq!(
        result,
        StartTurnResult::Started { stream_id: "window-stream".to_owned(), message_id: Some("msg-notice".to_owned()) }
    );
    assert_eq!(offered.lock().expect("lock").len(), 1);
    assert_eq!(offered.lock().expect("lock")[0], None);
    assert_eq!(h.leases_begun.load(Ordering::SeqCst), 0);
    assert!(h.started.lock().expect("lock").is_empty());

    let busy = harness(Some(Arc::new(|_| GoalWindowRoundResult::Busy)));
    assert_eq!(busy.starter.start_goal_round(CHAT, &context(), None, Arc::new(|| true)).await, StartTurnResult::Busy);
}

/// ts: the goal is checked when the round's message is saved and again just before the turn starts
#[tokio::test]
async fn goal_checked_during_append_and_before_start() {
    let current = Arc::new(AtomicBool::new(true));
    let during_save = harness(None);
    let cur_c = Arc::clone(&current);
    *during_save.during_append.lock().expect("lock") = Some(Box::new(move || {
        cur_c.store(false, Ordering::SeqCst);
    }));
    let cur_check = Arc::clone(&current);
    let refused = during_save
        .starter
        .start_goal_round(CHAT, &context(), Some(&round_msg()), Arc::new(move || cur_check.load(Ordering::SeqCst)))
        .await;
    assert!(matches!(refused, StartTurnResult::Unavailable { .. }));
    assert_eq!(*during_save.saved.lock().expect("lock"), vec![(round_msg().text, false)]);
    assert!(during_save.started.lock().expect("lock").is_empty());
    assert_eq!(during_save.leases_released.load(Ordering::SeqCst), 1);

    let current2 = Arc::new(AtomicBool::new(true));
    let after_save = harness(None);
    let cur2_c = Arc::clone(&current2);
    *after_save.after_append.lock().expect("lock") = Some(Box::new(move || {
        cur2_c.store(false, Ordering::SeqCst);
    }));
    let cur2_check = Arc::clone(&current2);
    let stopped = after_save
        .starter
        .start_goal_round(CHAT, &context(), Some(&round_msg()), Arc::new(move || cur2_check.load(Ordering::SeqCst)))
        .await;
    assert_eq!(
        stopped,
        StartTurnResult::Unavailable {
            reason: "The goal changed before the round began.".to_owned(),
            message_id: Some("msg-1".to_owned()),
        }
    );
    assert!(after_save.started.lock().expect("lock").is_empty());
    assert_eq!(after_save.leases_released.load(Ordering::SeqCst), 1);
}
