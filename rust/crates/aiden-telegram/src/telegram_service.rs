//! Production Telegram service and multi-profile manager.
//! Port of `main/services/telegram/telegram-service.ts` (plus handler helpers matching
//! `main/handlers/telegram.ts` so desktop and headless hosts can mount Telegram cleanly).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use aiden_core::{Clock, SystemClock};
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::model_visibility::first_visible_model_for_provider;
use async_trait::async_trait;
use indexmap::IndexMap;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::binding_authority::{TelegramBotBindingAuthorityNarrower, TelegramBotBindingNarrowingPort};
use crate::binding_store::{TelegramBotBinding, TelegramBotBindingStorePort};
use crate::binding_validation::{
    TelegramBotBindingValidationDeps, TelegramBotBindingValidator, ValidatedChatAccess, ValidatedManagedWorkspace,
};
use crate::bot_api::{
    HttpTelegramFileDownloader, HttpTelegramTransport, HttpTelegramUploadTransport, SendDocumentParams,
    SendMessageParams, SendRichMessageParams, SendVoiceParams, TelegramBotApi, TelegramDeadline, TelegramMessage,
    TelegramUpdate, token_resolver,
};
use crate::bot_reply_outbox::{
    AdmitError, AdmitResult, BotReplyRow, BotSessionPort, BotSessionStateKind, OutboxPublicationFence,
    TelegramBotIngress, TelegramBotIngressHost, TelegramBotMessage, TelegramBotReply, TelegramBotRoutineDelivery,
};
use crate::bot_telegram_handler::{BotTelegramProfile, BotTelegramTarget};
use crate::config::{TelegramConfig, TelegramConfigDeps};
use crate::controls::{
    TELEGRAM_COMMANDS, TelegramExtensionSectionButton, TelegramModelChoice, TelegramProviderInfo,
    TelegramProviderModelMeta, TelegramWorkspaceChoice, telegram_model_choice, visible_telegram_model_choices,
};
use crate::direct_runtime::{
    TelegramDirectAttachmentInput, TelegramDirectMessageInput, TelegramDirectProfileSummary, TelegramDirectRuntime,
    TelegramDirectTargetSummary, TelegramDirectVoiceInput, TelegramThreadSelector,
};
use crate::extension_registry::{TelegramExtensionContext, TelegramVoiceSynthesisResult, get_telegram_extensions};
use crate::inbound::{StoreInboundFileInput, TelegramInboundContent, TranscribeAudioInput};
use crate::markdown::{chunk_for_telegram, chunk_rich_markdown, markdown_to_telegram_html};
use crate::outbound::{TelegramButtonScope, TelegramButtonStore, plan_telegram_reply};
use crate::ownership::{OwnershipAcquireResult, TelegramOwnershipLease, TelegramOwnershipOptions};
use crate::profile_config::{
    DEFAULT_TELEGRAM_PROFILE, list_telegram_profile_names, normalize_telegram_profile_name, project_telegram_profile,
    telegram_bot_notice_audience_id, telegram_profile_from_settings, telegram_profile_patch,
    telegram_profile_runtime_file, telegram_profile_token_key,
};
use crate::profile_mutation_fence::TelegramProfileMutationFence;
use crate::queue::{TelegramBotBindingSnapshot, TelegramSkillInvocation};
use crate::service_core::{
    DurableBotSessionState, OutboundAttachmentBytes, TelegramBotBindingLookup, TelegramDiagnosticEvent,
    TelegramExtensionStatus, TelegramPromptCommand, TelegramRunInputRequest, TelegramRunInputResult,
    TelegramServiceConfig, TelegramServiceCore, TelegramServiceExtensionContext, TelegramServiceHost,
    TelegramServiceState, TelegramServiceStatus, telegram_bot_binding_key,
};
use crate::session::{
    ContextLifecyclePort, TelegramCompactionResult, TelegramLifecycleAdapter, create_telegram_lifecycle_adapter,
};
use crate::telegram_turn::{
    BotTurnAuthorityPreflightInput, ResolvedTelegramProvider, TelegramChatRecord, TelegramChatStore, TelegramLlmClient,
    TelegramStoredProviderRef, TelegramTurnDeps, TelegramWorkspaceResolution,
};
use crate::thread_store::{TelegramThreadStore, TelegramThreadTarget};
use crate::types::{
    PatchField, TelegramActivityLevel, TelegramAppSettings, TelegramProfileSettings, TelegramRenderingMode,
    TelegramSettingsPatch, TelegramVoiceMode, TelegramWorkspaceRef,
};
use crate::workspace_core::is_telegram_folder_workspace;

/// Provider identifier used for Telegram channel secrets and metadata.
pub const TELEGRAM_PROVIDER_ID: &str = "telegram";

const MAX_NAMED_TELEGRAM_PROFILES: usize = 16;
const MAX_OUTBOUND_DOCUMENT_BYTES: u64 = 50 * 1024 * 1024;
const MAX_VOICE_BYTES: usize = 20 * 1024 * 1024;
const INBOUND_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

/// Built-in desktop-only skills excluded from Telegram slash commands
/// (`DESKTOP_ARTIFACT_SKILLS`, `DESKTOP_HOOK_SKILLS`, `DESIGN_CANVAS_SKILLS`).
const EXCLUDED_TELEGRAM_SKILLS: &[&str] = &["builtin:aiden-artifacts", "builtin:aiden-hooks", "builtin:aiden-design"];

/// Agent harness providers that require interactive desktop approvals (`ACP_HARNESS_PROVIDER_IDS`).
const ACP_HARNESS_PROVIDER_IDS: &[&str] = &["antigravity"];

fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid static regex: {e}"))
}

static TELEGRAM_BUTTON_DIRECTIVE_RE: LazyLock<Regex> =
    LazyLock::new(|| static_regex(r"(?im)^<!--[ \t]*telegram_button\b"));

static EXT_CALLBACK_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"^ext:([a-z][a-z0-9_-]{0,31}):"));

static SAFE_FILENAME_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"[^A-Za-z0-9._-]+"));

static SKILL_CMD_SLUG_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"[^a-z0-9_]+"));

static WHITESPACE_COLLAPSE_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\s+"));

fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

fn unattended_fallback_provider_id(last_provider_id: Option<&str>) -> Option<&str> {
    last_provider_id.filter(|id| !id.is_empty() && !is_acp_harness_provider(id))
}

fn can_use_gemini_chat_model(scope: Option<&str>, provider_id: &str) -> bool {
    provider_id != "google" || scope != Some("transcription_only")
}

fn collapse_and_truncate(text: &str, max_chars: usize) -> String {
    WHITESPACE_COLLAPSE_RE.replace_all(text, " ").chars().take(max_chars).collect()
}

fn system_now_ms() -> i64 {
    SystemClock::new().now_ms()
}

fn binding_to_snapshot(binding: &TelegramBotBinding) -> TelegramBotBindingSnapshot {
    TelegramBotBindingSnapshot {
        bot_id: binding.bot_id.clone(),
        profile: binding.profile.clone(),
        chat_id: binding.chat_id,
        thread_id: binding.thread_id,
        owner_user_id: binding.owner_user_id,
        workspace_id: binding.workspace_id.clone(),
        backing_workspace_id: binding.backing_workspace_id.clone(),
        backing_chat_id: binding.backing_chat_id.clone(),
        enabled: Some(binding.enabled),
    }
}

/// Settings snapshot read by [`TelegramService`] from the host config store.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelegramServiceSettings {
    pub telegram: TelegramAppSettings,
    /// `"transcription_only"` or `"models_and_transcription"`.
    pub gemini_usage_scope: Option<String>,
    /// `hiddenModelsByProvider` JSON document from settings.
    pub hidden_models_by_provider: Option<aiden_json::Value>,
}

/// Explicit partial update applied to the host config store by [`TelegramService`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramConfigStorePatch {
    pub telegram_enabled: PatchField<bool>,
    pub telegram_allowed_user_id: PatchField<i64>,
    pub telegram_provider_id: PatchField<String>,
    pub telegram_model: PatchField<String>,
    pub telegram_thinking_level: PatchField<String>,
    pub telegram_draft_previews: PatchField<bool>,
    pub telegram_activity: PatchField<TelegramActivityLevel>,
    pub telegram_rendering: PatchField<TelegramRenderingMode>,
    pub telegram_voice_mode: PatchField<TelegramVoiceMode>,
    pub telegram_workspace_id: PatchField<String>,
    pub telegram_threaded_mode: PatchField<bool>,
    pub telegram_active_profile: PatchField<String>,
    pub telegram_profiles: PatchField<BTreeMap<String, TelegramProfileSettings>>,
    pub last_provider_id: PatchField<String>,
    pub last_model: PatchField<String>,
}

impl TelegramConfigStorePatch {
    fn from_default_profile_update(updated: TelegramAppSettings) -> Self {
        Self {
            telegram_enabled: PatchField::Set(updated.telegram_enabled),
            telegram_allowed_user_id: PatchField::Set(updated.telegram_allowed_user_id),
            telegram_provider_id: PatchField::Set(updated.telegram_provider_id),
            telegram_model: PatchField::Set(updated.telegram_model),
            telegram_thinking_level: PatchField::Set(updated.telegram_thinking_level),
            telegram_draft_previews: PatchField::Set(updated.telegram_draft_previews),
            telegram_activity: PatchField::Set(updated.telegram_activity),
            telegram_rendering: PatchField::Set(updated.telegram_rendering),
            telegram_voice_mode: PatchField::Set(updated.telegram_voice_mode),
            telegram_workspace_id: PatchField::Set(updated.telegram_workspace_id),
            telegram_threaded_mode: PatchField::Set(updated.telegram_threaded_mode),
            ..Self::default()
        }
    }
}

/// Provider entry exposed to [`TelegramService`] for model selection and turn resolution.
#[derive(Debug, Clone, Default)]
pub struct TelegramServiceProvider {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: Option<String>,
    pub models: Vec<String>,
    pub model_metadata: BTreeMap<String, TelegramProviderModelMeta>,
    pub default_model: Option<String>,
    pub needs_key: bool,
    pub has_key: bool,
    pub deployment: Option<String>,
    pub is_builtin: bool,
}

impl TelegramServiceProvider {
    fn to_stored_ref(&self) -> TelegramStoredProviderRef {
        TelegramStoredProviderRef {
            id: self.id.clone(),
            kind: self.kind.clone(),
            label: self.label.clone(),
            base_url: self.base_url.clone(),
            needs_key: self.needs_key,
            deployment: self.deployment.clone(),
            is_builtin: Some(self.is_builtin),
        }
    }

    fn to_provider_info(&self) -> TelegramProviderInfo {
        TelegramProviderInfo {
            id: self.id.clone(),
            label: self.label.clone(),
            model_metadata: self.model_metadata.clone(),
        }
    }
}

/// Workspace skill descriptor exposed for Telegram prompt commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramWorkspaceSkill {
    pub stable_id: String,
    pub name: String,
    pub description: Option<String>,
    pub invocation_id: String,
    pub available: bool,
}

/// Bot metadata read by [`TelegramService`] for incarnation checks and display names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramBotInfo {
    pub id: String,
    pub name: String,
    pub created_at: i64,
}

/// Bot subsystem dependencies injected when the host supports Bots (`hostPlatformCapabilities().bots`).
#[async_trait]
pub trait TelegramServiceBotDeps: Send + Sync {
    fn binding_store(&self) -> Arc<dyn TelegramBotBindingStorePort>;
    fn bot_session_port(&self) -> Arc<dyn BotSessionPort>;

    async fn bot_session_state(&self, bot_id: &str) -> Result<DurableBotSessionState, String>;
    async fn bot_session_stop(
        &self,
        bot_id: &str,
        expected_submission_id: Option<&str>,
    ) -> Result<DurableBotSessionState, String>;

    async fn get_bot(&self, bot_id: &str) -> Result<Option<TelegramBotInfo>, String>;
    async fn is_bot_deletion_pending(&self, bot_id: &str) -> Result<bool, String>;
    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String>;
    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String>;
    async fn revoke_notice_audience(&self, audience_id: &str) -> Result<(), String>;
    async fn preflight_bot_turn_authority(&self, input: BotTurnAuthorityPreflightInput) -> Result<(), String>;

    /// Persist an inbound Telegram attachment inside a Bot's managed workspace inbox.
    /// Must never fall through to a regular workspace or global inbox.
    async fn write_bot_inbound_attachment(
        &self,
        bot_id: &str,
        workspace_id: Option<&str>,
        profile: &str,
        leaf: &str,
        bytes: &[u8],
    ) -> Result<String, String>;
}

/// Host runtime dependencies required to construct [`TelegramService`].
///
/// Desktop (`aiden-desktop`) and headless test harnesses implement this single trait to
/// wire settings, secrets, providers, LLM turns, context lifecycle, workspaces, and
/// optional Bot runtime support into [`TelegramService`].
#[async_trait]
pub trait TelegramServiceRuntimeDeps: Send + Sync {
    fn user_data_dir(&self) -> PathBuf;

    fn now(&self) -> i64 {
        system_now_ms()
    }

    /// Override the Telegram Bot API base URL (e.g. `http://127.0.0.1:<port>` for loopback tests).
    /// `None` uses the production `https://api.telegram.org` host.
    fn api_base_url(&self) -> Option<String> {
        None
    }

    /// Optional request deadline factory override for deterministic tests.
    fn api_deadline(&self) -> Option<TelegramDeadline> {
        None
    }

    /// Optional Bot subsystem dependencies (`None` when `hostPlatformCapabilities().bots` is false).
    fn bot_deps(&self) -> Option<Arc<dyn TelegramServiceBotDeps>> {
        None
    }

    async fn get_settings(&self) -> Result<TelegramServiceSettings, String>;
    async fn set_settings(&self, patch: TelegramConfigStorePatch) -> Result<TelegramServiceSettings, String>;

    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceRef>, String>;
    async fn get_workspace(&self, workspace_id: &str) -> Result<Option<TelegramWorkspaceRef>, String>;

    async fn get_secret(&self, key: &str) -> Result<Option<String>, String>;
    async fn has_secret(&self, key: &str) -> Result<bool, String>;
    async fn set_secret(&self, key: &str, value: &str) -> Result<(), String>;
    async fn delete_secret(&self, key: &str) -> Result<(), String>;

    async fn list_providers(&self) -> Result<Vec<TelegramServiceProvider>, String>;
    async fn get_provider(&self, provider_id: &str) -> Result<Option<TelegramServiceProvider>, String>;

    fn llm_client(&self) -> &dyn TelegramLlmClient;
    fn chat_store(&self) -> &dyn TelegramChatStore;
    fn context_lifecycle(&self) -> Arc<dyn ContextLifecyclePort>;

    /// Stop an active chat's running turn (used by `abort_chat` after `lifecycle.cancel_chat`).
    async fn stop_chat_work(&self, chat_id: &str) -> Result<bool, String>;
    /// Admit `/steer` input into a running turn.
    async fn admit_run_input(&self, request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String>;

    fn broadcast_chat_metadata(&self, _chat: &TelegramChatRecord) {}
    fn broadcast_chats_changed(&self) {}
    fn broadcast_model_selection_changed(&self, _provider_id: &str, _model: &str) {}

    async fn transcribe_audio(&self, _input: TranscribeAudioInput) -> Option<Result<String, String>> {
        None
    }

    async fn list_workspace_skills(&self, _workspace_id: &str) -> Result<Vec<TelegramWorkspaceSkill>, String> {
        Ok(Vec::new())
    }

    async fn validate_skill_invocation(&self, _selection: &TelegramSkillInvocation) -> Option<Result<(), String>> {
        None
    }

    fn log_info(&self, _profile: &str, _message: &str) {}
    fn log_warn(&self, _profile: &str, _message: &str) {}
    fn log_error(&self, _profile: &str, _message: &str, _cause: Option<&str>) {}
}

/// Summary of one profile returned by [`TelegramService::list_profiles`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramProfileListEntry {
    pub name: String,
    pub settings: TelegramProfileSettings,
    pub has_token: bool,
    pub status: TelegramServiceState,
}

/// Full status snapshot matching `main/handlers/telegram.ts::TelegramStatusResponse` (`telegram:get`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramStatusResponse {
    pub enabled: bool,
    pub has_token: bool,
    pub allowed_user_id: Option<i64>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub workspace_id: Option<String>,
    pub polling: bool,
    pub bot_username: Option<String>,
    pub queued_count: usize,
    pub thinking_level: Option<String>,
    pub draft_previews: bool,
    pub activity: TelegramActivityLevel,
    pub rendering: TelegramRenderingMode,
    pub voice_mode: TelegramVoiceMode,
    pub active_profile: String,
    pub profiles: Vec<TelegramProfileListEntry>,
    pub threaded_mode: bool,
    pub recent_diagnostics: Vec<TelegramDiagnosticEvent>,
    pub last_error: Option<String>,
}

/// Input for [`TelegramService::set_experience`] (`telegram:setExperience`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramExperienceInput {
    pub thinking_level: Option<String>,
    pub draft_previews: bool,
    pub activity: TelegramActivityLevel,
    pub rendering: TelegramRenderingMode,
    pub voice_mode: TelegramVoiceMode,
    pub threaded_mode: bool,
}

/// Input for [`TelegramService::deliver_bot_routine_result`].
#[derive(Clone)]
pub struct DeliverBotRoutineResultInput {
    pub bot_id: String,
    pub request_id: String,
    pub routine_name: String,
    pub text: String,
    pub bot_incarnation: Option<String>,
    pub publication: Option<Arc<dyn OutboxPublicationFence>>,
}

/// Validated direct-delivery target resolved for a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DirectTarget {
    chat_id: i64,
    thread_id: Option<i64>,
    workspace_id: Option<String>,
}

/// Validate a voice synthesis output from an extension provider.
pub fn validate_voice_result(mut voice: TelegramVoiceSynthesisResult) -> Result<TelegramVoiceSynthesisResult, String> {
    if voice.bytes.is_empty() {
        return Err("Telegram voice providers must return non-empty audio bytes.".to_owned());
    }
    if voice.bytes.len() > MAX_VOICE_BYTES {
        return Err("Telegram voice messages are limited to 20 MB.".to_owned());
    }
    let name = voice.name.unwrap_or_else(|| "aiden-voice.ogg".to_owned());
    let lower_name = name.to_ascii_lowercase();
    let valid_ext = lower_name.ends_with(".ogg") || lower_name.ends_with(".opus");
    let valid_mime = voice.mime_type.as_deref().is_none_or(|mime| mime == "audio/ogg" || mime == "audio/opus");
    if !valid_ext || !valid_mime {
        return Err("Telegram-native voice providers must return OGG/Opus audio.".to_owned());
    }
    voice.name = Some(name);
    Ok(voice)
}

/// Read an outbound attachment from inside a folder workspace with realpath containment.
pub async fn read_workspace_attachment(
    deps: &dyn TelegramServiceRuntimeDeps,
    workspace_id: Option<&str>,
    requested_path: &str,
) -> Result<OutboundAttachmentBytes, String> {
    let Some(workspace_id) = workspace_id.filter(|id| !id.is_empty()) else {
        return Err("Choose a folder workspace before attaching local files.".to_owned());
    };
    let workspace = deps.get_workspace(workspace_id).await?;
    let Some(folder_path) =
        workspace.as_ref().filter(|ws| is_telegram_folder_workspace(Some(ws))).and_then(|ws| ws.folder_path.as_deref())
    else {
        return Err("The selected workspace is unavailable.".to_owned());
    };

    let root = fs::canonicalize(folder_path).map_err(|e| e.to_string())?;
    let requested = Path::new(requested_path);
    let candidate = if requested.is_absolute() { requested.to_path_buf() } else { root.join(requested) };
    let resolved = fs::canonicalize(&candidate).map_err(|e| e.to_string())?;
    if !resolved.starts_with(&root) {
        return Err("Attachments must stay inside the selected workspace.".to_owned());
    }
    let metadata = fs::metadata(&resolved).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("The attachment is not a regular file.".to_owned());
    }
    if metadata.len() > MAX_OUTBOUND_DOCUMENT_BYTES {
        return Err("Telegram documents are limited to 50 MB.".to_owned());
    }
    let extension = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    let mime_type = match extension.as_str() {
        ".pdf" => "application/pdf",
        ".json" => "application/json",
        ".txt" => "text/plain",
        ".md" => "text/markdown",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".webp" => "image/webp",
        ".zip" => "application/zip",
        ".csv" => "text/csv",
        ".mp4" => "video/mp4",
        ".mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
    .to_owned();
    let bytes = fs::read(&resolved).map_err(|e| e.to_string())?;
    let name = resolved.file_name().and_then(|n| n.to_str()).unwrap_or("attachment").to_owned();
    Ok(OutboundAttachmentBytes { bytes, name, mime_type })
}

fn sanitize_inbound_filename(name: &str) -> String {
    let base = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let cleaned = SAFE_FILENAME_RE.replace_all(base, "_");
    let chars: Vec<char> = cleaned.chars().collect();
    let tail: String =
        if chars.len() > 120 { chars[chars.len() - 120..].iter().collect() } else { cleaned.into_owned() };
    if tail.is_empty() { "telegram-file".to_owned() } else { tail }
}

fn ensure_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(dir)
}

async fn get_profile_settings(
    deps: &dyn TelegramServiceRuntimeDeps,
    profile: &str,
) -> Result<TelegramAppSettings, String> {
    let settings = deps.get_settings().await?;
    Ok(project_telegram_profile(&settings.telegram, profile))
}

async fn set_profile_settings(
    deps: &dyn TelegramServiceRuntimeDeps,
    settings_lock: &AsyncMutex<()>,
    profile: &str,
    patch: &TelegramSettingsPatch,
) -> Result<TelegramAppSettings, String> {
    let _guard = settings_lock.lock().await;
    let current = deps.get_settings().await?;
    let patched = telegram_profile_patch(&current.telegram, profile, patch);
    let store_patch = if profile != DEFAULT_TELEGRAM_PROFILE {
        TelegramConfigStorePatch {
            telegram_profiles: PatchField::Set(patched.telegram_profiles),
            last_provider_id: patch.last_provider_id.clone(),
            last_model: patch.last_model.clone(),
            ..TelegramConfigStorePatch::default()
        }
    } else {
        let mut p = TelegramConfigStorePatch::from_default_profile_update(patched);
        p.last_provider_id = patch.last_provider_id.clone();
        p.last_model = patch.last_model.clone();
        p
    };
    let updated = deps.set_settings(store_patch).await?;
    Ok(project_telegram_profile(&updated.telegram, profile))
}

async fn revoke_telegram_bot_notice_for_current_owner(
    deps: &dyn TelegramServiceRuntimeDeps,
    profile: &str,
) -> Result<(), String> {
    let Some(bots) = deps.bot_deps() else {
        return Ok(());
    };
    let settings = get_profile_settings(deps, profile).await?;
    let Some(owner_user_id) = settings.telegram_allowed_user_id else {
        return Ok(());
    };
    let audience_id = telegram_bot_notice_audience_id(profile, owner_user_id)?;
    bots.revoke_notice_audience(&audience_id).await
}

async fn resolve_provider(
    deps: &dyn TelegramServiceRuntimeDeps,
    profile: &str,
    requested_provider_id: Option<&str>,
    requested_model: Option<&str>,
) -> Result<Option<ResolvedTelegramProvider>, String> {
    if requested_provider_id.is_some() != requested_model.is_some() {
        return Ok(None);
    }
    let full_settings = deps.get_settings().await?;
    let settings = project_telegram_profile(&full_settings.telegram, profile);
    let provider_id = requested_provider_id
        .map(str::to_owned)
        .or_else(|| settings.telegram_provider_id.clone())
        .or_else(|| unattended_fallback_provider_id(settings.last_provider_id.as_deref()).map(str::to_owned));
    let Some(provider_id) = provider_id else {
        return Ok(None);
    };
    let Some(provider) = deps.get_provider(&provider_id).await? else {
        return Ok(None);
    };
    if !can_use_gemini_chat_model(full_settings.gemini_usage_scope.as_deref(), &provider_id) {
        return Ok(None);
    }
    // Telegram turns run unattended; agent harnesses need approvals answered here.
    if is_acp_harness_provider(&provider_id) {
        return Ok(None);
    }
    let model = requested_model.map(str::to_owned).or_else(|| settings.telegram_model.clone()).or_else(|| {
        let last_model = if settings.last_provider_id.as_deref() == Some(provider_id.as_str()) {
            settings.last_model.as_deref()
        } else {
            None
        };
        first_visible_model_for_provider(
            full_settings.hidden_models_by_provider.as_ref(),
            &provider_id,
            &provider.models,
            &[last_model, provider.default_model.as_deref()],
        )
        .map(str::to_owned)
    });
    let Some(model) = model else {
        return Ok(None);
    };
    Ok(Some(ResolvedTelegramProvider { provider_id, model, provider: provider.to_stored_ref() }))
}

async fn resolve_workspace(
    deps: &dyn TelegramServiceRuntimeDeps,
    workspace_id: Option<&str>,
) -> Result<TelegramWorkspaceResolution, String> {
    let Some(workspace_id) = workspace_id.filter(|id| !id.is_empty()) else {
        return Ok(TelegramWorkspaceResolution::Assistant);
    };
    let workspace = deps.get_workspace(workspace_id).await?;
    match workspace {
        Some(ws) if is_telegram_folder_workspace(Some(&ws)) => {
            Ok(TelegramWorkspaceResolution::Project { workspace_id: ws.id })
        }
        _ => Ok(TelegramWorkspaceResolution::Stale),
    }
}

async fn list_telegram_models(deps: &dyn TelegramServiceRuntimeDeps) -> Result<Vec<TelegramModelChoice>, String> {
    let (providers_res, settings_res) = tokio::join!(deps.list_providers(), deps.get_settings());
    let providers = providers_res?;
    let settings = settings_res?;
    let mut by_id: IndexMap<String, TelegramServiceProvider> = IndexMap::new();
    for provider in providers {
        if (provider.has_key || !provider.needs_key) && !is_acp_harness_provider(&provider.id) {
            by_id.insert(provider.id.clone(), provider);
        }
    }
    let mut models = Vec::new();
    for provider in by_id.values() {
        let info = provider.to_provider_info();
        for model in &provider.models {
            models.push(telegram_model_choice(&info, model));
        }
    }
    Ok(visible_telegram_model_choices(&models, settings.hidden_models_by_provider.as_ref()))
}

struct ProfileConfigDeps {
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    settings_lock: Arc<AsyncMutex<()>>,
    profile: String,
    token_key: String,
    runtime_file: String,
}

#[async_trait]
impl TelegramConfigDeps for ProfileConfigDeps {
    async fn get_settings(&self) -> Result<TelegramAppSettings, String> {
        get_profile_settings(self.deps.as_ref(), &self.profile).await
    }

    async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String> {
        set_profile_settings(self.deps.as_ref(), &self.settings_lock, &self.profile, &patch).await
    }

    async fn has_token(&self) -> Result<bool, String> {
        self.deps.has_secret(&self.token_key).await
    }

    fn resolve_root_dir(&self) -> PathBuf {
        self.deps.user_data_dir()
    }

    fn runtime_file_name(&self) -> &str {
        &self.runtime_file
    }
}

struct ProfileTurnDeps {
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    profile: String,
}

#[async_trait]
impl TelegramTurnDeps for ProfileTurnDeps {
    fn llm_client(&self) -> &dyn TelegramLlmClient {
        self.deps.llm_client()
    }

    fn chat_store(&self) -> &dyn TelegramChatStore {
        self.deps.chat_store()
    }

    async fn resolve_provider(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<Option<ResolvedTelegramProvider>, String> {
        resolve_provider(self.deps.as_ref(), &self.profile, provider_id, model).await
    }

    async fn resolve_thinking_level(&self) -> Result<Option<String>, String> {
        Ok(get_profile_settings(self.deps.as_ref(), &self.profile).await?.telegram_thinking_level)
    }

    fn broadcast_metadata(&self, chat: &TelegramChatRecord) {
        self.deps.broadcast_chat_metadata(chat);
    }

    async fn resolve_workspace(&self, workspace_id: Option<&str>) -> Result<TelegramWorkspaceResolution, String> {
        resolve_workspace(self.deps.as_ref(), workspace_id).await
    }

    async fn preflight_bot_turn_authority(&self, input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        match self.deps.bot_deps() {
            Some(bots) => bots.preflight_bot_turn_authority(input).await,
            None => Err("Bot turn authority is unavailable.".to_owned()),
        }
    }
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

struct ServiceBindingValidationDeps {
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    bots: Arc<dyn TelegramServiceBotDeps>,
}

#[async_trait]
impl TelegramBotBindingValidationDeps for ServiceBindingValidationDeps {
    async fn get_bot(&self, bot_id: &str) -> Result<Option<String>, String> {
        Ok(self.bots.get_bot(bot_id).await?.map(|b| b.id))
    }

    async fn get_profile_owner_user_id(&self, profile: &str) -> Result<Option<i64>, String> {
        Ok(get_profile_settings(self.deps.as_ref(), profile).await?.telegram_allowed_user_id)
    }

    async fn get_active_binding(&self, bot_id: &str) -> Result<Option<TelegramBotBinding>, String> {
        self.bots.binding_store().get(bot_id, false).await
    }

    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String> {
        self.bots.resolve_managed_workspace(bot_id).await
    }

    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String> {
        self.bots.get_chat_access(chat_id).await
    }
}

struct ProfileBotIngressHost {
    profile: String,
    api: TelegramBotApi,
    button_store: Arc<TelegramButtonStore>,
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    bots: Arc<dyn TelegramServiceBotDeps>,
}

impl ProfileBotIngressHost {
    async fn assert_live_incarnation(&self, bot_id: Option<&str>, bot_incarnation: Option<&str>) -> Result<(), String> {
        let Some(incarnation) = bot_incarnation else {
            return Ok(());
        };
        let Some(bot_id) = bot_id else {
            return Err("This Telegram result belongs to a retired Bot.".to_owned());
        };
        let bot_created_at = self.bots.get_bot(bot_id).await?.map(|b| b.created_at.to_string());
        if bot_created_at.as_deref() != Some(incarnation) || self.bots.is_bot_deletion_pending(bot_id).await? {
            return Err("This Telegram result belongs to a retired Bot.".to_owned());
        }
        Ok(())
    }
}

#[async_trait]
impl TelegramBotIngressHost for ProfileBotIngressHost {
    async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String> {
        let mut markdown = reply.text.clone();
        let mut reply_markup = None;
        let mut registered_ids = Vec::new();
        if TELEGRAM_BUTTON_DIRECTIVE_RE.is_match(&reply.text)
            && let Some(current_binding) =
                self.bots.binding_store().resolve(&self.profile, reply.chat_id, reply.thread_id).await?
            && current_binding.enabled
            && current_binding.owner_user_id == reply.owner_user_id
        {
            let snapshot = binding_to_snapshot(&current_binding);
            let binding_key = telegram_bot_binding_key(Some(&snapshot));
            let planned = plan_telegram_reply(&reply.text, |action| {
                let id = self.button_store.register(
                    action,
                    Some(TelegramButtonScope {
                        profile: Some(self.profile.clone()),
                        chat_id: reply.chat_id,
                        thread_id: reply.thread_id,
                        owner_user_id: reply.owner_user_id,
                        message_id: None,
                        binding_key: Some(binding_key.clone()),
                    }),
                );
                registered_ids.push(id.clone());
                id
            });
            markdown = planned.markdown;
            reply_markup = planned.reply_markup;
        }

        let chunks = chunk_for_telegram(&markdown_to_telegram_html(&markdown));
        for (index, chunk) in chunks.iter().enumerate() {
            self.assert_live_incarnation(reply.bot_id.as_deref(), reply.bot_incarnation.as_deref()).await?;
            let is_last = index + 1 == chunks.len();
            let markup_for_chunk =
                if is_last { reply_markup.as_ref().and_then(|m| serde_json::to_value(m).ok()) } else { None };
            let sent = self
                .api
                .send_message(SendMessageParams {
                    chat_id: reply.chat_id,
                    thread_id: reply.thread_id,
                    text: chunk.clone(),
                    parse_mode: Some("HTML".to_owned()),
                    reply_markup: markup_for_chunk,
                    disable_preview: true,
                })
                .await
                .map_err(|e| e.to_string())?;
            if is_last && reply_markup.is_some() && !registered_ids.is_empty() {
                self.button_store.bind_message(&registered_ids, sent.message_id);
                self.button_store.flush()?;
            }
        }
        Ok(())
    }

    async fn routine_target_enabled(&self, row: &BotReplyRow) -> bool {
        if self.assert_live_incarnation(Some(&row.bot_id), row.bot_incarnation.as_deref()).await.is_err() {
            return false;
        }
        let Ok(Some(binding)) = self.bots.binding_store().get(&row.bot_id, false).await else {
            return false;
        };
        binding.enabled
            && binding.profile == self.profile
            && binding.chat_id == row.chat_id
            && binding.thread_id == row.thread_id
    }

    async fn bot_name(&self, bot_id: &str) -> Option<String> {
        self.bots.get_bot(bot_id).await.ok().flatten().map(|b| b.name)
    }

    fn on_error(&self, message: &str, cause: &str) {
        self.deps.log_error(&self.profile, message, Some(cause));
    }
}

struct TelegramProfileHost {
    profile: String,
    api: TelegramBotApi,
    config: TelegramConfig,
    turn_deps: ProfileTurnDeps,
    lifecycle: TelegramLifecycleAdapter,
    button_store: Arc<TelegramButtonStore>,
    thread_store: Arc<TelegramThreadStore>,
    thread_provisioning: AsyncMutex<()>,
    ownership: TelegramOwnershipLease,
    bot_ingress: Option<TelegramBotIngress>,
    binding_validator: Option<TelegramBotBindingValidator>,
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    settings_lock: Arc<AsyncMutex<()>>,
}

#[async_trait]
impl TelegramServiceHost for TelegramProfileHost {
    fn api(&self) -> &TelegramBotApi {
        &self.api
    }

    fn config(&self) -> &dyn TelegramServiceConfig {
        &self.config
    }

    fn turn_deps(&self) -> &dyn TelegramTurnDeps {
        &self.turn_deps
    }

    fn now(&self) -> i64 {
        self.deps.now()
    }

    fn profile(&self) -> &str {
        &self.profile
    }

    fn button_store(&self) -> Option<Arc<TelegramButtonStore>> {
        Some(Arc::clone(&self.button_store))
    }

    fn warn(&self, message: &str) {
        self.deps.log_warn(&self.profile, message);
    }

    fn error(&self, message: &str, cause: Option<&str>) {
        self.deps.log_error(&self.profile, message, cause);
    }

    fn info(&self, message: &str) {
        self.deps.log_info(&self.profile, message);
    }

    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceChoice>, String> {
        let workspaces = self.deps.list_workspaces().await?;
        Ok(workspaces
            .into_iter()
            .filter(|ws| is_telegram_folder_workspace(Some(ws)))
            .map(|ws| TelegramWorkspaceChoice {
                id: ws.id,
                name: ws.name,
                folder_path: ws.folder_path.unwrap_or_default(),
            })
            .collect())
    }

    async fn list_models(&self) -> Result<Vec<TelegramModelChoice>, String> {
        list_telegram_models(self.deps.as_ref()).await
    }

    async fn assert_bot_binding_store_healthy(&self) -> Result<(), String> {
        if let Some(bots) = self.deps.bot_deps() {
            bots.binding_store().assert_healthy().await?;
        }
        Ok(())
    }

    async fn resolve_bot_binding(
        &self,
        lookup: TelegramBotBindingLookup,
    ) -> Result<Option<TelegramBotBindingSnapshot>, String> {
        if lookup.profile != self.profile {
            return Ok(None);
        }
        let Some(bots) = self.deps.bot_deps() else {
            return Ok(None);
        };
        // Return the exact stored record and let service-core reject owner mismatches.
        let binding = bots.binding_store().resolve(&self.profile, lookup.chat_id, lookup.thread_id).await?;
        Ok(binding.as_ref().map(binding_to_snapshot))
    }

    async fn validate_bot_binding(&self, binding: &TelegramBotBindingSnapshot) -> Result<(), String> {
        if let Some(ref validator) = self.binding_validator { validator.validate(binding).await } else { Ok(()) }
    }

    fn has_bot_ingress(&self) -> bool {
        self.bot_ingress.is_some()
    }

    async fn admit_bot_message(&self, message: TelegramBotMessage) -> Result<AdmitResult, AdmitError> {
        match &self.bot_ingress {
            Some(ingress) => ingress.admit(message).await,
            None => Err(AdmitError::Rejected(
                "Durable Bot admission requires an active Bot binding and botIngress.".to_owned(),
            )),
        }
    }

    fn has_bot_session(&self) -> bool {
        self.deps.bot_deps().is_some()
    }

    async fn bot_session_state(&self, bot_id: &str) -> Result<DurableBotSessionState, String> {
        let Some(bots) = self.deps.bot_deps() else {
            return Err("Bot sessions are unavailable in this runtime.".to_owned());
        };
        bots.bot_session_state(bot_id).await
    }

    async fn bot_session_stop(
        &self,
        bot_id: &str,
        expected_submission_id: &str,
    ) -> Result<DurableBotSessionState, String> {
        let Some(bots) = self.deps.bot_deps() else {
            return Err("Bot sessions are unavailable in this runtime.".to_owned());
        };
        let expected = if expected_submission_id.is_empty() { None } else { Some(expected_submission_id) };
        bots.bot_session_stop(bot_id, expected).await
    }

    fn can_abort_chat(&self) -> bool {
        true
    }

    async fn abort_chat(&self, chat_id: &str) -> Result<(), String> {
        self.lifecycle.cancel_chat(chat_id).await;
        // The chat stays, so this is a Stop, not the deletion cleanup behind llmClient.cancelChat.
        if !self.deps.stop_chat_work(chat_id).await? {
            return Err("The running turn did not stop in time.".to_owned());
        }
        Ok(())
    }

    fn can_admit_run_input(&self) -> bool {
        true
    }

    async fn admit_run_input(&self, request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        let result = self.deps.admit_run_input(request).await?;
        // A committed /steer changes the transcript every desktop window shows.
        if result.committed {
            self.deps.broadcast_chats_changed();
        }
        Ok(result)
    }

    async fn compact_chat(&self, chat_id: &str) -> Option<Result<TelegramCompactionResult, String>> {
        Some(Ok(self.lifecycle.compact_chat(chat_id).await))
    }

    async fn transcribe_audio(&self, input: TranscribeAudioInput) -> Option<Result<String, String>> {
        self.deps.transcribe_audio(input).await
    }

    async fn store_inbound_file(
        &self,
        input: StoreInboundFileInput,
        workspace_id: Option<&str>,
        bot_id: Option<&str>,
    ) -> Option<Result<String, String>> {
        Some(self.store_inbound_file_inner(input, workspace_id, bot_id).await)
    }

    async fn read_outbound_attachment(
        &self,
        workspace_id: Option<&str>,
        requested_path: &str,
    ) -> Option<Result<OutboundAttachmentBytes, String>> {
        Some(read_workspace_attachment(self.deps.as_ref(), workspace_id, requested_path).await)
    }

    async fn synthesize_voice(
        &self,
        text: &str,
        lang: Option<&str>,
        rate: Option<&str>,
        context: &TelegramServiceExtensionContext,
    ) -> Option<Result<Option<TelegramVoiceSynthesisResult>, String>> {
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: context.chat_id,
            thread_id: context.thread_id,
            owner_user_id: context.owner_user_id,
            workspace_id: context.workspace_id.clone(),
        };
        for extension in get_telegram_extensions() {
            let Some(ref hooks) = extension.hooks else {
                continue;
            };
            match hooks.synthesize_voice(text, lang, rate, &ext_context).await {
                Ok(Some(voice)) => match validate_voice_result(voice) {
                    Ok(valid) => return Some(Ok(Some(valid))),
                    Err(cause) => {
                        self.deps.log_warn(&self.profile, &format!("Voice provider {} failed: {cause}", extension.id));
                    }
                },
                Ok(None) => {}
                Err(cause) => {
                    self.deps.log_warn(&self.profile, &format!("Voice provider {} failed: {cause}", extension.id));
                }
            }
        }
        Some(Ok(None))
    }

    async fn list_prompt_commands(&self, workspace_id: Option<&str>) -> Result<Vec<TelegramPromptCommand>, String> {
        let mut used: HashSet<String> = TELEGRAM_COMMANDS.iter().map(|(cmd, _)| (*cmd).to_owned()).collect();
        let mut commands = Vec::new();
        for extension in get_telegram_extensions() {
            for cmd in &extension.commands {
                if !used.insert(cmd.name.clone()) {
                    continue;
                }
                let handler = Arc::clone(&cmd.handler);
                let profile = self.profile.clone();
                commands.push(TelegramPromptCommand {
                    command: cmd.name.clone(),
                    description: collapse_and_truncate(&cmd.description, 256),
                    expand: None,
                    skill_invocation: None,
                    handle: Some(Arc::new(move |argument, message, context| {
                        let handler = Arc::clone(&handler);
                        let ext_ctx = TelegramExtensionContext {
                            profile: profile.clone(),
                            chat_id: context.chat_id,
                            thread_id: context.thread_id,
                            owner_user_id: context.owner_user_id,
                            workspace_id: context.workspace_id,
                        };
                        Box::pin(async move { handler.handle(&argument, &message, &ext_ctx).await })
                    })),
                });
            }
        }

        let Some(ws_id) = workspace_id.filter(|id| !id.is_empty()) else {
            return Ok(commands);
        };
        let skills = self.deps.list_workspace_skills(ws_id).await?;
        for skill in skills {
            if !skill.available || EXCLUDED_TELEGRAM_SKILLS.contains(&skill.stable_id.as_str()) {
                continue;
            }
            let lowered = skill.name.to_ascii_lowercase();
            let slug = SKILL_CMD_SLUG_RE.replace_all(&lowered, "_");
            let trimmed = slug.trim_matches('_');
            let command: String = trimmed.chars().take(32).collect();
            if command.is_empty()
                || !command.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || !used.insert(command.clone())
            {
                continue;
            }
            let desc_source = skill
                .description
                .as_deref()
                .filter(|d| !d.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Run {}", skill.name));
            commands.push(TelegramPromptCommand {
                command,
                description: collapse_and_truncate(&desc_source, 256),
                expand: None,
                skill_invocation: Some(TelegramSkillInvocation {
                    workspace_id: ws_id.to_owned(),
                    invocation_id: skill.invocation_id,
                }),
                handle: None,
            });
        }
        Ok(commands)
    }

    async fn validate_skill_invocation(&self, selection: &TelegramSkillInvocation) -> Option<Result<(), String>> {
        self.deps.validate_skill_invocation(selection).await
    }

    async fn apply_model_selection(&self, choice: &TelegramModelChoice) -> Option<Result<(), String>> {
        Some(self.apply_model_selection_inner(choice).await)
    }

    async fn extension_status(&self) -> Result<TelegramExtensionStatus, String> {
        let mut rows = Vec::new();
        let mut sections = Vec::new();
        for extension in get_telegram_extensions() {
            if let Some(ref hooks) = extension.hooks {
                rows.extend(hooks.status_rows().await?);
            }
            for section in &extension.sections {
                sections.push(TelegramExtensionSectionButton {
                    label: section.label.clone(),
                    callback_data: section.callback_data.clone(),
                });
            }
        }
        Ok(TelegramExtensionStatus { rows, sections })
    }

    async fn handle_extension_callback(
        &self,
        data: &str,
        context: &TelegramServiceExtensionContext,
    ) -> Option<Result<Option<String>, String>> {
        let ext_id = EXT_CALLBACK_RE.captures(data).and_then(|c| c.get(1)).map(|m| m.as_str());
        let hooks = ext_id.and_then(|id| {
            get_telegram_extensions().into_iter().find(|ext| ext.id == id).and_then(|ext| ext.hooks.clone())
        });
        let Some(hooks) = hooks else {
            return Some(Err("This extension control is no longer available.".to_owned()));
        };
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: context.chat_id,
            thread_id: context.thread_id,
            owner_user_id: context.owner_user_id,
            workspace_id: context.workspace_id.clone(),
        };
        Some(hooks.handle_callback(data, &ext_context).await)
    }

    async fn handle_extension_update(
        &self,
        update: &TelegramUpdate,
        context: &TelegramServiceExtensionContext,
    ) -> Result<bool, String> {
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: context.chat_id,
            thread_id: context.thread_id,
            owner_user_id: context.owner_user_id,
            workspace_id: context.workspace_id.clone(),
        };
        for extension in get_telegram_extensions() {
            if let Some(ref hooks) = extension.hooks
                && hooks.handle_update(update, &ext_context).await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn transform_inbound(
        &self,
        mut content: TelegramInboundContent,
        message: &TelegramMessage,
        context: &TelegramServiceExtensionContext,
    ) -> Result<TelegramInboundContent, String> {
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: context.chat_id,
            thread_id: context.thread_id,
            owner_user_id: context.owner_user_id,
            workspace_id: context.workspace_id.clone(),
        };
        for extension in get_telegram_extensions() {
            if let Some(ref hooks) = extension.hooks {
                content = hooks.transform_inbound(content, message, &ext_context).await?;
            }
        }
        Ok(content)
    }

    async fn transform_outbound(
        &self,
        mut markdown: String,
        context: &TelegramServiceExtensionContext,
    ) -> Result<String, String> {
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: context.chat_id,
            thread_id: context.thread_id,
            owner_user_id: context.owner_user_id,
            workspace_id: context.workspace_id.clone(),
        };
        for extension in get_telegram_extensions() {
            if let Some(ref hooks) = extension.hooks {
                markdown = hooks.transform_outbound(markdown, &ext_context).await?;
            }
        }
        Ok(markdown)
    }

    async fn resolve_thread_workspace(&self, thread_id: i64) -> Result<Option<String>, String> {
        Ok(self.thread_store.find(thread_id).map_err(|e| e.to_string())?.and_then(|t| t.workspace_id))
    }

    async fn ensure_thread_targets(&self, chat_id: i64) -> Result<(), String> {
        let _guard = self.thread_provisioning.lock().await;
        let settings = get_profile_settings(self.deps.as_ref(), &self.profile).await?;
        if settings.telegram_threaded_mode != Some(true) {
            return Ok(());
        }
        let workspaces: Vec<TelegramWorkspaceRef> = self
            .deps
            .list_workspaces()
            .await?
            .into_iter()
            .filter(|ws| is_telegram_folder_workspace(Some(ws)))
            .collect();
        let ws_ids: HashSet<String> = workspaces.iter().map(|ws| ws.id.clone()).collect();
        let removed = self.thread_store.retain_workspaces(&ws_ids, chat_id).map_err(|e| e.to_string())?;
        for target in removed {
            if let Err(cause) = self.api.delete_forum_topic(target.chat_id, target.thread_id).await {
                self.deps.log_warn(
                    &self.profile,
                    &format!("Could not remove stale Telegram thread {}: {cause}", target.thread_id),
                );
            }
        }
        for workspace in workspaces {
            if self.thread_store.find_workspace(&workspace.id).map_err(|e| e.to_string())?.is_some() {
                continue;
            }
            let title: String = format!("Aiden · {}", workspace.name).chars().take(128).collect();
            let topic = self.api.create_forum_topic(chat_id, &title).await.map_err(|e| e.to_string())?;
            self.thread_store
                .upsert(TelegramThreadTarget {
                    thread_id: topic.message_thread_id,
                    chat_id,
                    name: workspace.name.clone(),
                    workspace_id: Some(workspace.id.clone()),
                    created_at: self.deps.now(),
                })
                .map_err(|e| e.to_string())?;
            self.api
                .send_message(SendMessageParams {
                    chat_id,
                    thread_id: Some(topic.message_thread_id),
                    text: format!("🗂 This thread routes to the Aiden workspace “{}”.", workspace.name),
                    ..SendMessageParams::default()
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn clear_thread_targets(&self) -> Result<(), String> {
        let targets = self.thread_store.list().map_err(|e| e.to_string())?;
        for target in targets {
            if let Err(cause) = self.api.delete_forum_topic(target.chat_id, target.thread_id).await {
                self.deps.log_warn(
                    &self.profile,
                    &format!("Could not remove Telegram thread {}: {cause}", target.thread_id),
                );
            }
        }
        self.thread_store.clear().map_err(|e| e.to_string())
    }

    fn acquire_ownership(&self) -> Result<OwnershipAcquireResult, String> {
        self.ownership.acquire().map_err(|e| e.to_string())
    }

    fn release_ownership(&self) {
        self.ownership.release();
    }
}

impl TelegramProfileHost {
    async fn apply_model_selection_inner(&self, choice: &TelegramModelChoice) -> Result<(), String> {
        set_profile_settings(
            self.deps.as_ref(),
            &self.settings_lock,
            &self.profile,
            &TelegramSettingsPatch {
                telegram_provider_id: PatchField::some(choice.provider_id.clone()),
                telegram_model: PatchField::some(choice.model.clone()),
                last_provider_id: PatchField::some(choice.provider_id.clone()),
                last_model: PatchField::some(choice.model.clone()),
                telegram_thinking_level: if choice.reasoning {
                    PatchField::clear()
                } else {
                    PatchField::some("off".to_owned())
                },
                ..TelegramSettingsPatch::default()
            },
        )
        .await?;
        self.deps
            .set_settings(TelegramConfigStorePatch {
                last_provider_id: PatchField::some(choice.provider_id.clone()),
                last_model: PatchField::some(choice.model.clone()),
                ..TelegramConfigStorePatch::default()
            })
            .await?;
        self.deps.broadcast_model_selection_changed(&choice.provider_id, &choice.model);
        Ok(())
    }

    async fn store_inbound_file_inner(
        &self,
        input: StoreInboundFileInput,
        workspace_id: Option<&str>,
        bot_id: Option<&str>,
    ) -> Result<String, String> {
        let safe_name = sanitize_inbound_filename(&input.name);
        let leaf = format!("{}-{safe_name}", Uuid::new_v4());

        // Bot routes must never fall through to either a regular Workspace or the global inbox.
        if let Some(bot_id) = bot_id {
            let Some(bots) = self.deps.bot_deps() else {
                return Err("Bot inbound attachment storage is unavailable.".to_owned());
            };
            return bots.write_bot_inbound_attachment(bot_id, workspace_id, &self.profile, &leaf, &input.bytes).await;
        }

        let workspace_root = match workspace_id.filter(|id| !id.is_empty()) {
            Some(ws_id) => {
                let ws = self.deps.get_workspace(ws_id).await?;
                match ws
                    .as_ref()
                    .filter(|w| is_telegram_folder_workspace(Some(w)))
                    .and_then(|w| w.folder_path.as_deref())
                {
                    Some(folder) => Some(fs::canonicalize(folder).map_err(|e| e.to_string())?),
                    None => None,
                }
            }
            None => None,
        };

        let root = match workspace_root {
            Some(ws_root) => ws_root.join(".aiden").join("telegram-inbox").join(&self.profile),
            None => self.deps.user_data_dir().join("telegram-inbox").join(&self.profile),
        };
        ensure_dir_0700(&root).map_err(|e| e.to_string())?;

        let cutoff_ms = self.deps.now().saturating_sub(INBOUND_RETENTION_MS);
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                let candidate = entry.path();
                if let Ok(meta) = fs::metadata(&candidate)
                    && let Ok(modified) = meta.modified()
                    && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
                    && (dur.as_millis() as i64) < cutoff_ms
                {
                    let _ignored = fs::remove_file(&candidate);
                }
            }
        }

        let destination = root.join(leaf);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&destination)
            .map_err(|e| e.to_string())?;
        file.write_all(&input.bytes).map_err(|e| e.to_string())?;
        Ok(destination.to_string_lossy().into_owned())
    }
}

/// One Telegram profile bridge (port of `createTelegramService` in `telegram-service.ts`).
pub struct TelegramProfileService {
    profile: String,
    core: TelegramServiceCore,
    api: TelegramBotApi,
    thread_store: Arc<TelegramThreadStore>,
    bot_ingress: Option<TelegramBotIngress>,
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
}

impl fmt::Debug for TelegramProfileService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramProfileService")
            .field("profile", &self.profile)
            .field("status", &self.core.get_status().status)
            .finish()
    }
}

impl TelegramProfileService {
    fn new(
        profile_name: &str,
        deps: Arc<dyn TelegramServiceRuntimeDeps>,
        settings_lock: Arc<AsyncMutex<()>>,
    ) -> Result<Self, String> {
        let profile = normalize_telegram_profile_name(profile_name)?;
        let lifecycle = create_telegram_lifecycle_adapter(deps.context_lifecycle(), profile.clone());
        let token_key = telegram_profile_token_key(&profile);

        let resolver_deps = Arc::clone(&deps);
        let resolver_key = token_key.clone();
        let resolve_token = token_resolver(move || {
            let deps = Arc::clone(&resolver_deps);
            let key = resolver_key.clone();
            async move { deps.get_secret(&key).await.ok().flatten() }
        });

        let mut transport = HttpTelegramTransport::new(Arc::clone(&resolve_token));
        let mut downloader = HttpTelegramFileDownloader::new(Arc::clone(&resolve_token));
        let mut uploader = HttpTelegramUploadTransport::new(resolve_token);
        if let Some(base_url) = deps.api_base_url() {
            transport = transport.with_base_url(base_url.clone());
            downloader = downloader.with_base_url(base_url.clone());
            uploader = uploader.with_base_url(base_url);
        }
        if let Some(deadline) = deps.api_deadline() {
            transport = transport.with_deadline(Arc::clone(&deadline));
            downloader = downloader.with_deadline(Arc::clone(&deadline));
            uploader = uploader.with_deadline(deadline);
        }
        let api = TelegramBotApi::new(Arc::new(transport), Some(Arc::new(downloader)), Some(Arc::new(uploader)));

        let user_data = deps.user_data_dir();
        let thread_store = Arc::new(TelegramThreadStore::new(user_data.clone(), &profile));
        let now_deps = Arc::clone(&deps);
        let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || now_deps.now());
        let ownership = TelegramOwnershipLease::new(TelegramOwnershipOptions {
            root: user_data.clone(),
            profile: profile.clone(),
            now: Some(Arc::clone(&now_fn)),
            stale_ms: 10_000,
        });

        let outbox_dir = user_data.join("telegram-bot-outbox").join(&profile);
        let button_store =
            Arc::new(TelegramButtonStore::new(Arc::clone(&now_fn), Some(outbox_dir.join("buttons.json"))));

        let (bot_ingress, binding_validator) = if let Some(bots) = deps.bot_deps() {
            let ingress_host = Arc::new(ProfileBotIngressHost {
                profile: profile.clone(),
                api: api.clone(),
                button_store: Arc::clone(&button_store),
                deps: Arc::clone(&deps),
                bots: Arc::clone(&bots),
            });
            let ingress = TelegramBotIngress::new(
                outbox_dir.join("outbox.json"),
                bots.bot_session_port(),
                ingress_host,
                Some(now_fn),
            );
            let validator = TelegramBotBindingValidator::new(Arc::new(ServiceBindingValidationDeps {
                deps: Arc::clone(&deps),
                bots,
            }));
            (Some(ingress), Some(validator))
        } else {
            (None, None)
        };

        let config = TelegramConfig::new(Arc::new(ProfileConfigDeps {
            deps: Arc::clone(&deps),
            settings_lock: Arc::clone(&settings_lock),
            profile: profile.clone(),
            token_key,
            runtime_file: telegram_profile_runtime_file(&profile),
        }));

        let host = Arc::new(TelegramProfileHost {
            profile: profile.clone(),
            api: api.clone(),
            config,
            turn_deps: ProfileTurnDeps { deps: Arc::clone(&deps), profile: profile.clone() },
            lifecycle,
            button_store,
            thread_store: Arc::clone(&thread_store),
            thread_provisioning: AsyncMutex::new(()),
            ownership,
            bot_ingress: bot_ingress.clone(),
            binding_validator,
            deps: Arc::clone(&deps),
            settings_lock,
        });

        let core = TelegramServiceCore::new(host);
        Ok(Self { profile, core, api, thread_store, bot_ingress, deps })
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn get_status(&self) -> TelegramServiceState {
        self.core.get_status()
    }

    pub fn queue_size(&self) -> usize {
        self.core.queue_size()
    }

    pub fn is_active(&self) -> bool {
        self.core.is_active()
    }

    pub async fn start(&self) -> Result<(), String> {
        self.core.start().await
    }

    pub async fn refresh_commands(&self) {
        self.core.refresh_commands().await;
    }

    /// Stop polling. Saved Bot replies keep their delivery work, as in TS, so the profile can start again.
    pub fn stop(&self) {
        self.core.stop();
    }

    /// Stop polling and end the running turn. Resolves false when that turn could not be ended.
    pub async fn stop_and_settle(&self) -> bool {
        self.core.stop_and_settle().await
    }

    /// End Bot reply delivery for good: the app is quitting or this profile was deleted.
    fn retire_bot_replies(&self) {
        if let Some(ref ingress) = self.bot_ingress {
            ingress.stop();
        }
    }

    pub async fn connect(&self) -> Result<(), String> {
        self.core.connect().await
    }

    pub async fn disconnect(&self) -> Result<(), String> {
        self.core.disconnect().await
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.core.set_enabled(enabled).await
    }

    pub async fn reset_pairing(&self) -> Result<(), String> {
        self.core.reset_pairing().await
    }

    pub async fn ensure_threads(&self) -> Result<(), String> {
        self.core.ensure_threads().await
    }

    pub async fn clear_threads(&self) -> Result<(), String> {
        self.core.clear_threads().await
    }

    pub async fn recover_bot_replies(&self) {
        if let Some(ref ingress) = self.bot_ingress
            && let Err(cause) = ingress.recover().await
        {
            self.deps.log_warn(&self.profile, &format!("Bot reply recovery is waiting for the Bot runtime: {cause}"));
        }
    }

    pub fn notify_bot_session_state_changed(&self, bot_id: &str, state: BotSessionStateKind) {
        if let Some(ref ingress) = self.bot_ingress {
            ingress.bot_state_changed(bot_id, state);
        }
    }

    /// Queue a routine result for this profile's bound chat (no-op without Bot support).
    pub async fn enqueue_bot_routine_delivery(&self, delivery: TelegramBotRoutineDelivery) -> Result<bool, String> {
        match &self.bot_ingress {
            Some(ingress) => ingress.enqueue_routine_delivery(delivery).await,
            None => Ok(false),
        }
    }

    pub fn list_targets(&self) -> Result<Vec<TelegramThreadTarget>, String> {
        self.thread_store.list().map_err(|e| e.to_string())
    }

    async fn resolve_direct_target(&self, thread: Option<&TelegramThreadSelector>) -> Result<DirectTarget, String> {
        let settings = get_profile_settings(self.deps.as_ref(), &self.profile).await?;
        let Some(chat_id) = settings.telegram_allowed_user_id else {
            return Err(format!("Telegram profile {} is not paired.", self.profile));
        };
        let Some(thread) = thread else {
            return Ok(DirectTarget { chat_id, thread_id: None, workspace_id: settings.telegram_workspace_id });
        };
        let targets = self.thread_store.list().map_err(|e| e.to_string())?;
        let found = match thread {
            TelegramThreadSelector::Id(id) => targets.into_iter().find(|t| t.thread_id == *id),
            TelegramThreadSelector::Name(name) => {
                let needle = name.trim().to_lowercase();
                targets.into_iter().find(|t| t.name.to_lowercase() == needle)
            }
        };
        let Some(target) = found.filter(|t| t.chat_id == chat_id) else {
            let label = match thread {
                TelegramThreadSelector::Id(id) => id.to_string(),
                TelegramThreadSelector::Name(name) => name.clone(),
            };
            return Err(format!("Unknown live Telegram thread target: {label}"));
        };
        Ok(DirectTarget { chat_id, thread_id: Some(target.thread_id), workspace_id: target.workspace_id })
    }

    pub async fn send_direct_message(
        &self,
        text: &str,
        thread: Option<&TelegramThreadSelector>,
    ) -> Result<Vec<TelegramMessage>, String> {
        let target = self.resolve_direct_target(thread).await?;
        let settings = get_profile_settings(self.deps.as_ref(), &self.profile).await?;
        let mut sent = Vec::new();
        if settings.telegram_rendering.unwrap_or(TelegramRenderingMode::Rich) == TelegramRenderingMode::Rich {
            let rich_chunks = chunk_rich_markdown(text);
            for (index, chunk) in rich_chunks.iter().enumerate() {
                match self
                    .api
                    .send_rich_message(SendRichMessageParams {
                        chat_id: target.chat_id,
                        thread_id: target.thread_id,
                        markdown: chunk.clone(),
                        reply_markup: None,
                    })
                    .await
                {
                    Ok(msg) => sent.push(msg),
                    Err(cause) if cause.code == 400 => {
                        let remaining = rich_chunks[index..].join("\n\n");
                        for html_chunk in chunk_for_telegram(&markdown_to_telegram_html(&remaining)) {
                            let msg = self
                                .api
                                .send_message(SendMessageParams {
                                    chat_id: target.chat_id,
                                    thread_id: target.thread_id,
                                    text: html_chunk,
                                    parse_mode: Some("HTML".to_owned()),
                                    reply_markup: None,
                                    disable_preview: true,
                                })
                                .await
                                .map_err(|e| e.to_string())?;
                            sent.push(msg);
                        }
                        break;
                    }
                    Err(cause) => return Err(cause.to_string()),
                }
            }
            return Ok(sent);
        }

        for html_chunk in chunk_for_telegram(&markdown_to_telegram_html(text)) {
            let msg = self
                .api
                .send_message(SendMessageParams {
                    chat_id: target.chat_id,
                    thread_id: target.thread_id,
                    text: html_chunk,
                    parse_mode: Some("HTML".to_owned()),
                    reply_markup: None,
                    disable_preview: true,
                })
                .await
                .map_err(|e| e.to_string())?;
            sent.push(msg);
        }
        Ok(sent)
    }

    pub async fn send_direct_attachment(
        &self,
        path: &str,
        caption: Option<&str>,
        thread: Option<&TelegramThreadSelector>,
    ) -> Result<TelegramMessage, String> {
        let target = self.resolve_direct_target(thread).await?;
        let file = read_workspace_attachment(self.deps.as_ref(), target.workspace_id.as_deref(), path).await?;
        self.api
            .send_document(SendDocumentParams {
                chat_id: target.chat_id,
                thread_id: target.thread_id,
                bytes: file.bytes,
                name: file.name,
                mime_type: Some(file.mime_type),
                caption: caption.map(str::to_owned),
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn send_direct_voice(
        &self,
        text: &str,
        lang: Option<&str>,
        rate: Option<&str>,
        thread: Option<&TelegramThreadSelector>,
    ) -> Result<TelegramMessage, String> {
        let target = self.resolve_direct_target(thread).await?;
        let ext_context = TelegramExtensionContext {
            profile: self.profile.clone(),
            chat_id: target.chat_id,
            thread_id: target.thread_id,
            owner_user_id: target.chat_id,
            workspace_id: target.workspace_id.clone(),
        };
        for extension in get_telegram_extensions() {
            let Some(ref hooks) = extension.hooks else {
                continue;
            };
            match hooks.synthesize_voice(text, lang, rate, &ext_context).await {
                Ok(Some(voice)) => match validate_voice_result(voice) {
                    Ok(valid) => {
                        return self
                            .api
                            .send_voice(SendVoiceParams {
                                chat_id: target.chat_id,
                                thread_id: target.thread_id,
                                bytes: valid.bytes,
                                name: valid.name,
                                mime_type: valid.mime_type,
                                caption: valid.caption,
                            })
                            .await
                            .map_err(|e| e.to_string());
                    }
                    Err(cause) => {
                        self.deps.log_warn(&self.profile, &format!("Voice provider {} failed: {cause}", extension.id));
                    }
                },
                Ok(None) => {}
                Err(cause) => {
                    self.deps.log_warn(&self.profile, &format!("Voice provider {} failed: {cause}", extension.id));
                }
            }
        }
        Err("No Telegram voice synthesis provider is registered.".to_owned())
    }
}

/// Multi-profile production Telegram service manager.
/// Port of `createTelegramProfileManager` in `main/services/telegram/telegram-service.ts`,
/// plus handler helpers matching `main/handlers/telegram.ts`.
pub struct TelegramService {
    deps: Arc<dyn TelegramServiceRuntimeDeps>,
    settings_lock: Arc<AsyncMutex<()>>,
    profile_fence: Arc<TelegramProfileMutationFence>,
    services: Mutex<HashMap<String, Arc<TelegramProfileService>>>,
    active_profile: Mutex<String>,
}

impl fmt::Debug for TelegramService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramService")
            .field("active_profile", &self.active_profile())
            .field("profile_count", &self.services.lock().unwrap_or_else(|e| e.into_inner()).len())
            .finish()
    }
}

impl TelegramService {
    /// Construct a production [`TelegramService`] with its own profile mutation fence.
    pub fn new(deps: Arc<dyn TelegramServiceRuntimeDeps>) -> Arc<Self> {
        Self::with_profile_fence(deps, Arc::new(TelegramProfileMutationFence::new()))
    }

    /// Construct a [`TelegramService`] sharing an explicit [`TelegramProfileMutationFence`]
    /// (e.g. shared with [`crate::bot_telegram_handler::BotTelegramHandlers`]).
    pub fn with_profile_fence(
        deps: Arc<dyn TelegramServiceRuntimeDeps>,
        profile_fence: Arc<TelegramProfileMutationFence>,
    ) -> Arc<Self> {
        Arc::new(Self {
            deps,
            settings_lock: Arc::new(AsyncMutex::new(())),
            profile_fence,
            services: Mutex::new(HashMap::new()),
            active_profile: Mutex::new(DEFAULT_TELEGRAM_PROFILE.to_owned()),
        })
    }

    /// Shared profile mutation fence to pass into [`crate::bot_telegram_handler::BotTelegramHandlers`].
    pub fn profile_fence(&self) -> &TelegramProfileMutationFence {
        &self.profile_fence
    }

    /// Cloned `Arc` handle to the shared profile mutation fence.
    pub fn profile_fence_arc(&self) -> Arc<TelegramProfileMutationFence> {
        Arc::clone(&self.profile_fence)
    }

    /// Narrowing-only binding authority handle if Bot support is enabled.
    pub fn binding_authority(&self) -> Option<TelegramBotBindingAuthorityNarrower> {
        self.deps.bot_deps().map(|bots| {
            TelegramBotBindingAuthorityNarrower::new(Arc::new(BindingStoreNarrowingAdapter(bots.binding_store())))
        })
    }

    fn service_for(&self, profile: &str) -> Result<Arc<TelegramProfileService>, String> {
        let normalized = normalize_telegram_profile_name(profile)?;
        let mut guard = self.services.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&normalized) {
            return Ok(Arc::clone(existing));
        }
        let created = Arc::new(TelegramProfileService::new(
            &normalized,
            Arc::clone(&self.deps),
            Arc::clone(&self.settings_lock),
        )?);
        guard.insert(normalized, Arc::clone(&created));
        Ok(created)
    }

    fn all_services(&self) -> Vec<Arc<TelegramProfileService>> {
        self.services.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    async fn refresh_profiles(&self) -> Result<Vec<String>, String> {
        let settings = self.deps.get_settings().await?;
        let profiles = list_telegram_profile_names(&settings.telegram);
        let next_active = settings
            .telegram
            .telegram_active_profile
            .as_deref()
            .filter(|req| profiles.iter().any(|p| p == req))
            .unwrap_or(DEFAULT_TELEGRAM_PROFILE)
            .to_owned();
        *self.active_profile.lock().unwrap_or_else(|e| e.into_inner()) = next_active;
        Ok(profiles)
    }

    pub fn active_profile(&self) -> String {
        self.active_profile.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub async fn start(&self) -> Result<(), String> {
        if let Some(bots) = self.deps.bot_deps() {
            bots.binding_store().assert_healthy().await?;
        }
        let profiles = self.refresh_profiles().await?;
        let mut created = Vec::with_capacity(profiles.len());
        for profile in profiles {
            created.push(self.service_for(&profile)?);
        }
        // Profiles start side by side: one slow or failing bot never holds back the others.
        let mut starting = tokio::task::JoinSet::new();
        for service in created {
            starting.spawn(async move {
                // Saved replies recover even when the bridge itself is off or cannot start.
                service.recover_bot_replies().await;
                service.start().await
            });
        }
        let mut first_error = None;
        while let Some(joined) = starting.join_next().await {
            if let Err(cause) = joined.unwrap_or_else(|cause| Err(cause.to_string())) {
                first_error.get_or_insert(cause);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub async fn refresh_commands(&self) {
        for service in self.all_services() {
            service.refresh_commands().await;
        }
    }

    pub fn stop(&self) {
        for service in self.all_services() {
            service.stop();
            service.retire_bot_replies();
        }
    }

    pub async fn stop_and_settle(&self) {
        let mut stopping = tokio::task::JoinSet::new();
        for service in self.all_services() {
            stopping.spawn(async move {
                let _settled = service.stop_and_settle().await;
                service.retire_bot_replies();
            });
        }
        while stopping.join_next().await.is_some() {}
    }

    /// Notify every profile's durable Bot reply outbox of a Bot session state transition.
    pub fn notify_bot_session_state_changed(&self, bot_id: &str, state: BotSessionStateKind) {
        for service in self.all_services() {
            service.notify_bot_session_state_changed(bot_id, state);
        }
    }

    /// Run outbox recovery across all active profiles (e.g. after Bot session runtime init).
    pub async fn recover_bot_replies(&self) {
        for service in self.all_services() {
            service.recover_bot_replies().await;
        }
    }

    pub fn get_status(&self) -> TelegramServiceState {
        let active = self.active_profile();
        match self.service_for(&active) {
            Ok(service) => service.get_status(),
            Err(cause) => TelegramServiceState {
                status: TelegramServiceStatus::Error,
                bot_username: None,
                last_error: Some(cause),
                queued_count: 0,
                recent_diagnostics: Vec::new(),
            },
        }
    }

    pub fn queue_size(&self) -> usize {
        let active = self.active_profile();
        self.service_for(&active).map(|s| s.queue_size()).unwrap_or(0)
    }

    pub fn is_active(&self) -> bool {
        let active = self.active_profile();
        self.service_for(&active).map(|s| s.is_active()).unwrap_or(false)
    }

    pub async fn list_profiles(&self) -> Result<Vec<TelegramProfileListEntry>, String> {
        let settings = self.deps.get_settings().await?;
        let profiles = list_telegram_profile_names(&settings.telegram);
        let mut out = Vec::with_capacity(profiles.len());
        for profile in profiles {
            let has_token = self.deps.has_secret(&telegram_profile_token_key(&profile)).await?;
            let status = self.service_for(&profile)?.get_status();
            out.push(TelegramProfileListEntry {
                settings: telegram_profile_from_settings(&settings.telegram, &profile),
                name: profile,
                has_token,
                status,
            });
        }
        Ok(out)
    }

    pub async fn select_profile(&self, value: &str) -> Result<String, String> {
        let profile = normalize_telegram_profile_name(value)?;
        let profiles = self.refresh_profiles().await?;
        if !profiles.iter().any(|p| p == &profile) {
            return Err(format!("Unknown Telegram profile: {profile}"));
        }
        *self.active_profile.lock().unwrap_or_else(|e| e.into_inner()) = profile.clone();
        self.deps
            .set_settings(TelegramConfigStorePatch {
                telegram_active_profile: PatchField::some(profile.clone()),
                ..TelegramConfigStorePatch::default()
            })
            .await?;
        Ok(profile)
    }

    pub async fn create_profile(&self, value: &str) -> Result<String, String> {
        let profile = normalize_telegram_profile_name(value)?;
        // The profile map is read, changed and written back: no other profile write may land in between.
        let _settings_guard = self.settings_lock.lock().await;
        let settings = self.deps.get_settings().await?;
        if list_telegram_profile_names(&settings.telegram).iter().any(|p| p == &profile) {
            return Err(format!("Telegram profile already exists: {profile}"));
        }
        let mut named = settings.telegram.telegram_profiles.unwrap_or_default();
        if named.len() >= MAX_NAMED_TELEGRAM_PROFILES {
            return Err("Aiden supports up to 16 named Telegram profiles.".to_owned());
        }
        named.insert(profile.clone(), TelegramProfileSettings::default());
        self.deps
            .set_settings(TelegramConfigStorePatch {
                telegram_profiles: PatchField::some(named),
                telegram_active_profile: PatchField::some(profile.clone()),
                ..TelegramConfigStorePatch::default()
            })
            .await?;
        *self.active_profile.lock().unwrap_or_else(|e| e.into_inner()) = profile.clone();
        let _ = self.service_for(&profile)?;
        Ok(profile)
    }

    pub async fn delete_profile(&self, value: &str) -> Result<(), String> {
        let profile = normalize_telegram_profile_name(value)?;
        if profile == DEFAULT_TELEGRAM_PROFILE {
            return Err("The default Telegram profile cannot be deleted.".to_owned());
        }
        self.profile_fence
            .run_destructive(&profile, || async {
                let service = self.services.lock().unwrap_or_else(|e| e.into_inner()).get(&profile).cloned();
                if let Some(ref svc) = service {
                    let _ = svc.stop_and_settle().await;
                }
                if let Some(authority) = self.binding_authority() {
                    let _ = authority.disable_profile(&profile).await?;
                }
                revoke_telegram_bot_notice_for_current_owner(self.deps.as_ref(), &profile).await?;
                if let Some(ref svc) = service {
                    svc.reset_pairing().await?;
                }
                self.services.lock().unwrap_or_else(|e| e.into_inner()).remove(&profile);
                if let Some(ref svc) = service {
                    svc.retire_bot_replies();
                }
                self.deps.delete_secret(&telegram_profile_token_key(&profile)).await?;
                let _settings_guard = self.settings_lock.lock().await;
                let settings = self.deps.get_settings().await?;
                let mut profiles = settings.telegram.telegram_profiles.unwrap_or_default();
                profiles.remove(&profile);
                *self.active_profile.lock().unwrap_or_else(|e| e.into_inner()) = DEFAULT_TELEGRAM_PROFILE.to_owned();
                self.deps
                    .set_settings(TelegramConfigStorePatch {
                        telegram_profiles: PatchField::some(profiles),
                        telegram_active_profile: PatchField::some(DEFAULT_TELEGRAM_PROFILE.to_owned()),
                        ..TelegramConfigStorePatch::default()
                    })
                    .await?;
                Ok(())
            })
            .await
    }

    pub async fn get_active_settings(&self) -> Result<TelegramAppSettings, String> {
        let _ = self.refresh_profiles().await?;
        let active = self.active_profile();
        get_profile_settings(self.deps.as_ref(), &active).await
    }

    pub async fn set_active_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String> {
        let active = self.active_profile();
        set_profile_settings(self.deps.as_ref(), &self.settings_lock, &active, &patch).await
    }

    pub async fn has_active_token(&self) -> Result<bool, String> {
        let active = self.active_profile();
        self.deps.has_secret(&telegram_profile_token_key(&active)).await
    }

    pub async fn set_active_token(&self, token: &str) -> Result<(), String> {
        let active = self.active_profile();
        let key = telegram_profile_token_key(&active);
        if token.is_empty() { self.deps.delete_secret(&key).await } else { self.deps.set_secret(&key, token).await }
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        // Check first: a failed Connect must not leave the bridge saved as on.
        if enabled && let Some(bots) = self.deps.bot_deps() {
            bots.binding_store().assert_healthy().await?;
        }
        let active = self.active_profile();
        self.service_for(&active)?.set_enabled(enabled).await
    }

    pub async fn connect(&self) -> Result<(), String> {
        let active = self.active_profile();
        self.service_for(&active)?.connect().await
    }

    pub async fn disconnect(&self) -> Result<(), String> {
        let active = self.active_profile();
        self.service_for(&active)?.disconnect().await
    }

    pub async fn reset_pairing(&self) -> Result<(), String> {
        let profile = self.active_profile();
        self.profile_fence
            .run_destructive(&profile, || async {
                if let Some(authority) = self.binding_authority() {
                    let _ = authority.disable_profile(&profile).await?;
                }
                revoke_telegram_bot_notice_for_current_owner(self.deps.as_ref(), &profile).await?;
                self.service_for(&profile)?.reset_pairing().await
            })
            .await
    }

    /// A finished routine's visible reply or failure, for the Bot's bound Telegram chat.
    /// Nothing is queued when the Bot has no enabled binding; the binding is checked again
    /// right before the send.
    pub async fn deliver_bot_routine_result(&self, input: DeliverBotRoutineResultInput) -> Result<(), String> {
        if let Some(ref publication) = input.publication {
            publication.assert_current().await?;
        }
        let Some(bots) = self.deps.bot_deps() else {
            return Ok(());
        };
        let Some(binding) = bots.binding_store().get(&input.bot_id, false).await? else {
            return Ok(());
        };
        if !binding.enabled {
            return Ok(());
        }
        if let Some(ref publication) = input.publication {
            publication.assert_current().await?;
        }
        let _ = self
            .service_for(&binding.profile)?
            .enqueue_bot_routine_delivery(TelegramBotRoutineDelivery {
                bot_incarnation: input.bot_incarnation,
                publication: input.publication,
                bot_id: input.bot_id,
                request_id: input.request_id,
                routine_name: input.routine_name,
                text: input.text,
                chat_id: binding.chat_id,
                thread_id: binding.thread_id,
                owner_user_id: binding.owner_user_id,
            })
            .await?;
        Ok(())
    }

    pub async fn ensure_active_threads(&self) -> Result<(), String> {
        let active = self.active_profile();
        self.service_for(&active)?.ensure_threads().await
    }

    pub async fn clear_active_threads(&self) -> Result<(), String> {
        let active = self.active_profile();
        self.service_for(&active)?.clear_threads().await
    }

    pub fn list_targets(&self, profile_name: Option<&str>) -> Result<Vec<TelegramThreadTarget>, String> {
        let target_profile = match profile_name {
            Some(name) => normalize_telegram_profile_name(name)?,
            None => self.active_profile(),
        };
        self.service_for(&target_profile)?.list_targets()
    }

    pub async fn send_direct_message(&self, input: TelegramDirectMessageInput) -> Result<Vec<TelegramMessage>, String> {
        let target_profile = match input.profile.as_deref() {
            Some(name) => normalize_telegram_profile_name(name)?,
            None => self.active_profile(),
        };
        self.service_for(&target_profile)?.send_direct_message(&input.text, input.thread.as_ref()).await
    }

    pub async fn send_direct_attachment(
        &self,
        input: TelegramDirectAttachmentInput,
    ) -> Result<TelegramMessage, String> {
        let target_profile = match input.profile.as_deref() {
            Some(name) => normalize_telegram_profile_name(name)?,
            None => self.active_profile(),
        };
        self.service_for(&target_profile)?
            .send_direct_attachment(&input.path, input.caption.as_deref(), input.thread.as_ref())
            .await
    }

    pub async fn send_direct_voice(&self, input: TelegramDirectVoiceInput) -> Result<TelegramMessage, String> {
        let target_profile = match input.profile.as_deref() {
            Some(name) => normalize_telegram_profile_name(name)?,
            None => self.active_profile(),
        };
        self.service_for(&target_profile)?
            .send_direct_voice(&input.text, input.lang.as_deref(), input.rate.as_deref(), input.thread.as_ref())
            .await
    }

    // ── Handler helpers matching `main/handlers/telegram.ts` ─────────────────────────

    /// `telegram:get`
    pub async fn get_status_snapshot(&self) -> Result<TelegramStatusResponse, String> {
        let settings = self.get_active_settings().await?;
        let status = self.get_status();
        let has_token = self.has_active_token().await?;
        let profiles = self.list_profiles().await?;
        Ok(TelegramStatusResponse {
            enabled: settings.telegram_enabled.unwrap_or(false),
            has_token,
            allowed_user_id: settings.telegram_allowed_user_id,
            provider_id: settings.telegram_provider_id,
            model: settings.telegram_model,
            workspace_id: settings.telegram_workspace_id,
            polling: status.status != TelegramServiceStatus::Disabled,
            bot_username: status.bot_username,
            queued_count: status.queued_count,
            thinking_level: settings.telegram_thinking_level,
            draft_previews: settings.telegram_draft_previews.unwrap_or(false),
            activity: settings.telegram_activity.unwrap_or(TelegramActivityLevel::Quiet),
            rendering: settings.telegram_rendering.unwrap_or(TelegramRenderingMode::Rich),
            voice_mode: settings.telegram_voice_mode.unwrap_or(TelegramVoiceMode::Hidden),
            active_profile: self.active_profile(),
            profiles,
            threaded_mode: settings.telegram_threaded_mode.unwrap_or(false),
            recent_diagnostics: status.recent_diagnostics,
            last_error: status.last_error,
        })
    }

    /// `telegram:setKey` — trims the key; an empty key clears token, resets pairing, and disables the bridge.
    pub async fn set_key(&self, key: &str) -> Result<bool, String> {
        let value = key.trim();
        if !value.is_empty() {
            self.set_active_token(value).await?;
            Ok(true)
        } else {
            self.set_active_token("").await?;
            self.reset_pairing().await?;
            self.set_enabled(false).await?;
            Ok(false)
        }
    }

    /// `telegram:setProvider` — updates active profile + global `lastProviderId`/`lastModel` and broadcasts.
    pub async fn set_provider(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<(Option<String>, Option<String>), String> {
        let pid = provider_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let m = model.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        self.set_active_settings(TelegramSettingsPatch {
            telegram_provider_id: PatchField::Set(pid.clone()),
            telegram_model: PatchField::Set(m.clone()),
            ..TelegramSettingsPatch::default()
        })
        .await?;
        self.deps
            .set_settings(TelegramConfigStorePatch {
                last_provider_id: PatchField::Set(pid.clone()),
                last_model: PatchField::Set(m.clone()),
                ..TelegramConfigStorePatch::default()
            })
            .await?;
        if let (Some(p), Some(model_id)) = (pid.as_deref(), m.as_deref()) {
            self.deps.broadcast_model_selection_changed(p, model_id);
        }
        Ok((pid, m))
    }

    /// `telegram:setWorkspace` — validates that a non-empty workspace is a configured folder workspace.
    pub async fn set_workspace(&self, workspace_id: Option<&str>) -> Result<Option<String>, String> {
        let selected = workspace_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(ref ws_id) = selected {
            let workspace = self.deps.get_workspace(ws_id).await?;
            if !is_telegram_folder_workspace(workspace.as_ref()) {
                return Err("Choose a configured folder workspace for Telegram project automation.".to_owned());
            }
        }
        self.set_active_settings(TelegramSettingsPatch {
            telegram_workspace_id: PatchField::Set(selected.clone()),
            ..TelegramSettingsPatch::default()
        })
        .await?;
        Ok(selected)
    }

    /// `telegram:setExperience` — updates experience fields and reconciles threaded-mode topics,
    /// rolling back `telegram_threaded_mode` if topic provisioning/cleanup fails.
    pub async fn set_experience(&self, input: TelegramExperienceInput) -> Result<TelegramExperienceInput, String> {
        let thinking_level = input.thinking_level.filter(|level| is_generation_thinking_level(level));
        let previous = self.get_active_settings().await?;
        let prev_threaded = previous.telegram_threaded_mode;
        self.set_active_settings(TelegramSettingsPatch {
            telegram_thinking_level: PatchField::Set(thinking_level.clone()),
            telegram_draft_previews: Some(input.draft_previews),
            telegram_activity: Some(input.activity),
            telegram_rendering: Some(input.rendering),
            telegram_voice_mode: Some(input.voice_mode),
            telegram_threaded_mode: Some(input.threaded_mode),
            ..TelegramSettingsPatch::default()
        })
        .await?;

        let thread_result = if input.threaded_mode && prev_threaded != Some(true) {
            self.ensure_active_threads().await
        } else if !input.threaded_mode && prev_threaded == Some(true) {
            self.clear_active_threads().await
        } else {
            Ok(())
        };

        if let Err(cause) = thread_result {
            let _rollback = self
                .set_active_settings(TelegramSettingsPatch {
                    telegram_threaded_mode: Some(prev_threaded.unwrap_or(false)),
                    ..TelegramSettingsPatch::default()
                })
                .await;
            return Err(cause);
        }

        Ok(TelegramExperienceInput {
            thinking_level,
            draft_previews: input.draft_previews,
            activity: input.activity,
            rendering: input.rendering,
            voice_mode: input.voice_mode,
            threaded_mode: input.threaded_mode,
        })
    }

    // ── Helpers for `BotTelegramHandlerDeps` ─────────────────────────────────────────

    /// Project profiles into [`BotTelegramProfile`] for [`crate::bot_telegram_handler::BotTelegramHandlers`].
    pub async fn list_bot_telegram_profiles(&self) -> Result<Vec<BotTelegramProfile>, String> {
        let profiles = self.list_profiles().await?;
        Ok(profiles
            .into_iter()
            .map(|p| BotTelegramProfile {
                name: p.name,
                has_token: p.has_token,
                enabled: p.settings.enabled,
                allowed_user_id: p.settings.allowed_user_id,
                provider_id: p.settings.provider_id,
                model: p.settings.model,
                workspace_id: p.settings.workspace_id,
            })
            .collect())
    }

    /// Project thread targets into [`BotTelegramTarget`] for [`crate::bot_telegram_handler::BotTelegramHandlers`].
    pub fn list_bot_telegram_targets(&self, profile: &str) -> Result<Vec<BotTelegramTarget>, String> {
        let targets = self.list_targets(Some(profile))?;
        Ok(targets
            .into_iter()
            .map(|t| BotTelegramTarget {
                thread_id: t.thread_id,
                chat_id: t.chat_id,
                name: t.name,
                workspace_id: t.workspace_id,
            })
            .collect())
    }
}

#[async_trait]
impl TelegramDirectRuntime for TelegramService {
    async fn list_profiles(&self) -> Result<Vec<TelegramDirectProfileSummary>, String> {
        let profiles = TelegramService::list_profiles(self).await?;
        Ok(profiles
            .into_iter()
            .map(|p| TelegramDirectProfileSummary {
                name: p.name,
                has_token: p.has_token,
                allowed_user_id: p.settings.allowed_user_id,
            })
            .collect())
    }

    async fn list_targets(&self, profile: Option<&str>) -> Result<Vec<TelegramDirectTargetSummary>, String> {
        let targets = TelegramService::list_targets(self, profile)?;
        Ok(targets
            .into_iter()
            .map(|t| TelegramDirectTargetSummary { thread_id: t.thread_id, name: t.name, workspace_id: t.workspace_id })
            .collect())
    }

    async fn send_direct_message(&self, input: TelegramDirectMessageInput) -> Result<Value, String> {
        let sent = TelegramService::send_direct_message(self, input).await?;
        serde_json::to_value(sent).map_err(|e| e.to_string())
    }

    async fn send_direct_attachment(&self, input: TelegramDirectAttachmentInput) -> Result<Value, String> {
        let sent = TelegramService::send_direct_attachment(self, input).await?;
        serde_json::to_value(sent).map_err(|e| e.to_string())
    }

    async fn send_direct_voice(&self, input: TelegramDirectVoiceInput) -> Result<Value, String> {
        let sent = TelegramService::send_direct_voice(self, input).await?;
        serde_json::to_value(sent).map_err(|e| e.to_string())
    }
}

/// One `profiles` entry of `telegram:get`, as `listProfiles()` returns it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramProfileStatusJson {
    pub name: String,
    pub settings: TelegramProfileSettings,
    pub has_token: bool,
    /// `getStatus()` of the profile: `status`, `botUsername`, `lastError`, `queuedCount`, `recentDiagnostics`.
    pub status: Value,
}

impl From<&TelegramProfileListEntry> for TelegramProfileStatusJson {
    fn from(entry: &TelegramProfileListEntry) -> Self {
        Self {
            name: entry.name.clone(),
            settings: entry.settings.clone(),
            has_token: entry.has_token,
            status: without_nulls(json!({
                "status": entry.status.status,
                "botUsername": entry.status.bot_username,
                "lastError": entry.status.last_error,
                "queuedCount": entry.status.queued_count,
                "recentDiagnostics": entry.status.recent_diagnostics,
            })),
        }
    }
}

/// An `undefined` field is absent on the wire, never `null`.
fn without_nulls(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

/// Serialize a [`TelegramStatusResponse`] to the JSON shape returned by `telegram:get`.
pub fn telegram_status_response_json(status: &TelegramStatusResponse) -> Value {
    let profiles: Vec<TelegramProfileStatusJson> = status.profiles.iter().map(Into::into).collect();
    without_nulls(json!({
        "enabled": status.enabled,
        "hasToken": status.has_token,
        "allowedUserId": status.allowed_user_id,
        "providerId": status.provider_id,
        "model": status.model,
        "workspaceId": status.workspace_id,
        "polling": status.polling,
        "botUsername": status.bot_username,
        "queuedCount": status.queued_count,
        "thinkingLevel": status.thinking_level,
        "draftPreviews": status.draft_previews,
        "activity": status.activity,
        "rendering": status.rendering,
        "voiceMode": status.voice_mode,
        "activeProfile": status.active_profile,
        "profiles": profiles,
        "threadedMode": status.threaded_mode,
        "recentDiagnostics": status.recent_diagnostics,
        "lastError": status.last_error,
    }))
}
