//! port-of: main/services/bot-messages/real-courier.test.ts

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_bot_runtime::bot_message_sessions::{
    BotSessionServiceCourierAdapter, block_on_handle, tokio_bot_message_timer,
};
use aiden_bot_runtime::bot_session_service::{
    BotReplyOutcome as RuntimeReplyOutcome, BotSendInput as RuntimeSendInput, BotSessionServiceHooks,
    BotSessionServiceOptions, create_bot_session_service_with_hooks,
};
use aiden_bot_runtime::durable_harness::{
    DurableConversation, DurableExtension, DurableModelProvider, DurableModelRef, DurableModelRequest, DurableRegistry,
    DurableTool, SubmitInput, ToolExecutionResult, ToolReplay,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::messages::approvals::BotApprovalRegistry;
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessageDeliveryInput, BotMessagePost, BotMessagePostResult,
};
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffectKind, BotMessageLedger, BotMessageLedgerOptions,
    BotMessageLedgerUnavailable, BotMessageReceipt, BotMessageReserve, create_bot_message_ledger,
};
use aiden_bots::messages::roster::BotRosterEntry;
use aiden_bots::messages::sessions::{
    BotMessageSessions, BotReplyWait, BotSendInput, BotSendResult, BotSessionError, BotSessionState, BotTaskWait,
};
use aiden_bots::messages::shared::{BOT_MESSAGE_STATUS_ENTRY_KIND, BotMessageStatusEntryData, BotMessageStatusOutcome};
use aiden_bots::messages::tool::{MessageBotTool, MessageBotToolCall, MessageBotToolDeps};
use aiden_core::{Clock, SystemClock};
use aiden_json::Value;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, ToolCall};
use tempfile::TempDir;
use tokio::sync::Notify;

use crate::support::{faux_call, faux_text, faux_tool_use};

type SharedCourier = Arc<OnceLock<Arc<BotMessageCourier>>>;

/// What the durable `message_bot` tool of a run did.
#[derive(Default)]
struct HeldMessage {
    task_id: Mutex<Option<u64>>,
    delivery_id: Mutex<Option<String>>,
    release: AsyncGate,
}

/// `message_bot` as a durable tool that keeps running after its message was accepted.
fn message_bot_tool(bot_id: &str, courier: SharedCourier, held: Arc<HeldMessage>) -> DurableTool {
    let bot_id = bot_id.to_owned();
    DurableTool {
        name: "message_bot".to_owned(),
        description: "Message another Bot.".to_owned(),
        parameters: serde_json::json!({ "type": "object" }),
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
                memo: Arc::new(move |key, candidate: &Value| {
                    let candidate = serde_json::from_str(&aiden_json::to_string(candidate)).unwrap();
                    let saved = memo_api.memo(key, candidate).map_err(|error| error.to_string())?;
                    aiden_json::parse(&saved.to_string()).map_err(|error| error.to_string())
                }),
                run_request_ids: Arc::new(move || Ok(runs.clone())),
                signal: None,
                task_id: Some(api.task_id.to_string()),
            };
            let tool = MessageBotTool::new(&bot_id, deps, Some(call));
            let held = Arc::clone(&held);
            Box::pin(async move {
                *held.task_id.lock().unwrap() = Some(api.task_id);
                let args = aiden_json::parse(&args.to_string()).unwrap();
                let result = tool.execute(&args).map_err(|error| error.to_string())?;
                *held.delivery_id.lock().unwrap() =
                    result.details.get("deliveryId").and_then(Value::as_str).map(str::to_owned);
                held.release.wait(&signal).await;
                Ok(ToolExecutionResult {
                    output: vec![serde_json::json!({ "type": "text", "text": "sent" })],
                    ..Default::default()
                })
            })
        }),
    }
}

/// Another input submitted straight to a Bot's conversation on the n-th model lookup.
#[derive(Default)]
struct AdmissionRace {
    lookups_left: AtomicUsize,
    conversation: Mutex<Option<DurableConversation>>,
}

#[derive(Default)]
struct AsyncGate {
    open: AtomicBool,
    notify: Notify,
}

impl AsyncGate {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn release(&self) {
        self.open.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    async fn wait(&self, signal: &BotSignal) {
        while !self.open.load(Ordering::SeqCst) && !signal.aborted() {
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
    }
}

#[derive(Clone)]
enum RuntimeStep {
    Reply(String),
    Failed(String),
    Gated(Arc<AsyncGate>, String),
    BlockingTool,
    PersonToolCall(String),
    MessageBot(&'static str, &'static str),
}

struct BotScriptModel {
    steps: Arc<Mutex<VecDeque<RuntimeStep>>>,
    calls: Arc<AtomicUsize>,
}

impl DurableModelProvider for BotScriptModel {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let step = self.steps.lock().unwrap().pop_front().unwrap_or_else(|| RuntimeStep::Reply("default".to_owned()));
        Box::pin(async move {
            match step {
                RuntimeStep::Reply(text) => Ok(faux_text(&text)),
                RuntimeStep::Failed(err) => Err(err),
                RuntimeStep::Gated(gate, text) => {
                    gate.wait(&signal).await;
                    if signal.aborted() { Err("aborted".to_owned()) } else { Ok(faux_text(&text)) }
                }
                RuntimeStep::BlockingTool => {
                    let mut out = faux_text("");
                    out.content = vec![Content::ToolCall(ToolCall {
                        id: "block-1".to_owned(),
                        name: "blocking_tool".to_owned(),
                        arguments: aiden_json::Object::new(),
                        arguments_error: None,
                        namespace: None,
                        thought_signature: None,
                    })];
                    out.stop_reason = StopReason::ToolUse;
                    Ok(out)
                }
                RuntimeStep::MessageBot(bot, message) => Ok(faux_tool_use(vec![faux_call(
                    "message-1",
                    "message_bot",
                    serde_json::json!({ "bot": bot, "message": message }),
                )])),
                RuntimeStep::PersonToolCall(label) => {
                    let mut args = aiden_json::Object::new();
                    args.insert("label", aiden_json::Value::from(label.as_str()));
                    let mut out = faux_text("");
                    out.content = vec![Content::ToolCall(ToolCall {
                        id: "person-tool-1".to_owned(),
                        name: "person_tool".to_owned(),
                        arguments: args,
                        arguments_error: None,
                        namespace: None,
                        thought_signature: None,
                    })];
                    out.stop_reason = StopReason::ToolUse;
                    Ok(out)
                }
            }
        })
    }
}

fn blocking_durable_tool(executions: Arc<AtomicUsize>) -> DurableTool {
    DurableTool {
        name: "blocking_tool".to_owned(),
        description: "Blocks until aborted.".to_owned(),
        parameters: serde_json::json!({ "type": "object" }),
        replay: ToolReplay::Safe,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_args, _api, signal| {
            executions.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err("aborted".to_owned())
            })
        }),
    }
}

fn person_durable_tool(executions: Arc<Mutex<Vec<String>>>, gate: Arc<Mutex<Option<Arc<AsyncGate>>>>) -> DurableTool {
    DurableTool {
        name: "person_tool".to_owned(),
        description: "Person-attended tool.".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": { "label": { "type": "string" } } }),
        replay: ToolReplay::Safe,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |args, _api, signal| {
            let label = args.get("label").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
            let executions = Arc::clone(&executions);
            let gate = gate.lock().unwrap().clone();
            Box::pin(async move {
                executions.lock().unwrap().push(label);
                if let Some(g) = gate {
                    g.wait(&signal).await;
                }
                Ok(ToolExecutionResult {
                    output: vec![serde_json::json!({ "type": "text", "text": "done" })],
                    ..Default::default()
                })
            })
        }),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OpCounts {
    reads: usize,
    writes: usize,
    timers: usize,
    waits: usize,
}

struct CountingLedger {
    inner: Arc<dyn BotMessageLedger>,
    counts: Arc<Mutex<OpCounts>>,
    read_delay_ms: Arc<AtomicU64>,
    window_ms: Option<i64>,
    clock: Arc<SystemClock>,
}

impl CountingLedger {
    fn sleep_read(&self) {
        self.counts.lock().unwrap().reads += 1;
        let ms = self.read_delay_ms.load(Ordering::SeqCst);
        if ms > 0 {
            let (_tx, rx) = std::sync::mpsc::channel::<()>();
            let _ = rx.recv_timeout(Duration::from_millis(ms));
        }
    }
    fn bump_write(&self) {
        self.counts.lock().unwrap().writes += 1;
    }
}

impl BotMessageLedger for CountingLedger {
    fn reserve(&self, mut input: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable> {
        self.bump_write();
        if let Some(w) = self.window_ms {
            input.deadline = self.clock.now_ms() + w;
        }
        self.inner.reserve(input)
    }
    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.sleep_read();
        self.inner.get(id)
    }
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.sleep_read();
        self.inner.receipt(id)
    }
    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.sleep_read();
        self.inner.open()
    }
    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.sleep_read();
        self.inner.receipts()
    }
    fn update(
        &self,
        id: &str,
        mutate: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.bump_write();
        self.inner.update(id, mutate)
    }
    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable> {
        self.bump_write();
        self.inner.collect_receipt(id, task_id)
    }
    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.bump_write();
        self.inner.forget_bot(bot_id)
    }
}

#[derive(Debug, Clone)]
struct RecordedSend {
    bot_id: String,
}

struct CountingSessions {
    inner: BotSessionServiceCourierAdapter,
    sends: Arc<Mutex<Vec<RecordedSend>>>,
    refusals: Arc<Mutex<Vec<Option<String>>>>,
    active_waits: Arc<AtomicUsize>,
    counts: Arc<Mutex<OpCounts>>,
}

impl BotMessageSessions for CountingSessions {
    fn ready(&self) -> bool {
        self.inner.ready()
    }

    fn send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let res = self.inner.send(bot_id, input);
        if let Err(error) = &res {
            self.refusals.lock().unwrap().push(error.name.clone());
        }
        let res = res?;
        self.sends.lock().unwrap().push(RecordedSend { bot_id: bot_id.to_owned() });
        Ok(res)
    }
    fn state(&self, bot_id: &str) -> BotSessionState {
        self.inner.state(bot_id)
    }
    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String> {
        self.inner.submission_for_request(bot_id, request_id)
    }
    fn await_reply(&self, bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        self.counts.lock().unwrap().waits += 1;
        self.active_waits.fetch_add(1, Ordering::SeqCst);
        let active_done = Arc::clone(&self.active_waits);
        let active_cancel = Arc::clone(&self.active_waits);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_cancel = Arc::clone(&finished);
        let cancel = self.inner.await_reply(
            bot_id,
            submission_id,
            Box::new(move |outcome| {
                if !finished.swap(true, Ordering::SeqCst) {
                    active_done.fetch_sub(1, Ordering::SeqCst);
                }
                done(outcome);
            }),
        );
        Box::new(move || {
            cancel();
            if !finished_cancel.swap(true, Ordering::SeqCst) {
                active_cancel.fetch_sub(1, Ordering::SeqCst);
            }
        })
    }
    fn mark_silent(&self, bot_id: &str, submission_id: &str) {
        self.inner.mark_silent(bot_id, submission_id);
    }
    fn append_entry(&self, bot_id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.inner.append_entry(bot_id, kind, data)
    }
    fn await_message_task_settlement(
        &self,
        bot_id: &str,
        task_id: &str,
        done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        self.inner.await_message_task_settlement(bot_id, task_id, done)
    }
}

#[derive(Default)]
struct RuntimeCourierOptions {
    window_ms: Option<i64>,
    resolve_model: Option<Arc<dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync>>,
    spending_refusal: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
}

struct RuntimeCourierFixture {
    _temp: TempDir,
    file: PathBuf,
    adapter: BotSessionServiceCourierAdapter,
    courier: Arc<BotMessageCourier>,
    ledger: Arc<dyn BotMessageLedger>,
    sends: Arc<Mutex<Vec<RecordedSend>>>,
    deliveries: Arc<Mutex<Vec<BotMessageDeliveryInput>>>,
    errors: Arc<Mutex<Vec<String>>>,
    active_waits: Arc<AtomicUsize>,
    counts: Arc<Mutex<OpCounts>>,
    read_delay_ms: Arc<AtomicU64>,
    model_calls: HashMap<String, Arc<AtomicUsize>>,
    blocking_tool_execs: HashMap<String, Arc<AtomicUsize>>,
    person_tool_execs: Arc<Mutex<Vec<String>>>,
    person_tool_gate: Arc<Mutex<Option<Arc<AsyncGate>>>>,
    ids: AtomicUsize,
    refusals: Arc<Mutex<Vec<Option<String>>>>,
    held: Arc<HeldMessage>,
    race: Arc<AdmissionRace>,
}

impl RuntimeCourierFixture {
    fn new(handle: tokio::runtime::Handle, bots: Vec<(&str, Vec<RuntimeStep>)>, opts: RuntimeCourierOptions) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let file = root.join("bot-messages.json");

        let mut scripts: HashMap<String, Arc<Mutex<VecDeque<RuntimeStep>>>> = HashMap::new();
        let mut model_calls: HashMap<String, Arc<AtomicUsize>> = HashMap::new();
        let mut blocking_tool_execs: HashMap<String, Arc<AtomicUsize>> = HashMap::new();
        let bot_names: Vec<String> = bots.iter().map(|(id, _)| (*id).to_owned()).collect();
        for (id, steps) in bots {
            scripts.insert(id.to_owned(), Arc::new(Mutex::new(steps.into_iter().collect())));
            model_calls.insert(id.to_owned(), Arc::new(AtomicUsize::new(0)));
            blocking_tool_execs.insert(id.to_owned(), Arc::new(AtomicUsize::new(0)));
        }

        let person_tool_execs = Arc::new(Mutex::new(Vec::new()));
        let person_tool_gate: Arc<Mutex<Option<Arc<AsyncGate>>>> = Arc::new(Mutex::new(None));

        let scripts_c = scripts.clone();
        let calls_c = model_calls.clone();
        let models_fn = Arc::new(move |slot: &SessionSlot| -> Arc<dyn DurableModelProvider> {
            let steps = scripts_c.get(slot.bot_id()).cloned().unwrap_or_else(|| Arc::new(Mutex::new(VecDeque::new())));
            let calls = calls_c.get(slot.bot_id()).cloned().unwrap_or_else(|| Arc::new(AtomicUsize::new(0)));
            Arc::new(BotScriptModel { steps, calls })
        });

        let block_execs_c = blocking_tool_execs.clone();
        let p_execs_c = Arc::clone(&person_tool_execs);
        let p_gate_c = Arc::clone(&person_tool_gate);
        let held = Arc::new(HeldMessage::default());
        let shared_courier: SharedCourier = Arc::new(OnceLock::new());
        let (held_tool, courier_tool) = (Arc::clone(&held), Arc::clone(&shared_courier));
        let build_registry = Arc::new(move |slot: &SessionSlot| {
            let bot_id = slot.bot_id();
            let reg = DurableRegistry::new();
            let be = block_execs_c.get(bot_id).cloned().unwrap_or_else(|| Arc::new(AtomicUsize::new(0)));
            reg.install(DurableExtension {
                name: "courier-test-tools".to_owned(),
                tools: vec![
                    blocking_durable_tool(be),
                    person_durable_tool(Arc::clone(&p_execs_c), Arc::clone(&p_gate_c)),
                    message_bot_tool(bot_id, Arc::clone(&courier_tool), Arc::clone(&held_tool)),
                ],
            });
            reg
        });

        let resolve_opt = opts.resolve_model.clone();
        let race = Arc::new(AdmissionRace::default());
        let race_c = Arc::clone(&race);
        let resolve_model = Arc::new(move |bot_id: String| {
            let opt = resolve_opt.clone();
            let race = Arc::clone(&race_c);
            Box::pin(async move {
                if bot_id == "B" {
                    let left = race.lookups_left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
                    let conversation = race.conversation.lock().unwrap().clone();
                    if let (Ok(1), Some(conversation)) = (left, conversation) {
                        let input = SubmitInput::input("person racing admission").with_request_id("competing-person");
                        conversation.submit(input).await.map_err(|error| error.to_string())?;
                    }
                }
                match opt {
                    Some(f) => {
                        f(&bot_id).map(|m| m.map(|id| DurableModelRef { provider: "openai".into(), model_id: id }))
                    }
                    None => Ok(Some(DurableModelRef { provider: "openai".into(), model_id: "faux-1".into() })),
                }
            }) as Pin<Box<dyn Future<Output = Result<Option<DurableModelRef>, String>> + Send>>
        });

        let hooks = BotSessionServiceHooks {
            spending_refusal: opts.spending_refusal.clone().map(|refusal| {
                Arc::new(move |bot_id: String, _| {
                    let refusal = refusal(&bot_id);
                    Box::pin(async move { Ok(refusal) })
                        as Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>
                }) as Arc<dyn Fn(String, _) -> _ + Send + Sync>
            }),
            ..BotSessionServiceHooks::default()
        };
        let options = BotSessionServiceOptions {
            profile_dir: root.clone(),
            config_dir: None,
            service_dir: None,
            models: models_fn,
            build_registry: Some(build_registry),
            resolve_model,
            known_bot_ids: None,
            after_paused: Vec::new(),
            delete_effects: Vec::new(),
            on_pause_error: None,
            on_deleted: None,
            now: None,
        };
        let service = create_bot_session_service_with_hooks(options, hooks).unwrap();

        let adapter = BotSessionServiceCourierAdapter::new(service, handle.clone());

        let clock = Arc::new(SystemClock::new());
        let counts = Arc::new(Mutex::new(OpCounts::default()));
        let read_delay_ms = Arc::new(AtomicU64::new(0));
        let file_for_ledger = file.clone();
        let clock_for_ledger = Arc::clone(&clock);
        let raw_ledger: Arc<dyn BotMessageLedger> = create_bot_message_ledger(BotMessageLedgerOptions::new(
            move || file_for_ledger.clone(),
            move || clock_for_ledger.now_ms(),
        ));
        let ledger: Arc<dyn BotMessageLedger> = Arc::new(CountingLedger {
            inner: raw_ledger,
            counts: Arc::clone(&counts),
            read_delay_ms: Arc::clone(&read_delay_ms),
            window_ms: opts.window_ms,
            clock: Arc::clone(&clock),
        });

        let sends = Arc::new(Mutex::new(Vec::new()));
        let refusals = Arc::new(Mutex::new(Vec::new()));
        let active_waits = Arc::new(AtomicUsize::new(0));
        let sessions: Arc<dyn BotMessageSessions> = Arc::new(CountingSessions {
            inner: adapter.clone(),
            sends: Arc::clone(&sends),
            refusals: Arc::clone(&refusals),
            active_waits: Arc::clone(&active_waits),
            counts: Arc::clone(&counts),
        });

        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let now_fn = {
            let c = Arc::clone(&clock);
            Arc::new(move || c.now_ms())
        };

        let opening = handle.clone();
        let base_timer = tokio_bot_message_timer(handle);
        let counts_timer = Arc::clone(&counts);
        let set_timer = Arc::new(move |cb, delay| {
            counts_timer.lock().unwrap().timers += 1;
            base_timer(cb, delay)
        });

        let roster_names = bot_names.clone();
        let roster_fn = Arc::new(move || {
            Ok(roster_names
                .iter()
                .map(|id| BotRosterEntry {
                    id: id.clone(),
                    name: id.clone(),
                    purpose: "helper".to_owned(),
                    accepts_messages: true,
                    sends_messages: true,
                    unavailable: None,
                })
                .collect::<Vec<_>>())
        });

        let approvals = Arc::new(BotApprovalRegistry::new());
        let mut deps = BotMessageCourierDeps::new(
            Arc::clone(&ledger),
            sessions,
            roster_fn,
            Arc::new(|| true),
            approvals,
            Arc::new(|_cb| Box::new(|| {})),
            now_fn,
            set_timer,
        );
        let del_c = Arc::clone(&deliveries);
        deps.deliver = Some(Arc::new(move |d| {
            del_c.lock().unwrap().push(d);
            Ok(())
        }));
        let err_c = Arc::clone(&errors);
        deps.report = Some(Arc::new(move |msg| {
            err_c.lock().unwrap().push(msg.to_owned());
        }));

        let courier = Arc::new(BotMessageCourier::new(deps));
        assert!(shared_courier.set(Arc::clone(&courier)).is_ok());
        // As main does before it starts the messages (bot-session-lifecycle-core.ts:93-98).
        let opened = adapter.service().clone();
        block_on_handle(&opening, async move { opened.initialize().await }).unwrap();
        courier.start().unwrap();

        Self {
            _temp: temp,
            file,
            adapter,
            courier,
            ledger,
            sends,
            deliveries,
            errors,
            active_waits,
            counts,
            read_delay_ms,
            model_calls,
            blocking_tool_execs,
            person_tool_execs,
            person_tool_gate,
            ids: AtomicUsize::new(1),
            refusals,
            held,
            race,
        }
    }

    fn post(&self, from: &str, to: &str) -> BotMessagePostResult {
        let n = self.ids.fetch_add(1, Ordering::SeqCst);
        let id = format!("00000000-0000-4000-8000-{n:012x}");
        self.courier.post(BotMessagePost::new(from, to, "hello", id))
    }

    async fn send_person(&self, bot_id: &str, text: &str, request_id: &str) -> String {
        let mut input = RuntimeSendInput::new(text);
        input.request_id = Some(request_id.to_owned());
        self.adapter.service().send(bot_id, input).await.unwrap().submission_id
    }

    async fn status_entries(&self, bot_id: &str) -> Vec<BotMessageStatusEntryData> {
        let entries = self.adapter.service().conversation(bot_id).await.unwrap().all_entries().unwrap();
        let rows = entries.into_iter().filter(|entry| entry.kind == BOT_MESSAGE_STATUS_ENTRY_KIND);
        rows.map(|entry| serde_json::from_value(entry.data.unwrap()).unwrap()).collect()
    }

    fn models_calls(&self, bot_id: &str) -> usize {
        self.model_calls.get(bot_id).map(|c| c.load(Ordering::SeqCst)).unwrap_or(0)
    }

    fn blocking_tool_executions(&self, bot_id: &str) -> usize {
        self.blocking_tool_execs.get(bot_id).map(|c| c.load(Ordering::SeqCst)).unwrap_or(0)
    }

    async fn until(&self, cond: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for condition");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn dispose(self) {
        self.courier.dispose();
        let _ = self.adapter.service().shutdown().await;
    }
}

fn inode_of(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).expect("stat").ino()
}

fn sent_id(result: &BotMessagePostResult) -> String {
    result.delivery_id().expect("sent").to_owned()
}

/// ts: a real busy target settles naturally and admits its saved request without a state-change wake
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_busy_target_settles_naturally_and_admits_its_saved_request_without_a_state_change_wake() {
    let busy = AsyncGate::new();
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            ("A", vec![RuntimeStep::Reply("For person".into())]),
            (
                "B",
                vec![
                    RuntimeStep::Gated(Arc::clone(&busy), "Person's result".into()),
                    RuntimeStep::Reply("Answer".into()),
                ],
            ),
        ],
        RuntimeCourierOptions::default(),
    );
    f.send_person("B", "person", "person").await;
    f.until(|| f.models_calls("B") == 1).await;
    f.post("A", "B");
    f.until(|| f.active_waits.load(Ordering::SeqCst) == 1).await;
    assert_eq!(f.sends.lock().unwrap().len(), 0);
    busy.release();
    f.until(|| f.deliveries.lock().unwrap().len() == 1).await;
    assert_eq!(f.sends.lock().unwrap().len(), 2);
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

/// ts: a real busy reply recipient settles naturally and gets its saved reply
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_busy_reply_recipient_settles_naturally_and_gets_its_saved_reply() {
    let busy = AsyncGate::new();
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            (
                "A",
                vec![
                    RuntimeStep::Gated(Arc::clone(&busy), "Initial person turn".into()),
                    RuntimeStep::Reply("Final for person".into()),
                ],
            ),
            ("B", vec![RuntimeStep::Reply("B answer".into())]),
        ],
        RuntimeCourierOptions::default(),
    );
    f.send_person("A", "person", "person").await;
    f.until(|| f.models_calls("A") == 1).await;
    f.post("A", "B");
    f.until(|| f.sends.lock().unwrap().len() == 1 && f.active_waits.load(Ordering::SeqCst) == 1).await;
    assert_eq!(f.models_calls("A"), 1);
    busy.release();
    f.until(|| f.deliveries.lock().unwrap().len() == 1).await;
    assert_eq!(f.sends.lock().unwrap()[1].bot_id, "A");
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

/// ts: two senders share one busy-submission wait and drain through a real target naturally
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_senders_share_one_busy_submission_wait_and_drain_through_a_real_target_naturally() {
    let busy = AsyncGate::new();
    let first = AsyncGate::new();
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            ("A", vec![RuntimeStep::Reply("A final".into())]),
            ("C", vec![RuntimeStep::Reply("C final".into())]),
            (
                "B",
                vec![
                    RuntimeStep::Gated(Arc::clone(&busy), "Person result".into()),
                    RuntimeStep::Gated(Arc::clone(&first), "First Bot result".into()),
                    RuntimeStep::Reply("Second Bot result".into()),
                ],
            ),
        ],
        RuntimeCourierOptions::default(),
    );
    f.send_person("B", "person", "person").await;
    f.until(|| f.models_calls("B") == 1).await;
    let a = f.post("A", "B");
    let c = f.post("C", "B");
    assert_eq!(a.status(), "sent");
    assert_eq!(c.status(), "sent");
    f.until(|| f.counts.lock().unwrap().waits >= 1 && f.ledger.open().unwrap().len() == 2).await;
    assert_eq!(f.active_waits.load(Ordering::SeqCst), 1);
    busy.release();
    f.until(|| f.models_calls("B") == 2).await;
    first.release();
    f.until(|| f.deliveries.lock().unwrap().len() == 2).await;
    assert_eq!(f.sends.lock().unwrap().iter().filter(|s| s.bot_id == "B").count(), 2);
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

impl RuntimeCourierFixture {
    /// Wait until the last worker, which still reads the row after its final write, has gone quiet. A
    /// courier that keeps polling never does.
    async fn workers_stopped(&self) {
        let quiet = Duration::from_millis(60 + 2 * self.read_delay_ms.load(Ordering::SeqCst));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let before = self.counts.lock().unwrap().clone();
            tokio::time::sleep(quiet).await;
            if *self.counts.lock().unwrap() == before {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "the courier kept working: {before:?}");
        }
    }
}

async fn real_timers_become_quiescent(outcome: &str, read_delay_ms: u64) {
    let busy = AsyncGate::new();
    let expired = outcome == "expired";
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            ("A", Vec::new()),
            (
                "B",
                vec![if expired {
                    RuntimeStep::Gated(Arc::clone(&busy), "Person result".into())
                } else {
                    RuntimeStep::Reply("[SILENT]".into())
                }],
            ),
        ],
        RuntimeCourierOptions { window_ms: expired.then_some(80), ..RuntimeCourierOptions::default() },
    );
    f.read_delay_ms.store(read_delay_ms, Ordering::SeqCst);
    if expired {
        f.send_person("B", "person", "person").await;
        f.until(|| f.models_calls("B") == 1).await;
    }
    let sent = f.post("A", "B");
    let delivery_id = sent_id(&sent);
    let expected = if expired { BotMessageStatusOutcome::Expired } else { BotMessageStatusOutcome::Silent };
    f.until(|| {
        f.ledger.get(&delivery_id).unwrap().and_then(|row| row.outcome).and_then(|o| o.status()) == Some(expected)
            && f.ledger.open().unwrap().is_empty()
    })
    .await;
    let inode = inode_of(&f.file);
    f.workers_stopped().await;
    let before = f.counts.lock().unwrap().clone();
    tokio::time::sleep(Duration::from_millis(140)).await;
    assert_eq!(f.counts.lock().unwrap().clone(), before);
    assert_eq!(inode_of(&f.file), inode);
    assert_eq!(f.active_waits.load(Ordering::SeqCst), 0);
    if expired {
        assert!(matches!(f.adapter.state("B"), BotSessionState::Running { .. }));
    }
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    busy.release();
    f.dispose().await;
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_timers_and_ledger_operations_become_quiescent_after_expired() {
    real_timers_become_quiescent("expired", 0).await;
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_timers_and_ledger_operations_become_quiescent_after_silent() {
    real_timers_become_quiescent("silent", 0).await;
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_timers_and_ledger_operations_become_quiescent_after_expired_with_slow_ledger_reads() {
    real_timers_become_quiescent("expired", 30).await;
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_timers_and_ledger_operations_become_quiescent_after_silent_with_slow_ledger_reads() {
    real_timers_become_quiescent("silent", 30).await;
}

/// ts: real durable tool settlement collects its receipt before display pruning
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_durable_tool_settlement_collects_its_receipt_before_display_pruning() {
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            (
                "A",
                vec![RuntimeStep::MessageBot("B", "private tool message"), RuntimeStep::Reply("Initial ended".into())],
            ),
            ("B", vec![RuntimeStep::Reply("[SILENT]".into())]),
        ],
        RuntimeCourierOptions::default(),
    );
    f.send_person("A", "Ask B", "person").await;
    f.until(|| f.held.delivery_id.lock().unwrap().is_some()).await;
    let delivery_id = f.held.delivery_id.lock().unwrap().clone().unwrap();
    let task_id = f.held.task_id.lock().unwrap().unwrap();
    let conversation = f.adapter.service().conversation("A").await.unwrap();
    assert_eq!(conversation.pending_tool_task_ids().unwrap(), vec![task_id], "the receipt names the real durable task");
    assert_eq!(f.ledger.receipt(&delivery_id).unwrap().unwrap().task_id.as_deref(), Some(task_id.to_string().as_str()));
    let saved = aiden_json::parse(&std::fs::read_to_string(&f.file).unwrap()).unwrap();
    assert!(!aiden_json::to_string(saved.get("receipts").unwrap()).contains("private tool message"));
    f.until(|| f.ledger.get(&delivery_id).unwrap().is_some_and(|row| row.status == BotMessageDeliveryStatus::Answered))
        .await;
    assert!(
        f.ledger.receipt(&delivery_id).unwrap().is_some(),
        "unsettled tool remains replayable after the delivery settles"
    );
    f.held.release.release();
    f.until(|| f.ledger.receipt(&delivery_id).unwrap().is_none()).await;
    assert!(f.ledger.get(&delivery_id).unwrap().is_some(), "display retention is independent");
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

/// ts: a real ConversationBusy admission race remains pending and wakes on the competing submission
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_conversation_busy_admission_race_remains_pending_and_wakes_on_the_competing_submission() {
    let busy = AsyncGate::new();
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![
            ("A", vec![RuntimeStep::Reply("For person".into())]),
            (
                "B",
                vec![
                    RuntimeStep::Reply("Ready".into()),
                    RuntimeStep::PersonToolCall("winning person's action".into()),
                    RuntimeStep::Reply("Person complete".into()),
                    RuntimeStep::Reply("B answer".into()),
                ],
            ),
        ],
        RuntimeCourierOptions::default(),
    );
    *f.person_tool_gate.lock().unwrap() = Some(Arc::clone(&busy));
    // B has run before, so its earlier preparation installed the attended set.
    let warm = f.send_person("B", "warm up", "warm-up").await;
    let warm = f.adapter.service().reply_outcome("B", &warm, BotSignal::new()).await.unwrap();
    assert_eq!(warm, RuntimeReplyOutcome::Completed { text: "Ready".to_owned() });
    // The courier's state read and the send's idle check each look the model up; the third lookup is the
    // send's own preparation, after that check and before its admission. The refusal is the runtime's.
    *f.race.conversation.lock().unwrap() = Some(f.adapter.service().conversation("B").await.unwrap());
    f.race.lookups_left.store(3, Ordering::SeqCst);
    let sent = f.post("A", "B");
    let sent_id = sent_id(&sent);
    f.until(|| f.models_calls("B") == 2 && f.active_waits.load(Ordering::SeqCst) == 1).await;
    assert_eq!(f.ledger.get(&sent_id).unwrap().unwrap().status, BotMessageDeliveryStatus::Delivered);
    assert_eq!(f.sends.lock().unwrap().len(), 0);
    busy.release();
    f.until(|| f.deliveries.lock().unwrap().len() == 1).await;
    assert_eq!(f.sends.lock().unwrap().len(), 2);
    assert_eq!(*f.refusals.lock().unwrap(), vec![Some("ConversationBusy".to_owned())]);
    assert_eq!(
        *f.person_tool_execs.lock().unwrap(),
        vec!["winning person's action".to_owned()],
        "the person who wins admission keeps the attended inventory"
    );
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

async fn real_unavailable_sender_keeps_reply(unavailable: &str) {
    let model_error = unavailable == "model_error";
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![("A", Vec::new()), ("B", vec![RuntimeStep::Reply("Saved answer".into())])],
        RuntimeCourierOptions {
            resolve_model: Some(Arc::new(move |id: &str| {
                if id == "A" {
                    if model_error { Err("Sign-in expired".to_owned()) } else { Ok(None) }
                } else {
                    Ok(Some("faux-model".to_owned()))
                }
            })),
            ..RuntimeCourierOptions::default()
        },
    );
    let accepted = f.post("A", "B");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.ledger.open().unwrap().is_empty()).await;
    let saved = f.status_entries("A").await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(saved[0].text.as_deref(), Some("Saved answer"));
    assert_eq!(f.models_calls("A"), 0);
    assert_eq!(f.sends.lock().unwrap().len(), 1);
    assert!(
        f.ledger
            .get(&accepted_id)
            .unwrap()
            .unwrap()
            .effects
            .iter()
            .find(|effect| effect.kind == BotMessageEffectKind::Reply)
            .and_then(|effect| effect.acknowledged_at)
            .is_some()
    );
    f.workers_stopped().await;
    let counts = f.counts.lock().unwrap().clone();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(f.counts.lock().unwrap().clone(), counts);
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

/// ts: a real ${unavailable} sender keeps the saved reply and the courier becomes quiescent
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_needs_model_sender_keeps_the_saved_reply_and_the_courier_becomes_quiescent() {
    real_unavailable_sender_keeps_reply("needs_model").await;
}

/// ts: a real ${unavailable} sender keeps the saved reply and the courier becomes quiescent
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_model_error_sender_keeps_the_saved_reply_and_the_courier_becomes_quiescent() {
    real_unavailable_sender_keeps_reply("model_error").await;
}

async fn real_reply_turn_preserves_answer(outcome: &str) {
    let stopped = outcome == "stopped";
    let reply_step = if stopped {
        RuntimeStep::BlockingTool
    } else {
        RuntimeStep::Failed("401 Unauthorized: invalid API key".into())
    };
    let f = RuntimeCourierFixture::new(
        tokio::runtime::Handle::current(),
        vec![("A", vec![reply_step]), ("B", vec![RuntimeStep::Reply("Saved target result".into())])],
        RuntimeCourierOptions::default(),
    );
    f.post("A", "B");
    if stopped {
        f.until(|| f.blocking_tool_executions("A") == 1).await;
        f.adapter.service().stop("A").await.unwrap();
    }
    f.until(|| f.ledger.open().unwrap().is_empty()).await;
    let saved = f.status_entries("A").await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(saved[0].text.as_deref(), Some("Saved target result"));
    assert_eq!(f.models_calls("A"), 1);
    assert_eq!(f.sends.lock().unwrap().len(), 2);
    assert!(!f.deliveries.lock().unwrap().iter().any(|delivery| delivery.dedupe_key.ends_with(":final")));
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}

/// ts: a real ${outcome} reply turn preserves the received answer without a replacement turn
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_failed_reply_turn_preserves_the_received_answer_without_a_replacement_turn() {
    real_reply_turn_preserves_answer("failed").await;
}

/// ts: a real ${outcome} reply turn preserves the received answer without a replacement turn
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_stopped_reply_turn_preserves_the_received_answer_without_a_replacement_turn() {
    real_reply_turn_preserves_answer("stopped").await;
}

/// ts: a real spending refusal preserves the reply immediately without running the sender
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_spending_refusal_preserves_the_reply_immediately_without_running_the_sender() {
    let f =
        RuntimeCourierFixture::new(
            tokio::runtime::Handle::current(),
            vec![("A", Vec::new()), ("B", vec![RuntimeStep::Reply("Saved budget result".into())])],
            RuntimeCourierOptions {
                spending_refusal: Some(Arc::new(|id: &str| {
                    if id == "A" { Some("Monthly limit reached".to_owned()) } else { None }
                })),
                ..RuntimeCourierOptions::default()
            },
        );
    let accepted = f.post("A", "B");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.ledger.open().unwrap().is_empty()).await;
    let rows = f.status_entries("A").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(rows[0].text.as_deref(), Some("Saved budget result"));
    assert_eq!(f.models_calls("A"), 0);
    assert_eq!(f.sends.lock().unwrap().len(), 1);
    assert!(
        f.ledger
            .get(&accepted_id)
            .unwrap()
            .unwrap()
            .effects
            .iter()
            .find(|effect| effect.kind == BotMessageEffectKind::Reply)
            .and_then(|effect| effect.acknowledged_at)
            .is_some()
    );
    assert_eq!(*f.errors.lock().unwrap(), Vec::<String>::new());
    f.dispose().await;
}
