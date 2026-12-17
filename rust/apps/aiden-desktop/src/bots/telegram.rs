//! Desktop Telegram service wiring (`aiden-telegram::telegram_service` + Settings → Telegram).
//!
//! Shares the desktop's single `AsyncBotMutationGate` and `BotSessionService`, forwards Bot
//! session state changes, exposes Settings → Telegram host methods, and shuts down cleanly via
//! `TelegramService::stop_and_settle`.
//!
//! Ordinary Telegram chats run on the desktop's real chat pipeline: once the app's background
//! services start, [`connect_desktop_chat_engine`] installs the one `GenerationService`,
//! `ChatTurnAdmission`, `CommandSender`, `Sessions`, `ChatStore` and shared `LegacyChatWorkHost`
//! the desktop window uses. `DesktopTelegramLlmClient` and `DesktopTelegramChatStore` then create,
//! bind, reconcile and run ordinary Telegram turns through that engine, with the Telegram turn's
//! events routed back to its `TelegramBackgroundOwner` on the UI thread.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::EntryKind;
use aiden_bot_runtime::bot_pause_steps::{LegacyChatStream, LegacyChatWorkHost};
use aiden_bot_runtime::bot_session_service::{
    BotInputAttachment, BotReplyOutcome as SessionReplyOutcome, BotSendInput, BotSessionErrorReason, BotSessionService,
    BotSessionState, bot_session_deletion_pending,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::application_service::CreateBotChatInput;
use aiden_bots::delivery::log::BotDeliveryPublication;
use aiden_bots::delivery::{BOT_DELIVERY_REQUEST_PREFIX, BotDeliveryInput};
use aiden_bots::inbound_attachment::{BotInboundAttachmentHomePorts, resolve_bot_inbound_attachment_home};
use aiden_bots::inbound_attachment_inbox::{BotInboxHomeLease, write_bot_inbound_attachment};
use aiden_bots::managed_workspace::BotManagedWorkspaceResolution;
use aiden_bots::scheduled_routines::BOT_ROUTINE_FAILED_PREVIEW;
use aiden_chat_orchestration::generation::remote_start::{RemoteGenerationStart, persist_remote_start_failure};
use aiden_chat_orchestration::generation::start::{ChatGenerationStartParams, start_generation_and_maybe_title};
use aiden_chat_orchestration::title::ChatTitleService;
use aiden_chat_orchestration::{
    ChatRunInputAdmissionRequest, ChatRunInputMode, ChatTurnAdmission, ChatTurnLease, CommandSender, GenerationService,
    ModelCatalog, RunInputRejectionReason, SessionFactory as _,
};
use aiden_chats::ChatStore;
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_feature_settings::telegram::{
    TelegramAction, TelegramProfileSummary, TelegramProviderView, TelegramSettingsStatus,
};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, CancelOrigin, GenerationEnd, GenerationEvent,
    GenerationEventBody, GenerationOwner, GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object, Value};
use aiden_protocol::{Attachment, ChatRole};
use aiden_schedule::guard::{ProviderBindingInput, assert_scheduled_provider_fingerprint};
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_skills::{HostSkills, PrepareSkillInvocationForAppendInput, prepare_skill_invocation_for_append};
use aiden_telegram::agent_tools::{TelegramAgentTool, build_telegram_agent_tools};
use aiden_telegram::binding_authority::{TelegramBotBindingAuthorityNarrower, TelegramBotBindingNarrowingPort};
use aiden_telegram::binding_platform::{UnavailableTelegramBotBindingStore, revoke_telegram_bot_notice_if_supported};
use aiden_telegram::binding_reconciliation::{
    ReconciledBackingChat, TelegramBotBindingReconciliationDeps, TelegramBotBindingReconciliationResult,
    TelegramBotMutationOps, reconcile_telegram_bot_bindings,
};
use aiden_telegram::binding_store::{TelegramBotBinding, TelegramBotBindingStore, TelegramBotBindingStorePort};
use aiden_telegram::binding_validation::{ValidatedChatAccess, ValidatedManagedWorkspace};
use aiden_telegram::bot_chat_lifecycle::assert_telegram_backing_chat_may_be_deleted;
use aiden_telegram::bot_reply_outbox::{
    BotReplyOutcome, BotSessionPort, BotSessionSendError, BotSessionSendInput, BotSessionSendResult,
    BotSessionStateKind, BotWhenBusy, OutboxPublicationFence,
};
use aiden_telegram::bot_telegram_handler::AsyncBotMutationGate;
use aiden_telegram::direct_runtime::{
    TelegramDirectRuntime, TelegramDirectRuntimeGuard, register_telegram_direct_runtime,
};
use aiden_telegram::queue::TelegramAttachment;
use aiden_telegram::service_core::{
    DurableBotSessionState, TelegramRunInputRequest, TelegramRunInputResult, TelegramServiceStatus,
};
use aiden_telegram::session::{CompactChatFailureReason, CompactChatResult, ContextLifecyclePort};
use aiden_telegram::telegram_service::{
    DeliverBotRoutineResultInput, TelegramBotInfo, TelegramConfigStorePatch, TelegramExperienceInput, TelegramService,
    TelegramServiceBotDeps, TelegramServiceProvider, TelegramServiceRuntimeDeps, TelegramServiceSettings,
    TelegramStatusResponse,
};
use aiden_telegram::telegram_turn::{
    BotTurnAuthorityPreflightInput, ChatTurnLease as TelegramChatTurnLease, CreateTelegramChatInput,
    TelegramBackgroundOwner, TelegramChatRecord, TelegramChatStore, TelegramLlmClient, TelegramLlmStartOptions,
    TelegramLlmStartParams, TelegramOwnerEvent,
};
use aiden_telegram::types::{PatchField, TelegramAppSettings, TelegramWorkspaceRef};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::runtime::DesktopBotRuntime;
use super::tools::DesktopTelegramSender;
use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::turns::generation::{ProviderBook, Sessions};

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(reason: CompactChatFailureReason) -> CompactChatResult {
    CompactChatResult::Failed { reason }
}

/// The desktop chat engine ordinary Telegram turns run on. Installed once by
/// [`connect_desktop_chat_engine`] from the app's real background services.
pub(crate) struct DesktopTelegramChatEngine {
    pub(crate) chats: Arc<ChatStore>,
    pub(crate) stores: Arc<PortableConfigStores>,
    pub(crate) sessions: Arc<Sessions>,
    pub(crate) service: GenerationService,
    pub(crate) commands: CommandSender,
    pub(crate) admission: ChatTurnAdmission,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) extensions: Arc<crate::turns::extensions::DesktopExtensions>,
    pub(crate) titles: Option<ChatTitleService>,
    pub(crate) tool_folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    pub(crate) chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub(crate) deleting_chats: Arc<aiden_chats::deletion::ChatDeletionGate>,
    pub(crate) legacy_chat_work: Arc<LegacyChatWorkHost>,
    pub(crate) providers: ProviderBook,
    pub(crate) skills: Option<Arc<HostSkills>>,
}

/// Installs the app's real desktop chat engine into the app's Telegram service (once the
/// background runtime exists). `turns::tick_text_streaming` calls this on every UI poll; the
/// install is idempotent.
pub(crate) fn connect_desktop_chat_engine(app: &App) {
    let Some(background) = app.services.background.as_ref() else { return };
    if app.services.bots.telegram.has_chat_engine() {
        return;
    }
    let engine = DesktopTelegramChatEngine {
        chats: Arc::clone(&app.services.chats),
        stores: Arc::clone(&app.services.stores),
        sessions: Arc::clone(&app.services.sessions),
        service: background.service.clone(),
        commands: background.commands.clone(),
        admission: app.services.admission.clone(),
        clock: app.env.clock.clone(),
        ids: app.env.ids.clone(),
        extensions: Arc::clone(&app.services.extensions),
        titles: app.services.titles.get().cloned(),
        tool_folders: Arc::clone(&app.services.tool_folders),
        chat_workspaces: Arc::clone(&app.services.chat_workspaces),
        deleting_chats: Arc::clone(&app.services.deleting_chats),
        legacy_chat_work: Arc::clone(&app.services.bots.runtime.legacy_chat_work),
        providers: app.services.providers.clone(),
        skills: app.services.skills.clone(),
    };
    app.services.bots.telegram.install_chat_engine(engine);
}

struct PendingTelegramLease {
    chat_id: String,
    turn_id: String,
    lease: ChatTurnLease,
}

struct ActiveTelegramTurn {
    chat_id: String,
    model: String,
    owner: TelegramBackgroundOwner,
    text: String,
    legacy_stream: Option<LegacyChatStream>,
    generation_owner: GenerationOwner,
}

/// Shared between the Telegram service's runtime deps and the desktop turn event router.
pub(crate) struct DesktopTelegramTurnRuntime {
    engine: Mutex<Option<Arc<DesktopTelegramChatEngine>>>,
    pending_leases: Mutex<HashMap<String, PendingTelegramLease>>,
    active: Mutex<HashMap<String, ActiveTelegramTurn>>,
    legacy_chat_work: Arc<LegacyChatWorkHost>,
}

impl DesktopTelegramTurnRuntime {
    fn new(legacy_chat_work: Arc<LegacyChatWorkHost>) -> Arc<Self> {
        Arc::new(Self {
            engine: Mutex::new(None),
            pending_leases: Mutex::new(HashMap::new()),
            active: Mutex::new(HashMap::new()),
            legacy_chat_work,
        })
    }

    fn engine(&self) -> Option<Arc<DesktopTelegramChatEngine>> {
        locked(&self.engine).clone()
    }

    fn install_engine(&self, engine: DesktopTelegramChatEngine) {
        let mut slot = locked(&self.engine);
        if slot.is_none() {
            *slot = Some(Arc::new(engine));
        }
    }

    fn has_engine(&self) -> bool {
        locked(&self.engine).is_some()
    }
}

/// Desktop `ChatTurnLease` for one Telegram turn: admits the chat through the desktop's shared
/// `ChatTurnAdmission`, and releases it if the turn fails before generation registration.
struct DesktopTelegramLease {
    runtime: Arc<DesktopTelegramTurnRuntime>,
    desktop_lease: ChatTurnLease,
    owner_document_id: String,
}

impl TelegramChatTurnLease for DesktopTelegramLease {
    fn release(&self) {
        // Only a lease that never handed off to generation is still listed here.
        drop(locked(&self.runtime.pending_leases).remove(&self.owner_document_id));
        drop(self.desktop_lease.release());
    }

    fn settle_async_work(&self) {
        drop(self.desktop_lease.settle_async_work(false));
    }
}

/// Desktop `TelegramLlmClient` bridge for ordinary Telegram chats over the real desktop
/// `GenerationService`.
struct DesktopTelegramLlmClient {
    runtime: Arc<DesktopTelegramTurnRuntime>,
}

#[async_trait]
impl TelegramLlmClient for DesktopTelegramLlmClient {
    fn begin_chat_turn(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<Box<dyn TelegramChatTurnLease>> {
        let engine = self.runtime.engine()?;
        if engine.deleting_chats.is_deleting(chat_id)
            || turn_id.is_empty()
            || owner_id.is_empty()
            || engine.admission.requires_append_reconciliation(owner_id)
        {
            return None;
        }
        let generation_busy = engine.service.is_busy(chat_id);
        let lease = engine.admission.try_begin(chat_id, turn_id, owner_id, generation_busy)?;
        locked(&self.runtime.pending_leases).insert(
            owner_id.to_owned(),
            PendingTelegramLease { chat_id: chat_id.to_owned(), turn_id: turn_id.to_owned(), lease: lease.clone() },
        );
        Some(Box::new(DesktopTelegramLease {
            runtime: Arc::clone(&self.runtime),
            desktop_lease: lease,
            owner_document_id: owner_id.to_owned(),
        }))
    }

    async fn start(
        &self,
        stream_id: &str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        options: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        let Some(engine) = self.runtime.engine() else {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        };
        let owner_document_id = owner.document_id().to_owned();
        let Some(pending) = locked(&self.runtime.pending_leases).remove(&owner_document_id) else {
            return Err("The Telegram turn is no longer available.".to_owned());
        };
        if pending.chat_id != params.chat_id || pending.turn_id != options.turn_id {
            drop(pending.lease.release());
            return Err("The Telegram turn is no longer available.".to_owned());
        }
        // TS `assertScheduledGenerationProvider(params.mode, provider, providerFingerprint)`.
        if matches!(params.mode.as_deref(), Some("assistant-automation" | "assistant-unattended")) {
            let Some(provider) = engine.providers.get(&params.provider_id) else {
                drop(pending.lease.release());
                return Err("The Telegram provider is no longer available.".to_owned());
            };
            let input = ProviderBindingInput {
                id: &provider.id,
                kind: &provider.kind,
                label: &provider.label,
                base_url: provider.base_url.as_str(),
                needs_key: provider.needs_key,
                deployment: provider.deployment.as_deref(),
                is_builtin: provider.is_builtin.unwrap_or(false),
            };
            if let Err(error) = assert_scheduled_provider_fingerprint(&input, Some(&options.provider_fingerprint)) {
                drop(pending.lease.release());
                return Err(error);
            }
        }

        let chat = engine
            .chats
            .get(&params.chat_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The Telegram chat no longer exists.".to_owned())?;
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(last_index) = messages.iter().rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        else {
            drop(pending.lease.release());
            return Err("The Telegram message was not saved.".to_owned());
        };
        let visible_message_id = messages[last_index].get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if visible_message_id.is_empty() {
            drop(pending.lease.release());
            return Err("The Telegram message was not saved.".to_owned());
        }
        let history = messages[..last_index].to_vec();
        engine.sessions.record_visible_history(&params.chat_id, &history);
        bind_workspace_folder(&engine, &params.chat_id, params.workspace_id.as_deref());

        let mut content = params.user_content.clone();
        if let Some(selection) = &options.telegram_skill_invocation {
            if options.interaction_surface != "telegram"
                || params.workspace_id.as_deref() != Some(selection.workspace_id.as_str())
            {
                drop(pending.lease.release());
                return Err("The queued Telegram skill no longer matches this conversation.".to_owned());
            }
            let Some(skills) = engine.skills.as_ref() else {
                drop(pending.lease.release());
                return Err("Skills are unavailable.".to_owned());
            };
            let attachments = telegram_attachments_to_protocol(&params.attachments);
            let input = PrepareSkillInvocationForAppendInput {
                invocation_id: &selection.invocation_id,
                role: ChatRole::User,
                content: &content,
                attachments: (!attachments.is_empty()).then_some(attachments.as_slice()),
                grabbed_elements: None,
                workspace_id: &selection.workspace_id,
                user_message_id: &visible_message_id,
            };
            match prepare_skill_invocation_for_append(&input, skills.resolver().as_ref()).await {
                Ok(prepared) => content = prepared.formatted_prompt,
                Err(error) => {
                    drop(pending.lease.release());
                    return Err(error.message);
                }
            }
        }

        let mut extra = Object::new();
        if let Some(mode) = params.mode.as_deref() {
            extra.insert("mode", Value::from(mode));
        }
        extra.insert("usageSource", Value::from(options.usage_source.as_str()));
        extra.insert("interactionSurface", Value::from(options.interaction_surface.as_str()));
        extra.insert("allowMcpTools", Value::Bool(options.allow_mcp_tools));
        extra.insert("allowComputerUse", Value::Bool(options.allow_computer_use));
        extra.insert("allowSubagents", Value::Bool(options.allow_subagents));
        if let Some(bot_id) = chat.get("botId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            extra.insert("botId", Value::from(bot_id));
        }
        if let Some(audience) = options.bot_audience_id.as_deref() {
            extra.insert("botAudienceId", Value::from(audience));
        }
        let attachments = telegram_attachments_to_protocol(&params.attachments);
        let generation_owner = GenerationOwner { kind: GenerationOwnerKind::Headless, id: owner_document_id.clone() };
        let start_params = StartTurnParams {
            chat_id: params.chat_id.clone(),
            provider_id: params.provider_id.clone(),
            model: params.model.clone(),
            thinking_level: params.thinking_level.clone(),
            content: JsString::from(content.as_str()),
            attachments,
            turn_id: Some(options.turn_id.clone()),
            visible_message_id: Some(visible_message_id),
            extra,
        };

        let legacy_stream = engine.legacy_chat_work.start_stream(stream_id, &params.chat_id);
        let commands = engine.commands.clone();
        let cancel_owner = generation_owner.clone();
        let cancel_stream_id = stream_id.to_owned();
        legacy_stream.on_cancel(Arc::new(move || {
            let _ = commands.send(AgentCommand::Cancel {
                stream_id: cancel_stream_id.clone(),
                owner: cancel_owner.clone(),
                origin: CancelOrigin::UserStop,
            });
        }));
        locked(&self.runtime.active).insert(
            stream_id.to_owned(),
            ActiveTelegramTurn {
                chat_id: params.chat_id.clone(),
                model: params.model.clone(),
                owner: owner.clone(),
                text: String::new(),
                legacy_stream: Some(legacy_stream),
                generation_owner: generation_owner.clone(),
            },
        );
        engine.extensions.begin_turn(&params.chat_id, stream_id, &params.provider_id, &params.model);

        let deps = RemoteGenerationStart::new(
            engine.admission.clone(),
            pending.lease,
            engine.commands.clone(),
            generation_owner,
            start_params,
            params.chat_id.clone(),
            options.turn_id.clone(),
            owner_document_id,
        )
        .with_titles(engine.titles.clone());
        let start_info = ChatGenerationStartParams {
            chat_id: params.chat_id.clone(),
            workspace_id: params.workspace_id.clone().unwrap_or_default(),
            provider_id: params.provider_id.clone(),
            model: params.model.clone(),
        };
        let started = start_generation_and_maybe_title(&deps, stream_id, &start_info).await;
        if !started {
            let refusal = deps.take_refusal();
            let handed_off = deps.was_handed_off();
            deps.release_lease();
            if let Some(entry) = locked(&self.runtime.active).remove(stream_id)
                && let Some(stream) = entry.legacy_stream
            {
                stream.settle();
            }
            if handed_off && matches!(refusal, Some(AgentCommandError::Failed(_))) {
                persist_remote_start_failure(
                    Arc::clone(&engine.chats),
                    Arc::clone(&engine.clock),
                    &params.chat_id,
                    stream_id,
                    &params.provider_id,
                    &params.model,
                    Box::new(|error| eprintln!("aiden: Telegram turn start failed: {error}")),
                )
                .await;
            }
            return Err(match refusal {
                Some(AgentCommandError::Busy) => "The Telegram chat already has a turn in progress.".to_owned(),
                Some(AgentCommandError::Failed(message)) => message,
                Some(AgentCommandError::NotOwner) => "This reply belongs to another window.".to_owned(),
                Some(AgentCommandError::Limited(_)) | None => {
                    "The Telegram generation was cancelled before it started.".to_owned()
                }
            });
        }
        Ok(true)
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        let engine_busy = self
            .runtime
            .engine()
            .is_some_and(|engine| engine.admission.is_admitted(chat_id) || engine.service.is_busy(chat_id));
        engine_busy || self.runtime.legacy_chat_work.is_busy(chat_id)
    }

    async fn wait_for_chat_idle(&self, chat_id: &str) -> bool {
        for _ in 0..200 {
            if !self.is_chat_busy(chat_id) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        !self.is_chat_busy(chat_id)
    }

    async fn cancel_chat(&self, chat_id: &str) {
        if let Some(engine) = self.runtime.engine() {
            let targets: Vec<(String, GenerationOwner)> = locked(&self.runtime.active)
                .iter()
                .filter(|(_, turn)| turn.chat_id == chat_id)
                .map(|(stream_id, turn)| (stream_id.clone(), turn.generation_owner.clone()))
                .collect();
            for (stream_id, owner) in targets {
                let _ = engine.commands.send(AgentCommand::Cancel { stream_id, owner, origin: CancelOrigin::UserStop });
            }
        }
        drop(self.runtime.legacy_chat_work.stop_chat_work(chat_id).await);
        let _ = self.wait_for_chat_idle(chat_id).await;
    }
}

fn telegram_attachments_to_protocol(attachments: &[TelegramAttachment]) -> Vec<Attachment> {
    if attachments.is_empty() {
        return Vec::new();
    }
    serde_json::to_value(attachments)
        .ok()
        .and_then(serde_to_aiden)
        .and_then(|value| aiden_json::from_value_ref::<Vec<Attachment>>(&value).ok())
        .unwrap_or_default()
}

/// Binds the Telegram turn's workspace folder for tools, like the desktop's ordinary send
/// (`finish_post_append_start`) and the Remote turn's `prepare`.
fn bind_workspace_folder(engine: &DesktopTelegramChatEngine, chat_id: &str, workspace_id: Option<&str>) {
    let folder = workspace_id.filter(|id| !id.is_empty()).and_then(|id| {
        let local = engine.stores.local.load().ok()?;
        let workspaces = local.get("workspaces").and_then(Value::as_array)?;
        let workspace = workspaces.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id))?;
        if workspace.get("noWorkspace").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let folder = workspace.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty())?;
        Some((id.to_owned(), PathBuf::from(folder)))
    });
    let mut folders = locked(&engine.tool_folders);
    let mut workspaces = locked(&engine.chat_workspaces);
    match folder {
        Some((id, path)) => {
            folders.insert(chat_id.to_owned(), path.clone());
            workspaces.insert(chat_id.to_owned(), (id, path));
        }
        None => {
            folders.remove(chat_id);
            workspaces.remove(chat_id);
        }
    }
}

fn serde_value_to_serde_json(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

/// Desktop `TelegramChatStore` over `aiden_chats::ChatStore`.
struct DesktopTelegramChatStore {
    chats: Arc<ChatStore>,
    clock: Arc<dyn Clock>,
    ui: UiSender,
}

#[async_trait]
impl TelegramChatStore for DesktopTelegramChatStore {
    async fn create(&self, input: CreateTelegramChatInput) -> Result<TelegramChatRecord, String> {
        let created = self
            .chats
            .create(aiden_chats::NewChat {
                id: Some(input.id.clone()),
                title: Some(input.title),
                workspace_id: input.workspace_id,
                bot_id: input.bot_id,
                provider_id: input.provider_id,
                model: input.model,
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;
        let _ = self.ui.try_send(UiEvent::App(AppEvent::ChatTitleChanged { chat_id: input.id }));
        Ok(chat_obj_to_record(&created))
    }

    async fn get(&self, chat_id: &str) -> Result<Option<TelegramChatRecord>, String> {
        let Some(obj) = self.chats.get(chat_id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        Ok(Some(chat_obj_to_record(&obj)))
    }

    async fn append_message(
        &self,
        chat_id: &str,
        role: &str,
        content: &str,
        attachments: &[TelegramAttachment],
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<TelegramChatRecord, String> {
        let mut message = Object::new();
        message.insert("role", Value::from(role));
        message.insert("content", Value::from(content));
        message.insert("createdAt", Value::from(self.clock.now_ms() as f64));
        if !attachments.is_empty()
            && let Some(value) = serde_json::to_value(attachments).ok().and_then(serde_to_aiden)
        {
            message.insert("attachments", value);
        }
        let updated = self
            .chats
            .append_message(
                chat_id,
                &Value::Object(message),
                aiden_chats::AppendMeta {
                    provider_id: provider_id.map(str::to_owned),
                    model: model.map(str::to_owned),
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;
        // The open window re-reads the chat list and transcript when a Telegram turn writes.
        let _ = self
            .ui
            .try_send(UiEvent::App(AppEvent::RemoteChatChanged { chat_id: chat_id.to_owned(), stream_id: None }));
        Ok(chat_obj_to_record(&updated))
    }
}

fn chat_obj_to_record(obj: &Object) -> TelegramChatRecord {
    TelegramChatRecord {
        id: obj.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        title: obj.get("title").and_then(Value::as_str).unwrap_or_default().to_owned(),
        workspace_id: obj.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
        bot_id: obj.get("botId").and_then(Value::as_str).map(str::to_owned),
        provider_id: obj.get("providerId").and_then(Value::as_str).map(str::to_owned),
        model: obj.get("model").and_then(Value::as_str).map(str::to_owned),
        updated_at: obj.get("updatedAt").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|n| n as i64))).unwrap_or(0),
    }
}

/// Desktop `ContextLifecyclePort`: manual `/compact` over the desktop's real compaction
/// coordinator and Pi journal (`telegram-session.ts`'s shared lifecycle result).
struct DesktopTelegramContextLifecycle {
    turn_runtime: Arc<DesktopTelegramTurnRuntime>,
    compactions: Mutex<HashMap<String, CancelSignal>>,
}

impl DesktopTelegramContextLifecycle {
    async fn run_compaction(
        &self,
        engine: &Arc<DesktopTelegramChatEngine>,
        chat_id: &str,
        signal: &CancelSignal,
    ) -> CompactChatResult {
        let chat = match engine.chats.get(chat_id) {
            Ok(Some(chat)) => chat,
            Ok(None) | Err(_) => return failed(CompactChatFailureReason::Archived),
        };
        // A chat another feature owns (a Design project's hidden chat) is unavailable to
        // operator compaction, matching `chatSurface(chat) === "feature"`.
        if chat.get("owner").is_some() {
            return failed(CompactChatFailureReason::Archived);
        }
        let Some(provider_id) =
            chat.get("providerId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned)
        else {
            return failed(CompactChatFailureReason::ContextMetadataInvalid);
        };
        let Some(model_id) = chat.get("model").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned)
        else {
            return failed(CompactChatFailureReason::ContextMetadataInvalid);
        };
        let Some((model, _)) = ModelCatalog::resolve(&engine.providers, &provider_id, &model_id) else {
            return failed(CompactChatFailureReason::ProviderUnavailable);
        };
        if model.provider != provider_id || model.id != model_id {
            return failed(CompactChatFailureReason::ContextMetadataInvalid);
        }
        let history = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        engine.sessions.record_visible_history(chat_id, &history);
        let Ok(session) = engine.sessions.open(chat_id) else {
            return failed(CompactChatFailureReason::CompactionFailed);
        };
        let pi_model = aiden_chat_orchestration::generation::pi_turn::model_ref(&model);
        if aiden_chat_orchestration::generation::pi_turn::sync_saved_chat(
            session.as_ref(),
            engine.chats.as_ref(),
            chat_id,
            &pi_model,
        )
        .await
        .is_err()
        {
            return failed(CompactChatFailureReason::CompactionFailed);
        }
        let thinking_level = chat.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned);
        let coordinator = match Coordinator::new(CoordinatorOptions {
            session: Arc::clone(&session),
            runtime: engine.service.runtime_port(),
            model: model.clone(),
            thinking_level,
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: Arc::clone(&engine.clock),
            ids: Arc::clone(&engine.ids),
            on_event: None,
        }) {
            Ok(coordinator) => coordinator.with_signal(signal.clone()),
            Err(_) => return failed(CompactChatFailureReason::ContextMetadataInvalid),
        };
        if signal.is_cancelled() {
            return failed(CompactChatFailureReason::Cancelled);
        }
        let check = match coordinator.compact_now(None).await {
            Ok(check) => check,
            Err(_) => return failed(CompactChatFailureReason::CompactionFailed),
        };
        if signal.is_cancelled() {
            return failed(CompactChatFailureReason::Cancelled);
        }
        if check.error_message.is_some() {
            return failed(CompactChatFailureReason::CompactionFailed);
        }
        if !check.compacted {
            return failed(CompactChatFailureReason::AlreadyCompact);
        }
        let tokens_before = session
            .branch()
            .await
            .ok()
            .and_then(|branch| {
                branch.iter().rev().find_map(|entry| match &entry.kind {
                    EntryKind::Compaction { tokens_before, .. } => Some(tokens_before.round().max(0.0) as u64),
                    _ => None,
                })
            })
            .unwrap_or(0);
        let estimated_tokens_after = check
            .messages
            .as_ref()
            .map(|messages| aiden_compaction::transcript_estimate_tokens(&model, messages).round().max(0.0) as u64)
            .unwrap_or(0);
        CompactChatResult::Compacted { tokens_before, estimated_tokens_after }
    }
}

#[async_trait]
impl ContextLifecyclePort for DesktopTelegramContextLifecycle {
    async fn compact_chat(&self, chat_id: &str, _profile: &str) -> CompactChatResult {
        let Some(engine) = self.turn_runtime.engine() else {
            return failed(CompactChatFailureReason::CompactionFailed);
        };
        let service_busy = engine.service.is_busy(chat_id);
        if engine.admission.is_admitted(chat_id) || service_busy {
            return failed(CompactChatFailureReason::Busy);
        }
        let turn_id = format!("context-compaction:{}", engine.ids.uuid());
        let owner_id = format!("telegram-compaction:{chat_id}");
        let Some(lease) = engine.admission.try_begin(chat_id, &turn_id, &owner_id, service_busy) else {
            return failed(CompactChatFailureReason::Busy);
        };
        drop(lease.settle_async_work(false));
        let signal = CancelSignal::new();
        locked(&self.compactions).insert(chat_id.to_owned(), signal.clone());
        let outcome = self.run_compaction(&engine, chat_id, &signal).await;
        drop(locked(&self.compactions).remove(chat_id));
        drop(lease.release());
        outcome
    }

    async fn cancel_chat(&self, chat_id: &str, _profile: &str) {
        if let Some(signal) = locked(&self.compactions).remove(chat_id) {
            signal.cancel();
        }
    }
}

struct DesktopTelegramBotSessionPort {
    sessions: BotSessionService,
}

#[async_trait]
impl BotSessionPort for DesktopTelegramBotSessionPort {
    async fn send(
        &self,
        bot_id: &str,
        message: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        let mut input = BotSendInput::new(message.text);
        input.request_id = Some(message.request_id);
        input.when_busy = message.when_busy.map(|mode| {
            match mode {
                BotWhenBusy::Steer => "steer",
                BotWhenBusy::FollowUp => "followUp",
            }
            .to_owned()
        });
        input.attachments = message
            .attachments
            .into_iter()
            .map(|image| BotInputAttachment { mime_type: image.mime_type, data: image.data })
            .collect();
        let sent = self.sessions.try_send(bot_id, input).await.map_err(|failure| match failure.reason {
            Some(BotSessionErrorReason::PausedByPerson) => BotSessionSendError::PausedByPerson,
            Some(BotSessionErrorReason::SpendingLimit) => BotSessionSendError::SpendingLimit(failure.message),
            Some(reason) => {
                BotSessionSendError::Session { reason: reason.as_str().to_owned(), message: failure.message }
            }
            None => BotSessionSendError::Other(failure.message),
        })?;
        Ok(BotSessionSendResult { submission_id: sent.submission_id, deduped: sent.deduped })
    }

    async fn await_reply(
        &self,
        bot_id: &str,
        submission_id: &str,
        cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        let outcome = tokio::select! {
            outcome = self.sessions.reply_outcome(bot_id, submission_id, BotSignal::new()) => outcome?,
            // The turn goes on; only this wait ends.
            () = cancel.cancelled() => return Ok(BotReplyOutcome::Interrupted { settled: false }),
        };
        Ok(match outcome {
            SessionReplyOutcome::Completed { text } => BotReplyOutcome::Completed { text },
            SessionReplyOutcome::Failed { error, .. } => BotReplyOutcome::Failed { error },
            SessionReplyOutcome::Interrupted { settled } => BotReplyOutcome::Interrupted { settled },
        })
    }
}

fn map_durable_state(state: BotSessionState) -> DurableBotSessionState {
    match state {
        BotSessionState::Running { submission_id } => {
            DurableBotSessionState { kind: BotSessionStateKind::Running, active_submission_id: Some(submission_id) }
        }
        BotSessionState::Interrupted { .. } => {
            DurableBotSessionState { kind: BotSessionStateKind::Interrupted, active_submission_id: None }
        }
        BotSessionState::Paused { .. } => {
            DurableBotSessionState { kind: BotSessionStateKind::Paused, active_submission_id: None }
        }
        BotSessionState::NeedsModel | BotSessionState::ModelError { .. } | BotSessionState::Idle => {
            DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None }
        }
    }
}

/// The managed homes a Bot's Telegram attachments are kept in.
struct BotAttachmentHomes(Arc<aiden_bots::managed_workspace::BotManagedWorkspaceCore>);

impl BotInboundAttachmentHomePorts for BotAttachmentHomes {
    fn resolve_managed_workspace(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, String> {
        self.0.resolve(bot_id).map_err(|e| e.to_string())
    }

    fn revalidate_managed_workspace(
        &self,
        expected: &BotManagedWorkspaceResolution,
    ) -> Result<BotManagedWorkspaceResolution, String> {
        self.0.revalidate(expected).map_err(|e| e.to_string())
    }

    fn canonicalize(&self, candidate: &str) -> Result<String, String> {
        let canonical = std::fs::canonicalize(candidate).map_err(|e| e.to_string())?;
        Ok(canonical.to_string_lossy().into_owned())
    }
}

/// Keeps one Telegram file in its Bot's own home. The Bot can write there itself, so the folders are
/// opened without following links: a planted link can never send the file elsewhere.
fn store_bot_attachment(
    homes: &BotAttachmentHomes,
    bot_id: &str,
    workspace_id: Option<&str>,
    profile: &str,
    leaf: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let home = resolve_bot_inbound_attachment_home(Some(bot_id), workspace_id, homes)
        .map_err(|e| e.to_string())?
        .ok_or("This Bot attachment is missing its managed home workspace.")?;
    let lease = BotInboxHomeLease {
        home_path: Path::new(&home.home_path),
        device: &home.identity.0,
        inode: &home.identity.1,
        revalidate_before_effect: &|| home.revalidate_before_effect(homes).map_err(|e| e.to_string()),
    };
    let stored = write_bot_inbound_attachment(&lease, profile, leaf, bytes, None, None)?;
    Ok(stored.to_string_lossy().into_owned())
}

struct DesktopTelegramBotDeps {
    binding_store: Arc<dyn TelegramBotBindingStorePort>,
    session_port: Arc<dyn BotSessionPort>,
    sessions: BotSessionService,
    profile_dir: PathBuf,
    runtime: Arc<DesktopBotRuntime>,
    bots_supported: bool,
}

#[async_trait]
impl TelegramServiceBotDeps for DesktopTelegramBotDeps {
    fn binding_store(&self) -> Arc<dyn TelegramBotBindingStorePort> {
        Arc::clone(&self.binding_store)
    }

    fn bot_session_port(&self) -> Arc<dyn BotSessionPort> {
        Arc::clone(&self.session_port)
    }

    async fn bot_session_state(&self, bot_id: &str) -> Result<DurableBotSessionState, String> {
        let state = self.sessions.state(bot_id).await?;
        Ok(map_durable_state(state))
    }

    async fn bot_session_stop(
        &self,
        bot_id: &str,
        expected_submission_id: Option<&str>,
    ) -> Result<DurableBotSessionState, String> {
        self.sessions.stop_with_options::<fn()>(bot_id, expected_submission_id, None).await?;
        let state = self.sessions.state(bot_id).await?;
        Ok(map_durable_state(state))
    }

    async fn get_bot(&self, bot_id: &str) -> Result<Option<TelegramBotInfo>, String> {
        let found = self.runtime.bot_store.get(bot_id).map_err(|e| e.to_string())?;
        Ok(found.map(|b| TelegramBotInfo { id: b.id, name: b.name, created_at: b.created_at }))
    }

    async fn is_bot_deletion_pending(&self, bot_id: &str) -> Result<bool, String> {
        bot_session_deletion_pending(&self.profile_dir, bot_id)
    }

    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String> {
        let res = self.runtime.managed_workspace.resolve(bot_id).map_err(|e| e.to_string())?;
        Ok(ValidatedManagedWorkspace { bot_id: res.bot_id, workspace_id: res.workspace_id })
    }

    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String> {
        let policy = self.runtime.capability_store.get_chat_policy(chat_id).map_err(|e| e.to_string())?;
        Ok(ValidatedChatAccess { bot_id: policy.bot_id, chat_id: policy.chat_id })
    }

    async fn revoke_notice_audience(&self, audience_id: &str) -> Result<(), String> {
        let store = Arc::clone(&self.runtime.capability_store);
        revoke_telegram_bot_notice_if_supported(self.bots_supported, audience_id, |audience_id| {
            let store = Arc::clone(&store);
            let audience_id = audience_id.to_owned();
            async move { store.revoke_notice_audience(&audience_id).map(|_| ()).map_err(|e| e.to_string()) }
        })
        .await
    }

    async fn preflight_bot_turn_authority(&self, input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        let authority = Arc::clone(&self.runtime.authority);
        tokio::task::spawn_blocking(move || {
            let admitted = authority.admit(&input.audience_id, &input.bot_id, &input.chat_id).map_err(|e| e.message)?;
            admitted.release();
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn write_bot_inbound_attachment(
        &self,
        bot_id: &str,
        workspace_id: Option<&str>,
        profile: &str,
        leaf: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        let homes = BotAttachmentHomes(Arc::clone(&self.runtime.managed_workspace));
        let (bot_id, profile, leaf) = (bot_id.to_owned(), profile.to_owned(), leaf.to_owned());
        let (workspace_id, bytes) = (workspace_id.map(str::to_owned), bytes.to_vec());
        tokio::task::spawn_blocking(move || {
            store_bot_attachment(&homes, &bot_id, workspace_id.as_deref(), &profile, &leaf, &bytes)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

struct DesktopTelegramRuntimeDeps {
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    stores: Arc<PortableConfigStores>,
    keys: Arc<ProviderKeyStore>,
    providers: ProviderBook,
    chat_store: DesktopTelegramChatStore,
    llm_client: DesktopTelegramLlmClient,
    lifecycle: Arc<dyn ContextLifecyclePort>,
    bot_deps: Option<Arc<dyn TelegramServiceBotDeps>>,
    turn_runtime: Arc<DesktopTelegramTurnRuntime>,
    api_base_url: Arc<Mutex<Option<String>>>,
    ui: UiSender,
}

fn serde_to_aiden(val: serde_json::Value) -> Option<Value> {
    let text = serde_json::to_string(&val).ok()?;
    aiden_json::parse(&text).ok()
}

#[async_trait]
impl TelegramServiceRuntimeDeps for DesktopTelegramRuntimeDeps {
    fn user_data_dir(&self) -> PathBuf {
        self.user_data.clone()
    }

    fn api_base_url(&self) -> Option<String> {
        locked(&self.api_base_url).clone()
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn bot_deps(&self) -> Option<Arc<dyn TelegramServiceBotDeps>> {
        self.bot_deps.clone()
    }

    async fn get_settings(&self) -> Result<TelegramServiceSettings, String> {
        let raw = self.stores.settings.load().map_err(|e| e.to_string())?;
        let settings = raw.get("settings").unwrap_or(&raw);
        let text = aiden_json::to_string(settings);
        let telegram: TelegramAppSettings = serde_json::from_str(&text).unwrap_or_default();
        Ok(TelegramServiceSettings {
            telegram,
            gemini_usage_scope: settings.get("geminiUsageScope").and_then(Value::as_str).map(str::to_owned),
            hidden_models_by_provider: settings.get("hiddenModelsByProvider").cloned(),
        })
    }

    async fn set_settings(&self, patch: TelegramConfigStorePatch) -> Result<TelegramServiceSettings, String> {
        let mut obj = Object::new();
        if let PatchField::Set(v) = patch.telegram_enabled {
            obj.insert("telegramEnabled", Value::from(v));
        }
        if let PatchField::Set(v) = patch.telegram_allowed_user_id {
            obj.insert("telegramAllowedUserId", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_provider_id {
            obj.insert("telegramProviderId", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_model {
            obj.insert("telegramModel", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_thinking_level {
            obj.insert("telegramThinkingLevel", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_draft_previews {
            obj.insert("telegramDraftPreviews", Value::from(v));
        }
        if let PatchField::Set(v) = patch.telegram_activity
            && let Ok(raw) = serde_json::to_value(v)
            && let Some(val) = serde_to_aiden(raw)
        {
            obj.insert("telegramActivity", val);
        }
        if let PatchField::Set(v) = patch.telegram_rendering
            && let Ok(raw) = serde_json::to_value(v)
            && let Some(val) = serde_to_aiden(raw)
        {
            obj.insert("telegramRendering", val);
        }
        if let PatchField::Set(v) = patch.telegram_voice_mode
            && let Ok(raw) = serde_json::to_value(v)
            && let Some(val) = serde_to_aiden(raw)
        {
            obj.insert("telegramVoiceMode", val);
        }
        if let PatchField::Set(v) = patch.telegram_workspace_id {
            obj.insert("telegramWorkspaceId", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_threaded_mode {
            obj.insert("telegramThreadedMode", Value::from(v));
        }
        if let PatchField::Set(v) = patch.telegram_active_profile {
            obj.insert("telegramActiveProfile", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.telegram_profiles
            && let Ok(raw) = serde_json::to_value(v)
            && let Some(val) = serde_to_aiden(raw)
        {
            obj.insert("telegramProfiles", val);
        }
        if let PatchField::Set(v) = patch.last_provider_id {
            obj.insert("lastProviderId", v.map(Value::from).unwrap_or(Value::Null));
        }
        if let PatchField::Set(v) = patch.last_model {
            obj.insert("lastModel", v.map(Value::from).unwrap_or(Value::Null));
        }
        self.stores.patch_settings(obj).map_err(|e| e.to_string())?;
        self.ui.wake();
        self.get_settings().await
    }

    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceRef>, String> {
        let workspaces = self.stores.list_workspaces().map_err(|e| e.to_string())?;
        Ok(workspaces
            .iter()
            .filter_map(workspace_ref_from_value)
            .filter(|workspace| workspace.folder_path.is_some())
            .collect())
    }

    async fn get_workspace(&self, workspace_id: &str) -> Result<Option<TelegramWorkspaceRef>, String> {
        let workspace = self.stores.get_workspace(workspace_id).map_err(|e| e.to_string())?;
        Ok(workspace.as_ref().map(|value| TelegramWorkspaceRef {
            id: value.get("id").and_then(Value::as_str).unwrap_or(workspace_id).to_owned(),
            name: value.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned(),
            folder_path: value
                .get("folderPath")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(str::to_owned),
        }))
    }

    async fn get_secret(&self, key: &str) -> Result<Option<String>, String> {
        self.keys.get_key_strict(key).map(|opt| opt.map(|s| s.to_string())).map_err(|e| e.to_string())
    }

    async fn has_secret(&self, key: &str) -> Result<bool, String> {
        Ok(self.get_secret(key).await?.is_some())
    }

    async fn set_secret(&self, key: &str, value: &str) -> Result<(), String> {
        self.keys.set_internal_key(key, value, 512).map_err(|e| e.to_string())
    }

    async fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.keys.delete_key(key).map_err(|e| e.to_string())
    }

    async fn list_providers(&self) -> Result<Vec<TelegramServiceProvider>, String> {
        Ok(self
            .providers
            .all()
            .into_iter()
            .map(|p| TelegramServiceProvider {
                id: p.id,
                kind: p.kind,
                label: p.label,
                base_url: Some(p.base_url),
                models: p.models,
                model_metadata: BTreeMap::new(),
                default_model: p.default_model,
                needs_key: p.needs_key,
                has_key: p.has_key,
                deployment: p.deployment,
                is_builtin: p.is_builtin.unwrap_or(false),
            })
            .collect())
    }

    async fn get_provider(&self, provider_id: &str) -> Result<Option<TelegramServiceProvider>, String> {
        Ok(self.list_providers().await?.into_iter().find(|p| p.id == provider_id))
    }

    fn llm_client(&self) -> &dyn TelegramLlmClient {
        &self.llm_client
    }

    fn chat_store(&self) -> &dyn TelegramChatStore {
        &self.chat_store
    }

    fn context_lifecycle(&self) -> Arc<dyn ContextLifecyclePort> {
        Arc::clone(&self.lifecycle)
    }

    fn broadcast_chat_metadata(&self, chat: &TelegramChatRecord) {
        let _ = self.ui.try_send(UiEvent::App(AppEvent::ChatTitleChanged { chat_id: chat.id.clone() }));
    }

    fn broadcast_chats_changed(&self) {
        self.ui.wake();
    }

    async fn stop_chat_work(&self, chat_id: &str) -> Result<bool, String> {
        self.turn_runtime.legacy_chat_work.stop_chat_work(chat_id).await
    }

    async fn admit_run_input(&self, request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        let Some(engine) = self.turn_runtime.engine() else {
            return Ok(TelegramRunInputResult {
                admitted: false,
                committed: false,
                reason: Some("run_not_active".to_owned()),
            });
        };
        let mode = match request.mode.as_str() {
            "queue" | "follow-up" | "followUp" => ChatRunInputMode::Queue,
            _ => ChatRunInputMode::Steer,
        };
        let mut admission = ChatRunInputAdmissionRequest::new(request.stream_id, mode, request.text);
        admission.chat_id = request.chat_id.clone();
        admission.owner_document_id = Some(request.owner_document_id);
        let result = engine.service.admit_run_input(admission).await.map_err(|e| e.to_string())?;
        if result.committed
            && let Some(chat_id) = request.chat_id
        {
            let _ = self.ui.try_send(UiEvent::App(AppEvent::RemoteChatChanged { chat_id, stream_id: None }));
        }
        let reason = result.reason.map(|reason| match reason {
            RunInputRejectionReason::Capacity => "capacity",
            RunInputRejectionReason::Cancelled => "cancelled",
            RunInputRejectionReason::RunNotActive => "run_not_active",
            RunInputRejectionReason::Invalid => "invalid",
        });
        Ok(TelegramRunInputResult {
            admitted: result.admitted,
            committed: result.committed,
            reason: reason.map(str::to_owned),
        })
    }
}

fn workspace_ref_from_value(value: &Value) -> Option<TelegramWorkspaceRef> {
    let id = value.get("id").and_then(Value::as_str)?.to_owned();
    let name = value.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned();
    let folder_path =
        value.get("folderPath").and_then(Value::as_str).filter(|path| !path.is_empty()).map(str::to_owned);
    Some(TelegramWorkspaceRef { id, name, folder_path })
}

struct BindingStoreNarrowingAdapter(Arc<dyn TelegramBotBindingStorePort>);

#[async_trait]
impl TelegramBotBindingNarrowingPort for BindingStoreNarrowingAdapter {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        self.0.unbind(bot_id).await
    }

    async fn unbind_profile(&self, profile: &str) -> Result<usize, String> {
        self.0.unbind_profile(profile).await
    }
}

struct DesktopTelegramReconcileDeps {
    runtime: Arc<DesktopBotRuntime>,
    binding_store: Arc<dyn TelegramBotBindingStorePort>,
    authority: TelegramBotBindingAuthorityNarrower,
}

fn reconciled_chat_from_obj(chat_id: &str, obj: &Object) -> ReconciledBackingChat {
    ReconciledBackingChat {
        id: obj.get("id").and_then(Value::as_str).unwrap_or(chat_id).to_owned(),
        workspace_id: obj.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        bot_id: obj.get("botId").and_then(Value::as_str).map(str::to_owned),
    }
}

struct DesktopTelegramMutationOps {
    runtime: Arc<DesktopBotRuntime>,
    bot_id: String,
    workspace_id: String,
    _guard: Mutex<Option<tokio::sync::OwnedMutexGuard<()>>>,
}

#[async_trait]
impl TelegramBotBindingReconciliationDeps for DesktopTelegramReconcileDeps {
    async fn list_bindings(&self) -> Result<Vec<TelegramBotBinding>, String> {
        self.binding_store.list(true).await
    }

    async fn disable_binding(&self, bot_id: &str) -> Result<(), String> {
        self.authority.disable_bot(bot_id).await.map(|_| ())
    }

    async fn with_bot_mutation(&self, bot_id: &str) -> Result<Box<dyn TelegramBotMutationOps>, String> {
        let guard = self.runtime.async_mutation_gate.enter(bot_id).await;
        let managed = self.runtime.managed_workspace.resolve(bot_id).map_err(|e| e.to_string())?;
        Ok(Box::new(DesktopTelegramMutationOps {
            runtime: Arc::clone(&self.runtime),
            bot_id: bot_id.to_owned(),
            workspace_id: managed.workspace_id,
            _guard: Mutex::new(Some(guard)),
        }))
    }

    async fn get_chat(&self, chat_id: &str) -> Result<Option<ReconciledBackingChat>, String> {
        let Some(chat) = self.runtime.chats.get(chat_id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        Ok(Some(reconciled_chat_from_obj(chat_id, &chat)))
    }

    async fn get_chat_access_bot_id(&self, chat_id: &str) -> Result<String, String> {
        let policy = self.runtime.capability_store.get_chat_policy(chat_id).map_err(|e| e.to_string())?;
        Ok(policy.bot_id)
    }
}

#[async_trait]
impl TelegramBotMutationOps for DesktopTelegramMutationOps {
    fn managed_workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn create_chat(&self, audience_id: &str, chat_id: &str) -> Result<ReconciledBackingChat, String> {
        let runtime = Arc::clone(&self.runtime);
        let bot_id = self.bot_id.clone();
        let audience_id = audience_id.to_owned();
        let chat_id = chat_id.to_owned();
        let chat = tokio::task::spawn_blocking(move || {
            runtime
                .app_service
                .create_chat(&CreateBotChatInput {
                    audience_id,
                    bot_id,
                    provider_id: None,
                    model: None,
                    chat_id: Some(chat_id),
                    assert_current: None,
                })
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(ReconciledBackingChat {
            id: chat.id,
            workspace_id: chat.workspace_id.unwrap_or_default(),
            bot_id: chat.bot_id,
        })
    }
}

/// Desktop Telegram service bundle owned by [`crate::bots::DesktopBots`].
pub struct DesktopTelegram {
    pub service: Arc<TelegramService>,
    pub async_mutation_gate: Arc<AsyncBotMutationGate>,
    cached_status: Mutex<Option<TelegramSettingsStatus>>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    ui: UiSender,
    turn_runtime: Arc<DesktopTelegramTurnRuntime>,
    binding_store: Arc<dyn TelegramBotBindingStorePort>,
    bot_runtime: Option<Arc<DesktopBotRuntime>>,
    _direct_runtime_guard: Mutex<Option<TelegramDirectRuntimeGuard>>,
    telegram_agent_tools: Vec<Arc<dyn TelegramAgentTool>>,
}

/// One direct Telegram tool as a chat turn runs it.
struct TelegramTurnTool {
    tool: Arc<dyn TelegramAgentTool>,
    parameters: Value,
}

#[async_trait]
impl AgentTool for TelegramTurnTool {
    fn name(&self) -> &str {
        self.tool.name()
    }

    fn label(&self) -> &str {
        self.tool.label()
    }

    fn description(&self) -> &str {
        self.tool.description()
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if signal.is_cancelled() {
            return Err(ToolFailure("This operation was aborted".to_owned()));
        }
        let result = self
            .tool
            .execute(tool_call_id, serde_json::Value::from(&Value::Object(arguments)))
            .await
            .map_err(ToolFailure)?;
        Ok(AgentToolResult { details: Some(result.value.into()), ..AgentToolResult::text(result.text) })
    }
}

/// Lets a queued Telegram message check that its Bot is still the one that wrote it.
struct TelegramPublication(Arc<dyn BotDeliveryPublication>);

#[async_trait]
impl OutboxPublicationFence for TelegramPublication {
    async fn assert_current(&self) -> Result<(), String> {
        let publication = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || publication.assert_current()).await.map_err(|error| error.to_string())?
    }
}

/// What the Bot delivery funnel sends to Telegram: only ever the Bot's own bound chat.
fn bot_delivery_request(input: &BotDeliveryInput) -> DeliverBotRoutineResultInput {
    DeliverBotRoutineResultInput {
        bot_id: input.bot_id.clone(),
        request_id: input
            .request_id
            .clone()
            .unwrap_or_else(|| format!("{BOT_DELIVERY_REQUEST_PREFIX}{}", input.dedupe_key)),
        routine_name: input.title.clone(),
        // A failure keeps its detail on this computer and in the run record.
        text: if input.status == "failed" { BOT_ROUTINE_FAILED_PREVIEW.to_owned() } else { input.body.clone() },
        bot_incarnation: input.publication.as_ref().and_then(|p| p.incarnation().map(str::to_owned)),
        publication: input
            .publication
            .as_ref()
            .map(|p| Arc::new(TelegramPublication(Arc::clone(p))) as Arc<dyn OutboxPublicationFence>),
    }
}

fn bot_delivery_sender(service: &Arc<TelegramService>) -> DesktopTelegramSender {
    let service = Arc::downgrade(service);
    Arc::new(move |input| {
        let Some(service) = service.upgrade() else { return Err("Telegram is not running.".to_owned()) };
        let request = bot_delivery_request(input);
        super::peers::run_sync(async move { service.deliver_bot_routine_result(request).await })
    })
}

impl DesktopTelegram {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        user_data: &Path,
        clock: Arc<dyn Clock>,
        stores: Arc<PortableConfigStores>,
        keys: Arc<ProviderKeyStore>,
        providers: ProviderBook,
        chats: Arc<ChatStore>,
        runtime: &Arc<DesktopBotRuntime>,
        bots_supported: bool,
        ui: UiSender,
    ) -> Arc<Self> {
        let binding_store: Arc<dyn TelegramBotBindingStorePort> = if bots_supported {
            Arc::new(TelegramBotBindingStore::new(aiden_telegram::binding_store::TelegramBotBindingStoreOptions {
                root: user_data.to_path_buf(),
                now: None,
                authority: None,
                transition_hooks: None,
                create_backing_chat_id: None,
            }))
        } else {
            Arc::new(UnavailableTelegramBotBindingStore)
        };
        let turn_runtime = DesktopTelegramTurnRuntime::new(Arc::clone(&runtime.legacy_chat_work));
        let lifecycle = Arc::new(DesktopTelegramContextLifecycle {
            turn_runtime: Arc::clone(&turn_runtime),
            compactions: Mutex::new(HashMap::new()),
        });
        let bot_deps: Option<Arc<dyn TelegramServiceBotDeps>> = if bots_supported {
            let sessions = runtime.sessions.clone();
            let session_port: Arc<dyn BotSessionPort> =
                Arc::new(DesktopTelegramBotSessionPort { sessions: sessions.clone() });
            Some(Arc::new(DesktopTelegramBotDeps {
                binding_store: Arc::clone(&binding_store),
                session_port,
                sessions,
                profile_dir: user_data.to_path_buf(),
                runtime: Arc::clone(runtime),
                bots_supported,
            }))
        } else {
            None
        };
        let api_base_url = Arc::new(Mutex::new(None));
        let deps = Arc::new(DesktopTelegramRuntimeDeps {
            user_data: user_data.to_path_buf(),
            clock: Arc::clone(&clock),
            stores,
            keys,
            providers,
            chat_store: DesktopTelegramChatStore {
                chats: Arc::clone(&chats),
                clock: Arc::clone(&clock),
                ui: ui.clone(),
            },
            llm_client: DesktopTelegramLlmClient { runtime: Arc::clone(&turn_runtime) },
            lifecycle: Arc::clone(&lifecycle) as Arc<dyn ContextLifecyclePort>,
            bot_deps,
            turn_runtime: Arc::clone(&turn_runtime),
            api_base_url: Arc::clone(&api_base_url),
            ui: ui.clone(),
        });
        let service = TelegramService::new(deps);
        let direct_runtime: Arc<dyn TelegramDirectRuntime> = service.clone();
        let direct_runtime_guard = register_telegram_direct_runtime(direct_runtime);
        let async_mutation_gate = Arc::clone(&runtime.async_mutation_gate);
        let bindings_for_delete = Arc::clone(&binding_store);
        runtime.set_chat_deletion_guard(Arc::new(move |bot_id, chat_id| {
            let bindings = Arc::clone(&bindings_for_delete);
            super::peers::run_sync(assert_telegram_backing_chat_may_be_deleted(bot_id, chat_id, |id| {
                let id = id.to_owned();
                async move { bindings.get(&id, false).await }
            }))
        }));
        let bot_runtime = bots_supported.then(|| Arc::clone(runtime));
        if bots_supported {
            runtime.services.set_telegram_sender(Some(bot_delivery_sender(&service)));
        }
        Arc::new(Self {
            service,
            async_mutation_gate,
            cached_status: Mutex::new(None),
            runtime: Mutex::new(None),
            ui,
            turn_runtime,
            binding_store,
            bot_runtime,
            _direct_runtime_guard: Mutex::new(Some(direct_runtime_guard)),
            telegram_agent_tools: build_telegram_agent_tools(),
        })
    }

    pub fn attach_runtime(self: &Arc<Self>, handle: tokio::runtime::Handle) {
        *locked(&self.runtime) = Some(handle.clone());
        let Some(runtime) = self.bot_runtime.clone() else { return };
        let this = Arc::clone(self);
        handle.spawn(async move {
            // Startup binding reconciliation runs once the Bot application service is operational
            // (TS `initializeBotApplicationService` -> `reconcileTelegramBotBindings`).
            let init_runtime = Arc::clone(&runtime);
            let initialized =
                tokio::task::spawn_blocking(move || init_runtime.app_service.initialize().map_err(|e| e.to_string()))
                    .await;
            if !matches!(initialized, Ok(Ok(()))) {
                return;
            }
            if let Err(error) = this.reconcile_bot_bindings().await {
                eprintln!("aiden: Telegram Bot binding reconciliation failed: {error}");
            }
        });
    }

    pub(crate) fn has_chat_engine(&self) -> bool {
        self.turn_runtime.has_engine()
    }

    fn install_chat_engine(&self, engine: DesktopTelegramChatEngine) {
        self.turn_runtime.install_engine(engine);
    }

    /// The four direct Telegram tools, built once over the desktop's registered direct runtime.
    pub fn telegram_agent_tools(&self) -> &[Arc<dyn TelegramAgentTool>] {
        &self.telegram_agent_tools
    }

    /// Those tools as an ordinary Telegram turn's model calls them.
    pub fn turn_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.telegram_agent_tools
            .iter()
            .map(|tool| {
                let parameters = tool.parameters_schema();
                Arc::new(TelegramTurnTool { tool: Arc::clone(tool), parameters: parameters.into() })
                    as Arc<dyn AgentTool>
            })
            .collect()
    }

    /// Runs the desktop startup binding reconciliation over the real binding store and Bot
    /// application service (`reconcileTelegramBotBindings`).
    pub(crate) async fn reconcile_bot_bindings(&self) -> Result<TelegramBotBindingReconciliationResult, String> {
        let Some(runtime) = self.bot_runtime.clone() else {
            return Ok(TelegramBotBindingReconciliationResult { inspected: 0, repaired: 0, disabled: 0 });
        };
        let authority = TelegramBotBindingAuthorityNarrower::new(Arc::new(BindingStoreNarrowingAdapter(Arc::clone(
            &self.binding_store,
        ))));
        let deps = DesktopTelegramReconcileDeps { runtime, binding_store: Arc::clone(&self.binding_store), authority };
        reconcile_telegram_bot_bindings(&deps).await
    }

    /// `assertTelegramBackingChatMayBeDeleted` for one Bot's chat.
    pub(crate) async fn assert_backing_chat_may_be_deleted(&self, bot_id: &str, chat_id: &str) -> Result<(), String> {
        let store = Arc::clone(&self.binding_store);
        assert_telegram_backing_chat_may_be_deleted(bot_id, chat_id, |lookup_bot_id| {
            let store = Arc::clone(&store);
            let lookup_bot_id = lookup_bot_id.to_owned();
            async move { store.get(&lookup_bot_id, false).await }
        })
        .await
    }

    /// Blocks deleting any enabled Telegram Bot backing conversation.
    pub(crate) async fn assert_chat_may_be_deleted(&self, chat_id: &str) -> Result<(), String> {
        let bindings = self.binding_store.list(false).await?;
        if let Some(binding) = bindings.into_iter().find(|binding| binding.backing_chat_id == chat_id) {
            self.assert_backing_chat_may_be_deleted(&binding.bot_id, chat_id).await?;
        }
        Ok(())
    }

    /// [`Self::assert_chat_may_be_deleted`] for the window's and the phone's synchronous deletes.
    pub(crate) fn check_chat_may_be_deleted(&self, chat_id: &str) -> Result<(), String> {
        super::peers::run_sync(self.assert_chat_may_be_deleted(chat_id))
    }

    /// Routes one generation event of an ordinary Telegram turn to its owner and persists its
    /// terminal reply through the desktop's real chat store and visible-turn lease.
    pub(crate) fn handle_generation_event(&self, app: &mut App, event: &GenerationEvent) -> bool {
        let Some(turn) = locked(&self.turn_runtime.active).get(&event.stream_id).map(|turn| turn.owner.clone()) else {
            return false;
        };
        match &event.body {
            GenerationEventBody::Done(_) | GenerationEventBody::Error { .. } => {
                let Some(mut entry) = locked(&self.turn_runtime.active).remove(&event.stream_id) else {
                    return false;
                };
                let (mut end, message) = match &event.body {
                    GenerationEventBody::Done(end) => (end.clone(), None),
                    GenerationEventBody::Error { message, end } => (end.clone(), Some(message.clone())),
                    _ => return false,
                };
                if end.content.is_none() && !entry.text.is_empty() {
                    end.content = Some(JsString::from(entry.text.as_str()));
                }
                persist_telegram_reply(app, &entry.chat_id, &entry.model, &event.stream_id, &end);
                let owner_event = match message {
                    Some(message) => TelegramOwnerEvent::Error {
                        stream_id: event.stream_id.clone(),
                        message,
                        content: end.content.as_ref().map(ToString::to_string),
                    },
                    None => TelegramOwnerEvent::Done {
                        stream_id: event.stream_id.clone(),
                        content: end.content.as_ref().map(ToString::to_string).unwrap_or_default(),
                    },
                };
                drop(turn.send(owner_event));
                if let Some(stream) = entry.legacy_stream.take() {
                    stream.settle();
                }
                app.reload_chats();
                if app.transcript.chat_id == entry.chat_id {
                    app.reload_transcript();
                }
                app.sync();
            }
            GenerationEventBody::Delta { delta, reset } => {
                let text = delta.to_string();
                if let Some(entry) = locked(&self.turn_runtime.active).get_mut(&event.stream_id) {
                    if *reset {
                        entry.text.clear();
                    } else {
                        entry.text.push_str(&text);
                    }
                }
                if !*reset && !text.is_empty() {
                    drop(turn.send(TelegramOwnerEvent::Delta(text)));
                }
            }
            GenerationEventBody::Approval(prompt) => {
                // Telegram turns run with full access (`options.permission = "full"`), with no
                // interactive approval surface of their own.
                if let Some(engine) = self.turn_runtime.engine() {
                    let _ = engine.commands.send(AgentCommand::Approve {
                        approval_id: prompt.approval_id.clone(),
                        owner: event.owner.clone(),
                        decision: ApprovalDecision::Allow {
                            scope: aiden_shared::tool_approval_scope::ToolApprovalScope::Once,
                        },
                        reply: Box::new(|_| {}),
                    });
                }
            }
            _ => {
                if let Some(channel) = event.channel() {
                    let payload = event
                        .notification_payload()
                        .map(|v| serde_value_to_serde_json(&v))
                        .unwrap_or(serde_json::Value::Null);
                    drop(turn.send(TelegramOwnerEvent::Other { channel: channel.to_owned(), payload }));
                }
            }
        }
        true
    }

    pub fn cached_status(&self) -> Option<TelegramSettingsStatus> {
        locked(&self.cached_status).clone()
    }

    pub fn refresh_status(self: &Arc<Self>) {
        let Some(handle) = locked(&self.runtime).clone() else {
            return;
        };
        let this = Arc::clone(self);
        handle.spawn(async move {
            if let Ok(status) = this.service.get_status_snapshot().await {
                *locked(&this.cached_status) = Some(map_status_response(status));
                this.ui.wake();
            }
        });
    }

    pub fn run_action(self: &Arc<Self>, action: &TelegramAction) -> Option<Result<(), String>> {
        let Some(handle) = locked(&self.runtime).clone() else {
            return Some(Err("Telegram is unavailable.".to_owned()));
        };
        let service = Arc::clone(&self.service);
        let action = action.clone();
        let this = Arc::clone(self);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        handle.spawn(async move {
            let result = execute_action(&service, &action).await;
            if let Ok(status) = service.get_status_snapshot().await {
                *locked(&this.cached_status) = Some(map_status_response(status));
            }
            this.ui.wake();
            drop(tx.send(result));
        });
        rx.recv_timeout(std::time::Duration::from_millis(500)).ok()
    }

    pub fn stop_and_settle(&self) {
        if let Some(engine) = self.turn_runtime.engine() {
            let turns: Vec<(String, GenerationOwner)> = locked(&self.turn_runtime.active)
                .iter()
                .map(|(stream_id, turn)| (stream_id.clone(), turn.generation_owner.clone()))
                .collect();
            for (stream_id, owner) in turns {
                let _ = engine.commands.send(AgentCommand::Cancel { stream_id, owner, origin: CancelOrigin::UserStop });
            }
        }
        let Some(handle) = locked(&self.runtime).clone() else {
            return;
        };
        let service = Arc::clone(&self.service);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        handle.spawn(async move {
            service.stop_and_settle().await;
            let _sent = tx.send(());
        });
        let _received = rx.recv_timeout(std::time::Duration::from_secs(4));
    }
}

fn persist_telegram_reply(app: &mut App, chat_id: &str, model: &str, stream_id: &str, end: &GenerationEnd) {
    let service = app.services.background.as_ref().map(|background| background.service.clone());
    if aiden_chat_orchestration::reply::should_save_reply(end) {
        let message_id = app.env.ids.uuid();
        let message = aiden_chat_orchestration::reply::assistant_reply(
            &message_id,
            end,
            (!model.is_empty()).then_some(model),
            app.env.clock.now_ms() as f64,
        );
        match app.services.chats.append_message(chat_id, &message, aiden_chats::AppendMeta::default()) {
            Ok(_) => {
                let marked = app.services.sessions.mark_visible_message(chat_id, &message_id).unwrap_or(false);
                if let Some(service) = &service {
                    service.commit_visible_turn(stream_id, &message_id, marked);
                }
            }
            Err(error) => {
                if let Some(service) = &service {
                    service.rollback_visible_turn(stream_id, true);
                }
                eprintln!("aiden: could not save a Telegram reply: {error}");
            }
        }
    } else if let Some(service) = &service {
        service.rollback_visible_turn(stream_id, false);
    }
}

async fn execute_action(service: &TelegramService, action: &TelegramAction) -> Result<(), String> {
    match action {
        TelegramAction::SetKey(token) => service.set_key(token).await.map(|_| ()),
        TelegramAction::SetEnabled(enabled) => service.set_enabled(*enabled).await.map(|_| ()),
        TelegramAction::ResetPairing => service.reset_pairing().await.map(|_| ()),
        TelegramAction::SelectProfile(name) => service.select_profile(name).await.map(|_| ()),
        TelegramAction::CreateProfile(name) => service.create_profile(name).await.map(|_| ()),
        TelegramAction::DeleteProfile(name) => service.delete_profile(name).await.map(|_| ()),
        TelegramAction::SetProvider { provider_id, model } => {
            service.set_provider(Some(provider_id.as_str()), Some(model.as_str())).await.map(|_| ())
        }
        TelegramAction::SetWorkspace(workspace_id) => service.set_workspace(workspace_id.as_deref()).await.map(|_| ()),
        TelegramAction::SetExperience(exp) => service
            .set_experience(TelegramExperienceInput {
                thinking_level: Some(exp.thinking_level.clone()),
                draft_previews: exp.draft_previews,
                activity: exp.activity,
                rendering: exp.rendering,
                voice_mode: exp.voice_mode,
                threaded_mode: exp.threaded_mode,
            })
            .await
            .map(|_| ()),
    }
}

fn map_status_response(res: TelegramStatusResponse) -> TelegramSettingsStatus {
    TelegramSettingsStatus {
        enabled: res.enabled,
        has_token: res.has_token,
        polling: res.polling,
        bot_username: res.bot_username,
        allowed_user_id: res.allowed_user_id,
        last_error: res.last_error,
        queued_count: res.queued_count,
        provider_id: res.provider_id,
        model: res.model,
        workspace_id: res.workspace_id,
        thinking_level: res.thinking_level,
        draft_previews: res.draft_previews,
        activity: res.activity,
        rendering: res.rendering,
        voice_mode: res.voice_mode,
        threaded_mode: res.threaded_mode,
        active_profile: res.active_profile,
        profiles: res
            .profiles
            .into_iter()
            .map(|p| TelegramProfileSummary {
                name: p.name,
                has_token: p.has_token,
                polling: p.status.status == TelegramServiceStatus::Polling,
                queued_count: p.status.queued_count,
            })
            .collect(),
        recent_diagnostics: res.recent_diagnostics,
    }
}

/// Map desktop providers to Settings → Telegram provider views.
pub fn providers_for_settings(providers: &[aiden_provider_prefs::types::Provider]) -> Vec<TelegramProviderView> {
    providers
        .iter()
        .map(|p| TelegramProviderView {
            id: p.id.clone(),
            label: p.label.clone(),
            default_model: p.default_model.clone(),
            models: p.models.clone(),
            has_key: p.has_key,
            needs_key: p.needs_key,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppPaths, LaunchEnv};
    use aiden_config::{ConfigRoots, StoreHooks};
    use aiden_core::{FakeClock, Platform, SequentialIds};
    use aiden_fake_provider::FakeProvider;
    use aiden_telegram::binding_platform::TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE;
    use aiden_telegram::bot_chat_lifecycle::TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE;
    use aiden_telegram::session::TelegramLifecycleAdapter;
    use aiden_telegram::telegram_turn::{
        ResolvedTelegramProvider, SendTelegramTurnOptions, TelegramStoredProviderRef, TelegramTurnDeps,
        TelegramTurnResult, TelegramWorkspaceResolution, send_telegram_turn,
    };
    use std::future::Future;
    use std::sync::mpsc::{Receiver, TryRecvError, channel};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("test runtime").block_on(future)
    }

    fn build_test_app(provider: &FakeProvider, platform: Platform, start: bool) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: dir.path().join("userData"),
            config_dir: dir.path().join("aiden"),
            home: dir.path().join("home"),
        };
        std::fs::create_dir_all(&paths.user_data).expect("userData");
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats");
        std::fs::create_dir_all(&paths.config_dir).expect("config");
        std::fs::create_dir_all(&paths.home).expect("home");
        crate::launch::bootstrap(&paths).expect("bootstrap");
        let clock = Arc::new(FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(SequentialIds::new(1, 1));
        let stores = PortableConfigStores::new(
            ConfigRoots {
                portable: paths.config_dir.clone(),
                user_data: paths.user_data.clone(),
                home: paths.home.clone(),
            },
            StoreHooks::default(),
        );
        assert_eq!(stores.ensure_migrated(), aiden_config::Migration::Complete);
        let mut settings_patch = Object::new();
        settings_patch.insert("onboardingCompleted", Value::Bool(true));
        stores.patch_settings(settings_patch).expect("settings");
        stores
            .portable
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "providers",
                        aiden_json::json!([{
                            "id": "fake-lm",
                            "kind": "openai",
                            "label": "Fake LM",
                            "baseUrl": provider.base_url(),
                            "needsKey": false,
                            "isPreset": false,
                            "isBuiltin": false,
                            "deployment": "local"
                        }]),
                    );
                }
                Ok(())
            })
            .expect("portable");
        stores
            .model_cache
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("byProvider", aiden_json::json!({ "fake-lm": { "models": ["fake-model"] } }));
                }
                Ok(())
            })
            .expect("model cache");
        stores
            .local
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("selectedProviderId", Value::from("custom:fake-lm"));
                    obj.insert("selectedModel", Value::from("fake-model"));
                }
                Ok(())
            })
            .expect("local");
        let env = LaunchEnv {
            platform,
            env_snapshot: aiden_core::EnvSnapshot::default(),
            clock,
            ids,
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.1.0".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        // Never the real Keychain / Secret Service in tests.
        crate::providers::services::install_memory_keyring_for_test();
        let mut app = App::new(paths, env);
        if start {
            app.start(Arc::new(|| {}));
        }
        (app, dir)
    }

    #[test]
    fn a_bots_telegram_file_stays_in_its_home_even_past_a_planted_link() {
        let _guard = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (app, dir) = build_test_app(&provider, Platform::MacOs, false);
        let managed = Arc::clone(&app.services.bots.runtime.managed_workspace);
        managed.provision("bot-files", None).expect("provision");
        let home = managed.resolve("bot-files").expect("home");
        let homes = BotAttachmentHomes(managed);
        let store = |workspace: &str, leaf: &str| {
            store_bot_attachment(&homes, "bot-files", Some(workspace), "default", leaf, b"hello")
        };
        let stored = store(&home.workspace_id, "note.txt").expect("stored");
        assert!(Path::new(&stored).starts_with(&home.home_path));
        assert_eq!(std::fs::read(&stored).expect("read"), b"hello");
        assert!(store(&home.workspace_id, "note.txt").is_err(), "an existing file is never replaced");
        assert!(store("another-workspace", "other.txt").is_err());

        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).expect("outside");
        let inbox = Path::new(&home.home_path).join(".aiden").join("telegram-inbox").join("default");
        std::fs::remove_dir_all(&inbox).expect("clear inbox");
        std::os::unix::fs::symlink(&outside, &inbox).expect("plant link");
        assert!(store(&home.workspace_id, "escape.txt").is_err());
        assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 0);
    }

    fn desktop_chat_store(app: &App) -> DesktopTelegramChatStore {
        DesktopTelegramChatStore {
            chats: Arc::clone(&app.services.chats),
            clock: app.env.clock.clone(),
            ui: app.services.ui.clone(),
        }
    }

    fn apply_ui_event(app: &mut App, event: UiEvent) {
        if let UiEvent::Turns(turn_event) = event {
            crate::turns::apply_event(app, turn_event);
        }
    }

    fn pump_turns(app: &mut App) {
        while let Ok(event) = app.services.events.try_recv() {
            apply_ui_event(app, event);
        }
    }

    fn pump_until_result<T>(app: &mut App, rx: &Receiver<T>) -> Option<T> {
        for _ in 0..600 {
            pump_turns(app);
            match rx.try_recv() {
                Ok(value) => return Some(value),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return None,
            }
            if let Ok(event) = app.services.events.recv_timeout(Duration::from_millis(10)) {
                apply_ui_event(app, event);
            }
        }
        pump_turns(app);
        rx.try_recv().ok()
    }

    struct DesktopTestTurnDeps {
        llm: DesktopTelegramLlmClient,
        store: DesktopTelegramChatStore,
        providers: ProviderBook,
        workspace: TelegramWorkspaceResolution,
        broadcasts: Mutex<Vec<TelegramChatRecord>>,
    }

    impl DesktopTestTurnDeps {
        fn new(app: &App) -> Self {
            Self {
                llm: DesktopTelegramLlmClient { runtime: Arc::clone(&app.services.bots.telegram.turn_runtime) },
                store: desktop_chat_store(app),
                providers: app.services.providers.clone(),
                workspace: TelegramWorkspaceResolution::Assistant,
                broadcasts: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl TelegramTurnDeps for DesktopTestTurnDeps {
        fn llm_client(&self) -> &dyn TelegramLlmClient {
            &self.llm
        }

        fn chat_store(&self) -> &dyn TelegramChatStore {
            &self.store
        }

        async fn resolve_provider(
            &self,
            provider_id: Option<&str>,
            model: Option<&str>,
        ) -> Result<Option<ResolvedTelegramProvider>, String> {
            let provider_id = provider_id.unwrap_or("custom:fake-lm").to_owned();
            let model = model.unwrap_or("fake-model").to_owned();
            let Some(provider) = self.providers.get(&provider_id) else {
                return Ok(None);
            };
            Ok(Some(ResolvedTelegramProvider {
                provider_id,
                model,
                provider: TelegramStoredProviderRef {
                    id: provider.id,
                    kind: provider.kind,
                    label: provider.label,
                    base_url: Some(provider.base_url),
                    needs_key: provider.needs_key,
                    deployment: provider.deployment,
                    is_builtin: provider.is_builtin,
                },
            }))
        }

        async fn resolve_thinking_level(&self) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn broadcast_metadata(&self, chat: &TelegramChatRecord) {
            locked(&self.broadcasts).push(chat.clone());
        }

        async fn resolve_workspace(&self, _workspace_id: Option<&str>) -> Result<TelegramWorkspaceResolution, String> {
            Ok(self.workspace.clone())
        }

        async fn preflight_bot_turn_authority(&self, _input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn ordinary_telegram_turn_runs_through_desktop_generation_and_persists_the_reply() {
        let _lock = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = build_test_app(&provider, Platform::MacOs, true);
        connect_desktop_chat_engine(&app);
        let handle = app.services.background.as_ref().expect("background").runtime.handle().clone();
        let store = desktop_chat_store(&app);
        let chat_id = "telegram-4242".to_owned();
        block_on(store.create(CreateTelegramChatInput {
            id: chat_id.clone(),
            title: "Telegram".to_owned(),
            workspace_id: None,
            bot_id: None,
            provider_id: Some("custom:fake-lm".to_owned()),
            model: Some("fake-model".to_owned()),
        }))
        .expect("telegram chat created");
        let reply = provider.enqueue_streamed_reply("Hello Telegram").expect("enqueue streamed reply");
        reply.push("Hi from desktop!");
        reply.finish(false);
        let deps = DesktopTestTurnDeps::new(&app);
        let (tx, rx) = channel();
        let worker_chat = chat_id.clone();
        drop(handle.spawn(async move {
            let result = send_telegram_turn(
                &deps,
                &worker_chat,
                "Hello Telegram",
                Some(TelegramWorkspaceResolution::Assistant),
                &[],
                SendTelegramTurnOptions::default(),
            )
            .await;
            drop(tx.send(result));
        }));
        let result: TelegramTurnResult =
            pump_until_result(&mut app, &rx).expect("telegram turn finishes").expect("send_telegram_turn succeeds");
        assert!(result.ok, "telegram turn failed: {:?}", result.error);
        assert_eq!(result.error, None);
        assert_eq!(result.content, "Hi from desktop!");
        let chat = app.services.chats.get(&chat_id).expect("get chat").expect("chat exists");
        let messages = chat.get("messages").and_then(Value::as_array).expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].get("role").and_then(Value::as_str), Some("user"));
        assert_eq!(messages[0].get("content").and_then(Value::as_str), Some("Hello Telegram"));
        assert_eq!(messages[1].get("role").and_then(Value::as_str), Some("assistant"));
        assert_eq!(messages[1].get("content").and_then(Value::as_str), Some("Hi from desktop!"));
        assert!(!app.services.bots.runtime.legacy_chat_work.is_busy(&chat_id));
        assert!(!app.services.admission.is_admitted(&chat_id));
        assert!(app.services.background.as_ref().is_some_and(|background| !background.service.is_busy(&chat_id)));
    }

    #[test]
    fn telegram_session_compaction_runs_through_desktop_coordinator_and_lifecycle_copy() {
        let _lock = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = build_test_app(&provider, Platform::MacOs, true);
        connect_desktop_chat_engine(&app);
        let chat_id = "telegram-compact".to_owned();
        app.services
            .chats
            .create(aiden_chats::NewChat {
                id: Some(chat_id.clone()),
                workspace_id: Some("default".to_owned()),
                provider_id: Some("custom:fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..aiden_chats::NewChat::default()
            })
            .expect("chat");
        let big_user = "alpha ".repeat(25_000);
        let big_assistant = "beta ".repeat(25_000);
        app.services
            .chats
            .append_message(
                &chat_id,
                &aiden_json::json!({ "id": "m1", "role": "user", "content": big_user, "createdAt": 1 }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("user message");
        app.services
            .chats
            .append_message(
                &chat_id,
                &aiden_json::json!({ "id": "m2", "role": "assistant", "content": big_assistant, "createdAt": 2 }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("assistant message");
        let lifecycle = Arc::new(DesktopTelegramContextLifecycle {
            turn_runtime: Arc::clone(&app.services.bots.telegram.turn_runtime),
            compactions: Mutex::new(HashMap::new()),
        });
        let adapter = TelegramLifecycleAdapter::new(lifecycle, "default");
        let handle = app.services.background.as_ref().expect("background").runtime.handle().clone();
        let (tx, rx) = channel();
        let compact_chat = chat_id.clone();
        drop(handle.spawn(async move {
            let result = adapter.compact_chat(&compact_chat).await;
            drop(tx.send(result));
        }));
        let result = rx.recv_timeout(Duration::from_secs(10)).expect("compaction finishes");
        assert!(result.compacted, "compaction failed: {:?}", result.error);
        assert_eq!(result.error, None);
        assert!(result.tokens_before.is_some_and(|tokens| tokens > 0), "tokens before: {:?}", result.tokens_before);
        assert!(
            result
                .estimated_tokens_after
                .is_some_and(|after| result.tokens_before.is_some_and(|before| after < before)),
            "tokens after: {:?}",
            result.estimated_tokens_after
        );
    }

    #[test]
    fn telegram_agent_tools_execute_over_the_registered_desktop_direct_runtime() {
        let _lock = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = build_test_app(&provider, Platform::MacOs, false);
        let service = app.services.bots.telegram.service.clone();
        let direct: Arc<dyn TelegramDirectRuntime> = service;
        let _guard = register_telegram_direct_runtime(direct);
        let tools = app.services.bots.telegram.telegram_agent_tools();
        assert_eq!(tools.len(), 4);
        for name in ["telegram_help", "telegram_message", "telegram_attach", "telegram_voice"] {
            assert!(tools.iter().any(|tool| tool.name() == name), "missing tool {name}");
        }
        let help = tools.iter().find(|tool| tool.name() == "telegram_help").expect("telegram_help tool");
        let result = block_on(help.execute("call-1", serde_json::json!({}))).expect("telegram_help executes");
        assert!(
            result.value.get("profiles").and_then(serde_json::Value::as_array).is_some(),
            "unexpected telegram_help result: {}",
            result.value
        );
    }

    #[test]
    fn telegram_bot_binding_reconciliation_and_delete_guard_run_through_desktop_runtime() {
        let _lock = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = build_test_app(&provider, Platform::MacOs, false);
        let telegram = Arc::clone(&app.services.bots.telegram);
        let store = Arc::clone(&telegram.binding_store);
        block_on(store.bind(aiden_telegram::binding_store::TelegramBotBindingInput {
            bot_id: "bot:reconcile".to_owned(),
            profile: "default".to_owned(),
            chat_id: 42,
            thread_id: None,
            owner_user_id: 7,
            workspace_id: "workspace".to_owned(),
            backing_workspace_id: "11111111-1111-4111-8111-111111111111".to_owned(),
        }))
        .expect("binding stored");
        let result = block_on(telegram.reconcile_bot_bindings()).expect("reconciliation runs");
        assert_eq!(result.inspected, 1);
        assert_eq!(result.disabled, 1);
        assert_eq!(result.repaired, 0);
        let disabled = block_on(store.get("bot:reconcile", true)).expect("binding read").expect("binding exists");
        assert!(!disabled.enabled, "an unverifiable binding is disabled");

        let bound = block_on(store.bind(aiden_telegram::binding_store::TelegramBotBindingInput {
            bot_id: "bot:guard".to_owned(),
            profile: "default".to_owned(),
            chat_id: 43,
            thread_id: None,
            owner_user_id: 7,
            workspace_id: "workspace".to_owned(),
            backing_workspace_id: "11111111-1111-4111-8111-111111111111".to_owned(),
        }))
        .expect("guard binding stored");
        let blocked = block_on(telegram.assert_chat_may_be_deleted(&bound.backing_chat_id));
        assert_eq!(
            blocked.expect_err("enabled backing chat is protected"),
            TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE
        );
        assert!(block_on(telegram.assert_chat_may_be_deleted("ordinary-chat")).is_ok());

        // The window's own delete stops at the guard, before the chat store is asked.
        let mut app = app;
        let refused = app.delete_chat_entry(&bound.backing_chat_id).expect_err("the window may not delete it");
        assert_eq!(refused, TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE);
        // Phones reach the same check through the Remote delete.
        assert_eq!(
            telegram.check_chat_may_be_deleted(&bound.backing_chat_id).expect_err("a phone may not delete it"),
            TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE
        );
    }

    #[test]
    fn telegram_bot_bindings_are_unavailable_on_unsupported_platforms() {
        let _lock = test_lock();
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = build_test_app(&provider, Platform::Other, false);
        let store = Arc::clone(&app.services.bots.telegram.binding_store);
        assert!(block_on(store.assert_healthy()).is_ok());
        assert!(block_on(store.list(false)).expect("list").is_empty());
        let error = block_on(store.bind(aiden_telegram::binding_store::TelegramBotBindingInput {
            bot_id: "bot".to_owned(),
            profile: "default".to_owned(),
            chat_id: 42,
            thread_id: None,
            owner_user_id: 42,
            workspace_id: "workspace".to_owned(),
            backing_workspace_id: "bot-workspace".to_owned(),
        }))
        .expect_err("unsupported binding mutation fails closed");
        assert_eq!(error, TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE);
    }
}
