//! The desktop's Bot execution port (`bot-session-main.ts` `execution`, `bot-routine-models-main.ts`).
//!
//! Claims live in the Bot capability store, so a message keeps its model across a restart. Every
//! provider request is admitted by the runtime authority, checked against it again just before it is
//! sent, and counted through the shared spending service.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use aiden_bot_routine_events::connector_types::BotConnectorWatchBinding;
use aiden_bot_routine_events::store::BotEventRoutine;
use aiden_bot_routine_events::util::AbortSignal;
use aiden_bot_runtime::bot_execution::{
    BotAcknowledgeOutcome, BotDispatchCoordinator, BotDispatchLease, BotExecutionError, BotExecutionErrorKind,
    BotExecutionPort, BotExecutionRuntimeV2, BotExecutionStreamRequest, BotExecutionToolDeclaration,
    BotExecutionTransport, BotFallbackReason, is_bot_execution_dispatch_settled, record_known_bot_execution_cost,
    record_known_bot_execution_response,
};
use aiden_bot_runtime::bot_execution_issues::BotExecutionIssues;
use aiden_bot_runtime::bot_execution_spending::{
    BotResponseOrigin, acknowledge_bot_unknown_cost, bot_execution_accountable_response, bot_execution_spending_owner,
    bot_unknown_cost_receipt, from_limits_dispatch_input, to_limits_dispatch_input, to_limits_spending_owner,
};
use aiden_bot_runtime::bot_reply_silence::{
    BOT_REPLY_SILENCE_MS, BotReplyEventStream, BotReplySilenceOptions, with_bot_reply_silence_limit,
};
use aiden_bot_runtime::bot_tool_assembly::BotAdmission;
use aiden_bot_runtime::durable_harness::DurablePartialSink;
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::application_service::{BotApplicationService, CreateBotChatInput};
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::generation_preparation::assert_exact_bot_provider_dispatch;
use aiden_bots::peers::service::BotPeerExecutionLease;
use aiden_bots::routine_models::{
    BotCostApprovalFacts, BotExecutionClaim, BotProviderResponseFacts, BotRoutineClaimInput, BotRoutineModelError,
    BotRoutineModelPersistence, BotRoutineModelService, SpendingDispatchInput, inspect_bot_routine_model_grant,
};
use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityAdmission, BotRuntimeAuthorityResolver, BotRuntimeConnectionAuthority,
    BotRuntimeEffectiveAuthority,
};
use aiden_bots::subagent_bot_runtime::SubagentInferenceIsolation;
use aiden_limits::dispatch_ledger::{DispatchErrorCode, DispatchState};
use aiden_limits::spending_core::SpendingOwner;
use aiden_limits::spending_service::{DispatchAdmission, SpendingService};
use aiden_pi_ai::event::AssistantMessageEvent;
use aiden_pi_ai::types::{AssistantMessage, Content, Message, Model, StopReason, TextContent, Tool};
use serde_json::{Value, json};

use super::peers::DesktopBotPeersService;
use super::reply_admission::ReplyAdmission;
use super::routine_events::DesktopBotEventRoutinesHost;
use super::runtime::DesktopBotRuntime;
use crate::turns::generation::{PiRuntime, ProviderBook, build_model};

/// The desktop audience (`BOT_DESKTOP_AUDIENCE_ID`).
pub const DESKTOP_AUDIENCE_ID: &str = "desktop:local";

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Routine model state kept inside the protected capability store.
pub struct CapabilityRoutineModels {
    pub store: Arc<BotCapabilityStore>,
    /// Starts the Bots, or waits for the start that runs.
    pub start: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl CapabilityRoutineModels {
    /// The store, once it is loaded. Main opens its window only then; here a person, or a phone, can send,
    /// resume or dismiss while the Bots still start. The start itself reads through here too, with the
    /// store loaded.
    fn started(&self) -> Result<&BotCapabilityStore, String> {
        if !self.store.is_initialized() {
            (self.start)()?;
        }
        Ok(&self.store)
    }
}

impl BotRoutineModelPersistence for CapabilityRoutineModels {
    fn read(&self) -> Result<Option<String>, String> {
        self.started()?.get_routine_models_state().map_err(|e| e.to_string())
    }

    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let assert_current = || assert_current().map_err(CapabilityError::Unavailable);
        self.started()?
            .save_routine_models_state(previous, next, &assert_current, is_current)
            .map_err(|e| e.to_string())
    }
}

/// The thinking levels a provider's model accepts (`botRoutineModelThinkingLevels`).
pub fn supported_levels(
    providers: &ProviderBook,
    pi: Option<&PiRuntime>,
    provider_id: &str,
    model_id: &str,
) -> Result<Vec<String>, String> {
    let model = resolve_model(providers, pi, provider_id, model_id)?;
    Ok(aiden_pi_ai::models::supported_thinking_levels(&model).into_iter().map(str::to_owned).collect())
}

fn resolve_model(
    providers: &ProviderBook,
    pi: Option<&PiRuntime>,
    provider_id: &str,
    model_id: &str,
) -> Result<Model, String> {
    if let Some(pi) = pi {
        return pi.model_runtime_identity(provider_id, model_id).map(|(_, model)| model);
    }
    let provider = providers.get(provider_id).ok_or_else(|| format!("Provider {provider_id} is not configured."))?;
    Ok(build_model(&aiden_providers::bundled_catalog::shipped_catalog(), &provider, model_id))
}

/// Saved conversation messages as provider messages. The system prompt travels apart from them, and a
/// message that cannot be read is an error rather than a hole in the conversation.
pub fn provider_messages(saved: &[Value], model: &Model) -> Result<Vec<Message>, String> {
    let mut out = Vec::with_capacity(saved.len());
    for message in saved {
        let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
        if role == "system" {
            continue;
        }
        let mut message = message.clone();
        let Some(object) = message.as_object_mut() else {
            return Err("This Bot's saved conversation could not be read.".to_owned());
        };
        object.entry("timestamp").or_insert_with(|| json!(0));
        if role == "assistant" {
            // Compaction summaries carry only their text.
            object.entry("api").or_insert_with(|| json!(model.api));
            object.entry("provider").or_insert_with(|| json!(model.provider));
            object.entry("model").or_insert_with(|| json!(model.id));
            object.entry("stopReason").or_insert_with(|| json!("stop"));
            if !object.contains_key("usage") {
                let usage = serde_json::to_value(aiden_pi_ai::types::Usage::default()).map_err(|e| e.to_string())?;
                object.insert("usage".to_owned(), usage);
            }
        }
        out.push(
            serde_json::from_value(message)
                .map_err(|e| format!("This Bot's saved conversation could not be read: {e}"))?,
        );
    }
    Ok(out)
}

/// One provider request of a Bot turn.
pub struct BotProviderRequest {
    /// The Bot whose budget pays; its requests wait out usage limits under its name.
    pub bot_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: Option<String>,
    pub system_prompt: Option<String>,
    pub messages: Vec<Value>,
    pub tools: Vec<BotExecutionToolDeclaration>,
}

/// Wraps a live [`BotRuntimeAuthorityAdmission`] as a [`BotAdmission`] for `BotToolAssembly`.
pub struct DesktopBotAdmission {
    inner: BotRuntimeAuthorityAdmission,
    signal: BotSignal,
}

impl DesktopBotAdmission {
    pub fn new(inner: BotRuntimeAuthorityAdmission) -> Self {
        let signal = BotSignal::new();
        if inner.signal.aborted() {
            signal.abort("Bot access changed.");
        }
        Self { inner, signal }
    }
}

#[async_trait::async_trait]
impl BotAdmission for DesktopBotAdmission {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        &self.inner.authority
    }

    fn signal(&self) -> BotSignal {
        if self.inner.signal.aborted() && !self.signal.aborted() {
            self.signal.abort("Bot access changed.");
        }
        self.signal.clone()
    }

    async fn revalidate_before_effect(&self) -> Result<(), String> {
        self.inner.revalidate_before_effect().map_err(|e| {
            self.signal.abort(e.message.clone());
            e.message
        })
    }

    fn release(&self) {
        self.inner.release();
    }
}

/// Streams one request, publishing the text so far, until it ends or either signal stops it.
///
/// Guards against stalled streams that have already produced words via
/// [`with_bot_reply_silence_limit`].
pub async fn stream_bot_request(
    pi: PiRuntime,
    request: BotProviderRequest,
    signal: BotSignal,
    authority: Option<BotAbortSignal>,
    partial: Option<DurablePartialSink>,
) -> Result<AssistantMessage, String> {
    let (_, model) = pi.model_runtime_identity(&request.provider_id, &request.model_id)?;
    let initial_partial = AssistantMessage::pending(&model, 0.0);
    let stream_abort = aiden_pi_ai::event::AbortHandle::new();
    let mut guarded = with_bot_reply_silence_limit(
        Some(stream_abort),
        initial_partial,
        move |abort_handle| {
            let (sender, event_stream) = BotReplyEventStream::channel();
            let pi = pi.clone();
            let signal = signal.clone();
            let authority = authority.clone();
            let partial = partial.clone();
            let model = model.clone();
            tokio::task::spawn_blocking(move || {
                let messages = match provider_messages(&request.messages, &model) {
                    Ok(messages) => messages,
                    Err(err) => {
                        let mut failed = AssistantMessage::pending(&model, 0.0);
                        failed.stop_reason = StopReason::Error;
                        failed.error_message = Some(err);
                        sender.push(AssistantMessageEvent::Error { reason: StopReason::Error, error: failed.clone() });
                        sender.end(Some(failed));
                        return;
                    }
                };
                let tools = request
                    .tools
                    .into_iter()
                    .map(|tool| Tool {
                        name: tool.name,
                        description: tool.description,
                        parameters: tool.parameters.into(),
                        constrained_sampling: None,
                    })
                    .collect();
                let (mut stream, abort) = match pi.stream_child_for_bot(
                    &request.bot_id,
                    &request.provider_id,
                    &request.model_id,
                    request.thinking_level.as_deref(),
                    request.system_prompt.unwrap_or_default(),
                    messages,
                    tools,
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        let mut failed = AssistantMessage::pending(&model, 0.0);
                        failed.stop_reason = StopReason::Error;
                        failed.error_message = Some(err);
                        sender.push(AssistantMessageEvent::Error { reason: StopReason::Error, error: failed.clone() });
                        sender.end(Some(failed));
                        return;
                    }
                };
                let mut live = AssistantMessage::pending(&model, 0.0);
                let mut texts: Vec<(usize, String)> = Vec::new();
                loop {
                    if signal.aborted()
                        || authority.as_ref().is_some_and(BotAbortSignal::aborted)
                        || abort_handle.is_aborted()
                    {
                        abort.abort();
                    }
                    let event = match stream.next_event_timeout(Duration::from_millis(25)) {
                        Ok(Some(event)) => event,
                        Ok(None) => {
                            sender.end(None);
                            return;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            sender.end(None);
                            return;
                        }
                    };
                    match &event {
                        AssistantMessageEvent::TextDelta { content_index, delta } => {
                            match texts.iter_mut().find(|(index, _)| *index == *content_index) {
                                Some((_, text)) => text.push_str(delta),
                                None => texts.push((*content_index, delta.clone())),
                            }
                            if let Some(partial) = &partial {
                                live.content = texts
                                    .iter()
                                    .map(|(_, text)| {
                                        Content::Text(TextContent { text: text.clone(), text_signature: None })
                                    })
                                    .collect();
                                partial(&live);
                            }
                        }
                        AssistantMessageEvent::Done { message, .. } => {
                            let done = message.clone();
                            sender.push(event);
                            sender.end(Some(done));
                            return;
                        }
                        AssistantMessageEvent::Error { error, .. } => {
                            let err = error.clone();
                            sender.push(event);
                            sender.end(Some(err));
                            return;
                        }
                        _ => {}
                    }
                    sender.push(event);
                }
            });
            event_stream
        },
        BotReplySilenceOptions { silence_ms: Some(BOT_REPLY_SILENCE_MS), ..BotReplySilenceOptions::default() },
    );
    while guarded.next().await.is_some() {}
    guarded.result().await.ok_or_else(|| "The model returned no response.".to_owned())
}

struct DesktopBotTransport {
    pi: PiRuntime,
    bot_id: String,
    /// Fires when the reply's access ends.
    authority: Arc<dyn Fn() -> BotAbortSignal + Send + Sync>,
    expected_provider: String,
    expected_model: String,
}

impl BotExecutionTransport for DesktopBotTransport {
    fn stream_simple(
        &self,
        request: BotExecutionStreamRequest,
        signal: BotSignal,
    ) -> BoxFuture<Result<AssistantMessage, BotExecutionError>> {
        let pi = self.pi.clone();
        let (authority, bot_id) = ((self.authority)(), self.bot_id.clone());
        let expected_provider = self.expected_provider.clone();
        let expected_model = self.expected_model.clone();
        Box::pin(async move {
            assert_exact_bot_provider_dispatch(
                &expected_provider,
                &expected_model,
                &request.provider,
                &request.model_id,
            )
            .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::InvalidOperation, message))?;
            let partial = request.partial;
            let provider_request = BotProviderRequest {
                bot_id,
                provider_id: request.provider,
                model_id: request.model_id,
                thinking_level: Some(request.thinking_level),
                system_prompt: request.system_prompt,
                messages: request.messages,
                tools: request.tools,
            };
            stream_bot_request(pi, provider_request, signal, Some(authority), partial)
                .await
                .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::Unavailable, message))
        })
    }
}

/// What [`DesktopBotExecutionPort`] needs.
pub struct DesktopBotExecutionDeps {
    pub routine_models: Arc<BotRoutineModelService>,
    pub authority: Arc<BotRuntimeAuthorityResolver>,
    pub app_service: BotApplicationService,
    pub providers: ProviderBook,
    pub pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    /// Reaches the peer messages whose work runs here.
    pub peers: PeersOf,
    /// Reaches the watches whose work runs here, once routines have started.
    pub routine_host: Arc<dyn Fn() -> Option<Arc<DesktopBotEventRoutinesHost>> + Send + Sync>,
    /// Whose turn it is to ask a model on a Bot's budget; its memory work takes turns with its replies.
    pub dispatches: Arc<BotDispatchCoordinator>,
}

/// Longest a run waits for the saved providers to be read at launch.
const PROVIDERS_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The runtime that holds the peers service; it is made after this port.
pub type PeersOf = Arc<OnceLock<Weak<DesktopBotRuntime>>>;

/// Holds a peer execution lease for as long as its run.
struct PeerLease(BotPeerExecutionLease);

impl Drop for PeerLease {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Gives an admission back unless the run took it over.
struct HeldAdmission(Option<Box<dyn FnOnce() + Send>>);

impl HeldAdmission {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for HeldAdmission {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// What a run may never outlive: the stop signal, its peer exchange and its Bot's access.
fn stopped(signal: &BotSignal, lease: Option<&PeerLease>) -> Result<(), BotExecutionError> {
    if signal.aborted() {
        let reason = signal.reason_or("This Bot reply was stopped.");
        return Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, reason));
    }
    match lease {
        Some(lease) => lease
            .0
            .revalidate()
            .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::AuthorityRevoked, message)),
        None => Ok(()),
    }
}

/// The boundary of the watch that started a run, as its claim recorded it.
struct WatchSource {
    owner: String,
    routine_id: String,
    revision: i64,
    binding: BotConnectorWatchBinding,
}

impl WatchSource {
    fn of(claim: &BotExecutionClaim) -> Result<Option<Self>, String> {
        let Some(restriction) = &claim.connector_restriction else {
            return match claim.connector_server_id {
                Some(_) => Err("The accepted watch source binding is missing.".to_owned()),
                None => Ok(None),
            };
        };
        let read = || {
            Some(Self {
                owner: match claim.peer.as_ref().and_then(|peer| peer.watch.as_ref()) {
                    Some(watch) => watch.bot_id.clone(),
                    None => claim.bot_id.clone(),
                },
                routine_id: restriction.get("routineId")?.as_str()?.to_owned(),
                revision: restriction.get("revision")?.as_i64()?,
                binding: serde_json::from_value(restriction.get("binding")?.clone()).ok()?,
            })
        };
        read().map(Some).ok_or_else(|| "The accepted watch source could not be read.".to_owned())
    }

    /// `assertBotExecutionConnectorSource`: the watch is on, unchanged, and reads through the same
    /// connection with the same tools as when its run was accepted.
    fn assert_current(
        &self,
        routines: &[BotEventRoutine],
        connection: Option<&BotRuntimeConnectionAuthority>,
    ) -> Result<(), String> {
        let same = routines.iter().any(|routine| {
            routine.id == self.routine_id
                && routine.bot_id == self.owner
                && routine.enabled
                && routine.updated_at == self.revision
                && routine.connector.as_ref().is_some_and(|connector| connector.binding == self.binding)
        });
        if same && connection == Some(&self.binding.connection) {
            return Ok(());
        }
        Err("The accepted watch account or access changed. Review its source before resuming.".to_owned())
    }
}

fn connection_of<'a>(
    admission: &'a BotRuntimeAuthorityAdmission,
    server_id: &str,
) -> Option<&'a BotRuntimeConnectionAuthority> {
    admission.authority.connections.iter().find(|row| row.source_id == server_id)
}

/// Production [`BotExecutionPort`] over the saved claims, runtime authority and spending ledger.
pub struct DesktopBotExecutionPort {
    deps: Arc<DesktopBotExecutionDeps>,
}

/// `signal` for the routine sources, which keep a signal type of their own.
fn event_signal(signal: &BotSignal) -> AbortSignal {
    let bridged = AbortSignal::new();
    if signal.aborted() {
        bridged.abort(signal.reason_or("This Bot reply was stopped."));
        return bridged;
    }
    let (from, to) = (signal.clone(), bridged.clone());
    drop(super::peers::runtime_handle().spawn(async move {
        // The check this is for takes seconds at most; the bridge ends with it.
        drop(tokio::time::timeout(Duration::from_secs(60), from.cancelled()).await);
        if from.aborted() {
            to.abort(from.reason_or("This Bot reply was stopped."));
        }
    }));
    bridged
}

fn unavailable(message: impl Into<String>) -> BotExecutionError {
    BotExecutionError::new(BotExecutionErrorKind::Unavailable, message)
}

fn model_error(error: BotRoutineModelError) -> BotExecutionError {
    match &error {
        BotRoutineModelError::Unavailable { reason, message } => {
            let reason = if reason == "credentials_unavailable" {
                BotFallbackReason::CredentialsUnavailable
            } else {
                BotFallbackReason::ModelUnavailable
            };
            BotExecutionError::new(BotExecutionErrorKind::ModelUnavailable(reason), message.clone())
        }
        _ => unavailable(error.to_string()),
    }
}

impl DesktopBotExecutionDeps {
    fn pi(&self) -> Result<PiRuntime, String> {
        locked(&self.pi_runtime).clone().ok_or_else(|| "Model runtime is not ready yet.".to_owned())
    }

    fn spending(&self) -> Result<Arc<SpendingService>, String> {
        self.pi()?
            .usage_limit_bridge()
            .map(|bridge| Arc::clone(&bridge.limits.spending))
            .ok_or_else(|| "Spending limits are not ready yet.".to_owned())
    }

    /// Admit a Bot on its own chat (`botRuntimeAuthority.admit`), creating that chat when it is missing.
    pub fn admit(
        &self,
        bot_id: &str,
        grant: Option<&aiden_bots::routine_models::BotRoutineModelGrant>,
    ) -> Result<BotRuntimeAuthorityAdmission, String> {
        let chat_id = canonical_chat_id(&self.app_service, bot_id)?;
        self.authority.admit_with_grant(DESKTOP_AUDIENCE_ID, bot_id, &chat_id, grant).map_err(|e| e.message)
    }

    /// Admit a Bot for [`aiden_bot_runtime::bot_tool_assembly::BotToolAssembly`].
    pub fn admit_for_assembly(&self, bot_id: &str) -> Result<Arc<dyn BotAdmission>, String> {
        Ok(Arc::new(DesktopBotAdmission::new(self.admit(bot_id, None)?)))
    }

    /// See [`super::connectors::connect_chosen`].
    async fn connect_chosen_connectors(&self, bot_id: &str, stop: &BotSignal) -> Result<(), BotExecutionError> {
        let Some(runtime) = self.peers.get().and_then(Weak::upgrade) else { return Ok(()) };
        let binding = match runtime.capability_store.get_bot_policy(bot_id) {
            Ok(policy) if policy.access_mode == "custom" => runtime.capability_store.get_bot_binding(bot_id),
            _ => return Ok(()),
        };
        let binding = binding.map_err(|error| unavailable(error.to_string()))?;
        super::connectors::connect_chosen(runtime.services.mcp_manager(), binding, stop).await
    }

    /// The claim reads what every Bot may use, and that read waits for each connector nothing is known
    /// of. The wait happens here first, where a Stop ends it.
    async fn ask_unknown_connectors(&self, stop: &BotSignal) {
        let Some(runtime) = self.peers.get().and_then(Weak::upgrade) else { return };
        let manager = runtime.services.mcp_manager();
        let unknown = super::connectors::usable_connectors(&manager, |id| {
            !manager.has_existing_connector(id) && runtime.catalog.waits_for_connector(id)
        });
        if !unknown.is_empty() {
            tokio::select! {
                biased;
                // A look at the catalog that shared the wait ends with it. That says nothing of them.
                () = stop.cancelled() => unknown.iter().for_each(|id| runtime.catalog.ask_connector_again(id)),
                () = manager.try_connectors_or_drop(&unknown) => {}
            }
        }
    }

    fn routine_host(&self) -> Result<Arc<DesktopBotEventRoutinesHost>, String> {
        (self.routine_host)().ok_or_else(|| "Routines are still starting. Try again.".to_owned())
    }

    /// Where a blocked run's card and its quiet retries live.
    fn execution_issues(&self) -> Option<Arc<BotExecutionIssues>> {
        self.peers.get().and_then(Weak::upgrade).map(|runtime| Arc::clone(&runtime.services.execution_issues))
    }

    fn peer_lease(&self, claim: &BotExecutionClaim) -> Result<Option<Arc<PeerLease>>, String> {
        let Some(binding) = &claim.peer else { return Ok(None) };
        let runtime = self.peers.get().and_then(Weak::upgrade).ok_or("Bot messages are still starting. Try again.")?;
        let lease = DesktopBotPeersService::shared(&runtime).service().execution_lease(binding)?;
        Ok(Some(Arc::new(PeerLease(lease))))
    }

    /// Check a watch's source as it is now, for the Bot that runs and the Bot that owns the watch
    /// (`sourceCurrent`).
    async fn source_current(
        &self,
        claim: &BotExecutionClaim,
        admission: &BotRuntimeAuthorityAdmission,
        signal: &BotSignal,
    ) -> Result<(), String> {
        let Some(source) = WatchSource::of(claim)? else { return Ok(()) };
        let host = self.routine_host()?;
        let routines = host.event_routines().list(&source.owner).await?;
        let binding = &source.binding;
        let current = connection_of(admission, &binding.server_id);
        let calendar = binding.is_calendar();
        let abort = event_signal(signal);
        if source.owner == claim.bot_id {
            source.assert_current(&routines, current)?;
        } else {
            // The watch's own Bot keeps its account binding; the Bot that runs must itself be allowed
            // that exact connection and those reads.
            let origin_claim = self
                .routine_models
                .claim_by_request(&source.owner, &claim.root.request_id)?
                .filter(|origin| origin.connector_restriction.is_some())
                .ok_or("The original watch admission is unavailable.")?;
            let grant = self
                .routine_models
                .grant(&source.owner, &origin_claim.id, &origin_claim.request_id)
                .map_err(|error| error.to_string())?;
            let origin = Arc::new(self.admit(&source.owner, Some(&grant))?);
            let held = Arc::clone(&origin);
            let _held = HeldAdmission(Some(Box::new(move || held.release())));
            origin.revalidate_before_effect().map_err(|error| error.message)?;
            source.assert_current(&routines, connection_of(&origin, &binding.server_id))?;
            if calendar {
                let admitted = Some((*origin).clone());
                host.validate_calendar_execution(&source.owner, binding, abort.clone(), admitted).await?;
            }
            let allowed = current.is_some_and(|current| {
                current.connection_fingerprint == binding.connection.connection_fingerprint
                    && binding.tools.iter().all(|tool| {
                        current.tools.iter().any(|granted| granted.exact_fingerprint == tool.exact_fingerprint)
                    })
            });
            if !allowed {
                return Err("The receiving Bot does not allow the original watch account and read tools.".to_owned());
            }
        }
        if calendar {
            host.validate_calendar_execution(&claim.bot_id, binding, abort, Some(admission.clone())).await?;
        }
        Ok(())
    }

    /// Create an isolated subagent inference owner for Bot helper subagents.
    pub fn subagent_inference_isolation(
        &self,
        owner: Arc<aiden_subagents::inference_process::InferenceProcessStreamOwner>,
    ) -> SubagentInferenceIsolation {
        SubagentInferenceIsolation::new(owner)
    }

    /// Settle a pending request whose sealed receipt already names its cost.
    fn reconcile_pending(&self, spending: &SpendingService, claim: &BotExecutionClaim) -> Result<(), String> {
        let owner = to_limits_spending_owner(&bot_execution_spending_owner(claim));
        let Some(pending) = spending.pending_dispatch(&owner).map_err(|e| e.to_string())? else { return Ok(()) };
        settle_known_cost(&self.routine_models, spending, claim, &from_limits_dispatch_input(&pending))
    }

    fn pending_id(&self, claim: &BotExecutionClaim) -> Result<Option<String>, String> {
        let spending = self.spending()?;
        self.reconcile_pending(&spending, claim)?;
        let owner = to_limits_spending_owner(&bot_execution_spending_owner(claim));
        Ok(spending.pending_dispatch(&owner).map_err(|e| e.to_string())?.map(|pending| pending.dispatch_id))
    }

    fn cost_receipt(
        &self,
        bot_id: &str,
        claim: &BotExecutionClaim,
        submission_id: &str,
        scope_id: &str,
    ) -> Result<Option<(String, String)>, String> {
        let spending = self.spending()?;
        self.reconcile_pending(&spending, claim)?;
        bot_unknown_cost_receipt(&spending, bot_id, claim, submission_id, scope_id, Some(&self.routine_models))
    }
}

fn settle_known_cost(
    models: &BotRoutineModelService,
    spending: &SpendingService,
    claim: &BotExecutionClaim,
    pending: &SpendingDispatchInput,
) -> Result<(), String> {
    let Some(proof) = models.response_cost_for_dispatch(claim, pending)? else { return Ok(()) };
    record_known_bot_execution_cost(spending, &to_limits_dispatch_input(&proof.dispatch), proof.reported_cost_usd)
}

/// Before work on `owner`'s budget outside a reply: settles the request a crash left between its
/// saved answer and its record, as main does before a review (`bot-session-main.ts:778`).
pub(super) fn settle_cost_of_last_answer(
    models: &BotRoutineModelService,
    spending: &SpendingService,
    owner: &SpendingOwner,
) -> Result<(), String> {
    let Some(pending) = spending.pending_dispatch(owner).map_err(|error| error.to_string())? else { return Ok(()) };
    let pending = from_limits_dispatch_input(&pending);
    match models.claim_of_dispatch(&pending)? {
        Some(claim) => settle_known_cost(models, spending, &claim, &pending),
        None => Ok(()),
    }
}

/// The Bot's canonical chat id, created when it has none.
pub fn canonical_chat_id(app_service: &BotApplicationService, bot_id: &str) -> Result<String, String> {
    if let Some(chat) = app_service.get_canonical_chat(bot_id).map_err(|e| e.to_string())? {
        return Ok(chat.id);
    }
    app_service
        .create_chat(&CreateBotChatInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: bot_id.to_owned(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .map(|chat| chat.id)
        .map_err(|e| e.to_string())
}

impl DesktopBotExecutionPort {
    pub fn new(deps: Arc<DesktopBotExecutionDeps>) -> Self {
        Self { deps }
    }

    async fn build_runtime(
        deps: Arc<DesktopBotExecutionDeps>,
        claim: BotExecutionClaim,
        signal: BotSignal,
    ) -> Result<BotExecutionRuntimeV2, BotExecutionError> {
        let deps = &deps;
        let lease = deps.peer_lease(&claim).map_err(unavailable)?;
        stopped(&signal, lease.as_deref())?;
        let pi = deps.pi().map_err(unavailable)?;
        let spending = deps.spending().map_err(unavailable)?;
        let grant = deps.routine_models.grant(&claim.bot_id, &claim.id, &claim.request_id).map_err(model_error)?;
        let proof = inspect_bot_routine_model_grant(&grant).map_err(unavailable)?;
        if claim.connector_server_id.is_none() {
            deps.connect_chosen_connectors(&claim.bot_id, &signal).await?;
        }
        let (admitting, authority, bot_id) = (Arc::clone(deps), Arc::clone(&deps.authority), claim.bot_id.clone());
        let admission = ReplyAdmission::new(
            move || admitting.admit(&bot_id, Some(&grant)),
            move || authority.configuration_revision(),
        )
        .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::AdmissionRefused, message))?;
        let admission = Arc::new(admission);
        let held = Arc::clone(&admission);
        let held_admission = HeldAdmission(Some(Box::new(move || held.release())));
        deps.source_current(&claim, &admission.current(), &signal).await.map_err(unavailable)?;
        let built = (|| {
            let provider_id = proof.binding.source_provider_id.clone();
            let model_id = proof.binding.source_model_id.clone();
            let (_, model) = pi.model_runtime_identity(&provider_id, &model_id).map_err(|message| {
                BotExecutionError::new(
                    BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable),
                    message,
                )
            })?;
            let thinking = aiden_bot_runtime::bot_execution::bot_execution_selected(&claim).thinking_level.clone();
            if !aiden_pi_ai::models::supported_thinking_levels(&model).contains(&thinking.as_str()) {
                return Err(BotExecutionError::new(
                    BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable),
                    "This run's model can't use its thinking level, so retrying it won't help. Choose another level in the Bot's or routine's Model settings, then send a new message or run the routine again.",
                ));
            }
            let counts = spending.provider_counts(&provider_id);
            let transport: Arc<dyn BotExecutionTransport> = Arc::new(DesktopBotTransport {
                pi: pi.clone(),
                bot_id: claim.root.bot_id.clone(),
                authority: {
                    let (admission, lease) = (Arc::clone(&admission), lease.clone());
                    Arc::new(move || match &lease {
                        Some(lease) => BotAbortSignal::any(&[admission.signal(), lease.0.signal.clone()]),
                        None => admission.signal(),
                    })
                },
                expected_provider: provider_id.clone(),
                expected_model: model_id.clone(),
            });
            let mut runtime = BotExecutionRuntimeV2::simple(provider_id.clone(), model_id.clone(), transport);
            runtime.thinking_level = Some(thinking);
            runtime.answers_cost = counts;
            runtime.image_input = model.input.iter().any(|kind| kind == "image");
            if model.context_window >= 1.0 {
                runtime.context_window = model.context_window as usize;
            }

            let owner = bot_execution_spending_owner(&claim);
            let dispatch = {
                let owner = owner.clone();
                Arc::new(move |dispatch_id: &str| SpendingDispatchInput {
                    dispatch_id: dispatch_id.to_owned(),
                    owner: owner.clone(),
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                    counts,
                })
            };
            let held: Arc<Mutex<HashMap<String, BotDispatchLease>>> = Arc::default();

            runtime.revalidate = {
                let admission = Arc::clone(&admission);
                let proof = Arc::new(proof.clone());
                let signal = signal.clone();
                let (deps, claim, lease) = (Arc::clone(deps), Arc::new(claim.clone()), lease.clone());
                Arc::new(move || {
                    let (admission, proof, signal) = (Arc::clone(&admission), Arc::clone(&proof), signal.clone());
                    let (deps, claim, lease) = (Arc::clone(&deps), Arc::clone(&claim), lease.clone());
                    Box::pin(async move {
                        let revoked =
                            |message: String| BotExecutionError::new(BotExecutionErrorKind::AuthorityRevoked, message);
                        stopped(&signal, lease.as_deref())?;
                        proof.assert_current().map_err(model_error)?;
                        deps.source_current(&claim, &admission.current(), &signal).await.map_err(revoked)?;
                        admission.revalidate().map_err(revoked)?;
                        stopped(&signal, lease.as_deref())
                    })
                })
            };
            runtime.before_dispatch = {
                let deps = Arc::clone(deps);
                let coordinator = Arc::clone(&deps.dispatches);
                let spending = Arc::clone(&spending);
                let held = Arc::clone(&held);
                let dispatch = Arc::clone(&dispatch);
                let claim = claim.clone();
                let signal = signal.clone();
                let mut scopes = vec![format!("bot:{}", owner.id)];
                scopes.extend(owner.root_bot_id.iter().map(|root| format!("bot:{root}")));
                Some(Arc::new(move |id: String| {
                    let deps = Arc::clone(&deps);
                    let coordinator = Arc::clone(&coordinator);
                    let spending = Arc::clone(&spending);
                    let held = Arc::clone(&held);
                    let input = to_limits_dispatch_input(&dispatch(&id));
                    let claim = claim.clone();
                    let signal = signal.clone();
                    let scopes = scopes.clone();
                    Box::pin(async move {
                        deps.reconcile_pending(&spending, &claim).map_err(unavailable)?;
                        let lease = coordinator
                            .acquire(&id, &scopes, signal)
                            .await
                            .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::Aborted, message))?;
                        let admission = spending.before_dispatch(&input).map_err(|error| {
                            let kind = if error.code == DispatchErrorCode::Uncertain {
                                BotExecutionErrorKind::SpendingUnknown
                            } else {
                                BotExecutionErrorKind::SpendingLimit
                            };
                            BotExecutionError::new(kind, error.message)
                        })?;
                        if matches!(admission, DispatchAdmission::Recorded { .. }) {
                            return Err(BotExecutionError::new(
                                BotExecutionErrorKind::InvalidOperation,
                                "This request was accounted for but its saved response is unavailable. Review this run before retrying.",
                            ));
                        }
                        locked(&held).insert(id, lease);
                        Ok(())
                    })
                }))
            };
            runtime.after_dispatch = {
                let spending = Arc::clone(&spending);
                let held = Arc::clone(&held);
                let dispatch = Arc::clone(&dispatch);
                let (issues, claim) = (deps.execution_issues(), Arc::new(claim.clone()));
                let owner_bot = claim.bot_id.clone();
                Some(Arc::new(move |id: String, message: AssistantMessage, origin: BotResponseOrigin| {
                    let failed = matches!(message.stop_reason, StopReason::Error | StopReason::Aborted);
                    let cost = bot_execution_accountable_response(&message, origin).map(|known| known.usage.cost.total);
                    let result = spending.after_dispatch(&to_limits_dispatch_input(&dispatch(&id)), cost);
                    locked(&held).remove(&id);
                    let (issues, claim, bot_id) = (issues.clone(), Arc::clone(&claim), owner_bot.clone());
                    Box::pin(async move {
                        result.map_err(|error| {
                            let kind = if error.code == DispatchErrorCode::Uncertain {
                                BotExecutionErrorKind::SpendingUnknown
                            } else {
                                BotExecutionErrorKind::SpendingLimit
                            };
                            BotExecutionError::new(kind, error.message)
                        })?;
                        // The answer is accounted for: a card that can't be cleared must not fail it.
                        if !failed
                            && let Some(issues) = issues
                            && let Err(error) = issues.settled(&bot_id, &claim).await
                        {
                            eprintln!("aiden-desktop: Bot {bot_id} blocked-run card was not cleared: {error}");
                        }
                        Ok(())
                    })
                }))
            };
            runtime.reserve_response = {
                let models = Arc::clone(&deps.routine_models);
                let dispatch = Arc::clone(&dispatch);
                Some(Arc::new(move |slot| {
                    let result = models.reserve_response_evidence(&slot, &dispatch(&slot.dispatch_id));
                    Box::pin(async move { result.map_err(unavailable) })
                }))
            };
            runtime.seal_response = {
                let models = Arc::clone(&deps.routine_models);
                let dispatch = Arc::clone(&dispatch);
                Some(Arc::new(move |facts, cost| {
                    let result = models.record_response_evidence(&facts, &dispatch(&facts.dispatch_id), cost);
                    Box::pin(async move { result.map_err(unavailable) })
                }))
            };
            runtime.is_dispatch_settled = {
                let dispatch = Arc::clone(&dispatch);
                Some(Arc::new(move |id: String| {
                    let result =
                        is_bot_execution_dispatch_settled(&spending, &to_limits_dispatch_input(&dispatch(&id)));
                    Box::pin(async move { result })
                }))
            };
            runtime.started = {
                let models = Arc::clone(&deps.routine_models);
                let (bot_id, claim_id) = (claim.bot_id.clone(), claim.id.clone());
                Some(Arc::new(move || {
                    let result = models.started(&bot_id, &claim_id);
                    Box::pin(async move { result.map_err(unavailable) })
                }))
            };
            runtime.on_release = {
                let (admission, lease) = (Arc::clone(&admission), lease.clone());
                Some(Arc::new(move || {
                    locked(&held).clear();
                    admission.release();
                    if let Some(lease) = &lease {
                        lease.0.release();
                    }
                }))
            };
            Ok(runtime)
        })();
        if built.is_ok() {
            held_admission.keep();
        }
        built
    }
}

impl BotExecutionPort for DesktopBotExecutionPort {
    fn prepare_claim(
        &self,
        bot_id: String,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> BoxFuture<Result<(), BotExecutionError>> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            // A message can come in while the app still starts.
            tokio::select! {
                biased;
                () = stop.cancelled() => return stopped(&stop, None),
                () = deps.providers.wait_until_listed(PROVIDERS_LIMIT) => {}
            }
            if connector_server_id.is_some() {
                return Ok(());
            }
            deps.connect_chosen_connectors(&bot_id, &stop).await?;
            deps.ask_unknown_connectors(&stop).await;
            stopped(&stop, None)
        })
    }

    fn claim(
        &self,
        bot_id: String,
        input: BotRoutineClaimInput,
    ) -> BoxFuture<Result<BotExecutionClaim, BotExecutionError>> {
        let result = self.deps.routine_models.claim(&bot_id, &input).map_err(model_error);
        Box::pin(async move { result })
    }

    fn get_claim(
        &self,
        bot_id: String,
        claim_id: String,
        request_id: String,
    ) -> BoxFuture<Result<BotExecutionClaim, BotExecutionError>> {
        let result = self.deps.routine_models.get_claim(&bot_id, &claim_id, &request_id).map_err(unavailable);
        Box::pin(async move { result })
    }

    fn resolve(
        &self,
        _bot_id: String,
        claim: BotExecutionClaim,
        signal: BotSignal,
    ) -> BoxFuture<Result<BotExecutionRuntimeV2, BotExecutionError>> {
        Box::pin(Self::build_runtime(Arc::clone(&self.deps), claim, signal))
    }

    fn select_fallback(
        &self,
        bot_id: String,
        claim_id: String,
        reason: BotFallbackReason,
    ) -> BoxFuture<Result<(), BotExecutionError>> {
        let result = self.deps.routine_models.select_fallback(&bot_id, &claim_id, reason.as_str()).map_err(unavailable);
        Box::pin(async move { result })
    }

    fn record_submission(
        &self,
        bot_id: String,
        claim_id: String,
        submission_id: String,
    ) -> BoxFuture<Result<(), String>> {
        let result = self.deps.routine_models.record_submission(&bot_id, &claim_id, &submission_id);
        Box::pin(async move { result })
    }

    fn release_unsubmitted_claim(&self, bot_id: String, request_id: String) -> BoxFuture<Result<(), String>> {
        let result = self.deps.routine_models.release_unsubmitted_claim(&bot_id, &request_id);
        Box::pin(async move { result })
    }

    fn unknown_dispatch(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<Option<String>, String>> {
        let result = self.deps.pending_id(&claim);
        Box::pin(async move { result })
    }

    fn unknown_cost_receipt(
        &self,
        bot_id: String,
        claim: BotExecutionClaim,
        submission_id: String,
        scope_id: String,
    ) -> BoxFuture<Result<Option<(String, String)>, String>> {
        let result = self.deps.cost_receipt(&bot_id, &claim, &submission_id, &scope_id);
        Box::pin(async move { result })
    }

    fn approve_cost(&self, facts: BotCostApprovalFacts) -> BoxFuture<Result<String, String>> {
        let models = &self.deps.routine_models;
        let result = models
            .get_claim(&facts.bot_id, &facts.source_claim_id, &facts.source_request_id)
            .and_then(|source| self.deps.cost_receipt(&facts.bot_id, &source, &facts.submission_id, &facts.scope_id))
            .and_then(|receipt| match receipt {
                Some((dispatch_id, receipt_id))
                    if dispatch_id == facts.dispatch_id && receipt_id == facts.cost_receipt_id =>
                {
                    models.approve_cost(&facts)
                }
                _ => Err("The provider cost changed before approval could be saved.".to_owned()),
            });
        Box::pin(async move { result })
    }

    fn verify_cost_approval(
        &self,
        approval_id: String,
        facts: BotCostApprovalFacts,
    ) -> BoxFuture<Result<bool, String>> {
        let result = self.deps.routine_models.verify_cost_approval(&approval_id, &facts);
        Box::pin(async move { result })
    }

    fn acknowledge_unknown(
        &self,
        bot_id: String,
        claim: BotExecutionClaim,
        expected_dispatch_id: Option<String>,
    ) -> BoxFuture<Result<BotAcknowledgeOutcome, String>> {
        let result = (|| {
            let spending = self.deps.spending()?;
            self.deps.reconcile_pending(&spending, &claim)?;
            let Some(expected) =
                expected_dispatch_id.map_or_else(|| self.deps.pending_id(&claim), |id| Ok(Some(id)))?
            else {
                return Ok::<_, String>((BotAcknowledgeOutcome::None, None));
            };
            acknowledge_bot_unknown_cost(&spending, &bot_id, &claim, &expected, &self.deps.routine_models)?;
            let state = spending.dispatch_receipt(&expected).map_err(|e| e.to_string())?.map(|receipt| receipt.state);
            Ok(match state {
                Some(DispatchState::Recorded) => (BotAcknowledgeOutcome::Recorded, Some(expected)),
                Some(DispatchState::AcknowledgedUnknown) => (BotAcknowledgeOutcome::Acknowledged, Some(expected)),
                _ => (BotAcknowledgeOutcome::None, None),
            })
        })();
        let issues = self.deps.execution_issues();
        Box::pin(async move {
            let (outcome, dispatch_id) = result?;
            if let (Some(issues), Some(dispatch_id)) = (issues, dispatch_id) {
                issues.acknowledged(&bot_id, &dispatch_id).await?;
            }
            Ok(outcome)
        })
    }

    fn replied(
        &self,
        _bot_id: String,
        claim: BotExecutionClaim,
        task_id: String,
        message: AssistantMessage,
    ) -> BoxFuture<Result<(), String>> {
        let runtime = self.deps.peers.get().and_then(Weak::upgrade);
        Box::pin(async move {
            let Some(runtime) = runtime else { return Ok(()) };
            let observe = move || DesktopBotPeersService::shared(&runtime).observe_reply(&claim, task_id, &message);
            tokio::task::spawn_blocking(observe).await.map_err(|error| error.to_string())?
        })
    }

    fn dismissed(&self, bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<(), String>> {
        let issues = self.deps.execution_issues();
        Box::pin(async move {
            match issues {
                Some(issues) => issues.dismissed(&bot_id, &claim).await,
                None => Ok(()),
            }
        })
    }

    fn has_unknown(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<bool, String>> {
        let result = self.deps.pending_id(&claim).map(|pending| pending.is_some());
        Box::pin(async move { result })
    }

    fn verify_response(&self, facts: BotProviderResponseFacts) -> BoxFuture<Result<bool, String>> {
        let result = self.deps.routine_models.response_evidence(&facts).map(|found| found.is_some());
        Box::pin(async move { result })
    }

    fn reconcile_response_costs(
        &self,
        bot_id: String,
        task_id: String,
        scope_id: String,
    ) -> BoxFuture<Result<(), String>> {
        let result = (|| {
            let proofs = self.deps.routine_models.response_costs(&bot_id, &task_id, &scope_id)?;
            if proofs.is_empty() {
                return Ok(());
            }
            let spending = self.deps.spending()?;
            proofs.iter().try_for_each(|proof| {
                record_known_bot_execution_cost(
                    &spending,
                    &to_limits_dispatch_input(&proof.dispatch),
                    proof.reported_cost_usd,
                )
            })
        })();
        Box::pin(async move { result })
    }

    fn record_known_response(
        &self,
        facts: BotProviderResponseFacts,
        message: AssistantMessage,
    ) -> BoxFuture<Result<(), String>> {
        let result = (|| {
            // A failure without a reported cost stays unknown.
            if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted)
                && bot_execution_accountable_response(&message, BotResponseOrigin::DeferredOrUnknown).is_none()
            {
                return Ok(());
            }
            let Some(dispatch) = self.deps.routine_models.response_evidence(&facts)? else { return Ok(()) };
            record_known_bot_execution_response(
                &*self.deps.spending()?,
                &facts.bot_id,
                &dispatch.dispatch_id,
                &message,
                &to_limits_dispatch_input(&dispatch),
                &facts.response_digest,
            )
        })();
        Box::pin(async move { result })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_bots::capability::store::BotCapabilityStoreOptions;

    fn model() -> Model {
        Model { id: "m".to_owned(), provider: "p".to_owned(), api: "openai-completions".to_owned(), ..Model::default() }
    }

    /// rust-only: right after a relaunch this was refused with "Bot access storage is not initialized.", so a
    /// person's Dismiss or message did nothing.
    #[test]
    fn saved_claims_are_read_while_the_bots_still_start() {
        let profile = tempfile::tempdir().expect("profile");
        let root = profile.path().to_path_buf();
        let store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || root.clone())));
        let starting = Arc::clone(&store);
        let claims = CapabilityRoutineModels {
            store,
            start: Box::new(move || starting.initialize().map_err(|error| error.to_string())),
        };
        assert_eq!(claims.read(), Ok(None));
    }

    #[test]
    fn saved_conversation_becomes_provider_messages_without_its_system_entries() {
        let saved = [
            json!({ "role": "system", "sections": { "persona": "x" } }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "A summary" }], "stopReason": "stop" }),
            json!({ "role": "user", "content": "What is due today?" }),
        ];
        let messages = provider_messages(&saved, &model()).expect("messages");
        assert_eq!(messages.len(), 2);
        assert!(matches!(&messages[0], Message::Assistant(summary) if summary.model == "m"));
        assert!(serde_json::to_string(&messages[1]).expect("json").contains("What is due today?"));
    }

    #[test]
    fn an_unreadable_saved_message_is_an_error_not_a_gap() {
        assert!(provider_messages(&[json!({ "role": "mystery", "content": "?" })], &model()).is_err());
    }
}
