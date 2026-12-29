//! Main-owned Bot runtime authority resolver (`main/services/bot-runtime-authority.ts`).
//!
//! Resolves and revalidates exact, renderer-free effective authority for a Bot turn
//! or tool effect, binding Bot identity, chat identity, policy revisions/epochs,
//! managed-home incarnation, fresh capability catalog snapshots, and both policy
//! and inventory leases.

#![allow(clippy::type_complexity)]

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::capability::abort::BotAbortSignal;
use crate::capability::bindings::{
    BindBotCustomSelectionInput, BotCapabilityBindingDriftError, BotCapabilityDriftGroup, BoundBotConnection,
    BoundBotCustomSelection, BoundBotFileScope, BoundBotOrdinaryCapability, BoundBotProviderModel, BoundBotSkill,
    bind_bot_custom_selection,
};
use crate::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, BotCatalogConnectionResource, BotCatalogFileScopeResource, BotCatalogMcpToolResource,
    BotCatalogOrdinaryCapabilityResource, BotCatalogSkillResource,
};
use crate::capability::shared::{
    BotAccessView, BotChatAccessView, BotCustomSelection, BotFileScopeKind, CapabilityError,
};
use crate::capability::store::{BotCapabilityAdmitInput, BotCapabilityStore};
use crate::capability::store_core::{
    AssertAuthorityBindingsCurrentInput, StoredBotCapabilityPolicy, StoredBotChatCapabilityPolicy,
    StoredBotModelAuthority,
};
use crate::capability_lease::BotCapabilityAuthorityLease;
use crate::managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
use crate::routine_models::{BotRoutineModelGrant, BotRoutineModelGrantProof, inspect_bot_routine_model_grant};
use crate::runtime_inventory_lease::{
    BotRuntimeInventoryLease, BotRuntimeInventoryLeaseRegistry, bot_runtime_inventory_leases,
};
use crate::types::BotDefinition;

/// Fixed, renderer-safe failure classifications (`BotRuntimeAuthorityFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRuntimeAuthorityFailure {
    /// Bot does not exist.
    BotUnavailable,
    /// Chat does not exist or does not belong to Bot.
    ChatUnavailable,
    /// Access policy or notice is unavailable.
    AccessUnavailable,
    /// Chat provider/model disagrees with Bot authority.
    ProviderMismatch,
    /// Capabilities or leases changed.
    CapabilityChanged,
    /// Bot provider or model drifted.
    ModelChanged,
    /// Managed home folder changed or could not be revalidated.
    ManagedHomeChanged,
}

impl BotRuntimeAuthorityFailure {
    /// Default fixed message for this classification (`BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES`).
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::BotUnavailable => "This Bot is not available to act.",
            Self::ChatUnavailable => "This Bot chat is not available to act.",
            Self::AccessUnavailable => "This Bot's access is not available. Review its access settings.",
            Self::ProviderMismatch => "This Bot chat's AI connection no longer matches its access settings.",
            Self::CapabilityChanged => "This Bot's available capabilities changed. Start again after reviewing access.",
            Self::ModelChanged => {
                "This Bot's AI model or its connection changed. Choose the Bot's model again in its settings."
            }
            Self::ManagedHomeChanged => "This Bot's managed folder changed. Restart Aiden to verify it safely.",
        }
    }

    /// Wire code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BotUnavailable => "bot_unavailable",
            Self::ChatUnavailable => "chat_unavailable",
            Self::AccessUnavailable => "access_unavailable",
            Self::ProviderMismatch => "provider_mismatch",
            Self::CapabilityChanged => "capability_changed",
            Self::ModelChanged => "model_changed",
            Self::ManagedHomeChanged => "managed_home_changed",
        }
    }
}

/// Fixed host-neutral notice refusal text (`BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE`).
pub const BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE: &str = "This Bot can't act until its Full Access notice is acknowledged on the computer it runs on. Accept it with Full Access there, or give the Bot Custom access.";

/// Error returned by runtime authority resolution and revalidation (`BotRuntimeAuthorityError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuntimeAuthorityError {
    /// Fixed wire classification.
    pub classification: BotRuntimeAuthorityFailure,
    /// Human-readable safe message.
    pub message: String,
    /// True when the refusal is due to an unacknowledged Full Access notice (not drift).
    pub notice_required: bool,
}

impl BotRuntimeAuthorityError {
    /// Construct with the classification's default message.
    pub fn new(classification: BotRuntimeAuthorityFailure) -> Self {
        Self { classification, message: classification.default_message().to_owned(), notice_required: false }
    }

    /// Construct with a custom message and optional `notice_required` flag.
    pub fn with_message(
        classification: BotRuntimeAuthorityFailure,
        message: impl Into<String>,
        notice_required: bool,
    ) -> Self {
        Self { classification, message: message.into(), notice_required }
    }
}

impl fmt::Display for BotRuntimeAuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BotRuntimeAuthorityError {}

/// Exact provider/model authority (`BotRuntimeProviderAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeProviderAuthority {
    /// Source provider ID.
    pub source_provider_id: String,
    /// Source model ID.
    pub source_model_id: String,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Provider exact fingerprint.
    pub provider_exact_fingerprint: String,
    /// Model fingerprint.
    pub model_fingerprint: String,
    /// Model exact fingerprint.
    pub model_exact_fingerprint: String,
}

/// Verify that a runtime `(provider_id, model)` selection matches exact authority.
pub fn assert_bot_runtime_provider_selection(
    authority: &BotRuntimeProviderAuthority,
    provider_id: &str,
    model: &str,
) -> Result<(), BotRuntimeAuthorityError> {
    if authority.source_provider_id != provider_id || authority.source_model_id != model {
        return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ProviderMismatch));
    }
    Ok(())
}

/// Exact file scope authority (`BotRuntimeFileScopeAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeFileScopeAuthority {
    /// Source ID.
    pub source_id: String,
    /// Scope fingerprint.
    pub scope_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// File authority mode (`"full_mac" | "scoped" | "off"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRuntimeFileAuthorityMode {
    /// Full Mac access (still defaults cwd to managed home).
    FullMac,
    /// Scoped to bot home and/or approved locations.
    Scoped,
    /// No file access.
    Off,
}

/// Effective file authority (`BotRuntimeFileAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeFileAuthority {
    /// Mode.
    pub mode: BotRuntimeFileAuthorityMode,
    /// Whether Bot managed home is enabled.
    pub bot_home: bool,
    /// Full Mac scope grant when `mode == FullMac`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_mac: Option<BotRuntimeFileScopeAuthority>,
    /// Approved external location grants.
    pub approved_locations: Vec<BotRuntimeFileScopeAuthority>,
}

/// Exact MCP tool authority (`BotRuntimeMcpToolAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeMcpToolAuthority {
    /// Exact main-owned tool ID (`exactFingerprint`).
    pub tool_id: String,
    /// Raw MCP tool name.
    pub name: String,
    /// Effect (`"read"` or `"mutating"`).
    pub effect: String,
    /// Input schema fingerprint.
    pub input_schema_fingerprint: String,
    /// Output schema fingerprint.
    pub output_schema_fingerprint: String,
    /// Effect fingerprint.
    pub effect_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// Exact MCP connection authority (`BotRuntimeConnectionAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeConnectionAuthority {
    /// Server source ID.
    pub source_id: String,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Toolset fingerprint.
    pub toolset_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
    /// Granted tools.
    pub tools: Vec<BotRuntimeMcpToolAuthority>,
}

/// Exact skill authority (`BotRuntimeSkillAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeSkillAuthority {
    /// Skill source ID.
    pub source_id: String,
    /// Identity fingerprint.
    pub identity_fingerprint: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// Exact ordinary capability authority (`BotRuntimeOtherAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeOtherAuthority {
    /// Kind (`"web"`, `"browser"`, `"computer_use"`, `"schedules"`, `"subagents"`, etc.).
    pub kind: String,
    /// Capability fingerprint.
    pub capability_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// Managed home authority (`BotRuntimeManagedHomeAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeManagedHomeAuthority {
    /// Bot ID.
    pub bot_id: String,
    /// Managed workspace ID.
    pub workspace_id: String,
    /// Created timestamp.
    pub created_at: i64,
    /// Filesystem incarnation.
    pub incarnation: BotManagedWorkspaceIncarnation,
}

/// Bot policy stamp on effective authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimePolicyStamp {
    /// Revision.
    pub revision: String,
    /// Epoch string (`epoch:<n>`).
    pub epoch: String,
}

/// Chat policy stamp on effective authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeChatPolicyStamp {
    /// `"inherit"` or `"custom"`.
    pub mode: String,
    /// Revision.
    pub revision: String,
    /// Epoch string (`epoch:<n>`).
    pub epoch: String,
}

/// Shell authority on effective authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeShellAuthority {
    /// Whether shell is enabled.
    pub enabled: bool,
    /// Shell fingerprint when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_fingerprint: Option<String>,
    /// Exact fingerprint when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_fingerprint: Option<String>,
}

/// Exact main-only effective authority (`BotRuntimeEffectiveAuthority`).
/// Never contains catalog labels, notices, credentials, or raw stored bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeEffectiveAuthority {
    /// Audience ID.
    pub audience_id: String,
    /// Bot ID.
    pub bot_id: String,
    /// Chat ID.
    pub chat_id: String,
    /// `"full"` or `"custom"`.
    pub access_mode: String,
    /// Bot policy stamp.
    pub bot_policy: BotRuntimePolicyStamp,
    /// Chat policy stamp.
    pub chat_policy: BotRuntimeChatPolicyStamp,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Provider/model authority.
    pub provider: BotRuntimeProviderAuthority,
    /// Optional vision provider authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_provider: Option<BotRuntimeProviderAuthority>,
    /// File authority.
    pub files: BotRuntimeFileAuthority,
    /// Shell authority.
    pub shell: BotRuntimeShellAuthority,
    /// Connection authorities.
    pub connections: Vec<BotRuntimeConnectionAuthority>,
    /// Skill authorities.
    pub skills: Vec<BotRuntimeSkillAuthority>,
    /// Ordinary capability authorities.
    pub other_capabilities: Vec<BotRuntimeOtherAuthority>,
    /// Managed home authority.
    pub managed_home: BotRuntimeManagedHomeAuthority,
    /// Main-only working directory (managed home path).
    pub working_directory: String,
}

/// Minimal chat view needed by runtime authority resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuntimeChatRecord {
    /// Chat ID.
    pub id: String,
    /// Bot ID.
    pub bot_id: Option<String>,
    /// Workspace ID.
    pub workspace_id: Option<String>,
    /// Provider ID.
    pub provider_id: String,
    /// Model ID.
    pub model: String,
}

/// Retained provider pair passed to catalog snapshot requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuntimeRetainedProvider {
    /// Source provider ID.
    pub source_provider_id: String,
    /// Source model ID.
    pub source_model_id: String,
}

/// Input to `snapshot_for_runtime`.
#[derive(Debug, Clone, Default)]
pub struct BotRuntimeCatalogSnapshotInput {
    /// Bot ID.
    pub bot_id: String,
    /// Retained custom bindings.
    pub retained_bindings: Option<Vec<BoundBotCustomSelection>>,
    /// Retained providers.
    pub retained_providers: Vec<BotRuntimeRetainedProvider>,
}

/// Abstract policy lease handle used by `BotRuntimeAuthorityResolver`.
pub trait BotRuntimePolicyLeasePort: Send + Sync {
    /// Abort signal for this lease.
    fn signal(&self) -> BotAbortSignal;
    /// Assert that the lease is still current.
    fn assert_current(&self) -> Result<(), String>;
    /// Release the lease.
    fn release(&self);
}

/// Admission payload returned by `BotRuntimeCapabilityStorePort::admit`.
pub struct BotRuntimeCapabilityAdmissionRecord {
    /// Stored bot policy.
    pub policy: StoredBotCapabilityPolicy,
    /// Stored chat policy.
    pub chat: Option<StoredBotChatCapabilityPolicy>,
    /// Effective custom selection (if bot or chat is custom).
    pub effective_custom: Option<BotCustomSelection>,
    /// Bot-owned model authority.
    pub model_authority: Option<StoredBotModelAuthority>,
    /// Optional vision model authority.
    pub vision_model_authority: Option<StoredBotModelAuthority>,
    /// Policy authority lease.
    pub lease: Arc<dyn BotRuntimePolicyLeasePort>,
}

/// Errors from capability store admission / binding revalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRuntimeCapabilityStoreError {
    /// Exact binding drift error.
    Drift(BotCapabilityBindingDriftError),
    /// Validation error.
    Validation(String),
    /// Full Access notice acknowledgement required.
    NoticeRequired,
    /// Other store error.
    Other(String),
}

/// Capability store port for `BotRuntimeAuthorityResolver`.
pub trait BotRuntimeCapabilityStorePort: Send + Sync {
    /// Read Bot's stored custom binding if any.
    fn get_bot_binding(&self, bot_id: &str) -> Result<Option<BoundBotCustomSelection>, String>;
    /// Optional vision model authority lookup.
    fn get_bot_vision_model_authority(&self, _bot_id: &str) -> Result<Option<StoredBotModelAuthority>, String> {
        Ok(None)
    }
    /// Admit a turn/chat against the capability store.
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
        snapshot: &BotCapabilityCatalogSnapshot,
        skills_enabled: bool,
        routine_model_grant: Option<&BotRoutineModelGrant>,
    ) -> Result<BotRuntimeCapabilityAdmissionRecord, BotRuntimeCapabilityStoreError>;
    /// Read current Bot policy view.
    fn get_bot_policy(&self, bot_id: &str) -> Result<BotAccessView, String>;
    /// Read current chat policy view.
    fn get_chat_policy(&self, chat_id: &str) -> Result<BotChatAccessView, String>;
    /// Assert that authority bindings remain current against `snapshot`.
    fn assert_authority_bindings_current(
        &self,
        bot_id: &str,
        chat_id: &str,
        snapshot: &BotCapabilityCatalogSnapshot,
        skills_enabled: bool,
        routine_model_grant: Option<&BotRoutineModelGrant>,
    ) -> Result<(), BotRuntimeCapabilityStoreError>;
}

impl From<CapabilityError> for BotRuntimeCapabilityStoreError {
    fn from(error: CapabilityError) -> Self {
        match error {
            CapabilityError::Drift(drift) => Self::Drift(drift),
            CapabilityError::Validation(message) => Self::Validation(message),
            CapabilityError::NoticeRequired => Self::NoticeRequired,
            other => Self::Other(other.to_string()),
        }
    }
}

struct StoreLease {
    lease: BotCapabilityAuthorityLease,
    signal: BotAbortSignal,
}

impl BotRuntimePolicyLeasePort for StoreLease {
    fn signal(&self) -> BotAbortSignal {
        self.signal.clone()
    }
    fn assert_current(&self) -> Result<(), String> {
        self.lease.assert_current().map_err(|error| error.to_string())
    }
    fn release(&self) {
        self.lease.release();
    }
}

/// The saved capability store is the production port.
impl BotRuntimeCapabilityStorePort for BotCapabilityStore {
    fn get_bot_binding(&self, bot_id: &str) -> Result<Option<BoundBotCustomSelection>, String> {
        Self::get_bot_binding(self, bot_id).map_err(|error| error.to_string())
    }

    fn get_bot_vision_model_authority(&self, bot_id: &str) -> Result<Option<StoredBotModelAuthority>, String> {
        Self::get_bot_vision_model_authority(self, bot_id).map_err(|error| error.to_string())
    }

    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
        snapshot: &BotCapabilityCatalogSnapshot,
        skills_enabled: bool,
        routine_model_grant: Option<&BotRoutineModelGrant>,
    ) -> Result<BotRuntimeCapabilityAdmissionRecord, BotRuntimeCapabilityStoreError> {
        let admitted = Self::admit(
            self,
            &BotCapabilityAdmitInput {
                audience_id,
                bot_id,
                chat_id: Some(chat_id),
                snapshot: Some(snapshot),
                skills_enabled: Some(skills_enabled),
                routine_model_grant,
            },
        )?;
        let signal = BotAbortSignal::new();
        let lease_signal = admitted.lease.signal();
        let forward = signal.clone();
        lease_signal.add_abort_listener(move || forward.abort(LEASE_INVALIDATED));
        if lease_signal.aborted() {
            signal.abort(LEASE_INVALIDATED);
        }
        Ok(BotRuntimeCapabilityAdmissionRecord {
            policy: admitted.policy,
            chat: admitted.chat,
            effective_custom: admitted.effective_custom,
            model_authority: admitted.model_authority,
            vision_model_authority: admitted.vision_model_authority,
            lease: Arc::new(StoreLease { lease: admitted.lease, signal }),
        })
    }

    fn get_bot_policy(&self, bot_id: &str) -> Result<BotAccessView, String> {
        Self::get_bot_policy(self, bot_id).map_err(|error| error.to_string())
    }

    fn get_chat_policy(&self, chat_id: &str) -> Result<BotChatAccessView, String> {
        Self::get_chat_policy(self, chat_id).map_err(|error| error.to_string())
    }

    fn assert_authority_bindings_current(
        &self,
        bot_id: &str,
        chat_id: &str,
        snapshot: &BotCapabilityCatalogSnapshot,
        skills_enabled: bool,
        routine_model_grant: Option<&BotRoutineModelGrant>,
    ) -> Result<(), BotRuntimeCapabilityStoreError> {
        Self::assert_authority_bindings_current(
            self,
            &AssertAuthorityBindingsCurrentInput {
                bot_id,
                chat_id: Some(chat_id),
                snapshot,
                skills_enabled: Some(skills_enabled),
                routine_model_grant,
            },
        )?;
        Ok(())
    }
}

/// Dependencies for `BotRuntimeAuthorityResolver`.
pub struct BotRuntimeAuthorityDependencies {
    /// Lookup Bot by ID.
    pub get_bot: Arc<dyn Fn(&str) -> Result<Option<BotDefinition>, String> + Send + Sync>,
    /// Lookup Chat by ID.
    pub get_chat: Arc<dyn Fn(&str) -> Result<Option<BotRuntimeChatRecord>, String> + Send + Sync>,
    /// Capability store port.
    pub capability_store: Arc<dyn BotRuntimeCapabilityStorePort>,
    /// Take fresh runtime capability catalog snapshot.
    pub snapshot_for_runtime:
        Arc<dyn Fn(BotRuntimeCatalogSnapshotInput) -> Result<BotCapabilityCatalogSnapshot, String> + Send + Sync>,
    /// Resolve managed workspace for Bot.
    pub resolve_managed_workspace: Arc<dyn Fn(&str) -> Result<BotManagedWorkspaceResolution, String> + Send + Sync>,
    /// Revalidate managed workspace incarnation.
    pub revalidate_managed_workspace:
        Arc<dyn Fn(&BotManagedWorkspaceResolution) -> Result<BotManagedWorkspaceResolution, String> + Send + Sync>,
    /// Optional inventory lease registry (defaults to global `bot_runtime_inventory_leases()`).
    pub inventory_leases: Option<Arc<BotRuntimeInventoryLeaseRegistry>>,
    /// Optional global skills enabled flag (defaults to `true`).
    pub skills_enabled: Option<Arc<dyn Fn() -> Result<bool, String> + Send + Sync>>,
    /// Optional host-specific notice required message.
    pub notice_required_message: Option<String>,
}

/// Admitted runtime authority handle (`BotRuntimeAuthorityAdmission`). A clone is the same
/// admission: releasing either releases both.
#[derive(Clone)]
pub struct BotRuntimeAuthorityAdmission {
    /// Immutable effective authority.
    pub authority: BotRuntimeEffectiveAuthority,
    /// Combined abort signal (fires when either policy lease or inventory lease aborts).
    pub signal: BotAbortSignal,
    revalidate_fn: Arc<dyn Fn() -> Result<(), BotRuntimeAuthorityError> + Send + Sync>,
    release_fn: Arc<dyn Fn() + Send + Sync>,
}

impl BotRuntimeAuthorityAdmission {
    /// Revalidate live identity, policy, managed home, catalog revision, bindings, and leases.
    pub fn revalidate_before_effect(&self) -> Result<(), BotRuntimeAuthorityError> {
        (self.revalidate_fn)()
    }

    /// Idempotently release both leases and permanently close effect revalidation.
    pub fn release(&self) {
        (self.release_fn)();
    }
}

const LEASE_INVALIDATED: &str = "Bot access changed while this work was active.";
const ADMISSION_ATTEMPTS: usize = 3;

fn binding_drift_classification(err: &BotCapabilityBindingDriftError) -> BotRuntimeAuthorityFailure {
    if err.issues.iter().any(|i| matches!(i.group, BotCapabilityDriftGroup::Provider | BotCapabilityDriftGroup::Model))
    {
        BotRuntimeAuthorityFailure::ModelChanged
    } else {
        BotRuntimeAuthorityFailure::CapabilityChanged
    }
}

/// The refusal for access that drifted. A model whose provider this app can't send to says so.
fn binding_drift(err: BotCapabilityBindingDriftError) -> BotRuntimeAuthorityError {
    let refusal = BotRuntimeAuthorityError::new(binding_drift_classification(&err));
    match err.unsupported {
        Some(message) => BotRuntimeAuthorityError { message, ..refusal },
        None => refusal,
    }
}

fn provider_authority(p: &BoundBotProviderModel) -> BotRuntimeProviderAuthority {
    BotRuntimeProviderAuthority {
        source_provider_id: p.source_provider_id.clone(),
        source_model_id: p.source_model_id.clone(),
        connection_fingerprint: p.connection_fingerprint.clone(),
        provider_exact_fingerprint: p.provider_exact_fingerprint.clone(),
        model_fingerprint: p.model_fingerprint.clone(),
        model_exact_fingerprint: p.model_exact_fingerprint.clone(),
    }
}

fn scope_authority_from_catalog(s: &BotCatalogFileScopeResource) -> BotRuntimeFileScopeAuthority {
    BotRuntimeFileScopeAuthority {
        source_id: s.source_id.clone(),
        scope_fingerprint: s.scope_fingerprint.clone(),
        exact_fingerprint: s.exact_fingerprint.clone(),
    }
}

fn scope_authority_from_bound(s: &BoundBotFileScope) -> BotRuntimeFileScopeAuthority {
    BotRuntimeFileScopeAuthority {
        source_id: s.source_id.clone(),
        scope_fingerprint: s.scope_fingerprint.clone(),
        exact_fingerprint: s.exact_fingerprint.clone(),
    }
}

fn file_authority_from_catalog(scopes: &[BotCatalogFileScopeResource]) -> BotRuntimeFileAuthority {
    let available: Vec<&BotCatalogFileScopeResource> = scopes.iter().filter(|s| s.option.available).collect();
    let full_mac = available.iter().find(|s| s.option.kind == BotFileScopeKind::FullMac).copied();
    let bot_home = full_mac.is_some() || available.iter().any(|s| s.option.kind == BotFileScopeKind::BotHome);
    let approved_locations: Vec<BotRuntimeFileScopeAuthority> = available
        .iter()
        .filter(|s| s.option.kind == BotFileScopeKind::ApprovedLocation)
        .map(|s| scope_authority_from_catalog(s))
        .collect();
    let mode = if full_mac.is_some() {
        BotRuntimeFileAuthorityMode::FullMac
    } else if bot_home || !approved_locations.is_empty() {
        BotRuntimeFileAuthorityMode::Scoped
    } else {
        BotRuntimeFileAuthorityMode::Off
    };
    BotRuntimeFileAuthority { mode, bot_home, full_mac: full_mac.map(scope_authority_from_catalog), approved_locations }
}

fn file_authority_from_bound(scopes: &[BoundBotFileScope]) -> BotRuntimeFileAuthority {
    let available: Vec<&BoundBotFileScope> = scopes.iter().filter(|s| s.option.available).collect();
    let full_mac = available.iter().find(|s| s.option.kind == BotFileScopeKind::FullMac).copied();
    let bot_home = full_mac.is_some() || available.iter().any(|s| s.option.kind == BotFileScopeKind::BotHome);
    let approved_locations: Vec<BotRuntimeFileScopeAuthority> = available
        .iter()
        .filter(|s| s.option.kind == BotFileScopeKind::ApprovedLocation)
        .map(|s| scope_authority_from_bound(s))
        .collect();
    let mode = if full_mac.is_some() {
        BotRuntimeFileAuthorityMode::FullMac
    } else if bot_home || !approved_locations.is_empty() {
        BotRuntimeFileAuthorityMode::Scoped
    } else {
        BotRuntimeFileAuthorityMode::Off
    };
    BotRuntimeFileAuthority { mode, bot_home, full_mac: full_mac.map(scope_authority_from_bound), approved_locations }
}

fn tool_authority(t: &BotCatalogMcpToolResource) -> BotRuntimeMcpToolAuthority {
    BotRuntimeMcpToolAuthority {
        tool_id: t.exact_fingerprint.clone(),
        name: t.name.clone(),
        effect: t.effect.clone(),
        input_schema_fingerprint: t.input_schema_fingerprint.clone(),
        output_schema_fingerprint: t.output_schema_fingerprint.clone(),
        effect_fingerprint: t.effect_fingerprint.clone(),
        exact_fingerprint: t.exact_fingerprint.clone(),
    }
}

fn connection_authority_from_catalog(c: &BotCatalogConnectionResource) -> BotRuntimeConnectionAuthority {
    BotRuntimeConnectionAuthority {
        source_id: c.source_id.clone(),
        connection_fingerprint: c.connection_fingerprint.clone(),
        toolset_fingerprint: c.toolset_fingerprint.clone(),
        exact_fingerprint: c.exact_fingerprint.clone(),
        tools: c.tools.iter().map(tool_authority).collect(),
    }
}

fn connection_authority_from_bound(c: &BoundBotConnection) -> BotRuntimeConnectionAuthority {
    BotRuntimeConnectionAuthority {
        source_id: c.source_id.clone(),
        connection_fingerprint: c.connection_fingerprint.clone(),
        toolset_fingerprint: c.toolset_fingerprint.clone(),
        exact_fingerprint: c.exact_fingerprint.clone(),
        tools: c.tools.iter().map(tool_authority).collect(),
    }
}

fn skill_authority_from_catalog(s: &BotCatalogSkillResource) -> BotRuntimeSkillAuthority {
    BotRuntimeSkillAuthority {
        source_id: s.source_id.clone(),
        identity_fingerprint: s.identity_fingerprint.clone(),
        content_fingerprint: s.content_fingerprint.clone(),
        exact_fingerprint: s.exact_fingerprint.clone(),
    }
}

fn skill_authority_from_bound(s: &BoundBotSkill) -> BotRuntimeSkillAuthority {
    BotRuntimeSkillAuthority {
        source_id: s.source_id.clone(),
        identity_fingerprint: s.identity_fingerprint.clone(),
        content_fingerprint: s.content_fingerprint.clone(),
        exact_fingerprint: s.exact_fingerprint.clone(),
    }
}

fn other_authority_from_catalog(o: &BotCatalogOrdinaryCapabilityResource) -> BotRuntimeOtherAuthority {
    BotRuntimeOtherAuthority {
        kind: o.kind.clone(),
        capability_fingerprint: o.capability_fingerprint.clone(),
        exact_fingerprint: o.exact_fingerprint.clone(),
    }
}

fn other_authority_from_bound(o: &BoundBotOrdinaryCapability) -> BotRuntimeOtherAuthority {
    BotRuntimeOtherAuthority {
        kind: o.kind.clone(),
        capability_fingerprint: o.capability_fingerprint.clone(),
        exact_fingerprint: o.exact_fingerprint.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_authority(
    audience_id: &str,
    bot: &BotDefinition,
    chat: &BotRuntimeChatRecord,
    workspace: &BotManagedWorkspaceResolution,
    admission: &BotRuntimeCapabilityAdmissionRecord,
    snapshot: &BotCapabilityCatalogSnapshot,
    skills_enabled: bool,
    routine: Option<&BotRoutineModelGrantProof>,
) -> Result<BotRuntimeEffectiveAuthority, BotRuntimeAuthorityError> {
    let Some(ref chat_pol) = admission.chat else {
        return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable));
    };
    let Some(ref model_auth) = admission.model_authority else {
        return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable));
    };
    let provider = provider_authority(&model_auth.binding);
    if routine.is_none() && (chat.provider_id != provider.source_provider_id || chat.model != provider.source_model_id)
    {
        return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ProviderMismatch));
    }

    let custom = admission.effective_custom.is_some();
    let (files, shell, connections, skills, other_capabilities) = if !custom {
        let files = file_authority_from_catalog(&snapshot.resources.file_scopes);
        let shell = if snapshot.resources.shell.available {
            BotRuntimeShellAuthority {
                enabled: true,
                shell_fingerprint: Some(snapshot.resources.shell.shell_fingerprint.clone()),
                exact_fingerprint: Some(snapshot.resources.shell.exact_fingerprint.clone()),
            }
        } else {
            BotRuntimeShellAuthority { enabled: false, shell_fingerprint: None, exact_fingerprint: None }
        };
        let connections = snapshot
            .resources
            .connections
            .iter()
            .filter(|c| c.option.available)
            .map(connection_authority_from_catalog)
            .collect();
        let skills = if skills_enabled {
            snapshot.resources.skills.iter().filter(|s| s.option.available).map(skill_authority_from_catalog).collect()
        } else {
            Vec::new()
        };
        let web_allowed = admission.policy.access_mode == "full" && admission.policy.web_search_enabled == Some(true);
        let other_capabilities = snapshot
            .resources
            .other_capabilities
            .iter()
            .filter(|o| o.option.available && (o.kind != "web" || web_allowed))
            .map(other_authority_from_catalog)
            .collect();
        (files, shell, connections, skills, other_capabilities)
    } else {
        let Some(mut sel) = admission.effective_custom.clone() else {
            return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
        };
        if !skills_enabled {
            sel.skill_ids.clear();
        }
        if let Some(routine) = routine {
            sel.provider_id = routine.binding.provider_option.id.clone();
            sel.model_id = routine.binding.model_option.id.clone();
        }
        let sel_val = serde_json::to_value(&sel)
            .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged))?;
        let binding = bind_bot_custom_selection(&BindBotCustomSelectionInput {
            selection: &sel_val,
            catalog_revision: &snapshot.catalog.revision,
            snapshot,
            retained_binding: None,
        })
        .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged))?;
        let files = file_authority_from_bound(&binding.file_scopes);
        let shell = match binding.shell {
            Some(sh) => BotRuntimeShellAuthority {
                enabled: true,
                shell_fingerprint: Some(sh.shell_fingerprint),
                exact_fingerprint: Some(sh.exact_fingerprint),
            },
            None => BotRuntimeShellAuthority { enabled: false, shell_fingerprint: None, exact_fingerprint: None },
        };
        let connections = binding.connections.iter().map(connection_authority_from_bound).collect();
        let skills = binding.skills.iter().map(skill_authority_from_bound).collect();
        let other_capabilities = binding
            .other_capabilities
            .iter()
            .filter(|o| {
                o.kind != "web"
                    || admission.policy.access_mode != "full"
                    || admission.policy.web_search_enabled == Some(true)
            })
            .map(other_authority_from_bound)
            .collect();
        (files, shell, connections, skills, other_capabilities)
    };

    Ok(BotRuntimeEffectiveAuthority {
        audience_id: audience_id.to_owned(),
        bot_id: bot.id.clone(),
        chat_id: chat.id.clone(),
        access_mode: if custom { "custom".to_owned() } else { "full".to_owned() },
        bot_policy: BotRuntimePolicyStamp {
            revision: admission.policy.revision.clone(),
            epoch: format!("epoch:{}", admission.policy.policy_epoch),
        },
        chat_policy: BotRuntimeChatPolicyStamp {
            mode: chat_pol.mode.clone(),
            revision: chat_pol.revision.clone(),
            epoch: format!("epoch:{}", chat_pol.policy_epoch),
        },
        catalog_revision: snapshot.catalog.revision.clone(),
        provider,
        vision_provider: admission.vision_model_authority.as_ref().map(|v| provider_authority(&v.binding)),
        files,
        shell,
        connections,
        skills,
        other_capabilities,
        managed_home: BotRuntimeManagedHomeAuthority {
            bot_id: workspace.bot_id.clone(),
            workspace_id: workspace.workspace_id.clone(),
            created_at: workspace.created_at,
            incarnation: workspace.incarnation.clone(),
        },
        working_directory: workspace.home_path.clone(),
    })
}

fn retained_providers_for_chat(
    deps: &BotRuntimeAuthorityDependencies,
    bot_id: &str,
    chat: &BotRuntimeChatRecord,
    routine: Option<&BotRoutineModelGrantProof>,
) -> Result<Vec<BotRuntimeRetainedProvider>, BotRuntimeAuthorityError> {
    let mut out = Vec::new();
    if !chat.provider_id.is_empty() && !chat.model.is_empty() {
        out.push(BotRuntimeRetainedProvider {
            source_provider_id: chat.provider_id.clone(),
            source_model_id: chat.model.clone(),
        });
    }
    let vision = deps.capability_store.get_bot_vision_model_authority(bot_id).map_err(|_| capability_changed())?;
    if let Some(vision) = vision {
        out.push(BotRuntimeRetainedProvider {
            source_provider_id: vision.binding.source_provider_id,
            source_model_id: vision.binding.source_model_id,
        });
    }
    if let Some(routine) = routine {
        out.push(BotRuntimeRetainedProvider {
            source_provider_id: routine.binding.source_provider_id.clone(),
            source_model_id: routine.binding.source_model_id.clone(),
        });
    }
    Ok(out)
}

fn capability_changed() -> BotRuntimeAuthorityError {
    BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged)
}

/// A fresh catalog that keeps what this Bot, chat and routine grant already hold.
fn runtime_snapshot(
    deps: &BotRuntimeAuthorityDependencies,
    bot_id: &str,
    chat: &BotRuntimeChatRecord,
    routine: Option<&BotRoutineModelGrantProof>,
) -> Result<BotCapabilityCatalogSnapshot, BotRuntimeAuthorityError> {
    let binding = deps.capability_store.get_bot_binding(bot_id).map_err(|_| capability_changed())?;
    (deps.snapshot_for_runtime)(BotRuntimeCatalogSnapshotInput {
        bot_id: bot_id.to_owned(),
        retained_bindings: binding.map(|binding| vec![binding]),
        retained_providers: retained_providers_for_chat(deps, bot_id, chat, routine)?,
    })
    .map_err(|_| capability_changed())
}

fn resolve_identities(
    deps: &BotRuntimeAuthorityDependencies,
    bot_id: &str,
    chat_id: &str,
) -> Result<(BotDefinition, BotRuntimeChatRecord), BotRuntimeAuthorityError> {
    let bot = (deps.get_bot)(bot_id)
        .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::BotUnavailable))?
        .ok_or_else(|| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::BotUnavailable))?;
    let chat = (deps.get_chat)(chat_id)
        .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ChatUnavailable))?
        .ok_or_else(|| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ChatUnavailable))?;
    if chat.bot_id.as_deref() != Some(bot_id) {
        return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ChatUnavailable));
    }
    Ok((bot, chat))
}

fn same_identity(bot: &BotDefinition, chat: &BotRuntimeChatRecord, expected: &BotRuntimeEffectiveAuthority) -> bool {
    bot.id == expected.bot_id
        && chat.id == expected.chat_id
        && chat.bot_id.as_deref() == Some(expected.bot_id.as_str())
        && chat.provider_id == expected.provider.source_provider_id
        && chat.model == expected.provider.source_model_id
}

fn same_policy(
    bot_policy: &BotAccessView,
    chat_policy: &BotChatAccessView,
    expected: &BotRuntimeEffectiveAuthority,
) -> bool {
    bot_policy.bot_id == expected.bot_id
        && bot_policy.revision == expected.bot_policy.revision
        && bot_policy.policy_epoch == expected.bot_policy.epoch
        && chat_policy.bot_id == expected.bot_id
        && chat_policy.chat_id == expected.chat_id
        && chat_policy.revision == expected.chat_policy.revision
}

/// Main-owned turn/effect admission resolver (`BotRuntimeAuthorityResolver`).
pub struct BotRuntimeAuthorityResolver {
    deps: Arc<BotRuntimeAuthorityDependencies>,
}

impl BotRuntimeAuthorityResolver {
    /// Construct a new resolver (`createBotRuntimeAuthorityResolver`).
    pub fn new(deps: BotRuntimeAuthorityDependencies) -> Self {
        Self { deps: Arc::new(deps) }
    }

    fn inventory(&self) -> &BotRuntimeInventoryLeaseRegistry {
        self.deps.inventory_leases.as_deref().unwrap_or_else(|| bot_runtime_inventory_leases())
    }

    /// How often a provider, key, connector, setting or skill changed so far.
    pub fn configuration_revision(&self) -> u64 {
        self.inventory().configuration_revision()
    }

    /// Admit a Bot turn/chat with automatic retry on concurrent global inventory fencing.
    pub fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> Result<BotRuntimeAuthorityAdmission, BotRuntimeAuthorityError> {
        self.admit_with_grant(audience_id, bot_id, chat_id, None)
    }

    /// `admit` with the routine's own model (`routineModelGrant`).
    pub fn admit_with_grant(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
        grant: Option<&BotRoutineModelGrant>,
    ) -> Result<BotRuntimeAuthorityAdmission, BotRuntimeAuthorityError> {
        for attempt in 1..=ADMISSION_ATTEMPTS {
            match self.admit_once(audience_id, bot_id, chat_id, grant, attempt < ADMISSION_ATTEMPTS) {
                Ok(admitted) => return Ok(admitted),
                Err(AdmitOnceErr::InventoryFenced) => continue,
                Err(AdmitOnceErr::Authority(e)) => return Err(e),
            }
        }
        Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable))
    }

    fn admit_once(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
        grant: Option<&BotRoutineModelGrant>,
        can_retry: bool,
    ) -> Result<BotRuntimeAuthorityAdmission, AdmitOnceErr> {
        let inventory_lease: BotRuntimeInventoryLease = self.inventory().acquire();
        let mut policy_lease: Option<Arc<dyn BotRuntimePolicyLeasePort>> = None;

        let cleanup_err = |err: AdmitOnceErr,
                           pl: &Option<Arc<dyn BotRuntimePolicyLeasePort>>,
                           il: &BotRuntimeInventoryLease|
         -> AdmitOnceErr {
            if let Some(p) = pl {
                p.release();
            }
            il.release();
            if can_retry && il.signal().aborted() {
                return AdmitOnceErr::InventoryFenced;
            }
            err
        };

        let skills_enabled = match &self.deps.skills_enabled {
            Some(f) => match f() {
                Ok(v) => v,
                Err(_) => {
                    return Err(cleanup_err(
                        AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(
                            BotRuntimeAuthorityFailure::AccessUnavailable,
                        )),
                        &policy_lease,
                        &inventory_lease,
                    ));
                }
            },
            None => true,
        };
        if inventory_lease.assert_current().is_err() {
            return Err(cleanup_err(
                AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable)),
                &policy_lease,
                &inventory_lease,
            ));
        }

        let (bot, chat) = match resolve_identities(&self.deps, bot_id, chat_id) {
            Ok(pair) => pair,
            Err(e) => return Err(cleanup_err(AdmitOnceErr::Authority(e), &policy_lease, &inventory_lease)),
        };

        let routine = match grant.map(|grant| Self::check_grant(grant, bot_id)).transpose() {
            Ok(routine) => routine,
            Err(e) => return Err(cleanup_err(AdmitOnceErr::Authority(e), &policy_lease, &inventory_lease)),
        };

        let workspace = match (self.deps.resolve_managed_workspace)(bot_id) {
            Ok(ws) => ws,
            Err(_) => {
                return Err(cleanup_err(
                    AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(
                        BotRuntimeAuthorityFailure::ManagedHomeChanged,
                    )),
                    &policy_lease,
                    &inventory_lease,
                ));
            }
        };

        let snapshot = match runtime_snapshot(&self.deps, bot_id, &chat, routine.as_ref()) {
            Ok(s) => s,
            Err(e) => return Err(cleanup_err(AdmitOnceErr::Authority(e), &policy_lease, &inventory_lease)),
        };

        if inventory_lease.assert_current().is_err() {
            return Err(cleanup_err(
                AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable)),
                &policy_lease,
                &inventory_lease,
            ));
        }

        let cap_admission =
            match self.deps.capability_store.admit(audience_id, bot_id, chat_id, &snapshot, skills_enabled, grant) {
                Ok(a) => a,
                Err(BotRuntimeCapabilityStoreError::Drift(drift)) => {
                    return Err(cleanup_err(
                        AdmitOnceErr::Authority(binding_drift(drift)),
                        &policy_lease,
                        &inventory_lease,
                    ));
                }
                Err(BotRuntimeCapabilityStoreError::Validation(_)) => {
                    return Err(cleanup_err(
                        AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(
                            BotRuntimeAuthorityFailure::CapabilityChanged,
                        )),
                        &policy_lease,
                        &inventory_lease,
                    ));
                }
                Err(BotRuntimeCapabilityStoreError::NoticeRequired) => {
                    let msg = self
                        .deps
                        .notice_required_message
                        .clone()
                        .unwrap_or_else(|| BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE.to_owned());
                    return Err(cleanup_err(
                        AdmitOnceErr::Authority(BotRuntimeAuthorityError::with_message(
                            BotRuntimeAuthorityFailure::AccessUnavailable,
                            msg,
                            true,
                        )),
                        &policy_lease,
                        &inventory_lease,
                    ));
                }
                Err(BotRuntimeCapabilityStoreError::Other(_)) => {
                    return Err(cleanup_err(
                        AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(
                            BotRuntimeAuthorityFailure::AccessUnavailable,
                        )),
                        &policy_lease,
                        &inventory_lease,
                    ));
                }
            };

        policy_lease = Some(cap_admission.lease.clone());
        if inventory_lease.assert_current().is_err() {
            return Err(cleanup_err(
                AdmitOnceErr::Authority(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable)),
                &policy_lease,
                &inventory_lease,
            ));
        }

        let authority = match build_authority(
            audience_id,
            &bot,
            &chat,
            &workspace,
            &cap_admission,
            &snapshot,
            skills_enabled,
            routine.as_ref(),
        ) {
            Ok(a) => a,
            Err(e) => return Err(cleanup_err(AdmitOnceErr::Authority(e), &policy_lease, &inventory_lease)),
        };

        let released = Arc::new(AtomicBool::new(false));
        let pl = cap_admission.lease;
        let il = Arc::new(inventory_lease);
        let combined_signal = BotAbortSignal::any(&[pl.signal(), il.signal().clone()]);

        let rel_flag = released.clone();
        let pl_rel = pl.clone();
        let il_rel = il.clone();
        let release_fn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if rel_flag.swap(true, Ordering::SeqCst) {
                return;
            }
            pl_rel.release();
            il_rel.release();
        });

        let deps_c = self.deps.clone();
        let auth_c = authority.clone();
        let ws_c = workspace;
        let rel_c = released;
        let release_cb = release_fn.clone();
        let bot_id_s = bot_id.to_owned();
        let chat_id_s = chat_id.to_owned();
        let grant_c = grant.cloned();
        let revalidate_fn: Arc<dyn Fn() -> Result<(), BotRuntimeAuthorityError> + Send + Sync> = Arc::new(move || {
            let run = || -> Result<(), BotRuntimeAuthorityError> {
                if rel_c.load(Ordering::SeqCst) {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                if pl.assert_current().is_err() || il.assert_current().is_err() {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                let (cur_bot, cur_chat) = resolve_identities(&deps_c, &bot_id_s, &chat_id_s)?;
                let same = match &routine {
                    // The chat keeps its own model; a grant only requires that it did not move.
                    Some(routine) => {
                        routine.assert_current().map_err(|_| capability_changed())?;
                        cur_bot.id == bot.id
                            && cur_chat.id == chat.id
                            && cur_chat.bot_id.as_deref() == Some(bot.id.as_str())
                            && cur_chat.provider_id == chat.provider_id
                            && cur_chat.model == chat.model
                    }
                    None => same_identity(&cur_bot, &cur_chat, &auth_c),
                };
                if !same {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                let bot_pol = deps_c
                    .capability_store
                    .get_bot_policy(&bot_id_s)
                    .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged))?;
                let chat_pol = deps_c
                    .capability_store
                    .get_chat_policy(&chat_id_s)
                    .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged))?;
                if !same_policy(&bot_pol, &chat_pol, &auth_c) {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                (deps_c.revalidate_managed_workspace)(&ws_c)
                    .map_err(|_| BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ManagedHomeChanged))?;
                let cur_snap = runtime_snapshot(&deps_c, &bot_id_s, &cur_chat, routine.as_ref())?;
                if cur_snap.catalog.revision != auth_c.catalog_revision {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                if let Err(err) = deps_c.capability_store.assert_authority_bindings_current(
                    &bot_id_s,
                    &chat_id_s,
                    &cur_snap,
                    skills_enabled,
                    grant_c.as_ref(),
                ) {
                    return Err(match err {
                        BotRuntimeCapabilityStoreError::Drift(drift) => binding_drift(drift),
                        _ => BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged),
                    });
                }
                if pl.assert_current().is_err() || il.assert_current().is_err() {
                    return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged));
                }
                Ok(())
            };
            let res = run();
            if res.is_err() {
                release_cb();
            }
            res
        });

        Ok(BotRuntimeAuthorityAdmission { authority, signal: combined_signal, revalidate_fn, release_fn })
    }

    /// A grant must be host-issued, belong to this Bot, and still be current.
    fn check_grant(
        grant: &BotRoutineModelGrant,
        bot_id: &str,
    ) -> Result<BotRoutineModelGrantProof, BotRuntimeAuthorityError> {
        let unavailable = || BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable);
        let routine = inspect_bot_routine_model_grant(grant).map_err(|_| unavailable())?;
        if routine.claim.bot_id != bot_id {
            return Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::ProviderMismatch));
        }
        routine.assert_current().map_err(|_| unavailable())?;
        Ok(routine)
    }
}

enum AdmitOnceErr {
    InventoryFenced,
    Authority(BotRuntimeAuthorityError),
}

/// Convenience constructor (`createBotRuntimeAuthorityResolver`).
pub fn create_bot_runtime_authority_resolver(deps: BotRuntimeAuthorityDependencies) -> BotRuntimeAuthorityResolver {
    BotRuntimeAuthorityResolver::new(deps)
}
