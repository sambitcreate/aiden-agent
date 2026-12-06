//! port-of: main/services/chat-owed-turns.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_approvals::run_approval::{
    GenerationApprovalInput, LegacyAccess, generation_approval_policy, legacy_access_of,
};
use aiden_approvals::workspace_tool_approval::{
    ConnectorFacts, RunModeGrants, WorkspaceToolApproval, WorkspaceToolApprovalInput, workspace_tool_approval,
};
use aiden_chat_orchestration::admission::{
    ActiveGenerations, AppendUserMessageError, AppendUserMessageMeta, ChatRunInputAdmission, ChatRunInputAdmissionDeps,
    ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult, InMemoryActiveGenerations, OwedChatInput, OwedInputHold,
    QueueBlocked, QueueDispatchError, QueueReceipt, RunInputGeneration, RunInputQueue, RunInputRejectionReason,
    RunInputStore,
};
use aiden_chat_orchestration::owed_turns::{
    ChatOwedTurns, OwedTurnContext, OwedTurnHost, OwedTurnPlan, OwedTurnRun, RunSettlement, owed_turn_start_request,
};
use aiden_json::{Value, json};
use async_trait::async_trait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "the registry is generic over origin; these name the other Stop paths")]
enum Origin {
    UserStop,
    ChatDeletion,
    ApplicationShutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Answered,
    Stopped,
}

type Context = OwedTurnContext;

fn context() -> Context {
    OwedTurnContext { model: "m".to_owned(), ..Context::default() }
}

struct TurnsHost {
    refuses: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    turns: Mutex<Vec<(OwedTurnPlan<Context, Origin>, Outcome)>>,
}

impl OwedTurnHost<Context, Origin> for TurnsHost {
    fn refuses(&self, chat_id: &str) -> bool {
        (self.refuses)(chat_id)
    }

    fn start(&self, plan: OwedTurnPlan<Context, Origin>) -> Result<(), String> {
        let outcome = if plan.stop_origin.is_some() { Outcome::Stopped } else { Outcome::Answered };
        self.turns.lock().unwrap().push((plan, outcome));
        Ok(())
    }
}

#[derive(Default)]
struct GenState {
    cancel_requested: bool,
    queue_open: bool,
}

struct HostGeneration {
    state: Mutex<GenState>,
    owed: ChatOwedTurns<Context, Origin>,
}

impl RunInputGeneration for HostGeneration {
    fn chat_id(&self) -> &str {
        "chat-1"
    }

    fn owner_document_id(&self) -> &str {
        "doc-1"
    }

    fn cancel_requested(&self) -> bool {
        self.state.lock().unwrap().cancel_requested
    }

    fn queue_admission_blocked(&self) -> Option<QueueBlocked> {
        None
    }

    fn queue_steer(
        &self,
        _message: &aiden_agent_core::AgentMessage,
        _visible: &str,
    ) -> Result<QueueReceipt, QueueDispatchError> {
        Ok(self.receipt(RunInputQueue::Steer))
    }

    fn queue_follow_up(
        &self,
        _message: &aiden_agent_core::AgentMessage,
        _visible: &str,
    ) -> Result<QueueReceipt, QueueDispatchError> {
        Ok(self.receipt(RunInputQueue::FollowUp))
    }

    fn hold_owed_turn(&self) -> Option<Box<dyn OwedInputHold>> {
        self.owed.hold("stream-1").map(|hold| Box::new(hold) as Box<dyn OwedInputHold>)
    }
}

impl HostGeneration {
    fn receipt(&self, queue: RunInputQueue) -> QueueReceipt {
        if self.state.lock().unwrap().queue_open {
            QueueReceipt::accepted(queue)
        } else {
            QueueReceipt::rejected(QueueBlocked::NotActive)
        }
    }

    fn close_queue(&self) {
        self.state.lock().unwrap().queue_open = false;
    }

    fn set_cancel_requested(&self, cancel: bool) {
        self.state.lock().unwrap().cancel_requested = cancel;
    }
}

struct Shared {
    during_save: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

struct FixtureStore {
    shared: Arc<Shared>,
    saved: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl RunInputStore for FixtureStore {
    async fn append_user_message(
        &self,
        _chat_id: &str,
        message: &aiden_chat_orchestration::RunInputMessage,
        meta: AppendUserMessageMeta<'_>,
    ) -> Result<(), AppendUserMessageError> {
        let _ = meta;
        let during_save = self.shared.during_save.lock().unwrap().clone();
        if let Some(during_save) = during_save {
            during_save();
        }
        self.saved.lock().unwrap().push(message.id.clone());
        Ok(())
    }

    async fn read_chat_message_ids(&self, _chat_id: &str) -> Result<Option<Vec<String>>, String> {
        Ok(None)
    }
}

struct Run {
    owed: ChatOwedTurns<Context, Origin>,
    active: Arc<InMemoryActiveGenerations>,
    generation: Arc<HostGeneration>,
    saved: Arc<Mutex<Vec<String>>>,
}

impl Run {
    /// What main does when the run finishes: record its outcome, end its ownership (every step
    /// runs, the first failure is rethrown), settle.
    fn finish_run(&self, committed: &[&str], cleanup_error: Option<&str>) -> Result<bool, String> {
        self.generation.close_queue();
        let recorded_stop = self.generation.cancel_requested();
        let settlement = RunSettlement {
            committed: committed
                .iter()
                .map(|message_id| OwedChatInput { message_id: (*message_id).to_owned(), hook_context: None })
                .collect(),
            recorded_stop,
        };
        self.owed.settle_after(
            "stream-1",
            || {
                self.active.remove("stream-1");
                match cleanup_error {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(()),
                }
            },
            settlement,
        )?;
        Ok(recorded_stop)
    }

    /// The person's Stop, as main's cancel handles it for this stream.
    fn stop(&self) {
        if self.active.get("stream-1").is_some() {
            self.generation.set_cancel_requested(true);
        }
        self.owed.stop("stream-1", Origin::UserStop, Some("doc-1"));
    }
}

struct Fixture {
    run: Arc<Run>,
    shared: Arc<Shared>,
    admission: ChatRunInputAdmission,
    turns: Arc<TurnsHost>,
    generation: Arc<HostGeneration>,
}

fn host(refuses: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Fixture {
    let turns = Arc::new(TurnsHost { refuses: refuses.clone(), turns: Mutex::new(Vec::new()) });
    let owed = ChatOwedTurns::<Context, Origin>::new(turns.clone());
    let generation = Arc::new(HostGeneration {
        state: Mutex::new(GenState { cancel_requested: false, queue_open: true }),
        owed: owed.clone(),
    });
    let active = Arc::new(InMemoryActiveGenerations::new());
    active.insert("stream-1", generation.clone() as Arc<dyn RunInputGeneration>);
    let saved = Arc::new(Mutex::new(Vec::new()));
    let ids = Arc::new(AtomicUsize::new(0));
    let shared = Arc::new(Shared { during_save: Mutex::new(None) });
    let next_id = ids.clone();
    let admission = ChatRunInputAdmission::new(ChatRunInputAdmissionDeps {
        active: active.clone(),
        is_chat_deleting: Arc::new(|_chat| false),
        store: Arc::new(FixtureStore { shared: shared.clone(), saved: saved.clone() }),
        on_person_wrote: None,
        now: Arc::new(|| 0.0),
        new_message_id: Arc::new(move || format!("message-{}", next_id.fetch_add(1, Ordering::Relaxed) + 1)),
    });
    let run = Arc::new(Run { owed: owed.clone(), active, generation: generation.clone(), saved });
    owed.open(
        "stream-1",
        OwedTurnRun { chat_id: "chat-1".to_owned(), owner_document_id: "doc-1".to_owned(), context: context() },
    );
    Fixture { run, shared, admission, turns, generation }
}

impl Fixture {
    fn set_during_save(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.during_save.lock().unwrap() = Some(hook);
    }

    async fn admit(&self, mode: aiden_chat_orchestration::ChatRunInputMode, text: &str) -> ChatRunInputAdmissionResult {
        self.admission.admit(ChatRunInputAdmissionRequest::new("stream-1", mode, text)).await.expect("admission")
    }
}

fn accepted_follow_up(message_id: &str) -> ChatRunInputAdmissionResult {
    ChatRunInputAdmissionResult::admitted(RunInputQueue::FollowUp, message_id)
}

/// ts: input saved while the run ends is answered by exactly one owed turn once the run settles
#[tokio::test]
async fn input_saved_while_the_run_ends_is_answered_by_exactly_one_owed_turn_once_the_run_settles() {
    let fixture = host(Arc::new(|_| false));
    let run = fixture.run.clone();
    fixture.set_during_save(Arc::new(move || {
        let _ = run.finish_run(&[], None);
    }));
    let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "then this").await;
    assert_eq!(receipt, accepted_follow_up("message-1"));
    let turns = fixture.turns.turns.lock().unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(
        turns[0].0,
        OwedTurnPlan {
            chat_id: "chat-1".to_owned(),
            settled_stream_id: "stream-1".to_owned(),
            context: context(),
            inputs: vec![OwedChatInput { message_id: "message-1".to_owned(), hook_context: None }],
            stop_origin: None,
        },
    );
    assert_eq!(turns[0].1, Outcome::Answered);
    drop(turns);
    assert!(!fixture.run.owed.is_holding("chat-1"));
}

/// ts: the owed turn waits for input still being saved, and the chat stays busy meanwhile
#[tokio::test]
async fn the_owed_turn_waits_for_input_still_being_saved_and_the_chat_stays_busy_meanwhile() {
    let fixture = host(Arc::new(|_| false));
    fixture.generation.close_queue();
    let run = fixture.run.clone();
    let turns = fixture.turns.clone();
    let busy_while_saving = Arc::new(Mutex::new(None::<bool>));
    let busy = busy_while_saving.clone();
    let owed = fixture.run.owed.clone();
    fixture.set_during_save(Arc::new(move || {
        let _ = run.finish_run(&[], None);
        *busy.lock().unwrap() = Some(owed.is_holding("chat-1"));
        assert!(turns.turns.lock().unwrap().is_empty(), "nothing starts while an input is still being saved");
    }));
    let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "late").await;
    assert!(receipt.admitted);
    assert_eq!(*busy_while_saving.lock().unwrap(), Some(true));
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 1);
    assert!(!fixture.run.owed.is_holding("chat-1"));
}

/// ts: saved input Pi still held when the run ended comes first, then input registered after, each once
#[test]
fn saved_input_pi_still_held_when_the_run_ended_comes_first_then_input_registered_after_each_once() {
    let started: Arc<Mutex<Vec<OwedTurnPlan<Context, Origin>>>> = Arc::default();
    let sink = started.clone();
    struct StartRecorder(Arc<Mutex<Vec<OwedTurnPlan<Context, Origin>>>>);
    impl OwedTurnHost<Context, Origin> for StartRecorder {
        fn refuses(&self, _chat_id: &str) -> bool {
            false
        }
        fn start(&self, plan: OwedTurnPlan<Context, Origin>) -> Result<(), String> {
            self.0.lock().unwrap().push(plan);
            Ok(())
        }
    }
    let owed_turns = ChatOwedTurns::<Context, Origin>::new(Arc::new(StartRecorder(sink)));
    owed_turns
        .open("s", OwedTurnRun { chat_id: "c".to_owned(), owner_document_id: "d".to_owned(), context: context() });
    let hold = owed_turns.hold("s").expect("hold");
    assert!(hold.register(OwedChatInput { message_id: "late".to_owned(), hook_context: Some("ctx".to_owned()) }));
    owed_turns.settle(
        "s",
        RunSettlement {
            committed: vec![
                OwedChatInput { message_id: "drained".to_owned(), hook_context: None },
                OwedChatInput { message_id: "late".to_owned(), hook_context: None },
            ],
            recorded_stop: false,
        },
    );
    assert!(started.lock().unwrap().is_empty());
    hold.release();
    hold.release();
    assert_eq!(
        started.lock().unwrap().iter().map(|plan| plan.inputs.clone()).collect::<Vec<_>>(),
        vec![vec![
            OwedChatInput { message_id: "drained".to_owned(), hook_context: None },
            OwedChatInput { message_id: "late".to_owned(), hook_context: None },
        ]],
    );
    owed_turns.settle(
        "s",
        RunSettlement {
            committed: vec![OwedChatInput { message_id: "again".to_owned(), hook_context: None }],
            recorded_stop: false,
        },
    );
    assert_eq!(started.lock().unwrap().len(), 1, "a run settles once");
}

/// ts: Stop right after a follow-up receipt leaves exactly one stopped turn and runs nothing
#[tokio::test]
async fn stop_right_after_a_follow_up_receipt_leaves_exactly_one_stopped_turn_and_runs_nothing() {
    for stop_lands in ["before the run records", "after the run records"] {
        let fixture = host(Arc::new(|_| false));
        fixture.generation.close_queue();
        let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "next").await;
        assert_eq!(receipt, accepted_follow_up("message-1"), "{stop_lands}");
        let settled = if stop_lands == "before the run records" {
            fixture.run.stop();
            fixture.run.finish_run(&[], None).expect("finish")
        } else {
            fixture.generation.set_cancel_requested(false);
            let pending = fixture.run.owed.hold("stream-1").expect("the run's own settlement is still in flight");
            let settled = fixture.run.finish_run(&[], None).expect("finish");
            fixture.run.stop();
            pending.release();
            settled
        };
        let turns = fixture.turns.turns.lock().unwrap();
        let stopped_turns =
            usize::from(settled) + turns.iter().filter(|(_, outcome)| *outcome == Outcome::Stopped).count();
        assert_eq!(stopped_turns, 1, "{stop_lands}");
        assert_eq!(
            turns.iter().filter(|(_, outcome)| *outcome == Outcome::Answered).count(),
            0,
            "{stop_lands}: nothing reruns",
        );
        drop(turns);
        assert_eq!(*fixture.run.saved.lock().unwrap(), ["message-1"], "{stop_lands}: the input stays as history");
    }
}

/// ts: a run that fails after saving the input still starts the owed turn exactly once
#[tokio::test]
async fn a_run_that_fails_after_saving_the_input_still_starts_the_owed_turn_exactly_once() {
    let fixture = host(Arc::new(|_| false));
    let run = fixture.run.clone();
    fixture.set_during_save(Arc::new(move || {
        // `finishRun({ failed: true })`: the failure only shapes what main records; cleanup runs.
        let _ = run.finish_run(&[], None);
    }));
    let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "after the failure").await;
    assert!(receipt.admitted);
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 1);
    assert_eq!(fixture.turns.turns.lock().unwrap()[0].1, Outcome::Answered);
    // A second admission after the run is gone is never owed by that run.
    let later = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "too late").await;
    assert_eq!(later, ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 1);
}

/// ts: a run whose ownership cleanup throws still answers its saved input with exactly one turn
#[test]
fn a_run_whose_ownership_cleanup_throws_still_answers_its_saved_input_with_exactly_one_turn() {
    let fixture = host(Arc::new(|_| false));
    // Pi still held this input when the run ended.
    fixture.generation.close_queue();
    assert_eq!(
        fixture.run.finish_run(&["message-held"], Some("approval release failed")),
        Err("approval release failed".to_owned())
    );
    let turns = fixture.turns.turns.lock().unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].0.inputs, vec![OwedChatInput { message_id: "message-held".to_owned(), hook_context: None }],);
    assert_eq!(turns[0].1, Outcome::Answered);
    drop(turns);
    // The run's other settle path runs too; nothing starts twice.
    assert!(fixture.run.finish_run(&["message-held"], Some("approval release failed")).is_err());
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 1);
}

/// ts: input saved while a run with failing cleanup settles is still answered once
#[tokio::test]
async fn input_saved_while_a_run_with_failing_cleanup_settles_is_still_answered_once() {
    let fixture = host(Arc::new(|_| false));
    let run = fixture.run.clone();
    let thrown = Arc::new(Mutex::new(0usize));
    let count = thrown.clone();
    fixture.set_during_save(Arc::new(move || {
        if run.finish_run(&[], Some("approval release failed")).is_err() {
            *count.lock().unwrap() += 1;
        }
    }));
    let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "then this").await;
    assert_eq!(receipt, accepted_follow_up("message-1"));
    assert_eq!(*thrown.lock().unwrap(), 1);
    assert_eq!(
        fixture.turns.turns.lock().unwrap().iter().map(|(plan, _)| plan.inputs.clone()).collect::<Vec<_>>(),
        vec![vec![OwedChatInput { message_id: "message-1".to_owned(), hook_context: None }]],
    );
}

/// ts: an owed turn that throws on start is reported once and never retried
#[test]
fn an_owed_turn_that_throws_on_start_is_reported_once_and_never_retried() {
    struct FailingHost {
        starts: AtomicUsize,
        errors: AtomicUsize,
    }
    impl OwedTurnHost<Context, Origin> for FailingHost {
        fn refuses(&self, _chat_id: &str) -> bool {
            false
        }
        fn start(&self, _plan: OwedTurnPlan<Context, Origin>) -> Result<(), String> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            Err("no provider".to_owned())
        }
        fn on_start_error(&self, _error: &str, _plan: &OwedTurnPlan<Context, Origin>) {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
    }
    let host = Arc::new(FailingHost { starts: AtomicUsize::new(0), errors: AtomicUsize::new(0) });
    let owed_turns = ChatOwedTurns::<Context, Origin>::new(host.clone());
    owed_turns
        .open("s", OwedTurnRun { chat_id: "c".to_owned(), owner_document_id: "d".to_owned(), context: context() });
    let hold = owed_turns.hold("s").expect("hold");
    hold.register(OwedChatInput { message_id: "m1".to_owned(), hook_context: None });
    owed_turns.settle("s", RunSettlement { committed: Vec::new(), recorded_stop: false });
    hold.release();
    owed_turns.settle(
        "s",
        RunSettlement {
            committed: vec![OwedChatInput { message_id: "m1".to_owned(), hook_context: None }],
            recorded_stop: false,
        },
    );
    assert_eq!(host.starts.load(Ordering::Relaxed), 1);
    assert_eq!(host.errors.load(Ordering::Relaxed), 1);
    assert!(owed_turns.hold("s").is_none(), "the run owes nothing more");
}

/// ts: input saved while the chat is being deleted or the app quits is reported saved, never queued
#[tokio::test]
async fn input_saved_while_the_chat_is_being_deleted_or_the_app_quits_is_reported_saved_never_queued() {
    for closing in ["chat deleted", "app quitting"] {
        let deleting = Arc::new(Mutex::new(false));
        let refusing = deleting.clone();
        let fixture = host(Arc::new(move |_| *refusing.lock().unwrap()));
        let run = fixture.run.clone();
        let deleting = deleting.clone();
        let closing_label = closing.to_owned();
        let closing = closing.to_owned();
        fixture.set_during_save(Arc::new(move || {
            if closing == "chat deleted" {
                *deleting.lock().unwrap() = true;
            } else {
                run.owed.shut_down();
            }
            let _ = run.finish_run(&[], None);
        }));
        let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "orphan").await;
        assert_eq!(
            receipt,
            ChatRunInputAdmissionResult::refused(
                RunInputRejectionReason::RunNotActive,
                true,
                Some("message-1".to_owned()),
            ),
            "{closing_label}",
        );
        assert_eq!(fixture.turns.turns.lock().unwrap().len(), 0, "{closing_label}");
    }
}

/// ts: a chat deleted after its input registered starts no owed turn
#[tokio::test]
async fn a_chat_deleted_after_its_input_registered_starts_no_owed_turn() {
    let deleting = Arc::new(Mutex::new(false));
    let refusing = deleting.clone();
    let fixture = host(Arc::new(move |_| *refusing.lock().unwrap()));
    fixture.generation.close_queue();
    let receipt = fixture.admit(aiden_chat_orchestration::ChatRunInputMode::Queue, "registered").await;
    assert!(receipt.admitted);
    *deleting.lock().unwrap() = true;
    let _ = fixture.run.finish_run(&[], None);
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 0);
}

/// ts: a run that ends with nothing owed starts nothing
#[test]
fn a_run_that_ends_with_nothing_owed_starts_nothing() {
    let fixture = host(Arc::new(|_| false));
    let _ = fixture.run.finish_run(&[], None);
    assert_eq!(fixture.turns.turns.lock().unwrap().len(), 0);
}

/// ts: a Stop naming another document leaves the settled run's owed turn alone
#[test]
fn a_stop_naming_another_document_leaves_the_settled_runs_owed_turn_alone() {
    let host = Arc::new(TurnsHost { refuses: Arc::new(|_| false), turns: Mutex::new(Vec::new()) });
    let owed_turns = ChatOwedTurns::<Context, Origin>::new(host);
    owed_turns
        .open("s", OwedTurnRun { chat_id: "c".to_owned(), owner_document_id: "doc-a".to_owned(), context: context() });
    assert!(!owed_turns.stop("s", Origin::UserStop, Some("doc-b")));
    assert!(owed_turns.hold("s").is_some());
    assert!(owed_turns.stop("s", Origin::UserStop, Some("doc-a")));
    assert!(owed_turns.hold("s").is_none(), "a stopped run takes no more owed input");
}

fn legacy_access(access: LegacyAccess) -> GateAccess {
    match access {
        LegacyAccess::Full => GateAccess::Full,
        LegacyAccess::Ask => GateAccess::Ask,
        LegacyAccess::None => GateAccess::None,
    }
}

/// The owed turn a workspace chat's run leaves behind, started the way main starts it, and the
/// gate's answer for a connector send in that turn under the approval mode the workspace has now.
fn owed_turn_connector_send(global_mode: &str, workspace: Value) -> String {
    let started: Arc<Mutex<Vec<OwedTurnPlan<Context, Origin>>>> = Arc::default();
    struct StartRecorder(Arc<Mutex<Vec<OwedTurnPlan<Context, Origin>>>>);
    impl OwedTurnHost<Context, Origin> for StartRecorder {
        fn refuses(&self, _chat_id: &str) -> bool {
            false
        }
        fn start(&self, plan: OwedTurnPlan<Context, Origin>) -> Result<(), String> {
            self.0.lock().unwrap().push(plan);
            Ok(())
        }
    }
    let owed_turns = ChatOwedTurns::<Context, Origin>::new(Arc::new(StartRecorder(started.clone())));
    owed_turns.open(
        "s",
        OwedTurnRun {
            chat_id: "c".to_owned(),
            owner_document_id: "doc-a".to_owned(),
            context: OwedTurnContext {
                workspace_id: workspace.get("id").and_then(Value::as_str).map(str::to_owned),
                provider_id: "p".to_owned(),
                model: "m".to_owned(),
                ..Context::default()
            },
        },
    );
    owed_turns
        .settle_after(
            "s",
            || Ok::<(), ()>(()),
            RunSettlement {
                committed: vec![OwedChatInput { message_id: "late".to_owned(), hook_context: None }],
                recorded_stop: false,
            },
        )
        .unwrap();
    let plans = started.lock().unwrap();
    assert_eq!(plans.len(), 1);
    let request = owed_turn_start_request(&plans[0], "owed-1");
    assert_eq!(request.params.messages.len(), 0);
    let selected =
        request.params.workspace_id.as_deref().filter(|id| workspace.get("id").and_then(Value::as_str) == Some(id));
    let policy = generation_approval_policy(
        &GenerationApprovalInput {
            workspace: selected.map(|_| workspace.clone()),
            bot_bound: false,
            // `request.params.mode`: the owed turn sets no Assistant mode of its own.
            mode: request.params.mode.map(|aiden_chat_orchestration::ChatStartMode::Assistant| {
                aiden_approvals::run_approval::AssistantTurnMode::Assistant
            }),
            // `request.options.permission`: the owed turn's options carry no access of their own,
            // so `OwedTurnOptions` has no such field and TS reads `undefined` here.
            permission: None,
            ceiling: None,
        },
        || json!({ "approvalMode": global_mode }),
    )
    .expect("an owed workspace turn follows the approval mode");
    let mut input = WorkspaceToolApprovalInput::new(
        "mcp__gmail__gmail_send_message",
        json!({}),
        legacy_access(legacy_access_of(&policy)),
    );
    input.connector = Some(ConnectorFacts { remote_name: "gmail_send_message".to_owned(), read_only_hint: None });
    input.workspace_id = workspace.get("id").and_then(Value::as_str).map(str::to_owned);
    input.approval = Some(RunModeGrants { mode: policy.mode, mac_grants: policy.mac_grants.iter().copied().collect() });
    input.judge_available = true;
    let gate = workspace_tool_approval(&input);
    if gate.reads_judge {
        return "judge".to_owned();
    }
    match gate.decision {
        WorkspaceToolApproval::Allow { .. } => "run".to_owned(),
        other => other.outcome().to_owned(),
    }
}

/// ts: an owed turn in an Ask workspace still asks, and one in an Auto workspace follows Auto
#[test]
fn an_owed_turn_in_an_ask_workspace_still_asks_and_one_in_an_auto_workspace_follows_auto() {
    let following = json!({ "id": "w1", "name": "Work", "folderPath": "/tmp/work", "permission": "ask" });
    assert_eq!(owed_turn_connector_send("ask", following.clone()), "ask");
    assert_eq!(owed_turn_connector_send("auto", following.clone()), "judge");
    // A workspace's own mode wins over the global one, both ways.
    let mut customized_auto = following.clone();
    customized_auto.as_object_mut().expect("workspace").insert("approvalMode", json!("auto"));
    let mut customized_ask = following;
    customized_ask.as_object_mut().expect("workspace").insert("approvalMode", json!("ask"));
    assert_eq!(owed_turn_connector_send("ask", customized_auto), "judge");
    assert_eq!(owed_turn_connector_send("auto", customized_ask), "ask");
}
