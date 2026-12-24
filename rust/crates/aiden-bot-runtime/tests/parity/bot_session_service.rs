//! port-of: main/services/bot-runtime/bot-session-service.test.ts

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_approvals::rules::{ToolApprovalRuleBook, empty_tool_approval_rules_document, rules_data_store_options};
use aiden_bot_runtime::bot_allow_list::{BotAllowListDeps, BotAllowedEntry, create_bot_allow_list};
use aiden_bot_runtime::bot_approval_tallies::{
    BOT_APPROVAL_TALLIES_FILE, BotApprovalAnswer, BotApprovalDecision, BotApprovalDecisionEntry, BotApprovalSource,
    BotApprovalTallyKey, create_bot_approval_tallies,
};
use aiden_bot_runtime::bot_approvals::{BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_input_entry::{
    BOT_MESSAGE_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, BotMessageInputMetadata, BotRoutineInputOrigin,
    IssuedBotRoutineInputOrigin, issue_bot_routine_input_origin,
};
use aiden_bot_runtime::bot_message_sessions::{BotSessionServiceCourierAdapter, tokio_bot_message_timer};
use aiden_bot_runtime::bot_pause_steps::BotPauseStep;
use aiden_bot_runtime::bot_question_tool::bot_question_candidate;
use aiden_bot_runtime::bot_questions::{BotQuestions, create_bot_questions};
use aiden_bot_runtime::bot_routine_sessions::{BotRoutineSessionHooks, BotSessionServiceRoutinePorts};
use aiden_bot_runtime::bot_run_access::{BotRunAccess, BotRunAccessGrant, RunAccessIdentity, RunAccessOwner};
use aiden_bot_runtime::bot_session_service::{
    BOT_NOTICE_ENTRY_KIND, BOTS_HELD_ELSEWHERE_MESSAGE, BotDeleteEffect, BotModelFailure, BotReplyOutcome,
    BotSendInput, BotSessionErrorReason, BotSessionService, BotSessionServiceHooks, BotSessionServiceOptions,
    BotSessionState, bot_session_deletion_pending, create_bot_session_service_with_hooks,
};
use aiden_bot_runtime::bot_tool_assembly::effective_tool_replay;
use aiden_bot_runtime::contracts::BotAccessTarget;
use aiden_bot_runtime::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableExtension, DurableModelProvider, DurableModelRef, DurableModelRequest,
    DurableRegistry, DurableSection, DurableTool, TOOL_RESULT_ENTRY_KIND, ToolExecutionResult, ToolReplay,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{
    BOT_SESSION_FILE, BotModelRuntime, BotModelSpec, BotModelStream, bot_directory_name, create_bot_runtime_models,
    record_bot_partial_answer,
};
use aiden_bot_runtime::live_projection::{
    BotLiveSessionState, LiveBoxFuture, LiveConversationPort, SessionBotLiveEvent, SessionBotLiveEventBody,
    SessionBotLiveProjection, SessionLiveProjectionDeps, create_session_live_projection,
};
use aiden_bot_runtime::tool_adapter::adapt_bot_tool_candidate;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::file_tool_router::BotFileToolAccess;
use aiden_bots::health::BotRoutineFailureKind;
use aiden_bots::issues::{
    BOT_ISSUE_STATUS_ENTRY_KIND, BotAccessAuthorization, BotAccessIdentity, BotIssueAccess, BotIssueAction,
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueKind, BotIssueRaise, BotIssueResumeResult, BotIssueService,
    BotIssueServiceActions, BotIssueServiceDeps, BotIssueStore, bot_issue_status_of,
};
use aiden_bots::memory::prompt::render_bot_memory_section;
use aiden_bots::memory::service::create_bot_memory_service;
use aiden_bots::memory::{BotMemoryApplyOptions, BotMemoryOperation, BotMemoryTarget, FileBotMemoryStore};
use aiden_bots::messages::approvals::BotApprovalRegistry;
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessagePost, BotMessagePostResult, BotMessageStateListener,
};
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, FileBotMessageLedger,
};
use aiden_bots::messages::roster::BotRosterEntry;
use aiden_bots::messages::shared::BOT_MESSAGE_STATUS_ENTRY_KIND;
use aiden_bots::messages::tool::{MessageBotTool, MessageBotToolCall, MessageBotToolDeps};
use aiden_bots::pause_store::BotPauseOrigin;
use aiden_bots::plans::model::BotPlanView;
use aiden_bots::plans::{
    BotPlanAuthorization, BotPlanDecision, BotPlanEndReason, BotPlanItem, BotPlanLifecycle, BotPlanLifecycleDeps,
    BotPlanProposal, BotPlanRequest, BotPlanRespondOutcome, BotPlanRunEndPort, BotPlanStatus, BotPlanStepMark,
    BotPlans, BotPlansOptions, BotSessionKind, BotSessionState as PlanSessionState, PlanError,
    bot_plan_proposal_fingerprint, create_bot_plan_lifecycle, create_bot_plans,
};
use aiden_bots::scheduled_routines::{
    BotRoutineExecutor, BotRoutineExecutorDeps, BotRoutineExecutorPorts, BotRoutineRunOptions, BotRoutineSchedule,
    ScheduleStore, ScheduledRun, ScheduledRunTrigger, ScheduledTask, ScheduledTaskSaveInput,
};
use aiden_fs::DataStore;
use aiden_pi_ai::types::AssistantMessage;
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::support::{
    child_arguments, faux_call, faux_text, faux_tool_use, kill_child, print_tag, spawn_child, wait_for_child_tag,
};

mod stall_stop;

pub(crate) type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub(crate) type Reply =
    Box<dyn FnOnce(DurableModelRequest, BotSignal) -> BoxFuture<Result<AssistantMessage, String>> + Send>;

/// A model that answers with queued replies, each one seeing its own request.
pub(crate) struct Script {
    replies: Mutex<VecDeque<Reply>>,
    calls: AtomicUsize,
    requests: Mutex<Vec<DurableModelRequest>>,
}

impl Script {
    pub(crate) fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for Script {
    fn generate(&self, request: DurableModelRequest, signal: BotSignal) -> BoxFuture<Result<AssistantMessage, String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        match self.replies.lock().unwrap().pop_front() {
            Some(reply) => reply(request, signal),
            None => Box::pin(async { Err("No more faux responses queued".to_owned()) }),
        }
    }
}

pub(crate) fn say(text: &str) -> Reply {
    let message = faux_text(text);
    Box::new(move |_, _| Box::pin(async move { Ok(message) }))
}

fn fail(error: &str) -> Reply {
    let error = error.to_owned();
    Box::new(move |_, _| Box::pin(async move { Err(error) }))
}

/// A reply that streams until it is stopped.
pub(crate) fn slow() -> Reply {
    Box::new(|_, signal| {
        Box::pin(async move {
            signal.cancelled().await;
            Err("aborted".to_owned())
        })
    })
}

pub(crate) fn call_tool(name: &str, text: &str) -> Reply {
    let message = faux_tool_use(vec![faux_call(&format!("call-{name}"), name, json!({ "text": text }))]);
    Box::new(move |_, _| Box::pin(async move { Ok(message) }))
}

#[derive(Clone)]
pub(crate) enum ToolRun {
    Done,
    UntilAborted,
    /// Finishes once the semaphore has a permit.
    Held(Arc<Semaphore>),
}

#[derive(Clone)]
pub(crate) struct CountingTool {
    executions: Arc<Mutex<Vec<String>>>,
    pub(crate) tool: DurableTool,
}

impl CountingTool {
    pub(crate) fn new(name: &str, replay: ToolReplay, run: ToolRun) -> Self {
        let executions: Arc<Mutex<Vec<String>>> = Arc::default();
        let ran = Arc::clone(&executions);
        let tool = DurableTool {
            name: name.to_owned(),
            description: name.to_owned(),
            parameters: json!({ "type": "object", "properties": { "text": { "type": "string" } } }),
            replay,
            execution_mode: None,
            prepare_arguments: None,
            execute: Arc::new(move |args, _api, signal| {
                ran.lock().unwrap().push(args.get("text").and_then(Value::as_str).unwrap_or_default().to_owned());
                let run = run.clone();
                Box::pin(async move {
                    match run {
                        ToolRun::Done => {}
                        ToolRun::UntilAborted => {
                            signal.cancelled().await;
                            return Err("aborted".to_owned());
                        }
                        ToolRun::Held(gate) => tokio::select! {
                            permit = gate.acquire() => permit.unwrap().forget(),
                            () = signal.cancelled() => return Err("aborted".to_owned()),
                        },
                    }
                    Ok(tool_text("done"))
                })
            }),
        };
        Self { executions, tool }
    }

    pub(crate) fn executions(&self) -> Vec<String> {
        self.executions.lock().unwrap().clone()
    }
}

fn tool_text(text: &str) -> ToolExecutionResult {
    ToolExecutionResult { output: vec![json!({ "type": "text", "text": text })], ..ToolExecutionResult::default() }
}

pub(crate) type BuildRegistry = Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>;

fn registry_of(tools: Vec<DurableTool>) -> BuildRegistry {
    Arc::new(move |_| {
        let registry = DurableRegistry::new();
        registry.install(DurableExtension { name: "test-tools".to_owned(), tools: tools.clone() });
        registry
    })
}

pub(crate) struct Setup {
    models: Arc<Script>,
    pub(crate) models_for: Option<Arc<dyn Fn(&str) -> Arc<dyn DurableModelProvider> + Send + Sync>>,
    pub(crate) build_registry: Option<BuildRegistry>,
    pub(crate) delete_effects: Vec<BotDeleteEffect>,
    known: HashSet<String>,
    pub(crate) known_fn: Option<Arc<dyn Fn() -> BoxFuture<Result<HashSet<String>, String>> + Send + Sync>>,
    pub(crate) hooks: BotSessionServiceHooks,
    pub(crate) resolve_model:
        Option<Arc<dyn Fn(String) -> BoxFuture<Result<Option<DurableModelRef>, String>> + Send + Sync>>,
    pub(crate) after_paused: Vec<BotPauseStep>,
    pub(crate) now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl Setup {
    pub(crate) fn new(models: &Arc<Script>) -> Self {
        Self {
            models: Arc::clone(models),
            models_for: None,
            build_registry: None,
            delete_effects: Vec::new(),
            known: ["bot:a", "bot:b", "bot:killed"].map(str::to_owned).into(),
            known_fn: None,
            hooks: BotSessionServiceHooks::default(),
            resolve_model: None,
            after_paused: Vec::new(),
            now: None,
        }
    }

    pub(crate) fn known(mut self, ids: impl IntoIterator<Item = &'static str>) -> Self {
        self.known = ids.into_iter().map(str::to_owned).collect();
        self
    }

    pub(crate) fn tools(mut self, tools: Vec<DurableTool>) -> Self {
        self.build_registry = Some(registry_of(tools));
        self
    }

    pub(crate) fn hooks(mut self, edit: impl FnOnce(&mut BotSessionServiceHooks)) -> Self {
        edit(&mut self.hooks);
        self
    }

    fn try_open(self, profile: &Path) -> Result<BotSessionService, String> {
        let (models, known) = (self.models, self.known);
        let models_fn: Arc<dyn Fn(&str) -> Arc<dyn DurableModelProvider> + Send + Sync> = match self.models_for {
            Some(models_for) => models_for,
            None => Arc::new(move |_| Arc::clone(&models) as Arc<dyn DurableModelProvider>),
        };
        let resolve_model =
            self.resolve_model.unwrap_or_else(|| Arc::new(|_| Box::pin(async { Ok(Some(faux_ref())) })));
        let known_bot_ids: Arc<dyn Fn() -> BoxFuture<Result<HashSet<String>, String>> + Send + Sync> =
            match self.known_fn {
                Some(known_fn) => known_fn,
                None => Arc::new(move || {
                    let known = known.clone();
                    Box::pin(async move { Ok(known) }) as BoxFuture<Result<HashSet<String>, String>>
                }),
            };
        let options = BotSessionServiceOptions {
            profile_dir: profile.to_path_buf(),
            config_dir: None,
            service_dir: None,
            models: models_fn,
            build_registry: self.build_registry,
            resolve_model,
            known_bot_ids: Some(known_bot_ids),
            after_paused: self.after_paused,
            delete_effects: self.delete_effects,
            on_pause_error: None,
            on_deleted: None,
            now: self.now,
        };
        create_bot_session_service_with_hooks(options, self.hooks)
    }

    pub(crate) fn open(self, profile: &Path) -> BotSessionService {
        self.try_open(profile).unwrap()
    }
}

fn faux_ref() -> DurableModelRef {
    DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }
}

pub(crate) fn input(text: &str, request_id: &str) -> BotSendInput {
    BotSendInput { request_id: Some(request_id.to_owned()), ..BotSendInput::new(text) }
}

pub(crate) async fn reply(service: &BotSessionService, bot_id: &str, submission_id: &str) -> BotReplyOutcome {
    let waiting = service.reply_outcome(bot_id, submission_id, BotSignal::new());
    tokio::time::timeout(Duration::from_secs(20), waiting).await.expect("the reply settles").unwrap()
}

pub(crate) fn completed(text: &str) -> BotReplyOutcome {
    BotReplyOutcome::Completed { text: text.to_owned() }
}

async fn notices(service: &BotSessionService, bot_id: &str) -> Vec<Value> {
    let entries = service.conversation(bot_id).await.unwrap().all_entries().unwrap();
    entries.into_iter().filter(|entry| entry.kind == BOT_NOTICE_ENTRY_KIND).filter_map(|entry| entry.data).collect()
}

async fn entry_kinds(service: &BotSessionService, bot_id: &str) -> Vec<String> {
    let entries = service.conversation(bot_id).await.unwrap().all_entries().unwrap();
    entries.into_iter().map(|entry| entry.kind).filter(|kind| kind != "pi.system").collect()
}

pub(crate) async fn wait_for(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let waiting = async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(20), waiting).await.is_ok(), "timed out waiting for {what}");
}

async fn wait_idle(service: &BotSessionService, bot_id: &str) {
    wait_for("the Bot to be idle", async || service.state(bot_id).await.unwrap() == BotSessionState::Idle).await;
}

pub(crate) async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

fn interrupted(submission_id: &str) -> BotSessionState {
    BotSessionState::Interrupted { submission_id: submission_id.to_owned() }
}

const DELIVERY: &str = "00112233-4455-4677-8899-aabbccddeeff";

fn bot_message(kind: &str, from: &str, name: &str, text: &str) -> BotMessageInputMetadata {
    BotMessageInputMetadata {
        kind: kind.to_owned(),
        delivery_id: DELIVERY.to_owned(),
        bot_id: from.to_owned(),
        bot_name: name.to_owned(),
        text: text.to_owned(),
        deadline: u64::try_from(now_ms() + 60_000).unwrap(),
    }
}

/// A request another Bot's message may be sent with: only when idle, never over an interrupted turn.
fn peer_input() -> BotSendInput {
    BotSendInput {
        idle_only: true,
        if_not_interrupted: true,
        bot_message: Some(bot_message("request", "J", "Jester", "clean")),
        ..input("framed", &format!("bot:J:1:{DELIVERY}"))
    }
}

const STREAM_CHILD: &str = "bot-session-stream-child";

/// rust-only: the process [`kill_mid_stream`] kills while its Bot is answering
#[tokio::test]
async fn stream_child_process() {
    let Some(arguments) = child_arguments(STREAM_CHILD) else { return };
    let profile = PathBuf::from(&arguments[0]);
    let stored = Arc::new(AtomicBool::new(false));
    let stored_c = Arc::clone(&stored);
    let record_profile = profile.clone();
    let streaming: Reply = Box::new(move |_, _| {
        let message = json!({
            "role": "assistant",
            "stopReason": "pending",
            "content": [{ "type": "text", "text": "word ".repeat(2_000) }],
            "timestamp": now_ms(),
        });
        record_bot_partial_answer(&record_profile, "bot:killed", &message).unwrap();
        stored_c.store(true, Ordering::SeqCst);
        Box::pin(async { std::future::pending::<Result<AssistantMessage, String>>().await })
    });
    let service = Setup::new(&Script::new(vec![streaming])).open(&profile);
    let sent = service.send("bot:killed", input("write a lot", "req-killed")).await.unwrap();
    wait_for("the partial answer to be stored", async || stored.load(Ordering::SeqCst)).await;
    print_tag("STREAMING", &sent.submission_id);
    std::future::pending::<()>().await;
}

/// Leave `bot:killed` with a turn that was being answered when its process died.
pub(crate) async fn kill_mid_stream(profile: &Path) -> String {
    let profile = profile.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || {
        let mut child = spawn_child("bot_session_service::stream_child_process", STREAM_CHILD, &[profile]);
        let submission_id = wait_for_child_tag(&mut child, "STREAMING");
        kill_child(&mut child);
        submission_id
    })
    .await
    .unwrap()
}

fn message_receipt_row(task_id: &str) -> BotMessageDelivery {
    let id = uuid::Uuid::new_v4().to_string();
    let request_id = format!("bot:bot:a:1:{id}");
    BotMessageDelivery {
        id: id.clone(),
        from_bot_id: "bot:a".to_owned(),
        to_bot_id: "bot:b".to_owned(),
        hop: 1,
        parent_delivery_id: None,
        child_delivery_id: None,
        target_request_id: request_id.clone(),
        submission_id: None,
        created_at: now_ms(),
        deadline: now_ms() + 60_000,
        settled_at: None,
        status: BotMessageDeliveryStatus::Delivered,
        outcome: None,
        message: "help".to_owned(),
        from_name: "A".to_owned(),
        to_name: "B".to_owned(),
        initial_answer: None,
        child_outcome: None,
        parent_fallback_outcome: None,
        child_reserved: None,
        replay_target: Some("bot:b".to_owned()),
        task_id: Some(task_id.to_owned()),
        waiting: Vec::new(),
        effects: vec![BotMessageEffect {
            id: format!("{id}:target"),
            kind: BotMessageEffectKind::Target,
            bot_id: "bot:b".to_owned(),
            request_id: Some(request_id),
            text: Some("help".to_owned()),
            data: None,
            submission_id: None,
            acknowledged_at: None,
        }],
    }
}

fn ledger_at(profile: &Path) -> Arc<FileBotMessageLedger> {
    let file = profile.join("bots").join("bot-messages.json");
    Arc::new(FileBotMessageLedger::new(BotMessageLedgerOptions::new(move || file.clone(), now_ms)))
}

/// ts: receipt observation after corrupt-session recovery preserves the next send's reset notice
#[tokio::test]
async fn receipt_observation_after_corrupt_session_recovery_preserves_the_next_sends_reset_notice() {
    let profile = tempfile::tempdir().unwrap();
    let ledger = ledger_at(profile.path());
    let row: Arc<Mutex<Option<BotMessageDelivery>>> = Arc::default();
    let mut save = CountingTool::new("save_message", ToolReplay::Safe, ToolRun::Done).tool;
    save.execute = {
        let (ledger, row) = (Arc::clone(&ledger), Arc::clone(&row));
        Arc::new(move |_args, api, _signal| {
            let delivery = message_receipt_row(&api.task_id.to_string());
            ledger.reserve(delivery.clone()).unwrap();
            *row.lock().unwrap() = Some(delivery);
            Box::pin(async { Ok(tool_text("saved")) })
        })
    };
    let faux = Script::new(vec![call_tool("save_message", "save"), say("saved"), say("fresh answer")]);
    let first = Setup::new(&faux).tools(vec![save]).open(profile.path());
    let sent = first.send("bot:a", input("save a message", "before-corruption")).await.unwrap();
    assert_eq!(reply(&first, "bot:a", &sent.submission_id).await, completed("saved"));
    first.shutdown().await.unwrap();
    let row = row.lock().unwrap().clone().unwrap();
    let task_id = row.task_id.clone().unwrap();
    assert_eq!(ledger.receipt(&row.id).unwrap().unwrap().task_id, Some(task_id.clone()));

    let directory = profile.path().join("bots").join(bot_directory_name("bot:a").unwrap());
    let damaged = "not a SQLite session ".repeat(100);
    std::fs::write(directory.join(BOT_SESSION_FILE), &damaged).unwrap();

    let recovered = Setup::new(&faux).open(profile.path());
    assert!(recovered.await_message_task_settlement("bot:a", &task_id, BotSignal::new()).await.unwrap());
    ledger.collect_receipt(&row.id, &task_id).unwrap();
    assert!(ledger.receipt(&row.id).unwrap().is_none());
    assert_eq!(faux.calls(), 2, "observing and collecting never runs a model");
    let moved = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with(&format!("{BOT_SESSION_FILE}.corrupt-")))
        .unwrap();
    assert_eq!(std::fs::read_to_string(directory.join(&moved)).unwrap(), damaged);

    let sent = recovered.send("bot:a", input("new question", "after-corruption")).await.unwrap();
    assert_eq!(reply(&recovered, "bot:a", &sent.submission_id).await, completed("fresh answer"));
    assert_eq!(notices(&recovered, "bot:a").await, vec![json!({ "notice": "session_reset", "movedTo": moved })]);
    assert_eq!(faux.calls(), 3);
    recovered.shutdown().await.unwrap();
}

/// ts: a damaged peer purge marker does not skip later Bot deletion effects
#[tokio::test]
async fn a_damaged_peer_purge_marker_does_not_skip_later_bot_deletion_effects() {
    let profile = tempfile::tempdir().unwrap();
    let ledger = ledger_at(profile.path());
    ledger.forget_bot("peer").unwrap();
    let purges = profile.path().join("bots").join(".bot-messages.json.pending-purges");
    let marker = std::fs::read_dir(&purges).unwrap().next().unwrap().unwrap().path();
    let damaged = "{damaged peer purge";
    std::fs::write(&marker, damaged).unwrap();

    let effects: Arc<Mutex<Vec<String>>> = Arc::default();
    let faux = Script::new(Vec::new());
    let mut setup = Setup::new(&faux);
    setup.delete_effects = vec![
        {
            let ledger = Arc::clone(&ledger);
            Arc::new(move |id| {
                let forgotten = ledger.forget_bot(&id).map(|_| ()).map_err(|error| error.to_string());
                Box::pin(async move { forgotten })
            })
        },
        record_effect(&effects, ""),
    ];
    let service = setup.open(profile.path());
    service.initialize().await.unwrap();
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), damaged, "startup's orphan sweep preserves purge markers");
    service.delete_bot("bot:a").await.unwrap();
    assert_eq!(*effects.lock().unwrap(), vec!["bot:a"]);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), damaged);
    assert_eq!(std::fs::read_dir(&purges).unwrap().count(), 2);
    assert!(ledger.open().unwrap_err().to_string().contains("bookkeeping"));
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

fn record_effect(order: &Arc<Mutex<Vec<String>>>, prefix: &str) -> BotDeleteEffect {
    let (order, prefix) = (Arc::clone(order), prefix.to_owned());
    Arc::new(move |id| {
        order.lock().unwrap().push(if prefix.is_empty() { id } else { prefix.clone() });
        Box::pin(async { Ok(()) })
    })
}

/// ts: the same requestId twice admits one user message and reports the repeat as deduped
#[tokio::test]
async fn the_same_request_id_twice_admits_one_user_message_and_reports_the_repeat_as_deduped() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("hello back")]);
    let service = Setup::new(&faux).open(profile.path());
    assert_eq!(service.submission_for_request("bot:a", "desk-1").await.unwrap(), None);
    let first = service.send("bot:a", input("hello", "desk-1")).await.unwrap();
    assert_eq!(service.submission_for_request("bot:a", "desk-1").await.unwrap(), Some(first.submission_id.clone()));
    let second = service.send("bot:a", input("hello", "desk-1")).await.unwrap();
    assert!(!first.deduped);
    assert_eq!((second.submission_id.as_str(), second.deduped), (first.submission_id.as_str(), true));
    assert!(matches!(reply(&service, "bot:a", &first.submission_id).await, BotReplyOutcome::Completed { .. }));
    assert_eq!(entry_kinds(&service, "bot:a").await, vec!["pi.user", ASSISTANT_ENTRY_KIND]);
    assert_eq!(faux.calls(), 1);
    service.shutdown().await.unwrap();
}

// rust-only: main's `bot-session-lifecycle-core.ts` closes with the app's quit fence, before the
// session runtime's own shutdown.
#[tokio::test]
async fn a_committed_quit_refuses_new_messages_and_deletes_before_the_service_closes() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("never")]);
    let service = Setup::new(&faux).open(profile.path());
    let quit = aiden_core::QuitFence::new();
    service.attach_quit_fence(quit.clone());
    quit.commit();
    let refused = service.send("bot:a", input("hello", "desk-1")).await.unwrap_err();
    assert_eq!(refused, "The Bot runtime is shutting down.");
    assert_eq!(service.delete_bot("bot:a").await.unwrap_err(), "The Bot runtime is shutting down.");
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: a requestId is still deduped after a restart
#[tokio::test]
async fn a_request_id_is_still_deduped_after_a_restart() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("once")]);
    let first = Setup::new(&faux).open(profile.path());
    let sent = first.send("bot:a", input("hi", "tg:1:2:0:3")).await.unwrap();
    reply(&first, "bot:a", &sent.submission_id).await;
    first.shutdown().await.unwrap();

    let second = Setup::new(&faux).open(profile.path());
    let found = second.submission_for_request("bot:a", "tg:1:2:0:3").await.unwrap();
    assert_eq!(found, Some(sent.submission_id.clone()));
    let repeat = second.send("bot:a", input("hi", "tg:1:2:0:3")).await.unwrap();
    assert_eq!((repeat.submission_id, repeat.deduped), (sent.submission_id, true));
    assert_eq!(faux.calls(), 1);
    second.shutdown().await.unwrap();
}

/// ts: startup reports the interrupted Bot and runs nothing
#[tokio::test]
async fn startup_reports_the_interrupted_bot_and_runs_nothing() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("never")]);
    let service = Setup::new(&faux).open(profile.path());
    let report = service.initialize().await.unwrap();
    assert_eq!(report.swept_orphans, Vec::<String>::new());
    assert_eq!(report.interrupted_bots, vec!["bot:killed"]);
    assert_eq!(service.state("bot:killed").await.unwrap(), interrupted(&submission_id));
    settle().await;
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: Resume called twice at once makes one fresh provider request
#[tokio::test]
async fn resume_called_twice_at_once_makes_one_fresh_provider_request() {
    let profile = tempfile::tempdir().unwrap();
    kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("resumed answer"), say("extra")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    let (first, second) = tokio::join!(
        service.resume_with_options("bot:killed", Some("phone-1"), None),
        service.resume_with_options("bot:killed", Some("desk-1"), None),
    );
    assert!(first.unwrap().resumed);
    assert!(!second.unwrap().resumed);
    wait_idle(&service, "bot:killed").await;
    assert_eq!(faux.calls(), 1);
    // A retried control observes fresh state without running Resume again.
    assert!(service.resume_with_options("bot:killed", Some("phone-1"), None).await.unwrap().replayed);
    assert_eq!(service.state("bot:killed").await.unwrap(), BotSessionState::Idle);
    assert_eq!(faux.calls(), 1);
    service.shutdown().await.unwrap();
}

fn refuse_readmission(hooks: &mut BotSessionServiceHooks) {
    hooks.readmit = Some(Arc::new(|_| Box::pin(async { Err("access_changed".to_owned()) })));
}

/// ts: Resume reports it resumed only for the call that did: not for a replay, a second request, or a blocked one
#[tokio::test]
async fn resume_reports_it_resumed_only_for_the_call_that_did_not_for_a_replay_a_second_request_or_a_blocked_one() {
    let profile = tempfile::tempdir().unwrap();
    kill_mid_stream(profile.path()).await;
    let resumed: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = |resumed: &Arc<Mutex<Vec<String>>>| {
        let resumed = Arc::clone(resumed);
        Arc::new(move |bot_id: &str| resumed.lock().unwrap().push(bot_id.to_owned()))
    };
    let on_resumed = record(&resumed);
    let faux = Script::new(vec![say("resumed answer")]);
    let service = Setup::new(&faux).hooks(|hooks| hooks.on_resumed = Some(on_resumed)).open(profile.path());
    service.initialize().await.unwrap();
    let (first, second) = tokio::join!(
        service.resume_with_options("bot:killed", Some("phone-1"), None),
        service.resume_with_options("bot:killed", Some("desk-1"), None),
    );
    assert!(first.is_ok() && second.is_ok());
    service.resume_with_options("bot:killed", Some("phone-1"), None).await.unwrap();
    wait_idle(&service, "bot:killed").await;
    service.resume_with_options("bot:killed", Some("desk-2"), None).await.unwrap();
    assert_eq!(*resumed.lock().unwrap(), vec!["bot:killed"]);
    service.shutdown().await.unwrap();

    let profile = tempfile::tempdir().unwrap();
    kill_mid_stream(profile.path()).await;
    let blocked: Arc<Mutex<Vec<String>>> = Arc::default();
    let on_resumed = record(&blocked);
    let setup = Setup::new(&Script::new(vec![say("must not run")])).hooks(|hooks| {
        refuse_readmission(hooks);
        hooks.on_resumed = Some(on_resumed);
    });
    let refused = setup.open(profile.path());
    refused.initialize().await.unwrap();
    refused.resume_with_options("bot:killed", Some("r"), None).await.unwrap();
    assert_eq!(*blocked.lock().unwrap(), Vec::<String>::new());
    refused.shutdown().await.unwrap();
}

/// ts: paused Resume refusals do not consume the control key; accepted replay remains read-only while paused
#[tokio::test]
async fn paused_resume_refusals_do_not_consume_the_control_key_accepted_replay_remains_read_only_while_paused() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![slow(), say("resumed")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    service.pause("bot:killed", BotPauseOrigin::Mac).await.unwrap();
    let resume = async |key: &str| service.resume_with_options("bot:killed", Some(key), None).await;
    for _ in 0..2 {
        assert!(resume("paused-first-admission").await.unwrap_err().contains("This Bot is paused"));
    }
    assert_eq!(faux.calls(), 0);
    service.unpause("bot:killed").await.unwrap();
    assert!(resume("paused-first-admission").await.unwrap().resumed, "a refusal kept the key");
    wait_for("the resumed turn", async || faux.calls() == 1).await;
    service.pause("bot:killed", BotPauseOrigin::Mac).await.unwrap();
    assert!(resume("paused-first-admission").await.unwrap().replayed);
    assert!(matches!(service.state("bot:killed").await.unwrap(), BotSessionState::Paused { .. }));
    assert_eq!(faux.calls(), 1);
    service.unpause("bot:killed").await.unwrap();
    assert!(resume("paused-first-admission").await.unwrap().replayed);
    assert_eq!(service.state("bot:killed").await.unwrap(), interrupted(&submission_id));
    assert_eq!(faux.calls(), 1);
    assert!(resume("fresh-explicit-after-pause").await.unwrap().resumed);
    wait_idle(&service, "bot:killed").await;
    assert_eq!(faux.calls(), 2);
    service.shutdown().await.unwrap();
}

/// ts: Resume after an access change runs nothing and reports it
#[tokio::test]
async fn resume_after_an_access_change_runs_nothing_and_reports_it() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("must not run")]);
    let service = Setup::new(&faux).hooks(refuse_readmission).open(profile.path());
    service.initialize().await.unwrap();
    let outcome = service.resume_with_options("bot:killed", Some("r"), None).await.unwrap();
    assert!(!outcome.resumed && !outcome.replayed);
    assert_eq!(outcome.blocked.as_deref(), Some("access_changed"));
    assert_eq!(service.blocked("bot:killed").as_deref(), Some("access_changed"));
    assert_eq!(service.state("bot:killed").await.unwrap(), interrupted(&submission_id));
    settle().await;
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: a routine send never dismisses a paused turn
#[tokio::test]
async fn a_routine_send_never_dismisses_a_paused_turn() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("must not run")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    let routine = BotSendInput {
        if_not_interrupted: true,
        routine_label: Some("Daily digest".to_owned()),
        ..input("daily digest", "routine:t1:1700000000000")
    };
    for refused in [routine, peer_input()] {
        let error = service.try_send("bot:killed", refused).await.unwrap_err();
        assert_eq!(error.reason, Some(BotSessionErrorReason::BotPaused));
    }
    assert_eq!(service.state("bot:killed").await.unwrap(), interrupted(&submission_id));
    assert_eq!(notices(&service, "bot:killed").await, Vec::<Value>::new());
    assert_eq!(faux.calls(), 0);
    assert_eq!(
        reply(&service, "bot:killed", &submission_id).await,
        BotReplyOutcome::Interrupted { settled: false },
        "waiting on a paused turn does not start it"
    );
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: a labelled routine turn and a silent reply are recorded as notices
#[tokio::test]
async fn a_labelled_routine_turn_and_a_silent_reply_are_recorded_as_notices() {
    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&Script::new(vec![say("[SILENT]")])).open(profile.path());
    let routine = BotSendInput {
        if_not_interrupted: true,
        routine_label: Some("Inbox check".to_owned()),
        ..input("anything new?", "routine:t1:1")
    };
    let sent = service.send("bot:a", routine).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &sent.submission_id).await, completed("[SILENT]"));
    assert!(entry_kinds(&service, "bot:a").await.contains(&BOT_ROUTINE_INPUT_KIND.to_owned()));
    service.mark_silent("bot:a", &sent.submission_id).await.unwrap();
    let recorded = notices(&service, "bot:a").await;
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0], json!({ "notice": "routine", "label": "Inbox check", "requestId": "routine:t1:1" }));
    assert_eq!(recorded[1]["notice"], "silent");
    assert_eq!(recorded[1]["submissionId"], sent.submission_id);
    assert!(recorded[1]["entryId"].as_str().is_some_and(|s| !s.is_empty()));
    service.shutdown().await.unwrap();
}

/// ts: deleteBot during a running turn erases the session and every owned record
#[tokio::test]
async fn delete_bot_during_a_running_turn_erases_the_session_and_every_owned_record() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![slow(), say("never")]);
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut setup = Setup::new(&faux);
    setup.delete_effects = ["routines", "photo", "binding"].map(|name| record_effect(&order, name)).into();
    let service = setup.open(profile.path());
    let sent = service.send("bot:a", input("write a lot", "desk-del")).await.unwrap();
    wait_for("the turn to start", async || faux.calls() == 1).await;
    let waiting = {
        let (service, submission_id) = (service.clone(), sent.submission_id.clone());
        tokio::spawn(async move { reply(&service, "bot:a", &submission_id).await })
    };
    settle().await;
    let directory = profile.path().join("bots").join(bot_directory_name("bot:a").unwrap());
    assert!(directory.exists());
    service.delete_bot("bot:a").await.unwrap();
    assert!(!directory.exists());
    assert_eq!(*order.lock().unwrap(), vec!["routines", "photo", "binding"]);
    assert!(matches!(waiting.await.unwrap(), BotReplyOutcome::Interrupted { .. }));
    settle().await;
    assert_eq!(faux.calls(), 1);
    let refused = service.try_send("bot:a", input("again", "desk-after")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::BotDeleted));
    assert!(!directory.exists());
    service.shutdown().await.unwrap();
}

/// rust-only: a delete that a failed step cut short stays recorded, keeps the Bot closed across a restart, and finishes at the next start
#[tokio::test]
async fn a_delete_cut_short_is_rolled_forward_at_the_next_start() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("hello"), say("must not run")]);
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut setup = Setup::new(&faux);
    setup.delete_effects =
        vec![record_effect(&order, "first"), Arc::new(|_| Box::pin(async { Err("disk busy".to_owned()) }))];
    let first = setup.open(profile.path());
    let sent = first.send("bot:a", input("hi", "desk-1")).await.unwrap();
    reply(&first, "bot:a", &sent.submission_id).await;
    assert_eq!(first.delete_bot("bot:a").await.unwrap_err(), "disk busy");
    assert!(bot_session_deletion_pending(profile.path(), "bot:a").unwrap());
    first.shutdown().await.unwrap();

    let mut setup = Setup::new(&faux);
    setup.delete_effects = vec![record_effect(&order, "second"), record_effect(&order, "third")];
    let second = setup.open(profile.path());
    let refused = second.try_send("bot:a", input("cannot reopen", "pending")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::BotDeleted));
    second.initialize().await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["first", "second", "third"]);
    assert!(!bot_session_deletion_pending(profile.path(), "bot:a").unwrap());
    assert!(!profile.path().join("bots").join(bot_directory_name("bot:a").unwrap()).exists());
    assert_eq!(faux.calls(), 1);
    second.shutdown().await.unwrap();
}

/// ts: a reply whose session fails on a storage error and cannot reopen is failed, not left waiting for Resume
#[tokio::test]
async fn a_reply_whose_session_fails_on_a_storage_error_and_cannot_reopen_is_failed_not_left_waiting_for_resume() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let held = Arc::clone(&gate);
    let answer: Reply = Box::new(move |_, _| {
        Box::pin(async move {
            held.acquire().await.unwrap().forget();
            Ok(faux_text("never saved"))
        })
    });
    let faux = Script::new(vec![answer]);
    let service = Setup::new(&faux).open(profile.path());
    let sent = service.send("bot:a", input("write a lot", "desk-storage")).await.unwrap();
    wait_for("the turn to start", async || faux.calls() == 1).await;
    let waiting = {
        let (service, submission_id) = (service.clone(), sent.submission_id.clone());
        tokio::spawn(async move { reply(&service, "bot:a", &submission_id).await })
    };
    // Another connection holds the write lock past SQLite's busy timeout: the next commit fails.
    let database = profile.path().join("bots").join(bot_directory_name("bot:a").unwrap()).join(BOT_SESSION_FILE);
    let blocker = rusqlite::Connection::open(database).unwrap();
    blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    assert!(service.send("bot:a", input("and this", "desk-storage-2")).await.is_err());
    gate.add_permits(1);
    let outcome = waiting.await.unwrap();
    let BotReplyOutcome::Failed { error, .. } = outcome else { panic!("expected a failed reply, got {outcome:?}") };
    assert!(!error.is_empty(), "the failure has a message for the person");
    blocker.execute_batch("ROLLBACK").unwrap();
    service.shutdown().await.unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn assert_quarantined_erased(
    profile: &Path,
    bots: &Arc<Mutex<HashSet<String>>>,
    computer: &Path,
    home: &Path,
    journal: &Path,
    file: &Path,
    evidence: &str,
    rules: &Arc<ToolApprovalRuleBook>,
    reopen_rules: &dyn Fn() -> Arc<ToolApprovalRuleBook>,
) {
    assert!(!bots.lock().unwrap().contains("bot:a"));
    assert!(bots.lock().unwrap().contains("bot:b"));
    assert!(!computer.exists());
    assert!(!home.exists());
    assert!(!profile.join("bots").join(bot_directory_name("bot:a").unwrap()).exists());
    assert!(profile.join("bots").join(bot_directory_name("bot:b").unwrap()).join(BOT_APPROVAL_TALLIES_FILE).exists());
    let journal_value: Value = serde_json::from_str(&std::fs::read_to_string(journal).unwrap()).unwrap();
    assert_eq!(journal_value, json!({ "version": 1, "botIds": [] }));
    assert_eq!(std::fs::read_to_string(file).unwrap(), evidence);
    let mut names: Vec<String> = std::fs::read_dir(profile)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("tool-approval-rules"))
        .collect();
    names.sort();
    assert_eq!(names, vec!["tool-approval-rules.json"]);
    let target = BotApprovalRuleTarget::Connection { server_id: "gcal".to_owned(), tool: "create_event".to_owned() };
    for book in [Arc::clone(rules), reopen_rules()] {
        for bot_id in ["bot:a", "bot:b"] {
            assert!(book.match_bot(bot_id, &target).unwrap_err().to_string().contains("receipt"));
        }
        assert!(
            book.grant_bot("bot:a", &target, "Calendar A", "own-decision", None)
                .unwrap_err()
                .to_string()
                .contains("receipt")
        );
        assert!(
            book.grant_bot("bot:a", &target, "Calendar A", "new-decision", None)
                .unwrap_err()
                .to_string()
                .contains("receipt")
        );
    }
}

/// ts: quarantined approval evidence permits deletion and startup roll-forward through every cleanup effect
#[tokio::test]
async fn quarantined_approval_evidence_permits_deletion_and_startup_roll_forward_through_every_cleanup_effect() {
    for damage in ["malformed JSON", "unrelated Bot receipt"] {
        for pending_at_startup in [false, true] {
            let profile = tempfile::tempdir().unwrap();
            let file = profile.path().join("tool-approval-rules.json");
            let journal = profile.path().join("bots").join("pending-deletes.json");
            let target =
                BotApprovalRuleTarget::Connection { server_id: "gcal".to_owned(), tool: "create_event".to_owned() };
            let bots: Arc<Mutex<HashSet<String>>> =
                Arc::new(Mutex::new(["bot:a", "bot:b"].into_iter().map(str::to_owned).collect()));
            let open_rules = {
                let bots = Arc::clone(&bots);
                let journal = journal.clone();
                let profile_dir = profile.path().to_path_buf();
                move || {
                    let bots_for_known = Arc::clone(&bots);
                    let journal_for_known = journal.clone();
                    let store = Arc::new(DataStore::at(
                        "tool-approval-rules.json",
                        empty_tool_approval_rules_document(),
                        &profile_dir,
                        rules_data_store_options(),
                    ));
                    Arc::new(ToolApprovalRuleBook::new(
                        store,
                        None,
                        None,
                        Some(Arc::new(move |bot_id: &str| {
                            if !bots_for_known.lock().unwrap().contains(bot_id) {
                                return false;
                            }
                            match std::fs::read_to_string(&journal_for_known) {
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                                Err(_) => false,
                                Ok(raw) => serde_json::from_str::<Value>(&raw)
                                    .ok()
                                    .and_then(|doc| doc.get("botIds").and_then(Value::as_array).cloned())
                                    .is_some_and(|ids| !ids.iter().any(|value| value.as_str() == Some(bot_id))),
                            }
                        })),
                    ))
                }
            };
            let rules = open_rules();
            rules.grant_bot("bot:a", &target, "Calendar A", "own-decision", None).unwrap();
            rules.grant_bot("bot:b", &target, "Calendar B", "peer-decision", None).unwrap();
            let healthy: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let evidence = if damage == "malformed JSON" {
                "{\"version\":1,\"botGrantOperations\":[".to_owned()
            } else {
                let mut damaged = healthy;
                damaged["botGrantOperations"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({ "botId": "bot:b", "operationId": "damaged-peer" }));
                format!("{}\n", serde_json::to_string_pretty(&damaged).unwrap())
            };
            std::fs::write(&file, &evidence).unwrap();
            let tallies = create_bot_approval_tallies(
                {
                    let profile = profile.path().to_path_buf();
                    move || profile.clone()
                },
                None,
            );
            for bot_id in ["bot:a", "bot:b"] {
                tallies
                    .record(
                        bot_id,
                        BotApprovalTallyKey::Target(target.clone()),
                        BotApprovalDecisionEntry {
                            decision: BotApprovalDecision {
                                id: format!("decision-{bot_id}"),
                                authorization_fingerprint: format!("fingerprint-{bot_id}"),
                                answer: BotApprovalAnswer::Allow,
                                source: BotApprovalSource::Person,
                            },
                            offered: false,
                            decided_at: None,
                            publication_context: None,
                        },
                        None,
                    )
                    .await
                    .unwrap();
            }
            let allowed = create_bot_allow_list(BotAllowListDeps {
                rules: Arc::clone(&rules),
                folder_entries: Arc::new(|_| Box::pin(async { Ok(Vec::<BotAllowedEntry>::new()) })),
                revoke_folder: Arc::new(|_, _| Box::pin(async { Ok(false) })),
                tallies: tallies.clone(),
                approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
                bot_name: Arc::new(|_| Box::pin(async { Ok(Some("Ada".to_owned())) })),
                connection_name: Arc::new(|_| Box::pin(async { Ok(Some("Calendar".to_owned())) })),
                log: None,
            });
            let computer = profile.path().join("computers").join("bot-a");
            let home = profile.path().join("homes").join("bot-a");
            for directory in [&computer, &home] {
                std::fs::create_dir_all(directory).unwrap();
                std::fs::write(directory.join("owned-data"), "private Bot data").unwrap();
            }
            if pending_at_startup {
                std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
                std::fs::write(&journal, r#"{"version":1,"botIds":["bot:a"]}"#).unwrap();
            }
            let order: Arc<Mutex<Vec<String>>> = Arc::default();
            let reports: Arc<Mutex<Vec<String>>> = Arc::default();
            let faux = Script::new(Vec::new());
            let build_setup = || {
                let mut setup = Setup::new(&faux);
                let allowed_effect: BotDeleteEffect = {
                    let (rules, journal, allowed, order, target) =
                        (Arc::clone(&rules), journal.clone(), allowed.clone(), Arc::clone(&order), target.clone());
                    Arc::new(move |id: String| {
                        let (rules, journal, allowed, order, target) =
                            (Arc::clone(&rules), journal.clone(), allowed.clone(), Arc::clone(&order), target.clone());
                        Box::pin(async move {
                            assert!(
                                rules.match_bot(&id, &target).ok().flatten().is_none(),
                                "no remembered approval survives the deletion intent"
                            );
                            let raw = std::fs::read_to_string(&journal).map_err(|error| error.to_string())?;
                            let document: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
                            assert!(
                                document
                                    .get("botIds")
                                    .and_then(Value::as_array)
                                    .is_some_and(|ids| ids.iter().any(|value| value.as_str() == Some(id.as_str()))),
                                "intent is durable before cleanup"
                            );
                            allowed.forget_bot(&id).await.map_err(|error| error.message().to_owned())?;
                            order.lock().unwrap().push("allowed".to_owned());
                            Ok(())
                        })
                    })
                };
                let computer_effect: BotDeleteEffect = {
                    let (computer, order) = (computer.clone(), Arc::clone(&order));
                    Arc::new(move |_id: String| {
                        let (computer, order) = (computer.clone(), Arc::clone(&order));
                        Box::pin(async move {
                            match std::fs::remove_dir_all(&computer) {
                                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                                    return Err(error.to_string());
                                }
                                _ => {}
                            }
                            order.lock().unwrap().push("computer".to_owned());
                            Ok(())
                        })
                    })
                };
                let data_effect: BotDeleteEffect = {
                    let (home, order, bots) = (home.clone(), Arc::clone(&order), Arc::clone(&bots));
                    Arc::new(move |id: String| {
                        let (home, order, bots) = (home.clone(), Arc::clone(&order), Arc::clone(&bots));
                        Box::pin(async move {
                            match std::fs::remove_dir_all(&home) {
                                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                                    return Err(error.to_string());
                                }
                                _ => {}
                            }
                            bots.lock().unwrap().remove(&id);
                            order.lock().unwrap().push("data".to_owned());
                            Ok(())
                        })
                    })
                };
                setup.delete_effects = vec![
                    allowed_effect,
                    record_effect(&order, "rules"),
                    computer_effect,
                    record_effect(&order, "dismissals"),
                    record_effect(&order, "telegram"),
                    data_effect,
                ];
                let known_bots = Arc::clone(&bots);
                setup.known_fn = Some(Arc::new(move || {
                    let known_bots = Arc::clone(&known_bots);
                    Box::pin(async move { Ok(known_bots.lock().unwrap().clone()) })
                }));
                let report_sink = Arc::clone(&reports);
                setup.hooks = BotSessionServiceHooks {
                    on_report: Some(Arc::new(move |_bot_id, error| report_sink.lock().unwrap().push(error.to_owned()))),
                    ..BotSessionServiceHooks::default()
                };
                setup
            };
            let service = build_setup().open(profile.path());
            if pending_at_startup {
                let refused = service.try_send("bot:a", input("cannot reopen", "pending")).await.unwrap_err();
                assert!(refused.reason.is_some(), "a pending delete refuses as a BotSessionError");
                service.initialize().await.unwrap();
            } else {
                service.delete_bot("bot:a").await.unwrap();
            }
            assert_eq!(*reports.lock().unwrap(), Vec::<String>::new());
            assert_eq!(*order.lock().unwrap(), vec!["allowed", "rules", "computer", "dismissals", "telegram", "data"]);
            assert_quarantined_erased(
                profile.path(),
                &bots,
                &computer,
                &home,
                &journal,
                &file,
                &evidence,
                &rules,
                &open_rules,
            )
            .await;
            service.delete_bot("bot:a").await.unwrap();
            assert_quarantined_erased(
                profile.path(),
                &bots,
                &computer,
                &home,
                &journal,
                &file,
                &evidence,
                &rules,
                &open_rules,
            )
            .await;
            service.shutdown().await.unwrap();
            let restarted = build_setup().open(profile.path());
            restarted.initialize().await.unwrap();
            restarted.delete_bot("bot:a").await.unwrap();
            assert_quarantined_erased(
                profile.path(),
                &bots,
                &computer,
                &home,
                &journal,
                &file,
                &evidence,
                &rules,
                &open_rules,
            )
            .await;
            let refused = restarted.try_send("bot:a", input("cannot reopen", "deleted")).await.unwrap_err();
            assert!(refused.reason.is_some(), "a deleted Bot refuses as a BotSessionError");
            assert_eq!(*reports.lock().unwrap(), Vec::<String>::new());
            assert_eq!(faux.calls(), 0);
            restarted.shutdown().await.unwrap();
        }
    }
}

/// ts: a reply whose answer committed just before a storage failure is delivered, not reported lost
#[tokio::test]
async fn a_reply_whose_answer_committed_just_before_a_storage_failure_is_delivered_not_reported_lost() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("Dinner is pasta.")]);
    let service = Setup::new(&faux).open(profile.path());
    let database = profile.path().join("bots").join(bot_directory_name("bot:a").unwrap()).join(BOT_SESSION_FILE);
    service.conversation("bot:a").await.unwrap();
    // The assistant answer commits first; the settlement write then fails with a real SQLite error.
    let fault = rusqlite::Connection::open(&database).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER fault_done_settlement BEFORE UPDATE OF status ON submissions
             WHEN NEW.status = 'done'
             BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
        )
        .unwrap();
    let sent = service.send("bot:a", input("plan dinner", "desk-commit-landed")).await.unwrap();
    let outcome = reply(&service, "bot:a", &sent.submission_id).await;
    assert_eq!(outcome, completed("Dinner is pasta."));
    assert_eq!(faux.calls(), 1, "the answer is read back, not regenerated");
    drop(fault);
    service.shutdown().await.unwrap();
}

/// ts: without a model the Bot needs one and sends are refused
#[tokio::test]
async fn without_a_model_the_bot_needs_one_and_sends_are_refused() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("hi")]);
    let model: Arc<Mutex<Option<DurableModelRef>>> = Arc::default();
    let service =
        Setup::new(&faux).hooks(|hooks| hooks.resolve_model = Some(current_model(&model))).open(profile.path());
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::NeedsModel);
    let refused = service.try_send("bot:a", input("hi", "x")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::NeedsModel));
    assert_eq!(faux.calls(), 0);
    *model.lock().unwrap() = Some(faux_ref());
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    service.shutdown().await.unwrap();
}

type ResolveModel = Arc<dyn Fn(String) -> BoxFuture<Result<Option<DurableModelRef>, BotModelFailure>> + Send + Sync>;

fn current_model(model: &Arc<Mutex<Option<DurableModelRef>>>) -> ResolveModel {
    let model = Arc::clone(model);
    Arc::new(move |_| {
        let model = model.lock().unwrap().clone();
        Box::pin(async move { Ok(model) })
    })
}

fn failing_model(failure: &Arc<Mutex<Option<BotModelFailure>>>) -> ResolveModel {
    let failure = Arc::clone(failure);
    Arc::new(move |_| {
        let failure = failure.lock().unwrap().clone();
        Box::pin(async move { failure.map_or_else(|| Ok(Some(faux_ref())), Err) })
    })
}

/// ts: a configured model that fails to resolve shows its real error, not 'needs a model'
#[tokio::test]
async fn a_configured_model_that_fails_to_resolve_shows_its_real_error_not_needs_a_model() {
    let profile = tempfile::tempdir().unwrap();
    let message = "Sign in to OpenAI again to use this model.".to_owned();
    let failure = Arc::new(Mutex::new(Some(BotModelFailure { message: message.clone(), authority: None })));
    let faux = Script::new(vec![say("hi")]);
    let setup = Setup::new(&faux).hooks(|hooks| hooks.resolve_model = Some(failing_model(&failure)));
    let service = setup.open(profile.path());
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::ModelError { message: message.clone() });
    let refused = service.try_send("bot:a", input("hi", "m-1")).await.unwrap_err();
    assert_eq!((refused.reason, refused.message), (Some(BotSessionErrorReason::ModelError), message));
    assert_eq!(faux.calls(), 0);
    *failure.lock().unwrap() = None;
    let sent = service.send("bot:a", input("hi", "m-2")).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &sent.submission_id).await, completed("hi"));
    service.shutdown().await.unwrap();
}

/// The real executor and schedule store over a real Bot session.
pub(crate) struct Routines {
    executor: BotRoutineExecutor,
    pub(crate) store: ScheduleStore,
}

impl Routines {
    pub(crate) fn new(service: &BotSessionService, hooks: BotRoutineSessionHooks) -> Self {
        let ports: Arc<dyn BotRoutineExecutorPorts> =
            Arc::new(BotSessionServiceRoutinePorts::new(service.clone(), tokio::runtime::Handle::current(), hooks));
        let store = ScheduleStore::memory(None);
        let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
            store: store.clone(),
            ports: Arc::new(move || Ok(Arc::clone(&ports))),
            deliver: None,
            after_run: None,
            hook_dispatch: None,
            analytics: None,
            broadcast: None,
            now: None,
        });
        Self { executor, store }
    }

    pub(crate) fn task(&self, name: &str, prompt: &str) -> ScheduledTask {
        let task = ScheduledTaskSaveInput {
            name: name.to_owned(),
            mode: "llm".to_owned(),
            cron: "0 9 * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            prompt: Some(prompt.to_owned()),
            bot_id: Some("bot:a".to_owned()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".to_owned() }),
            ..ScheduledTaskSaveInput::default()
        };
        self.store.save(task, None).unwrap()
    }

    pub(crate) async fn run(&self, task: &ScheduledTask, id: Option<&str>, by: ScheduledRunTrigger) -> ScheduledRun {
        let (executor, task) = (self.executor.clone(), task.clone());
        let options =
            BotRoutineRunOptions { run_id: id.map(str::to_owned), trigger: Some(by), signal: BotAbortSignal::new() };
        tokio::task::spawn_blocking(move || executor.run(&task, options)).await.unwrap().unwrap()
    }
}

pub(crate) fn automatic() -> ScheduledRunTrigger {
    ScheduledRunTrigger::Automatic { fire_time: 42, routine_timing: None }
}

fn retry_of(run: &ScheduledRun) -> (String, ScheduledRunTrigger) {
    let request_id = format!("{}:retry-1", run.id);
    let trigger = ScheduledRunTrigger::Retry {
        request_id: request_id.clone(),
        failed_run_id: run.id.clone(),
        attempt: 1,
        verified_tool_free: false,
        observe_only: false,
        routine_timing: None,
    };
    (request_id, trigger)
}

struct RecordingOpenCodeStream {
    sessions: Arc<Mutex<Vec<String>>>,
}

impl BotModelStream for RecordingOpenCodeStream {
    fn generate(
        &self,
        model: &BotModelSpec,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> BoxFuture<Result<AssistantMessage, String>> {
        self.sessions
            .lock()
            .unwrap()
            .push(model.headers.get("x-opencode-session").cloned().unwrap_or_else(|| "none".to_owned()));
        let message = faux_text("ok");
        Box::pin(async move { Ok(message) })
    }
}

/// ts: two Bots on the same OpenCode model keep their own session header
#[tokio::test]
async fn two_bots_on_the_same_opencode_model_keep_their_own_session_header() {
    let profile = tempfile::tempdir().unwrap();
    let sessions: Arc<Mutex<Vec<String>>> = Arc::default();
    let runtime_models = create_bot_runtime_models();
    let models = runtime_models.clone();
    let stream: Arc<dyn BotModelStream> = Arc::new(RecordingOpenCodeStream { sessions: Arc::clone(&sessions) });
    let resolve_model: Arc<dyn Fn(String) -> BoxFuture<Result<Option<DurableModelRef>, String>> + Send + Sync> = {
        let register = runtime_models.clone();
        let stream = Arc::clone(&stream);
        Arc::new(move |bot_id: String| {
            let mut headers = std::collections::HashMap::new();
            headers.insert("x-opencode-session".to_owned(), bot_id.clone());
            register.register(
                &bot_id,
                BotModelRuntime { model: BotModelSpec::new("faux", "faux-1", headers), stream: Arc::clone(&stream) },
            );
            Box::pin(async { Ok(Some(faux_ref())) })
        })
    };
    let resolve_for_test = Arc::clone(&resolve_model);
    let mut setup = Setup::new(&Script::new(Vec::new())).known(["bot:a", "bot:b"]);
    setup.models_for = Some(Arc::new(move |bot_id| models.models_for(bot_id)));
    setup.resolve_model = Some(resolve_model);
    let service = setup.open(profile.path());
    let a = service.send("bot:a", input("hi", "a-1")).await.unwrap();
    resolve_for_test("bot:b".to_owned()).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &a.submission_id).await, completed("ok"));
    let b = service.send("bot:b", input("hi", "b-1")).await.unwrap();
    assert_eq!(reply(&service, "bot:b", &b.submission_id).await, completed("ok"));
    resolve_for_test("bot:b".to_owned()).await.unwrap();
    let again = service.send("bot:a", input("again", "a-2")).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &again.submission_id).await, completed("ok"));
    assert_eq!(*sessions.lock().unwrap(), vec!["bot:a", "bot:b", "bot:a"]);
    service.shutdown().await.unwrap();
}

/// ts: a tool-free failed routine can retry between unrelated chat turns that use tools
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tool_free_failed_routine_can_retry_between_unrelated_chat_turns_that_use_tools() {
    let profile = tempfile::tempdir().unwrap();
    let lookup = CountingTool::new("lookup", ToolReplay::Safe, ToolRun::Done);
    let models = Script::new(vec![
        call_tool("lookup", "calendar"),
        say("No appointments."),
        fail("503 Service Unavailable"),
        call_tool("lookup", "weather"),
        say("Sunny."),
        say("Briefing ready."),
    ]);
    let service = Setup::new(&models).tools(vec![lookup.tool.clone()]).open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Briefing", "Brief me.");
    let earlier = service.send("bot:a", input("Check the calendar.", "desktop-calendar")).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &earlier.submission_id).await, completed("No appointments."));
    assert_eq!(lookup.executions().len(), 1);
    let original = routines.run(&task, None, automatic()).await;
    assert_eq!(original.failure.as_ref().unwrap().kind, BotRoutineFailureKind::Temporary);
    let chat = service.send("bot:a", input("Check the weather.", "desktop-weather")).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &chat.submission_id).await, completed("Sunny."));
    assert_eq!(lookup.executions().len(), 2);
    let (request_id, trigger) = retry_of(&original);
    let retry = routines.run(&task, Some(&request_id), trigger).await;
    assert_eq!(retry.output, "Briefing ready.");
    assert_eq!(models.calls(), 6);
    service.shutdown().await.unwrap();
}

/// ts: a delayed routine retry cannot repeat a tool after the next model call fails
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delayed_routine_retry_cannot_repeat_a_tool_after_the_next_model_call_fails() {
    let profile = tempfile::tempdir().unwrap();
    let send = CountingTool::new("send_email", ToolReplay::Unsafe, ToolRun::Done);
    let models = Script::new(vec![
        fail("503 Service Unavailable"),
        call_tool("send_email", "briefing"),
        fail("503 Service Unavailable"),
        call_tool("send_email", "briefing"),
        say("Sent."),
    ]);
    let service = Setup::new(&models).tools(vec![send.tool.clone()]).open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Email", "Email the briefing.");
    let greeting = service.send("bot:a", input("Hello.", "desktop-greeting")).await.unwrap();
    assert!(matches!(reply(&service, "bot:a", &greeting.submission_id).await, BotReplyOutcome::Failed { .. }));
    let original = routines.run(&task, None, automatic()).await;
    assert_eq!(original.failure.as_ref().unwrap().kind, BotRoutineFailureKind::Temporary);
    assert_eq!(send.executions().len(), 1);
    let (request_id, trigger) = retry_of(&original);
    routines.run(&task, Some(&request_id), trigger).await;
    assert_eq!(send.executions().len(), 1, "sending the same message twice is externally observable");
    assert_eq!(service.submission_for_request("bot:a", &request_id).await.unwrap(), None);
    service.shutdown().await.unwrap();
}

/// ts: a watchdog stop while a routine tool is running cannot authorize a fresh submission
#[tokio::test]
async fn a_watchdog_stop_while_a_routine_tool_is_running_cannot_authorize_a_fresh_submission() {
    let profile = tempfile::tempdir().unwrap();
    let send = CountingTool::new("send_email", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let models = Script::new(vec![call_tool("send_email", "briefing")]);
    let service = Setup::new(&models).tools(vec![send.tool.clone()]).open(profile.path());
    service.send("bot:a", input("Email the briefing.", "routine:email:42")).await.unwrap();
    wait_for("the email tool to start", async || send.executions().len() == 1).await;
    service.stop("bot:a").await.unwrap();
    assert!(!service.can_retry_routine_request("bot:a", "routine:email:42").await);
    service.shutdown().await.unwrap();
}

/// rust-only: a routine request the Bot never saw is not proven harmless, so it may not be retried
#[tokio::test]
async fn an_unknown_routine_request_cannot_be_retried() {
    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&Script::new(Vec::new())).open(profile.path());
    assert!(!service.can_retry_routine_request("bot:a", "routine:email:42").await);
    service.shutdown().await.unwrap();
}

/// ts: a routine whose model was refused by runtime authority records access_changed with the typed code
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_whose_model_was_refused_by_runtime_authority_records_access_changed_with_the_typed_code() {
    let profile = tempfile::tempdir().unwrap();
    let refusal = BotModelFailure {
        message: "This Bot's AI model changed.".to_owned(),
        authority: Some("model_changed".to_owned()),
    };
    let failure = Arc::new(Mutex::new(Some(refusal)));
    let faux = Script::new(vec![say("hi")]);
    let setup = Setup::new(&faux).hooks(|hooks| hooks.resolve_model = Some(failing_model(&failure)));
    let service = setup.open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Briefing", "Brief me.");
    let run = routines.run(&task, None, ScheduledRunTrigger::Manual { key: "k1".to_owned() }).await;
    assert_eq!(run.result, "error");
    let failure = run.failure.unwrap();
    assert_eq!((failure.kind, failure.code.as_str()), (BotRoutineFailureKind::AccessChanged, "model_changed"));
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: startup removes sessions of Bots that no longer exist
#[tokio::test]
async fn startup_removes_sessions_of_bots_that_no_longer_exist() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("hi")]);
    let mut setup = Setup::new(&faux);
    setup.known = HashSet::from(["bot:gone".to_owned()]);
    let first = setup.open(profile.path());
    first.conversation("bot:gone").await.unwrap();
    first.shutdown().await.unwrap();
    let mut setup = Setup::new(&faux);
    setup.known = HashSet::new();
    let service = setup.open(profile.path());
    let report = service.initialize().await.unwrap();
    assert_eq!(report.swept_orphans, vec![bot_directory_name("bot:gone").unwrap()]);
    assert_eq!(report.interrupted_bots, Vec::<String>::new());
    service.shutdown().await.unwrap();
}

/// ts: a second Aiden process holding the profile makes Bots unavailable
#[tokio::test]
async fn a_second_aiden_process_holding_the_profile_makes_bots_unavailable() {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().to_string_lossy().into_owned();
    let mut child = tokio::task::spawn_blocking(move || {
        let mut child = spawn_child("bot_session_service::stream_child_process", STREAM_CHILD, &[path]);
        wait_for_child_tag(&mut child, "STREAMING");
        child
    })
    .await
    .unwrap();
    // The Rust service has no half-open form: nothing can read or send without the profile lock.
    let refused = Setup::new(&Script::new(Vec::new())).try_open(profile.path()).err();
    kill_child(&mut child);
    assert_eq!(refused.as_deref(), Some(BOTS_HELD_ELSEWHERE_MESSAGE));
}

/// ts: delete erases the Bot's memory even when its session never opened
#[tokio::test]
async fn delete_erases_the_bots_memory_even_when_its_session_never_opened() {
    let profile = tempfile::tempdir().unwrap();
    let directory = memory_directory(profile.path());
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("USER.md"), "Prefers short answers.").unwrap();
    let memory = create_bot_memory_service(Arc::new(FileBotMemoryStore::new(profile.path())));
    let mut setup = Setup::new(&Script::new(Vec::new()));
    setup.delete_effects = vec![{
        let memory = Arc::clone(&memory);
        Arc::new(move |id| {
            memory.forget_bot(&id);
            Box::pin(async { Ok(()) })
        })
    }];
    let service = setup.open(profile.path());
    service.delete_bot("bot:a").await.unwrap();
    assert!(!directory.exists());
    let view = memory.view("bot:a").unwrap();
    assert!(view.user.entries.is_empty());
    assert_eq!(view.updated_at, None);
    let add = BotMemoryOperation::Add { content: "Has a dog.".to_owned() };
    assert!(memory.apply("bot:a", BotMemoryTarget::User, &[add], &BotMemoryApplyOptions::new()).is_err());
    assert!(!directory.exists(), "nothing writes it back");
    service.shutdown().await.unwrap();
}

fn memory_directory(profile: &Path) -> PathBuf {
    profile.join("bots").join(bot_directory_name("bot:a").unwrap()).join("memory")
}

/// ts: an open session keeps its memory snapshot; reopening after the idle close re-reads it
#[tokio::test]
async fn an_open_session_keeps_its_memory_snapshot_reopening_after_the_idle_close_re_reads_it() {
    let profile = tempfile::tempdir().unwrap();
    let directory = memory_directory(profile.path());
    let memory = create_bot_memory_service(Arc::new(FileBotMemoryStore::new(profile.path())));
    let faux = Script::new(vec![say("ok"), say("ok"), say("ok")]);
    let mut setup = Setup::new(&faux).hooks(|hooks| hooks.idle_close_ms = Some(400));
    // A registry is built once per opened session, as in the desktop runtime.
    setup.build_registry = Some(Arc::new(move |bot_id| {
        memory.begin_session(bot_id);
        let (memory, bot_id) = (Arc::clone(&memory), bot_id.to_owned());
        let registry = DurableRegistry::new();
        registry.on_before_request(Arc::new(move |_, mut request, _| {
            let section = memory.snapshot(&bot_id).map(|loaded| render_bot_memory_section(&loaded, true));
            Box::pin(async move {
                request.system_prompt = Some(section.map_err(|error| error.to_string())?);
                Ok(request)
            })
        }));
        registry
    }));
    let service = setup.open(profile.path());
    let turn = async |request_id: &str| {
        let sent = service.send("bot:a", input("hi", request_id)).await.unwrap();
        assert_eq!(reply(&service, "bot:a", &sent.submission_id).await, completed("ok"));
        faux.requests.lock().unwrap().last().unwrap().system_prompt.clone().unwrap()
    };
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("USER.md"), "Prefers short answers.").unwrap();
    assert!(turn("desk-1").await.contains("Prefers short answers."));
    // Written outside the Bot's tool (by the shell, say) while the session is open.
    std::fs::write(directory.join("USER.md"), "Prefers short answers.\n§\nHas a dog.").unwrap();
    assert!(!turn("desk-2").await.contains("Has a dog."), "the open session's snapshot is frozen");
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(turn("desk-3").await.contains("Has a dog."), "the reopened session reads current memory");
    service.shutdown().await.unwrap();
}

/// rust-only: a conversation's system prompt reaches the model, and its tools keep their registration order
#[tokio::test]
async fn the_system_prompt_and_tool_order_reach_the_model() {
    let profile = tempfile::tempdir().unwrap();
    let names = ["zeta", "alpha", "mid", "beta", "omega"];
    let tools = names.map(|name| CountingTool::new(name, ToolReplay::Safe, ToolRun::Done).tool).into();
    let faux = Script::new(vec![say("ok")]);
    let service = Setup::new(&faux).tools(tools).open(profile.path());
    service.conversation("bot:a").await.unwrap().set_system_prompt(Some("You are Ada.".to_owned()));
    let sent = service.send("bot:a", input("hi", "desk-1")).await.unwrap();
    reply(&service, "bot:a", &sent.submission_id).await;
    let request = faux.requests.lock().unwrap()[0].clone();
    assert_eq!(request.system_prompt.as_deref(), Some("You are Ada."));
    assert_eq!(request.tool_names, names);
    service.shutdown().await.unwrap();
}

type CountedMessages = Arc<Mutex<Vec<(String, DurableModelRef)>>>;

fn count_messages(sent: &CountedMessages) -> impl FnOnce(&mut BotSessionServiceHooks) {
    let sent = Arc::clone(sent);
    move |hooks| {
        hooks.on_person_message =
            Some(Arc::new(move |bot_id, model| sent.lock().unwrap().push((bot_id.to_owned(), model.clone()))));
    }
}

/// ts: only host-issued routine origins reach the actual durable input; copied origins are refused before model preparation
#[tokio::test]
async fn only_host_issued_routine_origins_reach_the_actual_durable_input() {
    let profile = tempfile::tempdir().unwrap();
    let sent = CountedMessages::default();
    let prepared = Arc::new(AtomicUsize::new(0));
    let faux = Script::new(vec![say("routine done")]);
    let resolve = Arc::clone(&prepared);
    let setup = Setup::new(&faux).hooks(count_messages(&sent)).hooks(|hooks| {
        hooks.resolve_model = Some(Arc::new(move |_| {
            resolve.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Some(faux_ref())) })
        }));
    });
    let service = setup.open(profile.path());
    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:a".to_owned(),
        routine_id: "routine-one".to_owned(),
        run_id: "routine:routine-one:manual-one".to_owned(),
        kind: "manual".to_owned(),
        model_authored_prompt: false,
    };
    let forged = BotSendInput {
        routine_origin: Some(IssuedBotRoutineInputOrigin::unissued(origin.clone())),
        ..input("fake", &origin.run_id)
    };
    assert!(service.send("bot:a", forged).await.unwrap_err().contains("origin"));
    assert_eq!(prepared.load(Ordering::SeqCst), 0);
    let issued = BotSendInput {
        routine_origin: Some(issue_bot_routine_input_origin(origin.clone())),
        ..input("Do the accepted routine", &origin.run_id)
    };
    let admitted = service.send("bot:a", issued).await.unwrap();
    reply(&service, "bot:a", &admitted.submission_id).await;
    let entries = service.conversation("bot:a").await.unwrap().context(None).unwrap().entries;
    let entry = entries.into_iter().find(|entry| entry.kind == BOT_ROUTINE_INPUT_KIND).unwrap();
    assert_eq!(
        entry.data,
        Some(json!({ "routineOrigin": {
            "version": 1, "botId": "bot:a", "routineId": "routine-one",
            "runId": "routine:routine-one:manual-one", "kind": "manual"
        } }))
    );
    assert_eq!(faux.calls(), 1);
    assert!(sent.lock().unwrap().is_empty(), "a host-issued routine without a display label is not a person message");
    service.shutdown().await.unwrap();
}

/// ts: a steer into a running Bot turn is not a new message; a queued follow-up is
#[tokio::test]
async fn a_steer_into_a_running_bot_turn_is_not_a_new_message_a_queued_follow_up_is() {
    let profile = tempfile::tempdir().unwrap();
    let sent = CountedMessages::default();
    let faux = Script::new(vec![slow(), say("steered"), say("followed")]);
    let service = Setup::new(&faux).hooks(count_messages(&sent)).open(profile.path());
    service.send("bot:a", input("write a lot", "desk-1")).await.unwrap();
    wait_for("the turn to start", async || faux.calls() == 1).await;
    let steer = BotSendInput { when_busy: Some("steer".to_owned()), ..input("shorter", "desk-2") };
    service.send("bot:a", steer).await.unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1, "the steer joined the turn that was already counted");
    service.send("bot:a", input("then this", "desk-3")).await.unwrap();
    assert_eq!(sent.lock().unwrap().len(), 2);
    service.shutdown().await.unwrap();
}

/// ts: a person's message to a Bot counts once; a repeat, a routine, Telegram and a refused send do not
#[tokio::test]
async fn a_persons_message_to_a_bot_counts_once_a_repeat_a_routine_telegram_and_a_refused_send_do_not() {
    let profile = tempfile::tempdir().unwrap();
    let sent = CountedMessages::default();
    let model = Arc::new(Mutex::new(Some(faux_ref())));
    let faux = Script::new(vec![say("hi"), say("[SILENT]"), say("Telegram answer")]);
    let service = Setup::new(&faux)
        .hooks(count_messages(&sent))
        .hooks(|hooks| hooks.resolve_model = Some(current_model(&model)))
        .open(profile.path());
    let first = service.send("bot:a", input("hello", "desk-1")).await.unwrap();
    service.send("bot:a", input("hello", "desk-1")).await.unwrap();
    reply(&service, "bot:a", &first.submission_id).await;
    assert_eq!(std::mem::take(&mut *sent.lock().unwrap()), vec![("bot:a".to_owned(), faux_ref())]);

    let routine = BotSendInput { routine_label: Some("Inbox check".to_owned()), ..input("new?", "routine:t1:1") };
    for message in [routine, input("Telegram person", "tg:123:456")] {
        let accepted = service.send("bot:a", message).await.unwrap();
        reply(&service, "bot:a", &accepted.submission_id).await;
    }
    *model.lock().unwrap() = None;
    assert!(service.send("bot:a", input("hi", "desk-2")).await.is_err());
    assert!(sent.lock().unwrap().is_empty());
    service.shutdown().await.unwrap();
}

/// ts: a message from another Bot is not a person's message
#[tokio::test]
async fn a_message_from_another_bot_is_not_a_persons_message() {
    let profile = tempfile::tempdir().unwrap();
    let sent = CountedMessages::default();
    let service = Setup::new(&Script::new(vec![say("answer")])).hooks(count_messages(&sent)).open(profile.path());
    let delivered = service.send("bot:a", peer_input()).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &delivered.submission_id).await, completed("answer"));
    assert!(sent.lock().unwrap().is_empty());
    service.shutdown().await.unwrap();
}

/// ts: Bot message inputs persist host provenance and are quiet
#[tokio::test]
async fn bot_message_inputs_persist_host_provenance_and_are_quiet() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let faux = Script::new(vec![call_tool("hold", "x"), say("answer")]);
    let service = Setup::new(&faux).tools(vec![hold.tool]).open(profile.path());
    let message = peer_input();
    let request_id = message.request_id.clone().unwrap();
    let sent = service.send("bot:a", message.clone()).await.unwrap();
    assert!(service.quiet_inputs("bot:a", std::slice::from_ref(&request_id)).contains(&request_id));
    assert!(service.placed_submissions("bot:a").await.unwrap().is_empty());
    gate.add_permits(1);
    reply(&service, "bot:a", &sent.submission_id).await;

    let metadata = message.bot_message.clone().unwrap();
    let entries = service.conversation("bot:a").await.unwrap().context(None).unwrap().entries;
    let entry = entries.into_iter().find(|entry| entry.kind == BOT_MESSAGE_INPUT_KIND).unwrap();
    assert_eq!(entry.data.unwrap()["deadline"], json!(metadata.deadline));
    let written = notices(&service, "bot:a").await;
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["notice"], "bot_message");
    assert_eq!(written[0]["requestId"], json!(request_id));
    for (key, value) in serde_json::to_value(&metadata).unwrap().as_object().unwrap() {
        assert_eq!(&written[0][key], value, "{key}");
    }
    // Neither mislabelled nor unproven messages are ever admitted.
    let labelled = BotSendInput { routine_label: Some("routine".to_owned()), ..message.clone() };
    let mismatched = BotSendInput { request_id: Some("invalid".to_owned()), ..message.clone() };
    let unproven = BotSendInput { bot_message: None, ..message };
    for refused in [labelled, mismatched, unproven] {
        assert!(service.send("bot:a", refused).await.is_err());
    }
    service.shutdown().await.unwrap();
}

/// rust-only: waiting inputs are told apart by submission id, and an unknown id gets no answer
#[tokio::test]
async fn quiet_submissions_answers_by_submission_id_and_leaves_out_unknown_ones() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let faux = Script::new(vec![call_tool("hold", "x"), say("one"), say("two"), say("three")]);
    let service = Setup::new(&faux).tools(vec![hold.tool]).open(profile.path());
    service.send("bot:a", input("start", "desk-1")).await.unwrap();
    let person = service.send("bot:a", input("and this", "desk-2")).await.unwrap().submission_id;
    let routine = BotSendInput { routine_label: Some("Inbox".to_owned()), ..input("Check mail", "routine:t1:1") };
    let routine = service.send("bot:a", routine).await.unwrap().submission_id;
    let asked = [person.clone(), routine.clone(), "999999".to_owned(), "desk-2".to_owned()];
    let answers = service.quiet_submissions("bot:a", &asked).await.unwrap();
    assert_eq!(answers, [(person, false), (routine, true)].into());
    gate.add_permits(1);
    service.shutdown().await.unwrap();
}

/// rust-only: refusals keep their reason past the string API
#[tokio::test]
async fn refused_session_commands_keep_their_reason() {
    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&Script::new(Vec::new())).open(profile.path());
    let unusable = service.try_resume_with_options("bot:a", Some("not an id!"), None).await.unwrap_err();
    assert_eq!(unusable.reason, Some(BotSessionErrorReason::ModelError));
    service.pause("bot:a", BotPauseOrigin::Mac).await.unwrap();
    let paused = service.try_resume_with_options("bot:a", Some("resume-1"), None).await.unwrap_err();
    assert_eq!(paused.reason, Some(BotSessionErrorReason::PausedByPerson));
    let paused = service.try_dismiss_request("bot:a", "dismiss-1").await.unwrap_err();
    assert_eq!(paused.reason, Some(BotSessionErrorReason::PausedByPerson));
    service.delete_bot("bot:a").await.unwrap();
    let deleted = service.try_conversation("bot:a").await.map(|_| ()).unwrap_err();
    assert_eq!(deleted.reason, Some(BotSessionErrorReason::BotDeleted));
    service.shutdown().await.unwrap();
}

/// ts: idle-only Bot delivery cannot queue behind person work
#[tokio::test]
async fn idle_only_bot_delivery_cannot_queue_behind_person_work() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let faux = Script::new(vec![call_tool("hold", "x"), say("person answer"), say("bot answer")]);
    let service = Setup::new(&faux).tools(vec![hold.tool]).open(profile.path());
    let person = service.send("bot:a", input("person", "person")).await.unwrap();
    let message = peer_input();
    let refused = service.try_send("bot:a", message.clone()).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::BotBusy));
    let request_id = message.request_id.clone().unwrap();
    assert_eq!(service.submission_for_request("bot:a", &request_id).await.unwrap(), None);
    gate.add_permits(1);
    reply(&service, "bot:a", &person.submission_id).await;
    let sent = service.send("bot:a", message.clone()).await.unwrap();
    let repeat = service.send("bot:a", message).await.unwrap();
    assert_eq!((repeat.submission_id, repeat.deduped), (sent.submission_id, true));
    service.shutdown().await.unwrap();
}

fn cross_message_roster() -> Vec<BotRosterEntry> {
    let bots = ["bot:a", "bot:b"].into_iter();
    let entry = |id: &str| BotRosterEntry {
        id: id.to_owned(),
        name: id.to_owned(),
        purpose: "help".to_owned(),
        accepts_messages: true,
        sends_messages: true,
        unavailable: None,
    };
    bots.map(entry).collect()
}

/// ts: courier expiry leaves a busy real harness and queued human follow-ups intact
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn courier_expiry_leaves_a_busy_real_harness_and_queued_human_follow_ups_intact() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let faux = Script::new(vec![call_tool("hold", "x"), say("first human answer"), say("queued human answer")]);
    let service = Setup::new(&faux).tools(vec![hold.tool]).open(profile.path());

    let skipped = Arc::new(AtomicI64::new(0));
    let clock = {
        let skipped = Arc::clone(&skipped);
        move || now_ms() + skipped.load(Ordering::SeqCst)
    };
    let file = profile.path().join("bots").join("bot-messages.json");
    let ledger = Arc::new(FileBotMessageLedger::new(BotMessageLedgerOptions::new(move || file.clone(), clock.clone())));
    type Deadline = Box<dyn FnOnce() + Send>;
    let deadlines: Arc<Mutex<Vec<Deadline>>> = Arc::default();
    let held_deadlines = Arc::clone(&deadlines);
    let handle = tokio::runtime::Handle::current();
    let retries = tokio_bot_message_timer(handle.clone());
    let deps = BotMessageCourierDeps::new(
        ledger,
        Arc::new(BotSessionServiceCourierAdapter::new(service.clone(), handle)),
        Arc::new(|| Ok(cross_message_roster())),
        Arc::new(|| true),
        Arc::new(BotApprovalRegistry::new()),
        Arc::new(|_| Box::new(|| {})),
        Arc::new(clock),
        Arc::new(move |fire, delay| {
            if delay < 60_000 {
                return retries(fire, delay);
            }
            held_deadlines.lock().unwrap().push(Box::new(fire));
            Box::new(|| {})
        }),
    );
    let courier = Arc::new(BotMessageCourier::new(deps));

    let first = service.send("bot:b", input("human work", "human-first")).await.unwrap();
    let follow_up = BotSendInput { when_busy: Some("followUp".to_owned()), ..input("queued human", "human-second") };
    let queued = service.send("bot:b", follow_up).await.unwrap();
    let accepted = {
        let courier = Arc::clone(&courier);
        let post = BotMessagePost {
            from_bot_id: "bot:a".to_owned(),
            target: "bot:b".to_owned(),
            message: "help".to_owned(),
            delivery_id: DELIVERY.to_owned(),
            task_id: None,
            run_request_ids: vec![Some("human-origin".to_owned())],
            signal: None,
        };
        tokio::task::spawn_blocking(move || {
            courier.start().unwrap();
            courier.post(post)
        })
        .await
        .unwrap()
    };
    assert!(matches!(accepted, BotMessagePostResult::Sent { .. }), "{accepted:?}");
    wait_for("the delivery deadline", async || !deadlines.lock().unwrap().is_empty()).await;
    skipped.store(1_800_001, Ordering::SeqCst);
    let fire = std::mem::take(&mut *deadlines.lock().unwrap());
    tokio::task::spawn_blocking(move || fire.into_iter().for_each(|deadline| deadline())).await.unwrap();
    wait_for("the sender's status row", async || {
        entry_kinds(&service, "bot:a").await.iter().any(|kind| kind == BOT_MESSAGE_STATUS_ENTRY_KIND)
    })
    .await;
    let request_id = format!("bot:bot:a:1:{DELIVERY}");
    assert_eq!(service.submission_for_request("bot:b", &request_id).await.unwrap(), None);
    assert!(matches!(service.state("bot:b").await.unwrap(), BotSessionState::Running { .. }));
    gate.add_permits(1);
    assert_eq!(reply(&service, "bot:b", &first.submission_id).await, completed("first human answer"));
    assert_eq!(reply(&service, "bot:b", &queued.submission_id).await, completed("queued human answer"));
    tokio::task::spawn_blocking(move || courier.dispose()).await.unwrap();
    service.shutdown().await.unwrap();
}

type SharedCourier = Arc<OnceLock<Arc<BotMessageCourier>>>;

fn free_message_bot_tool(
    bot_id: &str,
    courier: SharedCourier,
    count: Arc<AtomicUsize>,
    gate: Arc<Semaphore>,
) -> DurableTool {
    let bot_id = bot_id.to_owned();
    DurableTool {
        name: "message_bot".to_owned(),
        description: "Message another Bot.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": { "bot": { "type": "string" }, "message": { "type": "string" } },
            "required": ["bot", "message"],
        }),
        replay: ToolReplay::Safe,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |args, api, signal| {
            let courier = Arc::clone(courier.get().unwrap());
            let deps = MessageBotToolDeps::new(
                Arc::new(move |input| courier.post(input)),
                Arc::new(|| Ok(Vec::<BotRosterEntry>::new())),
            );
            let memo_api = api.clone();
            let runs = api.run_request_ids();
            let call = MessageBotToolCall {
                memo: Arc::new(move |key, candidate: &aiden_json::Value| {
                    let candidate = serde_json::from_str(&aiden_json::to_string(candidate)).unwrap();
                    let saved = memo_api.memo(key, candidate).map_err(|error| error.to_string())?;
                    aiden_json::parse(&saved.to_string()).map_err(|error| error.to_string())
                }),
                run_request_ids: Arc::new(move || Ok(runs.clone())),
                signal: None,
                task_id: Some(api.task_id.to_string()),
            };
            let tool = MessageBotTool::new(&bot_id, deps, Some(call));
            let (count, gate) = (Arc::clone(&count), Arc::clone(&gate));
            Box::pin(async move {
                let args = aiden_json::parse(&serde_json::to_string(&args).unwrap()).unwrap();
                let result = tool.execute(&args).map_err(|error| error.to_string())?;
                assert_eq!(result.details.get("status").and_then(aiden_json::Value::as_str), Some("sent"));
                count.fetch_add(1, Ordering::SeqCst);
                tokio::select! {
                    permit = gate.acquire() => {
                        permit.unwrap().forget();
                    }
                    () = signal.cancelled() => return Err("aborted".to_owned()),
                }
                Ok(ToolExecutionResult {
                    output: vec![json!({ "type": "text", "text": "sent" })],
                    ..ToolExecutionResult::default()
                })
            })
        }),
    }
}

/// ts: simultaneous cross-message tools remain host-free through pause, delete and shutdown
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_cross_message_tools_remain_host_free_through_pause_delete_and_shutdown() {
    let profile = tempfile::tempdir().unwrap();
    let file = profile.path().join("bots").join("bot-messages.json");
    let ledger: Arc<dyn BotMessageLedger> =
        Arc::new(FileBotMessageLedger::new(BotMessageLedgerOptions::new(move || file.clone(), now_ms)));
    let count = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let courier_slot: SharedCourier = Arc::new(OnceLock::new());
    let listeners: Arc<Mutex<Vec<(usize, BotMessageStateListener)>>> = Arc::default();
    let next_listener = Arc::new(AtomicUsize::new(0));
    let step = || -> Reply {
        Box::new(|request, _signal| {
            let tool_result = request.messages.last().and_then(|message| message.get("role")).and_then(Value::as_str)
                == Some("toolResult");
            let message = if tool_result {
                faux_text("Done")
            } else {
                let target =
                    if request.system_prompt.as_deref().unwrap_or("").contains("bot:a") { "bot:b" } else { "bot:a" };
                faux_tool_use(vec![faux_call(
                    "call-message",
                    "message_bot",
                    json!({ "bot": target, "message": "Help" }),
                )])
            };
            Box::pin(async move { Ok(message) })
        })
    };
    let faux = Script::new((0..8).map(|_| step()).collect());
    let build_registry = {
        let (courier_slot, count, gate) = (Arc::clone(&courier_slot), Arc::clone(&count), Arc::clone(&gate));
        Arc::new(move |bot_id: &str| {
            let registry = DurableRegistry::new();
            let prompt_bot = bot_id.to_owned();
            registry.register_section(DurableSection {
                key: "aiden-base".to_owned(),
                resolve: Arc::new(move || {
                    let prompt_bot = prompt_bot.clone();
                    Box::pin(async move { Ok(Some(prompt_bot)) })
                }),
            });
            registry.install(DurableExtension {
                name: "test-tools".to_owned(),
                tools: vec![free_message_bot_tool(
                    bot_id,
                    Arc::clone(&courier_slot),
                    Arc::clone(&count),
                    Arc::clone(&gate),
                )],
            });
            registry
        })
    };
    let listeners_for_hook = Arc::clone(&listeners);
    let mut setup = Setup::new(&faux).known(["bot:a", "bot:b"]);
    setup.build_registry = Some(build_registry);
    setup.hooks = BotSessionServiceHooks {
        on_state_change: Some(Arc::new(move |bot_id, _state| {
            let callbacks: Vec<BotMessageStateListener> =
                listeners_for_hook.lock().unwrap().iter().map(|(_, listener)| Arc::clone(listener)).collect();
            for listener in callbacks {
                listener(bot_id);
            }
        })),
        ..BotSessionServiceHooks::default()
    };
    let forget_slot = Arc::clone(&courier_slot);
    setup.delete_effects = vec![Arc::new(move |bot_id: String| {
        let slot = Arc::clone(&forget_slot);
        Box::pin(async move {
            if let Some(courier) = slot.get() {
                courier.forget_bot(&bot_id)?;
            }
            Ok(())
        })
    })];
    let service = setup.open(profile.path());
    let handle = tokio::runtime::Handle::current();
    let now = Arc::new(now_ms);
    let courier = Arc::new(BotMessageCourier::new(BotMessageCourierDeps::new(
        Arc::clone(&ledger),
        Arc::new(BotSessionServiceCourierAdapter::new(service.clone(), handle.clone())),
        Arc::new(|| Ok(cross_message_roster())),
        Arc::new(|| true),
        Arc::new(BotApprovalRegistry::new()),
        Arc::new({
            let listeners = Arc::clone(&listeners);
            move |listener: BotMessageStateListener| {
                let id = next_listener.fetch_add(1, Ordering::SeqCst) + 1;
                listeners.lock().unwrap().push((id, listener));
                let listeners = Arc::clone(&listeners);
                Box::new(move || {
                    listeners.lock().unwrap().retain(|(key, _)| *key != id);
                })
            }
        }),
        Arc::new(move || now()),
        tokio_bot_message_timer(handle),
    )));
    courier_slot.set(Arc::clone(&courier)).ok().unwrap();
    courier.start().unwrap();
    let first = service.send("bot:a", input("ask the peer", "person-bot:a")).await.unwrap();
    let second = service.send("bot:b", input("ask the peer", "person-bot:b")).await.unwrap();
    let outcome = async {
        wait_for("both host-free tool acceptances", async || count.load(Ordering::SeqCst) == 2).await;
        let pause = {
            let service = service.clone();
            tokio::spawn(async move { service.pause("bot:a", BotPauseOrigin::Mac).await })
        };
        let deletion = {
            let service = service.clone();
            tokio::spawn(async move { service.delete_bot("bot:b").await })
        };
        gate.add_permits(1);
        pause.await.unwrap().unwrap();
        deletion.await.unwrap().unwrap();
        courier.dispose();
        service.shutdown().await.unwrap();
        assert_eq!(
            ledger.open().unwrap().iter().filter(|row| row.from_bot_id == "bot:b" || row.to_bot_id == "bot:b").count(),
            0
        );
        Ok::<(), String>(())
    }
    .await;
    if outcome.is_err() {
        gate.add_permits(1);
        courier.dispose();
    }
    let _ = (first, second);
    outcome.unwrap();
}

struct QuietFunnel;

impl BotIssueDeliveryFunnel for QuietFunnel {
    fn deliver(&self, _input: BotIssueDeliveryInput) -> Result<String, String> {
        Ok("sent".to_owned())
    }
}

fn issues_for(
    profile: &Path,
    service: &BotSessionService,
    marker_fails: &Arc<AtomicBool>,
    failures: &Arc<AtomicUsize>,
) -> (BotIssueStore, BotIssueService) {
    let root = profile.to_path_buf();
    let store = BotIssueStore::new(Arc::new(move || root.clone()));
    let (service, marker_fails, failures) = (service.clone(), Arc::clone(marker_fails), Arc::clone(failures));
    let handle = tokio::runtime::Handle::current();
    let issues = BotIssueService::new(BotIssueServiceDeps {
        store: store.clone(),
        // The entry is committed; then the answer is lost, so the issue's own marker is never saved.
        append_entry: Arc::new(move |bot_id, kind, data| {
            handle.block_on(service.append_entry(bot_id, kind, Some(data), None))?;
            if kind == BOT_ISSUE_STATUS_ENTRY_KIND && marker_fails.load(Ordering::SeqCst) {
                return Err("marker disk busy".to_owned());
            }
            Ok(())
        }),
        funnel: Arc::new(QuietFunnel),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 2_000),
        on_error: Some(Arc::new(move |_| {
            failures.fetch_add(1, Ordering::SeqCst);
        })),
    });
    (store, issues)
}

/// ts: issue status append remains one durable entry across marker failures and service/runtime restart
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue_status_append_remains_one_durable_entry_across_marker_failures_and_service_runtime_restart() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(Vec::new());
    let (marker_fails, failures) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
    let statuses = async |service: &BotSessionService| {
        let entries = service.conversation("bot:a").await.unwrap().all_entries().unwrap();
        entries.into_iter().filter(|entry| entry.kind == BOT_ISSUE_STATUS_ENTRY_KIND).collect::<Vec<_>>()
    };
    let list = async |issues: &BotIssueService, open: bool| {
        let issues = issues.clone();
        tokio::task::spawn_blocking(move || issues.list("bot:a", open)).await.unwrap().unwrap()
    };

    let first = Setup::new(&faux).open(profile.path());
    let (store, issues) = issues_for(profile.path(), &first, &marker_fails, &failures);
    let raise = BotIssueRaise {
        bot_id: "bot:a".to_owned(),
        kind: BotIssueKind::AccessNeeded,
        dedupe_key: "access:taxes".to_owned(),
        title: "Needs you".to_owned(),
        body: "Waiting".to_owned(),
        routine_id: None,
        access: Some(BotIssueAccess {
            label: "Taxes".to_owned(),
            folder_path: Some("/Taxes".to_owned()),
            root_id: None,
            authorization: BotAccessAuthorization {
                policy_revision: "private-policy".to_owned(),
                request_ids: vec!["private-run".to_owned()],
                target: "folder".to_owned(),
                root: "/Taxes".to_owned(),
                identity: Some(BotAccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
                root_id: None,
                choices: ["not_now", "always", "once"].map(str::to_owned).into(),
                inventory_revision: None,
            },
        }),
        actions: vec![BotIssueAction::DismissAccess],
        quiet: false,
    };
    let (issue, dismissed) = {
        let issues = issues.clone();
        tokio::task::spawn_blocking(move || {
            let issue = issues.raise(&raise).unwrap();
            let dismissed = issues.act("bot:a", &issue.id, &BotIssueAction::DismissAccess);
            (issue, dismissed.map(|_| ()))
        })
        .await
        .unwrap()
    };
    assert!(dismissed.unwrap_err().to_string().contains("marker disk busy"));
    assert_eq!(statuses(&first).await.len(), 1, "the append committed before the marker failed");
    assert_eq!(store.read("bot:a").unwrap()[0].status_appended, Some(false));
    for _ in 0..2 {
        let before = failures.load(Ordering::SeqCst);
        assert!(list(&issues, true).await.is_empty());
        wait_for("the repair to fail", async || failures.load(Ordering::SeqCst) > before).await;
        assert_eq!(statuses(&first).await.len(), 1, "read retries must reuse the committed effect");
    }
    first.shutdown().await.unwrap();

    let second = Setup::new(&faux).open(profile.path());
    let (store, issues) = issues_for(profile.path(), &second, &marker_fails, &failures);
    let before = failures.load(Ordering::SeqCst);
    list(&issues, false).await;
    wait_for("the repair to fail", async || failures.load(Ordering::SeqCst) > before).await;
    assert_eq!(
        statuses(&second).await.len(),
        1,
        "a fresh issue service and reopened SQLite session dedupe the same settlement"
    );
    marker_fails.store(false, Ordering::SeqCst);
    list(&issues, false).await;
    wait_for("the marker", async || store.read("bot:a").unwrap()[0].status_appended == Some(true)).await;
    let entries = statuses(&second).await;
    assert_eq!(entries.len(), 1);
    let data = entries[0].data.clone().unwrap();
    let status = serde_json::to_value(bot_issue_status_of(&data).unwrap()).unwrap();
    assert_eq!(status, json!({ "issueId": issue.id, "resolution": "dismissed", "resolvedAt": 2000 }));
    let mut keys: Vec<&str> = data.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["effectId", "issueId", "resolution", "resolvedAt"],
        "host metadata adds only dedupe identity, never private access authorization"
    );
    assert_eq!(faux.calls(), 0, "repairs never run inference");
    second.shutdown().await.unwrap();
}

/// ts: stop calls onStopped after aborting the running tool and before publishing settled state
#[tokio::test]
async fn stop_calls_on_stopped_after_aborting_the_running_tool_and_before_publishing_settled_state() {
    let profile = tempfile::tempdir().unwrap();
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let mut tool = hold.tool.clone();
    tool.execute = {
        let (execute, order) = (Arc::clone(&hold.tool.execute), Arc::clone(&order));
        Arc::new(move |args, api, signal| {
            let running = execute(args, api, signal);
            let order = Arc::clone(&order);
            Box::pin(async move {
                let ended = running.await;
                order.lock().unwrap().push("aborted".to_owned());
                ended
            })
        })
    };
    let service = {
        let (stopped, published) = (Arc::clone(&order), Arc::clone(&order));
        Setup::new(&Script::new(vec![call_tool("hold", "wait")]))
            .tools(vec![tool])
            .hooks(|hooks| {
                hooks.on_stopped =
                    Some(Arc::new(move |bot_id| stopped.lock().unwrap().push(format!("stopped:{bot_id}"))));
                hooks.on_state_change = Some(Arc::new(move |_, state| {
                    if *state == BotSessionState::Idle {
                        published.lock().unwrap().push("state:idle".to_owned());
                    }
                }));
            })
            .open(profile.path())
    };
    service.stop("bot:a").await.unwrap();
    assert!(order.lock().unwrap().is_empty(), "idle Stop has no stop callback");
    service.send("bot:a", input("Work", "desk-stop-plan")).await.unwrap();
    wait_for("the running tool", async || hold.executions().len() == 1).await;
    order.lock().unwrap().clear();
    service.stop("bot:a").await.unwrap();
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    assert_eq!(*order.lock().unwrap(), vec!["aborted", "stopped:bot:a", "state:idle"]);
    service.stop("bot:a").await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["aborted", "stopped:bot:a", "state:idle"]);
    service.shutdown().await.unwrap();
}

/// ts: stop with expectedSubmissionId stops only the intended submission and spares a successor turn
#[tokio::test]
async fn stop_with_expected_submission_id_stops_only_the_intended_submission_and_spares_a_successor_turn() {
    let profile = tempfile::tempdir().unwrap();
    let stopped: Arc<Mutex<Vec<String>>> = Arc::default();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "first"), call_tool("hold", "second")]);
    let recorded = Arc::clone(&stopped);
    let service = Setup::new(&faux)
        .tools(vec![hold.tool.clone()])
        .hooks(|hooks| {
            hooks.on_stopped = Some(Arc::new(move |bot_id| recorded.lock().unwrap().push(bot_id.to_owned())));
        })
        .open(profile.path());
    let stop = async |expected: &str| service.stop_with_options::<fn()>("bot:a", Some(expected), None).await.unwrap();
    let first = service.send("bot:a", input("First job", "tg:bot:a:1:0:10")).await.unwrap();
    wait_for("the first turn", async || hold.executions().len() == 1).await;
    assert!(stop(&first.submission_id).await);
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    assert_eq!(*stopped.lock().unwrap(), vec!["bot:a"]);

    let second = service.send("bot:a", input("Second job", "tg:bot:a:1:0:11")).await.unwrap();
    wait_for("the second turn", async || hold.executions().len() == 2).await;
    assert!(!stop(&first.submission_id).await, "stale Stop replay leaves successor running");
    assert_eq!(
        service.state("bot:a").await.unwrap(),
        BotSessionState::Running { submission_id: second.submission_id.clone() }
    );
    assert_eq!(stopped.lock().unwrap().len(), 1);
    assert!(stop(&second.submission_id).await);
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    assert_eq!(*stopped.lock().unwrap(), vec!["bot:a", "bot:a"]);
    service.shutdown().await.unwrap();
}

/// ts: dismiss calls onStopped once after the interrupted turn settles, before publishing, and never on no-op or replay
#[tokio::test]
async fn dismiss_calls_on_stopped_once_after_the_interrupted_turn_settles_before_publishing() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let inspected: Arc<Mutex<Vec<Value>>> = Arc::default();
    let shared: Arc<OnceLock<aiden_bot_runtime::durable_harness::DurableConversation>> = Arc::default();
    let service = {
        let (stopped, published) = (Arc::clone(&order), Arc::clone(&order));
        let (inspected, shared) = (Arc::clone(&inspected), Arc::clone(&shared));
        Setup::new(&Script::new(vec![say("must not run")]))
            .hooks(|hooks| {
                hooks.on_stopped = Some(Arc::new(move |bot_id| {
                    stopped.lock().unwrap().push(format!("stopped:{bot_id}"));
                    let entries = shared.get().unwrap().all_entries().unwrap();
                    *inspected.lock().unwrap() = entries
                        .into_iter()
                        .filter(|entry| entry.kind == BOT_NOTICE_ENTRY_KIND)
                        .filter_map(|entry| entry.data)
                        .collect();
                }));
                hooks.on_state_change = Some(Arc::new(move |_, state| {
                    if *state == BotSessionState::Idle {
                        published.lock().unwrap().push("state:idle".to_owned());
                    }
                }));
            })
            .open(profile.path())
    };
    service.initialize().await.unwrap();
    assert!(shared.set(service.conversation("bot:killed").await.unwrap()).is_ok());
    order.lock().unwrap().clear();
    service.stop("bot:killed").await.unwrap();
    assert!(order.lock().unwrap().is_empty(), "Stop on interrupted is a no-op");
    assert_eq!(service.dismiss_request("bot:killed", "dismiss-plan").await.unwrap(), BotSessionState::Idle);
    assert_eq!(*order.lock().unwrap(), vec!["stopped:bot:killed", "state:idle"]);
    assert_eq!(
        *inspected.lock().unwrap(),
        vec![json!({ "notice": "interrupted", "submissionId": submission_id })],
        "dismissal is already durable at the hook"
    );
    service.dismiss_request("bot:killed", "dismiss-plan").await.unwrap();
    service.dismiss_request("bot:killed", "another-dismiss").await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["stopped:bot:killed", "state:idle"]);
    service.shutdown().await.unwrap();
}

/// ts: Dismiss after a restart makes no provider request and keeps the partial as interrupted
#[tokio::test]
async fn dismiss_after_a_restart_makes_no_provider_request_and_keeps_the_partial_as_interrupted() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("must not run")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    assert_eq!(service.dismiss_request("bot:killed", "desk-3").await.unwrap(), BotSessionState::Idle);
    assert_eq!(service.dismiss_request("bot:killed", "phone-3").await.unwrap(), BotSessionState::Idle);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(faux.calls(), 0);
    assert_eq!(
        notices(&service, "bot:killed").await,
        vec![json!({ "notice": "interrupted", "submissionId": submission_id })]
    );
    assert_eq!(entry_kinds(&service, "bot:killed").await, vec!["pi.user", ASSISTANT_ENTRY_KIND, BOT_NOTICE_ENTRY_KIND]);
    service.shutdown().await.unwrap();
}

/// ts: sending while interrupted keeps the partial, marks it interrupted, and runs the new turn
#[tokio::test]
async fn sending_while_interrupted_keeps_the_partial_marks_it_interrupted_and_runs_the_new_turn() {
    let profile = tempfile::tempdir().unwrap();
    let killed = kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("fresh reply")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    let sent = service.send("bot:killed", input("new question", "desk-2")).await.unwrap();
    assert_eq!(reply(&service, "bot:killed", &sent.submission_id).await, completed("fresh reply"));
    assert_eq!(faux.calls(), 1, "only the new turn reaches the provider");
    let view = service.conversation("bot:killed").await.unwrap().context(None).unwrap();
    let partial =
        view.entries.iter().find(|entry| entry.kind == ASSISTANT_ENTRY_KIND).expect("the interrupted partial answer");
    let model = serde_json::to_string(partial.model.first().unwrap()).unwrap();
    assert!(model.contains("word word"), "the interrupted partial answer is kept: {model}");
    assert_eq!(notices(&service, "bot:killed").await, vec![json!({ "notice": "interrupted", "submissionId": killed })]);
    assert_eq!(service.state("bot:killed").await.unwrap(), BotSessionState::Idle);
    service.shutdown().await.unwrap();
}

fn question_args() -> Value {
    json!({
        "questions": [{
            "question": "Which colour should the banner use?",
            "header": "Colour",
            "options": [
                { "label": "Blue", "description": "Calm and cool." },
                { "label": "Green", "description": "Fresh." },
            ],
        }],
    })
}

fn question_call_reply() -> Reply {
    let message = faux_tool_use(vec![faux_call("call-question", "ask_user_question", question_args())]);
    Box::new(move |_, _| {
        let message = message.clone();
        Box::pin(async move { Ok(message) })
    })
}

fn question_tool(bot_id: &str, questions: &BotQuestions) -> DurableTool {
    let candidate = bot_question_candidate(bot_id, questions);
    let replay = effective_tool_replay(&candidate);
    adapt_bot_tool_candidate(&candidate, replay)
}

fn recording_offered(offered: &Arc<Mutex<Vec<Vec<String>>>>, inner: Reply) -> Reply {
    let offered = Arc::clone(offered);
    let inner = Mutex::new(Some(inner));
    Box::new(move |request, signal| {
        offered.lock().unwrap().push(request.tool_names.clone());
        let inner = inner.lock().unwrap().take().expect("one model call");
        inner(request, signal)
    })
}

fn question_tool_results(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .filter(|message| message.get("toolName").and_then(Value::as_str) == Some("ask_user_question"))
        .collect()
}

fn registry_from_tools(tools: Vec<DurableTool>) -> BuildRegistry {
    Arc::new(move |_| {
        let registry = DurableRegistry::new();
        registry.install(DurableExtension { name: "test-tools".to_owned(), tools: tools.clone() });
        registry
    })
}

/// ts: each queued input runs with the tool policy of its own ingress
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_queued_input_runs_with_the_tool_policy_of_its_own_ingress() {
    let profile = tempfile::tempdir().unwrap();
    let questions = create_bot_questions();
    let asked = Arc::new(AtomicUsize::new(0));
    {
        let questions_for_change = questions.clone();
        let asked_for_change = Arc::clone(&asked);
        let _unsubscribe = questions.on_change(move |bot_id| {
            let pending = questions_for_change.pending(Some(bot_id)).len();
            asked_for_change.fetch_max(pending, Ordering::SeqCst);
        });
    }
    let gate = Arc::new(Semaphore::new(0));
    let slow = CountingTool::new("run_command", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let offered: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let faux = Script::new(vec![
        recording_offered(&offered, call_tool("run_command", "x")),
        recording_offered(&offered, say("first done")),
        recording_offered(&offered, question_call_reply()),
        recording_offered(&offered, say("routine done")),
        recording_offered(&offered, say("second done")),
    ]);
    let service =
        Setup::new(&faux).tools(vec![slow.tool.clone(), question_tool("bot:a", &questions)]).open(profile.path());
    let first = service.send("bot:a", input("run it", "desk-1")).await.unwrap();
    wait_for("the first turn's tool", async || slow.executions().len() == 1).await;
    let routine = service
        .send(
            "bot:a",
            BotSendInput {
                if_not_interrupted: true,
                routine_label: Some("Daily digest".to_owned()),
                ..input("daily digest", "routine:task-1:2026-10-07T09:00:00.000Z")
            },
        )
        .await
        .unwrap();
    let second = service.send("bot:a", input("and then?", "desk-2")).await.unwrap();
    gate.add_permits(1);
    assert!(matches!(reply(&service, "bot:a", &first.submission_id).await, BotReplyOutcome::Completed { .. }));
    wait_for("the queued turns to finish", async || {
        asked.load(Ordering::SeqCst) > 0 || service.state("bot:a").await.unwrap() == BotSessionState::Idle
    })
    .await;
    assert_eq!(asked.load(Ordering::SeqCst), 0, "the routine never shows a question card");
    assert_eq!(reply(&service, "bot:a", &routine.submission_id).await, completed("routine done"));
    assert_eq!(reply(&service, "bot:a", &second.submission_id).await, completed("second done"));

    let offered = offered.lock().unwrap().clone();
    assert!(offered[0].contains(&"ask_user_question".to_owned()), "the desktop turn offers questions");
    assert_eq!(offered[2], offered[0], "the routine's request declares the same tools");
    assert_eq!(offered[4], offered[0], "the desktop follow-up declares the same tools");

    let entries = service.conversation("bot:a").await.unwrap().context(None).unwrap().entries;
    let results = question_tool_results(&entries);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].get("isError"), Some(&json!(true)), "the routine's question call is refused");
    assert!(
        serde_json::to_string(&results[0]).unwrap().contains("not available on this turn"),
        "the refusal names why the tool cannot run"
    );
    service.shutdown().await.unwrap();
}

/// ts: a routine queued before a quit keeps its own tool policy after Resume
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_queued_before_a_quit_keeps_its_own_tool_policy_after_resume() {
    let profile = tempfile::tempdir().unwrap();
    let before_questions = create_bot_questions();
    let before_run = CountingTool::new("run_command", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let mut before_setup = Setup::new(&Script::new(vec![call_tool("run_command", "x")]));
    before_setup.build_registry =
        Some(registry_from_tools(vec![before_run.tool.clone(), question_tool("bot:a", &before_questions)]));
    let before = before_setup.open(profile.path());
    before.send("bot:a", input("run it", "desk-1")).await.unwrap();
    wait_for("the first turn", async || {
        matches!(before.state("bot:a").await.unwrap(), BotSessionState::Running { .. })
    })
    .await;
    let routine = before
        .send(
            "bot:a",
            BotSendInput {
                if_not_interrupted: true,
                ..input("daily digest", "routine:task-1:2026-10-07T09:00:00.000Z")
            },
        )
        .await
        .unwrap();
    before.shutdown().await.unwrap();

    let questions = create_bot_questions();
    let asked = Arc::new(AtomicUsize::new(0));
    {
        let questions_for_change = questions.clone();
        let asked_for_change = Arc::clone(&asked);
        let _unsubscribe = questions.on_change(move |bot_id| {
            let pending = questions_for_change.pending(Some(bot_id)).len();
            asked_for_change.fetch_max(pending, Ordering::SeqCst);
        });
    }
    let offered: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let text_reply = |text: &'static str| -> Reply {
        Box::new(move |_, _| {
            let message = faux_text(text);
            Box::pin(async move { Ok(message) })
        })
    };
    let faux = Script::new(vec![
        recording_offered(&offered, text_reply("first done")),
        recording_offered(&offered, question_call_reply()),
        recording_offered(&offered, text_reply("routine done")),
    ]);
    let run_command = CountingTool::new("run_command", ToolReplay::Unsafe, ToolRun::Done);
    let mut setup = Setup::new(&faux);
    setup.build_registry =
        Some(registry_from_tools(vec![run_command.tool.clone(), question_tool("bot:a", &questions)]));
    let service = setup.open(profile.path());
    service.initialize().await.unwrap();
    assert!(matches!(service.state("bot:a").await.unwrap(), BotSessionState::Interrupted { .. }));
    service.resume_with_options("bot:a", Some("resume-1"), None).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &routine.submission_id).await, completed("routine done"));

    let offered = offered.lock().unwrap().clone();
    assert!(offered[0].contains(&"ask_user_question".to_owned()), "the resumed desktop turn offers questions");
    assert_eq!(offered[1], offered[0], "the queued routine declares the same tools");
    assert_eq!(asked.load(Ordering::SeqCst), 0, "the resumed routine never shows a question card");
    let entries = service.conversation("bot:a").await.unwrap().context(None).unwrap().entries;
    let results = question_tool_results(&entries);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].get("isError"), Some(&json!(true)), "the routine keeps its policy after Resume");
    service.shutdown().await.unwrap();
}

/// ts: ordinary sends keep the attended preparation for their tools
#[tokio::test]
async fn ordinary_sends_keep_the_attended_preparation_for_their_tools() {
    let profile = tempfile::tempdir().unwrap();
    let tool = CountingTool::new("person_tool", ToolReplay::Unsafe, ToolRun::Done);
    let registry = DurableRegistry::new();
    let prepare_registry = registry.clone();
    let prepare_tool = tool.tool.clone();
    let faux = Script::new(vec![call_tool("person_tool", "person action"), say("person complete")]);
    let mut setup = Setup::new(&faux);
    let shared = registry.clone();
    setup.build_registry = Some(Arc::new(move |_| shared.clone()));
    setup.hooks.prepare_tools = Some(Arc::new(move |_bot_id: String, turn: Option<String>| {
        let registry = prepare_registry.clone();
        let tool = prepare_tool.clone();
        Box::pin(async move {
            let tools = if turn.is_none() { vec![tool] } else { Vec::new() };
            registry.replace_extension(DurableExtension { name: "test-tools".to_owned(), tools });
            Ok(())
        })
    }));
    let service = setup.open(profile.path());
    let person = service.send("bot:a", input("An ordinary action", "person")).await.unwrap();
    assert_eq!(reply(&service, "bot:a", &person.submission_id).await, completed("person complete"));
    assert_eq!(tool.executions(), vec!["person action".to_owned()]);
    service.shutdown().await.unwrap();
}

/// ts: queued Bot replies preserve the active person's tool inventory
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_bot_replies_preserve_the_active_persons_tool_inventory() {
    let profile = tempfile::tempdir().unwrap();
    let entered = Arc::new(Semaphore::new(0));
    let held = Arc::new(Semaphore::new(0));
    let entered_reply = Arc::clone(&entered);
    let held_reply = Arc::clone(&held);
    let call_first = faux_tool_use(vec![faux_call("call-person_tool", "person_tool", json!({ "text": "first" }))]);
    let first: Reply = Box::new(move |_, _| {
        let entered = Arc::clone(&entered_reply);
        let held = Arc::clone(&held_reply);
        let message = call_first.clone();
        Box::pin(async move {
            entered.add_permits(1);
            held.acquire().await.unwrap().forget();
            Ok(message)
        })
    });
    let tool = CountingTool::new("person_tool", ToolReplay::Unsafe, ToolRun::Done);
    let registry = DurableRegistry::new();
    let prepare_registry = registry.clone();
    let prepare_tool = tool.tool.clone();
    let faux =
        Script::new(vec![first, call_tool("person_tool", "second"), say("person complete"), say("reply complete")]);
    let mut setup = Setup::new(&faux);
    let shared = registry.clone();
    setup.build_registry = Some(Arc::new(move |_| shared.clone()));
    setup.hooks.prepare_tools = Some(Arc::new(move |_bot_id: String, turn: Option<String>| {
        let registry = prepare_registry.clone();
        let tool = prepare_tool.clone();
        Box::pin(async move {
            let tools =
                if turn.as_deref().is_some_and(|id| id.starts_with("botreply:")) { Vec::new() } else { vec![tool] };
            registry.replace_extension(DurableExtension { name: "test-tools".to_owned(), tools });
            Ok(())
        })
    }));
    let service = setup.open(profile.path());
    let person = service.send("bot:a", input("Two actions", "person")).await.unwrap();
    entered.acquire().await.unwrap().forget();
    let delivery_id = DELIVERY;
    let reply_input = BotSendInput {
        bot_message: Some(bot_message("reply", "J", "Jester", "Pong")),
        ..input("A later reply", &format!("botreply:{delivery_id}"))
    };
    let response = service.send("bot:a", reply_input).await.unwrap();
    held.add_permits(1);
    assert_eq!(reply(&service, "bot:a", &person.submission_id).await, completed("person complete"));
    assert_eq!(tool.executions(), vec!["first".to_owned(), "second".to_owned()]);
    assert_eq!(reply(&service, "bot:a", &response.submission_id).await, completed("reply complete"));
    service.shutdown().await.unwrap();
}

/// Real plans and run grants, wired to a session the way the desktop app wires them.
struct PlanStore {
    plans: Arc<BotPlans>,
    access: Arc<BotRunAccess>,
    profile: PathBuf,
}

struct EndRuns(Arc<BotPlans>);

impl BotPlanRunEndPort for EndRuns {
    fn end_runs(&self, bot_id: &str, reason: BotPlanEndReason) -> Result<(), PlanError> {
        self.0.end_runs(bot_id, reason).wait()
    }
}

impl PlanStore {
    fn new(profile: &Path) -> Self {
        let access = Arc::new(BotRunAccess::new(now_ms));
        Self { plans: Self::open(profile, &access), access, profile: profile.to_path_buf() }
    }

    fn open(profile: &Path, access: &Arc<BotRunAccess>) -> Arc<BotPlans> {
        let access = Arc::clone(access);
        Arc::new(create_bot_plans(BotPlansOptions::new(
            profile,
            |_| Ok(true),
            |_, _| Ok(()),
            move |bot_id, plan_id| {
                access.revoke_owner(bot_id, RunAccessOwner { kind: "plan".to_owned(), id: plan_id.to_owned() });
            },
        )))
    }

    fn restart(&mut self) {
        self.plans = Self::open(&self.profile, &self.access);
    }

    fn lifecycle(&self) -> Arc<BotPlanLifecycle> {
        Arc::new(create_bot_plan_lifecycle(BotPlanLifecycleDeps {
            plans: Arc::new(EndRuns(Arc::clone(&self.plans))),
            on_error: None,
        }))
    }

    fn status(&self, bot_id: &str) -> Option<BotPlanStatus> {
        self.plans.current(bot_id, None).wait().unwrap().map(|plan| plan.status)
    }

    fn root(&self, bot_id: &str, request_id: &str) -> Option<PathBuf> {
        self.access.location(bot_id, &[Some(request_id.to_owned())], "policy").map(|location| location.root)
    }

    fn approve(&self, bot_id: &str, request_id: &str) {
        let mut proposal = BotPlanProposal {
            title: "Calendar job".to_owned(),
            why: "Finish the task".to_owned(),
            steps: vec!["Do the work".to_owned(), "Finish the task".to_owned()],
            items: vec![BotPlanItem::Shell { id: "i1".to_owned() }],
            authorization: BotPlanAuthorization {
                policy_revision: "policy".to_owned(),
                binding_revision: "binding".to_owned(),
                proposal_fingerprint: String::new(),
                rules: Vec::new(),
                folder: None,
            },
        };
        proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
        let requested =
            self.plans.request(BotPlanRequest::new(bot_id, "p1", "plan-call", proposal, vec![request_id.to_owned()]));
        assert_eq!(self.status(bot_id), Some(BotPlanStatus::Pending));
        let answered = self.plans.respond(bot_id, "p1", BotPlanDecision::Approve).wait().unwrap();
        assert_eq!(answered, BotPlanRespondOutcome::Done);
        requested.wait().unwrap();
        let grant = |request_id: &str, root: &str, inode: &str, owner: &str, id: &str| BotRunAccessGrant {
            request_ids: vec![request_id.to_owned()],
            target: BotAccessTarget::Folder,
            key: root.to_owned(),
            root: root.to_owned(),
            label: root.to_owned(),
            identity: Some(RunAccessIdentity { device: "1".to_owned(), inode: inode.to_owned() }),
            policy_revision: "policy".to_owned(),
            access: BotFileToolAccess::Write,
            owner: RunAccessOwner { kind: owner.to_owned(), id: id.to_owned() },
            expires_at: now_ms() + 60_000,
            granted_at: now_ms(),
        };
        let plan_grant = grant(request_id, "/Plan", "2", "plan", "p1");
        let (access, bot) = (Arc::clone(&self.access), bot_id.to_owned());
        let granted = self.plans.grant_fresh_access(bot_id, "p1", move || {
            access.grant(&bot, plan_grant).map_err(|error| PlanError::new(error.message()))
        });
        assert!(granted.wait().unwrap());
        self.access.grant(bot_id, grant("other-task", "/Other", "3", "access", "other")).unwrap();
        assert_eq!(self.root(bot_id, request_id), Some(PathBuf::from("/Plan")));
    }
}

fn plan_hooks(lifecycle: &Arc<BotPlanLifecycle>) -> impl FnOnce(&mut BotSessionServiceHooks) {
    use aiden_bots::plans::{BotSessionKind, BotSessionState as PlanSessionState};
    let (stopped, changed) = (Arc::clone(lifecycle), Arc::clone(lifecycle));
    move |hooks| {
        hooks.on_stopped = Some(Arc::new(move |bot_id| stopped.stopped(bot_id)));
        hooks.on_state_change = Some(Arc::new(move |bot_id, state| {
            let kind = match state {
                BotSessionState::Idle => BotSessionKind::Idle,
                BotSessionState::NeedsModel => BotSessionKind::NeedsModel,
                BotSessionState::ModelError { .. } => BotSessionKind::ModelError,
                BotSessionState::Running { .. } => BotSessionKind::Running,
                BotSessionState::Interrupted { .. } => BotSessionKind::Interrupted,
                BotSessionState::Paused { .. } => BotSessionKind::Paused,
            };
            changed.state_changed(bot_id, PlanSessionState::new(kind));
        }));
    }
}

/// ts: real Stop ends a live plan and revokes only its grant before subsequent use
#[tokio::test]
async fn real_stop_ends_a_live_plan_and_revokes_only_its_grant_before_subsequent_use() {
    let profile = tempfile::tempdir().unwrap();
    let store = PlanStore::new(profile.path());
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let service = Setup::new(&Script::new(vec![call_tool("hold", "wait")]))
        .tools(vec![hold.tool.clone()])
        .hooks(plan_hooks(&store.lifecycle()))
        .open(profile.path());
    service.send("bot:a", input("Work", "desk-plan-run")).await.unwrap();
    wait_for("the running tool", async || hold.executions().len() == 1).await;
    store.approve("bot:a", "desk-plan-run");
    service.stop("bot:a").await.unwrap();
    assert_eq!(store.status("bot:a"), Some(BotPlanStatus::Stopped));
    assert_eq!(store.root("bot:a", "desk-plan-run"), None);
    assert_eq!(store.root("bot:a", "other-task"), Some(PathBuf::from("/Other")));
    service.shutdown().await.unwrap();
}

fn plan_state_of_session(state: &BotSessionState) -> PlanSessionState {
    let kind = match state {
        BotSessionState::Idle => BotSessionKind::Idle,
        BotSessionState::NeedsModel => BotSessionKind::NeedsModel,
        BotSessionState::ModelError { .. } => BotSessionKind::ModelError,
        BotSessionState::Running { .. } => BotSessionKind::Running,
        BotSessionState::Interrupted { .. } => BotSessionKind::Interrupted,
        BotSessionState::Paused { .. } => BotSessionKind::Paused,
    };
    PlanSessionState::new(kind)
}

fn plan_state_of_live(state: &BotLiveSessionState) -> PlanSessionState {
    let kind = match state {
        BotLiveSessionState::Idle => BotSessionKind::Idle,
        BotLiveSessionState::NeedsModel => BotSessionKind::NeedsModel,
        BotLiveSessionState::ModelError { .. } => BotSessionKind::ModelError,
        BotLiveSessionState::Running { .. } => BotSessionKind::Running,
        BotLiveSessionState::Interrupted { .. } => BotSessionKind::Interrupted,
        BotLiveSessionState::Paused { .. } => BotSessionKind::Paused,
        BotLiveSessionState::Unavailable { .. } => BotSessionKind::Idle,
    };
    PlanSessionState::new(kind)
}

/// ts: natural completion ends a real plan after a running observation and revokes its grant
#[tokio::test]
async fn natural_completion_ends_a_real_plan_after_a_running_observation_and_revokes_its_grant() {
    let profile = tempfile::tempdir().unwrap();
    let store = PlanStore::new(profile.path());
    let lifecycle = store.lifecycle();
    let gate = Arc::new(Semaphore::new(0));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let models = Script::new(vec![call_tool("hold", "wait"), say("Done")]);
    let projection_slot: Arc<Mutex<Option<SessionBotLiveProjection>>> = Arc::default();
    let service = {
        let (stopped, changed, slot) = (Arc::clone(&lifecycle), Arc::clone(&lifecycle), Arc::clone(&projection_slot));
        Setup::new(&models)
            .tools(vec![hold.tool.clone()])
            .hooks(move |hooks| {
                hooks.on_stopped = Some(Arc::new(move |bot_id| stopped.stopped(bot_id)));
                hooks.on_state_change = Some(Arc::new(move |bot_id, state| {
                    changed.state_changed(bot_id, plan_state_of_session(state));
                    if let Some(projection) = slot.lock().unwrap().as_ref() {
                        projection.notify_state(bot_id, BotLiveSessionState::from(state.clone()));
                    }
                }));
            })
            .open(profile.path())
    };
    let service = Arc::new(service);
    let plans = Arc::clone(&store.plans);
    let plan_dep = Arc::new(move |bot_id: String| {
        let plans = Arc::clone(&plans);
        Box::pin(async move { plans.current(&bot_id, None).wait().ok().flatten() })
            as LiveBoxFuture<Option<BotPlanView>>
    });
    let settled_lifecycle = Arc::clone(&lifecycle);
    let svc_conv = Arc::clone(&service);
    let svc_state = Arc::clone(&service);
    let svc_quiet = Arc::clone(&service);
    let deps = SessionLiveProjectionDeps {
        conversation: Arc::new(move |bot_id| {
            let svc = Arc::clone(&svc_conv);
            Box::pin(async move {
                let conv = svc.conversation(&bot_id).await?;
                Ok(Arc::new(conv) as Arc<dyn LiveConversationPort>)
            })
        }),
        state: Arc::new(move |bot_id| {
            let svc = Arc::clone(&svc_state);
            Box::pin(async move { svc.state(&bot_id).await.map(BotLiveSessionState::from) })
        }),
        question: None,
        handoff: None,
        access_request: None,
        plan: Some(plan_dep),
        quiet_inputs: Arc::new(move |bot_id, ids| {
            let svc = Arc::clone(&svc_quiet);
            Box::pin(async move { svc.quiet_submissions(&bot_id, &ids).await.map_err(|error| error.message) })
        }),
        approval_pending: None,
        issue_pending: None,
        now: None,
        run_starts: None,
        connect_card_status: None,
        schedule: None,
        max_pending: None,
        classify_retry_ms: None,
        new_epoch: None,
        on_run_settled: Some(Arc::new(move |bot_id, state| {
            settled_lifecycle.settled(&bot_id, plan_state_of_live(&state));
        })),
        on_error: None,
    };
    let projection = create_session_live_projection(deps);
    *projection_slot.lock().unwrap() = Some(projection.clone());
    let sent = service.send("bot:a", input("Work", "desk-plan-complete")).await.unwrap();
    wait_for("the running tool", async || hold.executions().len() == 1).await;
    store.approve("bot:a", "desk-plan-complete");
    let events: Arc<Mutex<Vec<SessionBotLiveEvent>>> = Arc::default();
    let sink = {
        let events = Arc::clone(&events);
        Arc::new(move |event: SessionBotLiveEvent| {
            events.lock().unwrap().push(event);
            Ok(())
        })
    };
    let subscription = projection.subscribe("bot:a", sink).await.unwrap();
    let plan = subscription.snapshot.plan.as_ref().expect("the live plan");
    assert_eq!(plan.status, BotPlanStatus::Active);
    let plan_json = serde_json::to_value(plan).unwrap();
    for private_key in [
        "authorization",
        "requestIds",
        "proposal",
        "toolCallId",
        "policyRevision",
        "bindingRevision",
        "proposalFingerprint",
    ] {
        assert!(!plan_json.as_object().unwrap().contains_key(private_key), "{private_key} stays main-only");
    }
    projection.refresh_plan("bot:a").await;
    store.plans.mark_step("bot:a", &[Some("desk-plan-complete".to_owned())], 1, BotPlanStepMark::Done).wait().unwrap();
    projection.refresh_plan("bot:a").await;
    wait_for("a real public plan event", async || {
        events.lock().unwrap().iter().any(|event| matches!(event.body, SessionBotLiveEventBody::Plan { .. }))
    })
    .await;
    let plan_event = {
        let events = events.lock().unwrap();
        events
            .iter()
            .find_map(|event| match &event.body {
                SessionBotLiveEventBody::Plan { plan } => plan.clone(),
                _ => None,
            })
            .expect("the plan event")
    };
    assert!(
        !serde_json::to_string(&plan_event).unwrap().contains("desk-plan-complete"),
        "raw request identity never enters the plan event"
    );
    gate.add_permits(1);
    assert_eq!(reply(&service, "bot:a", &sent.submission_id).await, completed("Done"));
    wait_for("the projection to observe natural completion and end the plan", async || {
        store.status("bot:a") == Some(BotPlanStatus::Finished)
    })
    .await;
    assert_eq!(store.status("bot:a"), Some(BotPlanStatus::Finished));
    assert_eq!(store.root("bot:a", "desk-plan-complete"), None);
    assert_eq!(store.root("bot:a", "other-task"), Some(PathBuf::from("/Other")));
    projection.close(None).await;
    service.shutdown().await.unwrap();
}

/// ts: recovered unfinished approval survives observation, Dismiss ends it and revokes its own grant
#[tokio::test]
async fn recovered_unfinished_approval_survives_observation_dismiss_ends_it_and_revokes_its_own_grant() {
    let profile = tempfile::tempdir().unwrap();
    let submission_id = kill_mid_stream(profile.path()).await;
    let mut store = PlanStore::new(profile.path());
    store.approve("bot:killed", "req-killed");
    store.restart();
    let models = Script::new(vec![say("must not run")]);
    let service = Setup::new(&models).hooks(plan_hooks(&store.lifecycle())).open(profile.path());
    let initial = service.state("bot:killed").await.unwrap();
    assert_eq!(initial, BotSessionState::Idle, "initial state precedes unfinished-run recovery");
    assert_eq!(store.status("bot:killed"), Some(BotPlanStatus::Active));
    service.initialize().await.unwrap();
    assert_eq!(service.state("bot:killed").await.unwrap(), interrupted(&submission_id));
    assert_eq!(
        store.status("bot:killed"),
        Some(BotPlanStatus::Active),
        "opening and initial observations do not finish recovered approval"
    );
    service.stop("bot:killed").await.unwrap();
    assert_eq!(store.status("bot:killed"), Some(BotPlanStatus::Active), "idle/interrupted Stop is a no-op");
    service.dismiss_request("bot:killed", "dismiss-plan-lifecycle").await.unwrap();
    assert_eq!(store.status("bot:killed"), Some(BotPlanStatus::Stopped));
    assert_eq!(store.root("bot:killed", "req-killed"), None);
    assert_eq!(store.root("bot:killed", "other-task"), Some(PathBuf::from("/Other")));
    assert_eq!(models.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: metadata commits dedupe concurrent issue effects and cannot append after deletion begins
#[tokio::test]
async fn metadata_commits_dedupe_concurrent_issue_effects_and_cannot_append_after_deletion_begins() {
    let profile = tempfile::tempdir().unwrap();
    let (entered, release) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
    let (deleting, deletion_held) = (Arc::clone(&entered), Arc::clone(&release));
    let setup = Setup::new(&Script::new(Vec::new())).hooks(|hooks| {
        hooks.before_delete = Some(Arc::new(move |_| {
            let (deleting, held) = (Arc::clone(&deleting), Arc::clone(&deletion_held));
            Box::pin(async move {
                deleting.add_permits(1);
                held.acquire().await.unwrap().forget();
                Ok(())
            })
        }));
    });
    let service = setup.open(profile.path());
    let data = json!({ "effectId": "issue-settled-once", "issueId": "issue-1", "resolution": "fixed" });
    let append = |data: Value| service.append_entry("bot:a", BOT_ISSUE_STATUS_ENTRY_KIND, Some(data), None);
    let (one, two) = tokio::join!(append(data.clone()), append(data.clone()));
    assert!(one.unwrap() ^ two.unwrap());
    let entries = entry_kinds(&service, "bot:a").await;
    assert_eq!(entries.iter().filter(|kind| *kind == BOT_ISSUE_STATUS_ENTRY_KIND).count(), 1);

    let deletion = {
        let service = service.clone();
        tokio::spawn(async move { service.delete_bot("bot:a").await })
    };
    entered.acquire().await.unwrap().forget();
    let mut late = data.clone();
    late["effectId"] = json!("late-old-owner");
    assert!(append(late).await.unwrap_err().contains("no longer exists"));
    release.add_permits(1);
    deletion.await.unwrap().unwrap();
    assert!(append(data).await.unwrap_err().contains("no longer exists"));
    service.shutdown().await.unwrap();
}

/// ts: shutdown interrupts in-flight awaitReply for Resume and rejects late appendEntry commits
#[tokio::test]
async fn shutdown_interrupts_in_flight_await_reply_for_resume_and_rejects_late_append_entry_commits() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![slow()]);
    let service = Setup::new(&faux).open(profile.path());
    let sent = service.send("bot:a", input("Long work", "req-shutdown-race")).await.unwrap();
    wait_for("the turn to start", async || faux.calls() == 1).await;
    let waiting = {
        let service = service.clone();
        tokio::spawn(async move { reply(&service, "bot:a", &sent.submission_id).await })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    service.shutdown().await.unwrap();
    assert_eq!(waiting.await.unwrap(), BotReplyOutcome::Interrupted { settled: false });
    let late = json!({ "effectId": "after-shutdown" });
    let refused = service.append_entry("bot:a", BOT_ISSUE_STATUS_ENTRY_KIND, Some(late), None).await.unwrap_err();
    assert!(refused.contains("shutting down") || refused.contains("shut down") || refused.contains("closed"));
}

/// rust-only: one Bot's slow command never holds up another Bot
#[tokio::test]
async fn a_slow_command_on_one_bot_does_not_block_another() {
    let profile = tempfile::tempdir().unwrap();
    let release = Arc::new(Semaphore::new(0));
    let held = Arc::clone(&release);
    let setup = Setup::new(&Script::new(vec![say("from b")])).hooks(|hooks| {
        hooks.before_delete = Some(Arc::new(move |_| {
            let held = Arc::clone(&held);
            Box::pin(async move {
                held.acquire().await.unwrap().forget();
                Ok(())
            })
        }));
    });
    let service = setup.open(profile.path());
    let deletion = {
        let service = service.clone();
        tokio::spawn(async move { service.delete_bot("bot:a").await })
    };
    settle().await;
    let sent = service.send("bot:b", input("hi", "desk-b")).await.unwrap();
    assert_eq!(reply(&service, "bot:b", &sent.submission_id).await, completed("from b"));
    release.add_permits(1);
    deletion.await.unwrap().unwrap();
    service.shutdown().await.unwrap();
}

/// rust-only: a turn resumed after a restart runs on the Bot's current model
#[tokio::test]
async fn resume_after_a_restart_binds_the_bots_current_model() {
    let profile = tempfile::tempdir().unwrap();
    kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("resumed")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    assert!(service.resume_with_options("bot:killed", None, None).await.unwrap().resumed);
    wait_idle(&service, "bot:killed").await;
    assert_eq!(faux.requests.lock().unwrap()[0].model, Some(faux_ref()));
    assert!(!entry_kinds(&service, "bot:killed").await.contains(&TOOL_RESULT_ENTRY_KIND.to_owned()));
    service.shutdown().await.unwrap();
}
