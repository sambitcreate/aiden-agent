//! Remote Bots ports and services (`main/services/aiden-remote-bots*.ts` and the Bot half of
//! `AidenRemoteRouterDependencies`).
//!
//! Every trait here is mounted as an optional field on [`crate::router::RouterExtensions`], so a
//! host without Bots answers "This endpoint is unavailable." The signatures mirror the TypeScript
//! dependencies: a method TypeScript declares optional has a `supports_*` flag (default `false`)
//! and a default body that refuses, and the router checks the flag before it calls the method.

pub mod allowed;
pub mod files;
pub mod handoffs;
pub mod host_feed;
pub mod issues;
pub mod open_work;
pub mod routes;
pub mod service;
pub mod session;
pub mod shared_parse;
pub mod spending;
pub mod ux;
pub mod watches;
pub mod webhooks;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;

use crate::sse::SseCursor;

fn unserved<'a, T: Send + 'a>() -> BoxFut<'a, HostResult<T>> {
    Box::pin(async { Err(crate::http::endpoint_unavailable()) })
}

/// The Bot domain crates speak `serde_json`; the router speaks `aiden_json`.
fn to_serde(value: &Value) -> serde_json::Result<serde_json::Value> {
    serde_json::from_str(&aiden_json::to_string(value))
}

/// The wire shape of a Bot domain type.
fn from_serde<T: serde::Serialize>(value: &T) -> HostResult<Value> {
    let text = serde_json::to_string(value).map_err(|error| HostError::msg(error.to_string()))?;
    aiden_json::parse(&text).map_err(|error| HostError::msg(error.to_string()))
}

/// What a device may be shown of a Bot session (the projection options of
/// `botSessions.session`, `openEvents` and `olderEntries`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct BotSessionAudience {
    /// `bot:cards`.
    pub cards: bool,
    /// `bot:activity`.
    pub activity: bool,
    /// `bot:handoffs`.
    pub handoffs: bool,
    /// `bot:handoff-notes`.
    pub handoff_notes: bool,
    /// `bot:handoff-on-mac`.
    pub handoff_on_mac: bool,
    /// `bot:images`.
    pub images: bool,
    /// `bot:memory-text`, beside `bot:cards`.
    pub memory_text: bool,
    /// `bot:issues`.
    pub issues: bool,
    /// `bot:access-requests`.
    pub access_requests: bool,
    /// `bot:plans`.
    pub plans: bool,
    /// `bot:allowed`.
    pub allowed: bool,
    /// `bot:peers`.
    pub peers: bool,
    /// `approval:cards`.
    pub approval_cards: bool,
    /// `approval:plain-words`, beside `approval:cards`. The older-entries page never sets it.
    pub approval_plain_words: bool,
    /// `bot:settings-changes`.
    pub settings_changes: bool,
    /// `bot:suggestions`.
    pub suggestions: bool,
}

/// What `routineNotificationFeed` may include.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotNotificationAudience {
    /// `bot:issues`.
    pub issues: bool,
    /// `bot:access-requests`.
    pub access_requests: bool,
    /// `bot:messaging`.
    pub messaging: bool,
    /// `bot:peers`.
    pub peers: bool,
}

/// The authority a long Bot operation rechecks before it commits
/// (`{ signal, assertCurrent }`).
pub trait RemoteBotRequestLifetime: Send + Sync {
    /// Fails once the connection is gone, the device is revoked, or a required grant is lost.
    fn assert_current(&self) -> BoxFut<'_, HostResult<()>>;
    /// Whether the caller went away (`signal.aborted`).
    fn is_aborted(&self) -> bool;
    /// Resolves once the caller goes away (the signal's `abort` event); never, when the request
    /// has no such signal.
    fn closed(&self) -> BoxFut<'static, ()> {
        Box::pin(std::future::pending())
    }
}

/// Bytes an avatar or shared-image route answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotImageContent {
    /// The stored MIME type.
    pub mime_type: String,
    /// Raw bytes.
    pub bytes: Vec<u8>,
}

/// The Bot registry (`dependencies.bots`, `AidenRemoteBotService`).
pub trait RemoteBotsHost: Send + Sync {
    /// `list()`: `{ bots, maxBots, messaging? }`, before any audience projection.
    fn list(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `get(botId, deviceId)`: one Bot's detail.
    fn get<'a>(&'a self, bot_id: &'a str, device_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `create(deviceId, key, body)`.
    fn create<'a>(&'a self, device_id: &'a str, key: &'a str, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `updateIdentity(botId, revision, body, deviceId)`.
    fn update_identity<'a>(
        &'a self,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
        device_id: &'a str,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `capabilityCatalog(deviceId, botId?)`.
    fn capability_catalog<'a>(&'a self, device_id: &'a str, bot_id: Option<&'a str>) -> BoxFut<'a, HostResult<Value>>;
    /// `updateAccess(deviceId, botId, revision, body)`.
    fn update_access<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `createChat(deviceId, botId, key, body)`.
    fn create_chat<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// Whether `delete` exists (`bot-delete-v1`).
    fn supports_delete(&self) -> bool {
        false
    }
    /// `delete(botId, revision)`.
    fn delete<'a>(&'a self, _bot_id: &'a str, _revision: &'a str) -> BoxFut<'a, HostResult<()>> {
        unserved()
    }
    /// Whether `listConversations` exists.
    fn supports_conversations(&self) -> bool {
        false
    }
    /// `listConversations(deviceId, query)` with a parsed query.
    fn list_conversations<'a>(&'a self, _device_id: &'a str, _query: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// Whether `avatarContent`, `putAvatar` and `deleteAvatar` exist.
    fn supports_avatars(&self) -> bool {
        false
    }
    /// `avatarContent(botId, assetRevision)`.
    fn avatar_content<'a>(
        &'a self,
        _bot_id: &'a str,
        _asset_revision: &'a str,
    ) -> BoxFut<'a, HostResult<BotImageContent>> {
        unserved()
    }
    /// `putAvatar(deviceId, botId, revision, key, body)`: the asset metadata, not a Bot detail.
    fn put_avatar<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _revision: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `deleteAvatar(botId, revision)`: the Bot detail.
    fn delete_avatar<'a>(&'a self, _bot_id: &'a str, _revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsChatActivity`: the detail carries `chatActivity` and PATCH accepts it.
    fn supports_chat_activity(&self) -> bool {
        false
    }
    /// `supportsBotMessaging` with `updateMessaging`.
    fn supports_bot_messaging(&self) -> bool {
        false
    }
    /// `updateMessaging(settings)` with parsed settings.
    fn update_messaging<'a>(&'a self, _settings: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
}

/// The durable Bot session service (`dependencies.botSessions`, `AidenRemoteBotSessionService`).
pub trait RemoteBotSessionHost: Send + Sync {
    /// `session(botId, options)`.
    fn session<'a>(&'a self, bot_id: &'a str, audience: BotSessionAudience) -> BoxFut<'a, HostResult<Value>>;
    /// `openEvents(deviceId, botId, response, admit, options)`: the session's event cursor.
    /// `last_event_id` is the reconnecting client's `<epoch>:<seq>`; anything that cannot be resumed
    /// starts with a snapshot. `admit` crosses the revocation fence and must be called at registration.
    fn open_events<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        audience: BotSessionAudience,
        last_event_id: Option<&'a str>,
        admit: &'a (dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Box<dyn SseCursor>>>;
    /// `send(deviceId, botId, key, body, { handoffs })`.
    fn send<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `resume(deviceId, botId, key, body, { handoffs, routineModels })`.
    fn resume<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
        routine_models: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `dismiss(deviceId, botId, key, body, { handoffs })`.
    fn dismiss<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `stop(deviceId, botId, key, body, { handoffs })`.
    fn stop<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `answerQuestion(deviceId, botId, waitId, key, body, { handoffs })`.
    fn answer_question<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `ownsApproval(approvalId)`.
    fn owns_approval(&self, approval_id: &str) -> bool;
    /// `respondApproval(deviceId, approvalId, decision, key, scope, { allowed })`.
    fn respond_approval<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: &'a str,
        key: &'a str,
        scope: Option<&'a str>,
        allowed: bool,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `listRoutines(botId)`.
    fn list_routines<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `createRoutine(deviceId, botId, key, body)`.
    fn create_routine<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `updateRoutine(botId, routineId, revision, body)`.
    fn update_routine<'a>(
        &'a self,
        _bot_id: &'a str,
        _routine_id: &'a str,
        _revision: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `deleteRoutine(botId, routineId, revision)`.
    fn delete_routine<'a>(
        &'a self,
        _bot_id: &'a str,
        _routine_id: &'a str,
        _revision: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        unserved()
    }
    /// `supportsRoutines` (`bot-routines-v1`).
    fn supports_routines(&self) -> bool {
        false
    }
    /// `requestConnection(deviceId, botId, key, body)`.
    fn request_connection<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsConnectionRequests` (`bot-connection-requests-v1`).
    fn supports_connection_requests(&self) -> bool {
        false
    }
    /// `presets()`.
    fn presets(&self) -> BoxFut<'_, HostResult<Value>> {
        unserved()
    }
    /// `createFromPreset(deviceId, key, body, { templates })`: `{ bot, created }`.
    fn create_from_preset<'a>(
        &'a self,
        _device_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
        _templates: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsPresets` (`bot-presets-v1`).
    fn supports_presets(&self) -> bool {
        false
    }
    /// `supportsTemplates` with `templates` (`bot:templates`).
    fn supports_templates(&self) -> bool {
        false
    }
    /// `templates()`: each preset's version, sample and Open as well.
    fn templates(&self) -> BoxFut<'_, HostResult<Value>> {
        unserved()
    }
    /// `introduceCreated(botId)`: a Bot made from its name alone introduces itself.
    fn introduce_created(&self, _bot_id: &str) {}
    /// Whether `olderEntries` exists.
    fn supports_older_entries(&self) -> bool {
        false
    }
    /// `olderEntries(botId, { before, limit? }, options)`.
    fn older_entries<'a>(
        &'a self,
        _bot_id: &'a str,
        _before: &'a str,
        _limit: Option<u32>,
        _audience: BotSessionAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsActivity`.
    fn supports_activity(&self) -> bool {
        false
    }
    /// Whether `withdrawQueued` exists.
    fn supports_withdraw_queued(&self) -> bool {
        false
    }
    /// `withdrawQueued(deviceId, botId, submissionId, key, body)`.
    fn withdraw_queued<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _submission_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsSharedImages` with `sharedImage` (`bot:images`).
    fn supports_images(&self) -> bool {
        false
    }
    /// `sharedImage(botId, entryId)`.
    fn shared_image<'a>(&'a self, _bot_id: &'a str, _entry_id: &'a str) -> BoxFut<'a, HostResult<BotImageContent>> {
        unserved()
    }
    /// `supportsAttachments` with `uploadAttachment` and `removeAttachment`.
    fn supports_attachments(&self) -> bool {
        false
    }
    /// `uploadAttachment(deviceId, botId, body)`.
    fn upload_attachment<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `removeAttachment(deviceId, botId, attachmentId)`.
    fn remove_attachment<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _attachment_id: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        unserved()
    }
    /// `supportsHandoffs` with `answerHandoff`, `openHandoffOnMac`, `pause` and `unpause`.
    fn supports_handoffs(&self) -> bool {
        false
    }
    /// `answerHandoff(deviceId, botId, waitId, key, body, { handoffs: true })`.
    fn answer_handoff<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _wait_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `openHandoffOnMac(deviceId, botId, waitId, key, body)`.
    fn open_handoff_on_mac<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _wait_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `pause(deviceId, botId, key, body, { handoffs: true })`.
    fn pause<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `unpause(deviceId, botId, key, { handoffs: true })`.
    fn unpause<'a>(&'a self, _device_id: &'a str, _bot_id: &'a str, _key: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsAccessRequests` with `answerAccessRequest`.
    fn supports_access_requests(&self) -> bool {
        false
    }
    /// `answerAccessRequest(deviceId, botId, waitId, key, body)`.
    fn answer_access_request<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _wait_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsPlans` with `respondPlan`.
    fn supports_plans(&self) -> bool {
        false
    }
    /// `respondPlan(deviceId, botId, planId, key, body)`.
    fn respond_plan<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _plan_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsIssues` with `actIssue`.
    fn supports_issues(&self) -> bool {
        false
    }
    /// `actIssue(deviceId, botId, issueId, key, body, { accessRequests })`.
    fn act_issue<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _issue_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
        _access_requests: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `openIssueCount(botId, { accessRequests })`, or `None` where the host has no such method.
    fn open_issue_count<'a>(&'a self, _bot_id: &'a str, _access_requests: bool) -> Option<BoxFut<'a, HostResult<u64>>> {
        None
    }
    /// `supportsMemory` with `memory` and `editMemory` (`bot-memory-v1`).
    fn supports_memory(&self) -> bool {
        false
    }
    /// `memory(botId)`.
    fn memory<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `editMemory(deviceId, botId, key, body)`.
    fn edit_memory<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsProactive` with the proposal, suggestion and notification methods.
    fn supports_proactive(&self) -> bool {
        false
    }
    /// `respondRoutineProposal(deviceId, botId, proposalId, key, body)`.
    fn respond_routine_proposal<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _proposal_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `routineSuggestions(botId)`.
    fn routine_suggestions<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `routineNotificationFeed(since, options)`.
    fn routine_notification_feed<'a>(
        &'a self,
        _since: Option<&'a str>,
        _audience: BotNotificationAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsSettingsChanges` with `respondSettingsChange`.
    fn supports_settings_changes(&self) -> bool {
        false
    }
    /// `respondSettingsChange(botId, changeId, body)`.
    fn respond_settings_change<'a>(
        &'a self,
        _bot_id: &'a str,
        _change_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `supportsSuggestions` with the four methods below.
    fn supports_suggestions(&self) -> bool {
        false
    }
    /// `respondSkillProposal(botId, proposalId, body)`.
    fn respond_skill_proposal<'a>(
        &'a self,
        _bot_id: &'a str,
        _proposal_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `respondLesson(botId, lessonId, body)`.
    fn respond_lesson<'a>(
        &'a self,
        _bot_id: &'a str,
        _lesson_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `removeLesson(botId, lessonId, body)`.
    fn remove_lesson<'a>(
        &'a self,
        _bot_id: &'a str,
        _lesson_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
    /// `undoLearning(botId, receiptId, body)`.
    fn undo_learning<'a>(
        &'a self,
        _bot_id: &'a str,
        _receipt_id: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
}

/// `dependencies.botOpenWork`.
pub trait RemoteBotOpenWorkHost: Send + Sync {
    /// `snapshot(botId)`.
    fn snapshot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `mutateByPerson(botId, mutation)` with a parsed mutation.
    fn mutate_by_person<'a>(&'a self, bot_id: &'a str, mutation: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `evidence(botId, itemId, kind)`.
    fn evidence<'a>(
        &'a self,
        bot_id: &'a str,
        item_id: &'a str,
        kind: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>>;
}

/// `dependencies.botPeers`.
pub trait RemoteBotPeersHost: Send + Sync {
    /// `isReady()`; a host without the check is always ready.
    fn is_ready(&self) -> bool {
        true
    }
    /// `settings(botId)`.
    fn settings<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `catalog(botId)`.
    fn catalog<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `exchanges(botId)`.
    fn exchanges<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `exchange(botId, exchangeId)`.
    fn exchange<'a>(&'a self, bot_id: &'a str, exchange_id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>>;
    /// `evidence(botId, exchangeId, kind)`.
    fn evidence<'a>(
        &'a self,
        bot_id: &'a str,
        exchange_id: &'a str,
        kind: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>>;
    /// `mutate(botId, command, lifetime)` with a parsed command.
    fn mutate<'a>(
        &'a self,
        bot_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `stop(botId, exchangeId, command, lifetime)` with a parsed command.
    fn stop<'a>(
        &'a self,
        bot_id: &'a str,
        exchange_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>>;
}

/// `BotConnectorWatchError.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotWatchErrorCode {
    /// The watch or Bot is gone.
    NotFound,
    /// The request is malformed.
    InvalidRequest,
    /// The connector or Bot cannot serve watches now.
    Unavailable,
    /// The watch moved on.
    RevisionConflict,
    /// A replayed mutation carries other fields.
    IdempotencyConflict,
    /// The mutation ledger is full.
    IdempotencyCapacity,
}

/// What a watch operation failed with.
#[derive(Debug)]
pub enum BotWatchError {
    /// `BotConnectorWatchError`: the router maps its code to a status.
    Watch {
        /// The code.
        code: BotWatchErrorCode,
        /// Safe text for the person.
        message: String,
        /// `details.currentRevision`.
        current_revision: Option<String>,
    },
    /// Any other failure passes through.
    Host(aiden_remote_host::HostError),
}

impl From<aiden_remote_host::HostError> for BotWatchError {
    fn from(error: aiden_remote_host::HostError) -> Self {
        Self::Host(error)
    }
}

/// A watch operation's result.
pub type BotWatchResult = Result<Value, BotWatchError>;

/// `dependencies.botWatches`. Every mutation's fields carry the path's `botId` and `id`.
pub trait RemoteBotWatchesHost: Send + Sync {
    /// `list(botId)`.
    fn list<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotWatchResult>;
    /// `discoverSources(botId, lifetime)`.
    fn discover_sources<'a>(
        &'a self,
        bot_id: &'a str,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, BotWatchResult>;
    /// `create(input)`.
    fn create<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
    /// `update(input)`.
    fn update<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
    /// `setEnabled(input)`.
    fn set_enabled<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
    /// `remove(input)`.
    fn remove<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
    /// `testCheck(input)`.
    fn test_check<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
    /// `runNow(input)`.
    fn run_now<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult>;
}

/// `dependencies.botRoutineModels`.
pub trait RemoteBotRoutineModelsHost: Send + Sync {
    /// `listRoutines(botId)`.
    fn list_routines<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `resumeStatus(botId)`.
    fn resume_status<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `read(botId, routineId)`.
    fn read<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `catalog(botId, routineId)`.
    fn catalog<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `readRuns(botId, routineId)`.
    fn read_runs<'a>(&'a self, bot_id: &'a str, routine_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `save(input, lifetime)` with a parsed input naming its Bot and routine.
    fn save<'a>(
        &'a self,
        input: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>>;
}

/// `dependencies.botAllowed`.
pub trait RemoteBotAllowedHost: Send + Sync {
    /// `list(deviceId, botId, cursor?)`.
    fn list<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        cursor: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `remove(deviceId, botId, entryId)`.
    fn remove<'a>(&'a self, device_id: &'a str, bot_id: &'a str, entry_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
}

impl RemoteBotAllowedHost for allowed::AidenRemoteBotAllowList {
    fn list<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        cursor: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(allowed::AidenRemoteBotAllowList::list(self, device_id, bot_id, cursor))
    }

    fn remove<'a>(&'a self, device_id: &'a str, bot_id: &'a str, entry_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(allowed::AidenRemoteBotAllowList::remove(self, device_id, bot_id, entry_id))
    }
}

/// `dependencies.spending`.
pub trait RemoteSpendingHost: Send + Sync {
    /// `chat(chatId)`.
    fn chat<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `allowMoreChat(chatId, revision)`.
    fn allow_more_chat<'a>(&'a self, chat_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `bot(botId)`.
    fn bot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `allowMoreBot(botId, revision)`.
    fn allow_more_bot<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>>;
    /// `supportsBotList` with `bots`.
    fn supports_bot_list(&self) -> bool {
        false
    }
    /// `bots(listed)`: spend of the Bots the device may list.
    fn bots<'a>(&'a self, _listed: &'a HashSet<String>) -> BoxFut<'a, HostResult<Value>> {
        unserved()
    }
}

/// When a Bot was last active and how its last turn ended (`AidenRemoteBotRecency`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BotRecency {
    /// Epoch milliseconds.
    pub last_active_at: Option<f64>,
    /// `lastTurnEnd`.
    pub last_turn_end: Option<Value>,
}

/// `botNeedsYou(botIds)`: the Bots waiting on the person.
pub type BotNeedsYouFn = Arc<dyn Fn(Vec<String>) -> BoxFut<'static, HostResult<HashSet<String>>> + Send + Sync>;
/// `botRecency(botIds)`.
pub type BotRecencyFn =
    Arc<dyn Fn(Vec<String>) -> BoxFut<'static, HostResult<HashMap<String, BotRecency>>> + Send + Sync>;

/// The Bot, spending and webhook ports a host mounts on [`crate::router::RouterExtensions`].
#[derive(Clone, Default)]
pub struct RemoteBotsExtensions {
    /// The Bot registry.
    pub bots: Option<Arc<dyn RemoteBotsHost>>,
    /// Durable Bot sessions.
    pub sessions: Option<Arc<dyn RemoteBotSessionHost>>,
    /// Bot allow lists (`bot:allowed`).
    pub allowed: Option<Arc<dyn RemoteBotAllowedHost>>,
    /// Bot Open work (`bot:open-work`).
    pub open_work: Option<Arc<dyn RemoteBotOpenWorkHost>>,
    /// Bot peers (`bot:peers`).
    pub peers: Option<Arc<dyn RemoteBotPeersHost>>,
    /// Connector watches (`bot:watches`).
    pub watches: Option<Arc<dyn RemoteBotWatchesHost>>,
    /// Routine models (`bot:routine-models`).
    pub routine_models: Option<Arc<dyn RemoteBotRoutineModelsHost>>,
    /// Bot conversation files (`/bot-conversations/:chatId/files*`).
    pub files: Option<Arc<dyn files::RemoteBotFilesHost>>,
    /// Spending limits.
    pub spending: Option<Arc<dyn RemoteSpendingHost>>,
    /// Which Bots wait on the person (`bot:needs-you`).
    pub needs_you: Option<BotNeedsYouFn>,
    /// Bot recency (`bot:last-active`).
    pub recency: Option<BotRecencyFn>,
    /// Signed Bot routine links (`POST /hooks/bot-routines/:token`).
    pub routine_webhook: Option<Arc<dyn webhooks::BotRoutineWebhook>>,
    /// Chat task links (`POST /hooks/tasks/:token`).
    pub task_webhook: Option<Arc<dyn webhooks::TaskTriggerWebhook>>,
}
