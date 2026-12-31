//! port-of: main/services/goal/goal-loop.test.ts

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_goals::{
    AgentNoticeV1, CreateGoalInput, GOAL_MAX_ROUNDS, GOAL_WAIT_LIMIT_MS, GoalAnalyticsEvent, GoalCause,
    GoalCheckResult, GoalLoop, GoalLoopDeps, GoalRecordV1, GoalReviewOutcome, GoalReviewPath, GoalReviewUnusableWhy,
    GoalRoundActivity, GoalRoundMessage, GoalRoundStart, GoalRunSettled, GoalSource, GoalStatus, GoalVerdict,
    GoalVerdictKind, GoalView, OwedTurnContext, RoundStillCurrent, SetGoalInput, StartTurnResult, TimerCancel,
    create_goal, make_goal_notice,
};
use async_trait::async_trait;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "chat-1";
const BOOT: &str = "boot-a";

fn default_ctx() -> OwedTurnContext {
    OwedTurnContext { provider_id: "anthropic".to_owned(), model: "claude".to_owned(), ..OwedTurnContext::default() }
}

fn continue_with(reason: &str) -> GoalReviewOutcome {
    GoalReviewOutcome::Verdict {
        verdict: GoalVerdict { verdict: GoalVerdictKind::Continue, reason: reason.to_owned() },
        via: GoalReviewPath::Continuation,
    }
}

fn bg_news() -> GoalRoundMessage {
    GoalRoundMessage {
        text: "job ended".to_owned(),
        notice: AgentNoticeV1 {
            version: 1,
            source: "background_job".to_owned(),
            tone: "success".to_owned(),
            title: "Done".to_owned(),
            summary: "x".to_owned(),
            outside: None,
        },
    }
}

type ReviewFuture = Pin<Box<dyn Future<Output = Result<GoalReviewOutcome, String>> + Send>>;
type ReviewFn = Arc<dyn Fn(GoalRecordV1, bool, CancellationToken) -> ReviewFuture + Send + Sync>;
type CheckFn = Arc<dyn Fn(GoalRecordV1) -> GoalCheckResult + Send + Sync>;
type FallbackFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<OwedTurnContext>, String>> + Send>> + Send + Sync>;

struct TimerEntry {
    at: i64,
    run: Option<Box<dyn FnOnce() + Send>>,
}

struct SharedState {
    busy: bool,
    helper: bool,
    jobs: bool,
    activity: GoalRoundActivity,
    round_start: GoalRoundStart,
    notice_start: GoalRoundStart,
    throws_activity: bool,
    throws_context: bool,
    throws_start: bool,
    throws_notice_context: bool,
    hold_start: Option<Arc<Notify>>,
    hold_notice_start: Option<Arc<Notify>>,
    fallback_override: Option<FallbackFn>,
    review: ReviewFn,
    rounds: Vec<GoalRoundMessage>,
    round_current: Vec<RoundStillCurrent>,
    notice_current: Vec<RoundStillCurrent>,
    notice_rounds: Vec<String>,
    events: Vec<GoalAnalyticsEvent>,
    changes: Vec<Option<GoalView>>,
    saved: Vec<Vec<GoalRecordV1>>,
    settled: Vec<GoalRecordV1>,
    timers: BTreeMap<usize, TimerEntry>,
    next_timer_id: usize,
    idle_waiters: Vec<oneshot::Sender<()>>,
}

struct FakeLoopDeps {
    enabled: bool,
    refusal: Option<String>,
    check_fn: Option<CheckFn>,
    check_refusal: Option<String>,
    clock: Arc<AtomicI64>,
    ids: AtomicUsize,
    review_count: Arc<AtomicUsize>,
    looking_changes: Arc<AtomicUsize>,
    state: Arc<Mutex<SharedState>>,
}

#[async_trait]
impl GoalLoopDeps for FakeLoopDeps {
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn boot(&self) -> &str {
        BOOT
    }
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn new_id(&self) -> String {
        let n = self.ids.fetch_add(1, Ordering::SeqCst) + 1;
        format!("goal-{n}")
    }
    async fn delay(&self, _ms: u64, signal: CancellationToken) -> Result<(), String> {
        if signal.is_cancelled() { Err("cancelled".to_owned()) } else { Ok(()) }
    }
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel {
        let mut st = self.state.lock().expect("lock");
        let id = st.next_timer_id;
        st.next_timer_id += 1;
        let at = self.clock.load(Ordering::SeqCst) + ms as i64;
        st.timers.insert(id, TimerEntry { at, run: Some(run) });
        let state_c = Arc::clone(&self.state);
        Box::new(move || {
            state_c.lock().expect("lock").timers.remove(&id);
        })
    }
    fn persist(&self, goals: Vec<GoalRecordV1>) {
        self.state.lock().expect("lock").saved.push(goals);
    }
    fn on_change(&self, _chat_id: &str, goal: Option<GoalView>) {
        self.state.lock().expect("lock").changes.push(goal);
    }
    async fn eligibility(&self, _chat_id: &str) -> Option<String> {
        self.refusal.clone()
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        self.state.lock().expect("lock").busy
    }
    fn helper_running(&self, _chat_id: &str) -> bool {
        self.state.lock().expect("lock").helper
    }
    fn jobs_running(&self, _chat_id: &str) -> bool {
        self.state.lock().expect("lock").jobs
    }
    async fn round_activity(&self, _chat_id: &str) -> Result<GoalRoundActivity, String> {
        let st = self.state.lock().expect("lock");
        if st.throws_activity {
            return Err("The chat file could not be read.".to_owned());
        }
        Ok(st.activity)
    }
    async fn fallback_context(&self, _chat_id: &str) -> Result<Option<OwedTurnContext>, String> {
        let (override_fn, throws) = {
            let st = self.state.lock().expect("lock");
            (st.fallback_override.clone(), st.throws_context || st.throws_notice_context)
        };
        if let Some(f) = override_fn {
            return f().await;
        }
        if throws {
            return Err("The chat file could not be read.".to_owned());
        }
        Ok(Some(default_ctx()))
    }
    async fn review(
        &self,
        goal: GoalRecordV1,
        allow_wait: bool,
        signal: CancellationToken,
    ) -> Result<GoalReviewOutcome, String> {
        self.review_count.fetch_add(1, Ordering::SeqCst);
        let f = self.state.lock().expect("lock").review.clone();
        f(goal, allow_wait, signal).await
    }
    fn supports_check(&self) -> bool {
        self.check_fn.is_some()
    }
    async fn run_check(&self, goal: GoalRecordV1, _signal: CancellationToken) -> Result<GoalCheckResult, String> {
        let Some(f) = &self.check_fn else {
            return Err("no check".to_owned());
        };
        Ok(f(goal))
    }
    async fn prepare_check(&self, _chat_id: &str) -> Result<(), String> {
        if let Some(refusal) = &self.check_refusal {
            return Err(refusal.clone());
        }
        Ok(())
    }
    async fn start_round(
        &self,
        _chat_id: &str,
        _context: OwedTurnContext,
        round: GoalRoundMessage,
        is_current: RoundStillCurrent,
    ) -> Result<GoalRoundStart, String> {
        let hold = {
            let mut st = self.state.lock().expect("lock");
            st.round_current.push(Arc::clone(&is_current));
            st.hold_start.clone()
        };
        if let Some(n) = hold {
            n.notified().await;
        }
        let mut st = self.state.lock().expect("lock");
        if st.throws_start {
            return Err("No window could take the round.".to_owned());
        }
        if !is_current() {
            return Ok(GoalRoundStart::Unavailable);
        }
        st.rounds.push(round);
        Ok(st.round_start)
    }
    async fn start_notice_round(
        &self,
        chat_id: &str,
        _context: OwedTurnContext,
        notice: Option<GoalRoundMessage>,
        is_current: RoundStillCurrent,
    ) -> Result<StartTurnResult, String> {
        let hold = {
            let mut st = self.state.lock().expect("lock");
            st.notice_current.push(Arc::clone(&is_current));
            st.hold_notice_start.clone()
        };
        if let Some(n) = hold {
            n.notified().await;
        }
        if !is_current() {
            return Ok(StartTurnResult::Unavailable { reason: "Goal changed".to_owned(), message_id: None });
        }
        let mut st = self.state.lock().expect("lock");
        st.notice_rounds.push(notice.map(|n| n.text).unwrap_or_else(|| "(saved)".to_owned()));
        match st.notice_start {
            GoalRoundStart::Started => Ok(StartTurnResult::Started {
                stream_id: format!("notice-{chat_id}-{}", st.notice_rounds.len()),
                message_id: None,
            }),
            GoalRoundStart::Busy => Ok(StartTurnResult::Busy),
            GoalRoundStart::Unavailable => {
                Ok(StartTurnResult::Unavailable { reason: "No model".to_owned(), message_id: None })
            }
        }
    }
    async fn wait_for_idle(&self, _chat_id: &str, _signal: CancellationToken) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.state.lock().expect("lock").idle_waiters.push(tx);
        let _ = rx.await;
        Ok(())
    }
    fn looking_changed(&self) {
        self.looking_changes.fetch_add(1, Ordering::SeqCst);
    }
    fn report(&self, event: GoalAnalyticsEvent) {
        self.state.lock().expect("lock").events.push(event);
    }
    fn settled(&self, goal: &GoalRecordV1) {
        self.state.lock().expect("lock").settled.push(goal.clone());
    }
}

struct Harness {
    loop_inst: Arc<GoalLoop>,
    state: Arc<Mutex<SharedState>>,
    clock: Arc<AtomicI64>,
    review_count: Arc<AtomicUsize>,
    looking_changes: Arc<AtomicUsize>,
}

impl Harness {
    fn new(enabled: bool, refusal: Option<&str>, check_fn: Option<CheckFn>, check_refusal: Option<&str>) -> Self {
        let default_review: ReviewFn =
            Arc::new(|goal, _, _| Box::pin(async move { Ok(continue_with(&format!("Next step {}", goal.rounds))) }));
        let state = Arc::new(Mutex::new(SharedState {
            busy: false,
            helper: false,
            jobs: false,
            activity: GoalRoundActivity { tool_calls: 1, new_text_chars: 0 },
            round_start: GoalRoundStart::Started,
            notice_start: GoalRoundStart::Started,
            throws_activity: false,
            throws_context: false,
            throws_start: false,
            throws_notice_context: false,
            hold_start: None,
            hold_notice_start: None,
            fallback_override: None,
            review: default_review,
            rounds: Vec::new(),
            round_current: Vec::new(),
            notice_current: Vec::new(),
            notice_rounds: Vec::new(),
            events: Vec::new(),
            changes: Vec::new(),
            saved: Vec::new(),
            settled: Vec::new(),
            timers: BTreeMap::new(),
            next_timer_id: 1,
            idle_waiters: Vec::new(),
        }));
        let clock = Arc::new(AtomicI64::new(1_000));
        let review_count = Arc::new(AtomicUsize::new(0));
        let looking_changes = Arc::new(AtomicUsize::new(0));
        let deps = Arc::new(FakeLoopDeps {
            enabled,
            refusal: refusal.map(str::to_owned),
            check_fn,
            check_refusal: check_refusal.map(str::to_owned),
            clock: Arc::clone(&clock),
            ids: AtomicUsize::new(0),
            review_count: Arc::clone(&review_count),
            looking_changes: Arc::clone(&looking_changes),
            state: Arc::clone(&state),
        });
        Self { loop_inst: GoalLoop::new(deps), state, clock, review_count, looking_changes }
    }

    fn default() -> Self {
        Self::new(true, None, None, None)
    }

    async fn flush(&self) {
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
    }

    fn settle(&self, stopped: bool, failed: bool) {
        self.loop_inst.run_settled(GoalRunSettled {
            chat_id: CHAT.to_owned(),
            stream_id: "s".to_owned(),
            context: Some(default_ctx()),
            stopped,
            failed,
        });
    }

    async fn run_settles(&self, stopped: bool, failed: bool) {
        self.settle(stopped, failed);
        self.flush().await;
    }

    fn goal(&self) -> Option<GoalView> {
        self.loop_inst.get(CHAT)
    }

    fn reviews(&self) -> usize {
        self.review_count.load(Ordering::SeqCst)
    }

    fn active_timers(&self) -> usize {
        self.state.lock().expect("lock").timers.len()
    }

    fn tick(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    async fn fire_due_timers(&self) {
        let now = self.clock.load(Ordering::SeqCst);
        let due: Vec<Box<dyn FnOnce() + Send>> = {
            let mut st = self.state.lock().expect("lock");
            let ids: Vec<usize> = st.timers.iter().filter(|(_, t)| t.at <= now).map(|(id, _)| *id).collect();
            ids.into_iter().filter_map(|id| st.timers.remove(&id).and_then(|t| t.run)).collect()
        };
        for run in due {
            run();
        }
        self.flush().await;
    }

    fn idle_waiters_count(&self) -> usize {
        self.state.lock().expect("lock").idle_waiters.len()
    }

    async fn pulse_idle_waiters(&self) {
        let waiters: Vec<oneshot::Sender<()>> = {
            let mut st = self.state.lock().expect("lock");
            std::mem::take(&mut st.idle_waiters)
        };
        for tx in waiters {
            let _ = tx.send(());
        }
        self.flush().await;
    }

    async fn become_idle(&self) {
        self.flush().await;
        let waiters: Vec<oneshot::Sender<()>> = {
            let mut st = self.state.lock().expect("lock");
            st.busy = false;
            std::mem::take(&mut st.idle_waiters)
        };
        for tx in waiters {
            let _ = tx.send(());
        }
        self.flush().await;
    }
}

fn held_review() -> (Arc<Mutex<Vec<oneshot::Sender<GoalReviewOutcome>>>>, Arc<Mutex<Vec<CancellationToken>>>, ReviewFn)
{
    let senders = Arc::new(Mutex::new(Vec::<oneshot::Sender<GoalReviewOutcome>>::new()));
    let signals = Arc::new(Mutex::new(Vec::<CancellationToken>::new()));
    let s_c = Arc::clone(&senders);
    let sig_c = Arc::clone(&signals);
    let f: ReviewFn = Arc::new(move |_goal, _allow_wait, signal| {
        let (tx, rx) = oneshot::channel();
        s_c.lock().expect("lock").push(tx);
        sig_c.lock().expect("lock").push(signal);
        Box::pin(async move { rx.await.map_err(|_| "dropped".to_owned()) })
    });
    (senders, signals, f)
}

/// ts: setting a goal reports it, gives the kickoff note once, and keeps the same reminder until the goal is done or cleared
#[tokio::test]
async fn setting_goal_reports_kickoff_once_and_stable_reminder() {
    let h = Harness::default();
    let view = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Make the tests pass".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    assert_eq!(view.status, GoalStatus::Active);
    assert_eq!(view.rounds, 1);
    assert_eq!(
        h.state.lock().expect("lock").events,
        vec![GoalAnalyticsEvent::GoalStarted { source: GoalSource::Slash }]
    );
    assert_eq!(h.state.lock().expect("lock").saved.last().expect("s").len(), 1);

    let kickoff = h.loop_inst.kickoff(CHAT).expect("kickoff");
    assert!(kickoff.contains("Make the tests pass"));
    assert_eq!(h.loop_inst.kickoff(CHAT), None);
    let active_rem = h.loop_inst.reminder(CHAT).expect("rem");
    assert!(active_rem.contains("Make the tests pass"));

    let _ = h.loop_inst.pause(CHAT);
    assert_eq!(h.loop_inst.reminder(CHAT).as_deref(), Some(active_rem.as_str()));
    let _ = h.loop_inst.resume(CHAT).await;
    assert_eq!(h.loop_inst.reminder(CHAT).as_deref(), Some(active_rem.as_str()));
    h.loop_inst.clear(CHAT);
    assert_eq!(h.loop_inst.reminder(CHAT), None);

    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Make the tests pass".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").review = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(GoalReviewOutcome::Verdict {
                verdict: GoalVerdict { verdict: GoalVerdictKind::Done, reason: "All green.".to_owned() },
                via: GoalReviewPath::Continuation,
            })
        })
    });
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Done);
    assert_eq!(h.loop_inst.reminder(CHAT), None);
}

/// ts: set is refused while the loop is off, for an ineligible chat, and for a command goal without a check runner
#[tokio::test]
async fn set_refused_when_off_ineligible_or_no_check_runner() {
    assert!(
        Harness::new(false, None, None, None)
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "x".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .unwrap_err()
            .contains("aren't available")
    );
    assert!(
        Harness::new(true, Some("Bots keep their own goals."), None, None)
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "x".to_owned(), source: GoalSource::Menu, check: None })
            .await
            .unwrap_err()
            .contains("Bots keep")
    );
    let h = Harness::default();
    assert!(
        h.loop_inst
            .set(
                CHAT,
                SetGoalInput {
                    objective: "x".to_owned(),
                    source: GoalSource::Until,
                    check: Some("npm test".to_owned()),
                }
            )
            .await
            .unwrap_err()
            .contains("command")
    );
    assert!(
        h.loop_inst
            .set(CHAT, SetGoalInput { objective: "   ".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .is_err()
    );
    assert_eq!(h.goal(), None);
    assert!(h.state.lock().expect("lock").events.is_empty());
}

/// ts: a continue verdict starts the next round as a 'Keep going' card
#[tokio::test]
async fn continue_verdict_starts_next_round_as_keep_going_card() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").review =
        Arc::new(|_, _, _| Box::pin(async { Ok(continue_with("Write the migration next")) }));
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").rounds, 2);
    let st = h.state.lock().expect("lock");
    assert_eq!(st.rounds.len(), 1);
    assert_eq!(st.rounds[0].notice.source, "goal");
    assert_eq!(st.rounds[0].notice.title, "Keep going · round 2 of 50");
    assert!(st.rounds[0].text.contains("Write the migration next"));
}

/// ts: Stop, a failed answer and a restart pause the goal without asking the reviewer
#[tokio::test]
async fn stop_failed_restart_pause_without_reviewer() {
    let stopped = Harness::default();
    let _ = stopped
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    stopped.run_settles(true, false).await;
    assert_eq!(stopped.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(stopped.goal().expect("g").cause, Some(GoalCause::Stopped));

    let failed = Harness::default();
    let _ = failed
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    failed.run_settles(false, true).await;
    assert_eq!(failed.goal().expect("g").cause, Some(GoalCause::Failed));
    assert_eq!(
        failed.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "paused", rounds: "1" })
    );
    assert_eq!(stopped.reviews() + failed.reviews(), 0);
    assert_eq!(stopped.state.lock().expect("lock").rounds.len() + failed.state.lock().expect("lock").rounds.len(), 0);

    let created = create_goal(CreateGoalInput {
        id: "goal-old".to_owned(),
        chat_id: CHAT.to_owned(),
        objective: "Ship it".to_owned(),
        source: GoalSource::Slash,
        boot: "boot-before".to_owned(),
        now: 1,
        check: None,
    })
    .expect("goal");
    let restarted = Harness::default();
    restarted.loop_inst.restore(&[created]);
    assert_eq!(restarted.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(restarted.goal().expect("g").cause, Some(GoalCause::Restart));
    assert_eq!(restarted.state.lock().expect("lock").saved.last().expect("s")[0].status, GoalStatus::Paused);
}

/// ts: a goal pauses at the 50-round limit, and Keep going starts again from round 1 with no stalls
#[tokio::test]
async fn goal_pauses_at_50_rounds_and_keep_going_restarts_at_1() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Refactor everything".to_owned(), source: GoalSource::Menu, check: None })
        .await
        .expect("ok");
    for _ in 1..=GOAL_MAX_ROUNDS {
        h.run_settles(false, false).await;
    }
    assert_eq!(h.state.lock().expect("lock").rounds.len(), (GOAL_MAX_ROUNDS - 1) as usize);
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::RoundLimit));
    assert_eq!(
        h.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "paused", rounds: "50" })
    );
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);

    let resumed = h.loop_inst.resume(CHAT).await.expect("ok").expect("some");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.rounds, 1);
    assert_eq!(resumed.stalls, 0);
    let st = h.state.lock().expect("lock");
    assert_eq!(st.rounds.len(), GOAL_MAX_ROUNDS as usize);
    assert_eq!(st.rounds.last().expect("r").notice.title, "Keep going · round 1 of 50");
}

/// ts: three quiet rounds in a row stall the goal, but a long answer is progress
#[tokio::test]
async fn three_quiet_rounds_stall_but_long_answer_is_progress() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Write the essay".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").activity = GoalRoundActivity { tool_calls: 0, new_text_chars: 2_000 };
    for _ in 0..4 {
        h.run_settles(false, false).await;
    }
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    assert_eq!(h.goal().expect("g").stalls, 0);

    h.state.lock().expect("lock").activity = GoalRoundActivity { tool_calls: 0, new_text_chars: 20 };
    for _ in 0..3 {
        h.run_settles(false, false).await;
    }
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Stalled));
}

/// ts: a running helper holds the goal without a review or a round
#[tokio::test]
async fn running_helper_holds_goal_without_review_or_round() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").helper = true;
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), 0);
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
}

/// ts: the person's send wins over the loop: a busy chat is neither reviewed nor given a round
#[tokio::test]
async fn person_send_wins_over_loop() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").busy = true;
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), 0);

    let st_c = Arc::clone(&h.state);
    {
        let mut st = h.state.lock().expect("lock");
        st.busy = false;
        st.review = Arc::new(move |_, _, _| {
            let st_c = Arc::clone(&st_c);
            Box::pin(async move {
                st_c.lock().expect("lock").busy = true;
                Ok(continue_with("Keep going on the parser"))
            })
        });
    }
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("Keep going on the parser"));
    assert_eq!(h.goal().expect("g").rounds, 1);
    assert!(h.state.lock().expect("lock").rounds.is_empty());

    {
        let mut st = h.state.lock().expect("lock");
        st.busy = false;
        st.review = Arc::new(|_, _, _| Box::pin(async { Ok(continue_with("Now the docs")) }));
        st.round_start = GoalRoundStart::Busy;
    }
    h.run_settles(false, false).await;
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    assert_eq!(h.goal().expect("g").rounds, 1);

    h.state.lock().expect("lock").round_start = GoalRoundStart::Started;
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: the person's pause during a review wins over its verdict
#[tokio::test]
async fn person_pause_during_review_wins_over_verdict() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let (senders, signals, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), 1);

    let _ = h.loop_inst.pause(CHAT);
    assert!(signals.lock().expect("lock")[0].is_cancelled());
    let _ = senders.lock().expect("lock").remove(0).send(continue_with("Keep going"));
    h.flush().await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Person));
    assert!(h.state.lock().expect("lock").rounds.is_empty());
}

/// ts: clearing during a review leaves no goal behind and reports it cleared
#[tokio::test]
async fn clearing_during_review_leaves_no_goal_and_reports_cleared() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let (senders, _, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    h.run_settles(false, false).await;
    h.loop_inst.clear(CHAT);
    let _ = senders.lock().expect("lock").remove(0).send(continue_with("Keep going"));
    h.flush().await;
    assert_eq!(h.goal(), None);
    let st = h.state.lock().expect("lock");
    assert_eq!(st.changes.last(), Some(&None));
    assert_eq!(st.events.last(), Some(&GoalAnalyticsEvent::GoalSettled { outcome: "cleared", rounds: "1" }));
}

/// ts: verdicts settle the goal: done, needs you, and an unusable review twice pauses it
#[tokio::test]
async fn verdicts_settle_done_needs_you_and_two_unusable_pause() {
    let done = Harness::default();
    let _ = done
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    done.state.lock().expect("lock").review = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(GoalReviewOutcome::Verdict {
                verdict: GoalVerdict { verdict: GoalVerdictKind::Done, reason: "All tests pass".to_owned() },
                via: GoalReviewPath::Continuation,
            })
        })
    });
    done.run_settles(false, false).await;
    assert_eq!(done.goal().expect("g").status, GoalStatus::Done);
    assert_eq!(done.goal().expect("g").reason.as_deref(), Some("All tests pass"));
    assert_eq!(
        done.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "done", rounds: "1" })
    );

    let blocked = Harness::default();
    let _ = blocked
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    blocked.state.lock().expect("lock").review = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(GoalReviewOutcome::Verdict {
                verdict: GoalVerdict { verdict: GoalVerdictKind::Blocked, reason: "Needs an API key".to_owned() },
                via: GoalReviewPath::Isolated,
            })
        })
    });
    blocked.run_settles(false, false).await;
    assert_eq!(blocked.goal().expect("g").status, GoalStatus::NeedsYou);
    assert_eq!(
        blocked.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "needs_you", rounds: "1" })
    );

    let unusable = Harness::default();
    let _ = unusable
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    unusable.state.lock().expect("lock").review = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::NoVerdict, via: GoalReviewPath::Continuation })
        })
    });
    unusable.run_settles(false, false).await;
    assert_eq!(unusable.reviews(), 2);
    assert_eq!(unusable.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(unusable.goal().expect("g").cause, Some(GoalCause::Reviewer));
}

/// ts: a spending refusal pauses the goal
#[tokio::test]
async fn spending_refusal_pauses_goal() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").review =
        Arc::new(|_, _, _| Box::pin(async { Ok(GoalReviewOutcome::Refused { message: "Over the limit".to_owned() }) }));
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Spending));
    assert!(h.state.lock().expect("lock").rounds.is_empty());
}

/// ts: a round that cannot start pauses the goal
#[tokio::test]
async fn round_that_cannot_start_pauses_goal() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").round_start = GoalRoundStart::Unavailable;
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Failed));
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("The next round could not start"));
}

/// ts: the loop offers wait only while background jobs run
#[tokio::test]
async fn loop_offers_wait_only_while_background_jobs_run() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let offered = Arc::new(Mutex::new(Vec::<bool>::new()));
    let off_c = Arc::clone(&offered);
    h.state.lock().expect("lock").review = Arc::new(move |goal, allow_wait, _| {
        let off_c = Arc::clone(&off_c);
        Box::pin(async move {
            off_c.lock().expect("lock").push(allow_wait);
            Ok(continue_with(&format!("Step {}", goal.rounds)))
        })
    });
    h.run_settles(false, false).await;
    h.state.lock().expect("lock").jobs = true;
    h.run_settles(false, false).await;
    assert_eq!(*offered.lock().expect("lock"), vec![false, true]);
}

/// ts: access changes pause an active goal, a moving chat is refused while it is active, and deletion forgets it
#[tokio::test]
async fn access_change_move_refusal_and_delete() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    assert!(h.loop_inst.move_refusal(CHAT).unwrap_or("").contains("Pause or clear"));
    h.loop_inst.access_changed(&[CHAT.to_owned()]);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::AccessChanged));
    assert_eq!(h.loop_inst.move_refusal(CHAT), None);
    h.loop_inst.delete_chat(CHAT);
    assert_eq!(h.goal(), None);
    assert!(h.state.lock().expect("lock").saved.last().expect("s").is_empty());
}

/// ts: after shutdown, runs that settle (the quit's own aborts) leave the goal alone
#[tokio::test]
async fn after_shutdown_settled_runs_leave_goal_alone() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.loop_inst.shutdown();
    h.run_settles(true, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    assert_eq!(h.reviews(), 0);
}

/// ts: a round's card expiring unanswered moves the goal to Needs you, and the round settling afterwards is not reviewed
#[tokio::test]
async fn prompt_expired_moves_to_needs_you_and_skips_review() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").rounds, 2);
    h.loop_inst.prompt_expired(CHAT);
    assert_eq!(h.goal().expect("g").status, GoalStatus::NeedsYou);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Unanswered));
    assert!(h.goal().expect("g").reason.unwrap_or_default().contains("30 minutes"));
    assert_eq!(
        h.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "needs_you", rounds: "2-5" })
    );
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
    let rev_before = h.reviews();
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), rev_before);
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    h.loop_inst.prompt_expired(CHAT);
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
}

/// ts: a waking notice starts a goal round only while the goal is active
#[tokio::test]
async fn waking_notice_starts_goal_round_only_while_active() {
    let h = Harness::default();
    assert_eq!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, None);
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let started = h.loop_inst.notice_round(CHAT, Some(bg_news())).await;
    assert!(matches!(started, Some(StartTurnResult::Started { .. })));
    assert_eq!(h.state.lock().expect("lock").notice_rounds, vec!["job ended".to_owned()]);
    assert_eq!(h.goal().expect("g").rounds, 2);
    let _ = h.loop_inst.pause(CHAT);
    assert_eq!(h.loop_inst.notice_round(CHAT, None).await, None);
}

/// ts: an /until goal runs its check at once in an idle chat, starts a round on failure and stops after 5 checks
#[tokio::test]
async fn until_goal_runs_check_immediately_and_stops_after_5() {
    let checks = Arc::new(Mutex::new(Vec::<u32>::new()));
    let ch_c = Arc::clone(&checks);
    let h = Harness::new(
        true,
        None,
        Some(Arc::new(move |goal| {
            ch_c.lock().expect("lock").push(goal.rounds);
            GoalCheckResult::Finished {
                passed: false,
                summary: "`npm test` failed (exit code 1)".to_owned(),
                details: "The check printed nothing.".to_owned(),
            }
        })),
        None,
    );
    let view = h
        .loop_inst
        .set(
            CHAT,
            SetGoalInput {
                objective: "Keep going until `npm test` passes".to_owned(),
                source: GoalSource::Until,
                check: Some("npm test".to_owned()),
            },
        )
        .await
        .expect("ok");
    assert_eq!(view.max_rounds, 5);
    assert_eq!(h.loop_inst.kickoff(CHAT), None);
    h.flush().await;
    assert_eq!(*checks.lock().expect("lock"), vec![1]);
    assert_eq!(h.reviews(), 0);
    {
        let st = h.state.lock().expect("lock");
        assert_eq!(st.rounds.len(), 1);
        assert_eq!(st.rounds[0].notice.title, "Keep going · check 2 of 5");
        assert!(st.rounds[0].text.contains("keep going until this check passes: `npm test`"));
    }
    for _ in 0..4 {
        h.run_settles(false, false).await;
    }
    assert_eq!(*checks.lock().expect("lock"), vec![1, 2, 3, 4, 5]);
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("Check still failing after 5 checks"));
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 4);
    h.state.lock().expect("lock").busy = true;
    let _ = h.loop_inst.resume(CHAT).await.expect("ok");
    assert_eq!(h.goal().expect("g").rounds, 1);
    assert_eq!(h.goal().expect("g").max_rounds, 5);
}

/// ts: an /until goal set during an answer checks when it ends; a pass is done and a stopped check pauses
#[tokio::test]
async fn until_goal_set_during_answer_checks_when_done_and_stopped_pauses() {
    let result = Arc::new(Mutex::new(GoalCheckResult::Finished {
        passed: true,
        summary: "`npm test` passed".to_owned(),
        details: String::new(),
    }));
    let r_c = Arc::clone(&result);
    let h = Harness::new(true, None, Some(Arc::new(move |_| r_c.lock().expect("lock").clone())), None);
    h.state.lock().expect("lock").busy = true;
    let _ = h
        .loop_inst
        .set(
            CHAT,
            SetGoalInput {
                objective: "Keep going until `npm test` passes".to_owned(),
                source: GoalSource::Until,
                check: Some("npm test".to_owned()),
            },
        )
        .await
        .expect("ok");
    h.flush().await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    h.state.lock().expect("lock").busy = false;
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Done);
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("`npm test` passed"));

    *result.lock().expect("lock") =
        GoalCheckResult::Stopped { summary: "The check `npm test` was stopped before it finished".to_owned() };
    let _ = h
        .loop_inst
        .set(
            CHAT,
            SetGoalInput {
                objective: "Keep going until `npm test` passes".to_owned(),
                source: GoalSource::Until,
                check: Some("npm test".to_owned()),
            },
        )
        .await
        .expect("ok");
    h.flush().await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("The check `npm test` was stopped before it finished"));
    assert!(h.state.lock().expect("lock").rounds.is_empty());
}

/// ts: an /until goal is refused where its check can't run
#[tokio::test]
async fn until_goal_refused_where_check_cannot_run() {
    let h = Harness::new(
        true,
        None,
        Some(Arc::new(|_| GoalCheckResult::Stopped { summary: "x".to_owned() })),
        Some("Folder access is off for this chat."),
    );
    assert!(
        h.loop_inst
            .set(
                CHAT,
                SetGoalInput {
                    objective: "Keep going until `npm test` passes".to_owned(),
                    source: GoalSource::Until,
                    check: Some("npm test".to_owned()),
                }
            )
            .await
            .unwrap_err()
            .contains("Folder access is off")
    );
    assert_eq!(h.goal(), None);
}

/// ts: the window owning a round closing pauses the goal as closed, and its stopped run isn't read as the person's Stop
#[tokio::test]
async fn window_closing_pauses_as_chat_closed_not_person_stop() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").rounds, 2);
    h.loop_inst.window_closed(CHAT);
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::ChatClosed));
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("The chat was closed"));
    assert_eq!(
        h.state.lock().expect("lock").events.last(),
        Some(&GoalAnalyticsEvent::GoalSettled { outcome: "paused", rounds: "2-5" })
    );
    h.run_settles(true, false).await;
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::ChatClosed));
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
    h.loop_inst.window_closed(CHAT);
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
}

/// ts: a round off screen wanting the window shows on the goal until a round starts in a window
#[tokio::test]
async fn window_wanted_persists_until_window_round_starts() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Book the table".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.loop_inst.window_wanted(CHAT);
    assert_eq!(h.goal().expect("g").window_wanted, Some(true));
    let rev = h.goal().expect("g").revision;
    h.loop_inst.window_wanted(CHAT);
    assert_eq!(h.goal().expect("g").revision, rev);

    h.state.lock().expect("lock").review = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(GoalReviewOutcome::Verdict {
                verdict: GoalVerdict { verdict: GoalVerdictKind::Blocked, reason: "It needs the browser".to_owned() },
                via: GoalReviewPath::Continuation,
            })
        })
    });
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::NeedsYou);
    assert_eq!(h.goal().expect("g").window_wanted, Some(true));
    let settled_rev = h.goal().expect("g").revision;
    h.loop_inst.window_wanted(CHAT);
    assert_eq!(h.goal().expect("g").revision, settled_rev);
    let _ = h.loop_inst.resume(CHAT).await.expect("ok");
    h.loop_inst.window_round_started(CHAT);
    assert_eq!(h.goal().expect("g").window_wanted, None);
}

/// A round asks for the window on its own thread while the person presses Pause.
#[tokio::test]
async fn a_pause_is_never_overwritten_by_a_round_that_asks_for_the_window() {
    let h = Harness::default();
    for _ in 0..3_000 {
        let input = SetGoalInput { objective: "Book the table".to_owned(), source: GoalSource::Slash, check: None };
        h.loop_inst.set(CHAT, input).await.expect("ok");
        let both = std::sync::Barrier::new(2);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                both.wait();
                h.loop_inst.window_wanted(CHAT);
                h.loop_inst.window_round_started(CHAT);
            });
            both.wait();
            h.loop_inst.pause(CHAT);
        });
        assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
        h.loop_inst.clear(CHAT);
    }
}

/// ts: a run that settles during a review replaces it: Stop pauses the goal, and the stale verdict starts nothing
#[tokio::test]
async fn run_settling_during_review_replaces_it_stop_wins() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let (senders, _, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    h.run_settles(false, false).await;
    assert_eq!(senders.lock().expect("lock").len(), 1);

    h.run_settles(true, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Stopped));
    let _ = senders.lock().expect("lock").remove(0).send(continue_with("Keep going"));
    h.flush().await;
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
}

/// ts: a run that settles during a review is reviewed again: the earlier review's Done, from before that run, is dropped
#[tokio::test]
async fn run_settling_during_review_drops_earlier_done() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let (senders, _, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    h.run_settles(false, false).await;
    h.run_settles(false, false).await;
    assert_eq!(senders.lock().expect("lock").len(), 2);

    let first = senders.lock().expect("lock").remove(0);
    let second = senders.lock().expect("lock").remove(0);
    let _ = first.send(GoalReviewOutcome::Verdict {
        verdict: GoalVerdict { verdict: GoalVerdictKind::Done, reason: "Shipped".to_owned() },
        via: GoalReviewPath::Continuation,
    });
    h.flush().await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);

    let _ = second.send(continue_with("The changelog is still missing"));
    h.flush().await;
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    assert_eq!(h.goal().expect("g").reason.as_deref(), Some("The changelog is still missing"));
}

/// ts: a step that throws pauses the goal and says so, instead of leaving it at work with nothing running
#[tokio::test]
async fn step_that_throws_pauses_goal() {
    for step in ["activity", "start", "context"] {
        let h = Harness::default();
        let _ = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        {
            let mut st = h.state.lock().expect("lock");
            match step {
                "activity" => st.throws_activity = true,
                "start" => st.throws_start = true,
                "context" => st.throws_context = true,
                _ => {}
            }
        }
        if step == "context" {
            let _ = h.loop_inst.pause(CHAT);
            let _ = h.loop_inst.resume(CHAT).await.expect("ok");
        } else {
            h.run_settles(false, false).await;
        }
        assert_eq!(h.goal().expect("g").status, GoalStatus::Paused, "{step}");
        assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Failed), "{step}");
        assert_eq!(h.state.lock().expect("lock").settled.len(), 1, "{step}");
        assert!(h.state.lock().expect("lock").rounds.is_empty(), "{step}");
    }

    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").review =
        Arc::new(|_, _, _| Box::pin(async { Err("The chat's provider is gone.".to_owned()) }));
    h.run_settles(false, false).await;
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Reviewer));
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
}

/// ts: a round still starting stops counting as current once the person pauses, clears or replaces the goal
#[tokio::test]
async fn round_starting_becomes_not_current_on_pause_clear_replace() {
    for action in ["pause", "clear", "replace"] {
        let h = Harness::default();
        let _ = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        let notify = Arc::new(Notify::new());
        h.state.lock().expect("lock").hold_start = Some(Arc::clone(&notify));
        h.settle(false, false);
        h.flush().await;
        let is_current = h.state.lock().expect("lock").round_current[0].clone();
        assert!(is_current(), "{action}");
        match action {
            "pause" => {
                let _ = h.loop_inst.pause(CHAT);
            }
            "clear" => h.loop_inst.clear(CHAT),
            _ => {
                let _ = h
                    .loop_inst
                    .set(
                        CHAT,
                        SetGoalInput { objective: "Something else".to_owned(), source: GoalSource::Slash, check: None },
                    )
                    .await
                    .expect("ok");
            }
        }
        assert!(!is_current(), "{action}");
        notify.notify_waiters();
        h.flush().await;
    }
}

/// ts: a notice round counts as a round: a job that keeps ending can't run past the round limit
#[tokio::test]
async fn notice_round_counts_toward_round_limit() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    assert!(matches!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, Some(StartTurnResult::Started { .. })));
    assert_eq!(h.goal().expect("g").rounds, 2);

    h.state.lock().expect("lock").notice_start = GoalRoundStart::Busy;
    assert_eq!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, Some(StartTurnResult::Busy));
    assert_eq!(h.goal().expect("g").rounds, 2);
    h.state.lock().expect("lock").notice_start = GoalRoundStart::Started;

    for _ in 3..=GOAL_MAX_ROUNDS {
        let _ = h.loop_inst.notice_round(CHAT, Some(bg_news())).await;
    }
    assert_eq!(h.goal().expect("g").rounds, GOAL_MAX_ROUNDS);
    let started = h.state.lock().expect("lock").notice_rounds.len();
    assert_eq!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, None);
    assert_eq!(h.state.lock().expect("lock").notice_rounds.len(), started);
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::RoundLimit));
    assert_eq!(h.state.lock().expect("lock").settled.len(), 1);
}

/// ts: a newer run settling while a round starts makes that round stale at once, and its count is given back
#[tokio::test]
async fn newer_run_settling_while_round_starts_uncounts_and_makes_stale() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let notify = Arc::new(Notify::new());
    h.state.lock().expect("lock").hold_start = Some(Arc::clone(&notify));
    h.settle(false, false);
    h.flush().await;
    assert_eq!(h.goal().expect("g").rounds, 2);
    let first = h.state.lock().expect("lock").round_current[0].clone();

    h.settle(true, false);
    assert!(!first());
    assert_eq!(h.goal().expect("g").rounds, 1);
    notify.notify_waiters();
    h.flush().await;
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(h.goal().expect("g").cause, Some(GoalCause::Stopped));
}

/// ts: a round dropped for a newer run's look is counted once: only the round that starts counts
#[tokio::test]
async fn round_dropped_for_newer_look_counted_once() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let notify = Arc::new(Notify::new());
    h.state.lock().expect("lock").hold_start = Some(Arc::clone(&notify));
    h.settle(false, false);
    h.flush().await;
    assert_eq!(h.state.lock().expect("lock").round_current.len(), 1);
    h.settle(false, false);
    h.flush().await;
    assert_eq!(h.state.lock().expect("lock").round_current.len(), 2);
    notify.notify_waiters();
    h.flush().await;
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: a notice round whose chat can't be read leaves the notice saved and the goal at work
#[tokio::test]
async fn notice_round_unreadable_chat_keeps_goal_active() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").throws_notice_context = true;
    let res = h.loop_inst.notice_round(CHAT, Some(bg_news())).await;
    assert!(matches!(res, Some(StartTurnResult::Unavailable { .. })));
    assert!(h.state.lock().expect("lock").notice_rounds.is_empty());
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    assert_eq!(h.goal().expect("g").rounds, 1);
}

/// ts: an /until goal's notice rounds spend none of its checks: only the checks count
#[tokio::test]
async fn until_goal_notice_rounds_spend_no_checks() {
    let checks = Arc::new(Mutex::new(Vec::<u32>::new()));
    let ch_c = Arc::clone(&checks);
    let h = Harness::new(
        true,
        None,
        Some(Arc::new(move |goal| {
            ch_c.lock().expect("lock").push(goal.rounds);
            GoalCheckResult::Finished {
                passed: false,
                summary: "`npm test` failed (exit code 1)".to_owned(),
                details: String::new(),
            }
        })),
        None,
    );
    h.state.lock().expect("lock").busy = true;
    let _ = h
        .loop_inst
        .set(
            CHAT,
            SetGoalInput {
                objective: "Keep going until `npm test` passes".to_owned(),
                source: GoalSource::Until,
                check: Some("npm test".to_owned()),
            },
        )
        .await
        .expect("ok");
    h.state.lock().expect("lock").busy = false;
    for _ in 0..8 {
        assert!(matches!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, Some(StartTurnResult::Started { .. })));
    }
    assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    assert_eq!(h.goal().expect("g").rounds, 1);
    assert!(checks.lock().expect("lock").is_empty());
    h.run_settles(false, false).await;
    assert_eq!(*checks.lock().expect("lock"), vec![1]);
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: a look that backs off for a busy chat looks again once it is idle, even if no run settles
#[tokio::test]
async fn busy_look_relooks_when_idle() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").busy = true;
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), 0);
    h.become_idle().await;
    assert_eq!(h.reviews(), 1);
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: a round that found the chat busy is given back and tried again once the chat is idle
#[tokio::test]
async fn busy_round_uncounted_and_retried_when_idle() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let st_c = Arc::clone(&h.state);
    h.state.lock().expect("lock").review = Arc::new(move |goal, _, _| {
        let st_c = Arc::clone(&st_c);
        Box::pin(async move {
            st_c.lock().expect("lock").busy = true;
            Ok(continue_with(&format!("Next step {}", goal.rounds)))
        })
    });
    h.run_settles(false, false).await;
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.goal().expect("g").rounds, 1);

    h.state.lock().expect("lock").review =
        Arc::new(|goal, _, _| Box::pin(async move { Ok(continue_with(&format!("Next step {}", goal.rounds))) }));
    h.become_idle().await;
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: a look waiting for an idle chat is dropped when a run settles or the person pauses
#[tokio::test]
async fn waiting_relook_dropped_on_settle_or_pause() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").busy = true;
    h.run_settles(false, false).await;
    h.state.lock().expect("lock").busy = false;
    h.run_settles(false, false).await;
    assert_eq!(h.reviews(), 1);
    h.become_idle().await;
    assert_eq!(h.reviews(), 1);

    let paused = Harness::default();
    let _ = paused
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    paused.state.lock().expect("lock").busy = true;
    paused.run_settles(false, false).await;
    let _ = paused.loop_inst.pause(CHAT);
    paused.become_idle().await;
    assert_eq!(paused.reviews(), 0);
    assert!(paused.state.lock().expect("lock").rounds.is_empty());
}

/// ts: news during a review drops that review: its verdict is stale, and the notice round is the one counted
#[tokio::test]
async fn news_during_review_drops_review_and_counts_notice_round() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let (senders, signals, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    h.run_settles(false, false).await;
    assert_eq!(senders.lock().expect("lock").len(), 1);

    assert!(matches!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, Some(StartTurnResult::Started { .. })));
    assert!(signals.lock().expect("lock")[0].is_cancelled());
    let _ = senders.lock().expect("lock").remove(0).send(continue_with("Keep going"));
    h.flush().await;
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.state.lock().expect("lock").notice_rounds, vec!["job ended".to_owned()]);
    assert_eq!(h.goal().expect("g").rounds, 2);
}

/// ts: while the loop checks a goal between rounds it holds the computer awake, and lets go after
#[tokio::test]
async fn looking_holds_keep_awake_and_releases_after() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    assert!(h.loop_inst.looking().is_empty());
    let (senders, _, rev) = held_review();
    h.state.lock().expect("lock").review = rev;
    let before = h.looking_changes.load(Ordering::SeqCst);
    h.run_settles(false, false).await;
    assert_eq!(h.loop_inst.looking(), vec![CHAT.to_owned()]);
    assert!(h.looking_changes.load(Ordering::SeqCst) > before);

    let _ = senders.lock().expect("lock").remove(0).send(GoalReviewOutcome::Verdict {
        verdict: GoalVerdict { verdict: GoalVerdictKind::Done, reason: "Shipped".to_owned() },
        via: GoalReviewPath::Continuation,
    });
    h.flush().await;
    assert!(h.loop_inst.looking().is_empty());
}

/// ts: news that drops a review but whose round doesn't start leaves the goal looked at again, not stuck at Working
#[tokio::test]
async fn failed_notice_round_after_dropping_review_relooks_when_idle() {
    for failure in [GoalRoundStart::Unavailable, GoalRoundStart::Busy] {
        let h = Harness::default();
        let _ = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        let (senders, _, rev) = held_review();
        h.state.lock().expect("lock").review = rev;
        h.run_settles(false, false).await;
        h.state.lock().expect("lock").notice_start = failure;
        let res = h.loop_inst.notice_round(CHAT, Some(bg_news())).await;
        match failure {
            GoalRoundStart::Busy => assert_eq!(res, Some(StartTurnResult::Busy)),
            _ => assert!(matches!(res, Some(StartTurnResult::Unavailable { .. }))),
        }
        let _ = senders.lock().expect("lock").remove(0).send(continue_with("Keep going"));
        h.flush().await;
        assert!(h.state.lock().expect("lock").rounds.is_empty());
        assert_eq!(h.goal().expect("g").rounds, 1);

        h.state.lock().expect("lock").review =
            Arc::new(|goal, _, _| Box::pin(async move { Ok(continue_with(&format!("Next step {}", goal.rounds))) }));
        h.become_idle().await;
        assert_eq!(h.reviews(), 2);
        assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
        assert_eq!(h.goal().expect("g").status, GoalStatus::Active);
    }

    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").throws_notice_context = true;
    assert!(matches!(h.loop_inst.notice_round(CHAT, Some(bg_news())).await, Some(StartTurnResult::Unavailable { .. })));
    h.state.lock().expect("lock").throws_notice_context = false;
    h.become_idle().await;
    assert_eq!(h.reviews(), 1);
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);
}

/// ts: a 30-minute watchdog pauses a waiting goal, and starting a round or changing the goal cancels it
#[tokio::test]
async fn thirty_minute_watchdog_pauses_waiting_goal_and_cancels_on_change() {
    let waiting = Harness::default();
    let _ = waiting
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Wait for CI".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    {
        let mut st = waiting.state.lock().expect("lock");
        st.jobs = true;
        st.review = Arc::new(|_, _, _| {
            Box::pin(async {
                Ok(GoalReviewOutcome::Verdict {
                    verdict: GoalVerdict { verdict: GoalVerdictKind::Wait, reason: "Waiting on tests".to_owned() },
                    via: GoalReviewPath::Continuation,
                })
            })
        });
    }
    waiting.run_settles(false, false).await;
    assert_eq!(waiting.active_timers(), 1);
    waiting.tick(GOAL_WAIT_LIMIT_MS - 1);
    waiting.fire_due_timers().await;
    assert_eq!(waiting.goal().expect("g").status, GoalStatus::Active);
    waiting.tick(1);
    waiting.fire_due_timers().await;
    assert_eq!(waiting.goal().expect("g").status, GoalStatus::Paused);
    assert_eq!(waiting.goal().expect("g").cause, Some(GoalCause::WaitLimit));
    assert_eq!(waiting.state.lock().expect("lock").settled.len(), 1);
    assert_eq!(waiting.active_timers(), 0);

    let helper = Harness::default();
    let _ = helper
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Wait for helper".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    helper.state.lock().expect("lock").helper = true;
    helper.run_settles(false, false).await;
    assert_eq!(helper.active_timers(), 1);
    helper.state.lock().expect("lock").helper = false;
    helper.run_settles(false, false).await;
    assert_eq!(helper.active_timers(), 0);

    for action in ["replace", "pause", "clear", "delete", "shutdown"] {
        let h = Harness::default();
        let _ = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Wait for helper".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        h.state.lock().expect("lock").helper = true;
        h.run_settles(false, false).await;
        assert_eq!(h.active_timers(), 1, "{action}");
        match action {
            "replace" => {
                let _ = h
                    .loop_inst
                    .set(
                        CHAT,
                        SetGoalInput { objective: "Different goal".to_owned(), source: GoalSource::Slash, check: None },
                    )
                    .await
                    .expect("ok");
            }
            "pause" => {
                let _ = h.loop_inst.pause(CHAT);
            }
            "clear" => h.loop_inst.clear(CHAT),
            "delete" => h.loop_inst.delete_chat(CHAT),
            _ => h.loop_inst.shutdown(),
        }
        assert_eq!(h.active_timers(), 0, "{action}");
    }
}

/// ts: replacing, pausing, or clearing a goal while noticeRound starts never clobbers or relooks the replacement
#[tokio::test]
async fn replacing_pausing_clearing_during_notice_round_never_clobbers() {
    for action in ["pause", "clear", "replace"] {
        let h = Harness::default();
        let _ = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Old goal".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        let notify = Arc::new(Notify::new());
        h.state.lock().expect("lock").hold_notice_start = Some(Arc::clone(&notify));
        let loop_c = Arc::clone(&h.loop_inst);
        let pending = tokio::spawn(async move { loop_c.notice_round(CHAT, Some(bg_news())).await });
        h.flush().await;
        let is_cur = h.state.lock().expect("lock").notice_current[0].clone();
        assert!(is_cur(), "{action}");

        match action {
            "pause" => {
                let _ = h.loop_inst.pause(CHAT);
            }
            "clear" => h.loop_inst.clear(CHAT),
            _ => {
                let _ = h
                    .loop_inst
                    .set(
                        CHAT,
                        SetGoalInput { objective: "Fresh goal".to_owned(), source: GoalSource::Slash, check: None },
                    )
                    .await
                    .expect("ok");
            }
        }
        assert!(!is_cur(), "{action}");
        notify.notify_waiters();
        let res = pending.await.expect("join");
        assert!(matches!(res, Some(StartTurnResult::Unavailable { .. })), "{action}");
        assert_eq!(h.idle_waiters_count(), 0, "{action}");
        h.become_idle().await;
        assert_eq!(h.reviews(), 0, "{action}");
        if action == "replace" {
            assert_eq!(h.goal().expect("g").objective, "Fresh goal");
            assert_eq!(h.goal().expect("g").rounds, 1);
        }
    }
}

/// ts: a relook that wakes while the chat is still busy waits again, and shutdown drops pending relooks
#[tokio::test]
async fn relook_waking_while_busy_waits_again_and_shutdown_drops() {
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    h.state.lock().expect("lock").busy = true;
    h.run_settles(false, false).await;
    assert_eq!(h.idle_waiters_count(), 1);
    h.pulse_idle_waiters().await;
    assert_eq!(h.reviews(), 0);
    assert_eq!(h.idle_waiters_count(), 1);
    h.become_idle().await;
    assert_eq!(h.reviews(), 1);
    assert_eq!(h.state.lock().expect("lock").rounds.len(), 1);

    let stopping = Harness::default();
    let _ = stopping
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    stopping.state.lock().expect("lock").busy = true;
    stopping.run_settles(false, false).await;
    stopping.loop_inst.shutdown();
    stopping.become_idle().await;
    assert_eq!(stopping.reviews(), 0);
}

/// ts: pausing and resuming the same goal while noticeRound awaits fallbackContext fences the stale notice
#[tokio::test]
async fn pause_and_resume_while_awaiting_fallback_context_fences_stale_notice() {
    for outcome in ["context", "empty", "reject"] {
        let h = Harness::default();
        let initial = h
            .loop_inst
            .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
            .await
            .expect("ok");
        let (tx, rx) = oneshot::channel::<Result<Option<OwedTurnContext>, String>>();
        let rx_slot = Arc::new(Mutex::new(Some(rx)));
        h.state.lock().expect("lock").fallback_override = Some(Arc::new(move || {
            let rx = rx_slot.lock().expect("lock").take();
            Box::pin(async move {
                match rx {
                    Some(r) => r.await.unwrap_or(Ok(None)),
                    None => Ok(Some(default_ctx())),
                }
            })
        }));

        let loop_c = Arc::clone(&h.loop_inst);
        let pending = tokio::spawn(async move { loop_c.notice_round(CHAT, Some(bg_news())).await });
        h.flush().await;

        let _ = h.loop_inst.pause(CHAT);
        h.state.lock().expect("lock").busy = true;
        let resumed = h.loop_inst.resume(CHAT).await.expect("ok").expect("some");
        assert_eq!(resumed.id, initial.id, "{outcome}");
        assert_eq!(resumed.status, GoalStatus::Active, "{outcome}");
        assert!(resumed.revision > initial.revision, "{outcome}");
        let resumed_rev = resumed.revision;

        match outcome {
            "context" => {
                let _ = tx.send(Ok(Some(default_ctx())));
            }
            "empty" => {
                let _ = tx.send(Ok(None));
            }
            _ => {
                let _ = tx.send(Err("The chat file could not be read.".to_owned()));
            }
        }

        assert_eq!(pending.await.expect("join"), None, "{outcome}");
        assert!(h.state.lock().expect("lock").notice_rounds.is_empty(), "{outcome}");
        assert_eq!(h.goal().expect("g").id, initial.id, "{outcome}");
        assert_eq!(h.goal().expect("g").revision, resumed_rev, "{outcome}");
        assert_eq!(h.goal().expect("g").rounds, 1, "{outcome}");
        assert_eq!(h.idle_waiters_count(), 0, "{outcome}");
        h.become_idle().await;
        assert_eq!(h.reviews(), 0, "{outcome}");
    }

    // Capturing the revision fence after dropLook() still lets a current notice proceed.
    let h = Harness::default();
    let _ = h
        .loop_inst
        .set(CHAT, SetGoalInput { objective: "Ship it".to_owned(), source: GoalSource::Slash, check: None })
        .await
        .expect("ok");
    let release_start = Arc::new(Notify::new());
    h.state.lock().expect("lock").hold_start = Some(Arc::clone(&release_start));
    h.loop_inst.run_settled(GoalRunSettled {
        chat_id: CHAT.to_owned(),
        stream_id: "s".to_owned(),
        context: None,
        stopped: false,
        failed: false,
    });
    h.flush().await;
    assert_eq!(h.state.lock().expect("lock").round_current.len(), 1);
    assert_eq!(h.goal().expect("g").rounds, 2);

    let (tx, rx) = oneshot::channel::<Result<Option<OwedTurnContext>, String>>();
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    h.state.lock().expect("lock").fallback_override = Some(Arc::new(move || {
        let rx = rx_slot.lock().expect("lock").take();
        Box::pin(async move {
            match rx {
                Some(r) => r.await.unwrap_or(Ok(None)),
                None => Ok(Some(default_ctx())),
            }
        })
    }));

    let loop_c = Arc::clone(&h.loop_inst);
    let pending = tokio::spawn(async move { loop_c.notice_round(CHAT, Some(bg_news())).await });
    h.flush().await;
    assert_eq!(h.goal().expect("g").rounds, 1);
    let _ = tx.send(Ok(Some(default_ctx())));
    let started = pending.await.expect("join");
    release_start.notify_waiters();
    h.flush().await;
    assert!(matches!(started, Some(StartTurnResult::Started { .. })));
    assert_eq!(h.state.lock().expect("lock").notice_rounds, vec!["job ended".to_owned()]);
    assert!(h.state.lock().expect("lock").rounds.is_empty());
    assert_eq!(h.goal().expect("g").rounds, 2);

    // Silence unused helper warning
    let _ = make_goal_notice("t", "s");
    let _ = AtomicBool::new(false);
}
