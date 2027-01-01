//! port-of: main/handlers/goals.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_goals::{
    ActiveDocumentGuard, ClosedMidRound, GOAL_CLEAR_CHANNEL, GOAL_DECLINE_WINDOW_ROUND_CHANNEL,
    GOAL_DISMISS_PROPOSAL_CHANNEL, GOAL_GET_CHANNEL, GOAL_PAUSE_CHANNEL, GOAL_PROPOSAL_CHANNEL, GOAL_RESUME_CHANNEL,
    GOAL_SET_CHANNEL, GOAL_START_WINDOW_ROUND_CHANNEL, GOAL_VIEW_CHANNEL, GoalAnalyticsEvent, GoalCheckResult,
    GoalHandlers, GoalLoop, GoalLoopDeps, GoalProposalView, GoalProposals, GoalProposalsDeps, GoalRecordV1,
    GoalReviewOutcome, GoalRoundActivity, GoalRoundMessage, GoalRoundStart, GoalView, GoalWindowDocument,
    GoalWindowRoundRequest, GoalWindowRoundResult, GoalWindowRoundSettle, GoalWindowRounds, GoalWindowRoundsDeps,
    GoalWindowRoundsPort, GoalWindowView, OwedTurnContext, RoundStillCurrent, StartTurnResult, TimerCancel,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct FakeLoopDeps {
    rounds: Arc<Mutex<Vec<String>>>,
    checks: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl GoalLoopDeps for FakeLoopDeps {
    fn enabled(&self) -> bool {
        true
    }
    fn boot(&self) -> &str {
        "boot"
    }
    fn now(&self) -> i64 {
        1_000
    }
    fn new_id(&self) -> String {
        "goal-1".to_owned()
    }
    async fn delay(&self, _ms: u64, _signal: CancellationToken) -> Result<(), String> {
        Ok(())
    }
    fn set_timer(&self, _run: Box<dyn FnOnce() + Send>, _ms: u64) -> TimerCancel {
        Box::new(|| {})
    }
    fn persist(&self, _goals: Vec<GoalRecordV1>) {}
    fn on_change(&self, _chat_id: &str, _goal: Option<GoalView>) {}
    async fn eligibility(&self, chat_id: &str) -> Option<String> {
        if chat_id == "bot-chat" { Some("A Bot's chat can't have a goal.".to_owned()) } else { None }
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn helper_running(&self, _chat_id: &str) -> bool {
        false
    }
    fn jobs_running(&self, _chat_id: &str) -> bool {
        false
    }
    async fn round_activity(&self, _chat_id: &str) -> Result<GoalRoundActivity, String> {
        Ok(GoalRoundActivity { tool_calls: 1, new_text_chars: 0 })
    }
    async fn fallback_context(&self, _chat_id: &str) -> Result<Option<OwedTurnContext>, String> {
        Ok(Some(OwedTurnContext {
            provider_id: "anthropic".to_owned(),
            model: "claude".to_owned(),
            ..OwedTurnContext::default()
        }))
    }
    async fn review(
        &self,
        _goal: GoalRecordV1,
        _allow_wait: bool,
        _signal: CancellationToken,
    ) -> Result<GoalReviewOutcome, String> {
        Ok(GoalReviewOutcome::Cancelled)
    }
    fn supports_check(&self) -> bool {
        true
    }
    async fn run_check(&self, goal: GoalRecordV1, _signal: CancellationToken) -> Result<GoalCheckResult, String> {
        let cmd = goal.check.expect("check").command;
        self.checks.lock().expect("lock").push(cmd.clone());
        Ok(GoalCheckResult::Finished { passed: true, summary: format!("`{cmd}` passed"), details: String::new() })
    }
    async fn start_round(
        &self,
        chat_id: &str,
        _context: OwedTurnContext,
        _round: GoalRoundMessage,
        _is_current: RoundStillCurrent,
    ) -> Result<GoalRoundStart, String> {
        self.rounds.lock().expect("lock").push(chat_id.to_owned());
        Ok(GoalRoundStart::Started)
    }
    async fn start_notice_round(
        &self,
        _chat_id: &str,
        _context: OwedTurnContext,
        _notice: Option<GoalRoundMessage>,
        _is_current: RoundStillCurrent,
    ) -> Result<StartTurnResult, String> {
        Ok(StartTurnResult::Busy)
    }
    async fn wait_for_idle(&self, _chat_id: &str, signal: CancellationToken) -> Result<(), String> {
        signal.cancelled().await;
        Ok(())
    }
    fn report(&self, _event: GoalAnalyticsEvent) {}
}

struct FakeGuard;
impl ActiveDocumentGuard for FakeGuard {
    fn assert_active(&self, sender: &str) -> Result<(), String> {
        if sender == "inactive" {
            Err("Goal changes require the active application document.".to_owned())
        } else {
            Ok(())
        }
    }
}

struct SimpleProposalDeps;
#[async_trait]
impl GoalProposalsDeps for SimpleProposalDeps {
    fn now(&self) -> i64 {
        7
    }
    fn on_change(&self, _chat_id: &str, _proposal: Option<GoalProposalView>) {}
    async fn refusal(&self, _chat_id: &str) -> Option<String> {
        None
    }
}

fn setup() -> (GoalHandlers, Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<String>>>, Arc<GoalProposals>) {
    let rounds = Arc::new(Mutex::new(Vec::new()));
    let checks = Arc::new(Mutex::new(Vec::new()));
    let loop_inst = GoalLoop::new(Arc::new(FakeLoopDeps { rounds: Arc::clone(&rounds), checks: Arc::clone(&checks) }));
    let proposals = Arc::new(GoalProposals::new(Arc::new(SimpleProposalDeps)));
    let handlers = GoalHandlers::new(
        Arc::new(loop_inst),
        Arc::new(FakeGuard),
        Some(Arc::clone(&proposals) as Arc<dyn aiden_goals::GoalProposalsPort>),
        None,
    );
    (handlers, rounds, checks, proposals)
}

/// ts: set, get, pause, resume and clear drive the chat's goal
#[tokio::test]
async fn set_get_pause_resume_clear_drive_goal() {
    let (h, rounds, _, _) = setup();
    assert_eq!(h.invoke(GOAL_GET_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);

    let set = h
        .invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "objective": "Ship it", "source": "slash" }))
        .await
        .expect("ok");
    assert_eq!(set["status"], "active");
    assert_eq!(h.invoke(GOAL_GET_CHANNEL, "active", &json!("chat-1")).await.expect("ok")["objective"], "Ship it");

    assert_eq!(
        h.invoke(GOAL_PAUSE_CHANNEL, "active", &json!({ "chatId": "chat-1" })).await.expect("ok")["status"],
        "paused"
    );
    let resumed = h.invoke(GOAL_RESUME_CHANNEL, "active", &json!({ "chatId": "chat-1" })).await.expect("ok");
    assert_eq!(resumed["status"], "active");
    assert_eq!(resumed["rounds"], 1);
    assert_eq!(*rounds.lock().expect("lock"), vec!["chat-1".to_owned()]);

    let _ = h.invoke(GOAL_CLEAR_CHANNEL, "active", &json!({ "chatId": "chat-1" })).await.expect("ok");
    assert_eq!(h.invoke(GOAL_GET_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);
}

/// ts: changes are refused from an inactive document, for malformed input, a phone source, or an ineligible chat
#[tokio::test]
async fn changes_refused_for_inactive_malformed_phone_ineligible() {
    let (h, _, _, _) = setup();
    assert!(
        h.invoke(
            GOAL_SET_CHANNEL,
            "inactive",
            &json!({ "chatId": "chat-1", "objective": "Ship it", "source": "slash" })
        )
        .await
        .unwrap_err()
        .contains("active application document")
    );
    assert!(
        h.invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "", "objective": "Ship it", "source": "slash" }))
            .await
            .unwrap_err()
            .contains("Invalid chat")
    );
    assert!(
        h.invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "objective": 7, "source": "slash" }))
            .await
            .unwrap_err()
            .contains("Say what the goal is")
    );
    assert!(
        h.invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "objective": "Ship it", "source": "phone" }))
            .await
            .unwrap_err()
            .contains("Invalid goal source")
    );
    assert!(
        h.invoke(
            GOAL_SET_CHANNEL,
            "active",
            &json!({ "chatId": "bot-chat", "objective": "Ship it", "source": "menu" })
        )
        .await
        .unwrap_err()
        .contains("Bot's chat")
    );
    assert!(h.invoke(GOAL_PAUSE_CHANNEL, "active", &json!("chat-1")).await.unwrap_err().contains("Invalid request"));
    assert_eq!(h.invoke(GOAL_GET_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);
}

/// ts: /until sets a goal checked by its command, which runs at once in an idle chat
#[tokio::test]
async fn until_sets_command_goal_and_runs_immediately_when_idle() {
    let (h, _, checks, _) = setup();
    let set = h
        .invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "source": "until", "check": "  npm test  " }))
        .await
        .expect("ok");
    assert_eq!(set["objective"], "Keep going until npm test passes");
    assert_eq!(set["maxRounds"], 5);
    assert_eq!(set["check"]["command"], "npm test");
    assert_eq!(set["source"], "until");

    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(*checks.lock().expect("lock"), vec!["npm test".to_owned()]);
    assert_eq!(h.invoke(GOAL_GET_CHANNEL, "active", &json!("chat-1")).await.expect("ok")["status"], "done");
    assert!(
        h.invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "source": "until", "check": "  " }))
            .await
            .unwrap_err()
            .contains("Name the check")
    );
    assert!(
        h.invoke(GOAL_SET_CHANNEL, "active", &json!({ "chatId": "chat-1", "source": "until", "check": "a\nb" }))
            .await
            .unwrap_err()
            .contains("one command line")
    );
}

struct WrDeps {
    tokens: AtomicUsize,
}
impl GoalWindowRoundsDeps<u32> for WrDeps {
    fn new_token(&self) -> String {
        format!("tok-{}", self.tokens.fetch_add(1, Ordering::SeqCst) + 1)
    }
    fn screen_locked(&self) -> bool {
        false
    }
    fn set_timer(&self, _run: Box<dyn FnOnce() + Send>, _ms: u64) -> TimerCancel {
        Box::new(|| {})
    }
    fn closed_mid_round(&self, _round: ClosedMidRound<u32>) {}
}

struct SenderDoc {
    id: String,
    sent: Arc<Mutex<BTreeMap<String, Vec<GoalWindowRoundRequest>>>>,
}
impl GoalWindowDocument for SenderDoc {
    fn document_id(&self) -> &str {
        &self.id
    }
    fn send(&self, request: GoalWindowRoundRequest) -> Result<(), String> {
        self.sent.lock().expect("lock").entry(self.id.clone()).or_default().push(request);
        Ok(())
    }
}

struct WrPort {
    rounds: Arc<GoalWindowRounds<u32>>,
    sent: Arc<Mutex<BTreeMap<String, Vec<GoalWindowRoundRequest>>>>,
    started: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl GoalWindowRoundsPort for WrPort {
    fn report(&self, sender: &str, view: GoalWindowView) -> Result<(), String> {
        self.rounds.report(Arc::new(SenderDoc { id: sender.to_owned(), sent: Arc::clone(&self.sent) }), view);
        Ok(())
    }
    async fn start(&self, sender: &str, token: &str, stream_id: &str) -> Result<StartTurnResult, String> {
        let claim = self
            .rounds
            .claim(token, sender)
            .ok_or_else(|| "This keep-going round is no longer waiting for this window.".to_owned())?;
        self.started.lock().expect("lock").push((claim.chat_id.clone(), stream_id.to_owned()));
        claim.settle(GoalWindowRoundSettle::Started { stream_id: stream_id.to_owned() });
        Ok(StartTurnResult::Started { stream_id: stream_id.to_owned(), message_id: None })
    }
    fn decline(&self, sender: &str, token: &str) -> Result<(), String> {
        self.rounds.decline(token, sender);
        Ok(())
    }
}

/// ts: a window reports its chat, takes the round it is offered on its own stream, and a declined round runs without it
#[tokio::test]
async fn window_reports_takes_offered_round_and_decline_falls_back() {
    let rounds = GoalWindowRounds::new(Arc::new(WrDeps { tokens: AtomicUsize::new(0) }));
    let sent = Arc::new(Mutex::new(BTreeMap::new()));
    let started = Arc::new(Mutex::new(Vec::new()));
    let loop_inst = GoalLoop::new(Arc::new(FakeLoopDeps {
        rounds: Arc::new(Mutex::new(Vec::new())),
        checks: Arc::new(Mutex::new(Vec::new())),
    }));
    let h = GoalHandlers::new(
        Arc::new(loop_inst),
        Arc::new(FakeGuard),
        None,
        Some(Arc::new(WrPort { rounds: Arc::clone(&rounds), sent: Arc::clone(&sent), started: Arc::clone(&started) })),
    );

    assert!(
        h.invoke(GOAL_VIEW_CHANNEL, "doc-a", &json!({ "chatId": "chat-1" }))
            .await
            .unwrap_err()
            .contains("Invalid view")
    );
    let _ = h.invoke(GOAL_VIEW_CHANNEL, "doc-a", &json!({ "chatId": "chat-1", "focused": true })).await.expect("ok");

    let r1 = Arc::clone(&rounds);
    let offered = tokio::spawn(async move { r1.offer("chat-1", 2).await });
    tokio::task::yield_now().await;
    let tok1 = sent.lock().expect("lock")["doc-a"][0].token.clone();
    assert_eq!(sent.lock().expect("lock")["doc-a"][0].chat_id, "chat-1");

    // The second reads as hidden text, which a helper's grant refuses (main/handlers/goals.ts:161).
    for bad in ["bad stream id!", "goal-c5d02fbc-9895-4b00-8411-000000000000"] {
        assert!(
            h.invoke(GOAL_START_WINDOW_ROUND_CHANNEL, "doc-a", &json!({ "token": tok1, "streamId": bad }))
                .await
                .unwrap_err()
                .contains("Invalid chat stream")
        );
    }
    assert!(
        h.invoke(GOAL_START_WINDOW_ROUND_CHANNEL, "doc-b", &json!({ "token": tok1, "streamId": "s-1" }))
            .await
            .unwrap_err()
            .contains("no longer waiting")
    );
    let res = h
        .invoke(GOAL_START_WINDOW_ROUND_CHANNEL, "doc-a", &json!({ "token": tok1, "streamId": "s-1" }))
        .await
        .expect("ok");
    assert_eq!(res, json!({ "streamId": "s-1", "accepted": true, "started": true }));
    assert_eq!(offered.await.expect("join"), GoalWindowRoundResult::Started);
    assert_eq!(*started.lock().expect("lock"), vec![("chat-1".to_owned(), "s-1".to_owned())]);

    let r2 = Arc::clone(&rounds);
    let next = tokio::spawn(async move { r2.offer("chat-1", 3).await });
    tokio::task::yield_now().await;
    let tok2 = sent.lock().expect("lock")["doc-a"][1].token.clone();
    let _ = h.invoke(GOAL_DECLINE_WINDOW_ROUND_CHANNEL, "doc-a", &json!({ "token": tok2 })).await.expect("ok");
    assert_eq!(next.await.expect("join"), GoalWindowRoundResult::NoWindow);

    let _ = h.invoke(GOAL_VIEW_CHANNEL, "doc-a", &json!({ "chatId": Value::Null, "focused": true })).await.expect("ok");
    assert_eq!(rounds.offer("chat-1", 4).await, GoalWindowRoundResult::NoWindow);
}

/// ts: a suggested goal is read and dismissed with Not now, and Start (a goal set from it) answers it
#[tokio::test]
async fn suggested_goal_read_dismissed_and_answered_on_set() {
    let (h, _, _, proposals) = setup();
    assert_eq!(h.invoke(GOAL_PROPOSAL_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);
    let _ = proposals.propose("chat-1", "Finish the migration").await.expect("ok");
    assert_eq!(
        h.invoke(GOAL_PROPOSAL_CHANNEL, "active", &json!("chat-1")).await.expect("ok"),
        json!({ "chatId": "chat-1", "objective": "Finish the migration", "proposedAt": 7 })
    );
    assert!(
        h.invoke(GOAL_DISMISS_PROPOSAL_CHANNEL, "inactive", &json!({ "chatId": "chat-1" }))
            .await
            .unwrap_err()
            .contains("active application document")
    );
    let _ = h.invoke(GOAL_DISMISS_PROPOSAL_CHANNEL, "active", &json!({ "chatId": "chat-1" })).await.expect("ok");
    assert_eq!(h.invoke(GOAL_PROPOSAL_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);

    let _ = proposals.propose("chat-1", "Finish the migration").await.expect("ok");
    let set = h
        .invoke(
            GOAL_SET_CHANNEL,
            "active",
            &json!({ "chatId": "chat-1", "objective": "Finish the migration", "source": "proposal" }),
        )
        .await
        .expect("ok");
    assert_eq!(set["source"], "proposal");
    assert_eq!(h.invoke(GOAL_PROPOSAL_CHANNEL, "active", &json!("chat-1")).await.expect("ok"), Value::Null);
}
