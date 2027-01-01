//! What a failed provider call costs and tells the person (origin/main #1127), plus the issue
//! doubles the cost-recovery tests share.
//!
//! port-of: main/services/bot-runtime/bot-execution.test.ts

use super::*;

/// An issue sink with `BotIssueService`'s one-open-card-per-key rule.
#[derive(Default)]
pub(super) struct OpenIssueSink {
    pub(super) open: Mutex<HashMap<String, String>>,
    raised: Mutex<Vec<BotIssueRaise>>,
}

impl BotExecutionIssueSink for OpenIssueSink {
    fn raise(&self, input: &BotIssueRaise) -> BoxFuture<Result<(), String>> {
        self.open
            .lock()
            .unwrap()
            .entry(input.dedupe_key.clone())
            .or_insert_with(|| format!("issue:{}", input.dedupe_key));
        self.raised.lock().unwrap().push(input.clone());
        Box::pin(async { Ok(()) })
    }

    fn resolve(
        &self,
        _bot_id: &str,
        dedupe_key: &str,
        _resolution: BotIssueResolution,
    ) -> BoxFuture<Result<bool, String>> {
        let removed = self.open.lock().unwrap().remove(dedupe_key).is_some();
        Box::pin(async move { Ok(removed) })
    }
}

pub(super) struct SpendingPendingPort(pub(super) Arc<SpendingService>);

impl BotExecutionPendingDispatchPort for SpendingPendingPort {
    fn pending_dispatch(&self, owner: SpendingDispatchOwner) -> BoxFuture<Result<Option<String>, String>> {
        let pending = self.0.pending_dispatch(&to_limits_spending_owner(&owner));
        Box::pin(async move { Ok(pending.map_err(|error| error.to_string())?.map(|input| input.dispatch_id)) })
    }
}

struct Turn {
    _dir: tempfile::TempDir,
    session: BotExecutionSession,
    spending: Arc<SpendingService>,
    document: Arc<Mutex<SpendingDocument>>,
    issues: Arc<OpenIssueSink>,
    reported: Arc<AtomicUsize>,
    port: Arc<TestPort>,
}

/// A metered Bot whose first provider request fails with `error`.
async fn failing_turn(error: &str) -> Turn {
    failing_turn_of(error, true).await
}

/// The same, of a provider whose answers count toward a limit or not.
async fn failing_turn_of(error: &str, counts: bool) -> Turn {
    let dir = tempfile::tempdir().unwrap();
    let document = Arc::new(Mutex::new(SpendingDocument::default()));
    let spending = make_spending(Arc::clone(&document), 5.0, 5.0);
    let transport = ScriptedTransport::new();
    let mut failed = make_msg("", 0.0, StopReason::Error);
    failed.error_message = Some(error.to_owned());
    transport.push_msg(failed);
    let port = TestPort::new(transport, Some(Arc::clone(&spending)));
    port.counts_spend.store(counts, Ordering::SeqCst);

    let issues = Arc::new(OpenIssueSink::default());
    let lifecycle = create_bot_execution_issues(
        Arc::clone(&issues) as Arc<dyn BotExecutionIssueSink>,
        Arc::new(SpendingPendingPort(Arc::clone(&spending))),
        BotExecutionIssueOptions::default(),
    );
    let reported = Arc::new(AtomicUsize::new(0));
    let mut options = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
    let blocked = lifecycle.clone();
    options.on_blocked = Some(Arc::new(move |bot_id, claim, message, kind| {
        let blocked = blocked.clone();
        assert_eq!(kind, "spending_unknown");
        Box::pin(async move {
            blocked.blocked(&bot_id, &claim, &message, BotExecutionBlockKind::SpendingUnknown, None).await.unwrap();
        })
    }));
    let reports = Arc::clone(&reported);
    options.provider_error = Some(Arc::new(move |bot_id, claim, message| {
        let (lifecycle, reports) = (lifecycle.clone(), Arc::clone(&reports));
        Box::pin(async move {
            reports.fetch_add(1, Ordering::SeqCst);
            lifecycle.provider_error(&bot_id, &claim, &message).await
        })
    }));
    let session = BotExecutionSession::open(options).await.unwrap();
    Turn { _dir: dir, session, spending, document, issues, reported, port }
}

/// ts: fresh 401 invalid-key rejection settles at $0 and surfaces the real error instead of locking in unknown cost
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_401_rejection_settles_at_zero_and_surfaces_the_real_error() {
    let error = r#"401: {"message":"Authentication Fails, Your api key: ****d974 is invalid (request_id: 4616a3e2)","type":"authentication_error","param":null,"code":"invalid_request_error"}"#;
    let turn = failing_turn(error).await;
    let sent = turn.session.send(BotExecutionSendInput::new("A", "test")).await.unwrap();
    let outcome = turn.session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(
        matches!(&outcome, BotExecutionReplyOutcome::Failed { detail: Some(detail), .. } if detail == error),
        "{outcome:?}"
    );
    assert_eq!(turn.session.routine_state().unwrap(), BotExecutionRoutineState::Idle);
    let owner = SpendingOwner {
        scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
        budget_scopes: None,
    };
    assert!(turn.spending.pending_dispatch(&owner).unwrap().is_none());
    {
        let document = turn.document.lock().unwrap();
        let receipts: Vec<_> = document.dispatches.as_ref().unwrap().values().collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].state, DispatchState::Recorded);
        assert_eq!(receipts[0].cost_usd, Some(0.0));
    }

    wait_for(|| !turn.issues.raised.lock().unwrap().is_empty(), "the provider error card").await;
    {
        let raised = turn.issues.raised.lock().unwrap();
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].dedupe_key, "execution-error:providers");
        assert_eq!(raised[0].title, "Provider sign-in or API key failed");
        assert_eq!(
            raised[0].body,
            "401: Authentication Fails, Your api key: ****d974 is invalid (request_id: 4616a3e2)"
        );
    }
    turn.session.shutdown().await;
}

/// ts: ambiguous 500 provider error still blocks on unknown cost while surfacing the formatted provider error
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ambiguous_500_still_blocks_on_unknown_cost_while_surfacing_the_provider_error() {
    let turn =
        failing_turn(r#"500: {"message":"litellm.InternalServerError: OpenAIException - Connection error."}"#).await;
    turn.session.send(BotExecutionSendInput::new("A", "test")).await.unwrap();
    turn.session.wait_until_interrupted(2_000).await.unwrap();
    assert!(turn.session.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
    {
        let raised = turn.issues.raised.lock().unwrap();
        assert_eq!(raised.len(), 1);
        assert_eq!(
            raised[0].body,
            format!(
                "500: litellm.InternalServerError: OpenAIException - Connection error. — {SPENDING_UNKNOWN_RESUME_MESSAGE}"
            )
        );
    }
    assert_eq!(turn.reported.load(Ordering::SeqCst), 0, "an unsettled failure is told by its cost card only");
    turn.session.shutdown().await;
}

/// rust-only: a bare `413` is a refusal that cost nothing, so the turn ends instead of asking about a cost
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_413_is_no_question_of_cost() {
    let turn = failing_turn("413 status code (no body)").await;
    let sent = turn.session.send(BotExecutionSendInput::new("A", "test")).await.unwrap();
    let outcome = turn.session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(matches!(outcome, BotExecutionReplyOutcome::Failed { .. }), "{outcome:?}");
    assert_eq!(turn.port.sealed_evidence.lock().unwrap()[0].reported_cost_usd, Some(0.0));
    turn.session.shutdown().await;
}

/// rust-only: what is saved with a failed answer of a free model says that it cost nothing, so a crash
/// before the answer is counted leaves no question of cost
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_answer_of_a_free_model_is_saved_as_free() {
    const ERROR: &str = "500: the model runner stopped";
    for (counts, saved) in [(false, Some(0.0)), (true, None)] {
        let turn = failing_turn_of(ERROR, counts).await;
        let sent = turn.session.send(BotExecutionSendInput::new("A", "test")).await.unwrap();
        if counts {
            turn.session.wait_until_interrupted(2_000).await.unwrap();
        } else {
            let outcome = turn.session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
            assert!(matches!(outcome, BotExecutionReplyOutcome::Failed { .. }), "{outcome:?}");
        }
        assert_eq!(turn.port.sealed_evidence.lock().unwrap()[0].reported_cost_usd, saved, "counts: {counts}");
        turn.session.shutdown().await;
    }
}
