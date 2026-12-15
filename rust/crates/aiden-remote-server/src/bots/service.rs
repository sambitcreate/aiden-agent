//! Port of `main/services/aiden-remote-bots.ts`: the Remote Bot registry. Lists, reads, creates,
//! edits and deletes Bots for a paired device, changes their access, serves their photos, and
//! opens each Bot's one canonical chat. Every POST shares one durable idempotency ledger.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_bots::application_service::BotApplicationError;
use aiden_bots::avatar_store::{
    BotAvatarApplicationAdapter, BotAvatarApplicationMutation, BotAvatarAssetMetadata, BotAvatarContent,
    BotAvatarError, BotAvatarSourceMimeType, BotAvatarUploadRequest, BotAvatarView,
};
use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::types::{
    BotAvatarAppearance, BotCreateInput, BotDefinition, BotUpdateInput, resolve_bot_chat_activity,
};
use aiden_json::{Object, Value, json};
use aiden_remote_host::ServiceError;
use aiden_remote_host::chats::project_chat;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::operations::{
    ActionError, DurableOwner, IdempotencyLedger, LedgerError, LedgerOptions, OperationScope, PersistLedger,
    execute_durable,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::{
    parse_bot_access_update_request, parse_bot_access_view, parse_bot_avatar_upload_request,
    parse_bot_capability_catalog, parse_bot_chat_create_request, parse_bot_create_request, parse_bot_detail,
    parse_bot_identity_patch_request, parse_bot_list, parse_bot_messaging_settings, parse_bot_summary,
};
use aiden_remote_proto::time::iso_millis;
use aiden_remote_proto::{ErrorCode, ProtoError};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use futures_util::{StreamExt as _, TryStreamExt as _};
use sha2::{Digest as _, Sha256};

use super::shared_parse::is_bot_id;
use super::{BotImageContent, RemoteBotsHost};

const MAX_BOTS: usize = 256;
const LIST_CONCURRENCY: usize = 8;

/// Why a Bot operation failed, in the classes the wire distinguishes (`mapBotMutationError`).
#[derive(Debug, Clone, PartialEq)]
pub enum BotServiceError {
    /// `BotApplicationUnavailableError`.
    Unavailable,
    /// `BotHistoricalChatReadOnlyError`.
    HistoricalChatReadOnly,
    /// An identity, policy or catalog revision conflict, with the authoritative revision.
    RevisionConflict(String),
    /// `BotCapabilitySubsetError`.
    CapabilitySubset,
    /// `BotCapabilityUnavailableError`.
    CapabilityUnavailable,
    /// `BotCapabilityValidationError`.
    CapabilityValidation,
    /// `BotRuntimeInventoryLeaseInvalidError`.
    InventoryLeaseInvalid,
    /// A Bot photo store error.
    Avatar(BotAvatarError),
    /// Anything else: a wire error as is, or a plain error the router answers with a generic 500.
    Host(HostError),
}

impl From<HostError> for BotServiceError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

impl From<BotAvatarError> for BotServiceError {
    fn from(error: BotAvatarError) -> Self {
        Self::Avatar(error)
    }
}

impl From<CapabilityError> for BotServiceError {
    fn from(error: CapabilityError) -> Self {
        match error {
            CapabilityError::RevisionConflict(revision) | CapabilityError::CatalogConflict(revision) => {
                Self::RevisionConflict(revision)
            }
            CapabilityError::Subset => Self::CapabilitySubset,
            CapabilityError::Unavailable(_) | CapabilityError::CommitUncertain(_) => Self::CapabilityUnavailable,
            CapabilityError::Validation(_) => Self::CapabilityValidation,
            other => Self::Host(HostError::msg(other.to_string())),
        }
    }
}

impl From<BotApplicationError> for BotServiceError {
    fn from(error: BotApplicationError) -> Self {
        match error {
            BotApplicationError::MissingBot => Self::Unavailable,
            BotApplicationError::HistoricalChatReadOnly => Self::HistoricalChatReadOnly,
            BotApplicationError::CapabilityUnavailable(_) => Self::CapabilityUnavailable,
            BotApplicationError::InventoryLeaseInvalid(_) => Self::InventoryLeaseInvalid,
            other => Self::Host(HostError::msg(other.to_string())),
        }
    }
}

fn revision_conflict(message: &str, current_revision: &str) -> HostError {
    ServiceError::new(ErrorCode::RevisionConflict, message, 409).detail("currentRevision", current_revision).into()
}

fn stale(message: &str) -> HostError {
    ServiceError::new(ErrorCode::OperationStale, message, 409).retryable().into()
}

fn internal(message: &str) -> HostError {
    HostError::service(ErrorCode::InternalError, message, 500)
}

fn unavailable_endpoint() -> HostError {
    HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404)
}

fn bot_changed(current_revision: &str) -> HostError {
    revision_conflict("This Bot changed. Refresh it before trying again.", current_revision)
}

fn unexpected(error: ProtoError) -> HostError {
    HostError::msg(error.message())
}

/// `mapBotMutationError` and `mapAvatarError`: the exact wire error, never an internal message.
#[must_use]
pub fn map_bot_mutation_error(error: BotServiceError) -> HostError {
    match error {
        BotServiceError::Host(error) => error,
        BotServiceError::Unavailable => HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404),
        BotServiceError::HistoricalChatReadOnly => HostError::service(
            ErrorCode::OperationStale,
            "This historical Bot chat is read-only. Open the Bot's current chat.",
            409,
        ),
        BotServiceError::RevisionConflict(current) => bot_changed(&current),
        BotServiceError::CapabilitySubset => HostError::service(
            ErrorCode::CapabilityDenied,
            "This chat cannot use more access than its Bot allows.",
            403,
        ),
        BotServiceError::CapabilityUnavailable => {
            stale("Some selected Bot access is unavailable. Refresh and review it on your computer.")
        }
        BotServiceError::CapabilityValidation => {
            stale("Bot capabilities changed. Refresh and review the current access choices.")
        }
        BotServiceError::InventoryLeaseInvalid => stale("Bot capabilities changed. Refresh and try again."),
        BotServiceError::Avatar(error) => match error {
            BotAvatarError::Input(_) => {
                HostError::service(ErrorCode::InvalidRequest, "That Bot photo could not be decoded safely.", 400)
            }
            BotAvatarError::RevisionConflict { .. } => HostError::service(
                ErrorCode::RevisionConflict,
                "This Bot photo changed. Refresh it before trying again.",
                409,
            ),
            BotAvatarError::Unavailable(_) => {
                HostError::service(ErrorCode::NotFound, "This Bot photo is unavailable.", 404)
            }
            BotAvatarError::Replay(_) => HostError::service(
                ErrorCode::IdempotencyConflict,
                "This Bot photo request cannot be safely repeated.",
                409,
            ),
            BotAvatarError::State(_) => internal("Aiden could not verify its Bot photo store."),
            other @ BotAvatarError::Storage(_) => HostError::msg(other.to_string()),
        },
    }
}

fn map_ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(contract) | LedgerError::Replayed(contract) => {
            let code = contract.error_code();
            let full = code == ErrorCode::IdempotencyCapacity;
            let error =
                ServiceError::new(code, "This Bot request cannot be safely repeated.", if full { 429 } else { 409 });
            if full { error.retryable().into() } else { error.into() }
        }
    }
}

/// A canonical chat to open for a Bot (`application.createChat`).
#[derive(Clone)]
pub struct BotChatCreate {
    /// The device the choices belong to.
    pub audience_id: String,
    /// The Bot.
    pub bot_id: String,
    /// The resolved provider; absent inherits the Bot's own choice.
    pub provider_id: Option<String>,
    /// The resolved model.
    pub model: Option<String>,
    /// Refuses once the inventory the choice came from is stale; called right before publication.
    pub assert_current: Option<AssertCurrent>,
}

/// Fails when a leased inventory is no longer current.
pub type AssertCurrent = Arc<dyn Fn() -> HostResult<()> + Send + Sync>;

/// An access change from a paired device (`application.updateBotAccess`).
#[derive(Debug, Clone, PartialEq)]
pub struct BotAccessChange {
    /// The device the choices belong to.
    pub audience_id: String,
    /// The Bot.
    pub bot_id: String,
    /// The policy revision the change is based on.
    pub expected_revision: String,
    /// The parsed `BotAccessUpdate`.
    pub access: Value,
    /// Full to Custom never adds web access Full did not grant. Always set on the Remote path.
    pub no_wider_than_full: bool,
}

/// The Bot application service behind the Remote registry (`BotApplicationPort`).
pub trait BotApplicationPort: Send + Sync {
    /// Every live Bot.
    fn list(&self) -> BoxFut<'_, Result<Vec<BotDefinition>, BotServiceError>>;
    /// One live Bot.
    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<BotDefinition>, BotServiceError>>;
    /// Create a Bot; absent `access` is Full.
    fn create_bot<'a>(
        &'a self,
        audience_id: &'a str,
        bot: BotCreateInput,
        access: Option<Value>,
    ) -> BoxFut<'a, Result<BotDefinition, BotServiceError>>;
    /// Edit a Bot's identity.
    fn update_bot(&self, input: BotUpdateInput) -> BoxFut<'_, Result<BotDefinition, BotServiceError>>;
    /// Open the Bot's canonical chat.
    fn create_chat(&self, input: BotChatCreate) -> BoxFut<'_, Result<Object, BotServiceError>>;
    /// The Bot's canonical chat.
    fn canonical_chat<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<Object>, BotServiceError>>;
    /// The access choices for a device.
    fn capability_catalog<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: Option<&'a str>,
    ) -> BoxFut<'a, Result<Value, BotServiceError>>;
    /// The Bot's access.
    fn bot_access<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Value, BotServiceError>>;
    /// Change the Bot's access.
    fn update_bot_access(&self, change: BotAccessChange) -> BoxFut<'_, Result<Value, BotServiceError>>;
    /// The Bot's model in the device's catalog ids (`{ providerId, modelId }`).
    fn model_selection<'a>(
        &'a self,
        _audience_id: &'a str,
        _bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<Value>, BotServiceError>> {
        Box::pin(async { Ok(None) })
    }
    /// The Bot's image model in the device's catalog ids.
    fn vision_model_selection<'a>(
        &'a self,
        _audience_id: &'a str,
        _bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<Value>, BotServiceError>> {
        Box::pin(async { Ok(None) })
    }
    /// Whether [`Self::with_bot_mutation`] is wired; the photo routes need it.
    fn supports_bot_mutation(&self) -> bool {
        false
    }
    /// Run `action` under the Bot's mutation gate.
    fn with_bot_mutation<'a>(
        &'a self,
        _bot_id: &'a str,
        _action: BoxFut<'a, Result<Value, BotServiceError>>,
    ) -> BoxFut<'a, Result<Value, BotServiceError>> {
        Box::pin(async { Err(unavailable_endpoint().into()) })
    }
}

/// Bot photos (`BotAvatarApplicationAdapter`).
pub trait BotAvatarPort: Send + Sync {
    /// The semantic avatar plus the stored photo's metadata.
    fn view<'a>(
        &'a self,
        bot_id: &'a str,
        semantic: BotAvatarAppearance,
    ) -> BoxFut<'a, Result<BotAvatarView, BotAvatarError>>;
    /// Store a photo.
    fn put(
        &self,
        mutation: BotAvatarApplicationMutation,
        upload: BotAvatarUploadRequest,
    ) -> BoxFut<'_, Result<BotAvatarAssetMetadata, BotAvatarError>>;
    /// Remove the photo.
    fn delete(&self, mutation: BotAvatarApplicationMutation) -> BoxFut<'_, Result<(), BotAvatarError>>;
    /// The photo's bytes.
    fn content<'a>(
        &'a self,
        bot_id: &'a str,
        asset_revision: &'a str,
    ) -> BoxFut<'a, Result<BotAvatarContent, BotAvatarError>>;
}

/// The production photo port: store work (decoding, file writes) runs off the async workers.
pub struct BotAvatarAdapterPort(pub Arc<BotAvatarApplicationAdapter>);

impl BotAvatarAdapterPort {
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&BotAvatarApplicationAdapter) -> Result<T, BotAvatarError> + Send + 'static,
    ) -> Result<T, BotAvatarError> {
        let adapter = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || work(&adapter))
            .await
            .unwrap_or_else(|_| Err(BotAvatarError::Storage("The Bot photo store stopped.".to_owned())))
    }
}

impl BotAvatarPort for BotAvatarAdapterPort {
    fn view<'a>(
        &'a self,
        bot_id: &'a str,
        semantic: BotAvatarAppearance,
    ) -> BoxFut<'a, Result<BotAvatarView, BotAvatarError>> {
        let bot_id = bot_id.to_owned();
        Box::pin(self.run(move |adapter| adapter.view(&bot_id, semantic)))
    }

    fn put(
        &self,
        mutation: BotAvatarApplicationMutation,
        upload: BotAvatarUploadRequest,
    ) -> BoxFut<'_, Result<BotAvatarAssetMetadata, BotAvatarError>> {
        Box::pin(self.run(move |adapter| adapter.put(mutation, upload)))
    }

    fn delete(&self, mutation: BotAvatarApplicationMutation) -> BoxFut<'_, Result<(), BotAvatarError>> {
        Box::pin(self.run(move |adapter| adapter.delete(mutation)))
    }

    fn content<'a>(
        &'a self,
        bot_id: &'a str,
        asset_revision: &'a str,
    ) -> BoxFut<'a, Result<BotAvatarContent, BotAvatarError>> {
        let (bot_id, asset_revision) = (bot_id.to_owned(), asset_revision.to_owned());
        Box::pin(self.run(move |adapter| adapter.content(&bot_id, &asset_revision)))
    }
}

/// The device's provider and model choice to resolve (`resolveProviderModel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotProviderSelection {
    /// The device the opaque ids belong to.
    pub audience_id: String,
    /// The Bot.
    pub bot_id: String,
    /// Opaque provider id.
    pub provider_id: Option<String>,
    /// Opaque model id.
    pub model_id: Option<String>,
}

/// A resolved provider and model, held until the chat is published.
pub struct BotProviderLease {
    /// The provider on this computer.
    pub provider_id: String,
    /// The model.
    pub model: String,
    /// Fails once the inventory changed.
    pub assert_current: Option<AssertCurrent>,
    /// Frees the inventory lease. Runs once, on every exit including a dropped request.
    pub release: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for BotProviderLease {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// `resolveProviderModel`.
pub type ResolveProviderModel =
    Arc<dyn Fn(BotProviderSelection) -> BoxFut<'static, Result<BotProviderLease, BotServiceError>> + Send + Sync>;
/// Text per Bot id, read in one batch (health or session state).
pub type BotTextBatch = Arc<dyn Fn(Vec<String>) -> BoxFut<'static, HostResult<HashMap<String, String>>> + Send + Sync>;
/// One Bot's health.
pub type BotHealth = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<String>> + Send + Sync>;
/// How many open "Needs you" cards one Bot holds (`issues.openCount`).
pub type BotIssueCount = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<u32>> + Send + Sync>;
/// `inbox.list(deviceId, query)`.
pub type BotInbox = Arc<dyn Fn(String, Value) -> BoxFut<'static, HostResult<Value>> + Send + Sync>;
/// `deleteBot(botId)`: permanently erases a Bot.
pub type DeleteBot = Arc<dyn Fn(String) -> BoxFut<'static, Result<(), BotServiceError>> + Send + Sync>;
/// A change notification for one id, or all.
pub type NotifyChanged = Arc<dyn Fn(Option<&str>) + Send + Sync>;
/// A fixed diagnostic line and its error. Never chat content.
pub type BotLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// The global Bot messaging switch.
pub trait BotMessagingSwitch: Send + Sync {
    /// Whether Bots may message each other.
    fn enabled(&self) -> BoxFut<'_, HostResult<bool>>;
    /// Save the switch and return the saved value.
    fn set_enabled(&self, value: bool) -> BoxFut<'_, HostResult<bool>>;
}

/// `AidenRemoteBotServiceOptions`.
pub struct BotServiceOptions {
    /// The Bot application service.
    pub application: Arc<dyn BotApplicationPort>,
    /// Revision 30: Bot detail carries `chatActivity` and PATCH accepts it.
    pub chat_activity: bool,
    /// Bot messaging.
    pub messaging: Option<Arc<dyn BotMessagingSwitch>>,
    /// Permanent delete.
    pub delete_bot: Option<DeleteBot>,
    /// Durable session state per Bot.
    pub session_states: Option<BotTextBatch>,
    /// Resolves a device's model choice.
    pub resolve_provider_model: Option<ResolveProviderModel>,
    /// Bot photos.
    pub avatar: Option<Arc<dyn BotAvatarPort>>,
    /// The Bot inbox.
    pub inbox: Option<BotInbox>,
    /// One Bot's health.
    pub health: Option<BotHealth>,
    /// Every Bot's health.
    pub health_batch: Option<BotTextBatch>,
    /// Open "Needs you" cards.
    pub issues: Option<BotIssueCount>,
    /// The shared ledger; a fresh one when absent.
    pub idempotency: Option<IdempotencyLedger>,
    /// Writes the ledger before and after each effect.
    pub persist_idempotency: Option<PersistLedger>,
    /// Bots changed.
    pub notify_bots_changed: Option<NotifyChanged>,
    /// Chats changed.
    pub notify_chats_changed: Option<NotifyChanged>,
    /// Diagnostics.
    pub log: Option<BotLog>,
}

impl BotServiceOptions {
    /// Only the required port.
    #[must_use]
    pub fn new(application: Arc<dyn BotApplicationPort>) -> Self {
        Self {
            application,
            chat_activity: false,
            messaging: None,
            delete_bot: None,
            session_states: None,
            resolve_provider_model: None,
            avatar: None,
            inbox: None,
            health: None,
            health_batch: None,
            issues: None,
            idempotency: None,
            persist_idempotency: None,
            notify_bots_changed: None,
            notify_chats_changed: None,
            log: None,
        }
    }
}

struct SummaryInputs {
    avatar: Value,
    health: String,
    session_state: Option<String>,
    issue_count: Option<u32>,
}

fn recipe(avatar: BotAvatarAppearance) -> Value {
    json!({ "version": 1, "shape": json_value(&avatar.shape), "color": json_value(&avatar.color) })
}

fn json_value(value: &impl serde::Serialize) -> Value {
    aiden_json::to_value(value).unwrap_or(Value::Null)
}

fn appearance(value: &Value) -> HostResult<BotAvatarAppearance> {
    aiden_json::from_value_ref(value).map_err(|_| HostError::msg("Choose a valid bot avatar."))
}

/// The avatar a Bot has without a photo.
#[must_use]
pub fn default_avatar(bot: &BotDefinition) -> Value {
    json!({ "semantic": recipe(bot.avatar) })
}

/// `projectAidenRemoteBotSummary`: the identity a device sees, without paths or credentials.
pub fn project_bot_summary(
    bot: &BotDefinition,
    avatar: Value,
    health: &str,
    session_state: Option<&str>,
    issue_count: Option<u32>,
) -> Result<Value, ProtoError> {
    let time = |millis: i64| iso_millis(millis).ok_or_else(|| ProtoError::new("Invalid time value"));
    let mut summary = Object::new();
    summary.insert("id", bot.id.as_str().into());
    summary.insert("name", bot.name.as_str().into());
    summary.insert("purpose", bot.description.as_deref().unwrap_or_default().into());
    summary.insert("avatar", avatar);
    summary.insert("createdAt", time(bot.created_at)?.into());
    summary.insert("updatedAt", time(bot.updated_at)?.into());
    summary.insert("revision", bot.revision.as_str().into());
    summary.insert("health", health.into());
    if let Some(state) = session_state {
        summary.insert("sessionState", state.into());
        // Revision 37: the holder view; the router drops it for devices without `bot:handoffs`.
        if state == "paused" {
            summary.insert("paused", true.into());
        }
    }
    // Revision 42: the holder view; the router drops it for devices without `bot:issues`.
    if let Some(count) = issue_count.filter(|count| *count > 0) {
        summary.insert("issueCount", Value::from(f64::from(count)));
    }
    parse_bot_summary(&Value::Object(summary))
}

/// `AidenRemoteBotService`.
pub struct AidenRemoteBotService {
    options: BotServiceOptions,
    durable: DurableOwner,
}

impl AidenRemoteBotService {
    /// The service over its ports.
    #[must_use]
    pub fn new(mut options: BotServiceOptions) -> Self {
        let ledger = options.idempotency.take().unwrap_or_else(empty_ledger);
        let durable = DurableOwner::new(
            ledger,
            options.persist_idempotency.take(),
            "Aiden could not durably prepare this Bot request.",
            "The Bot change may have completed, but Aiden could not record its outcome.",
        );
        Self { options, durable }
    }

    fn application(&self) -> &dyn BotApplicationPort {
        self.options.application.as_ref()
    }

    fn bots_changed(&self, bot_id: Option<&str>) {
        if let Some(notify) = &self.options.notify_bots_changed {
            notify(bot_id);
        }
    }

    fn chats_changed(&self, chat: &Object) {
        if let Some(notify) = &self.options.notify_chats_changed {
            notify(chat.get("id").and_then(Value::as_str));
        }
    }

    /// `executeIdempotent`: shared with the durable-session routes so every Bot POST uses one ledger.
    pub async fn execute_idempotent<F>(&self, scope: &OperationScope, input: &Value, action: F) -> HostResult<Value>
    where
        F: Future<Output = Result<Value, BotServiceError>>,
    {
        if !(16..=128).contains(&scope.key.len()) || !scope.key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        execute_durable(&self.durable, scope, input, async {
            action.await.map_err(|error| ActionError::Failed(map_bot_mutation_error(error)))
        })
        .await
        .map_err(map_ledger_error)
    }

    /// A live Bot. A deleted Bot reads as missing.
    pub async fn bot(&self, bot_id: &str) -> HostResult<BotDefinition> {
        if !is_bot_id(bot_id) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Bot identifier is invalid.", 400));
        }
        self.application()
            .get(bot_id)
            .await
            .map_err(map_bot_mutation_error)?
            .ok_or_else(|| map_bot_mutation_error(BotServiceError::Unavailable))
    }

    async fn avatar(&self, bot: &BotDefinition) -> Value {
        let Some(port) = &self.options.avatar else { return default_avatar(bot) };
        // A corrupt photo must not make the Bot unreadable; the semantic avatar is the fallback.
        let Ok(view) = port.view(&bot.id, bot.avatar).await else { return default_avatar(bot) };
        let mut out = Object::new();
        out.insert("semantic", recipe(view.semantic));
        if let Some(asset) = &view.asset {
            out.insert("asset", json_value(asset));
        }
        Value::Object(out)
    }

    /// What a summary reads from the host; a failure here is the host's, not the Bot's.
    async fn summary_inputs(
        &self,
        bot: &BotDefinition,
        health: Option<String>,
        session_state: Option<String>,
    ) -> HostResult<SummaryInputs> {
        let health = match (health, &self.options.health) {
            (Some(health), _) => health,
            (None, Some(read)) => read(bot.id.clone()).await?,
            (None, None) => "ready".to_owned(),
        };
        let session_state = match (session_state, &self.options.session_states) {
            (Some(state), _) => Some(state),
            (None, Some(read)) => read(vec![bot.id.clone()]).await?.remove(&bot.id),
            (None, None) => None,
        };
        let issue_count = match &self.options.issues {
            Some(count) => Some(count(bot.id.clone()).await.unwrap_or(0)),
            None => None,
        };
        Ok(SummaryInputs { avatar: self.avatar(bot).await, health, session_state, issue_count })
    }

    fn project(bot: &BotDefinition, inputs: SummaryInputs) -> Result<Value, ProtoError> {
        project_bot_summary(bot, inputs.avatar, &inputs.health, inputs.session_state.as_deref(), inputs.issue_count)
    }

    async fn summary(&self, bot: &BotDefinition) -> HostResult<Value> {
        Self::project(bot, self.summary_inputs(bot, None, None).await?).map_err(unexpected)
    }

    /// The public summary of one live Bot (presets, the host feed).
    pub async fn summary_of(&self, bot_id: &str) -> HostResult<Value> {
        self.summary(&self.bot(bot_id).await?).await
    }

    async fn detail(&self, bot: &BotDefinition, audience_id: Option<&str>) -> HostResult<Value> {
        let application = self.application();
        let selections = async {
            let Some(audience) = audience_id else { return Ok((None, None)) };
            tokio::try_join!(
                application.model_selection(audience, &bot.id),
                application.vision_model_selection(audience, &bot.id)
            )
        };
        let access = application.bot_access(&bot.id);
        let (summary, access, (model, vision)) =
            tokio::try_join!(self.summary(bot), async { access.await.map_err(map_bot_mutation_error) }, async {
                selections.await.map_err(map_bot_mutation_error)
            })?;
        let Value::Object(mut detail) = summary else { return Err(HostError::msg("Invalid Bot summary.")) };
        detail.insert("instructions", bot.instructions.as_str().into());
        if self.options.messaging.is_some() {
            detail.insert(
                "botMessaging",
                json!({
                    "receive": bot.accepts_bot_messages != Some(false),
                    "send": bot.messages_other_bots != Some(false),
                }),
            );
        }
        detail.insert("access", parse_bot_access_view(&access).map_err(unexpected)?);
        if let Some(model) = model {
            detail.insert("modelSelection", model);
        }
        if let Some(vision) = vision {
            detail.insert("visionModelSelection", vision);
        }
        if self.options.chat_activity {
            detail.insert("chatActivity", json_value(&resolve_bot_chat_activity(bot.chat_activity)));
        }
        parse_bot_detail(&Value::Object(detail)).map_err(unexpected)
    }

    async fn list_bots(&self) -> HostResult<Value> {
        let bots = self.application().list().await.map_err(map_bot_mutation_error)?;
        if bots.len() > MAX_BOTS {
            return Err(internal("Aiden has too many Bots to project safely."));
        }
        let ids: Vec<String> = bots.iter().map(|bot| bot.id.clone()).collect();
        let batch = |read: &Option<BotTextBatch>| {
            let read = read.clone();
            let ids = ids.clone();
            async move {
                match read {
                    Some(read) => read(ids).await,
                    None => Ok(HashMap::new()),
                }
            }
        };
        let (health, sessions) =
            tokio::try_join!(batch(&self.options.health_batch), batch(&self.options.session_states))?;
        // One Bot the contract can't carry is left out, so it never empties every device's list.
        // A read that fails fails the whole list instead: devices keep what they last listed after
        // a failed read, but drop any Bot a successful list leaves out.
        let summaries: Vec<Option<Value>> = futures_util::stream::iter(bots.into_iter().map(|bot| {
            let health = health.get(&bot.id).cloned().unwrap_or_else(|| "ready".to_owned());
            let session = sessions.get(&bot.id).cloned();
            async move {
                let inputs = self.summary_inputs(&bot, Some(health), session).await?;
                Ok::<_, HostError>(match Self::project(&bot, inputs) {
                    Ok(summary) => Some(summary),
                    Err(error) => {
                        if let Some(log) = &self.options.log {
                            let line = format!(
                                "Bot {} is left out of the Bot list: its stored fields don't fit the contract.",
                                bot.id
                            );
                            log(&line, error.message());
                        }
                        None
                    }
                })
            }
        }))
        .buffered(LIST_CONCURRENCY)
        .try_collect()
        .await?;
        let mut list = Object::new();
        list.insert("bots", Value::Array(summaries.into_iter().flatten().collect()));
        list.insert("maxBots", Value::from(MAX_BOTS as f64));
        if let Some(messaging) = &self.options.messaging {
            list.insert("messaging", json!({ "enabled": messaging.enabled().await? }));
        }
        parse_bot_list(&Value::Object(list)).map_err(unexpected)
    }

    /// The photo port, where both it and the mutation gate are wired.
    fn avatars(&self) -> HostResult<&dyn BotAvatarPort> {
        self.options
            .avatar
            .as_deref()
            .filter(|_| self.application().supports_bot_mutation())
            .ok_or_else(unavailable_endpoint)
    }

    /// The Bot and its photo revision, once `expected` names what a device last saw.
    async fn current_avatar(
        &self,
        avatars: &dyn BotAvatarPort,
        bot_id: &str,
        expected: &str,
    ) -> Result<(BotDefinition, Option<String>), BotServiceError> {
        let bot = self.bot(bot_id).await?;
        let asset = avatars.view(&bot.id, bot.avatar).await?.asset.map(|asset| asset.asset_revision);
        let current = asset.as_deref().unwrap_or(&bot.revision);
        if expected != current {
            let message = "This Bot photo changed. Refresh it before trying again.";
            return Err(revision_conflict(message, current).into());
        }
        Ok((bot, asset))
    }

    async fn put_avatar_photo(
        &self,
        device_id: &str,
        bot_id: &str,
        revision: &str,
        key: &str,
        body: &Value,
    ) -> HostResult<Value> {
        let avatars = self.avatars()?;
        let invalid = || HostError::service(ErrorCode::InvalidRequest, "The Bot photo upload is invalid.", 400);
        let (mime_type, bytes) = parse_bot_avatar_upload_request(body).map_err(|_| invalid())?;
        let data = STANDARD.encode(bytes);
        let input = json!({
            "expectedRevision": revision,
            "upload": { "mimeType": mime_type.as_str(), "data": data.as_str() },
        });
        let mime_type = match mime_type.as_str() {
            "image/png" => BotAvatarSourceMimeType::ImagePng,
            "image/jpeg" => BotAvatarSourceMimeType::ImageJpeg,
            _ => return Err(invalid()),
        };
        if !is_bot_id(bot_id) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Bot identifier is invalid.", 400));
        }
        let scope = OperationScope::new(device_id, "PUT /bots/{id}/avatar", bot_id, key);
        self.execute_idempotent(
            &scope,
            &input,
            self.application().with_bot_mutation(
                bot_id,
                Box::pin(async move {
                    let (bot, expected_asset_revision) = self.current_avatar(avatars, bot_id, revision).await?;
                    let mutation = BotAvatarApplicationMutation {
                        operation_id: avatar_operation_id(&["put", device_id, &bot.id, key]),
                        bot_id: bot.id.clone(),
                        expected_asset_revision,
                    };
                    let asset = avatars.put(mutation, BotAvatarUploadRequest { mime_type, data }).await?;
                    self.bots_changed(Some(&bot.id));
                    Ok(json_value(&asset))
                }),
            ),
        )
        .await
    }

    async fn delete_avatar_photo(&self, bot_id: &str, revision: &str) -> HostResult<Value> {
        let avatars = self.avatars()?;
        let edited = std::sync::OnceLock::new();
        let keep = &edited;
        self.application()
            .with_bot_mutation(
                bot_id,
                Box::pin(async move {
                    let (bot, asset) = self.current_avatar(avatars, bot_id, revision).await?;
                    let parts = ["delete", bot.id.as_str(), revision, asset.as_deref().unwrap_or("semantic")];
                    let operation_id = avatar_operation_id(&parts);
                    avatars
                        .delete(BotAvatarApplicationMutation {
                            bot_id: bot.id.clone(),
                            expected_asset_revision: asset,
                            operation_id,
                        })
                        .await?;
                    keep.set(bot).map_err(|_| HostError::msg("The Bot photo change ran twice."))?;
                    Ok(Value::Null)
                }),
            )
            .await
            .map_err(map_bot_mutation_error)?;
        let bot = edited.get().ok_or_else(|| HostError::msg("The Bot photo change did not run."))?;
        self.bots_changed(Some(&bot.id));
        self.detail(bot, None).await
    }

    async fn create_bot(&self, device_id: &str, key: &str, body: &Value) -> HostResult<Value> {
        let parsed = parse_bot_create_request(body)
            .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The Bot creation request is invalid.", 400))?;
        let scope = OperationScope::new(device_id, "POST /bots", "bot-registry", key);
        let request = &parsed;
        self.execute_idempotent(&scope, &parsed, async move {
            let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let input = BotCreateInput {
                name: text("name"),
                description: Some(text("purpose")).filter(|purpose| !purpose.is_empty()),
                instructions: text("instructions"),
                avatar: appearance(request.get("avatar").unwrap_or(&Value::Null))?,
            };
            // Omitted access is Full; a missing AI model leaves the Bot in `needs_model`.
            let access = request.get("access").cloned();
            let created =
                self.application().create_bot(device_id, input, access).await.map_err(|error| match error {
                    // Same copy as the Mac: a new Bot has no earlier choices to review.
                    BotServiceError::InventoryLeaseInvalid => {
                        stale("Aiden couldn't create this Bot. Try again.").into()
                    }
                    other => other,
                })?;
            self.bots_changed(Some(&created.id));
            Ok(self.detail(&created, Some(device_id)).await?)
        })
        .await
    }

    async fn update_bot_identity(
        &self,
        bot_id: &str,
        revision: &str,
        body: &Value,
        audience_id: Option<&str>,
    ) -> HostResult<Value> {
        let patch =
            parse_bot_identity_patch_request(body, self.options.chat_activity, self.options.messaging.is_some())
                .map_err(|_| {
                    HostError::service(ErrorCode::InvalidRequest, "The Bot identity update is invalid.", 400)
                })?;
        let existing = self.bot(bot_id).await?;
        // A patch that carried only the retired greeting changes nothing (revision 27).
        if patch.as_object().is_none_or(Object::is_empty) {
            if revision != existing.revision {
                return Err(bot_changed(&existing.revision));
            }
            return self.detail(&existing, audience_id).await;
        }
        let text = |key: &str| patch.get(key).and_then(Value::as_str).map(str::to_owned);
        let switch = |key: &str| patch.get("botMessaging").and_then(|m| m.get(key)).and_then(Value::as_bool);
        let input = BotUpdateInput {
            id: existing.id,
            expected_revision: revision.to_owned(),
            name: text("name").unwrap_or(existing.name),
            description: text("purpose").or(existing.description).filter(|purpose| !purpose.is_empty()),
            instructions: text("instructions").unwrap_or(existing.instructions),
            avatar: match patch.get("avatar") {
                Some(avatar) => appearance(avatar)?,
                None => existing.avatar,
            },
            // Absent keeps the saved choice; only an explicit pick changes it.
            chat_activity: match patch.get("chatActivity") {
                Some(choice) => Some(
                    aiden_json::from_value_ref(choice).map_err(|_| HostError::msg("Choose a valid chat activity."))?,
                ),
                None => None,
            },
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: switch("receive"),
            messages_other_bots: switch("send"),
            thinking_level: None,
        };
        let updated = self.application().update_bot(input).await.map_err(map_bot_mutation_error)?;
        self.bots_changed(Some(&updated.id));
        self.detail(&updated, audience_id).await
    }

    async fn delete_bot(&self, bot_id: &str, revision: &str) -> HostResult<()> {
        let delete = self.options.delete_bot.as_ref().ok_or_else(unavailable_endpoint)?;
        let existing = self.bot(bot_id).await?;
        if existing.revision != revision {
            return Err(bot_changed(&existing.revision));
        }
        delete(existing.id.clone()).await.map_err(map_bot_mutation_error)?;
        self.bots_changed(Some(&existing.id));
        Ok(())
    }

    async fn update_bot_access(
        &self,
        device_id: &str,
        bot_id: &str,
        revision: &str,
        body: &Value,
    ) -> HostResult<Value> {
        let access = parse_bot_access_update_request(body)
            .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The Bot access update is invalid.", 400))?;
        let existing = self.bot(bot_id).await?;
        let change = BotAccessChange {
            audience_id: device_id.to_owned(),
            bot_id: existing.id.clone(),
            expected_revision: revision.to_owned(),
            access,
            no_wider_than_full: true,
        };
        let access = self.application().update_bot_access(change).await.map_err(map_bot_mutation_error)?;
        self.bots_changed(Some(&existing.id));
        if let Some(chat) = self.application().canonical_chat(&existing.id).await.map_err(map_bot_mutation_error)? {
            self.chats_changed(&chat);
        }
        parse_bot_access_view(&access).map_err(unexpected)
    }

    /// The Bot's canonical chat, refusing one that belongs to another Bot.
    async fn canonical(&self, bot_id: &str) -> Result<Option<Object>, BotServiceError> {
        let chat = self.application().canonical_chat(bot_id).await?;
        if chat.as_ref().is_some_and(|chat| !belongs_to(chat, bot_id)) {
            return Err(internal("Aiden could not verify the canonical Bot chat.").into());
        }
        Ok(chat)
    }

    async fn open_chat(&self, device_id: &str, bot_id: &str, request: &Value) -> Result<Value, BotServiceError> {
        if let Some(chat) = self.canonical(bot_id).await? {
            return Ok(project_chat(&chat)?);
        }
        let choice = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_owned);
        let (provider_id, model_id) = (choice("providerId"), choice("modelId"));
        let access = self.application().bot_access(bot_id).await?;
        if access.get("accessMode").and_then(Value::as_str) == Some("custom") {
            let allowed = |key: &str| access.get("custom").and_then(|custom| custom.get(key)).and_then(Value::as_str);
            let differs = |picked: &Option<String>, key: &str| picked.is_some() && picked.as_deref() != allowed(key);
            if differs(&provider_id, "providerId") || differs(&model_id, "modelId") {
                return Err(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "This Custom Bot must use its selected provider and model.",
                    403,
                )
                .into());
            }
        }
        let mut input = BotChatCreate {
            audience_id: device_id.to_owned(),
            bot_id: bot_id.to_owned(),
            provider_id: None,
            model: None,
            assert_current: None,
        };
        let chat = if provider_id.is_none() && model_id.is_none() {
            self.application().create_chat(input).await?
        } else {
            let Some(resolve) = &self.options.resolve_provider_model else {
                return Err(stale("Provider selection is unavailable. Refresh the Bot capability list.").into());
            };
            let lease = resolve(BotProviderSelection {
                audience_id: device_id.to_owned(),
                bot_id: bot_id.to_owned(),
                provider_id,
                model_id,
            })
            .await?;
            input.provider_id = Some(lease.provider_id.clone());
            input.model = Some(lease.model.clone());
            input.assert_current = lease.assert_current.clone();
            let chat = self.application().create_chat(input).await;
            drop(lease);
            chat?
        };
        if !belongs_to(&chat, bot_id) {
            return Err(internal("Aiden did not create an authoritative Bot chat.").into());
        }
        self.chats_changed(&chat);
        Ok(project_chat(&chat)?)
    }

    async fn create_bot_chat(&self, device_id: &str, bot_id: &str, key: &str, body: &Value) -> HostResult<Value> {
        let parsed = parse_bot_chat_create_request(body).map_err(|_| {
            HostError::service(ErrorCode::InvalidRequest, "The Bot chat creation request is invalid.", 400)
        })?;
        let existing = self.bot(bot_id).await?;
        let scope = OperationScope::new(device_id, "POST /bots/{id}/chats", &existing.id, key);
        let opened = self.execute_idempotent(&scope, &parsed, self.open_chat(device_id, &existing.id, &parsed)).await?;
        if opened.get("botId").and_then(Value::as_str) != Some(&existing.id) {
            return Err(internal("Aiden could not verify the Bot chat result."));
        }
        // A ledger entry written before the one-chat invariant can name a now-historical duplicate.
        // The key stays replayable, but every public replay converges on the canonical chat.
        let canonical = self.canonical(&existing.id).await.map_err(map_bot_mutation_error)?;
        project_chat(&canonical.ok_or_else(|| internal("Aiden could not verify the canonical Bot chat."))?)
    }
}

fn belongs_to(chat: &Object, bot_id: &str) -> bool {
    chat.get("botId").and_then(Value::as_str) == Some(bot_id)
}

fn avatar_operation_id(parts: &[&str]) -> String {
    let parts = Value::Array(parts.iter().map(|part| Value::from(*part)).collect());
    format!("avatarop_{}", URL_SAFE_NO_PAD.encode(Sha256::digest(aiden_json::to_string(&parts))))
}

fn empty_ledger() -> IdempotencyLedger {
    let options = LedgerOptions::new(
        Arc::new(aiden_remote_host::handles::now_millis),
        Arc::new(|| uuid::Uuid::new_v4().to_string()),
    );
    #[allow(clippy::expect_used)]
    IdempotencyLedger::new(None, options).expect("an empty ledger has nothing to refuse")
}

impl RemoteBotsHost for AidenRemoteBotService {
    fn list(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(self.list_bots())
    }

    fn get<'a>(&'a self, bot_id: &'a str, device_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { self.detail(&self.bot(bot_id).await?, Some(device_id)).await })
    }

    fn create<'a>(&'a self, device_id: &'a str, key: &'a str, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.create_bot(device_id, key, body))
    }

    fn update_identity<'a>(
        &'a self,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
        device_id: &'a str,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.update_bot_identity(bot_id, revision, body, Some(device_id)))
    }

    fn capability_catalog<'a>(&'a self, device_id: &'a str, bot_id: Option<&'a str>) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            if let Some(bot_id) = bot_id {
                self.bot(bot_id).await?;
            }
            let catalog =
                self.application().capability_catalog(device_id, bot_id).await.map_err(map_bot_mutation_error)?;
            parse_bot_capability_catalog(&catalog).map_err(unexpected)
        })
    }

    fn update_access<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.update_bot_access(device_id, bot_id, revision, body))
    }

    fn create_chat<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.create_bot_chat(device_id, bot_id, key, body))
    }

    fn supports_delete(&self) -> bool {
        self.options.delete_bot.is_some()
    }

    fn delete<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<()>> {
        Box::pin(self.delete_bot(bot_id, revision))
    }

    fn supports_conversations(&self) -> bool {
        self.options.inbox.is_some()
    }

    fn list_conversations<'a>(&'a self, device_id: &'a str, query: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let inbox = self.options.inbox.as_ref().ok_or_else(unavailable_endpoint)?;
            inbox(device_id.to_owned(), query.clone()).await
        })
    }

    fn supports_avatars(&self) -> bool {
        self.options.avatar.is_some()
    }

    fn avatar_content<'a>(
        &'a self,
        bot_id: &'a str,
        asset_revision: &'a str,
    ) -> BoxFut<'a, HostResult<BotImageContent>> {
        Box::pin(async move {
            let avatars = self.options.avatar.as_ref().ok_or_else(unavailable_endpoint)?;
            self.bot(bot_id).await?;
            let content =
                avatars.content(bot_id, asset_revision).await.map_err(|e| map_bot_mutation_error(e.into()))?;
            Ok(BotImageContent { mime_type: content.metadata.mime_type, bytes: content.bytes })
        })
    }

    fn put_avatar<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        revision: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.put_avatar_photo(device_id, bot_id, revision, key, body))
    }

    fn delete_avatar<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.delete_avatar_photo(bot_id, revision))
    }

    fn supports_chat_activity(&self) -> bool {
        self.options.chat_activity
    }

    fn supports_bot_messaging(&self) -> bool {
        self.options.messaging.is_some()
    }

    fn update_messaging<'a>(&'a self, settings: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let enabled = parse_bot_messaging_settings(settings).map_err(|_| {
                HostError::service(ErrorCode::InvalidRequest, "The Bot messaging settings are invalid.", 400)
            })?;
            let messaging = self.options.messaging.as_ref().ok_or_else(unavailable_endpoint)?;
            let enabled = messaging.set_enabled(enabled).await?;
            self.bots_changed(None);
            Ok(json!({ "enabled": enabled }))
        })
    }
}
