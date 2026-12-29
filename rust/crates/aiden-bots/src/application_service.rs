//! Bot application service: lifecycle coordination, crash recovery, folder grants,
//! access saves, canonical chat management, and analytics (`main/services/bot-application-service.ts`).

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::capability::bindings::{
    BindBotProviderModelInput, BoundBotCustomSelection, BoundBotProviderModel, bind_bot_provider_model,
};
use crate::capability::catalog_core::BotCapabilityCatalogSnapshot;
use crate::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotAccessView, BotCapabilityCatalog, BotChatAccessView, BotCustomSelection,
    BotFileScopeKind, BotNoticeStatus, CapabilityError,
};
use crate::capability::store::{
    BotCapabilityAdmitInput, BotCapabilityStore, StoreCreateBotPolicyInput, StoreCreateChatPolicyInput,
    StoreUpdateBotPolicyInput, StoreUpdateChatPolicyInput,
};
use crate::capability::store_core::{
    AssertAuthorityBindingsCurrentInput, MigrateLegacyBotsInput, StoredBotModelAuthority,
};
use crate::folder_grant_journal::{BotFolderGrantInput, BotFolderGrantJournal, BotFolderGrantRecord, FolderIdentity};
use crate::lifecycle_journal::{
    BotLifecycleBeginInput, BotLifecycleKind, BotLifecycleLookup, BotLifecycleOperation, BotLifecycleStage,
    BotLifecycleSubject,
};
use crate::managed_workspace::{
    BotManagedWorkspaceHandle, BotManagedWorkspaceReservation, BotManagedWorkspaceResolution,
};
use crate::mutation_gate::BotMutationGate;
use crate::plans::domain::{
    ApprovedRoot, BotAccessAlways, BotAccessResolution, BotAccessTargetDeps, bot_access_root_inventory_revision,
    resolve_bot_access_target,
};
use crate::plans::model::without_bot_handoff_controls;
use crate::types::{BotCreateInput, BotDefinition, BotUpdateInput};

mod access_update;
mod vision_model;
use vision_model::resolve_vision_model_binding;
pub use vision_model::vision_model_choice;

/// Drift refusal message for folder grants (`BOT_FOLDER_GRANT_DRIFT_MESSAGE`).
pub const BOT_FOLDER_GRANT_DRIFT_MESSAGE: &str =
    "Some of this Bot's access changed since you last saved it. Review it in the Bot's settings first.";

/// Bounded retries when runtime inventory leases invalidate mid-save.
const INVENTORY_SAVE_ATTEMPTS: usize = 3;

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = (getrandom::fill(&mut b)).ok();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn sha256_base64url(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(h.finalize())
}

/// Mint a fresh Bot ID (`newBotId`).
pub fn new_bot_id() -> String {
    format!("bot:{}", random_uuid_v4())
}

/// A folder's place as the person reads it: no bidi or control characters, single spaces.
pub fn sanitize_folder_display(place: &str) -> String {
    without_bot_handoff_controls(place).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bucket Bot count for analytics (`countBucket`).
pub fn analytics_count_bucket(count: usize) -> String {
    match count {
        0 => "0".into(),
        1 => "1".into(),
        2..=5 => "2-5".into(),
        6..=10 => "6-10".into(),
        _ => "11+".into(),
    }
}

/// Application-layer error variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotApplicationError {
    /// `BotApplicationUnavailableError("missing")`.
    MissingBot,
    /// `BotHistoricalChatReadOnlyError`.
    HistoricalChatReadOnly,
    /// `BotPersistentChatDeletionError`.
    PersistentChatDeletion,
    /// `BotCapabilityUnavailableError`.
    CapabilityUnavailable(String),
    /// `BotAccessRequestStaleError`.
    AccessRequestStale(String),
    /// `BotFolderGrantReplayStaleError`.
    FolderGrantReplayStale(String),
    /// `BotRuntimeInventoryLeaseInvalidError`.
    InventoryLeaseInvalid(String),
    /// `BotIdentityRevisionConflictError` / `BotCapabilityRevisionConflictError`.
    RevisionConflict {
        /// The current revision string reported by the underlying store.
        current_revision: String,
    },
    /// Generic error.
    Other(String),
}

impl BotApplicationError {
    /// Returns the current revision if this error is a revision conflict.
    pub fn current_revision(&self) -> Option<&str> {
        match self {
            Self::RevisionConflict { current_revision } => Some(current_revision.as_str()),
            _ => None,
        }
    }
}

impl std::fmt::Display for BotApplicationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBot => write!(f, "This Bot is no longer available."),
            Self::HistoricalChatReadOnly => write!(f, "Historical Bot chats are read-only."),
            Self::PersistentChatDeletion => {
                write!(f, "A Bot's persistent chat cannot be deleted independently. Delete the Bot instead.")
            }
            Self::RevisionConflict { .. } => {
                write!(f, "This Bot changed on another surface. Refresh it and try again.")
            }
            Self::CapabilityUnavailable(m)
            | Self::AccessRequestStale(m)
            | Self::FolderGrantReplayStale(m)
            | Self::InventoryLeaseInvalid(m)
            | Self::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for BotApplicationError {}

impl From<String> for BotApplicationError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

impl From<&str> for BotApplicationError {
    fn from(s: &str) -> Self {
        Self::Other(s.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Data models shared across application service ports
// ---------------------------------------------------------------------------

/// Minimal message record on an application chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppChatMessage {
    /// Message ID.
    pub id: String,
    /// Role (`"user" | "assistant"`).
    pub role: String,
    /// Text content.
    pub content: String,
    /// Timestamp (ms).
    pub created_at: i64,
}

/// Chat record seen by `BotApplicationService`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppChat {
    /// Chat UUID.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Workspace ID.
    pub workspace_id: Option<String>,
    /// Owning Bot ID.
    pub bot_id: Option<String>,
    /// Provider ID mirror.
    pub provider_id: Option<String>,
    /// Model ID mirror.
    pub model: Option<String>,
    /// Created timestamp (ms).
    pub created_at: i64,
    /// Updated timestamp (ms).
    pub updated_at: i64,
    /// Visible messages.
    pub messages: Vec<AppChatMessage>,
}

/// Select the canonical Bot chat (newest `updated_at`, tie-break `created_at`, then `id`).
pub fn select_canonical_bot_chat(chats: &[AppChat]) -> Option<AppChat> {
    chats
        .iter()
        .max_by(|a, b| {
            a.updated_at.cmp(&b.updated_at).then_with(|| a.created_at.cmp(&b.created_at)).then_with(|| a.id.cmp(&b.id))
        })
        .cloned()
}

/// Retained provider reference `(sourceProviderId, sourceModelId)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRetainedProvider {
    /// Source provider ID.
    pub source_provider_id: String,
    /// Source model ID.
    pub source_model_id: String,
}

/// Bot access view returned by capability store (`BotAccessView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBotAccessView {
    /// Bot ID.
    pub bot_id: String,
    /// `"full" | "custom"`.
    pub access_mode: String,
    /// Policy revision.
    pub revision: String,
    /// Policy epoch.
    pub policy_epoch: String,
    /// Summary string.
    pub summary: String,
    /// Custom selection when `access_mode == "custom"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
}

/// Chat access view (`BotChatAccessView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppChatAccessView {
    /// Bot ID.
    pub bot_id: String,
    /// Chat ID.
    pub chat_id: String,
    /// `"inherit" | "custom"`.
    pub mode: String,
    /// Revision.
    pub revision: String,
    /// Bot policy revision.
    pub bot_policy_revision: String,
    /// Summary.
    pub summary: String,
    /// Optional custom selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
}

/// Bot access update command (`BotAccessUpdate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBotAccessUpdate {
    /// `"full" | "custom"`.
    pub access_mode: String,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Foreground confirmation for Full Access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_foreground: Option<bool>,
    /// Full Access web search toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_enabled: Option<bool>,
    /// Full Access provider ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Full Access model ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Custom selection when `access_mode == "custom"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
    /// The companion vision model `(provider_id, model_id)`: `None` keeps the saved one, `Some(None)`
    /// takes it away.
    #[serde(skip)]
    pub vision_model: Option<Option<(String, String)>>,
}

/// Chat access update command (`BotChatAccessUpdate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppChatAccessUpdate {
    /// `"inherit" | "custom"`.
    pub mode: String,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Expected Bot policy revision.
    pub expected_bot_policy_revision: String,
    /// Optional custom selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
}

/// Stored model authority (`{ selection, binding }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppModelAuthority {
    /// Opaque `(providerId, modelId)`.
    pub selection_provider_id: String,
    /// Opaque model ID.
    pub selection_model_id: String,
    /// Source provider ID.
    pub source_provider_id: String,
    /// Source model ID.
    pub source_model_id: String,
}

/// Bound file scope in a Bot binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBoundFileScope {
    /// Source root ID.
    pub source_id: String,
    /// Opaque option ID.
    pub option_id: String,
    /// Kind (`"bot_home" | "full_mac" | "approved_location"`).
    pub kind: String,
}

/// Bound connection in a Bot binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBoundConnection {
    /// Source server ID.
    pub source_id: String,
    /// Opaque option ID.
    pub option_id: String,
}

/// Private Bot binding projection (`BoundBotCustomSelection` subset).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBotBinding {
    /// Always 1.
    pub version: u8,
    /// Source provider ID.
    pub source_provider_id: String,
    /// Source model ID.
    pub source_model_id: String,
    /// Bound file scopes.
    #[serde(default)]
    pub file_scopes: Vec<AppBoundFileScope>,
    /// Bound connections.
    #[serde(default)]
    pub connections: Vec<AppBoundConnection>,
    /// The rest of the private binding: carried for the catalog, never read or projected here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Value>,
}

impl AppBotBinding {
    /// Build an `AppBotBinding` from a full `BoundBotCustomSelection`, preserving exact facts in `extra`.
    pub fn from_bound(bound: &BoundBotCustomSelection) -> Result<Self, BotApplicationError> {
        let extra = serde_json::to_value(bound).map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(Self {
            version: bound.version as u8,
            source_provider_id: bound.provider.source_provider_id.clone(),
            source_model_id: bound.provider.source_model_id.clone(),
            file_scopes: bound
                .file_scopes
                .iter()
                .map(|s| AppBoundFileScope {
                    source_id: s.source_id.clone(),
                    option_id: s.option.id.clone(),
                    kind: s.option.kind.as_str().to_owned(),
                })
                .collect(),
            connections: bound
                .connections
                .iter()
                .map(|c| AppBoundConnection { source_id: c.source_id.clone(), option_id: c.option.id.clone() })
                .collect(),
            extra: Some(extra),
        })
    }

    /// Recover the full `BoundBotCustomSelection` carried in `extra`, if present.
    pub fn to_bound(&self) -> Result<Option<BoundBotCustomSelection>, BotApplicationError> {
        let Some(extra) = &self.extra else {
            return Ok(None);
        };
        serde_json::from_value(extra.clone())
            .map(Some)
            .map_err(|e| BotApplicationError::Other(format!("invalid bound custom selection: {e}")))
    }
}

/// Catalog snapshot projection used by `BotApplicationService`.
#[derive(Debug, Clone)]
pub struct AppCatalogSnapshot {
    /// Safe public catalog.
    pub catalog: BotCapabilityCatalog,
    /// Resource mappings `(option_id, source_id, models: [(opt_id, src_id, avail)])`.
    pub providers: Vec<(String, String, Vec<(String, String, bool)>)>,
    /// File scope resources `(source_id, option_id, kind, available)`.
    pub file_scopes: Vec<(String, String, String, bool)>,
    /// Connection resources `(source_id, option_id, available)`.
    pub connections: Vec<(String, String, bool)>,
    /// Other capability resources `(option_id, kind)`.
    pub other_capabilities: Vec<(String, String)>,
    /// Optional full capability catalog snapshot for real `BotCapabilityStore` bindings.
    pub full_snapshot: Option<BotCapabilityCatalogSnapshot>,
}

impl AppCatalogSnapshot {
    /// Project a real `BotCapabilityCatalogSnapshot` into `AppCatalogSnapshot`, retaining the full snapshot.
    pub fn from_capability_snapshot(snapshot: BotCapabilityCatalogSnapshot) -> Self {
        let providers = snapshot
            .resources
            .providers
            .iter()
            .map(|p| {
                let models =
                    p.models.iter().map(|m| (m.option.id.clone(), m.source_id.clone(), m.option.available)).collect();
                (p.option.id.clone(), p.source_id.clone(), models)
            })
            .collect();
        let file_scopes = snapshot
            .resources
            .file_scopes
            .iter()
            .map(|f| (f.source_id.clone(), f.option.id.clone(), f.option.kind.as_str().to_owned(), f.option.available))
            .collect();
        let connections = snapshot
            .resources
            .connections
            .iter()
            .map(|c| (c.source_id.clone(), c.option.id.clone(), c.option.available))
            .collect();
        let other_capabilities =
            snapshot.resources.other_capabilities.iter().map(|o| (o.option.id.clone(), o.kind.clone())).collect();
        Self {
            catalog: snapshot.catalog.clone(),
            providers,
            file_scopes,
            connections,
            other_capabilities,
            full_snapshot: Some(snapshot),
        }
    }
}

/// Inventory audit result (`auditBotInventory`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInventoryAudit {
    /// All known Bot IDs have policy.
    pub complete: bool,
    /// Bot IDs missing policy.
    pub missing_bot_ids: Vec<String>,
    /// Policies without a Bot identity.
    pub orphaned_bot_ids: Vec<String>,
}

// ---------------------------------------------------------------------------
// Approved folders & folder grant journal
// ---------------------------------------------------------------------------

/// Approved folder root record (`AidenRemoteApprovedRoot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedFolderRoot {
    /// Root ID.
    pub id: String,
    /// Canonical folder path.
    pub folder_path: String,
    /// Display label.
    pub label: String,
    /// Device ID.
    pub device: String,
    /// Inode ID.
    pub inode: String,
    /// Created timestamp (ms).
    pub created_at: i64,
    /// Bot-only root marker.
    pub bots_only: bool,
    /// Optional owning operation ID.
    pub operation_id: Option<String>,
}

impl ApprovedFolderRoot {
    fn access_root(&self) -> ApprovedRoot {
        ApprovedRoot {
            id: self.id.clone(),
            folder_path: self.folder_path.clone(),
            device: Some(self.device.clone()),
            inode: Some(self.inode.clone()),
        }
    }
}

/// Historical D approval receipt (`BotFolderApprovalReceipt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotFolderApprovalReceipt {
    /// Bot ID.
    pub bot_id: String,
    /// Decision ID (= operation ID).
    pub decision_id: String,
    /// Folder path.
    pub path: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Offered flag.
    pub offered: bool,
    /// Decision timestamp (ms).
    pub decided_at: i64,
    /// Always `"always"`.
    pub answer: String,
    /// Always `"person"`.
    pub source: String,
}

/// Allowed-list folder entry (`BotAllowedEntry` with `kind: "folder"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAllowedFolderEntry {
    /// Always `"folder"`.
    pub kind: String,
    /// `folder_<rootId>`.
    pub id: String,
    /// Bot ID.
    pub bot_id: String,
    /// Sanitized display string (`Folder · ~/...`).
    pub what: String,
    /// ISO-8601 created timestamp.
    pub created_at: String,
}

/// Compute next file scope IDs when toggling a scope (`nextBotFileScopeIds`).
pub fn next_bot_file_scope_ids(
    current: &[String],
    catalog_scopes: &[crate::capability::shared::BotFileScopeOption],
    target_id: &str,
    enabled: bool,
) -> Vec<String> {
    let full_ids: HashSet<&str> =
        catalog_scopes.iter().filter(|s| s.kind == BotFileScopeKind::FullMac).map(|s| s.id.as_str()).collect();
    let mut next: Vec<String> = current.iter().filter(|id| id.as_str() != target_id).cloned().collect();
    if enabled {
        if full_ids.contains(target_id) {
            next = vec![target_id.to_owned()];
        } else {
            next.retain(|id| !full_ids.contains(id.as_str()));
            next.push(target_id.to_owned());
        }
    }
    next
}

// ---------------------------------------------------------------------------
// Port traits for BotApplicationService
// ---------------------------------------------------------------------------

/// Bot identity store port.
pub trait AppBotStorePort: Send + Sync {
    /// List active Bots.
    fn list(&self) -> Result<Vec<BotDefinition>, BotApplicationError>;
    /// Get active Bot by ID.
    fn get(&self, id: &str) -> Result<Option<BotDefinition>, BotApplicationError>;
    /// Create a Bot with explicit ID.
    fn create_with_id(&self, id: &str, input: &BotCreateInput) -> Result<BotDefinition, BotApplicationError>;
    /// Update a Bot.
    fn update(&self, input: &BotUpdateInput) -> Result<BotDefinition, BotApplicationError>;
    /// Delete a Bot record.
    fn delete(&self, id: &str) -> Result<bool, BotApplicationError>;
    /// All stored Bot IDs (including legacy archived).
    fn stored_ids(&self) -> Result<Vec<String>, BotApplicationError>;
    /// Legacy archived Bot IDs.
    fn legacy_archived_ids(&self) -> Result<Vec<String>, BotApplicationError>;
}

/// Chat store port.
pub trait AppChatStorePort: Send + Sync {
    /// List all chats.
    fn list(&self) -> Result<Vec<AppChat>, BotApplicationError>;
    /// Get chat by ID.
    fn get(&self, id: &str) -> Result<Option<AppChat>, BotApplicationError>;
    /// Create a chat.
    #[allow(clippy::too_many_arguments)]
    fn create(
        &self,
        id: &str,
        title: &str,
        workspace_id: &str,
        bot_id: &str,
        provider_id: &str,
        model: &str,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChat, BotApplicationError>;
    /// Remove a chat.
    fn remove(
        &self,
        id: &str,
        assert_current: &dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>,
    ) -> Result<(), BotApplicationError>;
    /// Clear messages in a chat.
    fn clear_messages(
        &self,
        id: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<bool, BotApplicationError>;
    /// List chats by Bot ID.
    fn list_by_bot(&self, bot_id: &str) -> Result<Vec<AppChat>, BotApplicationError>;
    /// Mirror Bot model onto a chat.
    fn set_bot_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<AppChat, BotApplicationError>;
}

/// Capability store port.
pub trait AppCapabilityStorePort: Send + Sync {
    /// Initialize capability storage.
    fn initialize(&self) -> Result<(), BotApplicationError>;
    /// Read notice status.
    fn notice_status(&self, audience_id: &str) -> Result<BotNoticeStatus, BotApplicationError>;
    /// Acknowledge notice.
    fn acknowledge_notice(&self, audience_id: &str, decision: &str) -> Result<BotNoticeStatus, BotApplicationError>;
    /// Revoke notice audience.
    fn revoke_notice_audience(&self, audience_id: &str) -> Result<bool, BotApplicationError>;
    /// Audit inventory.
    fn audit_bot_inventory(&self, bot_ids: &[String]) -> Result<AppInventoryAudit, BotApplicationError>;
    /// Migrate legacy Bots to explicit Full.
    fn migrate_legacy_bots_to_full(
        &self,
        bot_ids: &[String],
        chats: &[(String, String)],
        catalog_revision: &str,
    ) -> Result<(), BotApplicationError>;
    /// Get Bot policy.
    fn get_bot_policy(&self, bot_id: &str) -> Result<AppBotAccessView, BotApplicationError>;
    /// Get Bot web search enabled flag.
    fn get_bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, BotApplicationError>;
    /// Assert Bot authority matches identity.
    fn assert_bot_authority_matches_identity(&self, bot_id: &str, archived: bool) -> Result<(), BotApplicationError>;
    /// Delete Bot authority.
    fn delete_bot_authority(&self, bot_id: &str) -> Result<bool, BotApplicationError>;
    /// Get Bot custom binding.
    fn get_bot_binding(&self, bot_id: &str) -> Result<Option<AppBotBinding>, BotApplicationError>;
    /// Get Bot model authority.
    fn get_bot_model_authority(&self, bot_id: &str) -> Result<Option<AppModelAuthority>, BotApplicationError>;
    /// Optional companion vision model authority.
    fn get_bot_vision_model_authority(&self, _bot_id: &str) -> Result<Option<AppModelAuthority>, BotApplicationError> {
        Ok(None)
    }
    /// Assert authority bindings current.
    fn assert_authority_bindings_current(
        &self,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<(), BotApplicationError>;
    /// Admit a Bot (and optional chat) and return a release callback.
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: Option<&str>,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<Box<dyn FnOnce()>, BotApplicationError>;
    /// Create Bot policy.
    fn create_bot_policy(
        &self,
        bot_id: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError>;
    /// Create Bot policy (snapshot-aware variant for real `BotCapabilityStore` bindings).
    #[allow(clippy::too_many_arguments)]
    fn create_bot_policy_with_snapshot(
        &self,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        self.create_bot_policy(bot_id, &snapshot.catalog, access, binding, model_binding, assert_current)
    }
    /// Update Bot policy.
    #[allow(clippy::too_many_arguments)]
    fn update_bot_policy(
        &self,
        bot_id: &str,
        expected_revision: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        canonical_chat_id: Option<&str>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError>;
    /// Update Bot policy (snapshot-aware variant for real `BotCapabilityStore` bindings).
    #[allow(clippy::too_many_arguments)]
    fn update_bot_policy_with_snapshot(
        &self,
        bot_id: &str,
        expected_revision: &str,
        snapshot: &AppCatalogSnapshot,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        canonical_chat_id: Option<&str>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        self.update_bot_policy(
            bot_id,
            expected_revision,
            &snapshot.catalog,
            access,
            binding,
            model_binding,
            canonical_chat_id,
            assert_current,
        )
    }
    /// Get chat policy.
    fn get_chat_policy(&self, chat_id: &str) -> Result<AppChatAccessView, BotApplicationError>;
    /// Create chat policy.
    fn create_chat_policy(
        &self,
        chat_id: &str,
        bot_id: &str,
        expected_bot_policy_revision: &str,
        catalog: &BotCapabilityCatalog,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError>;
    /// Update chat policy.
    fn update_chat_policy(
        &self,
        chat_id: &str,
        expected_revision: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppChatAccessUpdate,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError>;
    /// Copy chat policy.
    fn copy_chat_policy(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        bot_id: &str,
    ) -> Result<AppChatAccessView, BotApplicationError>;
    /// Delete chat policy.
    fn delete_chat_policy(&self, chat_id: &str, bot_id: &str) -> Result<bool, BotApplicationError>;
    /// Rollback uncommitted Bot policy.
    fn rollback_uncommitted_bot_policy(&self, bot_id: &str) -> Result<bool, BotApplicationError>;
    /// Fence live Bot authority.
    fn invalidate_bot_authority(&self, bot_id: &str);
    /// Fence live chat authority.
    fn invalidate_chat_authority(&self, bot_id: &str, chat_id: &str);
}

/// Catalog port.
pub trait AppCatalogPort: Send + Sync {
    /// Audience-scoped catalog snapshot.
    fn snapshot(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError>;
    /// Runtime catalog snapshot.
    fn snapshot_for_runtime(
        &self,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError>;
    /// Bind a custom selection against `snapshot`.
    fn bind_custom(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError>;
    /// [`Self::bind_custom`] for a Bot that has `saved`: skills it was given stay given while skills
    /// are switched off for the whole app (`retainedBindings` in `saveBotAccess`).
    fn bind_custom_over(
        &self,
        _saved: Option<&AppBotBinding>,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        self.bind_custom(audience_id, bot_id, selection, catalog_revision, snapshot)
    }
    /// Reconcile a saved binding against `snapshot` (`"ready" | "drifted"`).
    fn reconcile(
        &self,
        binding: &AppBotBinding,
        audience_id: &str,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError>;
}

/// Managed workspace port.
pub trait AppManagedWorkspacePort: Send + Sync {
    /// Reserve a workspace ID for `bot_id`.
    fn reserve(&self, bot_id: &str) -> BotManagedWorkspaceReservation;
    /// Provision home.
    fn provision(
        &self,
        bot_id: &str,
        reservation: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError>;
    /// Reconcile provision during recovery.
    fn reconcile_provision(
        &self,
        reservation: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError>;
    /// Resolve active Bot's home.
    fn resolve(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, BotApplicationError>;
    /// List all bindings.
    fn list_bindings(&self) -> Result<Vec<BotManagedWorkspaceHandle>, BotApplicationError>;
    /// Audit managed homes.
    fn audit(&self) -> Result<(), BotApplicationError>;
    /// Rollback uncommitted provision.
    fn rollback_provision(&self, reservation: &BotManagedWorkspaceReservation) -> Result<(), BotApplicationError>;
    /// Delete home for `bot_id`.
    fn delete_home(&self, bot_id: &str) -> Result<bool, BotApplicationError>;
}

/// Lifecycle journal port.
pub trait AppLifecycleJournalPort: Send + Sync {
    /// Begin a lifecycle operation.
    fn begin(&self, input: BotLifecycleBeginInput) -> Result<BotLifecycleLookup, BotApplicationError>;
    /// Advance checkpoint.
    fn checkpoint(
        &self,
        operation_id: &str,
        expected: BotLifecycleStage,
        next: BotLifecycleStage,
    ) -> Result<BotLifecycleOperation, BotApplicationError>;
    /// Complete operation.
    fn complete(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError>;
    /// Rollback operation.
    fn rollback(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError>;
    /// List pending operations.
    fn list_pending(&self) -> Result<Vec<BotLifecycleOperation>, BotApplicationError>;
}

/// Migration seal port.
pub trait AppMigrationSealPort: Send + Sync {
    /// Whether initial migration was sealed.
    fn is_sealed(&self) -> Result<bool, BotApplicationError>;
    /// Seal migration.
    fn seal(&self) -> Result<(), BotApplicationError>;
}

/// Inventory lease handle.
pub struct AppInventoryLease {
    /// Assert lease is still current.
    pub assert_current: Box<dyn Fn() -> Result<(), BotApplicationError> + Send + Sync>,
    /// Release lease.
    pub release: Box<dyn FnOnce() + Send>,
}

/// Inventory lease registry port.
pub trait AppInventoryLeasePort: Send + Sync {
    /// Acquire a lease.
    fn acquire(&self) -> AppInventoryLease;
}

/// Approved folders port.
pub trait AppApprovedFoldersPort: Send + Sync {
    /// List approved roots.
    fn list(&self) -> Result<Vec<ApprovedFolderRoot>, BotApplicationError>;
    /// Add a Bot-only local folder root.
    fn add(
        &self,
        folder_path: &str,
        operation_id: &str,
        root_id: &str,
        expected_identity: &FolderIdentity,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<ApprovedFolderRoot, BotApplicationError>;
    /// Remove an operation-owned Bot-only root.
    fn remove_owned(&self, root_id: &str, operation_id: &str) -> Result<bool, BotApplicationError>;
    /// Home directory for `~/...` display formatting.
    fn home_directory(&self) -> PathBuf;
    /// Private roots forbidden for folder grants.
    fn private_roots(&self) -> Vec<PathBuf>;
    /// Folder grant journal.
    fn journal(&self) -> Arc<dyn BotFolderGrantJournal>;
}

/// Legacy transcript wipe port.
pub trait AppLegacyTranscriptWipePort: Send + Sync {
    /// Whether already completed.
    fn is_done(&self) -> Result<bool, BotApplicationError>;
    /// Mark done.
    fn mark_done(&self) -> Result<(), BotApplicationError>;
    /// Clear a chat's private Pi JSONL journal.
    fn clear_chat_journal(&self, chat_id: &str) -> Result<(), BotApplicationError>;
}

/// Analytics event emitted on Bot creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppBotCreatedEvent {
    /// Preset ID (or `"custom"`).
    pub preset_id: String,
    /// Bucketed Bot count.
    pub bot_count: String,
    /// Optional creation source (`"new" | "template" | "onboarding"`).
    pub source: Option<String>,
}

/// Create Bot input (`CreateBotApplicationInput`).
#[derive(Debug, Clone)]
pub struct CreateBotApplicationInput {
    /// Audience ID.
    pub audience_id: String,
    /// Optional pre-minted Bot ID.
    pub bot_id: Option<String>,
    /// Bot identity fields.
    pub bot: BotCreateInput,
    /// Optional preset ID for analytics.
    pub preset_id: Option<String>,
    /// Optional source for analytics.
    pub source: Option<String>,
    /// Optional access update (defaults to Full Access).
    pub access: Option<AppBotAccessUpdate>,
    /// Whether the surface disclosed Web Search for Full Access.
    pub grant_full_web_search: bool,
}

/// Update Bot access input (`UpdateBotAccessInput`).
#[derive(Debug, Clone)]
pub struct UpdateBotAccessInput {
    /// Audience ID.
    pub audience_id: String,
    /// Bot ID.
    pub bot_id: String,
    /// Expected policy revision.
    pub expected_revision: String,
    /// Desired access update.
    pub access: AppBotAccessUpdate,
    /// Refuse if saved binding drifted (optional custom message).
    pub refuse_drifted_grants: Option<String>,
    /// Never add Web Search when converting Full -> Custom if Full didn't grant it.
    pub no_wider_than_full: bool,
}

/// Create chat input (`CreateBotChatApplicationInput`).
#[derive(Clone)]
pub struct CreateBotChatInput {
    /// Audience ID.
    pub audience_id: String,
    /// Bot ID.
    pub bot_id: String,
    /// Optional provider ID check.
    pub provider_id: Option<String>,
    /// Optional model ID check.
    pub model: Option<String>,
    /// Optional fixed chat ID.
    pub chat_id: Option<String>,
    /// Optional owner lease check.
    pub assert_current: Option<Arc<dyn Fn() -> Result<(), BotApplicationError> + Send + Sync>>,
}

/// Dependencies for `BotApplicationService`.
pub struct BotApplicationDeps {
    /// Bot store.
    pub bot_store: Arc<dyn AppBotStorePort>,
    /// Chat store.
    pub chat_store: Arc<dyn AppChatStorePort>,
    /// Capability store.
    pub capability_store: Arc<dyn AppCapabilityStorePort>,
    /// Catalog service.
    pub catalog: Arc<dyn AppCatalogPort>,
    /// Managed workspace service.
    pub managed_workspace: Arc<dyn AppManagedWorkspacePort>,
    /// Lifecycle journal.
    pub lifecycle_journal: Arc<dyn AppLifecycleJournalPort>,
    /// Migration seal.
    pub migration_seal: Arc<dyn AppMigrationSealPort>,
    /// Per-Bot mutation gate.
    pub mutation_gate: BotMutationGate,
    /// Optional runtime inventory lease port.
    pub inventory_leases: Option<Arc<dyn AppInventoryLeasePort>>,
    /// Optional approved folders port.
    pub approved_folders: Option<Arc<dyn AppApprovedFoldersPort>>,
    /// Optional model thinking levels resolver.
    pub model_thinking_levels: Option<Arc<dyn Fn(&str, &str) -> Result<Vec<String>, String> + Send + Sync>>,
    /// Optional chat deletion with runtime effects.
    pub delete_chat_with_effects: Option<
        Arc<
            dyn Fn(
                    &str,
                    &dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>,
                ) -> Result<(), BotApplicationError>
                + Send
                + Sync,
        >,
    >,
    /// Optional Bot photo deletion.
    pub delete_bot_photo: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
    /// Optional approval rules cleanup.
    pub forget_bot_approval_rules: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
    /// Optional browser profile cleanup.
    pub delete_bot_browser_profile: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
    /// Optional legacy transcript wipe.
    pub legacy_transcript_wipe: Option<Arc<dyn AppLegacyTranscriptWipePort>>,
    /// Known shipped preset IDs (for analytics sanitization).
    pub known_preset_ids: HashSet<String>,
    /// Capture current analytics reporter closure (bound at action time, never replaced later).
    pub capture_analytics_reporter:
        Option<Arc<dyn Fn() -> Arc<dyn Fn(AppBotCreatedEvent) + Send + Sync> + Send + Sync>>,
    /// Optional custom Bot ID minter.
    pub mint_bot_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional custom chat ID minter.
    pub mint_chat_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional custom operation ID minter.
    pub mint_operation_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
}

struct ServiceState {
    initialized: bool,
    recovery_failure: Option<String>,
    next_listener_id: usize,
    access_listeners: HashMap<usize, Arc<dyn Fn(&str) + Send + Sync>>,
}

/// Bot application service (`createBotApplicationService`).
#[derive(Clone)]
pub struct BotApplicationService {
    deps: Arc<BotApplicationDeps>,
    st: Arc<Mutex<ServiceState>>,
    init_lock: Arc<Mutex<()>>,
    folder_inventory_lock: Arc<Mutex<()>>,
    op_counter: Arc<AtomicUsize>,
}

impl BotApplicationService {
    /// Construct a new Bot application service.
    pub fn new(deps: BotApplicationDeps) -> Self {
        Self {
            deps: Arc::new(deps),
            st: Arc::new(Mutex::new(ServiceState {
                initialized: false,
                recovery_failure: None,
                next_listener_id: 0,
                access_listeners: HashMap::new(),
            })),
            init_lock: Arc::new(Mutex::new(())),
            folder_inventory_lock: Arc::new(Mutex::new(())),
            op_counter: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn mint_bot_id(&self) -> String {
        match &self.deps.mint_bot_id {
            Some(f) => f(),
            None => new_bot_id(),
        }
    }

    fn mint_chat_id(&self) -> String {
        match &self.deps.mint_chat_id {
            Some(f) => f(),
            None => aiden_subagents::new_ids::new_safe_uuid(&aiden_core::RandomIds),
        }
    }

    fn mint_operation_id(&self) -> String {
        match &self.deps.mint_operation_id {
            Some(f) => f(),
            None => {
                let _ = self.op_counter.fetch_add(1, Ordering::SeqCst);
                random_uuid_v4()
            }
        }
    }

    fn stages_for(kind: BotLifecycleKind) -> &'static [BotLifecycleStage] {
        match kind {
            BotLifecycleKind::CreateBot => &[
                BotLifecycleStage::Prepared,
                BotLifecycleStage::WorkspaceProvisioned,
                BotLifecycleStage::PolicyCommitted,
                BotLifecycleStage::IdentityCommitted,
            ],
            BotLifecycleKind::CreateChat | BotLifecycleKind::CopyChat | BotLifecycleKind::UpdateModel => {
                &[BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted, BotLifecycleStage::ChatCommitted]
            }
            BotLifecycleKind::DeleteChat => &[
                BotLifecycleStage::Prepared,
                BotLifecycleStage::AuthorityFenced,
                BotLifecycleStage::ChatDeleted,
                BotLifecycleStage::PolicyRemoved,
            ],
            BotLifecycleKind::DeleteBot => &[BotLifecycleStage::Prepared, BotLifecycleStage::IdentityDeleted],
            BotLifecycleKind::ArchiveBot => &[
                BotLifecycleStage::Prepared,
                BotLifecycleStage::AuthorityArchived,
                BotLifecycleStage::IdentityArchived,
            ],
            BotLifecycleKind::RestoreBot => &[
                BotLifecycleStage::Prepared,
                BotLifecycleStage::IdentityRestored,
                BotLifecycleStage::AuthorityRestored,
            ],
        }
    }

    fn advance(
        &self,
        mut op: BotLifecycleOperation,
        target: BotLifecycleStage,
    ) -> Result<BotLifecycleOperation, BotApplicationError> {
        let stages = Self::stages_for(op.kind);
        let Some(mut idx) = stages.iter().position(|&s| s == op.stage) else {
            return Err("Bot lifecycle journal contains an invalid checkpoint.".into());
        };
        let Some(target_idx) = stages.iter().position(|&s| s == target) else {
            return Err("Bot lifecycle journal contains an invalid checkpoint.".into());
        };
        if idx > target_idx {
            return Ok(op);
        }
        while idx < target_idx {
            let next = stages[idx + 1];
            op = self.deps.lifecycle_journal.checkpoint(&op.operation_id, op.stage, next)?;
            idx += 1;
        }
        Ok(op)
    }

    fn begin_pending(&self, input: BotLifecycleBeginInput) -> Result<BotLifecycleOperation, BotApplicationError> {
        match self.deps.lifecycle_journal.begin(input)? {
            BotLifecycleLookup::Pending(operation) => Ok(operation),
            BotLifecycleLookup::Completed(_) => {
                Err("A newly minted Bot lifecycle operation was already completed.".into())
            }
        }
    }

    fn remove_chat(
        &self,
        chat_id: &str,
        assert_current: &dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>,
    ) -> Result<(), BotApplicationError> {
        if let Some(ref f) = self.deps.delete_chat_with_effects {
            f(chat_id, assert_current)
        } else {
            self.deps.chat_store.remove(chat_id, assert_current)
        }
    }

    fn with_fresh_inventory_lease<T>(
        &self,
        mut action: impl FnMut(&dyn Fn() -> Result<(), BotApplicationError>) -> Result<T, BotApplicationError>,
    ) -> Result<T, BotApplicationError> {
        for attempt in 1..=INVENTORY_SAVE_ATTEMPTS {
            let lease = self.deps.inventory_leases.as_ref().map(|p| p.acquire());
            let assert_fn = || -> Result<(), BotApplicationError> {
                if let Some(ref l) = lease {
                    (l.assert_current)()?;
                }
                Ok(())
            };
            let res = action(&assert_fn);
            if let Some(l) = lease {
                (l.release)();
            }
            match res {
                Ok(v) => return Ok(v),
                Err(BotApplicationError::InventoryLeaseInvalid(msg)) => {
                    if attempt >= INVENTORY_SAVE_ATTEMPTS {
                        return Err(BotApplicationError::InventoryLeaseInvalid(msg));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    fn assert_operational(&self) -> Result<(), BotApplicationError> {
        if self.st.lock().unwrap_or_else(|e| e.into_inner()).recovery_failure.is_some() {
            return Err("Bot changes are paused until Aiden restarts and repairs an incomplete operation.".into());
        }
        Ok(())
    }

    fn ensure_operational(&self) -> Result<(), BotApplicationError> {
        self.initialize_inner()?;
        self.assert_operational()
    }

    fn run_bot_mutation<T>(
        &self,
        bot_id: &str,
        action: impl FnOnce() -> Result<T, BotApplicationError>,
    ) -> Result<T, BotApplicationError> {
        self.deps.mutation_gate.run(bot_id, || {
            self.assert_operational()?;
            action()
        })
    }

    fn active_bot(&self, bot_id: &str) -> Result<BotDefinition, BotApplicationError> {
        let Some(bot) = self.deps.bot_store.get(bot_id)? else {
            return Err(BotApplicationError::MissingBot);
        };
        self.deps.capability_store.assert_bot_authority_matches_identity(bot_id, false)?;
        Ok(bot)
    }

    fn current_chat_policy(&self, chat_id: &str) -> Result<Option<AppChatAccessView>, BotApplicationError> {
        match self.deps.capability_store.get_chat_policy(chat_id) {
            Ok(p) => Ok(Some(p)),
            Err(BotApplicationError::CapabilityUnavailable(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn canonical_chat_for_bot(&self, bot_id: &str) -> Result<Option<AppChat>, BotApplicationError> {
        let chats = self.deps.chat_store.list_by_bot(bot_id)?;
        let Some(selected) = select_canonical_bot_chat(&chats) else {
            return Ok(None);
        };
        let Some(chat) = self.deps.chat_store.get(&selected.id)? else {
            return Err(BotApplicationError::CapabilityUnavailable(
                "The canonical Bot chat could not be verified.".into(),
            ));
        };
        if chat.bot_id.as_deref() != Some(bot_id) {
            return Err(BotApplicationError::CapabilityUnavailable(
                "The canonical Bot chat could not be verified.".into(),
            ));
        }
        let policy = self.deps.capability_store.get_chat_policy(&chat.id)?;
        if policy.bot_id != bot_id || policy.chat_id != chat.id {
            return Err(BotApplicationError::CapabilityUnavailable(
                "The canonical Bot chat access policy could not be verified.".into(),
            ));
        }
        Ok(Some(chat))
    }

    fn retained_providers_for_chat(chat: Option<&AppChat>) -> Vec<AppRetainedProvider> {
        let Some(c) = chat else { return Vec::new() };
        match (&c.provider_id, &c.model) {
            (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => {
                vec![AppRetainedProvider { source_provider_id: p.clone(), source_model_id: m.clone() }]
            }
            _ => Vec::new(),
        }
    }

    fn retained_vision_provider(&self, bot_id: &str) -> Result<Vec<AppRetainedProvider>, BotApplicationError> {
        Ok(match self.deps.capability_store.get_bot_vision_model_authority(bot_id)? {
            Some(v) => vec![AppRetainedProvider {
                source_provider_id: v.source_provider_id,
                source_model_id: v.source_model_id,
            }],
            None => Vec::new(),
        })
    }

    // -----------------------------------------------------------------------
    // Folder recovery & validation
    // -----------------------------------------------------------------------

    /// What the Bot may use; none when nothing is saved for it.
    fn saved_policy(&self, bot_id: &str) -> Result<Option<AppBotAccessView>, BotApplicationError> {
        match self.deps.capability_store.get_bot_policy(bot_id) {
            Err(BotApplicationError::CapabilityUnavailable(msg)) => {
                let audit = self.deps.capability_store.audit_bot_inventory(&[bot_id.to_owned()])?;
                if audit.missing_bot_ids.iter().any(|id| id == bot_id) {
                    return Ok(None);
                }
                Err(BotApplicationError::CapabilityUnavailable(msg))
            }
            read => read.map(Some),
        }
    }

    fn folder_root_selected(&self, bot_id: &str, root_id: &str) -> Result<bool, BotApplicationError> {
        if self.deps.bot_store.get(bot_id)?.is_none() {
            return Ok(false);
        }
        let Some(policy) = self.saved_policy(bot_id)? else { return Ok(false) };
        if policy.access_mode != "custom" {
            return Ok(false);
        }
        let binding = match self.deps.capability_store.get_bot_binding(bot_id) {
            Ok(b) => b,
            Err(BotApplicationError::CapabilityUnavailable(msg)) => {
                let audit = self.deps.capability_store.audit_bot_inventory(&[bot_id.to_owned()])?;
                if audit.missing_bot_ids.iter().any(|id| id == bot_id) {
                    return Ok(false);
                }
                return Err(BotApplicationError::CapabilityUnavailable(msg));
            }
            Err(e) => return Err(e),
        };
        let selected_ids = policy.custom.as_ref().map(|c| c.file_scope_ids.as_slice()).unwrap_or(&[]);
        Ok(binding.as_ref().is_some_and(|b| {
            b.file_scopes.iter().any(|s| {
                s.source_id == root_id
                    && s.kind == "approved_location"
                    && selected_ids.iter().any(|id| id == &s.option_id)
            })
        }))
    }

    fn recover_folder_record(&self, record: &BotFolderGrantRecord) -> Result<(), BotApplicationError> {
        let Some(ref folders) = self.deps.approved_folders else {
            return Ok(());
        };
        if record.state != "pending" {
            return Ok(());
        }
        if self.folder_root_selected(&record.input.bot_id, &record.root_id)? {
            let policy = self.deps.capability_store.get_bot_policy(&record.input.bot_id)?;
            let binding = self.deps.capability_store.get_bot_binding(&record.input.bot_id)?;
            let option_id = binding
                .and_then(|b| b.file_scopes.into_iter().find(|s| s.source_id == record.root_id).map(|s| s.option_id));
            folders
                .journal()
                .put(BotFolderGrantRecord {
                    state: "committed".into(),
                    option_id,
                    result_revision: Some(policy.revision),
                    ..record.clone()
                })
                .map_err(BotApplicationError::Other)?;
            return Ok(());
        }
        if record.owns_root {
            let mut shared = false;
            for bot in self.deps.bot_store.list()? {
                if self.folder_root_selected(&bot.id, &record.root_id)? {
                    shared = true;
                    break;
                }
            }
            if !shared {
                let _ = folders.remove_owned(&record.root_id, &record.input.operation_id)?;
            }
        }
        folders
            .journal()
            .put(BotFolderGrantRecord { state: "rolled_back".into(), ..record.clone() })
            .map_err(BotApplicationError::Other)?;
        Ok(())
    }

    fn recover_folder_grants(&self, isolate_initial_read_failure: bool) -> Result<(), BotApplicationError> {
        let Some(ref folders) = self.deps.approved_folders else {
            return Ok(());
        };
        let records = match folders.journal().list() {
            Ok(r) => r,
            Err(e) => {
                if isolate_initial_read_failure {
                    return Ok(());
                }
                return Err(BotApplicationError::Other(e));
            }
        };
        for rec in &records {
            self.recover_folder_record(rec)?;
        }
        Ok(())
    }

    fn validate_folder(
        &self,
        input: &BotFolderGrantInput,
        allowed_root_id: Option<&str>,
    ) -> Result<(), BotApplicationError> {
        let folders = self
            .deps
            .approved_folders
            .as_ref()
            .ok_or_else(|| BotApplicationError::Other("That folder can't be added right now.".into()))?;
        let roots = folders.list()?;
        let (home, private_roots) = (folders.home_directory(), folders.private_roots());
        let approved: Vec<ApprovedRoot> = roots.iter().map(ApprovedFolderRoot::access_root).collect();
        // The resolver a Bot's access request went through, so what was approved is what is checked.
        let target = resolve_bot_access_target(
            &input.folder_path,
            &BotAccessTargetDeps::new(
                move || home.clone(),
                move || private_roots.clone(),
                move || Ok(approved.clone()),
            ),
        )
        .map_err(|error| BotApplicationError::Other(error.message))?;
        let filtered_inventory: Vec<ApprovedRoot> = roots
            .iter()
            .filter(|r| input.root_id.is_some() || Some(r.id.as_str()) != allowed_root_id)
            .map(ApprovedFolderRoot::access_root)
            .collect();
        if let Some(ref exp_inv) = input.expected_inventory_revision
            && bot_access_root_inventory_revision(&filtered_inventory, &input.folder_path) != *exp_inv
        {
            return Err(BotApplicationError::AccessRequestStale(
                "The approved folders changed. Ask for access again.".into(),
            ));
        }
        let changed = || BotApplicationError::AccessRequestStale("That folder changed. Ask for access again.".into());
        let BotAccessResolution::Folder { root: folder, device, inode, always, .. } = target else {
            return Err(changed());
        };
        let folder = folder.to_string_lossy();
        if folder != input.folder_path
            || device != input.expected_identity.device
            || inode != input.expected_identity.inode
        {
            return Err(changed());
        }
        let selectable = match (&always, allowed_root_id) {
            (BotAccessAlways::Existing { root_id }, Some(allowed)) => root_id == allowed,
            (BotAccessAlways::New, None) => true,
            _ => false,
        };
        if !selectable {
            return Err(BotApplicationError::AccessRequestStale(
                "The approved folders changed. Ask for access again.".into(),
            ));
        }
        if let Some(allowed) = allowed_root_id
            && !roots.iter().any(|root| {
                root.id == allowed && root.folder_path == folder && root.device == device && root.inode == inode
            })
        {
            return Err(changed());
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Lifecycle reconciliation
    // -----------------------------------------------------------------------

    fn create_reservation(op: &BotLifecycleOperation) -> Result<BotManagedWorkspaceReservation, BotApplicationError> {
        let BotLifecycleSubject::CreateBot { workspace_id, workspace_created_at } = &op.subject else {
            return Err("Bot create recovery is missing its managed-home reservation.".into());
        };
        Ok(BotManagedWorkspaceReservation {
            bot_id: op.bot_id.clone(),
            workspace_id: workspace_id.clone(),
            created_at: *workspace_created_at,
        })
    }

    fn lifecycle_chat_id(op: &BotLifecycleOperation) -> Result<String, BotApplicationError> {
        match &op.subject {
            BotLifecycleSubject::CreateChat { chat_id, .. }
            | BotLifecycleSubject::UpdateModel { chat_id, .. }
            | BotLifecycleSubject::DeleteChat { chat_id } => Ok(chat_id.clone()),
            _ => Err("Bot chat recovery is missing its chat identity.".into()),
        }
    }

    fn finish_create_bot(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let bot = self.deps.bot_store.get(&op.bot_id)?;
        let res = Self::create_reservation(&op)?;
        if bot.is_none() {
            if op.stage == BotLifecycleStage::IdentityCommitted {
                return Err("A committed Bot identity is missing; recovery stopped safely.".into());
            }
            let _ = self.deps.capability_store.rollback_uncommitted_bot_policy(&op.bot_id)?;
            self.deps.managed_workspace.rollback_provision(&res)?;
            self.deps.lifecycle_journal.rollback(&op.operation_id, op.stage)?;
            return Ok(());
        }
        let mut cur = op;
        let _ = self.deps.managed_workspace.reconcile_provision(&res)?;
        cur = self.advance(cur, BotLifecycleStage::WorkspaceProvisioned)?;
        let _ = self.deps.capability_store.get_bot_policy(&cur.bot_id)?;
        cur = self.advance(cur, BotLifecycleStage::PolicyCommitted)?;
        cur = self.advance(cur, BotLifecycleStage::IdentityCommitted)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::IdentityCommitted)
    }

    fn finish_create_chat(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let chat_id = Self::lifecycle_chat_id(&op)?;
        let Some(chat) = self.deps.chat_store.get(&chat_id)? else {
            if op.stage == BotLifecycleStage::ChatCommitted {
                return Err("A committed Bot chat is missing; recovery stopped safely.".into());
            }
            let _ = self.deps.capability_store.delete_chat_policy(&chat_id, &op.bot_id)?;
            self.deps.lifecycle_journal.rollback(&op.operation_id, op.stage)?;
            return Ok(());
        };
        let BotLifecycleSubject::CreateChat { workspace_id: ref ws_id, .. } = op.subject else {
            return Err("Bot chat recovery is missing its workspace identity.".into());
        };
        if chat.bot_id.as_deref() != Some(op.bot_id.as_str()) || chat.workspace_id.as_deref() != Some(ws_id.as_str()) {
            return Err("Recovered Bot chat does not match its journaled workspace.".into());
        }
        let policy = self.deps.capability_store.get_bot_policy(&op.bot_id)?;
        let mut cur = op;
        let chat_policy = self.current_chat_policy(&chat_id)?;
        if let Some(ref cp) = chat_policy
            && (cp.bot_id != cur.bot_id || cp.chat_id != chat_id)
        {
            return Err("Recovered Bot chat policy has the wrong identity.".into());
        }
        if chat_policy.is_none() {
            let snap = self.deps.catalog.snapshot_for_runtime(Some(&cur.bot_id), &[], &[])?;
            self.deps.capability_store.create_chat_policy(
                &chat_id,
                &cur.bot_id,
                &policy.revision,
                &snap.catalog,
                &|| Ok(()),
            )?;
        }
        cur = self.advance(cur, BotLifecycleStage::PolicyCommitted)?;
        cur = self.advance(cur, BotLifecycleStage::ChatCommitted)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::ChatCommitted)
    }

    fn finish_copy_chat(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let BotLifecycleSubject::CopyChat { source_chat_id, target_chat_id } = op.subject.clone() else {
            return Err("Bot copy recovery is missing its chat identities.".into());
        };
        let Some(target) = self.deps.chat_store.get(&target_chat_id)? else {
            if op.stage == BotLifecycleStage::ChatCommitted {
                return Err("A committed Bot chat copy is missing; recovery stopped safely.".into());
            }
            let _ = self.deps.capability_store.delete_chat_policy(&target_chat_id, &op.bot_id)?;
            self.deps.lifecycle_journal.rollback(&op.operation_id, op.stage)?;
            return Ok(());
        };
        let home = self.deps.managed_workspace.resolve(&op.bot_id)?;
        if target.bot_id.as_deref() != Some(op.bot_id.as_str())
            || target.workspace_id.as_deref() != Some(home.workspace_id.as_str())
        {
            return Err("Recovered Bot chat copy does not match its private Bot home.".into());
        }
        let mut cur = op;
        let tp = self.current_chat_policy(&target_chat_id)?;
        if tp.is_none() {
            self.deps.capability_store.copy_chat_policy(&source_chat_id, &target_chat_id, &cur.bot_id)?;
        }
        cur = self.advance(cur, BotLifecycleStage::PolicyCommitted)?;
        cur = self.advance(cur, BotLifecycleStage::ChatCommitted)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::ChatCommitted)
    }

    fn finish_delete_chat(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let chat_id = Self::lifecycle_chat_id(&op)?;
        let mut cur = op;
        let chat = self.deps.chat_store.get(&chat_id)?;
        if let Some(ref c) = chat
            && c.bot_id.as_deref() != Some(cur.bot_id.as_str())
        {
            return Err("Recovered Bot chat deletion has the wrong owner.".into());
        }
        let policy = self.current_chat_policy(&chat_id)?;
        if let Some(ref p) = policy
            && p.bot_id != cur.bot_id
        {
            return Err("Recovered Bot chat deletion policy has the wrong owner.".into());
        }
        if cur.stage == BotLifecycleStage::PolicyRemoved && policy.is_some() {
            return Err("A removed Bot chat policy reappeared during recovery.".into());
        }
        if matches!(cur.stage, BotLifecycleStage::ChatDeleted | BotLifecycleStage::PolicyRemoved) && chat.is_some() {
            return Err("A deleted Bot chat reappeared during recovery.".into());
        }
        self.deps.capability_store.invalidate_chat_authority(&cur.bot_id, &chat_id);
        cur = self.advance(cur, BotLifecycleStage::AuthorityFenced)?;
        if chat.is_some() {
            let bot_id_c = cur.bot_id.clone();
            self.remove_chat(&chat_id, &move |current| {
                if current.and_then(|c| c.bot_id.as_deref()) != Some(bot_id_c.as_str()) {
                    return Err("The Bot chat changed owner before deletion.".into());
                }
                Ok(())
            })?;
        }
        cur = self.advance(cur, BotLifecycleStage::ChatDeleted)?;
        if cur.stage != BotLifecycleStage::PolicyRemoved {
            let _ = self.deps.capability_store.delete_chat_policy(&chat_id, &cur.bot_id)?;
        }
        cur = self.advance(cur, BotLifecycleStage::PolicyRemoved)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::PolicyRemoved)
    }

    fn finish_delete_bot(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let bot_id = op.bot_id.clone();
        self.deps.capability_store.invalidate_bot_authority(&bot_id);
        if let Some(ref f) = self.deps.delete_bot_photo {
            f(&bot_id)?;
        }
        if let Some(ref f) = self.deps.forget_bot_approval_rules {
            let _ = (f(&bot_id)).ok();
        }
        if let Some(ref f) = self.deps.delete_bot_browser_profile {
            f(&bot_id)?;
        }
        let _ = self.deps.managed_workspace.delete_home(&bot_id)?;
        let _ = self.deps.capability_store.delete_bot_authority(&bot_id)?;
        for chat in self.deps.chat_store.list_by_bot(&bot_id)? {
            let bid = bot_id.clone();
            self.remove_chat(&chat.id, &move |current| {
                if let Some(c) = current
                    && c.bot_id.as_deref() != Some(bid.as_str())
                {
                    return Err("The Bot chat changed owner before deletion.".into());
                }
                Ok(())
            })?;
        }
        let _ = self.deps.bot_store.delete(&bot_id)?;
        self.deps.capability_store.invalidate_bot_authority(&bot_id);
        let cur = self.advance(op, BotLifecycleStage::IdentityDeleted)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::IdentityDeleted)
    }

    fn begin_or_resume_delete(&self, bot_id: &str) -> Result<BotLifecycleOperation, BotApplicationError> {
        if let Some(existing) = self
            .deps
            .lifecycle_journal
            .list_pending()?
            .into_iter()
            .find(|o| o.kind == BotLifecycleKind::DeleteBot && o.bot_id == bot_id)
        {
            return Ok(existing);
        }
        self.begin_pending(BotLifecycleBeginInput {
            operation_id: self.mint_operation_id(),
            kind: BotLifecycleKind::DeleteBot,
            bot_id: bot_id.to_owned(),
            subject: BotLifecycleSubject::Empty {},
        })
    }

    fn finish_legacy_archive_op(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let del = self.begin_or_resume_delete(&op.bot_id)?;
        self.finish_delete_bot(del)?;
        let stages = Self::stages_for(op.kind);
        if stages.last() == Some(&op.stage) {
            self.deps.lifecycle_journal.complete(&op.operation_id, op.stage)
        } else {
            self.deps.lifecycle_journal.rollback(&op.operation_id, op.stage)
        }
    }

    fn finish_update_model(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        let chat_id = Self::lifecycle_chat_id(&op)?;
        let Some(authority) = self.deps.capability_store.get_bot_model_authority(&op.bot_id)? else {
            return Err("A committed Bot model update has no durable model authority.".into());
        };
        let Some(chat) = self.deps.chat_store.get(&chat_id)? else {
            return Err("The Bot model-update chat identity could not be recovered.".into());
        };
        if chat.bot_id.as_deref() != Some(op.bot_id.as_str()) {
            return Err("The Bot model-update chat identity could not be recovered.".into());
        }
        let canonical = select_canonical_bot_chat(&self.deps.chat_store.list_by_bot(&op.bot_id)?);
        if canonical.as_ref().map(|c| c.id.as_str()) != Some(chat_id.as_str()) {
            return Err("A Bot model update cannot retarget a historical chat.".into());
        }
        let chat_policy = self.deps.capability_store.get_chat_policy(&chat_id)?;
        if chat_policy.bot_id != op.bot_id {
            return Err("The Bot model-update policy has the wrong owner.".into());
        }
        let mut cur = self.advance(op, BotLifecycleStage::PolicyCommitted)?;
        let bid = cur.bot_id.clone();
        let _ = self.deps.chat_store.set_bot_model_selection(
            &chat_id,
            &authority.source_provider_id,
            &authority.source_model_id,
            &move |c| {
                if c.bot_id.as_deref() != Some(bid.as_str()) {
                    return Err("The Bot model-update chat changed owner.".into());
                }
                Ok(())
            },
        )?;
        cur = self.advance(cur, BotLifecycleStage::ChatCommitted)?;
        self.deps.lifecycle_journal.complete(&cur.operation_id, BotLifecycleStage::ChatCommitted)
    }

    fn reconcile_operation(&self, op: BotLifecycleOperation) -> Result<(), BotApplicationError> {
        match op.kind {
            BotLifecycleKind::CreateBot => self.finish_create_bot(op),
            BotLifecycleKind::CreateChat => self.finish_create_chat(op),
            BotLifecycleKind::CopyChat => self.finish_copy_chat(op),
            BotLifecycleKind::DeleteChat => self.finish_delete_chat(op),
            BotLifecycleKind::DeleteBot => self.finish_delete_bot(op),
            BotLifecycleKind::ArchiveBot | BotLifecycleKind::RestoreBot => self.finish_legacy_archive_op(op),
            BotLifecycleKind::UpdateModel => self.finish_update_model(op),
        }
    }

    fn reconcile_visible_commit(
        &self,
        expected: &BotLifecycleOperation,
        verify: impl FnOnce() -> Result<(), BotApplicationError>,
    ) -> Result<(), BotApplicationError> {
        let attempt = || -> Result<(), BotApplicationError> {
            let pending = self
                .deps
                .lifecycle_journal
                .list_pending()?
                .into_iter()
                .find(|o| o.operation_id == expected.operation_id);
            if let Some(p) = pending {
                if p.kind != expected.kind || p.bot_id != expected.bot_id {
                    return Err("Bot lifecycle recovery found a mismatched operation.".into());
                }
                self.reconcile_operation(p)?;
            }
            verify()
        };
        if let Err(err) = attempt() {
            self.deps.capability_store.invalidate_bot_authority(&expected.bot_id);
            self.st.lock().unwrap_or_else(|e| e.into_inner()).recovery_failure = Some(err.to_string());
            return Err(
                "A Bot change committed but its recovery record could not be finalized. Restart Aiden to repair it safely."
                    .into(),
            );
        }
        Ok(())
    }

    fn initialize_inner(&self) -> Result<(), BotApplicationError> {
        if self.st.lock().unwrap_or_else(|e| e.into_inner()).initialized {
            return Ok(());
        }
        let _init_guard = self.init_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.st.lock().unwrap_or_else(|e| e.into_inner()).initialized {
            return Ok(());
        }
        self.deps.capability_store.initialize()?;
        {
            let _fg = self.folder_inventory_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.recover_folder_grants(true)?;
        }
        for op in self.deps.lifecycle_journal.list_pending()? {
            let bid = op.bot_id.clone();
            self.deps.mutation_gate.run(&bid, || self.reconcile_operation(op))?;
        }
        for bot_id in self.deps.bot_store.legacy_archived_ids()? {
            self.deps.mutation_gate.run(&bot_id, || {
                let del = self.begin_or_resume_delete(&bot_id)?;
                self.finish_delete_bot(del)
            })?;
        }

        let bots = self.deps.bot_store.list()?;
        let bot_ids: Vec<String> = bots.iter().map(|b| b.id.clone()).collect();
        let mut bot_chats: Vec<AppChat> = self.deps.chat_store.list()?;
        bot_chats.retain(|chat| chat.bot_id.is_some());
        let runtime_catalog = self.deps.catalog.snapshot_for_runtime(None, &[], &[])?;
        let externally_sealed = self.deps.migration_seal.is_sealed()?;
        let audit = self.deps.capability_store.audit_bot_inventory(&bot_ids)?;
        if !audit.orphaned_bot_ids.is_empty() {
            return Err("Bot access storage contains policy without a Bot identity.".into());
        }
        // A Bot that lost its saved access gets none back here, so nothing it does is admitted. The
        // others go on: main stops them all for it (`bot-application-service.ts:903-912`).
        let mut open_bots: Vec<&BotDefinition> = bots.iter().collect();
        if externally_sealed {
            open_bots.retain(|bot| !audit.missing_bot_ids.contains(&bot.id));
            for chat in std::mem::take(&mut bot_chats) {
                match self.current_chat_policy(&chat.id)? {
                    Some(policy) if Some(&policy.bot_id) == chat.bot_id.as_ref() => bot_chats.push(chat),
                    Some(_) => return Err("Bot chat access storage is missing after migration was sealed.".into()),
                    None => {}
                }
            }
        }
        let open_ids: Vec<String> = open_bots.iter().map(|bot| bot.id.clone()).collect();
        let chat_pairs: Vec<(String, String)> =
            bot_chats.iter().filter_map(|c| c.bot_id.as_ref().map(|b| (c.id.clone(), b.clone()))).collect();
        self.deps.capability_store.migrate_legacy_bots_to_full(
            &open_ids,
            &chat_pairs,
            &runtime_catalog.catalog.revision,
        )?;

        for bot in &open_bots {
            let chats: Vec<AppChat> =
                bot_chats.iter().filter(|c| c.bot_id.as_deref() == Some(bot.id.as_str())).cloned().collect();
            let canonical = select_canonical_bot_chat(&chats);
            let mut authority = self.deps.capability_store.get_bot_model_authority(&bot.id)?;
            if authority.is_none() {
                let retained = Self::retained_providers_for_chat(canonical.as_ref());
                let snap = self.deps.catalog.snapshot_for_runtime(Some(&bot.id), &[], &retained)?;
                let prov = if let Some(sp) = canonical.as_ref().and_then(|c| c.provider_id.as_deref()) {
                    snap.providers.iter().find(|(_, sid, _)| sid == sp)
                } else {
                    snap.providers.iter().find(|(_, _, ms)| ms.iter().any(|(_, _, avail)| *avail))
                };
                let model = prov.and_then(|(_, _, ms)| {
                    if let Some(sm) = canonical.as_ref().and_then(|c| c.model.as_deref()) {
                        ms.iter().find(|(_, sid, _)| sid == sm)
                    } else {
                        ms.iter().find(|(_, _, avail)| *avail)
                    }
                });
                let (Some((p_opt, _, _)), Some((m_opt, _, _))) = (prov, model) else {
                    return Err(BotApplicationError::CapabilityUnavailable(
                        "A Bot's saved provider and model could not be recovered.".into(),
                    ));
                };
                let policy = self.deps.capability_store.get_bot_policy(&bot.id)?;
                if policy.access_mode != "full" {
                    return Err(BotApplicationError::CapabilityUnavailable(
                        "A Custom Bot is missing its saved provider and model authority.".into(),
                    ));
                }
                let sel = BotCustomSelection {
                    provider_id: p_opt.clone(),
                    model_id: m_opt.clone(),
                    file_scope_ids: Vec::new(),
                    shell_enabled: false,
                    connection_ids: Vec::new(),
                    skill_ids: Vec::new(),
                    other_capability_ids: Vec::new(),
                };
                let binding = self.deps.catalog.bind_custom(
                    "desktop:local",
                    Some(&bot.id),
                    &sel,
                    &snap.catalog.revision,
                    &snap,
                )?;
                self.deps.capability_store.update_bot_policy_with_snapshot(
                    &bot.id,
                    &policy.revision,
                    &snap,
                    &AppBotAccessUpdate {
                        access_mode: "full".into(),
                        catalog_revision: snap.catalog.revision.clone(),
                        confirmed_foreground: Some(true),
                        web_search_enabled: None,
                        provider_id: Some(sel.provider_id),
                        model_id: Some(sel.model_id),
                        custom: None,
                        vision_model: None,
                    },
                    None,
                    Some((&binding.source_provider_id, &binding.source_model_id)),
                    canonical.as_ref().map(|c| c.id.as_str()),
                    &|| Ok(()),
                )?;
                authority = self.deps.capability_store.get_bot_model_authority(&bot.id)?;
            }
            let Some(auth) = authority else {
                return Err(BotApplicationError::CapabilityUnavailable(
                    "A Bot's saved provider and model authority is unavailable.".into(),
                ));
            };
            if let Some(ref canon) = canonical {
                let cp = self.deps.capability_store.get_chat_policy(&canon.id)?;
                if cp.mode == "custom"
                    && let Some(ref custom) = cp.custom
                    && (custom.provider_id != auth.selection_provider_id || custom.model_id != auth.selection_model_id)
                {
                    let mut next_custom = custom.clone();
                    next_custom.provider_id = auth.selection_provider_id.clone();
                    next_custom.model_id = auth.selection_model_id.clone();
                    let bp = self.deps.capability_store.get_bot_policy(&bot.id)?;
                    self.deps.capability_store.update_chat_policy(
                        &canon.id,
                        &cp.revision,
                        &runtime_catalog.catalog,
                        &AppChatAccessUpdate {
                            mode: "custom".into(),
                            catalog_revision: runtime_catalog.catalog.revision.clone(),
                            expected_bot_policy_revision: bp.revision,
                            custom: Some(next_custom),
                        },
                        &|| Ok(()),
                    )?;
                }
                let bid = bot.id.clone();
                let _ = self.deps.chat_store.set_bot_model_selection(
                    &canon.id,
                    &auth.source_provider_id,
                    &auth.source_model_id,
                    &move |c| {
                        if c.bot_id.as_deref() != Some(bid.as_str()) {
                            return Err("The Bot model mirror changed owner during recovery.".into());
                        }
                        Ok(())
                    },
                )?;
            }
        }
        for bot in &open_bots {
            self.deps.capability_store.assert_bot_authority_matches_identity(&bot.id, false)?;
        }

        let bindings = self.deps.managed_workspace.list_bindings()?;
        let authoritative: HashSet<&str> = bot_ids.iter().map(String::as_str).collect();
        if bindings.iter().any(|b| !authoritative.contains(b.bot_id.as_str())) {
            return Err("Bot managed-home storage contains a home without a Bot identity.".into());
        }
        let bound: HashSet<&str> = bindings.iter().map(|b| b.bot_id.as_str()).collect();
        if externally_sealed && open_bots.iter().any(|b| !bound.contains(b.id.as_str())) {
            return Err("Bot managed-home storage is missing after migration was sealed.".into());
        }
        for bot in &open_bots {
            if bound.contains(bot.id.as_str()) {
                continue;
            }
            self.deps.mutation_gate.run(&bot.id, || {
                let res = self.deps.managed_workspace.reserve(&bot.id);
                let op = self.begin_pending(BotLifecycleBeginInput {
                    operation_id: self.mint_operation_id(),
                    kind: BotLifecycleKind::CreateBot,
                    bot_id: bot.id.clone(),
                    subject: BotLifecycleSubject::CreateBot {
                        workspace_id: res.workspace_id.clone(),
                        workspace_created_at: res.created_at,
                    },
                })?;
                self.finish_create_bot(op)
            })?;
        }
        self.deps.managed_workspace.audit()?;
        if !externally_sealed {
            self.deps.migration_seal.seal()?;
        }

        for chat in &bot_chats {
            let bid = chat.bot_id.as_deref().unwrap_or("");
            if !authoritative.contains(bid) {
                return Err("Bot chat storage contains a chat without a Bot identity.".into());
            }
            let existing = self.current_chat_policy(&chat.id)?;
            if existing.as_ref().is_none_or(|p| p.bot_id != bid || p.chat_id != chat.id) {
                return Err("Bot chat access storage has the wrong identity.".into());
            }
        }

        if let Some(ref wipe) = self.deps.legacy_transcript_wipe
            && !wipe.is_done()?
        {
            for bot in &bots {
                self.deps.mutation_gate.run(&bot.id, || {
                    let chats = self.deps.chat_store.list_by_bot(&bot.id)?;
                    let canonical_id = select_canonical_bot_chat(&chats).map(|c| c.id);
                    for chat in chats {
                        if Some(&chat.id) != canonical_id.as_ref() {
                            let op = self.begin_pending(BotLifecycleBeginInput {
                                operation_id: self.mint_operation_id(),
                                kind: BotLifecycleKind::DeleteChat,
                                bot_id: bot.id.clone(),
                                subject: BotLifecycleSubject::DeleteChat { chat_id: chat.id.clone() },
                            })?;
                            self.finish_delete_chat(op)?;
                            continue;
                        }
                        let bid = bot.id.clone();
                        let _ = self.deps.chat_store.clear_messages(&chat.id, &move |c| {
                            if c.bot_id.as_deref() != Some(bid.as_str()) {
                                return Err("The Bot chat changed owner before its transcript was cleared.".into());
                            }
                            Ok(())
                        })?;
                        wipe.clear_chat_journal(&chat.id)?;
                    }
                    Ok::<(), BotApplicationError>(())
                })?;
            }
            wipe.mark_done()?;
        }

        self.st.lock().unwrap_or_else(|e| e.into_inner()).initialized = true;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Public API
    // -----------------------------------------------------------------------

    /// Initialize and verify operational status (`initialize`).
    pub fn initialize(&self) -> Result<(), BotApplicationError> {
        self.ensure_operational()
    }

    /// List active Bots (`list`).
    pub fn list(&self) -> Result<Vec<BotDefinition>, BotApplicationError> {
        self.ensure_operational()?;
        self.deps.bot_store.list()
    }

    /// Get active Bot (`get`).
    pub fn get(&self, bot_id: &str) -> Result<Option<BotDefinition>, BotApplicationError> {
        self.ensure_operational()?;
        self.deps.bot_store.get(bot_id)
    }

    /// Subscribe to access changes (`onAccessChange`). Returns an unsubscribe closure.
    pub fn on_access_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            g.next_listener_id += 1;
            let id = g.next_listener_id;
            g.access_listeners.insert(id, listener);
            id
        };
        let st = self.st.clone();
        Box::new(move || {
            st.lock().unwrap_or_else(|e| e.into_inner()).access_listeners.remove(&id);
        })
    }

    fn emit_access_change(&self, bot_id: &str) {
        let listeners: Vec<Arc<dyn Fn(&str) + Send + Sync>> =
            self.st.lock().unwrap_or_else(|e| e.into_inner()).access_listeners.values().cloned().collect();
        for l in listeners {
            let _ = (std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(bot_id)))).ok();
        }
    }

    fn report_bot_created(&self, preset_id: Option<String>, source: Option<String>) {
        let Some(ref capture) = self.deps.capture_analytics_reporter else {
            return;
        };
        let reporter = capture();
        let safe_preset = match preset_id {
            Some(ref p) if self.deps.known_preset_ids.contains(p) => p.clone(),
            _ => "custom".into(),
        };
        let bot_store = self.deps.bot_store.clone();
        std::thread::spawn(move || {
            if let Ok(bots) = bot_store.list() {
                reporter(AppBotCreatedEvent {
                    preset_id: safe_preset,
                    bot_count: analytics_count_bucket(bots.len()),
                    source,
                });
            }
        });
    }

    /// Create a Bot (`createBot`).
    pub fn create_bot(&self, input: CreateBotApplicationInput) -> Result<BotDefinition, BotApplicationError> {
        self.ensure_operational()?;
        let bot_id = input.bot_id.clone().unwrap_or_else(|| self.mint_bot_id());
        self.run_bot_mutation(&bot_id, || {
            if input.bot_id.is_some() && self.deps.bot_store.stored_ids()?.iter().any(|id| id == &bot_id) {
                return Err("A bot with this identity already exists.".into());
            }
            let reservation = self.deps.managed_workspace.reserve(&bot_id);
            let op_id = self.mint_operation_id();
            let mut op = self.begin_pending(BotLifecycleBeginInput {
                operation_id: op_id.clone(),
                kind: BotLifecycleKind::CreateBot,
                bot_id: bot_id.clone(),
                subject: BotLifecycleSubject::CreateBot {
                    workspace_id: reservation.workspace_id.clone(),
                    workspace_created_at: reservation.created_at,
                },
            })?;
            let mut attempt = || -> Result<BotDefinition, BotApplicationError> {
                let _ = self.deps.managed_workspace.provision(&bot_id, &reservation)?;
                op = self.advance(op.clone(), BotLifecycleStage::WorkspaceProvisioned)?;
                self.with_fresh_inventory_lease(|assert_cur| {
                    let snap = self.deps.catalog.snapshot(&input.audience_id, None, &[], &[])?;
                    let mut access = input.access.clone().unwrap_or(AppBotAccessUpdate {
                        access_mode: "full".into(),
                        catalog_revision: snap.catalog.revision.clone(),
                        confirmed_foreground: Some(true),
                        web_search_enabled: None,
                        provider_id: None,
                        model_id: None,
                        custom: None,
                        vision_model: None,
                    });
                    access.catalog_revision = snap.catalog.revision.clone();
                    if input.grant_full_web_search
                        && access.access_mode == "full"
                        && access.web_search_enabled.is_none()
                    {
                        access.web_search_enabled = Some(true);
                    }
                    if access.access_mode == "full" && access.provider_id.is_none() && access.model_id.is_none() {
                        let p =
                            snap.catalog.providers.iter().find(|p| p.available && p.models.iter().any(|m| m.available));
                        let m = p.and_then(|p| p.models.iter().find(|m| m.available));
                        let (Some(p), Some(m)) = (p, m) else {
                            return Err(BotApplicationError::CapabilityUnavailable(
                                "A new Bot requires an available provider and model.".into(),
                            ));
                        };
                        access.provider_id = Some(p.id.clone());
                        access.model_id = Some(m.id.clone());
                    }
                    let binding = if access.access_mode == "custom" {
                        let c = access.custom.as_ref().ok_or("Missing custom selection.")?;
                        Some(self.deps.catalog.bind_custom(
                            &input.audience_id,
                            None,
                            c,
                            &access.catalog_revision,
                            &snap,
                        )?)
                    } else {
                        None
                    };
                    let model_binding_owned = if access.access_mode == "full"
                        && let (Some(pid), Some(mid)) = (&access.provider_id, &access.model_id)
                    {
                        let b = self.deps.catalog.bind_custom(
                            &input.audience_id,
                            None,
                            &BotCustomSelection {
                                provider_id: pid.clone(),
                                model_id: mid.clone(),
                                file_scope_ids: Vec::new(),
                                shell_enabled: false,
                                connection_ids: Vec::new(),
                                skill_ids: Vec::new(),
                                other_capability_ids: Vec::new(),
                            },
                            &access.catalog_revision,
                            &snap,
                        )?;
                        Some((b.source_provider_id, b.source_model_id))
                    } else {
                        None
                    };
                    assert_cur()?;
                    self.deps.capability_store.create_bot_policy_with_snapshot(
                        &bot_id,
                        &snap,
                        &access,
                        binding.as_ref(),
                        model_binding_owned.as_ref().map(|(p, m)| (p.as_str(), m.as_str())),
                        assert_cur,
                    )
                })?;
                op = self.advance(op.clone(), BotLifecycleStage::PolicyCommitted)?;
                let bot = self.deps.bot_store.create_with_id(&bot_id, &input.bot)?;
                op = self.advance(op.clone(), BotLifecycleStage::IdentityCommitted)?;
                self.deps.lifecycle_journal.complete(&op_id, BotLifecycleStage::IdentityCommitted)?;
                Ok(bot)
            };
            match attempt() {
                Ok(bot) => {
                    self.report_bot_created(input.preset_id, input.source);
                    Ok(bot)
                }
                Err(err) => {
                    if self.deps.bot_store.get(&bot_id)?.is_some() {
                        self.reconcile_visible_commit(&op, || {
                            if self.deps.bot_store.get(&bot_id)?.is_none() {
                                return Err("The committed Bot identity disappeared.".into());
                            }
                            let _ = self.deps.managed_workspace.resolve(&bot_id)?;
                            let _ = self.deps.capability_store.get_bot_policy(&bot_id)?;
                            Ok(())
                        })?;
                        self.report_bot_created(input.preset_id, input.source);
                        return self.deps.bot_store.get(&bot_id)?.ok_or(BotApplicationError::MissingBot);
                    }
                    let _ = (self.deps.capability_store.rollback_uncommitted_bot_policy(&bot_id)).ok();
                    let _ = (self.deps.managed_workspace.rollback_provision(&reservation)).ok();
                    let _ = (self.deps.lifecycle_journal.rollback(&op_id, op.stage)).ok();
                    Err(err)
                }
            }
        })
    }

    /// Update Bot identity (`updateBot`).
    pub fn update_bot(&self, input: &BotUpdateInput) -> Result<BotDefinition, BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(&input.id, || {
            let _ = self.active_bot(&input.id)?;
            let _ = self.deps.managed_workspace.resolve(&input.id)?;
            let _ = self.deps.capability_store.get_bot_policy(&input.id)?;
            self.deps.bot_store.update(input)
        })
    }

    fn save_bot_access_unlocked(
        &self,
        input: &UpdateBotAccessInput,
        guard: Option<(&dyn Fn() -> Result<(), BotApplicationError>, &dyn Fn() -> Result<(), BotApplicationError>)>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        self.run_bot_mutation(&input.bot_id, || {
            let _ = self.active_bot(&input.bot_id)?;
            self.with_fresh_inventory_lease(|lease_assert| {
                let assert_cur = || -> Result<(), BotApplicationError> {
                    lease_assert()?;
                    if let Some((g_assert, _)) = guard {
                        g_assert()?;
                    }
                    Ok(())
                };
                let current_chat = self.canonical_chat_for_bot(&input.bot_id)?;
                let mut retained = Self::retained_providers_for_chat(current_chat.as_ref());
                retained.extend(self.retained_vision_provider(&input.bot_id)?);
                let snap = self.deps.catalog.snapshot(&input.audience_id, Some(&input.bot_id), &[], &retained)?;
                let mut access = input.access.clone();
                access.catalog_revision = snap.catalog.revision.clone();
                if input.no_wider_than_full && access.access_mode == "custom" {
                    let current = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
                    if current.access_mode == "full"
                        && !self.deps.capability_store.get_bot_web_search_enabled(&input.bot_id)?
                    {
                        let web_ids: HashSet<&str> = snap
                            .other_capabilities
                            .iter()
                            .filter(|(_, k)| k == "web")
                            .map(|(id, _)| id.as_str())
                            .collect();
                        if let Some(ref mut custom) = access.custom {
                            custom.other_capability_ids.retain(|id| !web_ids.contains(id.as_str()));
                        }
                    }
                }
                if let Some((_, g_val)) = guard {
                    g_val()?;
                    assert_cur()?;
                }
                let saved_binding = self.deps.capability_store.get_bot_binding(&input.bot_id)?;
                if let (Some(drift_msg), Some(sb)) = (&input.refuse_drifted_grants, &saved_binding)
                    && self.deps.catalog.reconcile(sb, &input.audience_id, &input.bot_id, &snap)? != "ready"
                {
                    return Err(BotApplicationError::Other(drift_msg.clone()));
                }
                let binding = if access.access_mode == "custom" {
                    let c = access.custom.as_ref().ok_or("Missing custom selection.")?;
                    Some(self.deps.catalog.bind_custom_over(
                        saved_binding.as_ref(),
                        &input.audience_id,
                        Some(&input.bot_id),
                        c,
                        &access.catalog_revision,
                        &snap,
                    )?)
                } else {
                    None
                };
                let model_binding_owned = if access.access_mode == "full"
                    && let (Some(pid), Some(mid)) = (&access.provider_id, &access.model_id)
                {
                    let b = self.deps.catalog.bind_custom(
                        &input.audience_id,
                        Some(&input.bot_id),
                        &BotCustomSelection {
                            provider_id: pid.clone(),
                            model_id: mid.clone(),
                            file_scope_ids: Vec::new(),
                            shell_enabled: false,
                            connection_ids: Vec::new(),
                            skill_ids: Vec::new(),
                            other_capability_ids: Vec::new(),
                        },
                        &access.catalog_revision,
                        &snap,
                    )?;
                    Some((b.source_provider_id, b.source_model_id))
                } else {
                    None
                };
                let current_model = self.deps.capability_store.get_bot_model_authority(&input.bot_id)?;
                let selected_pair: Option<(String, String)> = binding
                    .as_ref()
                    .map(|b| (b.source_provider_id.clone(), b.source_model_id.clone()))
                    .or_else(|| model_binding_owned.clone())
                    .or_else(|| {
                        current_model.as_ref().map(|m| (m.source_provider_id.clone(), m.source_model_id.clone()))
                    });
                let needs_mirror = current_chat.as_ref().zip(selected_pair.as_ref()).is_some_and(|(c, (sp, sm))| {
                    c.provider_id.as_deref() != Some(sp.as_str()) || c.model.as_deref() != Some(sm.as_str())
                });
                let op = if needs_mirror && let Some(ref c) = current_chat {
                    Some(self.begin_pending(BotLifecycleBeginInput {
                        operation_id: self.mint_operation_id(),
                        kind: BotLifecycleKind::UpdateModel,
                        bot_id: input.bot_id.clone(),
                        subject: BotLifecycleSubject::UpdateModel {
                            chat_id: c.id.clone(),
                            expected_revision: input.expected_revision.clone(),
                        },
                    })?)
                } else {
                    None
                };
                let result = (|| -> Result<AppBotAccessView, BotApplicationError> {
                    if let Some((_, g_val)) = guard {
                        g_val()?;
                    }
                    assert_cur()?;
                    self.deps.capability_store.update_bot_policy_with_snapshot(
                        &input.bot_id,
                        &input.expected_revision,
                        &snap,
                        &access,
                        binding.as_ref(),
                        model_binding_owned.as_ref().map(|(p, m)| (p.as_str(), m.as_str())),
                        current_chat.as_ref().map(|c| c.id.as_str()),
                        &assert_cur,
                    )
                })();
                let result = match result {
                    Ok(v) => v,
                    Err(e) => {
                        if let Some(ref o) = op {
                            let _ = (self.deps.lifecycle_journal.rollback(&o.operation_id, o.stage)).ok();
                        }
                        return Err(e);
                    }
                };
                if let Some(o) = op
                    && self.finish_update_model(o.clone()).is_err()
                    && let Some(ref c) = current_chat
                {
                    let cid = c.id.clone();
                    self.reconcile_visible_commit(&o, || {
                        let auth = self.deps.capability_store.get_bot_model_authority(&input.bot_id)?;
                        let chat = self.deps.chat_store.get(&cid)?;
                        if auth.is_none()
                            || chat.as_ref().and_then(|c| c.bot_id.as_deref()) != Some(input.bot_id.as_str())
                            || chat.as_ref().and_then(|c| c.provider_id.as_deref())
                                != auth.as_ref().map(|a| a.source_provider_id.as_str())
                            || chat.as_ref().and_then(|c| c.model.as_deref())
                                != auth.as_ref().map(|a| a.source_model_id.as_str())
                        {
                            return Err("The Bot model mirror could not be verified after recovery.".into());
                        }
                        Ok(())
                    })?;
                }
                self.emit_access_change(&input.bot_id);
                Ok(result)
            })
        })
    }

    /// A Bot's saved access (`botAccess`).
    pub fn bot_access(&self, bot_id: &str) -> Result<AppBotAccessView, BotApplicationError> {
        self.ensure_operational()?;
        if self.deps.bot_store.get(bot_id)?.is_none() {
            return Err(BotApplicationError::MissingBot);
        }
        self.deps.capability_store.get_bot_policy(bot_id)
    }

    /// Update Bot access (`updateBotAccess`).
    pub fn update_bot_access(&self, input: &UpdateBotAccessInput) -> Result<AppBotAccessView, BotApplicationError> {
        self.ensure_operational()?;
        let _fg = self.folder_inventory_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.save_bot_access_unlocked(input, None)
    }

    /// Delete a Bot (`deleteBot`).
    pub fn delete_bot(&self, bot_id: &str) -> Result<(), BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(bot_id, || {
            let pending = self
                .deps
                .lifecycle_journal
                .list_pending()?
                .iter()
                .any(|o| o.kind == BotLifecycleKind::DeleteBot && o.bot_id == bot_id);
            if !pending && !self.deps.bot_store.stored_ids()?.iter().any(|id| id == bot_id) {
                return Ok(());
            }
            let op = self.begin_or_resume_delete(bot_id)?;
            self.finish_delete_bot(op)
        })
    }

    fn create_chat_under_mutation(&self, input: &CreateBotChatInput) -> Result<AppChat, BotApplicationError> {
        let bot = self.active_bot(&input.bot_id)?;
        let home = self.deps.managed_workspace.resolve(&input.bot_id)?;
        if let Some(existing) = self.canonical_chat_for_bot(&input.bot_id)? {
            return Ok(existing);
        }
        let bot_policy = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
        let binding = if bot_policy.access_mode == "custom" {
            self.deps.capability_store.get_bot_binding(&input.bot_id)?
        } else {
            None
        };
        let model_auth = self.deps.capability_store.get_bot_model_authority(&input.bot_id)?;
        if bot_policy.access_mode == "custom" && binding.is_none() {
            return Err(BotApplicationError::CapabilityUnavailable(
                "This Custom Bot's provider and model selection is unavailable.".into(),
            ));
        }
        let lease = self.deps.inventory_leases.as_ref().map(|p| p.acquire());
        let assert_cur = || -> Result<(), BotApplicationError> {
            if let Some(ref l) = lease {
                (l.assert_current)()?;
            }
            if let Some(ref f) = input.assert_current {
                f()?;
            }
            Ok(())
        };
        let res = (|| -> Result<AppChat, BotApplicationError> {
            let retained_bindings: Vec<AppBotBinding> = binding.iter().cloned().collect();
            let snap = self.deps.catalog.snapshot(&input.audience_id, Some(&input.bot_id), &retained_bindings, &[])?;
            if binding.is_some() {
                self.deps.capability_store.assert_authority_bindings_current(&input.bot_id, &snap)?;
            }
            let Some(ref ma) = model_auth else {
                return Err(BotApplicationError::CapabilityUnavailable(
                    "This Bot's saved provider and model selection is unavailable.".into(),
                ));
            };
            if (input.provider_id.is_some() && input.provider_id.as_deref() != Some(ma.source_provider_id.as_str()))
                || (input.model.is_some() && input.model.as_deref() != Some(ma.source_model_id.as_str()))
            {
                return Err(BotApplicationError::CapabilityUnavailable(
                    "This Bot must use the provider and model saved in Bot settings.".into(),
                ));
            }
            let chat_id = input.chat_id.clone().unwrap_or_else(|| self.mint_chat_id());
            let ws_id = home.workspace_id.clone();
            let op_id = self.mint_operation_id();
            let mut op = self.begin_pending(BotLifecycleBeginInput {
                operation_id: op_id.clone(),
                kind: BotLifecycleKind::CreateChat,
                bot_id: input.bot_id.clone(),
                subject: BotLifecycleSubject::CreateChat { chat_id: chat_id.clone(), workspace_id: ws_id.clone() },
            })?;
            let mut inner = || -> Result<AppChat, BotApplicationError> {
                self.deps.capability_store.create_chat_policy(
                    &chat_id,
                    &input.bot_id,
                    &bot_policy.revision,
                    &snap.catalog,
                    &assert_cur,
                )?;
                op = self.advance(op.clone(), BotLifecycleStage::PolicyCommitted)?;
                let chat = self.deps.chat_store.create(
                    &chat_id,
                    &bot.name,
                    &ws_id,
                    &input.bot_id,
                    &ma.source_provider_id,
                    &ma.source_model_id,
                    &assert_cur,
                )?;
                op = self.advance(op.clone(), BotLifecycleStage::ChatCommitted)?;
                self.deps.lifecycle_journal.complete(&op_id, BotLifecycleStage::ChatCommitted)?;
                Ok(chat)
            };
            match inner() {
                Ok(chat) => Ok(chat),
                Err(err) => {
                    if self.deps.chat_store.get(&chat_id)?.is_some() {
                        self.reconcile_visible_commit(&op, || {
                            let committed = self.deps.chat_store.get(&chat_id)?;
                            let Some(c) = committed else {
                                return Err("The visible Bot chat does not match its committed operation.".into());
                            };
                            if c.bot_id.as_deref() != Some(input.bot_id.as_str())
                                || c.workspace_id.as_deref() != Some(ws_id.as_str())
                                || c.provider_id.as_deref() != Some(ma.source_provider_id.as_str())
                                || c.model.as_deref() != Some(ma.source_model_id.as_str())
                            {
                                return Err("The visible Bot chat does not match its committed operation.".into());
                            }
                            let p = self.deps.capability_store.get_chat_policy(&chat_id)?;
                            if p.bot_id != input.bot_id {
                                return Err("The visible Bot chat has the wrong access policy.".into());
                            }
                            Ok(())
                        })?;
                        return self
                            .deps
                            .chat_store
                            .get(&chat_id)?
                            .ok_or_else(|| "The visible Bot chat disappeared.".into());
                    }
                    let _ = (self.deps.capability_store.delete_chat_policy(&chat_id, &input.bot_id)).ok();
                    let _ = (self.deps.lifecycle_journal.rollback(&op_id, op.stage)).ok();
                    Err(err)
                }
            }
        })();
        if let Some(l) = lease {
            (l.release)();
        }
        res
    }

    /// Create or reopen the Bot's canonical persistent chat (`createChat`).
    pub fn create_chat(&self, input: &CreateBotChatInput) -> Result<AppChat, BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(&input.bot_id, || self.create_chat_under_mutation(input))
    }

    /// Get the canonical chat for `bot_id` (`getCanonicalChat`).
    pub fn get_canonical_chat(&self, bot_id: &str) -> Result<Option<AppChat>, BotApplicationError> {
        self.ensure_operational()?;
        let _ = self.active_bot(bot_id)?;
        let _ = self.deps.managed_workspace.resolve(bot_id)?;
        self.canonical_chat_for_bot(bot_id)
    }

    /// Copy chat reopens the canonical chat without duplication (`copyChat`).
    pub fn copy_chat(&self, bot_id: &str, source_chat_id: &str) -> Result<AppChat, BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(bot_id, || {
            let _ = self.active_bot(bot_id)?;
            let _ = self.deps.managed_workspace.resolve(bot_id)?;
            let Some(source) = self.deps.chat_store.get(source_chat_id)? else {
                return Err("This Bot chat is no longer available.".into());
            };
            if source.bot_id.as_deref() != Some(bot_id) {
                return Err("This Bot chat is no longer available.".into());
            }
            self.canonical_chat_for_bot(bot_id)?.ok_or_else(|| "This Bot chat is no longer available.".into())
        })
    }

    /// Refuse deleting either historical or persistent Bot chats (`deleteChat`).
    pub fn delete_chat(&self, bot_id: &str, chat_id: &str) -> Result<(), BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(bot_id, || {
            let _ = self.active_bot(bot_id)?;
            let Some(chat) = self.deps.chat_store.get(chat_id)? else {
                return Err("This Bot chat is no longer available.".into());
            };
            if chat.bot_id.as_deref() != Some(bot_id) {
                return Err("This Bot chat is no longer available.".into());
            }
            if self.canonical_chat_for_bot(bot_id)?.as_ref().map(|c| c.id.as_str()) != Some(chat.id.as_str()) {
                return Err(BotApplicationError::HistoricalChatReadOnly);
            }
            Err(BotApplicationError::PersistentChatDeletion)
        })
    }

    /// List chats for `bot_id` (`listChats`).
    pub fn list_chats(&self, bot_id: &str) -> Result<Vec<AppChat>, BotApplicationError> {
        self.ensure_operational()?;
        if self.deps.bot_store.get(bot_id)?.is_none() {
            return Err(BotApplicationError::MissingBot);
        }
        self.deps.chat_store.list_by_bot(bot_id)
    }

    fn capability_catalog_snapshot(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let retained_bindings: Vec<AppBotBinding> = match bot_id {
            None => Vec::new(),
            Some(bid) => {
                if self.deps.bot_store.get(bid)?.is_none() {
                    return Err(BotApplicationError::MissingBot);
                }
                self.deps.capability_store.get_bot_binding(bid)?.into_iter().collect()
            }
        };
        let retained_providers: Vec<AppRetainedProvider> = match bot_id {
            None => Vec::new(),
            Some(bid) => {
                let chat = self.canonical_chat_for_bot(bid)?;
                let mut rp = Self::retained_providers_for_chat(chat.as_ref());
                rp.extend(self.retained_vision_provider(bid)?);
                rp
            }
        };
        self.deps.catalog.snapshot(audience_id, bot_id, &retained_bindings, &retained_providers)
    }

    /// Safe public capability catalog projection (`capabilityCatalog`).
    pub fn capability_catalog(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
    ) -> Result<BotCapabilityCatalog, BotApplicationError> {
        self.ensure_operational()?;
        let mut snap = self.capability_catalog_snapshot(audience_id, bot_id)?;
        if let Some(bid) = bot_id
            && snap.catalog.skills_enabled == Some(false)
        {
            let chats = self.deps.chat_store.list_by_bot(bid)?;
            let mut skills: HashMap<String, crate::capability::shared::BotCapabilityOption> =
                snap.catalog.skills.iter().map(|s| (s.id.clone(), s.clone())).collect();
            for c in chats {
                let cp = self.deps.capability_store.get_chat_policy(&c.id)?;
                if cp.bot_id != bid || cp.mode != "custom" {
                    continue;
                }
                if let Some(ref custom) = cp.custom {
                    for sid in &custom.skill_ids {
                        skills.entry(sid.clone()).or_insert_with(|| crate::capability::shared::BotCapabilityOption {
                            id: sid.clone(),
                            label: "Saved skill".into(),
                            description: None,
                            available: false,
                        });
                    }
                }
            }
            let mut sorted: Vec<_> = skills.into_values().collect();
            sorted.sort_by(|a, b| a.id.cmp(&b.id));
            snap.catalog.skills = sorted;
        }
        Ok(snap.catalog)
    }

    /// Thinking levels for one catalog model (`modelThinkingLevels`).
    pub fn model_thinking_levels(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        provider_id: &str,
        model_id: &str,
    ) -> Result<Option<Vec<String>>, BotApplicationError> {
        self.ensure_operational()?;
        let Some(ref levels_for) = self.deps.model_thinking_levels else {
            return Ok(None);
        };
        let snap = self.capability_catalog_snapshot(audience_id, bot_id)?;
        let Some((_, src_p, models)) = snap.providers.iter().find(|(opt, _, _)| opt == provider_id) else {
            return Ok(None);
        };
        let Some((_, src_m, _)) = models.iter().find(|(opt, _, _)| opt == model_id) else {
            return Ok(None);
        };
        Ok(levels_for(src_p, src_m).ok())
    }

    /// Read current model selection (`modelSelection`).
    pub fn model_selection(
        &self,
        _audience_id: &str,
        bot_id: &str,
    ) -> Result<Option<(String, String)>, BotApplicationError> {
        self.ensure_operational()?;
        if self.deps.bot_store.get(bot_id)?.is_none() {
            return Err(BotApplicationError::MissingBot);
        }
        let Some(auth) = self.deps.capability_store.get_bot_model_authority(bot_id)? else {
            return Ok(None);
        };
        if let Some(chat) = self.canonical_chat_for_bot(bot_id)?
            && (chat.provider_id.as_deref() != Some(auth.source_provider_id.as_str())
                || chat.model.as_deref() != Some(auth.source_model_id.as_str()))
        {
            return Ok(None);
        }
        Ok(Some((auth.selection_provider_id, auth.selection_model_id)))
    }

    /// Update chat access (`updateChatAccess`).
    pub fn update_chat_access(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
        expected_revision: &str,
        access: &AppChatAccessUpdate,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        self.ensure_operational()?;
        self.run_bot_mutation(bot_id, || {
            let _ = self.active_bot(bot_id)?;
            let Some(chat) = self.deps.chat_store.get(chat_id)? else {
                return Err("This Bot chat is no longer available.".into());
            };
            if chat.bot_id.as_deref() != Some(bot_id) {
                return Err("This Bot chat is no longer available.".into());
            }
            if self.canonical_chat_for_bot(bot_id)?.as_ref().map(|c| c.id.as_str()) != Some(chat.id.as_str()) {
                return Err(BotApplicationError::HistoricalChatReadOnly);
            }
            self.with_fresh_inventory_lease(|assert_cur| {
                let retained = Self::retained_providers_for_chat(Some(&chat));
                let snap = self.deps.catalog.snapshot(audience_id, Some(bot_id), &[], &retained)?;
                let mut next = access.clone();
                next.catalog_revision = snap.catalog.revision.clone();
                assert_cur()?;
                self.deps.capability_store.update_chat_policy(
                    chat_id,
                    expected_revision,
                    &snap.catalog,
                    &next,
                    assert_cur,
                )
            })
        })
    }

    /// Authorize a retained chat handle (`authorizeRetainedChat`).
    pub fn authorize_retained_chat(&self, audience_id: &str, bot_id: &str, chat_id: &str, access: &str) -> bool {
        let check = || -> Result<bool, BotApplicationError> {
            self.ensure_operational()?;
            let Some(_bot) = self.deps.bot_store.get(bot_id)? else {
                return Ok(false);
            };
            let Some(chat) = self.deps.chat_store.get(chat_id)? else {
                return Ok(false);
            };
            if chat.bot_id.as_deref() != Some(bot_id) {
                return Ok(false);
            }
            self.deps.capability_store.assert_bot_authority_matches_identity(bot_id, false)?;
            let bp = self.deps.capability_store.get_bot_policy(bot_id)?;
            let cp = self.deps.capability_store.get_chat_policy(chat_id)?;
            if bp.bot_id != bot_id || cp.bot_id != bot_id || cp.chat_id != chat_id {
                return Ok(false);
            }
            if access == "read" {
                return Ok(true);
            }
            if self.canonical_chat_for_bot(bot_id)?.as_ref().map(|c| c.id.as_str()) != Some(chat_id) {
                return Ok(false);
            }
            let binding = if bp.access_mode == "custom" {
                let Some(b) = self.deps.capability_store.get_bot_binding(bot_id)? else {
                    return Ok(false);
                };
                vec![b]
            } else {
                Vec::new()
            };
            let snap = self.deps.catalog.snapshot_for_runtime(
                Some(bot_id),
                &binding,
                &Self::retained_providers_for_chat(Some(&chat)),
            )?;
            let release = self.deps.capability_store.admit(audience_id, bot_id, Some(chat_id), &snap)?;
            release();
            Ok(true)
        };
        check().unwrap_or(false)
    }

    /// Whether a Custom Bot lacks a connection (`botLacksConnection`).
    pub fn bot_lacks_connection(&self, bot_id: &str, source_id: &str) -> Result<bool, BotApplicationError> {
        self.ensure_operational()?;
        if self.deps.capability_store.get_bot_policy(bot_id)?.access_mode != "custom" {
            return Ok(false);
        }
        let binding = self.deps.capability_store.get_bot_binding(bot_id)?;
        Ok(!binding.as_ref().is_some_and(|b| b.connections.iter().any(|c| c.source_id == source_id)))
    }

    /// Grant one connected app to a Custom Bot (`grantBotConnection`).
    pub fn grant_bot_connection(
        &self,
        audience_id: &str,
        bot_id: &str,
        source_id: &str,
    ) -> Result<&'static str, BotApplicationError> {
        self.ensure_operational()?;
        let policy = self.deps.capability_store.get_bot_policy(bot_id)?;
        if policy.access_mode != "custom" {
            return Ok("already_allowed");
        }
        let chat = self.canonical_chat_for_bot(bot_id)?;
        let mut retained = Self::retained_providers_for_chat(chat.as_ref());
        retained.extend(self.retained_vision_provider(bot_id)?);
        let snap = self.deps.catalog.snapshot(audience_id, Some(bot_id), &[], &retained)?;
        let Some((_, opt_id, true)) = snap.connections.iter().find(|(s, _, _)| s == source_id) else {
            return Err("Connect this app in Aiden first.".into());
        };
        let mut custom = policy.custom.clone().ok_or("Missing custom selection.")?;
        if custom.connection_ids.iter().any(|id| id == opt_id) {
            return Ok("already_allowed");
        }
        custom.connection_ids.push(opt_id.clone());
        self.update_bot_access(&UpdateBotAccessInput {
            audience_id: audience_id.to_owned(),
            bot_id: bot_id.to_owned(),
            expected_revision: policy.revision,
            refuse_drifted_grants: Some(
                "Some of this Bot's access changed since you last saved it. Review it in the Bot's settings, then add this app there.".into(),
            ),
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: snap.catalog.revision,
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(custom),
                vision_model: None,
            },
        })?;
        Ok("added")
    }

    /// Grant a Bot persistent access to a folder (`grantBotFolder`).
    pub fn grant_bot_folder(
        &self,
        input: BotFolderGrantInput,
        owner_assert: Option<&dyn Fn() -> Result<(), BotApplicationError>>,
    ) -> Result<&'static str, BotApplicationError> {
        self.ensure_operational()?;
        let folders = self
            .deps
            .approved_folders
            .as_ref()
            .ok_or_else(|| BotApplicationError::Other("That folder can't be added right now.".into()))?
            .clone();
        let _fg = self.folder_inventory_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.recover_folder_grants(false)?;
        let prior = folders
            .journal()
            .list()
            .map_err(BotApplicationError::Other)?
            .into_iter()
            .find(|e| e.input.operation_id == input.operation_id);
        if let Some(ref p) = prior
            && p.input != input
        {
            return Err("That folder approval belongs to another request.".into());
        }
        if let Some(ref p) = prior
            && p.state == "committed"
        {
            let policy = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
            if p.result_revision.as_deref() != Some(policy.revision.as_str())
                || !self.folder_root_selected(&input.bot_id, &p.root_id)?
            {
                return Err(BotApplicationError::FolderGrantReplayStale(
                    "This Bot's access changed. The earlier folder approval is recorded; ask for access again.".into(),
                ));
            }
            if let Err(e) = self.validate_folder(&input, Some(&p.root_id)) {
                return Err(match e {
                    BotApplicationError::AccessRequestStale(msg) => BotApplicationError::FolderGrantReplayStale(msg),
                    other => other,
                });
            }
            return Ok("already_allowed");
        }

        self.with_fresh_inventory_lease(|lease_assert| {
            let assert_cur = || -> Result<(), BotApplicationError> {
                lease_assert()?;
                if let Some(f) = owner_assert {
                    f()?;
                }
                Ok(())
            };
            let _ = self.active_bot(&input.bot_id)?;
            let policy = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
            let require_policy = || -> Result<(), BotApplicationError> {
                let current = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
                if current.revision != input.expected_revision
                    || current.access_mode != "custom"
                    || current.custom.as_ref().is_none_or(|c| c.file_scope_ids.is_empty())
                {
                    return Err(BotApplicationError::AccessRequestStale(
                        "This Bot's access changed. Ask for access again.".into(),
                    ));
                }
                Ok(())
            };
            require_policy()?;
            let custom = policy.custom.clone().ok_or_else(|| {
                BotApplicationError::AccessRequestStale("This Bot's access changed. Ask for access again.".into())
            })?;
            self.validate_folder(&input, input.root_id.as_deref())?;
            let chat = self.canonical_chat_for_bot(&input.bot_id)?;
            let mut retained = Self::retained_providers_for_chat(chat.as_ref());
            retained.extend(self.retained_vision_provider(&input.bot_id)?);
            let snap = self.deps.catalog.snapshot(&input.audience_id, Some(&input.bot_id), &[], &retained)?;
            if snap.catalog.file_scopes.iter().any(|opt| {
                opt.kind == BotFileScopeKind::FullMac && custom.file_scope_ids.iter().any(|id| id == &opt.id)
            }) {
                return Err(BotApplicationError::AccessRequestStale(
                    "This Bot's access changed. Ask for access again.".into(),
                ));
            }
            let saved_binding = self.deps.capability_store.get_bot_binding(&input.bot_id)?;
            if saved_binding.as_ref().is_none_or(|sb| {
                self.deps
                    .catalog
                    .reconcile(sb, &input.audience_id, &input.bot_id, &snap)
                    .map(|s| s != "ready")
                    .unwrap_or(true)
            }) {
                return Err(BotApplicationError::Other(BOT_FOLDER_GRANT_DRIFT_MESSAGE.into()));
            }
            assert_cur()?;
            let root_id = input
                .root_id
                .clone()
                .unwrap_or_else(|| format!("root_{}", sha256_base64url(input.operation_id.as_bytes())));
            let mut record = BotFolderGrantRecord {
                input: input.clone(),
                root_id: root_id.clone(),
                owns_root: input.root_id.is_none(),
                state: "pending".into(),
                option_id: None,
                result_revision: None,
            };
            folders.journal().put(record.clone()).map_err(BotApplicationError::Other)?;

            let mut attempt = || -> Result<&'static str, BotApplicationError> {
                require_policy()?;
                self.validate_folder(&input, input.root_id.as_deref())?;
                assert_cur()?;
                if input.root_id.is_none() {
                    let added = folders.add(
                        &input.folder_path,
                        &input.operation_id,
                        &root_id,
                        &input.expected_identity,
                        &assert_cur,
                    )?;
                    if added.id != root_id {
                        return Err(BotApplicationError::AccessRequestStale(
                            "The approved folders changed. Ask for access again.".into(),
                        ));
                    }
                }
                require_policy()?;
                self.validate_folder(&input, Some(&root_id))?;
                assert_cur()?;
                let fresh = self.deps.catalog.snapshot(&input.audience_id, Some(&input.bot_id), &[], &retained)?;
                let Some((_, opt_id, _, true)) =
                    fresh.file_scopes.iter().find(|(sid, _, kind, _)| sid == &root_id && kind == "approved_location")
                else {
                    return Err("That folder can't be added right now.".into());
                };
                record.option_id = Some(opt_id.clone());
                folders.journal().put(record.clone()).map_err(BotApplicationError::Other)?;
                if custom.file_scope_ids.iter().any(|id| id == opt_id) {
                    folders
                        .journal()
                        .put(BotFolderGrantRecord {
                            state: "committed".into(),
                            result_revision: Some(policy.revision.clone()),
                            ..record.clone()
                        })
                        .map_err(BotApplicationError::Other)?;
                    return Ok("already_allowed");
                }
                let next_scopes =
                    next_bot_file_scope_ids(&custom.file_scope_ids, &fresh.catalog.file_scopes, opt_id, true);
                let mut next_custom = custom.clone();
                next_custom.file_scope_ids = next_scopes;
                let validate_guard = || -> Result<(), BotApplicationError> {
                    require_policy()?;
                    self.validate_folder(&input, Some(&root_id))?;
                    Ok(())
                };
                let updated = self.save_bot_access_unlocked(
                    &UpdateBotAccessInput {
                        audience_id: input.audience_id.clone(),
                        bot_id: input.bot_id.clone(),
                        expected_revision: input.expected_revision.clone(),
                        refuse_drifted_grants: Some(BOT_FOLDER_GRANT_DRIFT_MESSAGE.into()),
                        no_wider_than_full: false,
                        access: AppBotAccessUpdate {
                            access_mode: "custom".into(),
                            catalog_revision: fresh.catalog.revision,
                            confirmed_foreground: None,
                            web_search_enabled: None,
                            provider_id: None,
                            model_id: None,
                            custom: Some(next_custom),
                            vision_model: None,
                        },
                    },
                    Some((&assert_cur, &validate_guard)),
                )?;
                folders
                    .journal()
                    .put(BotFolderGrantRecord {
                        state: "committed".into(),
                        result_revision: Some(updated.revision),
                        ..record.clone()
                    })
                    .map_err(BotApplicationError::Other)?;
                Ok("added")
            };

            match attempt() {
                Ok(status) => Ok(status),
                Err(err) => {
                    if let Err(rec_err) = self.recover_folder_record(&record) {
                        self.st.lock().unwrap_or_else(|e| e.into_inner()).recovery_failure = Some(rec_err.to_string());
                        return Err(rec_err);
                    }
                    let recovered = folders
                        .journal()
                        .list()
                        .map_err(BotApplicationError::Other)?
                        .into_iter()
                        .find(|e| e.input.operation_id == input.operation_id);
                    if let Some(rec) = recovered
                        && rec.state == "committed"
                    {
                        let cur = self.deps.capability_store.get_bot_policy(&input.bot_id)?;
                        if rec.result_revision.as_deref() == Some(cur.revision.as_str())
                            && self.folder_root_selected(&input.bot_id, &rec.root_id)?
                        {
                            return Ok("added");
                        }
                    }
                    Err(err)
                }
            }
        })
    }

    /// Historical D approval receipts (`botFolderApprovalReceipts`).
    pub fn bot_folder_approval_receipts(
        &self,
        bot_id: Option<&str>,
        decision_id: Option<&str>,
    ) -> Result<Vec<BotFolderApprovalReceipt>, BotApplicationError> {
        self.ensure_operational()?;
        let Some(ref folders) = self.deps.approved_folders else {
            return Ok(Vec::new());
        };
        let records = folders.journal().list().map_err(BotApplicationError::Other)?;
        let active: HashSet<String> = self.deps.bot_store.list()?.into_iter().map(|b| b.id).collect();
        let deleting: HashSet<String> = self
            .deps
            .lifecycle_journal
            .list_pending()?
            .into_iter()
            .filter(|o| o.kind == BotLifecycleKind::DeleteBot)
            .map(|o| o.bot_id)
            .collect();
        let mut out = Vec::new();
        for rec in records {
            let Some(ref tally) = rec.input.approval_tally else {
                continue;
            };
            if rec.state != "committed"
                || rec.input.audience_id != "desktop:local"
                || !active.contains(&rec.input.bot_id)
                || deleting.contains(&rec.input.bot_id)
            {
                continue;
            }
            if bot_id.is_some_and(|b| b != rec.input.bot_id) || decision_id.is_some_and(|d| d != rec.input.operation_id)
            {
                continue;
            }
            out.push(BotFolderApprovalReceipt {
                bot_id: rec.input.bot_id,
                decision_id: rec.input.operation_id,
                path: rec.input.folder_path,
                authorization_fingerprint: tally.authorization_fingerprint.clone(),
                offered: tally.offered,
                decided_at: tally.decided_at,
                answer: "always".into(),
                source: "person".into(),
            });
        }
        Ok(out)
    }

    /// List folder rows for the Allowed list (`botFolderEntries`).
    pub fn bot_folder_entries(&self, bot_id: Option<&str>) -> Result<Vec<BotAllowedFolderEntry>, BotApplicationError> {
        self.ensure_operational()?;
        let Some(ref folders) = self.deps.approved_folders else {
            return Ok(Vec::new());
        };
        let _fg = self.folder_inventory_lock.lock().unwrap_or_else(|e| e.into_inner());
        let roots = folders.list()?;
        let home = folders.home_directory();
        let deleting: HashSet<String> = self
            .deps
            .lifecycle_journal
            .list_pending()?
            .into_iter()
            .filter(|o| o.kind == BotLifecycleKind::DeleteBot)
            .map(|o| o.bot_id)
            .collect();
        let mut out = Vec::new();
        for bot in self.deps.bot_store.list()? {
            if bot_id.is_some_and(|b| b != bot.id) || deleting.contains(&bot.id) {
                continue;
            }
            // A Bot with nothing saved is allowed nothing, and hides no other Bot's folders.
            let policy = self.saved_policy(&bot.id)?.filter(|policy| policy.access_mode == "custom");
            let Some(custom) = policy.and_then(|policy| policy.custom) else { continue };
            let binding = self.deps.capability_store.get_bot_binding(&bot.id)?;
            for scope in binding.iter().flat_map(|b| b.file_scopes.iter()) {
                if scope.kind != "approved_location" || !custom.file_scope_ids.iter().any(|id| id == &scope.option_id) {
                    continue;
                }
                let Some(root) = roots.iter().find(|r| r.id == scope.source_id) else {
                    continue;
                };
                let rp = Path::new(&root.folder_path);
                let place = if rp == home {
                    "~".to_owned()
                } else if let Ok(rel) = rp.strip_prefix(&home) {
                    format!("~/{}", rel.to_string_lossy().replace('\\', "/"))
                } else {
                    root.folder_path.clone()
                };
                let created_iso =
                    time::OffsetDateTime::from_unix_timestamp_nanos((root.created_at as i128) * 1_000_000)
                        .map(|dt| {
                            format!(
                                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                                dt.year(),
                                u8::from(dt.month()),
                                dt.day(),
                                dt.hour(),
                                dt.minute(),
                                dt.second(),
                                dt.millisecond()
                            )
                        })
                        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".into());
                out.push(BotAllowedFolderEntry {
                    kind: "folder".into(),
                    id: format!("folder_{}", root.id),
                    bot_id: bot.id.clone(),
                    what: format!("Folder · {}", sanitize_folder_display(&place)),
                    created_at: created_iso,
                });
            }
        }
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(out)
    }

    /// Revoke one Bot's binding to an approved folder (`revokeBotFolder`).
    pub fn revoke_bot_folder(
        &self,
        audience_id: &str,
        bot_id: &str,
        source_id: &str,
    ) -> Result<bool, BotApplicationError> {
        self.ensure_operational()?;
        if self.deps.approved_folders.is_none() {
            return Ok(false);
        }
        let _fg = self.folder_inventory_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.active_bot(bot_id)?;
        let policy = self.deps.capability_store.get_bot_policy(bot_id)?;
        if policy.access_mode != "custom" {
            return Ok(false);
        }
        let Some(ref custom) = policy.custom else {
            return Ok(false);
        };
        let binding = self.deps.capability_store.get_bot_binding(bot_id)?;
        let Some(scope) = binding.as_ref().and_then(|b| {
            b.file_scopes.iter().find(|s| {
                s.source_id == source_id
                    && s.kind == "approved_location"
                    && custom.file_scope_ids.iter().any(|id| id == &s.option_id)
            })
        }) else {
            return Ok(false);
        };
        let chat = self.canonical_chat_for_bot(bot_id)?;
        let mut retained = Self::retained_providers_for_chat(chat.as_ref());
        retained.extend(self.retained_vision_provider(bot_id)?);
        let snap = self.deps.catalog.snapshot(audience_id, Some(bot_id), &[], &retained)?;
        let mut next_custom = custom.clone();
        next_custom.file_scope_ids =
            next_bot_file_scope_ids(&custom.file_scope_ids, &snap.catalog.file_scopes, &scope.option_id, false);
        self.save_bot_access_unlocked(
            &UpdateBotAccessInput {
                audience_id: audience_id.to_owned(),
                bot_id: bot_id.to_owned(),
                expected_revision: policy.revision,
                refuse_drifted_grants: Some(BOT_FOLDER_GRANT_DRIFT_MESSAGE.into()),
                no_wider_than_full: false,
                access: AppBotAccessUpdate {
                    access_mode: "custom".into(),
                    catalog_revision: snap.catalog.revision,
                    confirmed_foreground: None,
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: Some(next_custom),
                    vision_model: None,
                },
            },
            None,
        )?;
        Ok(true)
    }

    /// Whether a desktop folder grant was committed (`botFolderGrantCommitted`).
    pub fn bot_folder_grant_committed(&self, bot_id: &str, operation_id: &str) -> Result<bool, BotApplicationError> {
        let Some(ref folders) = self.deps.approved_folders else {
            return Ok(false);
        };
        let records = folders.journal().list().map_err(BotApplicationError::Other)?;
        Ok(records.iter().any(|e| {
            e.input.operation_id == operation_id
                && e.input.bot_id == bot_id
                && e.input.audience_id == "desktop:local"
                && e.state == "committed"
        }))
    }

    /// Exact publication policy revision for a committed folder grant (`botFolderGrantPolicyRevision`).
    pub fn bot_folder_grant_policy_revision(
        &self,
        bot_id: &str,
        operation_id: &str,
    ) -> Result<String, BotApplicationError> {
        let Some(ref folders) = self.deps.approved_folders else {
            return Err("This Bot's access changed. Ask for access again.".into());
        };
        let records = folders.journal().list().map_err(BotApplicationError::Other)?;
        let rec = records
            .into_iter()
            .find(|e| e.input.operation_id == operation_id && e.input.bot_id == bot_id && e.state == "committed");
        let policy = self.deps.capability_store.get_bot_policy(bot_id)?;
        let Some(r) = rec else {
            return Err("This Bot's access changed. Ask for access again.".into());
        };
        if r.result_revision.as_deref() != Some(policy.revision.as_str())
            || !self.folder_root_selected(bot_id, &r.root_id)?
        {
            return Err("This Bot's access changed. Ask for access again.".into());
        }
        Ok(policy.revision)
    }
}

// ---------------------------------------------------------------------------
// Real `AppCapabilityStorePort` adapter over `BotCapabilityStore`
// ---------------------------------------------------------------------------

fn map_capability_error(error: CapabilityError) -> BotApplicationError {
    match error {
        CapabilityError::Unavailable(msg) | CapabilityError::CommitUncertain(msg) => {
            BotApplicationError::CapabilityUnavailable(msg)
        }
        CapabilityError::RevisionConflict(current_revision) | CapabilityError::CatalogConflict(current_revision) => {
            BotApplicationError::RevisionConflict { current_revision }
        }
        other => BotApplicationError::Other(other.to_string()),
    }
}

fn project_bot_access_view(view: BotAccessView) -> AppBotAccessView {
    AppBotAccessView {
        bot_id: view.bot_id,
        access_mode: view.access_mode,
        revision: view.revision,
        policy_epoch: view.policy_epoch,
        summary: view.summary,
        custom: view.custom,
    }
}

fn project_chat_access_view(view: BotChatAccessView) -> AppChatAccessView {
    AppChatAccessView {
        bot_id: view.bot_id,
        chat_id: view.chat_id,
        mode: view.mode,
        revision: view.revision,
        bot_policy_revision: view.bot_policy_revision,
        summary: view.summary,
        custom: view.custom,
    }
}

fn project_model_authority(authority: StoredBotModelAuthority) -> AppModelAuthority {
    AppModelAuthority {
        selection_provider_id: authority.selection.provider_id,
        selection_model_id: authority.selection.model_id,
        source_provider_id: authority.binding.source_provider_id,
        source_model_id: authority.binding.source_model_id,
    }
}

fn serialize_bot_access_update(access: &AppBotAccessUpdate) -> Result<Value, BotApplicationError> {
    let mut map = serde_json::Map::new();
    map.insert("accessMode".into(), Value::String(access.access_mode.clone()));
    map.insert("catalogRevision".into(), Value::String(access.catalog_revision.clone()));
    if access.access_mode == "full" {
        if let Some(confirmed) = access.confirmed_foreground {
            map.insert("confirmedForeground".into(), Value::Bool(confirmed));
        }
        if let Some(web_search) = access.web_search_enabled {
            map.insert("webSearchEnabled".into(), Value::Bool(web_search));
        }
        if let Some(provider_id) = &access.provider_id {
            map.insert("providerId".into(), Value::String(provider_id.clone()));
        }
        if let Some(model_id) = &access.model_id {
            map.insert("modelId".into(), Value::String(model_id.clone()));
        }
    } else if let Some(custom) = &access.custom {
        map.insert(
            "custom".into(),
            serde_json::to_value(custom).map_err(|e| BotApplicationError::Other(e.to_string()))?,
        );
    }
    if let Some(vision_model) = &access.vision_model {
        let chosen = vision_model
            .as_ref()
            .map(|(provider_id, model_id)| serde_json::json!({ "providerId": provider_id, "modelId": model_id }));
        map.insert("visionModel".into(), chosen.unwrap_or(Value::Null));
    }
    Ok(Value::Object(map))
}

fn serialize_chat_access_update(access: &AppChatAccessUpdate) -> Result<Value, BotApplicationError> {
    let mut map = serde_json::Map::new();
    map.insert("mode".into(), Value::String(access.mode.clone()));
    map.insert("catalogRevision".into(), Value::String(access.catalog_revision.clone()));
    map.insert("expectedBotPolicyRevision".into(), Value::String(access.expected_bot_policy_revision.clone()));
    if let Some(custom) = &access.custom {
        map.insert(
            "custom".into(),
            serde_json::to_value(custom).map_err(|e| BotApplicationError::Other(e.to_string()))?,
        );
    }
    Ok(Value::Object(map))
}

fn resolve_provider_model_binding(
    access: &AppBotAccessUpdate,
    snapshot: Option<&BotCapabilityCatalogSnapshot>,
) -> Result<Option<BoundBotProviderModel>, BotApplicationError> {
    if access.access_mode != "full" {
        return Ok(None);
    }
    let (Some(provider_id), Some(model_id)) = (access.provider_id.as_deref(), access.model_id.as_deref()) else {
        return Ok(None);
    };
    let Some(full_snapshot) = snapshot else {
        return Err(BotApplicationError::CapabilityUnavailable(
            "Bot capability catalog snapshot is required to bind a provider model.".into(),
        ));
    };
    bind_bot_provider_model(&BindBotProviderModelInput {
        provider_id,
        model_id,
        catalog_revision: &access.catalog_revision,
        snapshot: full_snapshot,
        require_images: None,
    })
    .map(Some)
    .map_err(map_capability_error)
}

/// Real `AppCapabilityStorePort` adapter backed by a durable `BotCapabilityStore`.
#[derive(Clone)]
pub struct BotCapabilityStoreAppPort {
    store: Arc<BotCapabilityStore>,
}

impl BotCapabilityStoreAppPort {
    /// Wrap a durable `BotCapabilityStore` as an `AppCapabilityStorePort`.
    pub fn new(store: Arc<BotCapabilityStore>) -> Self {
        Self { store }
    }

    /// Borrow the underlying `BotCapabilityStore`.
    pub fn store(&self) -> &Arc<BotCapabilityStore> {
        &self.store
    }
}

/// The caller's fence, run inside a store commit. The store only knows its own error type, so the
/// fence's typed refusal (a lost inventory lease is retried, a stale request is not) is kept here.
struct TypedFence<'a> {
    check: &'a dyn Fn() -> Result<(), BotApplicationError>,
    refused: std::cell::RefCell<Option<BotApplicationError>>,
}

impl<'a> TypedFence<'a> {
    fn new(check: &'a dyn Fn() -> Result<(), BotApplicationError>) -> Self {
        Self { check, refused: std::cell::RefCell::new(None) }
    }

    fn check(&self) -> Result<(), CapabilityError> {
        (self.check)().map_err(|error| {
            let message = error.to_string();
            self.refused.replace(Some(error));
            CapabilityError::Message(message)
        })
    }

    /// The fence's own refusal when it made the store stop, or the store's error.
    fn error(&self, error: CapabilityError) -> BotApplicationError {
        match self.refused.take() {
            Some(refused) if !matches!(error, CapabilityError::CommitUncertain(_)) => refused,
            _ => map_capability_error(error),
        }
    }
}

impl AppCapabilityStorePort for BotCapabilityStoreAppPort {
    fn initialize(&self) -> Result<(), BotApplicationError> {
        self.store.initialize().map_err(map_capability_error)
    }

    fn notice_status(&self, audience_id: &str) -> Result<BotNoticeStatus, BotApplicationError> {
        self.store.notice_status(audience_id).map_err(map_capability_error)
    }

    fn acknowledge_notice(&self, audience_id: &str, decision: &str) -> Result<BotNoticeStatus, BotApplicationError> {
        let ack = serde_json::json!({
            "version": BOT_FULL_ACCESS_NOTICE_VERSION,
            "decision": decision,
        });
        self.store
            .acknowledge_notice(audience_id, &ack, None, decision == "keep_review_first")
            .map_err(map_capability_error)
    }

    fn revoke_notice_audience(&self, audience_id: &str) -> Result<bool, BotApplicationError> {
        self.store.revoke_notice_audience(audience_id).map_err(map_capability_error)
    }

    fn audit_bot_inventory(&self, bot_ids: &[String]) -> Result<AppInventoryAudit, BotApplicationError> {
        let audit = self.store.audit_bot_inventory(bot_ids).map_err(map_capability_error)?;
        Ok(AppInventoryAudit {
            complete: audit.complete,
            missing_bot_ids: audit.missing_bot_ids,
            orphaned_bot_ids: audit.orphaned_bot_ids,
        })
    }

    fn migrate_legacy_bots_to_full(
        &self,
        bot_ids: &[String],
        chats: &[(String, String)],
        catalog_revision: &str,
    ) -> Result<(), BotApplicationError> {
        self.store
            .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
                bot_ids,
                archived_bot_ids: None,
                chats: Some(chats),
                catalog_revision,
                confirmed_explicit_full: true,
            })
            .map(|_| ())
            .map_err(map_capability_error)
    }

    fn get_bot_policy(&self, bot_id: &str) -> Result<AppBotAccessView, BotApplicationError> {
        self.store.get_bot_policy(bot_id).map(project_bot_access_view).map_err(map_capability_error)
    }

    fn get_bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        self.store.get_bot_web_search_enabled(bot_id).map_err(map_capability_error)
    }

    fn assert_bot_authority_matches_identity(&self, bot_id: &str, archived: bool) -> Result<(), BotApplicationError> {
        self.store.assert_bot_authority_matches_identity(bot_id, archived).map_err(map_capability_error)
    }

    fn delete_bot_authority(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        self.store.delete_bot_authority(bot_id).map_err(map_capability_error)
    }

    fn get_bot_binding(&self, bot_id: &str) -> Result<Option<AppBotBinding>, BotApplicationError> {
        match self.store.get_bot_binding(bot_id).map_err(map_capability_error)? {
            Some(bound) => AppBotBinding::from_bound(&bound).map(Some),
            None => Ok(None),
        }
    }

    fn get_bot_model_authority(&self, bot_id: &str) -> Result<Option<AppModelAuthority>, BotApplicationError> {
        self.store
            .get_bot_model_authority(bot_id)
            .map(|opt| opt.map(project_model_authority))
            .map_err(map_capability_error)
    }

    fn get_bot_vision_model_authority(&self, bot_id: &str) -> Result<Option<AppModelAuthority>, BotApplicationError> {
        self.store
            .get_bot_vision_model_authority(bot_id)
            .map(|opt| opt.map(project_model_authority))
            .map_err(map_capability_error)
    }

    fn assert_authority_bindings_current(
        &self,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<(), BotApplicationError> {
        let Some(full_snapshot) = snapshot.full_snapshot.as_ref() else {
            return Err(BotApplicationError::CapabilityUnavailable(
                "Bot capability catalog snapshot is required to verify bindings.".into(),
            ));
        };
        self.store
            .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
                bot_id,
                chat_id: None,
                snapshot: full_snapshot,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .map(|_| ())
            .map_err(map_capability_error)
    }

    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: Option<&str>,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<Box<dyn FnOnce()>, BotApplicationError> {
        let admission = self
            .store
            .admit(&BotCapabilityAdmitInput {
                audience_id,
                bot_id,
                chat_id,
                snapshot: snapshot.full_snapshot.as_ref(),
                skills_enabled: None,
                routine_model_grant: None,
            })
            .map_err(map_capability_error)?;
        Ok(Box::new(move || {
            admission.lease.release();
        }))
    }

    fn create_bot_policy(
        &self,
        bot_id: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        _model_binding: Option<(&str, &str)>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        let access_json = serialize_bot_access_update(access)?;
        let bound = match binding {
            Some(b) => b.to_bound()?,
            None => None,
        };
        // No snapshot here: a chosen model cannot be bound, so it is refused instead of dropped.
        let provider_binding = resolve_provider_model_binding(access, None)?;
        let vision_binding = resolve_vision_model_binding(access, None)?;
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id,
                catalog,
                access: &access_json,
                binding: bound.as_ref(),
                model_binding: provider_binding.as_ref(),
                vision_model_binding: vision_binding.as_ref(),
                assert_current: Some(&fence),
            })
            .map(project_bot_access_view)
            .map_err(|e| typed.error(e))
    }

    fn create_bot_policy_with_snapshot(
        &self,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        _model_binding: Option<(&str, &str)>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        let access_json = serialize_bot_access_update(access)?;
        let bound = match binding {
            Some(b) => b.to_bound()?,
            None => None,
        };
        let provider_binding = resolve_provider_model_binding(access, snapshot.full_snapshot.as_ref())?;
        let vision_binding = resolve_vision_model_binding(access, snapshot.full_snapshot.as_ref())?;
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id,
                catalog: &snapshot.catalog,
                access: &access_json,
                binding: bound.as_ref(),
                model_binding: provider_binding.as_ref(),
                vision_model_binding: vision_binding.as_ref(),
                assert_current: Some(&fence),
            })
            .map(project_bot_access_view)
            .map_err(|e| typed.error(e))
    }

    fn update_bot_policy(
        &self,
        bot_id: &str,
        expected_revision: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        _model_binding: Option<(&str, &str)>,
        canonical_chat_id: Option<&str>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        let access_json = serialize_bot_access_update(access)?;
        let bound = match binding {
            Some(b) => b.to_bound()?,
            None => None,
        };
        // No snapshot here: a chosen model cannot be bound, so it is refused instead of dropped.
        let provider_binding = resolve_provider_model_binding(access, None)?;
        let vision_binding = resolve_vision_model_binding(access, None)?;
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .update_bot_policy(&StoreUpdateBotPolicyInput {
                bot_id,
                expected_revision,
                catalog,
                access: &access_json,
                binding: bound.as_ref(),
                model_binding: provider_binding.as_ref(),
                vision_model_binding: vision_binding.as_ref(),
                canonical_chat_id,
                assert_current: Some(&fence),
            })
            .map(project_bot_access_view)
            .map_err(|e| typed.error(e))
    }

    fn update_bot_policy_with_snapshot(
        &self,
        bot_id: &str,
        expected_revision: &str,
        snapshot: &AppCatalogSnapshot,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        _model_binding: Option<(&str, &str)>,
        canonical_chat_id: Option<&str>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        let access_json = serialize_bot_access_update(access)?;
        let bound = match binding {
            Some(b) => b.to_bound()?,
            None => None,
        };
        let provider_binding = resolve_provider_model_binding(access, snapshot.full_snapshot.as_ref())?;
        let vision_binding = resolve_vision_model_binding(access, snapshot.full_snapshot.as_ref())?;
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .update_bot_policy(&StoreUpdateBotPolicyInput {
                bot_id,
                expected_revision,
                catalog: &snapshot.catalog,
                access: &access_json,
                binding: bound.as_ref(),
                model_binding: provider_binding.as_ref(),
                vision_model_binding: vision_binding.as_ref(),
                canonical_chat_id,
                assert_current: Some(&fence),
            })
            .map(project_bot_access_view)
            .map_err(|e| typed.error(e))
    }

    fn get_chat_policy(&self, chat_id: &str) -> Result<AppChatAccessView, BotApplicationError> {
        self.store.get_chat_policy(chat_id).map(project_chat_access_view).map_err(map_capability_error)
    }

    fn create_chat_policy(
        &self,
        chat_id: &str,
        bot_id: &str,
        expected_bot_policy_revision: &str,
        catalog: &BotCapabilityCatalog,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .create_chat_policy(&StoreCreateChatPolicyInput {
                chat_id,
                bot_id,
                expected_bot_policy_revision,
                catalog,
                custom: None,
                assert_current: Some(&fence),
            })
            .map(project_chat_access_view)
            .map_err(|e| typed.error(e))
    }

    fn update_chat_policy(
        &self,
        chat_id: &str,
        expected_revision: &str,
        catalog: &BotCapabilityCatalog,
        access: &AppChatAccessUpdate,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        let access_json = serialize_chat_access_update(access)?;
        let typed = TypedFence::new(assert_current);
        let fence = || typed.check();
        self.store
            .update_chat_policy(&StoreUpdateChatPolicyInput {
                chat_id,
                expected_revision,
                catalog,
                access: &access_json,
                assert_current: Some(&fence),
            })
            .map(project_chat_access_view)
            .map_err(|e| typed.error(e))
    }

    fn copy_chat_policy(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        bot_id: &str,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        self.store
            .copy_chat_policy(source_chat_id, target_chat_id, bot_id)
            .map(project_chat_access_view)
            .map_err(map_capability_error)
    }

    fn delete_chat_policy(&self, chat_id: &str, bot_id: &str) -> Result<bool, BotApplicationError> {
        self.store.delete_chat_policy(chat_id, bot_id).map_err(map_capability_error)
    }

    fn rollback_uncommitted_bot_policy(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        self.store.rollback_uncommitted_bot_policy(bot_id, false).map_err(map_capability_error)
    }

    fn invalidate_bot_authority(&self, bot_id: &str) {
        drop(self.store.invalidate_bot_authority(bot_id));
    }

    fn invalidate_chat_authority(&self, bot_id: &str, chat_id: &str) {
        drop(self.store.invalidate_chat_authority(bot_id, chat_id));
    }
}
