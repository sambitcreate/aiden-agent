//! port-of: main/services/context-lifecycle-service.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal, StreamFn};
use aiden_agent_runtime::side_call_prefix::{SideCallPrefix, chat_prompt_prefix_compacted, chat_side_call_prefixes};
use aiden_agent_runtime::{CompletionRequest, EntryKind, ModelRuntimePort, SessionPort};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, llm_text, reply};
use aiden_chat_orchestration::context_lifecycle::{
    CompactChatClosedReason, CompactChatResult, CompactionPreferences, CompactionRuntime, ContextLifecycleAudience,
    ContextLifecyclePorts, ContextLifecycleService, ContextLifecycleSource,
};
use aiden_chat_orchestration::generation::pi_turn::model_ref;
use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnLease};
use aiden_compaction::PiCompactionSessionStore;
use aiden_compaction::chat_sync::sync_chat_messages_to_pi_session;
use aiden_compaction::coordinator::SummaryInstructionsHook;
use aiden_compaction::vcc::{LocalCompiler, local_compiler};
use aiden_core::{Clock, IdSource, SequentialIds};
use aiden_generation_core::compaction::CompactionEngine;
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::{AssistantMessage, Message, MessageContent, Model, StopReason, SystemMessage, Usage};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

const CHAT: &str = "chat-1";

fn object(value: Value) -> Object {
    let Value::Object(object) = value else { panic!("object") };
    object
}

pub(super) fn base_chat() -> Value {
    json!({
        "id": CHAT, "title": "Chat", "providerId": "saved-provider", "model": "saved-model",
        "messages": [], "createdAt": 1, "updatedAt": 2,
    })
}

pub(super) fn with(mut chat: Value, fields: Value) -> Value {
    let Value::Object(target) = &mut chat else { panic!("object") };
    for (key, value) in object(fields).iter() {
        target.insert(key.as_str(), value.clone());
    }
    chat
}

pub(super) fn model(provider: &str, id: &str) -> Model {
    Model { provider: provider.into(), id: id.into(), context_window: 8_000.0, max_tokens: 1_000.0, ..faux_model() }
}

fn desktop() -> ContextLifecycleAudience {
    ContextLifecycleAudience::Desktop { owner_id: "renderer:1".into() }
}

pub(super) type Resolve = Box<dyn Fn(&CancelSignal) -> Result<CompactionRuntime, String> + Send + Sync>;
/// Each hook call: the audience, the trigger, and whether it was already cancelled.
type HookCalls = Arc<Mutex<Vec<(String, &'static str, bool)>>>;
pub(super) type PreCompact = Box<dyn Fn(&str, &'static str) -> Option<SummaryInstructionsHook> + Send + Sync>;

/// The host's side, each part replaceable as the suite replaces one dependency.
pub(super) struct Ports {
    pub(super) admission: ChatTurnAdmission,
    pub(super) admitted: AtomicBool,
    pub(super) busy: bool,
    pub(super) enabled: bool,
    pub(super) skills: bool,
    pub(super) chat: Value,
    pub(super) chat_reads: Mutex<usize>,
    pub(super) siblings: Vec<Value>,
    pub(super) session: Option<Result<Option<Arc<dyn SessionPort>>, String>>,
    pub(super) resolve: Resolve,
    /// Held inside `resolve_runtime` until the operation is cancelled.
    pub(super) resolving: Option<Arc<Notify>>,
    pub(super) resolved: Mutex<Vec<(String, String)>>,
    /// Who each turn was admitted for, `(chat, owner)`.
    pub(super) owners: Mutex<Vec<(String, String)>>,
    pub(super) preferences: CompactionPreferences,
    pub(super) pre_compact: Option<PreCompact>,
    pub(super) cached: bool,
    pub(super) compacted: Mutex<Vec<String>>,
    pub(super) local_reads: Mutex<usize>,
    pub(super) thinking_reads: Mutex<usize>,
}

fn faux_runtime(provider: &str, id: &str) -> CompactionRuntime {
    let model = model(provider, id);
    CompactionRuntime {
        provider_id: provider.into(),
        model: model.clone(),
        runtime: Arc::new(FauxModel::with_model(model, Vec::new())),
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
            admitted: AtomicBool::new(false),
            busy: false,
            enabled: true,
            skills: true,
            chat: base_chat(),
            chat_reads: Mutex::new(0),
            siblings: Vec::new(),
            session: None,
            resolve: Box::new(|_| Ok(faux_runtime("saved-provider", "saved-model"))),
            resolving: None,
            resolved: Mutex::default(),
            owners: Mutex::default(),
            preferences: CompactionPreferences::default(),
            pre_compact: None,
            cached: false,
            compacted: Mutex::default(),
            local_reads: Mutex::new(0),
            thinking_reads: Mutex::new(0),
        }
    }
}

#[async_trait]
impl ContextLifecyclePorts for Ports {
    async fn preferences(&self) -> CompactionPreferences {
        self.preferences.clone()
    }
    fn compaction_enabled(&self) -> bool {
        self.enabled
    }
    async fn skills_enabled(&self) -> bool {
        self.skills
    }
    async fn get_chat(&self, _chat_id: &str) -> Result<Option<Object>, String> {
        *self.chat_reads.lock().unwrap() += 1;
        Ok(Some(object(self.chat.clone())))
    }
    async fn chats_by_bot(&self, _bot_id: &str) -> Result<Vec<Object>, String> {
        Ok(self.siblings.iter().cloned().map(object).collect())
    }
    fn begin_chat_turn(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<ChatTurnLease> {
        self.admitted.store(true, Ordering::SeqCst);
        self.owners.lock().unwrap().push((chat_id.into(), owner_id.into()));
        self.admission.try_begin(chat_id, turn_id, owner_id, self.busy)
    }
    async fn open_session(&self, _chat_id: &str) -> Result<Option<Arc<dyn SessionPort>>, String> {
        self.session.clone().unwrap_or_else(|| Err("stop after authority checks".into()))
    }
    async fn resolve_local_model(&self, provider: &str, id: &str, _chat_id: &str) -> Result<Model, String> {
        *self.local_reads.lock().unwrap() += 1;
        Ok(model(provider, id))
    }
    async fn resolve_runtime(
        &self,
        provider: &str,
        id: &str,
        signal: &CancelSignal,
        _chat_id: &str,
    ) -> Result<CompactionRuntime, String> {
        self.resolved.lock().unwrap().push((provider.into(), id.into()));
        if let Some(started) = &self.resolving {
            started.notify_one();
            signal.cancelled().await;
            return Err("cancelled".into());
        }
        (self.resolve)(signal)
    }
    async fn resolve_thinking_level(
        &self,
        _chat: &Object,
        _audience: &ContextLifecycleAudience,
        _runtime: &CompactionRuntime,
    ) -> Result<String, String> {
        *self.thinking_reads.lock().unwrap() += 1;
        Ok("off".into())
    }
    fn pre_compact(
        &self,
        _chat: &Object,
        audience: &ContextLifecycleAudience,
        trigger: &'static str,
    ) -> Option<SummaryInstructionsHook> {
        self.pre_compact.as_ref().and_then(|hook| hook(audience.kind(), trigger))
    }
    fn compacted(&self, chat: &Object, _audience: &ContextLifecycleAudience) {
        let id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
        chat_prompt_prefix_compacted(id);
        self.compacted.lock().unwrap().push(id.into());
    }
    async fn cached_prefix(&self, chat_id: &str) -> Option<SideCallPrefix> {
        if self.cached { chat_side_call_prefixes().latest(chat_id).await } else { None }
    }
    fn local_compiler(&self) -> LocalCompiler {
        local_compiler(aiden_design_core::credential_redaction::sanitize_credential_text)
    }
    fn clock(&self) -> Arc<dyn Clock> {
        clock()
    }
    fn ids(&self) -> Arc<dyn IdSource> {
        // Apart from the journal's own ids and from another surface's on the same journal.
        static SURFACE: AtomicU32 = AtomicU32::new(2);
        Arc::new(SequentialIds::new(SURFACE.fetch_add(1, Ordering::Relaxed), 0))
    }
}

async fn compact(ports: &Arc<Ports>) -> CompactChatResult {
    run(ports, &desktop(), ContextLifecycleSource::Operator, None).await
}

async fn run(
    ports: &Arc<Ports>,
    audience: &ContextLifecycleAudience,
    source: ContextLifecycleSource,
    engine: Option<CompactionEngine>,
) -> CompactChatResult {
    ContextLifecycleService::new(Arc::clone(ports) as _).compact_chat(CHAT, audience, source, engine).await
}

#[track_caller]
fn closed(result: CompactChatResult, reason: CompactChatClosedReason) {
    assert_eq!(result.unwrap_err().reason, reason);
}

/// ts: manual compaction closes busy before reading or resolving chat state
#[tokio::test]
async fn manual_compaction_closes_busy_before_reading_chat_state() {
    let ports = Arc::new(Ports { busy: true, ..Ports::default() });
    closed(compact(&ports).await, CompactChatClosedReason::Busy);
    assert_eq!(*ports.chat_reads.lock().unwrap(), 0);
}

/// ts: startup rollback gate disables manual compaction before admission or journal access
#[tokio::test]
async fn the_startup_gate_disables_compaction_before_admission() {
    let ports = Arc::new(Ports { enabled: false, ..Ports::default() });
    closed(compact(&ports).await, CompactChatClosedReason::AlreadyCompact);
    assert!(!ports.admitted.load(Ordering::SeqCst));
}

/// ts: rollout-ineligible openSession closes compaction benignly without touching the journal
#[tokio::test]
async fn a_chat_without_a_journal_closes_benignly() {
    let ports = Arc::new(Ports { session: Some(Ok(None)), ..Ports::default() });
    closed(compact(&ports).await, CompactChatClosedReason::AlreadyCompact);
    assert!(!ports.admission.is_admitted(CHAT), "the turn is released");
}

/// ts: manual compaction resolves the exact provider and model saved on the chat
#[tokio::test]
async fn manual_compaction_resolves_the_saved_provider_and_model() {
    let ports = Arc::new(Ports::default());
    let audience = ContextLifecycleAudience::Telegram { profile: "work".into(), owner_id: "telegram:work".into() };
    let result = run(&ports, &audience, ContextLifecycleSource::Operator, None).await;
    assert_eq!(*ports.resolved.lock().unwrap(), [("saved-provider".to_owned(), "saved-model".to_owned())]);
    closed(result, CompactChatClosedReason::CompactionFailed);
    assert!(!ports.admission.is_admitted(CHAT));
}

/// ts: legacy Bot duplicates are read-only and never resolve provider state
#[tokio::test]
async fn legacy_bot_duplicates_never_resolve_provider_state() {
    let duplicate = with(base_chat(), json!({ "botId": "bot-1" }));
    let canonical = with(duplicate.clone(), json!({ "id": "canonical", "updatedAt": 3 }));
    let ports = Arc::new(Ports { chat: duplicate.clone(), siblings: vec![duplicate, canonical], ..Ports::default() });
    closed(compact(&ports).await, CompactChatClosedReason::NotCanonical);
    assert!(ports.resolved.lock().unwrap().is_empty());
}

/// ts: a Design project's hidden chat is never compacted from a chat surface
#[tokio::test]
async fn a_design_projects_hidden_chat_is_never_compacted() {
    let chat = with(base_chat(), json!({ "owner": { "kind": "design-project", "projectId": "project-1" } }));
    let ports = Arc::new(Ports { chat, ..Ports::default() });
    let phone = ContextLifecycleAudience::Telegram { profile: "phone".into(), owner_id: "telegram:phone".into() };
    for audience in [desktop(), phone] {
        let result = run(&ports, &audience, ContextLifecycleSource::Operator, None).await;
        closed(result, CompactChatClosedReason::Archived);
    }
    assert!(ports.resolved.lock().unwrap().is_empty(), "no provider is resolved, so no request is spent");
}

/// ts: manual compaction rejects a provider alias that changes the saved binding
#[tokio::test]
async fn a_provider_alias_is_rejected() {
    let ports = Arc::new(Ports {
        resolve: Box::new(|_| Ok(faux_runtime("aliased-provider", "saved-model"))),
        ..Ports::default()
    });
    closed(compact(&ports).await, CompactChatClosedReason::ContextMetadataInvalid);
}

/// ts: admission expiry aborts provider resolution and returns cancelled
#[tokio::test]
async fn admission_expiry_aborts_provider_resolution() {
    let started = Arc::new(Notify::new());
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions { lease_ttl_ms: 20.0, ..Default::default() });
    let ports = Arc::new(Ports { admission, resolving: Some(started), ..Ports::default() });
    closed(compact(&ports).await, CompactChatClosedReason::Cancelled);
}

/// ts: the owning surface can cancel an admitted manual compaction
#[tokio::test]
async fn only_the_owning_surface_can_cancel() {
    let started = Arc::new(Notify::new());
    let ports = Arc::new(Ports { resolving: Some(Arc::clone(&started)), ..Ports::default() });
    let service = Arc::new(ContextLifecycleService::new(ports as _));
    let running = Arc::clone(&service);
    let operation =
        tokio::spawn(
            async move { running.compact_chat(CHAT, &desktop(), ContextLifecycleSource::Operator, None).await },
        );
    started.notified().await;
    assert!(!service.cancel_chat(CHAT, Some("renderer:other")));
    assert!(service.cancel_chat(CHAT, Some("renderer:1")));
    closed(operation.await.unwrap(), CompactChatClosedReason::Cancelled);
    assert!(!service.cancel_chat(CHAT, Some("renderer:1")));
}

/// ts: explicit VCC uses offline metadata without invoking provider auth or thinking resolution
#[tokio::test]
async fn explicit_vcc_uses_offline_metadata() {
    let ports = Arc::new(Ports::default());
    let result = run(&ports, &desktop(), ContextLifecycleSource::Operator, Some(CompactionEngine::Vcc)).await;
    assert_eq!(*ports.local_reads.lock().unwrap(), 1);
    assert!(ports.resolved.lock().unwrap().is_empty(), "no authenticated runtime");
    assert_eq!(*ports.thinking_reads.lock().unwrap(), 0);
    // The fixture fails on session open, after the offline authority check.
    closed(result, CompactChatClosedReason::CompactionFailed);
}

pub(super) fn valid_summary(label: &str) -> AssistantMessage {
    let text = format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] checkpointed\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve visible context\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    );
    reply(&text, StopReason::Stop)
}

/// Twelve exchanges, each request long enough that the older ones are summarized.
fn exchanges(request: impl Fn(usize) -> String) -> Value {
    let messages: Vec<Value> = (0..12)
        .flat_map(|index| {
            let content = format!("{} {}", request(index), "x".repeat(1_200));
            [
                json!({ "id": format!("user-{index}"), "role": "user", "content": content, "createdAt": index * 2 + 10 }),
                json!({
                    "id": format!("assistant-{index}"), "role": "assistant", "content": format!("Answer {index}"),
                    "createdAt": index * 2 + 11,
                }),
            ]
        })
        .collect();
    Value::Array(messages)
}

struct Compactable {
    _root: tempfile::TempDir,
    faux: FauxModel,
    session: Arc<dyn SessionPort>,
    ports: Ports,
}

/// A saved chat with a real journal, and a scripted model.
async fn compactable(name: &str, request: impl Fn(usize) -> String, hidden: &[(&str, &str)]) -> Compactable {
    let root = tempfile::tempdir().unwrap();
    let model = Model { prompt_cache: Some(PromptCacheConfig { short: Some(300.0), long: None }), ..model(name, name) };
    let chat = with(base_chat(), json!({ "providerId": name, "model": name, "messages": exchanges(request) }));
    let session: Arc<dyn SessionPort> =
        PiCompactionSessionStore::new(root.path(), clock(), ids()).open_chat(CHAT).await.unwrap();
    let messages: Vec<aiden_protocol::ChatMessage> =
        aiden_json::from_value(chat.get("messages").unwrap().clone()).unwrap();
    let overrides: BTreeMap<String, JsString> =
        hidden.iter().map(|(id, text)| ((*id).to_owned(), JsString::from(*text))).collect();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &messages,
        &model_ref(&model),
        &overrides,
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await
    .unwrap();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let runtime = CompactionRuntime {
        provider_id: name.into(),
        model,
        runtime: Arc::new(faux.clone()) as Arc<dyn ModelRuntimePort>,
    };
    let ports = Ports {
        chat,
        session: Some(Ok(Some(Arc::clone(&session)))),
        resolve: Box::new(move |_| Ok(runtime.clone())),
        ..Ports::default()
    };
    Compactable { _root: root, faux, session, ports }
}

fn sent(faux: &FauxModel) -> String {
    let requests = faux.completions();
    requests.iter().flat_map(|request| &request.messages).map(llm_text).collect::<Vec<_>>().join("\n")
}

async fn context(session: &Arc<dyn SessionPort>) -> String {
    // The messages as saved: `message_text` leaves a checkpoint's summary out.
    aiden_json::to_string(&aiden_json::to_value(&session.build_context().await.unwrap().messages).unwrap())
}

/// ts: manual compaction excludes durable skill instructions while Skills is disabled
#[tokio::test]
async fn skill_instructions_stay_out_while_skills_is_disabled() {
    let request = |index| if index == 0 { "Visible operator request".into() } else { format!("Visible {index}") };
    let mut c = compactable("skill-gate", request, &[("user-0", "HIDDEN_SKILL_INSTRUCTIONS")]).await;
    assert!(context(&c.session).await.contains("HIDDEN_SKILL_INSTRUCTIONS"), "the journal holds them");
    c.ports.skills = false;
    c.faux.set_summaries(vec![valid_summary("clean manual checkpoint"); 4]);
    compact(&Arc::new(c.ports)).await.unwrap();
    let sent = sent(&c.faux);
    assert!(!sent.contains("HIDDEN_SKILL_INSTRUCTIONS"));
    assert!(sent.contains("Visible operator request"));
    assert!(!context(&c.session).await.contains("HIDDEN_SKILL_INSTRUCTIONS"));
}

/// ts: PreCompact hook context steers an operator compaction and a finished one is reported
#[tokio::test]
async fn pre_compact_context_steers_an_operator_compaction() {
    let mut c = compactable("precompact", |index| format!("Request {index}"), &[]).await;
    c.faux.set_summaries(vec![valid_summary("steered checkpoint"); 4]);
    let asked = HookCalls::default();
    let log = Arc::clone(&asked);
    c.ports.pre_compact = Some(Box::new(move |audience, trigger| {
        let (log, audience) = (Arc::clone(&log), audience.to_owned());
        Some(Arc::new(move |_, signal: CancelSignal| {
            log.lock().unwrap().push((audience.clone(), trigger, signal.is_cancelled()));
            Box::pin(async { Ok(Some("KEEP_THE_RELEASE_CHECKLIST".to_owned())) })
        }))
    }));
    let ports = Arc::new(c.ports);
    compact(&ports).await.unwrap();
    assert_eq!(*asked.lock().unwrap(), [("desktop".to_owned(), "manual", false)]);
    assert!(sent(&c.faux).contains("Additional focus: KEEP_THE_RELEASE_CHECKLIST"));
    assert_eq!(*ports.compacted.lock().unwrap(), [CHAT]);
}

/// ts: an operator compaction continues the chat's cached request, and the finished one retires that request
#[tokio::test]
async fn an_operator_compaction_continues_the_cached_request_and_retires_it() {
    let mut c = compactable("cached", |index| format!("Request {index}"), &[]).await;
    // The process-wide ledger is keyed by chat, so this chat has its own id.
    let chat_id = "chat-cached-request";
    c.ports.chat = with(c.ports.chat, json!({ "id": chat_id }));
    c.ports.cached = true;
    let mut history: Vec<Message> =
        c.session.build_context().await.unwrap().messages.iter().filter_map(AgentMessage::to_llm).collect();
    let Some(Message::Assistant(mut last)) = history.pop() else { panic!("the chat ends at a reply") };
    last.usage = Usage { input: 3_000.0, output: 20.0, total_tokens: 3_020.0, ..Usage::default() };
    let mut request = vec![Message::System(SystemMessage {
        content: MessageContent::Text("You are Aiden.".into()),
        sections: None,
        tools_added: None,
        tools_removed: None,
        timestamp: 0.0,
    })];
    request.extend(history);
    chat_side_call_prefixes().begin(chat_id, &c.faux.model(), &request, None, None, None)(&last);
    assert!(chat_side_call_prefixes().latest(chat_id).await.is_some(), "the cached request is on record");
    c.faux.push(FauxStep::Reply(valid_summary("cached checkpoint")));

    let ports = Arc::new(c.ports);
    let service = ContextLifecycleService::new(Arc::clone(&ports) as _);
    service.compact_chat(chat_id, &desktop(), ContextLifecycleSource::Operator, None).await.unwrap();

    let requests = c.faux.requests();
    assert_eq!(requests.len(), 1, "one request, sent as the cached one's continuation");
    assert!(c.faux.completions().is_empty(), "and no isolated summary request");
    assert_eq!(requests[0][..request.len()], request[..], "it extends the cached request");
    assert!(llm_text(requests[0].last().unwrap()).contains("write a checkpoint summary"));
    assert!(
        chat_side_call_prefixes().latest(chat_id).await.is_none(),
        "no later call continues the pre-compaction request"
    );
}

/// ts: a failing PreCompact source never fails a recovery compaction, which hooks see as auto
#[tokio::test]
async fn a_failing_pre_compact_source_never_fails_recovery() {
    let mut c = compactable("precompact-fail", |index| format!("Request {index}"), &[]).await;
    c.faux.set_summaries(vec![valid_summary("recovered checkpoint"); 4]);
    let triggers: Arc<Mutex<Vec<&str>>> = Arc::default();
    let log = Arc::clone(&triggers);
    c.ports.pre_compact = Some(Box::new(move |_, trigger| {
        let log = Arc::clone(&log);
        Some(Arc::new(move |_, _| {
            log.lock().unwrap().push(trigger);
            Box::pin(async { Err("hook store unavailable".to_owned()) })
        }))
    }));
    run(&Arc::new(c.ports), &desktop(), ContextLifecycleSource::AutomaticRecovery, None).await.unwrap();
    assert_eq!(*triggers.lock().unwrap(), ["auto"]);
}

/// A provider that holds the summary until it is cancelled, then answers anyway.
struct SlowProvider {
    started: Arc<Notify>,
    faux: FauxModel,
}

#[async_trait]
impl ModelRuntimePort for SlowProvider {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        self.faux.stream_fn()
    }
    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        self.started.notify_one();
        request.signal.cancelled().await;
        Ok(valid_summary("must not commit"))
    }
}

/// ts: disabling Skills cancels an operator compaction already at the provider
#[tokio::test]
async fn cancelling_at_the_provider_commits_nothing() {
    let mut c = compactable("skill-cancel", |index| format!("Request {index}"), &[]).await;
    let started = Arc::new(Notify::new());
    let runtime = CompactionRuntime {
        provider_id: "skill-cancel".into(),
        model: c.faux.model(),
        runtime: Arc::new(SlowProvider { started: Arc::clone(&started), faux: c.faux.clone() }),
    };
    c.ports.resolve = Box::new(move |_| Ok(runtime.clone()));
    let service = Arc::new(ContextLifecycleService::new(Arc::new(c.ports) as _));
    let running = Arc::clone(&service);
    let operation =
        tokio::spawn(
            async move { running.compact_chat(CHAT, &desktop(), ContextLifecycleSource::Operator, None).await },
        );
    started.notified().await;
    assert!(service.cancel_chat(CHAT, None));
    closed(operation.await.unwrap(), CompactChatClosedReason::Cancelled);
    let branch = c.session.branch().await.unwrap();
    assert!(!branch.iter().any(|entry| matches!(entry.kind, EntryKind::Compaction { .. })));
}

/// ts: manual compaction snapshots the saved model's recent budget across provider resolution
#[tokio::test]
async fn the_saved_recent_budget_is_read_before_the_provider_resolves() {
    let mut c = compactable("budget", |index| format!("BUDGET_TURN_{index}"), &[]).await;
    c.faux.set_summaries(vec![valid_summary("configured checkpoint"); 8]);
    // Preferences are handed over as one value before resolution, so a later change cannot reach it.
    c.ports.preferences = CompactionPreferences {
        engine: CompactionEngine::Llm,
        model_overrides: Some(json!({ "budget/budget": { "reserveTokens": 2_000, "keepRecentTokens": 0 } })),
    };
    let ports = Arc::new(c.ports);
    compact(&ports).await.unwrap();
    let context = context(&c.session).await;
    assert!(context.contains("configured checkpoint"));
    assert!(!context.contains("BUDGET_TURN_10"), "the configured budget keeps no older turn");
}
