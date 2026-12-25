//! Remote Access Bot extensions (`RouterExtensions.bots.*` and `ChatService::with_bots`).
//!
//! Every port here calls the desktop's live `DesktopBotRuntime` services and none of them starts a
//! Bot computer during listing or startup. Only a hand-off card that explicitly targets a Bot's
//! computer may bring that computer forward when the person taps "Finish on your Mac".

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock, Weak};

use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason, BotComputerStatus,
};
use aiden_bot_handlers::AsyncBotMutationGate;
use aiden_bot_routine_events::connector_service::BotConnectorWatchService;
use aiden_bot_runtime::bot_access_requests::{
    BotAccessAnswerOutcome, BotAccessAuthorizationReceipt, BotAccessAuthorize, BotAccessOwner, BotAccessRequestPrompt,
};
use aiden_bot_runtime::bot_approvals::AssertCurrent;
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, BotComputerHandoffOpener, create_bot_computer_handoff_opener,
};
use aiden_bot_runtime::bot_handoff_open::{BotHandoffOpenFrom, BotHandoffOpeners, open_bot_handoff, opened_str};
use aiden_bot_runtime::bot_run_access::{BotRunAccessGrant, RunAccessIdentity, RunAccessOwner};
use aiden_bot_runtime::bot_session_service::bot_session_deletion_pending;
use aiden_bot_runtime::bot_starter::{
    BotStartOptions, BotStarter, BotStarterBot, BotStarterCreateInput, BotStarterCustomCreate,
};
use aiden_bot_runtime::contracts::{BOT_RUN_ACCESS_MAX_AGE_MS, BotAccessChoice, BotAccessTarget};
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_bots::application_service::{
    AppBotAccessUpdate, AppBotAccessView, BotApplicationError, BotApplicationService, CreateBotApplicationInput,
    CreateBotChatInput, UpdateBotAccessInput,
};
use aiden_bots::avatar_store::BotAvatarApplicationAdapter;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::bindings::BotCapabilityDriftGroup;
use aiden_bots::capability::store::{BotCapabilityStore, StoreUpdateBotPolicyInput};
use aiden_bots::file_tool_router::BotFileToolAccess;
use aiden_bots::folder_grant_journal::{BotFolderGrantInput, FolderIdentity};
use aiden_bots::issues::service::{BotIssueActResult, BotIssueAllowFolderError, BotIssueService};
use aiden_bots::issues::store::{BotIssue as DomainBotIssue, BotIssueAction as DomainBotIssueAction, BotIssueKind};
use aiden_bots::learning::BotLearningUndoOutcome;
use aiden_bots::memory::service::{BotMemoryRuntime, BotMemoryService};
use aiden_bots::memory::types::{BotMemoryEdit, BotMemoryEditInput, BotMemoryTarget};
use aiden_bots::routine_models::{BotRoutineModelLifetime, BotRoutineModelSave};
use aiden_bots::routine_proposals::{BotRoutineProposalRespondInput, BotRoutineProposalService};
use aiden_bots::scheduled_routines::{
    BotRoutine, BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineSchedule, BotRoutineUpdateInput,
    is_spent_bot_wake_up, project_bot_routine,
};
use aiden_bots::settings_changes::{BotSettingsChangeDecision, BotSettingsChangeService, BotSettingsChangeStatus};
use aiden_bots::skills::BotSkillAnswerOutcome;
use aiden_bots::suggest_connection::ConnectCardStatus;
use aiden_bots::types::{BotCreateInput, BotDefinition, BotUpdateInput};
use aiden_chats::ChatStore;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock as _, IdSource as _};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_service::SpendingService;
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::operations::contract::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::operations::durable::PersistLedger;
use aiden_remote_host::operations::store::open_operation_ledger;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, ServiceError};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::allowed::{AidenRemoteBotAllowList, BotAllowListSource, BotAllowedSourceEntry};
use aiden_remote_server::bots::files::{AidenRemoteBotFileService, BotFileChatLookup};
use aiden_remote_server::bots::handoffs::BotHandoffAudience;
use aiden_remote_server::bots::issues::StoredBotIssue;
use aiden_remote_server::bots::service::{
    AidenRemoteBotService, BotAccessChange, BotApplicationPort, BotAvatarAdapterPort, BotChatCreate,
    BotMessagingSwitch, BotServiceError, BotServiceOptions, NotifyChanged,
};
use aiden_remote_server::bots::session::{
    AccessAnswerFailure, AccessAnswerReceipt, AccessRequestsPort, AidenRemoteBotSessionOptions,
    AidenRemoteBotSessionService, AnswerAccessRequestFn, BotSessionBots, BotSessionServiceRuntime, ConnectCardStatusFn,
    ConnectionRequestedFn, IssuesPort, LessonRespond, MemoryEdit, MemoryEditResult, MemoryPort, MemoryView,
    OpenHandoffOnMacFn, PresetCreateOutcome, PresetData, PresetsPort, ProposalRespondInput, ProposalRespondResult,
    ProposalsError, ProposalsPort, RoutineData, RoutinePatch, RoutinesPort, SessionBotRegistry, SettingsChangeRespond,
    SettingsChangesPort, SkillProposalRespond, StateChangesFn, Subscription, SuggestionsPort, UndoLearningRespond,
    builtin_presets, project_bot_session_state, state_from_runtime,
};
use aiden_remote_server::bots::spending::RemoteSpendingService;
use aiden_remote_server::bots::webhooks::{TaskTriggerAdmission, TaskTriggerDelivery, TaskTriggerWebhook};
use aiden_remote_server::bots::{
    BotNeedsYouFn, BotRecency, BotRecencyFn, RemoteBotRequestLifetime, RemoteBotRoutineModelsHost, RemoteBotsExtensions,
};
use aiden_remote_server::bots::{BotWatchError, BotWatchResult, RemoteBotWatchesHost};
use aiden_remote_server::chats::{BotMutationLane, ChatAccess, ChatBots, RetainedBotChatRequest};
use aiden_schedule::link_trigger::LinkAdmission;
use aiden_shared::bots::connections::connection_suggestion_for;

use super::remote_lists::{list_conversations, resolve_provider_model, resume_status_value, routine_model_directory};
use super::routine_events::{DesktopRoutineNotificationsPort, DesktopRoutineWebhookPort, host_for_profile};
use super::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};
use super::starter::{BotCreationKeyStore, SharedBotStarter, preset_bots, shared_starter};
use super::tools::bots_may_message;

type HostResult<T> = Result<T, HostError>;

/// A service's answer in the wire's JSON.
fn wire<T: serde::Serialize>(value: &T) -> HostResult<Value> {
    let text = serde_json::to_string(value).map_err(|e| HostError::msg(e.to_string()))?;
    aiden_json::parse(&text).map_err(|e| HostError::msg(e.to_string()))
}

/// These services read and write their own files, so they never run on an async worker.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| HostError::msg(e.to_string()))
}

async fn app_call<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BotApplicationError> + Send + 'static,
) -> Result<T, BotServiceError> {
    blocking(work).await?.map_err(BotServiceError::from)
}

/// The parsed `BotAccessUpdate` a device sent.
fn access_update(access: &Value) -> HostResult<AppBotAccessUpdate> {
    let mut access = serde_json::Value::from(access);
    let vision = access.as_object_mut().and_then(|fields| fields.remove("visionModel"));
    let mut update: AppBotAccessUpdate = serde_json::from_value(access).map_err(|e| HostError::msg(e.to_string()))?;
    let field = |key: &str| vision.as_ref().and_then(|v| v.get(key)).and_then(serde_json::Value::as_str);
    update.vision_model = field("providerId").zip(field("modelId")).map(|(p, m)| (p.to_owned(), m.to_owned()));
    Ok(update)
}

struct DesktopBotApplicationPort {
    runtime: Arc<DesktopBotRuntime>,
    app_service: BotApplicationService,
    chats: Arc<ChatStore>,
    async_mutation_gate: Arc<AsyncBotMutationGate>,
}

/// Clear a Bot's companion vision model through the real protected capability store
/// (`visionModel: null` in the update JSON). The app-service update has already applied every
/// other field and returned the current view.
fn clear_vision_model(runtime: &DesktopBotRuntime, view: &AppBotAccessView) -> Result<(), String> {
    let snapshot = runtime.catalog.runtime_snapshot(Some(&view.bot_id), None, &[]).map_err(|e| e.to_string())?;
    let (access_serde, binding) = if view.access_mode == "custom" {
        let custom = view.custom.as_ref().ok_or_else(|| "Missing custom selection.".to_owned())?;
        let binding = runtime.capability_store.get_bot_binding(&view.bot_id).map_err(|e| e.to_string())?;
        (
            serde_json::json!({
                "accessMode": "custom",
                "catalogRevision": snapshot.catalog.revision,
                "custom": custom,
                "visionModel": null,
            }),
            binding,
        )
    } else {
        (
            serde_json::json!({
                "accessMode": "full",
                "catalogRevision": snapshot.catalog.revision,
                "confirmedForeground": true,
                "visionModel": null,
            }),
            None,
        )
    };
    let input = StoreUpdateBotPolicyInput {
        bot_id: &view.bot_id,
        expected_revision: &view.revision,
        catalog: &snapshot.catalog,
        access: &access_serde,
        binding: binding.as_ref(),
        model_binding: None,
        vision_model_binding: None,
        canonical_chat_id: None,
        assert_current: None,
    };
    let store: &BotCapabilityStore = &runtime.capability_store;
    store.update_bot_policy(&input).map(|_| ()).map_err(|e| e.to_string())
}

impl DesktopBotApplicationPort {
    fn stored_chat(chats: &ChatStore, chat_id: &str) -> Result<Object, BotApplicationError> {
        chats
            .get(chat_id)
            .map_err(|e| BotApplicationError::Other(e.to_string()))?
            .ok_or_else(|| BotApplicationError::Other("This Bot chat is unavailable.".to_owned()))
    }
}

impl BotApplicationPort for DesktopBotApplicationPort {
    fn list(&self) -> BoxFut<'_, Result<Vec<BotDefinition>, BotServiceError>> {
        let app = self.app_service.clone();
        Box::pin(app_call(move || app.list()))
    }

    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<BotDefinition>, BotServiceError>> {
        let (app, bot_id) = (self.app_service.clone(), bot_id.to_owned());
        Box::pin(app_call(move || app.get(&bot_id)))
    }

    fn create_bot<'a>(
        &'a self,
        audience_id: &'a str,
        bot: BotCreateInput,
        access: Option<Value>,
    ) -> BoxFut<'a, Result<BotDefinition, BotServiceError>> {
        let (app, audience_id) = (self.app_service.clone(), audience_id.to_owned());
        Box::pin(async move {
            let access = access.as_ref().map(access_update).transpose()?;
            app_call(move || {
                app.create_bot(CreateBotApplicationInput {
                    audience_id,
                    bot_id: None,
                    bot,
                    access,
                    grant_full_web_search: false,
                    preset_id: None,
                    source: None,
                })
            })
            .await
        })
    }

    fn update_bot(&self, input: BotUpdateInput) -> BoxFut<'_, Result<BotDefinition, BotServiceError>> {
        let app = self.app_service.clone();
        Box::pin(app_call(move || app.update_bot(&input)))
    }

    fn create_chat(&self, input: BotChatCreate) -> BoxFut<'_, Result<Object, BotServiceError>> {
        let (app, chats) = (self.app_service.clone(), Arc::clone(&self.chats));
        Box::pin(app_call(move || {
            let assert_current = input.assert_current.map(|check| {
                Arc::new(move || check().map_err(|e| BotApplicationError::InventoryLeaseInvalid(e.to_string())))
                    as Arc<dyn Fn() -> Result<(), BotApplicationError> + Send + Sync>
            });
            let chat = app.create_chat(&CreateBotChatInput {
                audience_id: input.audience_id,
                bot_id: input.bot_id,
                provider_id: input.provider_id,
                model: input.model,
                chat_id: None,
                assert_current,
            })?;
            Self::stored_chat(&chats, &chat.id)
        }))
    }

    fn canonical_chat<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<Object>, BotServiceError>> {
        let (app, chats, bot_id) = (self.app_service.clone(), Arc::clone(&self.chats), bot_id.to_owned());
        Box::pin(app_call(move || {
            app.get_canonical_chat(&bot_id)?.map(|chat| Self::stored_chat(&chats, &chat.id)).transpose()
        }))
    }

    fn capability_catalog<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: Option<&'a str>,
    ) -> BoxFut<'a, Result<Value, BotServiceError>> {
        let (app, audience_id) = (self.app_service.clone(), audience_id.to_owned());
        let bot_id = bot_id.map(str::to_owned);
        Box::pin(async move {
            let catalog = app_call(move || app.capability_catalog(&audience_id, bot_id.as_deref())).await?;
            Ok(wire(&catalog)?)
        })
    }

    fn bot_access<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Value, BotServiceError>> {
        let (app, bot_id) = (self.app_service.clone(), bot_id.to_owned());
        Box::pin(async move { Ok(wire(&app_call(move || app.bot_access(&bot_id)).await?)?) })
    }

    fn update_bot_access(&self, change: BotAccessChange) -> BoxFut<'_, Result<Value, BotServiceError>> {
        let app = self.app_service.clone();
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            let clear_vision = change.access.get("visionModel").is_some_and(|value| value.is_null());
            let input = UpdateBotAccessInput {
                access: access_update(&change.access)?,
                audience_id: change.audience_id,
                bot_id: change.bot_id,
                expected_revision: change.expected_revision,
                refuse_drifted_grants: None,
                no_wider_than_full: change.no_wider_than_full,
            };
            let view = app_call(move || app.update_bot_access(&input)).await?;
            if clear_vision {
                let bot_id = view.bot_id.clone();
                let runtime_for_clear = Arc::clone(&runtime);
                blocking(move || clear_vision_model(&runtime_for_clear, &view))
                    .await?
                    .map_err(|error| BotServiceError::from(BotApplicationError::Other(error)))?;
                let app = runtime.app_service.clone();
                let refreshed = app_call(move || app.bot_access(&bot_id)).await?;
                return Ok(wire(&refreshed)?);
            }
            Ok(wire(&view)?)
        })
    }

    fn model_selection<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<Value>, BotServiceError>> {
        let (app, audience_id, bot_id) = (self.app_service.clone(), audience_id.to_owned(), bot_id.to_owned());
        Box::pin(async move {
            let selected = app_call(move || app.model_selection(&audience_id, &bot_id)).await?;
            Ok(selected.map(|(provider_id, model_id)| json!({ "providerId": provider_id, "modelId": model_id })))
        })
    }

    fn vision_model_selection<'a>(
        &'a self,
        _audience_id: &'a str,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<Value>, BotServiceError>> {
        let (store, bot_id) = (Arc::clone(&self.runtime.capability_store), bot_id.to_owned());
        Box::pin(async move {
            let selected = blocking(move || store.get_bot_vision_model_authority(&bot_id))
                .await?
                .map_err(BotServiceError::from)?;
            Ok(selected.map(|auth| {
                json!({
                    "providerId": auth.selection.provider_id,
                    "modelId": auth.selection.model_id,
                })
            }))
        })
    }

    fn supports_bot_mutation(&self) -> bool {
        true
    }

    fn with_bot_mutation<'a>(
        &'a self,
        bot_id: &'a str,
        work: BoxFut<'a, Result<Value, BotServiceError>>,
    ) -> BoxFut<'a, Result<Value, BotServiceError>> {
        let gate = Arc::clone(&self.async_mutation_gate);
        let bot_id = bot_id.to_owned();
        Box::pin(async move { gate.run(&bot_id, || work).await })
    }
}

/// Finds the Bot a chat belongs to.
struct DesktopBotFileChatLookup {
    chats: Arc<ChatStore>,
}

async fn bot_of_chat(chats: Arc<ChatStore>, chat_id: String) -> HostResult<Option<String>> {
    let chat = blocking(move || chats.get(&chat_id)).await?.map_err(|e| HostError::msg(e.to_string()))?;
    Ok(chat.and_then(|chat| chat.get("botId").and_then(Value::as_str).map(str::to_owned)))
}

impl BotFileChatLookup for DesktopBotFileChatLookup {
    fn bot_id_for_chat(&self, chat_id: &str) -> BoxFut<'_, HostResult<Option<String>>> {
        Box::pin(bot_of_chat(Arc::clone(&self.chats), chat_id.to_owned()))
    }
}

struct DesktopBotAllowListSource {
    allow_list: Arc<aiden_bot_runtime::bot_allow_list::BotAllowList>,
}

impl BotAllowListSource for DesktopBotAllowListSource {
    fn list(&self, bot_id: &str) -> BoxFut<'_, HostResult<Vec<BotAllowedSourceEntry>>> {
        let allow_list = Arc::clone(&self.allow_list);
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            let entries = allow_list.list(Some(&bot_id)).await.map_err(|e| HostError::msg(e.to_string()))?;
            Ok(entries
                .into_iter()
                .map(|entry| BotAllowedSourceEntry {
                    id: entry.id,
                    bot_id: entry.bot_id,
                    kind: entry.kind,
                    what: entry.what,
                    created_at: entry.created_at,
                    uses: entry.uses,
                    last_used_at: entry.last_used_at,
                })
                .collect())
        })
    }

    fn remove(&self, bot_id: &str, entry_id: &str) -> BoxFut<'_, HostResult<bool>> {
        let allow_list = Arc::clone(&self.allow_list);
        let bot_id = bot_id.to_owned();
        let entry_id = entry_id.to_owned();
        Box::pin(async move { allow_list.remove(&bot_id, &entry_id).await.map_err(|e| HostError::msg(e.to_string())) })
    }
}

struct DesktopRemoteRoutineModelsHost {
    runtime: Arc<DesktopBotRuntime>,
}

impl RemoteBotRoutineModelsHost for DesktopRemoteRoutineModelsHost {
    fn list_routines<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { routine_model_directory(&self.runtime, bot_id).await.map_err(HostError::msg) })
    }

    fn resume_status<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let status = self.runtime.sessions.execution_resume_status(bot_id).await.map_err(HostError::msg)?;
            Ok(resume_status_value(&status))
        })
    }

    fn read<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        let models = Arc::clone(&self.runtime.routine_models);
        let (bot_id, routine_id) = (bot_id.to_owned(), routine_id.to_owned());
        Box::pin(
            async move { wire(&blocking(move || models.read(&bot_id, &routine_id)).await?.map_err(HostError::msg)?) },
        )
    }

    fn catalog<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        let models = Arc::clone(&self.runtime.routine_models);
        let (bot_id, routine_id) = (bot_id.to_owned(), routine_id.to_owned());
        Box::pin(async move {
            wire(&blocking(move || models.catalog(&bot_id, &routine_id)).await?.map_err(HostError::msg)?)
        })
    }

    fn read_runs<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        let models = Arc::clone(&self.runtime.routine_models);
        let (bot_id, routine_id) = (bot_id.to_owned(), routine_id.to_owned());
        Box::pin(async move {
            wire(&blocking(move || models.read_runs(&bot_id, &routine_id)).await?.map_err(HostError::msg)?)
        })
    }

    fn save<'a>(
        &'a self,
        input: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>> {
        let models = Arc::clone(&self.runtime.routine_models);
        let input = serde_json::from_value(serde_json::Value::from(input));
        Box::pin(async move {
            let input: BotRoutineModelSave = input.map_err(|e| HostError::msg(e.to_string()))?;
            lifetime.assert_current().await?;
            let caller = BotRoutineModelLifetime {
                signal: BotAbortSignal::new(),
                assert_current: Arc::new(move || {
                    if lifetime.is_aborted() { Err("This request ended.".to_owned()) } else { Ok(()) }
                }),
            };
            wire(&blocking(move || models.save(&input, &caller)).await?)
        })
    }
}

/// Connector watches belong to the routine host, which starts after Remote can be asked about them.
struct DesktopRemoteWatches {
    runtime: Arc<DesktopBotRuntime>,
}

impl DesktopRemoteWatches {
    fn service(&self) -> Result<Arc<BotConnectorWatchService>, BotWatchError> {
        host_for_profile(&self.runtime.profile_dir)
            .map(|host| host.connector_watches())
            .ok_or_else(|| BotWatchError::Host(HostError::msg("Routines are still starting. Try again.")))
    }
}

impl RemoteBotWatchesHost for DesktopRemoteWatches {
    fn list<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::list(self.service()?.as_ref(), bot_id).await })
    }

    fn create<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::create(self.service()?.as_ref(), input).await })
    }

    fn update<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::update(self.service()?.as_ref(), input).await })
    }

    fn set_enabled<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::set_enabled(self.service()?.as_ref(), input).await })
    }

    fn remove<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::remove(self.service()?.as_ref(), input).await })
    }

    fn test_check<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::test_check(self.service()?.as_ref(), input).await })
    }

    fn run_now<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { RemoteBotWatchesHost::run_now(self.service()?.as_ref(), input).await })
    }

    fn discover_sources<'a>(
        &'a self,
        bot_id: &'a str,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, BotWatchResult> {
        Box::pin(
            async move { RemoteBotWatchesHost::discover_sources(self.service()?.as_ref(), bot_id, lifetime).await },
        )
    }
}

/// The gate the app's own Bot changes wait on.
struct DesktopBotMutationLane {
    gate: Arc<AsyncBotMutationGate>,
}

impl BotMutationLane for DesktopBotMutationLane {
    fn enter(&self, bot_id: &str) -> BoxFut<'static, Box<dyn Send>> {
        let (gate, bot_id) = (Arc::clone(&self.gate), bot_id.to_owned());
        Box::pin(async move { Box::new(gate.enter(&bot_id).await) as Box<dyn Send> })
    }
}

/// `POST /hooks/tasks/:token` over the profile's running scheduled-task triggers. The scheduler is
/// looked up per call from the profile's config stores, so a phone request before scheduled tasks
/// start answers 404 and one after sees the real webhook book.
struct DesktopTaskTriggerWebhook {
    stores: Arc<PortableConfigStores>,
}

impl DesktopTaskTriggerWebhook {
    fn new(runtime: &DesktopBotRuntime) -> Self {
        let roots = ConfigRoots {
            portable: runtime.config_dir.clone(),
            user_data: runtime.profile_dir.clone(),
            home: runtime.profile_dir.clone(),
        };
        Self { stores: Arc::new(PortableConfigStores::new(roots, StoreHooks::default())) }
    }
}

impl TaskTriggerWebhook for DesktopTaskTriggerWebhook {
    fn admit<'a>(&'a self, token: &'a str, content_type: Option<&'a str>) -> BoxFut<'a, TaskTriggerAdmission> {
        Box::pin(async move {
            let Some(scheduler) = crate::schedule_runtime::scheduler_for(&self.stores) else {
                return TaskTriggerAdmission::Refused(404);
            };
            let triggers = Arc::clone(&scheduler.triggers);
            match triggers.admit(token, content_type).await {
                LinkAdmission::Status(status) => TaskTriggerAdmission::Refused(status),
                LinkAdmission::Accepted { admission, signature_header } => {
                    TaskTriggerAdmission::Admitted { admission: Some(admission), signature_header }
                }
            }
        })
    }

    fn too_large<'a>(&'a self, token: &'a str, admission: Option<&'a str>) -> BoxFut<'a, u16> {
        Box::pin(async move {
            let Some(scheduler) = crate::schedule_runtime::scheduler_for(&self.stores) else {
                return 404;
            };
            let triggers = Arc::clone(&scheduler.triggers);
            triggers.too_large(token, admission).await
        })
    }

    fn deliver(&self, delivery: TaskTriggerDelivery) -> BoxFut<'_, u16> {
        Box::pin(async move {
            let Some(scheduler) = crate::schedule_runtime::scheduler_for(&self.stores) else {
                return 404;
            };
            let triggers = Arc::clone(&scheduler.triggers);
            triggers
                .deliver(
                    &delivery.token,
                    delivery.admission.as_deref(),
                    delivery.content_type.as_deref(),
                    delivery.signature.as_deref(),
                    &delivery.body,
                )
                .await
        })
    }
}

/// Open the profile's durable Remote Bot idempotency ledger (`aiden-remote-operations-v1.json`),
/// with its snapshot writer. An unreadable file falls back to a fresh ledger; the next write
/// replaces it.
#[allow(clippy::expect_used, reason = "an empty ledger with default options cannot fail")]
fn open_bot_ledger(runtime: &DesktopBotRuntime) -> (IdempotencyLedger, Option<PersistLedger>) {
    let options = LedgerOptions::new(
        Arc::new(|| aiden_core::SystemClock::new().now_ms()),
        Arc::new(|| format!("op_bot_{}", aiden_core::RandomIds.uuid())),
    );
    match open_operation_ledger(runtime.profile_dir.clone(), options.clone()) {
        Ok((store, ledger)) => {
            let store = Arc::new(store);
            let persist: PersistLedger = Arc::new(move |snapshot: Value| {
                let store = Arc::clone(&store);
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        store.save(snapshot, &|| true).map_err(|error| HostError::msg(error.to_string()))
                    })
                    .await
                    .map_err(|error| HostError::msg(error.to_string()))?
                })
            });
            (ledger, Some(persist))
        }
        Err(error) => {
            eprintln!("aiden-desktop: the Bot Remote idempotency ledger could not be restored ({error}); starting one");
            (IdempotencyLedger::new(None, options).expect("an empty ledger has nothing to refuse"), None)
        }
    }
}

/// Global "Bots can message each other" switch over `settings.json`.
struct DesktopBotMessagingSwitch {
    stores: Arc<PortableConfigStores>,
}

impl BotMessagingSwitch for DesktopBotMessagingSwitch {
    fn enabled(&self) -> BoxFut<'_, HostResult<bool>> {
        let stores = Arc::clone(&self.stores);
        Box::pin(blocking(move || bots_may_message(&stores)))
    }

    fn set_enabled(&self, value: bool) -> BoxFut<'_, HostResult<bool>> {
        let stores = Arc::clone(&self.stores);
        Box::pin(async move {
            blocking(move || {
                let mut patch = Object::new();
                patch.insert("botMessaging", value.into());
                stores.patch_settings(patch).map_err(|e| HostError::msg(e.to_string()))?;
                Ok(bots_may_message(&stores))
            })
            .await?
        })
    }
}

/// One Bot's coarse availability for paired-device summaries (`ready | degraded | unavailable`).
fn project_bot_health(runtime: &DesktopBotRuntime, bot_id: &str, full_ready: Option<bool>) -> String {
    let Ok(policy) = runtime.capability_store.get_bot_policy(bot_id) else {
        return "unavailable".to_owned();
    };
    if policy.access_mode == "full" {
        let ready = full_ready.unwrap_or_else(|| {
            runtime.catalog.runtime_snapshot(Some(bot_id), None, &[]).is_ok_and(|snapshot| {
                snapshot
                    .resources
                    .providers
                    .iter()
                    .any(|p| p.option.available && p.models.iter().any(|m| m.option.available))
            })
        });
        return if ready { "ready" } else { "unavailable" }.to_owned();
    }
    let Ok(Some(binding)) = runtime.capability_store.get_bot_binding(bot_id) else {
        return "unavailable".to_owned();
    };
    match runtime.catalog.binding_issues(&binding, DESKTOP_AUDIENCE_ID, bot_id) {
        Ok(issues) if issues.is_empty() => "ready".to_owned(),
        Ok(issues) => {
            if issues
                .iter()
                .any(|issue| matches!(issue.group, BotCapabilityDriftGroup::Provider | BotCapabilityDriftGroup::Model))
            {
                "unavailable".to_owned()
            } else {
                "degraded".to_owned()
            }
        }
        Err(_) => "unavailable".to_owned(),
    }
}

/// The Bot's own computer, used only when a hand-off card explicitly targets it.
struct DesktopRemoteComputerHandoffHost(aiden_bot_computers::host::BotComputerHostService);

impl BotComputerHandoffHost for DesktopRemoteComputerHandoffHost {
    fn computer(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = Option<BotComputerStatus>> + Send>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.computer(&bot_id).await })
    }

    fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerConnection, BotComputerError>> + Send>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.ensure_running(&bot_id, reason, None).await })
    }

    fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerGuestCommandResult, BotComputerError>> + Send>> {
        let (host, bot_id, command) = (self.0.clone(), bot_id.to_owned(), command.to_owned());
        Box::pin(async move { host.run_guest_command(&bot_id, &command, timeout_ms, max_output_bytes, None).await })
    }
}

/// Opens a waiting hand-off on this Mac when a paired phone taps "Finish on your Mac".
fn build_open_handoff_on_mac(runtime: &Arc<DesktopBotRuntime>) -> OpenHandoffOnMacFn {
    let runtime = Arc::clone(runtime);
    let computer_slot: Arc<OnceLock<BotComputerHandoffOpener>> = Arc::default();
    Arc::new(move |bot_id: String, wait_id: String| {
        let runtime = Arc::clone(&runtime);
        let computer_slot = Arc::clone(&computer_slot);
        Box::pin(async move {
            let Some(prompt) = runtime.handoffs.get(&bot_id, &wait_id) else {
                return Ok("none".to_owned());
            };
            let focus_runtime = Arc::clone(&runtime);
            let mut openers = BotHandoffOpeners::new(
                move |_url: &str| {
                    Box::pin(async { Err(BotError::new("External links open directly on your computer.")) })
                },
                move |bot_id: &str| {
                    focus_runtime.services.ask_for_chat(bot_id);
                    Box::pin(async { Ok(()) })
                },
            );
            let browser_opener = Arc::clone(&runtime.services.browser_handoff_opener);
            openers.bot_browser = Some(Arc::new(move |b_id: &str, w_id: &str, url: Option<&str>, hold: &str| {
                let opener = Arc::clone(&browser_opener);
                let (b_id, w_id, url, hold) =
                    (b_id.to_owned(), w_id.to_owned(), url.map(str::to_owned), hold.to_owned());
                Box::pin(async move { opener(b_id, w_id, url, hold, None).await })
            }));
            if runtime.bot_computers.supported() {
                let computers = Arc::clone(&runtime.bot_computers);
                let handoffs = (*runtime.handoffs).clone();
                let computer = Arc::clone(computer_slot.get_or_init(|| {
                    create_bot_computer_handoff_opener(BotComputerHandoffDeps {
                        host: Arc::new(DesktopRemoteComputerHandoffHost(computers.host())),
                        control: computers.tool_services().control,
                        handoffs,
                        enabled: true,
                        on_error: Some(Arc::new(|error| {
                            eprintln!("[bots] A phone hand-off couldn't open on the Bot's computer: {error}");
                        })),
                    })
                }));
                openers.bot_computer = Some(Arc::new(move |b_id: &str, w_id: &str, url: Option<&str>| {
                    computer(b_id.to_owned(), w_id.to_owned(), url.map(str::to_owned))
                }));
            }
            openers.on_opener_error = Some(Arc::new(|error| {
                eprintln!("[bots] A phone hand-off couldn't open on the Bot's own screen: {error}");
            }));
            let opened = open_bot_handoff(&prompt, BotHandoffOpenFrom::Phone, &openers)
                .await
                .map_err(|e| HostError::msg(e.message()))?;
            Ok(opened_str(opened).to_owned())
        })
    })
}

/// Memory port over the desktop's live `BotMemoryRuntime` (`MEMORY.md` / `USER.md`).
struct DesktopRemoteMemoryPort {
    memory: Arc<dyn BotMemoryRuntime>,
}

impl MemoryPort for DesktopRemoteMemoryPort {
    fn view(&self, bot_id: String) -> BoxFut<'static, HostResult<MemoryView>> {
        let memory = Arc::clone(&self.memory);
        Box::pin(async move {
            let view = blocking(move || BotMemoryService::view(memory.as_ref(), &bot_id))
                .await?
                .map_err(|e| HostError::msg(e.to_string()))?;
            Ok(MemoryView::from(&view))
        })
    }

    fn edit(&self, bot_id: String, edit: MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> {
        let memory = Arc::clone(&self.memory);
        Box::pin(async move {
            let parse_target = |raw: &str| {
                BotMemoryTarget::parse(raw)
                    .ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "Invalid memory target.", 400))
            };
            let edit = match edit {
                MemoryEdit::Replace { target, entry_id, text } => {
                    BotMemoryEdit::Replace { target: parse_target(&target)?, entry_id, text }
                }
                MemoryEdit::Remove { target, entry_id } => {
                    BotMemoryEdit::Remove { target: parse_target(&target)?, entry_id }
                }
                MemoryEdit::Clear => BotMemoryEdit::Clear,
            };
            let result =
                blocking(move || BotMemoryService::edit(memory.as_ref(), &BotMemoryEditInput::new(bot_id, edit)))
                    .await?
                    .map_err(|e| HostError::msg(e.to_string()))?;
            Ok(MemoryEditResult {
                ok: result.ok,
                code: result.code.map(|code| code.as_str().to_owned()),
                message: result.message,
                view: MemoryView::from(&result.view),
            })
        })
    }
}

fn routine_to_data(routine: BotRoutine) -> HostResult<RoutineData> {
    let schedule = match routine.schedule {
        Some(schedule) => serde_json::to_value(schedule).map_err(|e| HostError::msg(e.to_string()))?,
        None => serde_json::Value::Null,
    };
    Ok(RoutineData {
        id: routine.id,
        bot_id: routine.bot_id,
        name: routine.name,
        prompt: routine.prompt,
        schedule,
        timezone: routine.timezone,
        label: routine.label,
        enabled: routine.enabled,
        next_run_at: routine.next_run_at,
        last_run_at: routine.last_run_at,
        last_result: routine.last_result,
        last_error: routine.last_error,
        updated_at: routine.updated_at,
    })
}

/// Scheduled routines port over the live routine host (falling back to `schedule_store` for reads
/// before the routine host finishes starting).
struct DesktopRemoteRoutinesPort {
    runtime: Arc<DesktopBotRuntime>,
}

impl RoutinesPort for DesktopRemoteRoutinesPort {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            let routines = blocking(move || {
                if let Some(host) = host_for_profile(&runtime.profile_dir) {
                    return host.routines().list(&bot_id);
                }
                let now = runtime.tool_ctx.clock.now_ms();
                let mut tasks: Vec<_> = runtime
                    .schedule_store
                    .list()
                    .into_iter()
                    .filter(|task| task.bot_id.as_deref() == Some(bot_id.as_str()) && !is_spent_bot_wake_up(task))
                    .collect();
                tasks.sort_by_key(|task| task.created_at);
                tasks.iter().map(|task| project_bot_routine(task, now)).collect()
            })
            .await?;
            routines.into_iter().map(routine_to_data).collect()
        })
    }

    fn create(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            let schedule_value = input
                .schedule
                .ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "Invalid routine schedule.", 400))?;
            let schedule: BotRoutineSchedule = serde_json::from_value(schedule_value)
                .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "Invalid routine schedule.", 400))?;
            let create = BotRoutineCreateInput {
                bot_id: input.bot_id,
                name: input.name.unwrap_or_default(),
                schedule,
                prompt: input.prompt.unwrap_or_default(),
                timezone: input.timezone,
                source_proposal_id: None,
                wake_up: None,
                enabled: input.enabled,
            };
            let created = blocking(move || {
                let host = host_for_profile(&runtime.profile_dir)
                    .ok_or_else(|| HostError::msg("Routines are still starting. Try again."))?;
                let created = host.routines().create(create).map_err(HostError::msg)?;
                drop(runtime.rearm_routine_preflight());
                Ok::<_, HostError>(created)
            })
            .await??;
            routine_to_data(created)
        })
    }

    fn update(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            let id =
                input.id.ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "Invalid routine id.", 400))?;
            let expected_updated_at = input
                .expected_updated_at
                .ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "Invalid routine revision.", 400))?;
            let schedule = input
                .schedule
                .map(|value| {
                    serde_json::from_value::<BotRoutineSchedule>(value)
                        .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "Invalid routine schedule.", 400))
                })
                .transpose()?;
            let update = BotRoutineUpdateInput {
                bot_id: input.bot_id,
                id,
                expected_updated_at,
                name: input.name,
                schedule,
                prompt: input.prompt,
                timezone: input.timezone,
                enabled: input.enabled,
            };
            let updated = blocking(move || {
                let host = host_for_profile(&runtime.profile_dir)
                    .ok_or_else(|| HostError::msg("Routines are still starting. Try again."))?;
                let updated = host.routines().update(update).map_err(HostError::msg)?;
                drop(runtime.rearm_routine_preflight());
                Ok::<_, HostError>(updated)
            })
            .await??;
            routine_to_data(updated)
        })
    }

    fn delete(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<()>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            let id =
                input.id.ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "Invalid routine id.", 400))?;
            let delete =
                BotRoutineDeleteInput { bot_id: input.bot_id, id, expected_updated_at: input.expected_updated_at };
            blocking(move || {
                let host = host_for_profile(&runtime.profile_dir)
                    .ok_or_else(|| HostError::msg("Routines are still starting. Try again."))?;
                host.routines().delete(delete).map_err(HostError::msg)?;
                drop(runtime.rearm_routine_preflight());
                Ok::<_, HostError>(())
            })
            .await?
        })
    }
}

/// Routine proposal settlement port over `runtime.services.routine_proposals`.
struct DesktopRemoteProposalsPort {
    proposals: Arc<BotRoutineProposalService>,
}

impl ProposalsPort for DesktopRemoteProposalsPort {
    fn respond(&self, input: ProposalRespondInput) -> BoxFut<'static, Result<ProposalRespondResult, ProposalsError>> {
        let proposals = Arc::clone(&self.proposals);
        Box::pin(async move {
            let req = BotRoutineProposalRespondInput {
                bot_id: input.bot_id,
                proposal_id: input.proposal_id,
                decision: input.decision,
                reason: None,
                settled_by: None,
            };
            let answer = blocking(move || proposals.respond_remotely(req)).await;
            match answer.map_err(|e| ProposalsError::message(e.to_string()))? {
                Ok(answer) => Ok(ProposalRespondResult { status: answer.status, routine_id: answer.routine_id }),
                Err(message) if message.contains("no longer available") => {
                    Err(ProposalsError::code("routine_proposal_not_found", message))
                }
                Err(message) => Err(ProposalsError::message(message)),
            }
        })
    }
}

fn settings_change_status_str(status: BotSettingsChangeStatus) -> &'static str {
    match status {
        BotSettingsChangeStatus::Restored => "restored",
        BotSettingsChangeStatus::UndoRefused => "undo_refused",
        BotSettingsChangeStatus::Applied => "applied",
        BotSettingsChangeStatus::Edited => "edited",
        BotSettingsChangeStatus::Dismissed => "dismissed",
    }
}

/// Settings-from-chat card port over `runtime.services.settings_changes`.
struct DesktopRemoteSettingsChangesPort {
    service: Arc<BotSettingsChangeService>,
}

impl SettingsChangesPort for DesktopRemoteSettingsChangesPort {
    fn respond(
        &self,
        bot_id: String,
        change_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SettingsChangeRespond>> {
        let service = Arc::clone(&self.service);
        Box::pin(async move {
            let parsed = match decision.as_str() {
                "apply" => BotSettingsChangeDecision::Apply,
                "dismiss" => BotSettingsChangeDecision::Dismiss,
                "undo" => BotSettingsChangeDecision::Undo,
                "edited" => BotSettingsChangeDecision::Edited,
                _ => {
                    return Err(HostError::service(
                        ErrorCode::InvalidRequest,
                        "The settings change response is invalid.",
                        400,
                    ));
                }
            };
            let result = blocking(move || service.respond(&bot_id, &change_id, parsed, None))
                .await?
                .map_err(|e| HostError::msg(e.to_string()))?;
            if result.ok {
                Ok(SettingsChangeRespond::Ok {
                    status: result.status.map(|s| settings_change_status_str(s).to_owned()).unwrap_or_default(),
                    message: result.message,
                })
            } else {
                Ok(SettingsChangeRespond::Refused {
                    message: result.message.unwrap_or_else(|| "This change can't be applied any more.".to_owned()),
                })
            }
        })
    }
}

/// Skill proposals, lessons and learning undo port over `runtime.services`.
struct DesktopRemoteSuggestionsPort {
    runtime: Arc<DesktopBotRuntime>,
}

impl SuggestionsPort for DesktopRemoteSuggestionsPort {
    fn respond_skill(
        &self,
        bot_id: String,
        proposal_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SkillProposalRespond>> {
        let proposals = Arc::clone(&self.runtime.services.skill_proposals);
        Box::pin(async move {
            let outcome =
                blocking(move || proposals.answer(&bot_id, &proposal_id, &decision)).await?.map_err(HostError::msg)?;
            Ok(match outcome {
                BotSkillAnswerOutcome::Ok { status } => SkillProposalRespond::Ok(status),
                BotSkillAnswerOutcome::NotFound => SkillProposalRespond::Code("not_found".to_owned()),
            })
        })
    }

    fn respond_lesson(
        &self,
        bot_id: String,
        lesson_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<LessonRespond>> {
        let learning = Arc::clone(&self.runtime.services.learning);
        let keep = decision == "keep";
        Box::pin(async move {
            match blocking(move || learning.respond_lesson(&bot_id, &lesson_id, keep)).await? {
                Ok(status) => Ok(LessonRespond::Ok(status.to_owned())),
                Err(error) if error.contains("no longer available") => Ok(LessonRespond::Code("not_found".to_owned())),
                Err(error) => Err(HostError::msg(error)),
            }
        })
    }

    fn remove_lesson(&self, bot_id: String, lesson_id: String) -> BoxFut<'static, HostResult<bool>> {
        let learning = Arc::clone(&self.runtime.services.learning);
        Box::pin(
            async move { blocking(move || learning.remove_lesson(&bot_id, &lesson_id)).await?.map_err(HostError::msg) },
        )
    }

    fn undo_learning(&self, bot_id: String, change_id: String) -> BoxFut<'static, HostResult<UndoLearningRespond>> {
        let history = Arc::clone(&self.runtime.services.learning_history);
        Box::pin(async move {
            let outcome = blocking(move || history.undo(&bot_id, &change_id)).await?.map_err(HostError::msg)?;
            Ok(match outcome {
                BotLearningUndoOutcome::Ok(_) => UndoLearningRespond::Ok,
                BotLearningUndoOutcome::Err(code) => UndoLearningRespond::Code(code),
            })
        })
    }
}

/// Starter presets & templates port backed by the shared `bot-creation-keys.json` store and
/// `BotStarter`.
struct DesktopRemotePresetsPort {
    keys: Arc<BotCreationKeyStore>,
    starter: BotStarter,
    runtime: Arc<DesktopBotRuntime>,
}

impl DesktopRemotePresetsPort {
    fn new(runtime: &Arc<DesktopBotRuntime>) -> Self {
        let SharedBotStarter { keys, starter } = shared_starter(runtime);
        Self { keys, starter, runtime: Arc::clone(runtime) }
    }
}

impl PresetsPort for DesktopRemotePresetsPort {
    fn list(&self) -> Vec<PresetData> {
        builtin_presets()
    }

    fn create(
        &self,
        preset_id: String,
        audience_id: String,
        version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>> {
        let starter = self.starter.clone();
        let app_service = self.runtime.app_service.clone();
        Box::pin(async move {
            let custom_create: BotStarterCustomCreate =
                Arc::new(move |bot: BotStarterCreateInput, bot_id: String, preset_id: String| {
                    let app_service = app_service.clone();
                    let audience_id = audience_id.clone();
                    Box::pin(async move {
                        blocking(move || {
                            app_service
                                .create_bot(CreateBotApplicationInput {
                                    audience_id,
                                    bot_id: Some(bot_id),
                                    bot,
                                    access: None,
                                    grant_full_web_search: false,
                                    preset_id: Some(preset_id),
                                    source: None,
                                })
                                .map(|created| BotStarterBot {
                                    id: created.id,
                                    name: created.name,
                                    instructions: created.instructions,
                                })
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    })
                });
            let options = BotStartOptions {
                access: None,
                version: version.map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
                introduce: true,
                create_bot: Some(custom_create),
            };
            let started = starter.start_from_preset(&preset_id, options).await.map_err(|error| {
                if error == aiden_bot_runtime::bot_starter::BOT_TEMPLATE_STALE_MESSAGE {
                    HostError::msg(error)
                } else if error.contains("requires an available provider and model") {
                    ServiceError::new(
                        ErrorCode::OperationStale,
                        "Some selected Bot access is unavailable. Refresh and review it on your computer.",
                        409,
                    )
                    .retryable()
                    .into()
                } else {
                    HostError::msg(error)
                }
            })?;
            Ok(PresetCreateOutcome { bot_id: started.bot.id, created: started.created })
        })
    }

    fn preset_bots(&self) -> Option<BoxFut<'static, HostResult<HashMap<String, String>>>> {
        let keys = Arc::clone(&self.keys);
        let bots = Arc::clone(&self.runtime.bot_store);
        Some(Box::pin(async move {
            let map = blocking(move || preset_bots(&keys, &bots)).await?;
            Ok(map.into_iter().collect())
        }))
    }

    fn introduce(&self, bot_id: String) {
        let starter = self.starter.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            drop(handle.spawn(async move {
                let _ = starter.introduce(&bot_id).await;
            }));
        } else {
            drop(super::peers::runtime_handle().spawn(async move {
                let _ = starter.introduce(&bot_id).await;
            }));
        }
    }
}

fn access_answer_invalid() -> BotError {
    BotError::new("That answer doesn't match the card.")
}

fn access_answer_stale() -> BotError {
    BotError::stale("This access request is no longer active. Ask again.")
}

fn access_owner_current(owner: &BotAccessOwner, now: i64) -> BotResult<()> {
    if owner.signal.aborted() || owner.deadline < 0 || now >= owner.deadline {
        return Err(access_answer_stale());
    }
    Ok(())
}

async fn validate_access_owner(clock: &dyn aiden_core::Clock, owner: &Option<BotAccessOwner>) -> BotResult<()> {
    let Some(owner) = owner.as_ref() else {
        return Err(access_answer_stale());
    };
    access_owner_current(owner, clock.now_ms())?;
    let validate: AssertCurrent = owner.validate.clone();
    validate().await?;
    access_owner_current(owner, clock.now_ms())
}

fn revalidate_access_policy(runtime: &DesktopBotRuntime, bot_id: &str, expected_revision: &str) -> BotResult<()> {
    let policy = runtime.capability_store.get_bot_policy(bot_id).map_err(|e| BotError::new(e.to_string()))?;
    if policy.revision != expected_revision {
        return Err(BotError::stale("This Bot's access changed. Ask for access again."));
    }
    let chat_id = super::execution_port::canonical_chat_id(&runtime.app_service, bot_id).map_err(BotError::stale)?;
    let admission =
        runtime.authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(|e| BotError::stale(e.message))?;
    let checked = admission.revalidate_before_effect();
    admission.release();
    checked.map_err(|e| BotError::stale(e.message))
}

fn record_once_access_grant(
    runtime: &DesktopBotRuntime,
    prompt: &BotAccessRequestPrompt,
    choice: BotAccessChoice,
    policy_revision: &str,
) -> BotResult<Option<BotAccessAuthorizationReceipt>> {
    let now = runtime.tool_ctx.clock.now_ms();
    let auth = &prompt.authorization;
    let grant = BotRunAccessGrant {
        request_ids: auth.request_ids.clone(),
        target: prompt.target,
        key: if prompt.target == BotAccessTarget::WholeMac { "whole_mac".to_owned() } else { auth.root.clone() },
        root: auth.root.clone(),
        label: prompt.label.clone(),
        identity: auth
            .identity
            .as_ref()
            .map(|identity| RunAccessIdentity { device: identity.device.clone(), inode: identity.inode.clone() }),
        policy_revision: policy_revision.to_owned(),
        access: BotFileToolAccess::Write,
        owner: RunAccessOwner { kind: "access".to_owned(), id: prompt.wait_id.clone() },
        expires_at: now.saturating_add(BOT_RUN_ACCESS_MAX_AGE_MS),
        granted_at: now,
    };
    runtime.services.run_access.grant(&prompt.bot_id, grant).map_err(|e| BotError::new(e.message()))?;
    Ok(Some(BotAccessAuthorizationReceipt {
        saved_for_future: None,
        hint: None,
        effective_choice: Some(choice),
        tally: None,
    }))
}

/// Answers a waiting Bot access request through the same validation and folder-grant boundary the
/// desktop UI uses (`DesktopAccessRequestPort` in `bots/handlers.rs`).
fn build_answer_access_request(runtime: &Arc<DesktopBotRuntime>) -> AnswerAccessRequestFn {
    let runtime = Arc::clone(runtime);
    Arc::new(move |bot_id: String, wait_id: String, choice: String| {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move {
            let parsed_choice = match choice.as_str() {
                "once" => BotAccessChoice::Once,
                "always" => BotAccessChoice::Always,
                "not_now" => BotAccessChoice::NotNow,
                _ => {
                    return Err(AccessAnswerFailure::Other(HostError::service(
                        ErrorCode::InvalidRequest,
                        "That answer doesn't match the card.",
                        400,
                    )));
                }
            };
            let requests = Arc::clone(&runtime.services.access_requests);
            let wait_for_grant = wait_id.clone();
            let expected_bot_id = bot_id.clone();
            let runtime_for_answer = Arc::clone(&runtime);
            let authorize: BotAccessAuthorize = Arc::new(move |prompt: BotAccessRequestPrompt, choice| {
                let runtime = Arc::clone(&runtime_for_answer);
                let wait_id = wait_for_grant.clone();
                let bot_id = expected_bot_id.clone();
                Box::pin(async move {
                    if !prompt.choices.contains(&choice) {
                        return Err(access_answer_invalid());
                    }
                    let auth = prompt.authorization.clone();
                    if auth.request_ids.is_empty()
                        || !auth.choices.contains(&choice)
                        || auth.target != prompt.target
                        || prompt.bot_id != bot_id
                    {
                        return Err(access_answer_invalid());
                    }
                    if choice == BotAccessChoice::Always
                        && (auth.target != BotAccessTarget::Folder
                            || prompt.target != BotAccessTarget::Folder
                            || prompt.grant.is_none())
                    {
                        return Err(access_answer_invalid());
                    }
                    validate_access_owner(runtime.tool_ctx.clock.as_ref(), &prompt.owner).await?;
                    let rt_check = Arc::clone(&runtime);
                    let bot_check = prompt.bot_id.clone();
                    let rev_check = auth.policy_revision.clone();
                    blocking(move || revalidate_access_policy(&rt_check, &bot_check, &rev_check))
                        .await
                        .map_err(|e| BotError::new(e.to_string()))??;
                    if choice == BotAccessChoice::NotNow {
                        return Ok(None);
                    }
                    if choice == BotAccessChoice::Once {
                        return record_once_access_grant(&runtime, &prompt, choice, &auth.policy_revision);
                    }
                    // Always: persist the folder grant through the real Bot application service.
                    let identity = auth.identity.clone().ok_or_else(access_answer_invalid)?;
                    let owner = prompt.owner.clone().ok_or_else(access_answer_stale)?;
                    let owner_for_grant = owner.clone();
                    let clock_for_grant = Arc::clone(&runtime.tool_ctx.clock);
                    let rt_grant = Arc::clone(&runtime);
                    let grant_bot_id = prompt.bot_id.clone();
                    let input = BotFolderGrantInput {
                        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                        bot_id: grant_bot_id.clone(),
                        folder_path: auth.root.clone(),
                        root_id: auth.root_id.clone(),
                        expected_revision: auth.policy_revision.clone(),
                        expected_inventory_revision: auth.inventory_revision.clone(),
                        expected_identity: FolderIdentity { device: identity.device, inode: identity.inode },
                        operation_id: wait_id.clone(),
                        approval_tally: None,
                    };
                    let new_revision = blocking(move || -> BotResult<String> {
                        let owner_assert = move || -> Result<(), BotApplicationError> {
                            access_owner_current(&owner_for_grant, clock_for_grant.now_ms())
                                .map_err(|e| BotApplicationError::AccessRequestStale(e.message().to_owned()))
                        };
                        rt_grant.app_service.grant_bot_folder(input, Some(&owner_assert)).map_err(
                            |error| match error {
                                BotApplicationError::AccessRequestStale(msg)
                                | BotApplicationError::FolderGrantReplayStale(msg) => BotError::stale(msg),
                                other => BotError::new(other.to_string()),
                            },
                        )?;
                        let revision = rt_grant
                            .capability_store
                            .get_bot_policy(&grant_bot_id)
                            .map_err(|e| BotError::new(e.to_string()))?
                            .revision;
                        revalidate_access_policy(&rt_grant, &grant_bot_id, &revision)?;
                        Ok(revision)
                    })
                    .await
                    .map_err(|e| BotError::new(e.to_string()))??;
                    validate_access_owner(runtime.tool_ctx.clock.as_ref(), &Some(owner)).await?;
                    let receipt = record_once_access_grant(&runtime, &prompt, choice, &new_revision)?;
                    Ok(receipt.map(|mut receipt| {
                        receipt.saved_for_future = Some(true);
                        receipt
                    }))
                })
            });
            match requests.answer(&bot_id, &wait_id, parsed_choice, authorize, None).await {
                Ok(BotAccessAnswerOutcome::Answered) => {
                    Ok(AccessAnswerReceipt { answered: true, saved_for_future: false })
                }
                Ok(BotAccessAnswerOutcome::SavedForFuture) => {
                    Ok(AccessAnswerReceipt { answered: true, saved_for_future: true })
                }
                Ok(BotAccessAnswerOutcome::NotWaiting) => {
                    Ok(AccessAnswerReceipt { answered: false, saved_for_future: false })
                }
                Ok(BotAccessAnswerOutcome::Invalid) => Err(AccessAnswerFailure::Other(HostError::service(
                    ErrorCode::InvalidRequest,
                    "That answer doesn't match the card.",
                    400,
                ))),
                Err(error) if error.is_stale() => Err(AccessAnswerFailure::Stale(error.message().to_owned())),
                Err(error) => Err(AccessAnswerFailure::Other(HostError::msg(error.message()))),
            }
        })
    })
}

fn issue_kind_str(kind: BotIssueKind) -> &'static str {
    match kind {
        BotIssueKind::PreflightFailed => "preflight_failed",
        BotIssueKind::RoutineFailed => "routine_failed",
        BotIssueKind::RoutinePaused => "routine_paused",
        BotIssueKind::RunStalled => "run_stalled",
        BotIssueKind::AccessNeeded => "access_needed",
    }
}

fn domain_issue_to_stored(issue: DomainBotIssue) -> HostResult<StoredBotIssue> {
    let actions = issue.actions.iter().map(wire).collect::<HostResult<Vec<_>>>()?;
    Ok(StoredBotIssue {
        id: issue.id,
        kind: issue_kind_str(issue.kind).to_owned(),
        title: issue.title,
        body: issue.body,
        routine_id: issue.routine_id,
        actions,
        created_at_ms: issue.created_at,
        resolved_at_ms: issue.resolved_at,
    })
}

/// "Needs you" issues port over `runtime.services.issues`.
struct DesktopRemoteIssuesPort {
    service: BotIssueService,
}

impl IssuesPort for DesktopRemoteIssuesPort {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<StoredBotIssue>>> {
        let service = self.service.clone();
        Box::pin(async move {
            let rows = blocking(move || service.list(&bot_id, false)).await?.map_err(HostError::msg)?;
            rows.into_iter().map(domain_issue_to_stored).collect()
        })
    }

    fn act(&self, bot_id: String, issue_id: String, action: Value) -> BoxFut<'static, HostResult<String>> {
        let service = self.service.clone();
        Box::pin(async move {
            let parsed: DomainBotIssueAction = serde_json::from_value(serde_json::Value::from(&action))
                .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The issue action is invalid.", 400))?;
            let outcome = blocking(move || service.act(&bot_id, &issue_id, &parsed)).await?;
            match outcome {
                Ok(BotIssueActResult::Done) => Ok("done".to_owned()),
                Ok(BotIssueActResult::NotOpen) => Ok("not_open".to_owned()),
                Ok(BotIssueActResult::Invalid) => Ok("invalid".to_owned()),
                Err(BotIssueAllowFolderError::Stale(e)) => {
                    Err(ServiceError::new(ErrorCode::OperationStale, e.0, 409).retryable().into())
                }
                Err(BotIssueAllowFolderError::ReplayStale(e)) => {
                    Err(ServiceError::new(ErrorCode::OperationStale, e.0, 409).retryable().into())
                }
                Err(BotIssueAllowFolderError::Other(message)) => Err(HostError::msg(message)),
            }
        })
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let unsubscribe = self.service.on_change(move |bot_id| listener(bot_id));
        Subscription::new(unsubscribe)
    }
}

fn connect_card_status_str(status: ConnectCardStatus) -> &'static str {
    match status {
        ConnectCardStatus::Pending => "pending",
        ConnectCardStatus::Connected => "connected",
        ConnectCardStatus::Dismissed => "dismissed",
        ConnectCardStatus::NeedsAccess => "needs_access",
    }
}

fn parse_connect_card_status(status: &str) -> ConnectCardStatus {
    match status {
        "connected" => ConnectCardStatus::Connected,
        "dismissed" => ConnectCardStatus::Dismissed,
        "needs_access" => ConnectCardStatus::NeedsAccess,
        _ => ConnectCardStatus::Pending,
    }
}

fn build_connect_card_status(runtime: &Arc<DesktopBotRuntime>) -> ConnectCardStatusFn {
    let runtime = Arc::clone(runtime);
    Arc::new(move |bot_id: String, plugin_id: String, reason: String, current_status: String| {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move {
            let resolved = blocking(move || {
                let current = parse_connect_card_status(&current_status);
                runtime.connect_cards().status(&bot_id, &plugin_id, &reason, current)
            })
            .await?;
            Ok(connect_card_status_str(resolved).to_owned())
        })
    })
}

fn build_connection_requested(runtime: &Arc<DesktopBotRuntime>) -> ConnectionRequestedFn {
    let runtime = Arc::clone(runtime);
    Arc::new(move |bot_id: String, plugin_id: String, _name: String| {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move {
            if connection_suggestion_for(&plugin_id).is_none() {
                return Err(HostError::service(ErrorCode::NotFound, "Aiden can't connect that app.", 404));
            }
            // Already connected but left out of this Bot's access: open the Bot's chat, where the
            // connect card offers "Add to this Bot" (`aiden-remote-service-main.ts`).
            let status = runtime.connect_cards().status(&bot_id, &plugin_id, "", ConnectCardStatus::Pending);
            if status == ConnectCardStatus::NeedsAccess {
                runtime.services.ask_for_chat(&bot_id);
                return Ok(());
            }
            // Otherwise open connection setup directly (`openConnectionSetup(pluginId)`).
            runtime.services.ask_for_connection_setup(&plugin_id);
            Ok(())
        })
    })
}

fn build_state_changes(runtime: &Arc<DesktopBotRuntime>) -> StateChangesFn {
    let state_changes = runtime.tool_ctx.state_changes.clone();
    Arc::new(move |listener: Arc<dyn Fn(&str) + Send + Sync>| {
        let unsubscribe = state_changes.subscribe(listener);
        Subscription::new(unsubscribe)
    })
}

/// Build the full [`RemoteBotsExtensions`] bundle for `apps/aiden-desktop/src/remote_access.rs`.
pub fn build_remote_bots_extensions(
    runtime: &Arc<DesktopBotRuntime>,
    spending: Option<Arc<SpendingService>>,
) -> RemoteBotsExtensions {
    build_remote_bots_extensions_with_attachments(runtime, spending, None)
}

/// Build the full [`RemoteBotsExtensions`] bundle sharing `attachments` with the host's Remote
/// Access layer (`AttachmentStore` shared across workspace chats and Bot sessions).
pub fn build_remote_bots_extensions_with_attachments(
    runtime: &Arc<DesktopBotRuntime>,
    spending: Option<Arc<SpendingService>>,
    attachments: Option<Arc<AttachmentStore>>,
) -> RemoteBotsExtensions {
    let (ledger, persist_idempotency) = open_bot_ledger(runtime);
    let mut options = BotServiceOptions::new(Arc::new(DesktopBotApplicationPort {
        runtime: Arc::clone(runtime),
        app_service: runtime.app_service.clone(),
        chats: Arc::clone(&runtime.chats),
        async_mutation_gate: Arc::clone(&runtime.async_mutation_gate),
    }));
    options.chat_activity = true;
    options.messaging = Some(Arc::new(DesktopBotMessagingSwitch { stores: Arc::clone(&runtime.tool_ctx.stores) }));
    {
        let sessions = runtime.sessions.clone();
        options.delete_bot = Some(Arc::new(move |bot_id: String| {
            let sessions = sessions.clone();
            Box::pin(
                async move { sessions.delete_bot(&bot_id).await.map_err(|e| BotServiceError::Host(HostError::msg(e))) },
            )
        }));
    }
    {
        let sessions = runtime.sessions.clone();
        options.session_states = Some(Arc::new(move |bot_ids: Vec<String>| {
            let sessions = sessions.clone();
            Box::pin(async move {
                let mut states = HashMap::with_capacity(bot_ids.len());
                for bot_id in bot_ids {
                    let raw = sessions.state(&bot_id).await.map_err(HostError::msg)?;
                    let projected =
                        project_bot_session_state(&state_from_runtime(&raw), BotHandoffAudience { handoffs: true });
                    if let Some(state) = projected.get("state").and_then(Value::as_str) {
                        states.insert(bot_id, state.to_owned());
                    }
                }
                Ok(states)
            })
        }));
    }
    options.avatar = Some(Arc::new(BotAvatarAdapterPort(Arc::new(BotAvatarApplicationAdapter::new(
        Arc::clone(&runtime.avatar_store),
        DESKTOP_AUDIENCE_ID,
    )))));
    {
        let health_runtime = Arc::clone(runtime);
        options.health = Some(Arc::new(move |bot_id: String| {
            let runtime = Arc::clone(&health_runtime);
            Box::pin(blocking(move || project_bot_health(&runtime, &bot_id, None)))
        }));
    }
    {
        let batch_runtime = Arc::clone(runtime);
        options.health_batch = Some(Arc::new(move |bot_ids: Vec<String>| {
            let runtime = Arc::clone(&batch_runtime);
            Box::pin(blocking(move || {
                let full_ready = runtime.catalog.runtime_snapshot(None, None, &[]).is_ok_and(|snapshot| {
                    snapshot
                        .resources
                        .providers
                        .iter()
                        .any(|p| p.option.available && p.models.iter().any(|m| m.option.available))
                });
                let mut out = HashMap::with_capacity(bot_ids.len());
                for bot_id in bot_ids {
                    let health = project_bot_health(&runtime, &bot_id, Some(full_ready));
                    out.insert(bot_id, health);
                }
                out
            }))
        }));
    }
    {
        let issues = runtime.services.issues.clone();
        options.issues = Some(Arc::new(move |bot_id: String| {
            let issues = issues.clone();
            Box::pin(async move {
                let open = blocking(move || issues.list(&bot_id, true)).await?.map_err(HostError::msg)?;
                Ok(open.len() as u32)
            })
        }));
    }
    {
        let runtime = Arc::clone(runtime);
        options.resolve_provider_model = Some(Arc::new(move |selection| {
            let runtime = Arc::clone(&runtime);
            Box::pin(async move { blocking(move || resolve_provider_model(&runtime, &selection)).await? })
        }));
    }
    {
        let runtime = Arc::clone(runtime);
        options.inbox = Some(Arc::new(move |_device_id: String, query: Value| {
            let runtime = Arc::clone(&runtime);
            Box::pin(async move { blocking(move || list_conversations(&runtime, &query)).await? })
        }));
    }
    // `bots:changed`: the window and every paired computer read this Bot again.
    let notify_bots: NotifyChanged = {
        let runtime = Arc::downgrade(runtime);
        Arc::new(move |bot_id: Option<&str>| {
            let Some(runtime) = runtime.upgrade() else { return };
            if let Some(feed) = runtime.remote_feed.get().and_then(Weak::upgrade) {
                feed.changed(bot_id);
            }
            runtime.services.wake_window();
        })
    };
    options.notify_bots_changed = Some(Arc::clone(&notify_bots));
    // The saved chat reaches the host feed through the chat index.
    options.notify_chats_changed = {
        let services = Arc::clone(&runtime.services);
        Some(Arc::new(move |_| services.wake_window()))
    };
    options.log = Some(Arc::new(|message, error| eprintln!("[aiden-remote] {message} {error}")));
    options.idempotency = Some(ledger.clone());
    options.persist_idempotency = persist_idempotency.clone();
    let bots_service = Arc::new(AidenRemoteBotService::new(options));

    // One ledger, so a repeated request is never carried out twice by either service.
    let session_bots: Arc<dyn BotSessionBots> =
        Arc::new(SessionBotRegistry::new(Arc::clone(&bots_service), ledger, persist_idempotency, true));
    let session_adapter = Arc::new(BotSessionServiceRuntime::new(runtime.sessions.clone()));
    let mut session_options = AidenRemoteBotSessionOptions::new(
        session_bots,
        Arc::new(move || {
            let adapter = Arc::clone(&session_adapter);
            Box::pin(async move { Ok(adapter as _) })
        }),
    );
    let clock = Arc::clone(&runtime.tool_ctx.clock);
    let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
    session_options.approvals = Some(Arc::new((*runtime.approvals).clone()));
    session_options.questions = Some(Arc::new((*runtime.questions).clone()));
    session_options.handoffs = Some(Arc::new((*runtime.handoffs).clone()));
    session_options.open_handoff_on_mac = Some(build_open_handoff_on_mac(runtime));
    session_options.plans = Some(Arc::new(Arc::clone(&runtime.plans)));
    session_options.access_requests =
        Some(Arc::clone(&runtime.services.access_requests) as Arc<dyn AccessRequestsPort>);
    session_options.answer_access_request = Some(build_answer_access_request(runtime));
    session_options.issues = Some(Arc::new(DesktopRemoteIssuesPort { service: runtime.services.issues.clone() }));
    session_options.memory = Some(Arc::new(DesktopRemoteMemoryPort { memory: Arc::clone(&runtime.memory) }));
    session_options.routines = Some(Arc::new(DesktopRemoteRoutinesPort { runtime: Arc::clone(runtime) }));
    session_options.proposals =
        Some(Arc::new(DesktopRemoteProposalsPort { proposals: Arc::clone(&runtime.services.routine_proposals) }));
    session_options.routine_notifications = Some(Arc::new(DesktopRoutineNotificationsPort::for_runtime(runtime)));
    session_options.presets = Some(Arc::new(DesktopRemotePresetsPort::new(runtime)));
    session_options.settings_changes =
        Some(Arc::new(DesktopRemoteSettingsChangesPort { service: Arc::clone(&runtime.services.settings_changes) }));
    session_options.suggestions = Some(Arc::new(DesktopRemoteSuggestionsPort { runtime: Arc::clone(runtime) }));
    session_options.attachments = Some(attachments.unwrap_or_else(|| {
        Arc::new(AttachmentStore::new(AttachmentStoreOptions {
            now: Some(Arc::clone(&now_fn)),
            ..AttachmentStoreOptions::default()
        }))
    }));
    session_options.state_changes = Some(build_state_changes(runtime));
    session_options.turn_intents = Some((*runtime.live_turn_intents).clone().into());
    session_options.run_starts = Some(runtime.live_run_starts.clone().into());
    session_options.connect_card_status = Some(build_connect_card_status(runtime));
    session_options.connection_requested = Some(build_connection_requested(runtime));
    session_options.default_timezone = Some(Arc::new(aiden_schedule::tz::system_timezone));
    session_options.notify_bots_changed = Some(notify_bots);
    session_options.now = Some(now_fn);
    let sessions_service = runtime.refreshing_remote_cards(AidenRemoteBotSessionService::new(session_options));

    let files_service = Arc::new(AidenRemoteBotFileService::new(
        DESKTOP_AUDIENCE_ID,
        DESKTOP_AUDIENCE_ID,
        Arc::new(Arc::clone(&runtime.authority)),
        Arc::new(DesktopBotFileChatLookup { chats: Arc::clone(&runtime.chats) }),
        None,
        None,
    ));

    let bot_store_for_allow = Arc::clone(&runtime.bot_store);
    let profile_dir = runtime.profile_dir.clone();
    let allowed_service = Arc::new(AidenRemoteBotAllowList::new(
        Arc::new(DesktopBotAllowListSource { allow_list: Arc::clone(&runtime.allow_list) }),
        Arc::new(move |bot_id: &str| {
            let exists = bot_store_for_allow.get(bot_id).ok().flatten().is_some()
                && matches!(bot_session_deletion_pending(&profile_dir, bot_id), Ok(false));
            Box::pin(async move { exists })
        }),
        Arc::new(|| aiden_core::SystemClock::new().now_ms()),
    ));

    let open_work_service = Arc::new(Arc::clone(&runtime.open_work));
    let routine_models_service = Arc::new(DesktopRemoteRoutineModelsHost { runtime: Arc::clone(runtime) });

    let bot_store_for_spending = Arc::clone(&runtime.bot_store);
    let spending_host = spending.map(|ledger| {
        Arc::new(RemoteSpendingService::new(
            ledger,
            Arc::new(move |bot_id: String| {
                let store = Arc::clone(&bot_store_for_spending);
                Box::pin(async move {
                    store
                        .get(&bot_id)
                        .map_err(|e| HostError::msg(e.to_string()))?
                        .map(|_| ())
                        .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404))
                })
            }),
        )) as Arc<dyn aiden_remote_server::bots::RemoteSpendingHost>
    });

    let projection = runtime.live_projection.clone();
    let needs_you: BotNeedsYouFn = Arc::new(move |bot_ids: Vec<String>| {
        let projection = projection.clone();
        Box::pin(async move {
            let mut waiting = HashSet::new();
            for bot_id in bot_ids {
                // One Bot that can't be read never hides what the others wait for.
                if projection.summary(&bot_id).await.is_ok_and(|summary| summary.needs_you) {
                    waiting.insert(bot_id);
                }
            }
            Ok(waiting)
        })
    });

    let projection = runtime.live_projection.clone();
    let recency: BotRecencyFn = Arc::new(move |bot_ids: Vec<String>| {
        let projection = projection.clone();
        Box::pin(async move {
            let mut recent = HashMap::new();
            for bot_id in bot_ids {
                let Ok(summary) = projection.summary(&bot_id).await else { continue };
                let last_turn_end = summary.last_turn_end.as_ref().map(wire).transpose()?;
                let last_active_at = summary.updated_at.map(|at| at as f64);
                recent.insert(bot_id, BotRecency { last_active_at, last_turn_end });
            }
            Ok(recent)
        })
    });

    let peers_service = super::peers::DesktopBotPeersService::shared(runtime);
    let task_webhook: Arc<dyn TaskTriggerWebhook> = Arc::new(DesktopTaskTriggerWebhook::new(runtime));

    RemoteBotsExtensions {
        bots: Some(bots_service),
        sessions: Some(sessions_service),
        allowed: Some(allowed_service),
        open_work: Some(open_work_service),
        peers: Some(peers_service),
        watches: Some(Arc::new(DesktopRemoteWatches { runtime: Arc::clone(runtime) })),
        routine_models: Some(routine_models_service),
        files: Some(files_service),
        spending: spending_host,
        needs_you: Some(needs_you),
        recency: Some(recency),
        routine_webhook: Some(Arc::new(DesktopRoutineWebhookPort::for_runtime(runtime))),
        task_webhook: Some(task_webhook),
    }
}

/// [`ChatBots`] for the phone's chat routes, over the app's own gate, pauses and Bot chats.
pub fn build_chat_bots(runtime: &Arc<DesktopBotRuntime>) -> ChatBots {
    let store = Arc::clone(&runtime.bot_store);
    let chats = Arc::clone(&runtime.chats);
    let pauses = Arc::clone(&runtime.pause_store);
    let app_service = runtime.app_service.clone();
    ChatBots {
        bot_of_chat: Some(Arc::new(move |chat_id: String| Box::pin(bot_of_chat(Arc::clone(&chats), chat_id)))),
        exists: Some(Arc::new(move |bot_id: &str| {
            store.get(bot_id).map(|b| b.is_some()).map_err(|e| HostError::msg(e.to_string()))
        })),
        mutations: Arc::new(DesktopBotMutationLane { gate: Arc::clone(&runtime.async_mutation_gate) }),
        retained_authorizer: Some(Arc::new(move |req: RetainedBotChatRequest| {
            let app_service = app_service.clone();
            Box::pin(async move {
                let audience_id = if req.host_owner { DESKTOP_AUDIENCE_ID.to_owned() } else { req.device_id };
                let access = match req.access {
                    ChatAccess::Read => "read",
                    ChatAccess::Write => "write",
                };
                blocking(move || app_service.authorize_retained_chat(&audience_id, &req.bot_id, &req.chat_id, access))
                    .await
            })
        })),
        durable_sessions: Some(Arc::new(|| true)),
        turn_preflight: None,
        audience: None,
        paused: Some(Arc::new(move |bot_id: String| {
            let pauses = Arc::clone(&pauses);
            Box::pin(async move {
                let paused = blocking(move || pauses.get(&bot_id)).await?.map_err(|e| HostError::msg(e.to_string()))?;
                Ok(paused.is_some())
            })
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};
    use aiden_bots::capability::store::StoreCreateBotPolicyInput;
    use aiden_bots::types::{BotAvatarAppearance, BotCreateInput};

    fn test_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        (tmp, App::new(paths, env))
    }

    fn create_bot(runtime: &DesktopBotRuntime, id: &str, name: &str) {
        runtime
            .bot_store
            .create_with_id(
                id,
                &BotCreateInput {
                    name: name.to_owned(),
                    description: None,
                    instructions: "Help the person.".to_owned(),
                    avatar: BotAvatarAppearance::default(),
                },
            )
            .expect("bot created");
    }

    #[test]
    fn remote_extensions_wire_real_peers_task_webhook_and_persist_the_bot_ledger() {
        let (_tmp, app) = test_app();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot(&runtime, "bot-a", "Alpha");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let extensions = build_remote_bots_extensions(&runtime, None);
            let peers = extensions.peers.clone().expect("peers are served over Remote Access");
            let task_webhook = extensions.task_webhook.clone().expect("task links are served over Remote Access");

            // The Remote peers port answers the real Bot peer settings.
            let settings = peers.settings("bot-a").await.expect("remote peers settings");
            assert_eq!(settings.get("botId").and_then(Value::as_str), Some("bot-a"));
            let catalog = peers.catalog("bot-a").await.expect("remote peers catalog");
            assert_eq!(catalog.get("botId").and_then(Value::as_str), Some("bot-a"));
            let exchanges = peers.exchanges("bot-a").await.expect("remote exchanges");
            assert_eq!(exchanges.get("botId").and_then(Value::as_str), Some("bot-a"));

            // A task link call before the scheduler starts is refused with 404 through the real webhook.
            let admitted = task_webhook.admit("unknown-token", Some("application/json")).await;
            assert!(matches!(admitted, TaskTriggerAdmission::Refused(404)));
            assert_eq!(task_webhook.too_large("unknown-token", None).await, 404);
        });
        drop(rt);

        // The Bot idempotency ledger is durable in the profile dir, version 1 shaped.
        let ledger_path = runtime.profile_dir.join(aiden_remote_host::operations::store::OPERATIONS_FILE);
        assert!(ledger_path.exists(), "the Bot Remote ledger file is created in the profile dir");
        let document =
            aiden_json::parse_bytes(&std::fs::read(&ledger_path).expect("ledger bytes")).expect("ledger json");
        assert_eq!(document.get("version").and_then(Value::as_f64), Some(1.0));
        assert!(document.get("entries").and_then(Value::as_array).is_some());
    }

    #[test]
    fn remote_access_update_with_null_vision_model_clears_it_through_the_real_store() {
        let (_tmp, mut app) = test_app();
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["eyes".to_owned()],
                model_metadata: Some(
                    [(
                        "eyes".to_owned(),
                        aiden_provider_prefs::types::ProviderModelMetadata {
                            source: "provider".to_owned(),
                            vision: Some(true),
                            ..Default::default()
                        },
                    )]
                    .into(),
                ),
                default_model: Some("eyes".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save the local provider");
        app.reload_providers();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot(&runtime, "bot-a", "Alpha");
        let snapshot = runtime.catalog.runtime_snapshot(Some("bot-a"), None, &[]).expect("catalog snapshot");
        let policy_access = serde_json::json!({
            "accessMode": "full",
            "catalogRevision": snapshot.catalog.revision,
            "confirmedForeground": true,
        });
        runtime
            .capability_store
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id: "bot-a",
                catalog: &snapshot.catalog,
                access: &policy_access,
                binding: None,
                model_binding: None,
                vision_model_binding: None,
                assert_current: None,
            })
            .expect("bot policy created");

        let first = runtime.app_service.bot_access("bot-a").expect("initial access");
        let catalog = runtime
            .app_service
            .capability_catalog(DESKTOP_AUDIENCE_ID, Some("bot-a"))
            .expect("the catalog this person chooses from");
        let (provider_id, model_id) = catalog
            .providers
            .iter()
            .find_map(|p| {
                p.models.iter().find(|m| m.supports_images == Some(true)).map(|m| (p.id.clone(), m.id.clone()))
            })
            .expect("the saved model can see images");
        let access = runtime
            .app_service
            .update_bot_access(&UpdateBotAccessInput {
                access: AppBotAccessUpdate {
                    access_mode: "full".to_owned(),
                    catalog_revision: catalog.revision.clone(),
                    confirmed_foreground: Some(true),
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: None,
                    vision_model: Some((provider_id, model_id)),
                },
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: "bot-a".to_owned(),
                expected_revision: first.revision,
                refuse_drifted_grants: None,
                no_wider_than_full: true,
            })
            .expect("a companion vision model is chosen");
        assert!(
            runtime.capability_store.get_bot_vision_model_authority("bot-a").expect("vision authority").is_some(),
            "the Bot has a companion vision model to clear"
        );
        let port = DesktopBotApplicationPort {
            runtime: Arc::clone(&runtime),
            app_service: runtime.app_service.clone(),
            chats: Arc::clone(&runtime.chats),
            async_mutation_gate: Arc::clone(&runtime.async_mutation_gate),
        };
        let change = BotAccessChange {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: "bot-a".to_owned(),
            expected_revision: access.revision.clone(),
            access: json!({
                "accessMode": "full",
                "catalogRevision": catalog.revision,
                "confirmedForeground": true,
                "visionModel": null,
            }),
            no_wider_than_full: true,
        };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let updated = rt.block_on(port.update_bot_access(change)).expect("vision clear update");
        drop(rt);
        assert_eq!(updated.get("botId").and_then(Value::as_str), Some("bot-a"));
        assert_ne!(updated.get("revision").and_then(Value::as_str), Some(access.revision.as_str()));
        assert!(
            runtime.capability_store.get_bot_vision_model_authority("bot-a").expect("vision authority").is_none(),
            "a null visionModel clears the companion vision model"
        );
    }

    const TEST_DEVICE_ID: &str = "dev_test_phone_01";
    const TEST_BEARER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    struct TestPhoneDevices {
        capabilities: Vec<aiden_remote_proto::Capability>,
    }

    impl TestPhoneDevices {
        fn all_bot_capabilities() -> Self {
            Self { capabilities: aiden_remote_proto::Capability::ALL.to_vec() }
        }
    }

    impl aiden_remote_server::devices::Devices for TestPhoneDevices {
        fn authenticate<'a>(
            &'a self,
            credential: &'a str,
        ) -> BoxFut<'a, HostResult<Option<aiden_remote_host::state::registry::AuthenticatedDevice>>> {
            let ok = credential == TEST_BEARER;
            let capabilities = self.capabilities.clone();
            Box::pin(async move {
                Ok(ok.then(|| aiden_remote_host::state::registry::AuthenticatedDevice {
                    id: TEST_DEVICE_ID.to_owned(),
                    name: "Test Phone".to_owned(),
                    device_type: aiden_remote_host::state::document::DeviceType::Iphone,
                    capabilities,
                    accepts_bot_capabilities: true,
                    accepts_progress_capabilities: true,
                    revoked: false,
                }))
            })
        }

        fn acquire(
            &self,
            _device_id: &str,
            _tracks_mutation: bool,
        ) -> HostResult<aiden_remote_server::devices::Authorization> {
            Ok(Box::new(()))
        }

        fn update_device_name<'a>(
            &'a self,
            _device_id: &'a str,
            name: &'a str,
        ) -> BoxFut<'a, HostResult<Option<String>>> {
            let name = name.to_owned();
            Box::pin(async move { Ok(Some(name)) })
        }

        fn upgrade_capabilities<'a>(
            &'a self,
            _device_id: &'a str,
            _accepts: &'a [String],
        ) -> BoxFut<'a, HostResult<Option<Vec<aiden_remote_proto::Capability>>>> {
            let capabilities = self.capabilities.clone();
            Box::pin(async move { Ok(Some(capabilities)) })
        }
    }

    fn build_test_router(runtime: &Arc<DesktopBotRuntime>) -> aiden_remote_server::router::Router {
        build_test_router_with(runtime, None)
    }

    fn build_test_router_with(
        runtime: &Arc<DesktopBotRuntime>,
        spending: Option<Arc<SpendingService>>,
    ) -> aiden_remote_server::router::Router {
        let deps = aiden_remote_server::router::RouterDeps {
            instance_id: "inst_test_desktop".to_owned(),
            display_name: Arc::new(|| "Test Mac".to_owned()),
            app_version: "0.5.0-test".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: "darwin",
            host_kind: "desktop",
            connection_mode: Arc::new(|| "lan".to_owned()),
            devices: Arc::new(TestPhoneDevices::all_bot_capabilities()),
            pairing: None,
            chats: None,
            streams: None,
            workspaces: None,
            models: None,
            usage: None,
            now: {
                let clock = Arc::clone(&runtime.tool_ctx.clock);
                Arc::new(move || clock.now_ms())
            },
            random: Arc::new(aiden_remote_crypto::OsRandom),
            log: Arc::new(|_| {}),
            sse: aiden_remote_server::sse::SseTiming::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let extensions = aiden_remote_server::router::RouterExtensions {
            all_legacy_capabilities: true,
            opt_ins: aiden_remote_proto::Capability::ALL.to_vec(),
            bots: build_remote_bots_extensions(runtime, spending),
            ..aiden_remote_server::router::RouterExtensions::default()
        };
        aiden_remote_server::router::Router::new(deps).with_extensions(extensions)
    }

    async fn router_call(
        router: &aiden_remote_server::router::Router,
        method: &str,
        subpath: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (u16, serde_json::Value) {
        let target = format!("{}{subpath}", aiden_remote_proto::BASE_PATH);
        let mut req = aiden_remote_server::router::Request::new(method, &target)
            .header("aiden-protocol-version", "1")
            .header("authorization", &format!("Bearer {TEST_BEARER}"));
        for (name, value) in headers {
            req = req.header(name, value);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let reply = router.handle(req).await;
        let parsed = match reply.body {
            aiden_remote_server::http::ReplyBody::Empty => serde_json::Value::Null,
            aiden_remote_server::http::ReplyBody::Full(bytes) => {
                serde_json::from_slice(&bytes).expect("valid JSON response body")
            }
            other => panic!("unexpected reply body: {other:?}"),
        };
        (reply.status, parsed)
    }

    fn seed_local_provider(app: &mut App) {
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:local-test".to_owned(),
                kind: "openai".to_owned(),
                label: "Local Test".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save local provider");
        app.reload_providers();
    }

    fn create_bot_with_policy(runtime: &DesktopBotRuntime, id: &str, name: &str) {
        let catalog = runtime.app_service.capability_catalog(DESKTOP_AUDIENCE_ID, None).expect("capability catalog");
        runtime
            .app_service
            .create_bot(CreateBotApplicationInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: Some(id.to_owned()),
                bot: BotCreateInput {
                    name: name.to_owned(),
                    description: None,
                    instructions: "Help the person.".to_owned(),
                    avatar: BotAvatarAppearance::default(),
                },
                access: Some(AppBotAccessUpdate {
                    access_mode: "full".to_owned(),
                    catalog_revision: catalog.revision,
                    confirmed_foreground: Some(true),
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: None,
                    vision_model: None,
                }),
                grant_full_web_search: true,
                preset_id: None,
                source: None,
            })
            .expect("bot created through application service");
    }

    #[test]
    fn remote_router_wires_all_session_ports_and_finish_on_mac_handoffs() {
        let (_tmp, mut app) = test_app();
        seed_local_provider(&mut app);
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot_with_policy(&runtime, "bot-a", "Alpha");

        let extensions = build_remote_bots_extensions(&runtime, None);
        let sessions = extensions.sessions.as_ref().expect("sessions wired");
        let bots = extensions.bots.as_ref().expect("bots wired");
        assert!(sessions.supports_handoffs(), "handoffs and open-on-mac must be wired");
        assert!(sessions.supports_memory(), "memory must be wired");
        assert!(sessions.supports_routines(), "routines must be wired");
        assert!(sessions.supports_proactive(), "proposals + notifications + routines must be wired");
        assert!(sessions.supports_presets(), "presets must be wired");
        assert!(sessions.supports_templates(), "templates must be wired");
        assert!(sessions.supports_access_requests(), "access requests must be wired");
        assert!(sessions.supports_issues(), "issues must be wired");
        assert!(sessions.supports_attachments(), "attachments must be wired");
        assert!(sessions.supports_settings_changes(), "settings changes must be wired");
        assert!(sessions.supports_suggestions(), "suggestions must be wired");
        assert!(sessions.supports_connection_requests(), "connection requests must be wired");
        assert!(sessions.supports_activity(), "activity must be wired");
        assert!(bots.supports_delete(), "delete bot must be wired");
        assert!(bots.supports_avatars(), "avatars must be wired");
        assert!(bots.supports_bot_messaging(), "bot messaging switch must be wired");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let router = build_test_router(&runtime);

            // 1. Standard hand-off "Finish on your Mac" focuses the Bot's chat (200, never 404).
            let wait_id = "wait-handoff-mac-1";
            let wait_fut = runtime.handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
                bot_id: "bot-a".to_owned(),
                wait_id: wait_id.to_owned(),
                tool_call_id: "call-1".to_owned(),
                kind: aiden_bot_runtime::contracts::BotHandoffKind::Action,
                action: "Approve the checkout".to_owned(),
                why: Some("Needs your click.".to_owned()),
                open: None,
                origin: None,
                target: None,
                source: aiden_bot_runtime::contracts::BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: None,
            });
            let (status, body) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/handoffs/{wait_id}/open-on-mac"),
                &[("idempotency-key", "handoff-open-mac-key-0001")],
                Some(json!({})),
            )
            .await;
            assert_eq!(status, 200, "Finish on your Mac must succeed, got: {body:?}");
            assert_eq!(body.get("waitId").and_then(serde_json::Value::as_str), Some(wait_id));
            assert_eq!(body.get("opened").and_then(serde_json::Value::as_bool), Some(true));
            assert!(
                runtime
                    .services
                    .take_navigation()
                    .iter()
                    .any(|nav| matches!(nav, crate::bots::tools::BotNavigation::Chat(id) if id == "bot-a")),
                "Finish on your Mac must bring the Bot chat forward"
            );

            // Answer the hand-off from the phone too.
            let (status, answer_body) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/handoffs/{wait_id}/answer"),
                &[("idempotency-key", "handoff-answer-key-0001")],
                Some(json!({ "outcome": "done" })),
            )
            .await;
            assert_eq!(status, 200, "handoff answer: {answer_body:?}");
            let decision = wait_fut.await.expect("handoff resolved");
            assert_eq!(decision.outcome, aiden_bot_runtime::contracts::BotHandoffOutcome::Done);

            // 2. Browser-targeted sign-in hand-off invokes the desktop browser handoff opener.
            let browser_opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = Arc::clone(&browser_opened);
            runtime.services.set_browser_handoff_opener(Some(Arc::new(move |_bot, _wait, _url, _hold, _owner| {
                let flag = Arc::clone(&flag);
                Box::pin(async move {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(true)
                })
            })));
            let sign_in_wait = "wait-signin-mac-2";
            let sign_in_fut = runtime.handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
                bot_id: "bot-a".to_owned(),
                wait_id: sign_in_wait.to_owned(),
                tool_call_id: "call-2".to_owned(),
                kind: aiden_bot_runtime::contracts::BotHandoffKind::SignIn,
                action: "Sign in to example.com".to_owned(),
                why: None,
                open: Some(aiden_bot_runtime::contracts::HandoffOpenUrl {
                    url: "https://example.com/login".to_owned(),
                }),
                origin: Some("https://example.com".to_owned()),
                target: Some(aiden_bot_runtime::contracts::BotHandoffTarget::Browser),
                source: aiden_bot_runtime::contracts::BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: None,
            });
            let (status, body) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/handoffs/{sign_in_wait}/open-on-mac"),
                &[("idempotency-key", "handoff-signin-mac-0002")],
                Some(json!({})),
            )
            .await;
            assert_eq!(status, 200, "sign-in Finish on your Mac: {body:?}");
            assert_eq!(body.get("opened").and_then(serde_json::Value::as_bool), Some(true));
            assert!(browser_opened.load(std::sync::atomic::Ordering::SeqCst), "browser handoff opener must run");
            let answered = runtime.handoffs.answer("bot-a", sign_in_wait, &serde_json::json!({ "outcome": "skipped" }));
            assert_eq!(answered, aiden_bot_runtime::bot_handoffs::BotHandoffAnswerOutcome::Answered);
            sign_in_fut.await.expect("the answer settles the waiting sign-in");

            // 3. Pause and unpause through the router.
            let (status, paused) = router_call(
                &router,
                "POST",
                "/bots/bot-a/pause",
                &[("idempotency-key", "bot-pause-key-0001")],
                Some(json!({})),
            )
            .await;
            assert_eq!(status, 200, "pause failed: {paused:?}");
            assert!(runtime.pause_store.get("bot-a").expect("pause read").is_some());
            let (status, unpaused) = router_call(
                &router,
                "DELETE",
                "/bots/bot-a/pause",
                &[("idempotency-key", "bot-unpause-key-0001")],
                None,
            )
            .await;
            assert_eq!(status, 200, "unpause failed: {unpaused:?}");
            assert!(runtime.pause_store.get("bot-a").expect("pause read").is_none());
        });
    }

    #[test]
    fn remote_router_memory_get_and_edit_replace_remove_clear() {
        let (_tmp, mut app) = test_app();
        seed_local_provider(&mut app);
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot_with_policy(&runtime, "bot-a", "Alpha");
        runtime
            .memory
            .apply(
                "bot-a",
                BotMemoryTarget::User,
                &[aiden_bots::memory::BotMemoryOperation::Add { content: "Prefers concise updates.".to_owned() }],
                &aiden_bots::memory::BotMemoryApplyOptions::default(),
            )
            .expect("seed memory");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let router = build_test_router(&runtime);
            let (status, view) = router_call(&router, "GET", "/bots/bot-a/memory", &[], None).await;
            assert_eq!(status, 200, "GET memory: {view:?}");
            let entry_id = view["user"]["entries"][0]["id"].as_str().expect("entry id").to_owned();
            assert_eq!(view["user"]["entries"][0]["text"].as_str(), Some("Prefers concise updates."));

            let (status, replaced) = router_call(
                &router,
                "POST",
                "/bots/bot-a/memory/edits",
                &[("idempotency-key", "mem-edit-replace-0001")],
                Some(json!({
                    "edit": { "kind": "replace", "target": "user", "entryId": entry_id, "text": "Prefers short bullet points." }
                })),
            )
            .await;
            assert_eq!(status, 200, "replace memory: {replaced:?}");
            let new_id = replaced["view"]["user"]["entries"][0]["id"].as_str().expect("replaced id").to_owned();
            assert_eq!(replaced["view"]["user"]["entries"][0]["text"].as_str(), Some("Prefers short bullet points."));

            let (status, removed) = router_call(
                &router,
                "POST",
                "/bots/bot-a/memory/edits",
                &[("idempotency-key", "mem-edit-remove-0002")],
                Some(json!({ "edit": { "kind": "remove", "target": "user", "entryId": new_id } })),
            )
            .await;
            assert_eq!(status, 200, "remove memory: {removed:?}");
            assert!(removed["view"]["user"]["entries"].as_array().expect("entries").is_empty());

            let (status, cleared) = router_call(
                &router,
                "POST",
                "/bots/bot-a/memory/edits",
                &[("idempotency-key", "mem-edit-clear-0003")],
                Some(json!({ "edit": { "kind": "clear" } })),
            )
            .await;
            assert_eq!(status, 200, "clear memory: {cleared:?}");
            assert!(BotMemoryService::view(runtime.memory.as_ref(), "bot-a").expect("view").user.entries.is_empty());
        });
    }

    #[test]
    fn remote_router_routines_proposals_suggestions_lessons_and_settings_changes() {
        let (_tmp, mut app) = test_app();
        seed_local_provider(&mut app);
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot_with_policy(&runtime, "bot-a", "Alpha");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let _entered = rt.enter();
        let _host = crate::bots::routine_events::ensure_desktop_bot_routines(&mut app).expect("desktop routine host");
        drop(_entered);
        rt.block_on(async {
            let router = build_test_router(&runtime);

            // 1. Routines suggestions & notifications feed before any routines exist.
            let (status, suggestions) = router_call(&router, "GET", "/bots/bot-a/routine-suggestions", &[], None).await;
            assert_eq!(status, 200, "routine suggestions: {suggestions:?}");
            assert_eq!(suggestions["suggestions"][0]["id"].as_str(), Some("daily-check-in"));

            let (status, feed) = router_call(&router, "GET", "/bots/routine-notifications", &[], None).await;
            assert_eq!(status, 200, "routine notifications: {feed:?}");
            assert!(feed["notifications"].as_array().is_some());

            // 2. Routines CRUD: create, list, update, delete.
            let (status, created) = router_call(
                &router,
                "POST",
                "/bots/bot-a/routines",
                &[("idempotency-key", "routine-create-key-0001")],
                Some(json!({
                    "name": "Morning check",
                    "message": "Share my top priorities.",
                    "schedule": { "kind": "daily", "time": "08:30" },
                    "timezone": "UTC",
                })),
            )
            .await;
            assert_eq!(status, 201, "create routine: {created:?}");
            let routine_id = created["id"].as_str().expect("routine id").to_owned();
            let rev1 = created["revision"].as_str().expect("revision").to_owned();

            let (status, listed) = router_call(&router, "GET", "/bots/bot-a/routines", &[], None).await;
            assert_eq!(status, 200, "list routines: {listed:?}");
            assert_eq!(listed["routines"].as_array().expect("routines").len(), 1);

            let (status, updated) = router_call(
                &router,
                "PATCH",
                &format!("/bots/bot-a/routines/{routine_id}"),
                &[("if-match", &rev1)],
                Some(json!({ "name": "Evening check", "enabled": false })),
            )
            .await;
            assert_eq!(status, 200, "update routine: {updated:?}");
            assert_eq!(updated["name"].as_str(), Some("Evening check"));
            assert_eq!(updated["enabled"].as_bool(), Some(false));
            let rev2 = updated["revision"].as_str().expect("updated revision").to_owned();

            let (status, _) = router_call(
                &router,
                "DELETE",
                &format!("/bots/bot-a/routines/{routine_id}"),
                &[("if-match", &rev2)],
                None,
            )
            .await;
            assert_eq!(status, 204, "delete routine");

            // 3. Routine proposals: propose -> accept through Router creates real routine.
            let proposed = runtime
                .services
                .routine_proposals
                .propose(
                    "bot-a",
                    aiden_bots::routine_proposals::BotRoutineProposalInput {
                        name: "Friday recap".to_owned(),
                        prompt: "Summarize the week.".to_owned(),
                        schedule: Some(serde_json::json!({ "kind": "weekly", "days": [5], "time": "16:00" })),
                        trigger: None,
                        reason: Some("Helpful weekly wrap-up.".to_owned()),
                        requested: true,
                        ..Default::default()
                    },
                )
                .expect("propose routine");
            let proposal_id = match proposed {
                aiden_bots::routine_proposals::BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
                other => panic!("expected Ok proposal, got {other:?}"),
            };
            let (status, answered) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/routine-proposals/{proposal_id}/respond"),
                &[("idempotency-key", "routine-proposal-accept-001")],
                Some(json!({ "decision": "accept" })),
            )
            .await;
            assert_eq!(status, 200, "accept routine proposal: {answered:?}");
            assert_eq!(answered["status"].as_str(), Some("accepted"));
            assert!(answered["routineId"].as_str().is_some(), "accepted proposal must create a routine");

            // Missing proposal returns domain 404 routine_proposal_not_found (wired, not endpoint unavailable).
            let (status, missing) = router_call(
                &router,
                "POST",
                "/bots/bot-a/routine-proposals/00000000-0000-4000-8000-000000000000/respond",
                &[("idempotency-key", "routine-proposal-miss-002")],
                Some(json!({ "decision": "dismiss" })),
            )
            .await;
            assert_eq!(status, 404, "missing routine proposal: {missing:?}");
            assert_eq!(missing["error"]["code"].as_str(), Some("routine_proposal_not_found"));

            // 4. Skill proposals: propose -> dismiss through Router.
            let skill_proposed = runtime
                .services
                .skill_proposals
                .propose(
                    "bot-a",
                    &aiden_bots::skills::BotSkillDraft {
                        name: "weekly-triage".to_owned(),
                        description: "Use when triaging weekly status updates.".to_owned(),
                        instructions: "Group updates into done, blocked, and next.".to_owned(),
                    },
                    Some("Saves time every Friday."),
                )
                .expect("propose skill");
            let skill_proposal_id = match skill_proposed {
                aiden_bots::skills::BotSkillProposeOutcome::Ok { proposal_id, .. } => proposal_id,
                other => panic!("expected Ok skill proposal, got {other:?}"),
            };
            let (status, skill_ans) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/skill-proposals/{skill_proposal_id}/respond"),
                &[],
                Some(json!({ "decision": "dismiss" })),
            )
            .await;
            assert_eq!(status, 200, "skill proposal respond: {skill_ans:?}");
            assert_eq!(skill_ans["status"].as_str(), Some("dismissed"));

            // 5. Lessons respond, remove, and learning undo through Router.
            let added = runtime
                .services
                .lessons
                .add(
                    "bot-a",
                    aiden_bots::lessons::BotLessonAddInput {
                        scope: aiden_bots::lessons::BotLessonScope::Bot,
                        cue: "When summarizing tasks".to_owned(),
                        lesson: "Put blockers first.".to_owned(),
                        component: "output_format".to_owned(),
                        evidence: vec!["entry-1".to_owned()],
                        verdict: "helped".to_owned(),
                        source: "correction".to_owned(),
                        status: aiden_bots::lessons::BotLessonStatus::Proposed,
                        retires: None,
                    },
                )
                .expect("add lesson");
            let lesson_id = match added {
                aiden_bots::lessons::BotLessonAddOutcome::Added { lesson, .. } => lesson.id,
                other => panic!("expected added lesson, got {other:?}"),
            };
            let (status, kept) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/lessons/{lesson_id}/respond"),
                &[],
                Some(json!({ "decision": "keep" })),
            )
            .await;
            assert_eq!(status, 200, "lesson respond: {kept:?}");
            assert_eq!(kept["status"].as_str(), Some("active"));

            let (status, removed) =
                router_call(&router, "POST", &format!("/bots/bot-a/lessons/{lesson_id}/remove"), &[], Some(json!({})))
                    .await;
            assert_eq!(status, 200, "lesson remove: {removed:?}");
            assert_eq!(removed["status"].as_str(), Some("retired"));

            let history = runtime.services.learning_history.list("bot-a").expect("learning history");
            let change_id = history.first().expect("recorded removal change").id.clone();
            let (status, undone) =
                router_call(&router, "POST", &format!("/bots/bot-a/learning/{change_id}/undo"), &[], Some(json!({})))
                    .await;
            assert_eq!(status, 200, "learning undo: {undone:?}");
            assert_eq!(undone["undone"].as_bool(), Some(true));

            // 6. Settings change endpoint is wired (409 already-answered, not 404 endpoint unavailable).
            let (status, settings_resp) = router_call(
                &router,
                "POST",
                "/bots/bot-a/settings-changes/chg-12345678/respond",
                &[],
                Some(json!({ "decision": "dismiss" })),
            )
            .await;
            assert_eq!(status, 409, "settings change must hit real service, not 404: {settings_resp:?}");
        });
    }

    #[test]
    fn remote_router_presets_templates_access_requests_issues_attachments_and_isolation() {
        let (tmp, mut app) = test_app();
        seed_local_provider(&mut app);
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        app.services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
        create_bot_with_policy(&runtime, "bot-a", "Alpha");
        create_bot_with_policy(&runtime, "bot-b", "Beta");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let router = build_test_router(&runtime);

            // 1. Presets & templates + idempotent create-from-preset.
            let (status, presets) = router_call(&router, "GET", "/bot-presets", &[], None).await;
            assert_eq!(status, 200, "GET /bot-presets: {presets:?}");
            assert!(
                presets["presets"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["id"] == "inbox-helper" && r["version"].is_number())),
                "templates must expose built-in presets with version"
            );

            let (status, first) = router_call(
                &router,
                "POST",
                "/bots/from-preset",
                &[("idempotency-key", "preset-create-key-0001")],
                Some(json!({ "presetId": "inbox-helper", "version": 1 })),
            )
            .await;
            assert_eq!(status, 201, "create from preset: {first:?}");
            assert_eq!(first["created"].as_bool(), Some(true));
            let created_id = first["bot"]["id"].as_str().expect("created preset bot id").to_owned();

            let (status, second) = router_call(
                &router,
                "POST",
                "/bots/from-preset",
                &[("idempotency-key", "preset-create-key-0002")],
                Some(json!({ "presetId": "inbox-helper", "version": 1 })),
            )
            .await;
            assert_eq!(status, 200, "repeat preset returns existing bot: {second:?}");
            assert_eq!(second["created"].as_bool(), Some(false));
            assert_eq!(second["bot"]["id"].as_str(), Some(created_id.as_str()));

            let (status, templates_after) = router_call(&router, "GET", "/bot-presets", &[], None).await;
            assert_eq!(status, 200);
            let inbox_row = templates_after["presets"]
                .as_array()
                .expect("presets")
                .iter()
                .find(|r| r["id"] == "inbox-helper")
                .expect("inbox-helper row");
            assert_eq!(inbox_row["existingBotId"].as_str(), Some(created_id.as_str()));

            // 2. Access requests: ask -> answer "once" through Router grants run access.
            let policy_rev = runtime.capability_store.get_bot_policy("bot-a").expect("policy").revision;
            let now_ms = runtime.tool_ctx.clock.now_ms();
            let ask_folder = tmp.path().join("shared-notes");
            std::fs::create_dir_all(&ask_folder).expect("create ask folder");
            let ask_root = ask_folder.to_string_lossy().to_string();
            let access_fut = runtime.services.access_requests.request(
                aiden_bot_runtime::bot_access_requests::BotAccessRequestInput {
                    bot_id: "bot-a".to_owned(),
                    tool_call_id: "call-access-1".to_owned(),
                    logical_request_id: "req-access-1".to_owned(),
                    target: BotAccessTarget::Folder,
                    label: "shared-notes".to_owned(),
                    place: Some("~/shared-notes".to_owned()),
                    why: "Read notes for the summary.".to_owned(),
                    choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
                    approval_count: None,
                    authorization: aiden_bot_runtime::contracts::BotAccessAuthorization {
                        policy_revision: policy_rev,
                        request_ids: vec!["req-access-1".to_owned()],
                        target: BotAccessTarget::Folder,
                        root: ask_root.clone(),
                        identity: Some(aiden_bots::plans::model::AccessIdentity {
                            device: "1".to_owned(),
                            inode: "2".to_owned(),
                        }),
                        root_id: None,
                        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
                        inventory_revision: None,
                    },
                    grant: None,
                    owner: Some(BotAccessOwner {
                        signal: aiden_bot_runtime::error::BotSignal::new(),
                        deadline: now_ms + 60_000,
                        validate: Arc::new(|| Box::pin(async { Ok(()) })),
                    }),
                    signal: None,
                },
            );
            let pending_access = runtime.services.access_requests.pending(Some("bot-a"));
            let access_wait_id = pending_access.first().expect("pending access prompt").wait_id.clone();
            let (status, access_receipt) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/access-requests/{access_wait_id}/answer"),
                &[("idempotency-key", "access-answer-key-0001")],
                Some(json!({ "choice": "once" })),
            )
            .await;
            assert_eq!(status, 200, "answer access request: {access_receipt:?}");
            assert_eq!(access_receipt["answered"].as_bool(), Some(true));
            let access_decision = access_fut.await.expect("access resolved");
            assert_eq!(access_decision.choice, BotAccessChoice::Once);

            // 3. Issues: raise -> visible on session -> act settles it.
            let raised = runtime
                .services
                .issues
                .raise(&aiden_bots::issues::BotIssueRaise {
                    bot_id: "bot-a".to_owned(),
                    kind: BotIssueKind::RunStalled,
                    dedupe_key: "run_stalled".to_owned(),
                    title: "Still working?".to_owned(),
                    body: "This task has been quiet for a while.".to_owned(),
                    routine_id: None,
                    access: None,
                    actions: vec![DomainBotIssueAction::KeepWaiting, DomainBotIssueAction::StopRun],
                    quiet: true,
                })
                .expect("raise issue");
            let (status, session_view) = router_call(&router, "GET", "/bots/bot-a/session", &[], None).await;
            assert_eq!(status, 200, "GET session: {session_view:?}");
            assert!(
                session_view["issues"].as_array().is_some_and(|rows| rows.iter().any(|r| r["id"] == raised.id)),
                "open issue must project onto remote session"
            );
            let (status, acted) = router_call(
                &router,
                "POST",
                &format!("/bots/bot-a/issues/{}/act", raised.id),
                &[("idempotency-key", "issue-act-key-0001")],
                Some(json!({ "action": { "kind": "keep_waiting" } })),
            )
            .await;
            assert_eq!(status, 200, "act issue: {acted:?}");
            assert_eq!(acted["result"].as_str(), Some("done"));
            assert!(runtime.services.issues.list("bot-a", true).expect("open issues").is_empty());

            // 4. Attachments upload/remove, cross-Bot isolation, and path-traversal refusal.
            let (status, staged) = router_call(
                &router,
                "POST",
                "/bots/bot-a/attachments",
                &[],
                Some(json!({
                    "name": "notes.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "text": "Hello from phone"
                })),
            )
            .await;
            assert_eq!(status, 201, "upload attachment: {staged:?}");
            let att_id = staged["id"].as_str().expect("attachment handle").to_owned();
            assert!(att_id.starts_with("att_"));

            // Another Bot cannot delete bot-a's staged attachment.
            let (status, cross_err) =
                router_call(&router, "DELETE", &format!("/bots/bot-b/attachments/{att_id}"), &[], None).await;
            assert_eq!(status, 409, "cross-Bot attachment delete must be refused: {cross_err:?}");
            assert_eq!(cross_err["error"]["code"].as_str(), Some("handle_invalid"));

            // Traversal names are rejected before staging.
            let (status, _) = router_call(
                &router,
                "POST",
                "/bots/bot-a/attachments",
                &[],
                Some(json!({
                    "name": "../secret.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "text": "nope"
                })),
            )
            .await;
            assert_eq!(status, 400, "path traversal attachment name must be rejected");

            // Owning Bot can delete its own attachment.
            let (status, _) =
                router_call(&router, "DELETE", &format!("/bots/bot-a/attachments/{att_id}"), &[], None).await;
            assert_eq!(status, 204, "remove attachment");

            // 5. Bot folder file isolation: files route only exposes files inside bot-a's managed home.
            let chat = runtime
                .app_service
                .create_chat(&CreateBotChatInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: "bot-a".to_owned(),
                    provider_id: None,
                    model: None,
                    chat_id: None,
                    assert_current: None,
                })
                .expect("canonical chat");
            let home = std::path::PathBuf::from(runtime.managed_workspace.resolve("bot-a").expect("home").home_path);
            std::fs::write(home.join("allowed.txt"), "inside-home").expect("write allowed file");
            std::fs::write(tmp.path().join("outside-secret.txt"), "do-not-leak").expect("write outside file");
            let (status, files_list) =
                router_call(&router, "GET", &format!("/bot-conversations/{}/files", chat.id), &[], None).await;
            assert_eq!(status, 200, "list bot files: {files_list:?}");
            let entries = files_list["entries"].as_array().expect("file entries");
            assert!(
                entries.iter().any(|e| e["displayPath"].as_str() == Some("allowed.txt")),
                "allowed file in Bot home must appear: {files_list:?}"
            );
            assert!(
                !entries.iter().any(|e| e["displayPath"].as_str().is_some_and(|p| p.contains("outside-secret"))),
                "outside file must never appear: {files_list:?}"
            );

            // 6. Connection request focuses Bot chat (zero OS banners) & messaging switch persists.
            let (status, conn_req) = router_call(
                &router,
                "POST",
                "/bots/bot-a/connection-requests",
                &[("idempotency-key", "conn-req-key-0001")],
                Some(json!({ "pluginId": "gmail" })),
            )
            .await;
            assert_eq!(status, 200, "connection request: {conn_req:?}");
            assert_eq!(conn_req["status"].as_str(), Some("sent"));
            assert!(
                runtime.services.recorded_banners().is_empty(),
                "remote connection request must not show OS banners"
            );

            let (status, msg_off) =
                router_call(&router, "PUT", "/bots/messaging", &[], Some(json!({ "enabled": false }))).await;
            assert_eq!(status, 200, "PUT /bots/messaging: {msg_off:?}");
            assert_eq!(msg_off["enabled"].as_bool(), Some(false));
            assert!(!bots_may_message(&runtime.tool_ctx.stores));
        });
    }

    fn bot_app() -> (tempfile::TempDir, App, Arc<DesktopBotRuntime>) {
        let (tmp, mut app) = test_app();
        seed_local_provider(&mut app);
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        app.services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
        create_bot_with_policy(&runtime, "bot-a", "Alpha");
        (tmp, app, runtime)
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt")
    }

    #[test]
    fn a_template_tapped_on_both_devices_makes_one_bot_with_its_routine_off() {
        let (_tmp, mut app, runtime) = bot_app();
        let rt = test_runtime();
        let entered = rt.enter();
        let _host = crate::bots::routine_events::ensure_desktop_bot_routines(&mut app).expect("desktop routine host");
        drop(entered);
        let template = aiden_bot_runtime::bot_starter::BOT_PRESETS
            .iter()
            .find(|preset| preset.suggested_routine.is_some())
            .expect("a template with a routine");
        rt.block_on(async {
            let router = build_test_router(&runtime);
            let before = runtime.bot_store.list().expect("bots").len();
            let body = json!({ "presetId": template.id, "version": f64::from(template.version) });
            let phone = router_call(
                &router,
                "POST",
                "/bots/from-preset",
                &[("idempotency-key", "preset-both-devices-01")],
                Some(body),
            );
            let options = BotStartOptions { version: Some(template.version), ..BotStartOptions::default() };
            let starter = shared_starter(&runtime).starter;
            let ((status, answer), window) = tokio::join!(phone, starter.start_from_preset(template.id, options));
            assert!(matches!(status, 200 | 201), "create from preset: {answer:?}");
            let bot_id = window.expect("the window gets the Bot too").bot.id;
            assert_eq!(answer["bot"]["id"].as_str(), Some(bot_id.as_str()));
            assert_eq!(runtime.bot_store.list().expect("bots").len(), before + 1);

            let (status, listed) = router_call(&router, "GET", &format!("/bots/{bot_id}/routines"), &[], None).await;
            assert_eq!(status, 200, "routines: {listed:?}");
            let routines = listed["routines"].as_array().expect("routines");
            assert_eq!(routines.len(), 1, "the template brings its routine: {listed:?}");
            assert_eq!(routines[0]["enabled"].as_bool(), Some(false), "it stays off until the person turns it on");
        });
    }

    #[test]
    fn a_bot_a_phone_makes_from_a_template_is_not_given_web_search() {
        let (_tmp, _app, runtime) = bot_app();
        test_runtime().block_on(async {
            let router = build_test_router(&runtime);
            let (status, made) = router_call(
                &router,
                "POST",
                "/bots/from-preset",
                &[("idempotency-key", "preset-web-search-0001")],
                Some(json!({ "presetId": "inbox-helper", "version": 1 })),
            )
            .await;
            assert_eq!(status, 201, "create from preset: {made:?}");
            let bot_id = made["bot"]["id"].as_str().expect("bot id").to_owned();
            assert!(
                !runtime.capability_store.get_bot_web_search_enabled(&bot_id).expect("web search"),
                "only the person at this computer is told about web search"
            );

            let (status, stale) = router_call(
                &router,
                "POST",
                "/bots/from-preset",
                &[("idempotency-key", "preset-version-big-0001")],
                Some(json!({ "presetId": "meal-planner", "version": 4294967296.0 })),
            )
            .await;
            assert!(status >= 400, "a version this app never had is refused: {stale:?}");
        });
    }

    #[test]
    fn stop_from_the_window_or_a_phone_reaches_everything_that_follows_the_bot() {
        use aiden_bot_runtime::live_projection::BotTurnIntent;
        let (_tmp, app, runtime) = bot_app();
        let seen: Arc<std::sync::Mutex<Vec<(String, BotTurnIntent)>>> = Arc::default();
        let heard = Arc::clone(&seen);
        drop(runtime.live_turn_intents.on_intent(Arc::new(move |bot_id, intent| {
            heard.lock().expect("heard").push((bot_id.to_owned(), intent));
            Ok(())
        })));
        let stops = || seen.lock().expect("heard").iter().filter(|(_, i)| *i == BotTurnIntent::Stopping).count();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("rt");
        rt.block_on(async {
            let router = build_test_router(&runtime);
            let (status, stopped) = router_call(
                &router,
                "POST",
                "/bots/bot-a/stop",
                &[("idempotency-key", "bot-stop-from-phone-01")],
                Some(json!({})),
            )
            .await;
            assert_eq!(status, 200, "stop: {stopped:?}");
        });
        assert_eq!(stops(), 1, "a phone's Stop is announced");

        app.services.bots.start(rt.handle().clone());
        app.services.bots.stop_bot_async("bot-a");
        for _ in 0..1000 {
            if stops() == 2 {
                break;
            }
            // Real workers, so a real (short) wait.
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
        assert_eq!(stops(), 2, "the window's Stop is announced");
        app.services.bots.shutdown();
    }

    #[test]
    fn a_phone_reads_the_routine_models_resume_status_conversations_and_spending() {
        let (_tmp, mut app, runtime) = bot_app();
        let rt = test_runtime();
        let entered = rt.enter();
        let host = crate::bots::routine_events::ensure_desktop_bot_routines(&mut app).expect("desktop routine host");
        drop(entered);
        let spending = Arc::clone(&app.services.limits.spending);
        rt.block_on(async {
            let scheduled = host
                .routines()
                .create(BotRoutineCreateInput {
                    bot_id: "bot-a".to_owned(),
                    name: "Morning check".to_owned(),
                    schedule: BotRoutineSchedule::Daily { time: "08:30".to_owned() },
                    prompt: "Share my priorities.".to_owned(),
                    timezone: Some("UTC".to_owned()),
                    source_proposal_id: None,
                    wake_up: None,
                    enabled: Some(false),
                })
                .expect("scheduled routine");
            let event = runtime
                .event_routines
                .create(
                    "bot-a",
                    aiden_bot_routine_events::store::BotEventRoutineCreateInput {
                        id: None,
                        name: "New file".to_owned(),
                        prompt: "Read it.".to_owned(),
                        trigger: serde_json::json!({ "kind": "file_change", "folder": "Inbox" }),
                        enabled: Some(false),
                        connector: None,
                        source_proposal_id: None,
                    },
                    None,
                    None,
                )
                .await
                .expect("event routine")
                .routine;

            let router = build_test_router_with(&runtime, Some(spending));
            let (status, models) = router_call(&router, "GET", "/bots/bot-a/routine-models", &[], None).await;
            assert_eq!(status, 200, "routine models: {models:?}");
            assert_eq!(
                models,
                serde_json::json!({ "botId": "bot-a", "routines": [
                    { "id": scheduled.id, "name": "Morning check", "kind": "scheduled" },
                    { "id": event.id, "name": "New file", "kind": "event" },
                ] })
            );

            let (status, resume) = router_call(&router, "GET", "/bots/bot-a/routine-resume-status", &[], None).await;
            assert_eq!(status, 200, "resume status: {resume:?}");
            assert_eq!(resume, serde_json::json!({ "requiresUnknownCostAcknowledgement": false }));

            let (status, spent) = router_call(&router, "GET", "/spending/bots", &[], None).await;
            assert_eq!(status, 200, "spending by Bot: {spent:?}");
            let (status, gone) = router_call(&router, "GET", "/bots/bot-gone/spending", &[], None).await;
            assert_eq!(status, 404, "spending of a deleted Bot: {gone:?}");

            let access = runtime.app_service.capability_catalog(TEST_DEVICE_ID, Some("bot-a")).expect("phone catalog");
            let provider = access.providers.iter().find(|p| p.available).expect("a provider");
            let model = provider.models.iter().find(|m| m.available).expect("a model");
            // Asked first: once the Bot has its chat, that chat is the answer to any request.
            let (status, refused) = router_call(
                &router,
                "POST",
                "/bots/bot-a/chats",
                &[("idempotency-key", "bot-chat-with-model-02")],
                Some(json!({ "providerId": provider.id.as_str(), "modelId": "not-listed" })),
            )
            .await;
            assert_eq!(status, 409, "a model that isn't listed: {refused:?}");
            let (status, chat) = router_call(
                &router,
                "POST",
                "/bots/bot-a/chats",
                &[("idempotency-key", "bot-chat-with-model-01")],
                Some(json!({ "providerId": provider.id.as_str(), "modelId": model.id.as_str() })),
            )
            .await;
            assert!(matches!(status, 200 | 201), "a chat with the model the phone picked: {chat:?}");

            let (status, inbox) = router_call(&router, "GET", "/bot-conversations?limit=10", &[], None).await;
            assert_eq!(status, 200, "conversations: {inbox:?}");
            assert_eq!(inbox["conversations"][0]["botId"].as_str(), Some("bot-a"));
            assert_eq!(inbox["conversations"][0]["activityState"].as_str(), Some("idle"));
        });
    }

    #[test]
    fn a_phone_with_the_chat_open_sees_an_app_that_was_saved_or_removed_here_without_a_connection() {
        use aiden_bot_runtime::live_projection::BOT_CONNECT_CARD_ENTRY_KIND;
        use aiden_mcp::presets::{McpPresetHost, server_from_preset};
        use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
        use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
        use aiden_remote_host::streams::Pull;

        let (_tmp, app, runtime) = bot_app();
        let catalog = aiden_mcp::catalog::connector_catalog();
        let preset = catalog.iter().find(|entry| entry.id == "notion").expect("Notion");
        let server = server_from_preset(preset, None, &McpPresetHost::current()).expect("the Notion connector");
        let session = McpOAuthSession {
            tokens: Some(OAuthTokens::bearer("test-token")),
            ..McpOAuthSession::bound(mcp_oauth_binding_for_server(&server).expect("binding"))
        };
        let sign_ins = app.services.mcp.oauth().expect("browser sign-in");
        sign_ins.store().set(&server.id, &session, &|| true).expect("save the sign-in");
        let save = |servers: Vec<Value>| {
            let put = |document: &mut Value| {
                document.as_object_mut().expect("config").insert("mcpServers", Value::Array(servers.clone()));
                Ok(())
            };
            app.services.stores.portable.update(put, &|| true, None).expect("save the connectors");
        };

        test_runtime().block_on(async {
            let chat = runtime.sessions.conversation("bot-a").await.expect("the chat");
            let card = serde_json::json!({ "pluginId": "notion", "reason": "For notes.", "status": "pending" });
            chat.append_entry(BOT_CONNECT_CARD_ENTRY_KIND, Some(card), Vec::new()).expect("the card");
            let phone = build_remote_bots_extensions(&runtime, None).sessions.expect("Bot chats are served");
            let audience = aiden_remote_server::bots::BotSessionAudience { cards: true, ..Default::default() };
            let admit = || Ok(());
            let mut stream =
                phone.open_events(TEST_DEVICE_ID, "bot-a", audience, None, &admit).await.expect("the phone's stream");
            let changes = [("pending", None), ("connected", Some(vec![server.to_value()])), ("pending", Some(vec![]))];
            for (status, servers) in changes {
                if let Some(servers) = servers {
                    save(servers);
                    runtime.refresh_connect_cards();
                }
                let shown = format!("\"status\":\"{status}\"");
                let told = async {
                    loop {
                        match stream.pull() {
                            Pull::Frames(frames) if frames.iter().any(|frame| frame.contains(&shown)) => break,
                            Pull::Frames(_) => {}
                            Pull::Wait => assert!(stream.changed().await, "the stream closed"),
                            ended => panic!("the stream ended: {ended:?}"),
                        }
                    }
                };
                let told = tokio::time::timeout(std::time::Duration::from_secs(20), told).await;
                assert!(told.is_ok(), "the phone never heard {status}");
            }
        });
    }

    #[test]
    fn a_paired_computer_lists_this_computers_bots_and_hears_when_one_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (_tmp, app, runtime) = bot_app();
        test_runtime().block_on(async {
            let bots = build_remote_bots_extensions(&runtime, None).bots.expect("bots are served");
            let feed = super::super::remote_lists::RemoteBotFeed::new(&runtime, bots);
            let told = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&told);
            feed.on_change(Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }));
            let rows = feed.rows().await.expect("rows");
            assert_eq!(rows.legacy.len(), 1);
            for row in rows.legacy.iter().chain(&rows.handoffs) {
                assert_eq!(row.get("name").and_then(Value::as_str), Some("Alpha"));
                assert_eq!(row.get("summarized").and_then(Value::as_bool), Some(true), "{row:?}");
                assert!(row.get("issueCount").is_none(), "the open card count is a phone's field");
            }

            app.services.bots.update_bot("bot-a", |input| input.name = "Alphonse".to_owned()).expect("renamed");
            assert_eq!(told.load(Ordering::SeqCst), 1, "a rename in the window reaches paired computers");
            let rows = feed.rows().await.expect("rows");
            assert_eq!(rows.handoffs[0].get("name").and_then(Value::as_str), Some("Alphonse"));

            runtime.sessions.pause("bot-a", aiden_bots::pause_store::BotPauseOrigin::Mac).await.expect("paused");
            assert!(told.load(Ordering::SeqCst) > 1, "a pause reaches paired computers");
            let rows = feed.rows().await.expect("rows");
            assert_eq!(rows.handoffs[0].get("sessionState").and_then(Value::as_str), Some("paused"));
            assert_ne!(rows.legacy[0].get("sessionState").and_then(Value::as_str), Some("paused"));
        });
    }

    #[test]
    fn paired_connection_request_opens_setup_for_unconnected_plugin_and_rejects_unknown() {
        let (_tmp, mut app, runtime) = bot_app();
        let rt = test_runtime();
        rt.block_on(async {
            let handler = build_connection_requested(&runtime);
            // Unknown plugin fails closed with 404.
            let err =
                handler("bot-a".to_owned(), "not-a-real-plugin".to_owned(), "Unknown".to_owned()).await.unwrap_err();
            assert!(err.to_string().contains("can't connect"), "unexpected error: {err}");

            // Known unconnected MCP preset ("linear") requests ConnectionSetup navigation (not Chat).
            handler("bot-a".to_owned(), "linear".to_owned(), "Linear".to_owned()).await.expect("known plugin accepted");
            let nav = runtime.services.take_navigation();
            assert_eq!(
                nav,
                vec![super::super::tools::BotNavigation::ConnectionSetup { plugin_id: "linear".to_owned() }]
            );

            // Composio app ("gmail") also requests ConnectionSetup and resolves to the shared
            // PresetSetupDialog for the Composio preset.
            handler("bot-a".to_owned(), "gmail".to_owned(), "Gmail".to_owned()).await.expect("gmail accepted");
            let nav = runtime.services.take_navigation();
            assert_eq!(
                nav,
                vec![super::super::tools::BotNavigation::ConnectionSetup { plugin_id: "gmail".to_owned() }]
            );
            assert!(super::super::ui::open_connection_setup(&mut app, "gmail"), "gmail opens Composio setup");
            assert_eq!(app.settings_ui.mcp.setup.as_ref().map(|d| d.state.preset.id.as_str()), Some("composio"));
        });
    }

    #[test]
    fn remote_bots_extensions_shares_the_host_attachment_store() {
        let (_tmp, app, runtime) = bot_app();
        let store = app.services.remote.attachment_store();
        let uploaded = store
            .upload(
                TEST_DEVICE_ID,
                "bot:bot-a",
                &aiden_json::json!({
                    "kind": "text",
                    "name": "notes.txt",
                    "mimeType": "text/plain",
                    "text": "hello",
                }),
            )
            .expect("upload");
        let id = uploaded.get("id").and_then(aiden_json::Value::as_str).expect("attachment id").to_owned();
        let ext = build_remote_bots_extensions_with_attachments(&runtime, None, Some(Arc::clone(&store)));
        assert!(ext.sessions.is_some());
        // Revoking the paired device purges its staged attachments from the shared store.
        store.revoke_device(TEST_DEVICE_ID);
        let err = store.consume(TEST_DEVICE_ID, "bot:bot-a", Some(&aiden_json::json!([id]))).unwrap_err();
        assert!(err.to_string().contains("no longer available"), "revoked attachment rejected: {err}");
    }
}
