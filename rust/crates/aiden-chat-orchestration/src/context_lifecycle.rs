//! `main/services/context-lifecycle-service.ts`: the one way a saved chat is compacted on request.
//!
//! The service owns admission (one turn at a time per chat), the model authority (the exact
//! provider and model saved on the chat), and cancellation. Hosts supply the chats, the journal
//! and the model runtime through [`ContextLifecyclePorts`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentError, CancelSignal, StreamFn};
use aiden_agent_runtime::side_call_prefix::SideCallPrefix;
use aiden_agent_runtime::{CompletionRequest, EntryKind, ModelRuntimePort, SessionPort};
use aiden_compaction::coordinator::SummaryInstructionsHook;
use aiden_compaction::vcc::LocalCompiler;
use aiden_compaction::visible_projection::project_visible_history_without_skills_with_fork_summary;
use aiden_compaction::{
    AccountedSummaryRuntime, CompactionListener, CompactionSettings, Coordinator, CoordinatorOptions,
    DEFAULT_COMPACTION_SETTINGS, ProviderRetry, SummaryAccounting,
};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::compaction::{
    CompactionEngine, CompactionModel, parse_compaction_model_overrides, resolve_compaction_model_budget,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, Model};
use async_trait::async_trait;

use crate::admission::ChatTurnLease;
use crate::generation::pi_turn::{chat_messages, model_ref, sync_prompt_history};

/// Who asked (`ContextLifecycleAudience`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextLifecycleAudience {
    /// A desktop window.
    Desktop {
        /// The window's document.
        owner_id: String,
    },
    /// A Telegram profile.
    Telegram {
        /// The profile.
        profile: String,
        /// The Telegram owner.
        owner_id: String,
    },
    /// A paired device.
    Remote {
        /// The device.
        owner_id: String,
    },
}

impl ContextLifecycleAudience {
    /// `audience.kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Desktop { .. } => "desktop",
            Self::Telegram { .. } => "telegram",
            Self::Remote { .. } => "remote",
        }
    }

    /// `audience.ownerId`.
    pub fn owner_id(&self) -> &str {
        match self {
            Self::Desktop { owner_id } | Self::Telegram { owner_id, .. } | Self::Remote { owner_id } => owner_id,
        }
    }
}

/// `ContextLifecycleSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextLifecycleSource {
    /// The person asked.
    Operator,
    /// The host recovers a chat that no longer fits.
    AutomaticRecovery,
}

/// `CompactChatClosedReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactChatClosedReason {
    /// Nothing to compact.
    AlreadyCompact,
    /// A turn holds the chat.
    Busy,
    /// The chat is gone, or another feature owns it.
    Archived,
    /// A legacy duplicate of a Bot's chat.
    NotCanonical,
    /// The saved provider cannot be used.
    ProviderUnavailable,
    /// The chat names no model, or the runtime resolved another one.
    ContextMetadataInvalid,
    /// Cancelled.
    Cancelled,
    /// The summary or the journal failed.
    CompactionFailed,
}

impl CompactChatClosedReason {
    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyCompact => "already_compact",
            Self::Busy => "busy",
            Self::Archived => "archived",
            Self::NotCanonical => "not_canonical",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::ContextMetadataInvalid => "context_metadata_invalid",
            Self::Cancelled => "cancelled",
            Self::CompactionFailed => "compaction_failed",
        }
    }
}

/// A saved compaction (`{ compacted: true, … }`).
#[derive(Debug, Clone, PartialEq)]
pub struct CompactedChat {
    /// The engine that wrote it.
    pub engine: CompactionEngine,
    /// How long it took.
    pub duration_ms: i64,
    /// Tokens before.
    pub tokens_before: Option<f64>,
    /// Estimated tokens after.
    pub estimated_tokens_after: Option<f64>,
}

/// `CompactChatResult`.
pub type CompactChatResult = Result<CompactedChat, CompactChatClosed>;

/// `{ compacted: false, reason }`, with what the summary reported for the window that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactChatClosed {
    /// Why.
    pub reason: CompactChatClosedReason,
    /// The failure's own text. Never sent to another surface.
    pub detail: Option<String>,
}

impl From<CompactChatClosedReason> for CompactChatClosed {
    fn from(reason: CompactChatClosedReason) -> Self {
        Self { reason, detail: None }
    }
}

impl CompactChatClosed {
    fn failed(detail: impl ToString) -> Self {
        Self { reason: CompactChatClosedReason::CompactionFailed, detail: Some(detail.to_string()) }
    }
}

/// `getCompactionPreferences()`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactionPreferences {
    /// `compactionEngine`.
    pub engine: CompactionEngine,
    /// `compactionModelOverrides`, as saved.
    pub model_overrides: Option<Value>,
}

/// `ResolvedModelRuntime`, as far as a compaction needs it.
#[derive(Clone)]
pub struct CompactionRuntime {
    /// `runtime.provider.id`.
    pub provider_id: String,
    /// `runtime.model`.
    pub model: Model,
    /// The transport, usage accounting included.
    pub runtime: Arc<dyn ModelRuntimePort>,
}

/// `ContextLifecycleServiceDeps`.
#[async_trait]
pub trait ContextLifecyclePorts: Send + Sync {
    /// `getCompactionPreferences`.
    async fn preferences(&self) -> CompactionPreferences {
        CompactionPreferences::default()
    }
    /// `compactionEnabled`: the startup rollback gate.
    fn compaction_enabled(&self) -> bool {
        true
    }
    /// `skillsEnabled`.
    async fn skills_enabled(&self) -> bool {
        true
    }
    /// `getChat`.
    async fn get_chat(&self, chat_id: &str) -> Result<Option<Object>, String>;
    /// `listChatsByBot`.
    async fn chats_by_bot(&self, bot_id: &str) -> Result<Vec<Object>, String>;
    /// `beginChatTurn`: `None` while another turn holds the chat.
    fn begin_chat_turn(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<ChatTurnLease>;
    /// `openSession`: `None` for a chat that keeps no durable journal.
    async fn open_session(&self, chat_id: &str) -> Result<Option<Arc<dyn SessionPort>>, String>;
    /// `resolveLocalModel`: the model's saved metadata, without any credential.
    async fn resolve_local_model(&self, provider_id: &str, model: &str, chat_id: &str) -> Result<Model, String>;
    /// `resolveRuntime`.
    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model: &str,
        signal: &CancelSignal,
        chat_id: &str,
    ) -> Result<CompactionRuntime, String>;
    /// `resolveThinkingLevel`.
    async fn resolve_thinking_level(
        &self,
        chat: &Object,
        audience: &ContextLifecycleAudience,
        runtime: &CompactionRuntime,
    ) -> Result<String, String>;
    /// `preCompact`: the chat's PreCompact hooks. A failure adds nothing.
    fn pre_compact(
        &self,
        _chat: &Object,
        _audience: &ContextLifecycleAudience,
        _trigger: &'static str,
    ) -> Option<SummaryInstructionsHook> {
        None
    }
    /// `recordUsage`: where the summary requests' usage and spend go. `None` counts nothing.
    fn summary_accounting(&self, _chat: &Object, _runtime: &CompactionRuntime) -> Option<SummaryAccounting> {
        None
    }
    /// `compacted`: a compaction was saved.
    fn compacted(&self, _chat: &Object, _audience: &ContextLifecycleAudience) {}
    /// `cachedPrefix`: the chat's last request while its cache is live.
    async fn cached_prefix(&self, _chat_id: &str) -> Option<SideCallPrefix> {
        None
    }
    /// Progress for the window that shows it.
    fn listener(&self, _chat_id: &str) -> Option<CompactionListener> {
        None
    }
    /// The local compiler.
    fn local_compiler(&self) -> LocalCompiler;
    /// Clock.
    fn clock(&self) -> Arc<dyn Clock>;
    /// Ids.
    fn ids(&self) -> Arc<dyn IdSource>;
}

struct ActiveCompaction {
    signal: CancelSignal,
    owner_id: String,
    turn_id: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `selectCanonicalBotChat(chats)?.id`: the newest chat of a Bot's legacy duplicates.
fn canonical_chat_id(chats: &[Object]) -> Option<&str> {
    let number = |chat: &Object, key: &str| chat.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let id = |chat: &'_ Object| chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    chats
        .iter()
        .max_by(|a, b| {
            number(a, "updatedAt")
                .total_cmp(&number(b, "updatedAt"))
                .then_with(|| number(a, "createdAt").total_cmp(&number(b, "createdAt")))
                .then_with(|| id(b).cmp(&id(a)))
        })
        .and_then(|chat| chat.get("id").and_then(Value::as_str))
}

/// The transport of a compaction that asks no model.
struct NoModelRuntime;

#[async_trait]
impl ModelRuntimePort for NoModelRuntime {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(NoStream)
    }

    async fn complete(&self, _request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        Err(AgentError::new(NO_MODEL))
    }
}

struct NoStream;

#[async_trait]
impl StreamFn for NoStream {
    async fn stream(
        &self,
        _request: aiden_agent_core::StreamRequest,
    ) -> Result<aiden_agent_core::AssistantEventStream, AgentError> {
        Err(AgentError::new(NO_MODEL))
    }
}

const NO_MODEL: &str = "A local compaction never asks a model.";

/// Ends a compaction however it returns: the chat's turn is free again.
struct Operation<'a> {
    service: &'a ContextLifecycleService,
    chat_id: &'a str,
    turn_id: String,
    lease: ChatTurnLease,
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        let mut active = lock(&self.service.active);
        if active.get(self.chat_id).is_some_and(|operation| operation.turn_id == self.turn_id) {
            active.remove(self.chat_id);
        }
        drop(active);
        drop(self.lease.settle_async_work(false));
        drop(self.lease.release());
    }
}

/// `ContextLifecycleService`.
pub struct ContextLifecycleService {
    ports: Arc<dyn ContextLifecyclePorts>,
    active: Mutex<HashMap<String, ActiveCompaction>>,
}

impl ContextLifecycleService {
    /// A service over a host's ports.
    pub fn new(ports: Arc<dyn ContextLifecyclePorts>) -> Self {
        Self { ports, active: Mutex::default() }
    }

    /// `cancelChat(chatId, ownerId)`: with an owner, only that owner's compaction.
    pub fn cancel_chat(&self, chat_id: &str, owner_id: Option<&str>) -> bool {
        let signal = match lock(&self.active).get(chat_id) {
            Some(operation) if owner_id.is_none_or(|owner| owner == operation.owner_id) => operation.signal.clone(),
            _ => return false,
        };
        signal.cancel();
        true
    }

    /// `compactChat(chatId, audience, source, engineOverride)`.
    pub async fn compact_chat(
        &self,
        chat_id: &str,
        audience: &ContextLifecycleAudience,
        source: ContextLifecycleSource,
        engine_override: Option<CompactionEngine>,
    ) -> CompactChatResult {
        let ports = self.ports.as_ref();
        let clock = ports.clock();
        let started_at = clock.now_ms();
        // Read once: a settings change while the provider resolves belongs to the next compaction.
        let preferences = ports.preferences().await;
        let overrides = match &preferences.model_overrides {
            Some(value) => Some(parse_compaction_model_overrides(value).map_err(CompactChatClosed::failed)?),
            None => None,
        };
        let engine = engine_override.unwrap_or(preferences.engine);
        if !ports.compaction_enabled() {
            return Err(CompactChatClosedReason::AlreadyCompact.into());
        }
        let turn_id = format!("context-compaction:{}", ports.ids().uuid());
        let Some(lease) = ports.begin_chat_turn(chat_id, &turn_id, audience.owner_id()) else {
            return Err(CompactChatClosedReason::Busy.into());
        };
        let signal = CancelSignal::new();
        lock(&self.active).insert(
            chat_id.to_owned(),
            ActiveCompaction {
                signal: signal.clone(),
                owner_id: audience.owner_id().to_owned(),
                turn_id: turn_id.clone(),
            },
        );
        let operation = Operation { service: self, chat_id, turn_id, lease };
        let released = signal.clone();
        let watched = operation.lease.on_released(move || {
            released.cancel();
            Ok(())
        });
        if watched.is_err() {
            return Err(CompactChatClosedReason::Cancelled.into());
        }

        let chat = ports
            .get_chat(chat_id)
            .await
            .map_err(CompactChatClosed::failed)?
            .ok_or(CompactChatClosedReason::Archived)?;
        // A chat another feature owns (a Design project's hidden chat) is not on any chat surface.
        if aiden_chats::contracts::chat_surface(&chat) == "feature" {
            return Err(CompactChatClosedReason::Archived.into());
        }
        let saved = |key: &str| chat.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
        let (Some(provider_id), Some(model_id)) = (saved("providerId"), saved("model")) else {
            return Err(CompactChatClosedReason::ContextMetadataInvalid.into());
        };
        if let Some(bot_id) = saved("botId") {
            let chats = ports.chats_by_bot(bot_id).await.map_err(CompactChatClosed::failed)?;
            if canonical_chat_id(&chats) != Some(chat_id) {
                return Err(CompactChatClosedReason::NotCanonical.into());
            }
        }

        let unavailable = |detail: String| CompactChatClosed {
            reason: if signal.is_cancelled() {
                CompactChatClosedReason::Cancelled
            } else {
                CompactChatClosedReason::ProviderUnavailable
            },
            detail: Some(detail),
        };
        let (model, runtime) = if engine == CompactionEngine::Vcc {
            (ports.resolve_local_model(provider_id, model_id, chat_id).await.map_err(unavailable)?, None)
        } else {
            let runtime = tokio::select! {
                biased;
                () = signal.cancelled() => return Err(CompactChatClosedReason::Cancelled.into()),
                resolved = ports.resolve_runtime(provider_id, model_id, &signal, chat_id) => {
                    resolved.map_err(unavailable)?
                }
            };
            (runtime.model.clone(), Some(runtime))
        };
        let resolved_provider = runtime.as_ref().map_or(model.provider.as_str(), |r| r.provider_id.as_str());
        if resolved_provider != provider_id || model.id != model_id {
            return Err(CompactChatClosedReason::ContextMetadataInvalid.into());
        }

        let mut session = ports
            .open_session(chat_id)
            .await
            .map_err(CompactChatClosed::failed)?
            .ok_or(CompactChatClosedReason::AlreadyCompact)?;
        let messages = chat_messages(&chat);
        let pi_model = model_ref(&model);
        sync_prompt_history(session.as_ref(), &messages, &pi_model).await.map_err(CompactChatClosed::failed)?;
        // A projection without skills is not the request the cache holds.
        let skills_projected = !ports.skills_enabled().await;
        if skills_projected {
            let fork_summary = chat.get("forkedFrom").and_then(|lineage| lineage.get("summary"));
            session = Arc::new(
                project_visible_history_without_skills_with_fork_summary(session, &messages, &pi_model, fork_summary)
                    .await
                    .map_err(|error| CompactChatClosed::failed(error.0))?,
            );
        }

        let budget = resolve_compaction_model_budget(
            overrides.as_ref(),
            &CompactionModel { provider: &model.provider, id: &model.id, context_window: model.context_window },
            engine,
        );
        let settings = budget.map_or(DEFAULT_COMPACTION_SETTINGS, |budget| CompactionSettings {
            reserve_tokens: budget.reserve_tokens,
            keep_recent_tokens: budget.keep_recent_tokens,
            ..DEFAULT_COMPACTION_SETTINGS
        });
        let thinking_level = match &runtime {
            Some(runtime) => {
                ports.resolve_thinking_level(&chat, audience, runtime).await.map_err(CompactChatClosed::failed)?
            }
            None => "off".to_owned(),
        };
        // A prefix is continued only by the model request it belongs to.
        let prefix = if runtime.is_some() && !skills_projected { ports.cached_prefix(chat_id).await } else { None };
        let accounted = runtime.as_ref().and_then(|runtime| {
            let accounting = ports.summary_accounting(&chat, runtime)?;
            let transport = Arc::new(crate::service::RuntimeSummary(Arc::clone(&runtime.runtime)));
            Some(AccountedSummaryRuntime::new(transport, accounting))
        });
        let mut coordinator = Coordinator::new(CoordinatorOptions {
            session: Arc::clone(&session),
            runtime: runtime.map_or_else(|| Arc::new(NoModelRuntime) as Arc<dyn ModelRuntimePort>, |r| r.runtime),
            model: model.clone(),
            thinking_level: Some(thinking_level),
            settings,
            provider_retry: ProviderRetry::default(),
            clock: Arc::clone(&clock),
            ids: ports.ids(),
            on_event: ports.listener(chat_id),
        })
        .map_err(CompactChatClosed::failed)?
        .with_signal(signal.clone())
        .with_engine_checked(engine)
        .map_err(CompactChatClosed::failed)?
        .with_local_compiler(ports.local_compiler());
        if let Some(accounted) = accounted {
            coordinator = coordinator.with_summary_runtime(Arc::new(accounted));
        }
        if let Some(prefix) = prefix {
            coordinator = coordinator.with_cached_prefix(Arc::new(move || {
                let prefix = prefix.clone();
                Box::pin(async move { Some(prefix) })
            }));
        }
        let trigger = if source == ContextLifecycleSource::Operator { "manual" } else { "auto" };
        if let Some(instructions) = ports.pre_compact(&chat, audience, trigger) {
            coordinator = coordinator.with_summary_instructions(instructions);
        }

        let result = coordinator.compact_now(None).await;
        if signal.is_cancelled() {
            return Err(CompactChatClosedReason::Cancelled.into());
        }
        let result = result.map_err(|error| CompactChatClosed::failed(error.0))?;
        if let Some(error) = result.error_message {
            return Err(CompactChatClosed::failed(error));
        }
        if !result.compacted {
            return Err(CompactChatClosedReason::AlreadyCompact.into());
        }
        ports.compacted(&chat, audience);
        let branch = session.branch().await.map_err(|error| CompactChatClosed::failed(error.0))?;
        Ok(CompactedChat {
            engine,
            duration_ms: clock.now_ms() - started_at,
            tokens_before: branch.iter().rev().find_map(|entry| match &entry.kind {
                EntryKind::Compaction { tokens_before, .. } => Some(*tokens_before),
                _ => None,
            }),
            estimated_tokens_after: result
                .messages
                .map(|messages| messages.iter().map(aiden_compaction::engine::estimate_tokens).sum()),
        })
    }
}
