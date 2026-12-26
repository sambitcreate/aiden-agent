//! Bot capability policy state model and editor: `main/services/bot-capability-store-core.ts`.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::capability::bindings::{
    BotCapabilityBindingDriftError, BotCapabilityDriftGroup, BotCapabilityDriftIssue, BoundBotCustomSelection,
    BoundBotProviderModel, assert_bound_bot_custom_selection_current, assert_bound_bot_provider_model_current,
    bot_custom_selection_drift, bound_bot_custom_selection_fingerprint, bound_bot_provider_model_fingerprint,
    clone_bound_bot_custom_selection, clone_bound_bot_provider_model, parse_bound_bot_custom_selection,
    parse_bound_bot_provider_model, refresh_bound_bot_provider_model,
};
use crate::capability::catalog_core::BotCapabilityCatalogSnapshot;
use crate::capability::errors::BotCapabilityUnavailableError;
use crate::capability::shared::{
    BOT_CAPABILITY_STORE_VERSION, BOT_FULL_ACCESS_NOTICE_VERSION, BotAccessUpdate, BotAccessView, BotCapabilityCatalog,
    BotChatAccessUpdate, BotChatAccessView, BotCustomSelection, BotFileScopeOption, BotModelSelection,
    BotNoticeDecision, BotNoticeStatus, CapResult, CapabilityError, SelectionValidationOptions, assert_bot_identity,
    assert_bot_revision, bot_access_summaries, bot_custom_selection_is_subset, bot_custom_selection_narrows,
    bot_custom_selections_equal, clone_bot_custom_selection, intersect_bot_custom_selections, is_path_safe_id, limits,
    parse_bot_access_update, parse_bot_chat_access_update, parse_bot_custom_selection,
    parse_bot_notice_acknowledgement, validate_selection_against_catalog, validate_vision_selection_against_catalog,
};
use crate::routine_models::{BotRoutineModelGrant, inspect_bot_routine_model_grant};

const MAX_DATE_MILLISECONDS: i64 = 8_640_000_000_000_000;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MAX_INCARNATIONS_PER_NAMESPACE: usize = 4_096;

/// `BotCapabilityAuthorityStatus` values.
pub const AUTHORITY_ACTIVE: &str = "active";
/// Archived authority status.
pub const AUTHORITY_ARCHIVED: &str = "archived";

/// `BotCapabilityIncarnationNamespace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotCapabilityIncarnationNamespace {
    /// Providers.
    Provider,
    /// MCP connections.
    Mcp,
    /// Skills.
    Skill,
}

impl BotCapabilityIncarnationNamespace {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Mcp => "mcp",
            Self::Skill => "skill",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "provider" => Some(Self::Provider),
            "mcp" => Some(Self::Mcp),
            "skill" => Some(Self::Skill),
            _ => None,
        }
    }
}

/// `BotCapabilityIncarnationInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityIncarnationInput {
    /// The resource source id.
    pub source_id: String,
    /// The credential signature.
    pub credential_signature: String,
}

/// `BotCapabilityIncarnation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityIncarnation {
    /// The resource source id.
    pub source_id: String,
    /// The resource incarnation token.
    pub resource_incarnation: String,
    /// The credential incarnation token.
    pub credential_incarnation: String,
}

/// `StoredBotCapabilityIncarnation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotCapabilityIncarnation {
    /// Inventory partition.
    pub partition: String,
    /// The resource source id.
    pub source_id: String,
    /// Resource incarnation token.
    pub resource_incarnation: String,
    /// Credential signature.
    pub credential_signature: String,
    /// Credential incarnation token.
    pub credential_incarnation: String,
    /// Whether the resource was present at last reconcile.
    pub present: bool,
}

/// `StoredBotCapabilityIncarnations`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredBotCapabilityIncarnations {
    /// Providers.
    pub provider: Vec<StoredBotCapabilityIncarnation>,
    /// MCP connections.
    pub mcp: Vec<StoredBotCapabilityIncarnation>,
    /// Skills.
    pub skill: Vec<StoredBotCapabilityIncarnation>,
}

impl StoredBotCapabilityIncarnations {
    fn namespace_mut(
        &mut self,
        namespace: BotCapabilityIncarnationNamespace,
    ) -> &mut Vec<StoredBotCapabilityIncarnation> {
        match namespace {
            BotCapabilityIncarnationNamespace::Provider => &mut self.provider,
            BotCapabilityIncarnationNamespace::Mcp => &mut self.mcp,
            BotCapabilityIncarnationNamespace::Skill => &mut self.skill,
        }
    }
}

/// `StoredBotModelAuthority`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotModelAuthority {
    /// Public selection.
    pub selection: BotModelSelection,
    /// Exact private binding.
    pub binding: BoundBotProviderModel,
}

/// `StoredBotCapabilityPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotCapabilityPolicy {
    /// Bot id.
    pub bot_id: String,
    /// `active` or `archived`.
    pub authority_status: String,
    /// `full` or `custom`.
    pub access_mode: String,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Policy epoch.
    pub policy_epoch: i64,
    /// Revision.
    pub revision: String,
    /// Revision sequence.
    pub revision_sequence: i64,
    /// Created timestamp (ms).
    pub created_at: i64,
    /// Updated timestamp (ms).
    pub updated_at: i64,
    /// Companion vision model authority.
    pub vision_model: Option<StoredBotModelAuthority>,
    /// Full access Web Search grant.
    pub web_search_enabled: Option<bool>,
    /// Full access model authority.
    pub model: Option<StoredBotModelAuthority>,
    /// Custom access selection.
    pub custom: Option<BotCustomSelection>,
    /// Custom access exact binding.
    pub binding: Option<BoundBotCustomSelection>,
}

impl StoredBotCapabilityPolicy {
    /// Whether this policy is full access.
    pub fn is_full(&self) -> bool {
        self.access_mode == "full"
    }

    /// Whether this policy is custom access.
    pub fn is_custom(&self) -> bool {
        self.access_mode == "custom"
    }

    /// Web Search enabled flag (false unless full with explicit grant).
    pub fn web_search_enabled(&self) -> bool {
        self.web_search_enabled == Some(true)
    }

    /// The custom selection when custom.
    pub fn custom_selection(&self) -> Option<&BotCustomSelection> {
        self.custom.as_ref()
    }

    /// The binding when custom.
    pub fn custom_binding(&self) -> Option<&BoundBotCustomSelection> {
        self.binding.as_ref()
    }
}

/// `StoredBotChatCapabilityPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotChatCapabilityPolicy {
    /// Chat id.
    pub chat_id: String,
    /// Bot id.
    pub bot_id: String,
    /// `inherit` or `custom`.
    pub mode: String,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Policy epoch.
    pub policy_epoch: i64,
    /// Revision.
    pub revision: String,
    /// Revision sequence.
    pub revision_sequence: i64,
    /// Created timestamp.
    pub created_at: i64,
    /// Updated timestamp.
    pub updated_at: i64,
    /// Custom selection when custom.
    pub custom: Option<BotCustomSelection>,
}

impl StoredBotChatCapabilityPolicy {
    /// Whether this chat policy is custom.
    pub fn is_custom(&self) -> bool {
        self.mode == "custom"
    }
}

/// `StoredBotNoticeAcceptance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotNoticeAcceptance {
    /// Main-owned audience id.
    pub audience_id: String,
    /// Notice version.
    pub version: String,
    /// Decision.
    pub decision: BotNoticeDecision,
    /// Accepted timestamp.
    pub accepted_at: i64,
    /// Revision.
    pub revision: String,
    /// Revision sequence.
    pub revision_sequence: i64,
}

/// `StoredBotLegacyMigration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBotLegacyMigration {
    /// Completed timestamp.
    pub completed_at: i64,
    /// Revision.
    pub revision: String,
    /// Revision sequence.
    pub revision_sequence: i64,
}

/// `BotCapabilityState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityState {
    /// Version (3).
    pub version: i64,
    /// Monotonic commit sequence.
    pub sequence: i64,
    /// Bot policies.
    pub policies: Vec<StoredBotCapabilityPolicy>,
    /// Chat reductions.
    pub chats: Vec<StoredBotChatCapabilityPolicy>,
    /// Notice acceptances.
    pub notices: Vec<StoredBotNoticeAcceptance>,
    /// Incarnation history.
    pub incarnations: StoredBotCapabilityIncarnations,
    /// Legacy migration marker.
    pub legacy_migration: Option<StoredBotLegacyMigration>,
    /// Private routine model authority document.
    pub routine_models: Option<String>,
    /// Private peer messaging authority document.
    pub peer_messaging: Option<String>,
    /// Private URL watch authority document.
    pub url_watch_authority: Option<String>,
}

/// `BotCapabilityRevisionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotCapabilityRevisionKind {
    /// Policy.
    Policy,
    /// Chat.
    Chat,
    /// Notice.
    Notice,
    /// Migration.
    Migration,
}

impl BotCapabilityRevisionKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Chat => "chat",
            Self::Notice => "notice",
            Self::Migration => "migration",
        }
    }
}

/// `BotCapabilityCoreDependencies`.
#[derive(Clone)]
pub struct BotCapabilityCoreDependencies {
    /// Clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Revision minter.
    pub mint_revision: Arc<dyn Fn(BotCapabilityRevisionKind, i64) -> String + Send + Sync>,
    /// Incarnation token minter.
    pub mint_incarnation: Arc<dyn Fn() -> String + Send + Sync>,
}

impl BotCapabilityCoreDependencies {
    /// Construct from closures.
    pub fn new(
        now: impl Fn() -> i64 + Send + Sync + 'static,
        mint_revision: impl Fn(BotCapabilityRevisionKind, i64) -> String + Send + Sync + 'static,
        mint_incarnation: impl Fn() -> String + Send + Sync + 'static,
    ) -> Self {
        Self {
            now: Arc::new(now),
            mint_revision: Arc::new(mint_revision),
            mint_incarnation: Arc::new(mint_incarnation),
        }
    }
}

fn unavailable(message: &str) -> CapabilityError {
    CapabilityError::Unavailable(message.to_owned())
}

fn unavailable_default() -> CapabilityError {
    CapabilityError::Unavailable(BotCapabilityUnavailableError::new().message)
}

fn is_exact_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_incarnation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'/' | b'+' | b'-'))
}

fn is_incarnation_token(value: &str) -> bool {
    value.len() == 43 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn safe_integer(value: &Value, minimum: i64) -> bool {
    value.as_i64().is_some_and(|n| n >= minimum && n <= MAX_SAFE_INTEGER)
}

fn safe_timestamp(value: &Value) -> bool {
    safe_integer(value, 0) && value.as_i64().is_some_and(|n| n <= MAX_DATE_MILLISECONDS)
}

fn has_exact_keys(map: &Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    for key in map.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return false;
        }
    }
    required.iter().all(|key| map.contains_key(*key))
}

fn parse_incarnation_token(value: Option<&Value>) -> CapResult<String> {
    match value.and_then(Value::as_str) {
        Some(text) if is_incarnation_token(text) => Ok(text.to_owned()),
        _ => Err(unavailable("Bot capability incarnation token is invalid.")),
    }
}

fn parse_incarnation_namespace(value: Option<&Value>) -> CapResult<Vec<StoredBotCapabilityIncarnation>> {
    let Some(Value::Array(items)) = value else {
        return Err(unavailable("Bot capability incarnation storage is invalid."));
    };
    if items.len() > MAX_INCARNATIONS_PER_NAMESPACE {
        return Err(unavailable("Bot capability incarnation storage exceeds its bound."));
    }
    let mut seen = BTreeSet::new();
    let mut previous_key: Option<String> = None;
    let mut out = Vec::with_capacity(items.len());
    for candidate in items {
        let Some(map) = candidate.as_object() else {
            return Err(unavailable("Bot capability incarnation storage contains an invalid entry."));
        };
        let keys =
            ["partition", "sourceId", "resourceIncarnation", "credentialSignature", "credentialIncarnation", "present"];
        if !has_exact_keys(map, &keys, &[]) {
            return Err(unavailable("Bot capability incarnation storage contains an invalid entry."));
        }
        let partition = map.get("partition").and_then(Value::as_str).unwrap_or("");
        let source_id = map.get("sourceId").and_then(Value::as_str).unwrap_or("");
        let signature = map.get("credentialSignature").and_then(Value::as_str).unwrap_or("");
        let valid = is_incarnation_id(partition)
            && is_incarnation_id(source_id)
            && is_exact_hash(signature)
            && map.get("present").is_some_and(Value::is_boolean);
        if !valid {
            return Err(unavailable("Bot capability incarnation storage contains an invalid entry."));
        }
        let key = format!("{partition}\0{source_id}");
        if !seen.insert(key.clone()) || previous_key.as_deref().is_some_and(|prev| prev >= key.as_str()) {
            return Err(unavailable("Bot capability incarnation storage is duplicate or non-canonical."));
        }
        previous_key = Some(key);
        out.push(StoredBotCapabilityIncarnation {
            partition: partition.to_owned(),
            source_id: source_id.to_owned(),
            resource_incarnation: parse_incarnation_token(map.get("resourceIncarnation"))?,
            credential_signature: signature.to_owned(),
            credential_incarnation: parse_incarnation_token(map.get("credentialIncarnation"))?,
            present: map.get("present").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    Ok(out)
}

fn parse_incarnations(value: Option<&Value>) -> CapResult<StoredBotCapabilityIncarnations> {
    let Some(map) = value.and_then(Value::as_object) else {
        return Err(unavailable("Bot capability incarnation storage is invalid."));
    };
    if !has_exact_keys(map, &["provider", "mcp", "skill"], &[]) {
        return Err(unavailable("Bot capability incarnation storage is invalid."));
    }
    Ok(StoredBotCapabilityIncarnations {
        provider: parse_incarnation_namespace(map.get("provider"))?,
        mcp: parse_incarnation_namespace(map.get("mcp"))?,
        skill: parse_incarnation_namespace(map.get("skill"))?,
    })
}

fn assert_notice_audience(value: &str) -> CapResult<String> {
    if !is_path_safe_id(value, limits::CHAT_ID_CHARS) {
        return Err(unavailable("Invalid Bot notice audience identity."));
    }
    Ok(value.to_owned())
}

fn parse_revision(map: &Map<String, Value>, state_sequence: i64) -> CapResult<(String, i64)> {
    let sequence = map.get("revisionSequence").and_then(Value::as_i64);
    let Some(sequence) = sequence.filter(|v| *v >= 1 && *v <= state_sequence && *v <= MAX_SAFE_INTEGER) else {
        return Err(unavailable("Bot access revision history is invalid."));
    };
    let revision = assert_bot_revision(map.get("revision").and_then(Value::as_str).unwrap_or(""), "revision")
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    Ok((revision, sequence))
}

fn parse_stored_model_authority(value: &Value) -> CapResult<StoredBotModelAuthority> {
    let Some(map) = value.as_object() else {
        return Err(unavailable("Bot model authority storage is invalid."));
    };
    if !has_exact_keys(map, &["selection", "binding"], &[]) {
        return Err(unavailable("Bot model authority storage is invalid."));
    }
    let Some(selection) = map.get("selection").and_then(Value::as_object) else {
        return Err(unavailable("Bot model authority storage is invalid."));
    };
    if !has_exact_keys(selection, &["providerId", "modelId"], &[]) {
        return Err(unavailable("Bot model selection storage is invalid."));
    }
    let provider_id = selection.get("providerId").and_then(Value::as_str).unwrap_or("");
    let model_id = selection.get("modelId").and_then(Value::as_str).unwrap_or("");
    if !is_path_safe_id(provider_id, limits::OPAQUE_ID_CHARS) || !is_path_safe_id(model_id, limits::OPAQUE_ID_CHARS) {
        return Err(unavailable("Bot model selection storage is invalid."));
    }
    let binding = parse_bound_bot_provider_model(map.get("binding").unwrap_or(&Value::Null))
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    if binding.provider_option.id != provider_id || binding.model_option.id != model_id {
        return Err(unavailable("Bot model selection does not match its private binding."));
    }
    Ok(StoredBotModelAuthority {
        selection: BotModelSelection { provider_id: provider_id.to_owned(), model_id: model_id.to_owned() },
        binding,
    })
}

fn clone_stored_model_authority(value: &StoredBotModelAuthority) -> CapResult<StoredBotModelAuthority> {
    Ok(StoredBotModelAuthority {
        selection: value.selection.clone(),
        binding: clone_bound_bot_provider_model(&value.binding)
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
    })
}

/// `storedBotModelAuthority`.
pub fn stored_bot_model_authority(policy: &StoredBotCapabilityPolicy) -> Option<StoredBotModelAuthority> {
    if policy.is_custom() {
        let custom = policy.custom.as_ref()?;
        let binding = policy.binding.as_ref()?;
        return Some(StoredBotModelAuthority {
            selection: BotModelSelection { provider_id: custom.provider_id.clone(), model_id: custom.model_id.clone() },
            binding: clone_bound_bot_provider_model(&binding.provider).ok()?,
        });
    }
    policy.model.as_ref().and_then(|model| clone_stored_model_authority(model).ok())
}

fn model_authority_fingerprint(value: Option<&StoredBotModelAuthority>) -> Option<String> {
    value.and_then(|authority| {
        bound_bot_provider_model_fingerprint(&authority.binding).ok().map(|fingerprint| {
            format!("{}\0{}\0{fingerprint}", authority.selection.provider_id, authority.selection.model_id)
        })
    })
}

fn parse_policy(value: &Value, state_sequence: i64) -> CapResult<StoredBotCapabilityPolicy> {
    let Some(map) = value.as_object() else {
        return Err(unavailable_default());
    };
    let common = [
        "botId",
        "authorityStatus",
        "accessMode",
        "catalogRevision",
        "policyEpoch",
        "revision",
        "revisionSequence",
        "createdAt",
        "updatedAt",
    ];
    let access_mode_value = map.get("accessMode").and_then(Value::as_str).unwrap_or("");
    let extras: &[&str] = if access_mode_value == "custom" {
        &["custom", "binding", "visionModel"]
    } else {
        &["model", "visionModel", "webSearchEnabled"]
    };
    let invalid = !has_exact_keys(map, &common, extras)
        || (access_mode_value != "full" && access_mode_value != "custom")
        || !map.get("policyEpoch").is_some_and(|v| safe_integer(v, 1))
        || !map.get("createdAt").is_some_and(safe_timestamp)
        || !map.get("updatedAt").is_some_and(safe_timestamp)
        || map.get("updatedAt").and_then(Value::as_i64) < map.get("createdAt").and_then(Value::as_i64)
        || map.get("webSearchEnabled").is_some_and(|v| !v.is_boolean());
    if invalid {
        return Err(unavailable("Bot access policy storage is invalid."));
    }
    let bot_id = assert_bot_identity(map.get("botId").and_then(Value::as_str).unwrap_or(""), "bot")
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let authority_status = match map.get("authorityStatus").and_then(Value::as_str) {
        Some(v @ ("active" | "archived")) => v.to_owned(),
        _ => return Err(unavailable("Bot authority status storage is invalid.")),
    };
    let catalog_revision =
        assert_bot_revision(map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""), "catalog revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let policy_epoch = map.get("policyEpoch").and_then(Value::as_i64).unwrap_or(0);
    let (revision, revision_sequence) = parse_revision(map, state_sequence)?;
    let created_at = map.get("createdAt").and_then(Value::as_i64).unwrap_or(0);
    let updated_at = map.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
    let vision_model = match map.get("visionModel") {
        None => None,
        Some(v) => Some(parse_stored_model_authority(v)?),
    };
    if access_mode_value == "full" {
        let model = match map.get("model") {
            None => None,
            Some(v) => Some(parse_stored_model_authority(v)?),
        };
        return Ok(StoredBotCapabilityPolicy {
            bot_id,
            authority_status,
            access_mode: "full".to_owned(),
            catalog_revision,
            policy_epoch,
            revision,
            revision_sequence,
            created_at,
            updated_at,
            vision_model,
            web_search_enabled: Some(map.get("webSearchEnabled").and_then(Value::as_bool) == Some(true)),
            model,
            custom: None,
            binding: None,
        });
    }
    let custom = parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))
        .map_err(|e| CapabilityError::Validation(e.to_string()))?;
    let binding = parse_bound_bot_custom_selection(map.get("binding").unwrap_or(&Value::Null))
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    if binding.catalog_revision != catalog_revision || !bot_custom_selections_equal(&binding.selection, &custom) {
        return Err(unavailable("Bot Custom access binding does not match its stored policy."));
    }
    Ok(StoredBotCapabilityPolicy {
        bot_id,
        authority_status,
        access_mode: "custom".to_owned(),
        catalog_revision,
        policy_epoch,
        revision,
        revision_sequence,
        created_at,
        updated_at,
        vision_model,
        web_search_enabled: None,
        model: None,
        custom: Some(custom),
        binding: Some(binding),
    })
}

fn parse_chat_policy(value: &Value, state_sequence: i64) -> CapResult<StoredBotChatCapabilityPolicy> {
    let Some(map) = value.as_object() else {
        return Err(unavailable_default());
    };
    let common = [
        "chatId",
        "botId",
        "mode",
        "catalogRevision",
        "policyEpoch",
        "revision",
        "revisionSequence",
        "createdAt",
        "updatedAt",
    ];
    let mode_value = map.get("mode").and_then(Value::as_str).unwrap_or("");
    let extras: &[&str] = if mode_value == "custom" { &["custom"] } else { &[] };
    let invalid = !has_exact_keys(map, &common, extras)
        || (mode_value != "inherit" && mode_value != "custom")
        || !map.get("policyEpoch").is_some_and(|v| safe_integer(v, 1))
        || !map.get("createdAt").is_some_and(safe_timestamp)
        || !map.get("updatedAt").is_some_and(safe_timestamp)
        || map.get("updatedAt").and_then(Value::as_i64) < map.get("createdAt").and_then(Value::as_i64);
    if invalid {
        return Err(unavailable("Bot chat access storage is invalid."));
    }
    let chat_id = assert_bot_identity(map.get("chatId").and_then(Value::as_str).unwrap_or(""), "chat")
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let bot_id = assert_bot_identity(map.get("botId").and_then(Value::as_str).unwrap_or(""), "bot")
        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let catalog_revision =
        assert_bot_revision(map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""), "catalog revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let policy_epoch = map.get("policyEpoch").and_then(Value::as_i64).unwrap_or(0);
    let (revision, revision_sequence) = parse_revision(map, state_sequence)?;
    let created_at = map.get("createdAt").and_then(Value::as_i64).unwrap_or(0);
    let updated_at = map.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
    let custom = if mode_value == "custom" {
        Some(
            parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))
                .map_err(|e| CapabilityError::Validation(e.to_string()))?,
        )
    } else {
        None
    };
    Ok(StoredBotChatCapabilityPolicy {
        chat_id,
        bot_id,
        mode: mode_value.to_owned(),
        catalog_revision,
        policy_epoch,
        revision,
        revision_sequence,
        created_at,
        updated_at,
        custom,
    })
}

fn parse_notice(value: &Value, state_sequence: i64) -> CapResult<StoredBotNoticeAcceptance> {
    let Some(map) = value.as_object() else {
        return Err(unavailable("Bot access notice storage is invalid."));
    };
    let keys = ["audienceId", "version", "decision", "acceptedAt", "revision", "revisionSequence"];
    let decision = map.get("decision").and_then(Value::as_str).and_then(BotNoticeDecision::parse);
    let invalid = !has_exact_keys(map, &keys, &[])
        || map.get("version").and_then(Value::as_str) != Some(BOT_FULL_ACCESS_NOTICE_VERSION)
        || decision.is_none()
        || !map.get("acceptedAt").is_some_and(safe_timestamp);
    if invalid {
        return Err(unavailable("Bot access notice storage is invalid."));
    }
    let audience_id = assert_notice_audience(map.get("audienceId").and_then(Value::as_str).unwrap_or(""))?;
    let (revision, revision_sequence) = parse_revision(map, state_sequence)?;
    Ok(StoredBotNoticeAcceptance {
        audience_id,
        version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
        decision: decision.unwrap_or(BotNoticeDecision::ContinueFull),
        accepted_at: map.get("acceptedAt").and_then(Value::as_i64).unwrap_or(0),
        revision,
        revision_sequence,
    })
}

fn parse_legacy_migration(value: Option<&Value>, state_sequence: i64) -> CapResult<Option<StoredBotLegacyMigration>> {
    let Some(value) = value else { return Ok(None) };
    let Some(map) = value.as_object() else {
        return Err(unavailable("Bot access migration storage is invalid."));
    };
    if !has_exact_keys(map, &["completedAt", "revision", "revisionSequence"], &[])
        || !map.get("completedAt").is_some_and(safe_timestamp)
    {
        return Err(unavailable("Bot access migration storage is invalid."));
    }
    let (revision, revision_sequence) = parse_revision(map, state_sequence)?;
    Ok(Some(StoredBotLegacyMigration {
        completed_at: map.get("completedAt").and_then(Value::as_i64).unwrap_or(0),
        revision,
        revision_sequence,
    }))
}

/// `emptyBotCapabilityState`.
pub fn empty_bot_capability_state() -> BotCapabilityState {
    BotCapabilityState {
        version: BOT_CAPABILITY_STORE_VERSION,
        sequence: 0,
        policies: Vec::new(),
        chats: Vec::new(),
        notices: Vec::new(),
        incarnations: StoredBotCapabilityIncarnations::default(),
        legacy_migration: None,
        routine_models: None,
        peer_messaging: None,
        url_watch_authority: None,
    }
}

/// `parseBotCapabilityState`: strict current-version parser.
pub fn parse_bot_capability_state(value: &Value) -> CapResult<BotCapabilityState> {
    let Some(map) = value.as_object() else {
        return Err(unavailable("Bot access storage has an unsupported version or shape."));
    };
    let required = ["version", "sequence", "policies", "chats", "notices", "incarnations"];
    let optional = ["legacyMigration", "routineModels", "peerMessaging", "urlWatchAuthority"];
    let invalid = !has_exact_keys(map, &required, &optional)
        || map.get("version").and_then(Value::as_i64) != Some(BOT_CAPABILITY_STORE_VERSION)
        || !map.get("sequence").is_some_and(|v| safe_integer(v, 0))
        || !matches!(map.get("policies"), Some(Value::Array(items)) if items.len() <= limits::BOTS)
        || !matches!(map.get("chats"), Some(Value::Array(items)) if items.len() <= limits::CHATS)
        || !matches!(map.get("notices"), Some(Value::Array(items)) if items.len() <= limits::NOTICE_AUDIENCES);
    if invalid {
        return Err(unavailable("Bot access storage has an unsupported version or shape."));
    }
    let sequence = map.get("sequence").and_then(Value::as_i64).unwrap_or(0);
    let policies: Vec<StoredBotCapabilityPolicy> = map
        .get("policies")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| parse_policy(item, sequence)).collect::<CapResult<Vec<_>>>())
        .unwrap_or_else(|| Ok(Vec::new()))?;
    let chats: Vec<StoredBotChatCapabilityPolicy> = map
        .get("chats")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| parse_chat_policy(item, sequence)).collect::<CapResult<Vec<_>>>())
        .unwrap_or_else(|| Ok(Vec::new()))?;
    let notices: Vec<StoredBotNoticeAcceptance> = map
        .get("notices")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| parse_notice(item, sequence)).collect::<CapResult<Vec<_>>>())
        .unwrap_or_else(|| Ok(Vec::new()))?;
    let incarnations = parse_incarnations(map.get("incarnations"))?;
    let legacy_migration = parse_legacy_migration(map.get("legacyMigration"), sequence)?;
    if let Some(Value::String(routine)) = map.get("routineModels") {
        if routine.len() > 4 * 1024 * 1024 || sequence == 0 {
            return Err(unavailable("Routine model authority storage is invalid."));
        }
    } else if map.contains_key("routineModels") && map.get("routineModels").is_some_and(|v| !v.is_string()) {
        return Err(unavailable("Routine model authority storage is invalid."));
    }
    if let Some(Value::String(peer)) = map.get("peerMessaging") {
        if peer.len() > 2 * 1024 * 1024 || sequence == 0 {
            return Err(unavailable("Peer messaging authority storage is invalid."));
        }
    } else if map.contains_key("peerMessaging") && map.get("peerMessaging").is_some_and(|v| !v.is_string()) {
        return Err(unavailable("Peer messaging authority storage is invalid."));
    }
    if let Some(Value::String(url)) = map.get("urlWatchAuthority") {
        if url.len() > 1024 * 1024 || sequence == 0 {
            return Err(unavailable("URL watch authority storage is invalid."));
        }
    } else if map.contains_key("urlWatchAuthority") && map.get("urlWatchAuthority").is_some_and(|v| !v.is_string()) {
        return Err(unavailable("URL watch authority storage is invalid."));
    }
    let bot_ids: BTreeSet<&str> = policies.iter().map(|p| p.bot_id.as_str()).collect();
    if bot_ids.len() != policies.len() {
        return Err(unavailable("Bot access storage contains duplicate Bot identities."));
    }
    let chat_ids: BTreeSet<&str> = chats.iter().map(|c| c.chat_id.as_str()).collect();
    if chat_ids.len() != chats.len() {
        return Err(unavailable("Bot access storage contains duplicate chat identities."));
    }
    let mut revisions = BTreeSet::new();
    let mut duplicate_revision = false;
    for revision in policies
        .iter()
        .map(|p| p.revision.as_str())
        .chain(chats.iter().map(|c| c.revision.as_str()))
        .chain(notices.iter().map(|n| n.revision.as_str()))
        .chain(legacy_migration.iter().map(|m| m.revision.as_str()))
    {
        if !revisions.insert(revision) {
            duplicate_revision = true;
        }
    }
    if duplicate_revision {
        return Err(unavailable("Bot access storage contains duplicate revisions."));
    }
    let audiences: BTreeSet<&str> = notices.iter().map(|n| n.audience_id.as_str()).collect();
    if audiences.len() != notices.len() {
        return Err(unavailable("Bot access notice storage contains duplicate audiences."));
    }
    if sequence == 0 && (incarnations.provider.len() + incarnations.mcp.len() + incarnations.skill.len()) > 0 {
        return Err(unavailable("Bot capability incarnation history is invalid."));
    }
    let policy_by_bot: std::collections::HashMap<&str, &StoredBotCapabilityPolicy> =
        policies.iter().map(|p| (p.bot_id.as_str(), p)).collect();
    for chat in &chats {
        let Some(policy) = policy_by_bot.get(chat.bot_id.as_str()) else {
            return Err(unavailable("Bot chat access has no owning policy."));
        };
        if chat.mode == "custom"
            && policy.is_custom()
            && let (Some(chat_custom), Some(policy_custom), Some(binding)) =
                (&chat.custom, &policy.custom, &policy.binding)
        {
            let file_scopes: Vec<BotFileScopeOption> = binding.file_scopes.iter().map(|f| f.option.clone()).collect();
            if !bot_custom_selection_is_subset(chat_custom, policy_custom, Some(&file_scopes)) {
                return Err(unavailable("Bot chat access exceeds its stored Bot policy."));
            }
        }
    }
    Ok(BotCapabilityState {
        version: BOT_CAPABILITY_STORE_VERSION,
        sequence,
        policies,
        chats,
        notices,
        incarnations,
        legacy_migration,
        routine_models: map.get("routineModels").and_then(Value::as_str).map(str::to_owned),
        peer_messaging: map.get("peerMessaging").and_then(Value::as_str).map(str::to_owned),
        url_watch_authority: map.get("urlWatchAuthority").and_then(Value::as_str).map(str::to_owned),
    })
}

/// `isSafeBotCapabilityState`.
pub fn is_safe_bot_capability_state(value: &Value) -> bool {
    parse_bot_capability_state(value).is_ok()
}

fn model_authority_to_value(authority: &StoredBotModelAuthority, map: &mut Map<String, Value>) {
    let mut selection = Map::new();
    selection.insert("providerId".to_owned(), Value::String(authority.selection.provider_id.clone()));
    selection.insert("modelId".to_owned(), Value::String(authority.selection.model_id.clone()));
    let mut authority_map = Map::new();
    authority_map.insert("selection".to_owned(), Value::Object(selection));
    authority_map.insert("binding".to_owned(), serde_json::to_value(&authority.binding).unwrap_or(Value::Null));
    map.insert("inner".to_owned(), Value::Object(authority_map));
}

fn revision_fields(map: &mut Map<String, Value>, revision: &str, sequence: i64) {
    map.insert("revision".to_owned(), Value::String(revision.to_owned()));
    map.insert("revisionSequence".to_owned(), Value::Number(sequence.into()));
}

fn policy_to_value(policy: &StoredBotCapabilityPolicy) -> Value {
    let mut map = Map::new();
    map.insert("botId".to_owned(), Value::String(policy.bot_id.clone()));
    map.insert("authorityStatus".to_owned(), Value::String(policy.authority_status.clone()));
    map.insert("accessMode".to_owned(), Value::String(policy.access_mode.clone()));
    map.insert("catalogRevision".to_owned(), Value::String(policy.catalog_revision.clone()));
    map.insert("policyEpoch".to_owned(), Value::Number(policy.policy_epoch.into()));
    revision_fields(&mut map, &policy.revision, policy.revision_sequence);
    map.insert("createdAt".to_owned(), Value::Number(policy.created_at.into()));
    map.insert("updatedAt".to_owned(), Value::Number(policy.updated_at.into()));
    if let Some(vision) = &policy.vision_model {
        let mut holder = Map::new();
        model_authority_to_value(vision, &mut holder);
        if let Some(inner) = holder.remove("inner") {
            map.insert("visionModel".to_owned(), inner);
        }
    }
    if policy.is_full() {
        map.insert("webSearchEnabled".to_owned(), Value::Bool(policy.web_search_enabled == Some(true)));
        if let Some(model) = &policy.model {
            let mut holder = Map::new();
            model_authority_to_value(model, &mut holder);
            if let Some(inner) = holder.remove("inner") {
                map.insert("model".to_owned(), inner);
            }
        }
    } else {
        if let Some(custom) = &policy.custom {
            map.insert("custom".to_owned(), serde_json::to_value(custom).unwrap_or(Value::Null));
        }
        if let Some(binding) = &policy.binding {
            map.insert("binding".to_owned(), serde_json::to_value(binding).unwrap_or(Value::Null));
        }
    }
    Value::Object(map)
}

fn chat_policy_to_value(policy: &StoredBotChatCapabilityPolicy) -> Value {
    let mut map = Map::new();
    map.insert("chatId".to_owned(), Value::String(policy.chat_id.clone()));
    map.insert("botId".to_owned(), Value::String(policy.bot_id.clone()));
    map.insert("mode".to_owned(), Value::String(policy.mode.clone()));
    map.insert("catalogRevision".to_owned(), Value::String(policy.catalog_revision.clone()));
    map.insert("policyEpoch".to_owned(), Value::Number(policy.policy_epoch.into()));
    revision_fields(&mut map, &policy.revision, policy.revision_sequence);
    map.insert("createdAt".to_owned(), Value::Number(policy.created_at.into()));
    map.insert("updatedAt".to_owned(), Value::Number(policy.updated_at.into()));
    if let Some(custom) = &policy.custom {
        map.insert("custom".to_owned(), serde_json::to_value(custom).unwrap_or(Value::Null));
    }
    Value::Object(map)
}

fn notice_to_value(notice: &StoredBotNoticeAcceptance) -> Value {
    let mut map = Map::new();
    map.insert("audienceId".to_owned(), Value::String(notice.audience_id.clone()));
    map.insert("version".to_owned(), Value::String(notice.version.clone()));
    map.insert("decision".to_owned(), Value::String(notice.decision.as_str().to_owned()));
    map.insert("acceptedAt".to_owned(), Value::Number(notice.accepted_at.into()));
    revision_fields(&mut map, &notice.revision, notice.revision_sequence);
    Value::Object(map)
}

fn legacy_migration_to_value(migration: &StoredBotLegacyMigration) -> Value {
    let mut map = Map::new();
    map.insert("completedAt".to_owned(), Value::Number(migration.completed_at.into()));
    revision_fields(&mut map, &migration.revision, migration.revision_sequence);
    Value::Object(map)
}

fn incarnation_entry_to_value(entry: &StoredBotCapabilityIncarnation) -> Value {
    let mut map = Map::new();
    map.insert("partition".to_owned(), Value::String(entry.partition.clone()));
    map.insert("sourceId".to_owned(), Value::String(entry.source_id.clone()));
    map.insert("resourceIncarnation".to_owned(), Value::String(entry.resource_incarnation.clone()));
    map.insert("credentialSignature".to_owned(), Value::String(entry.credential_signature.clone()));
    map.insert("credentialIncarnation".to_owned(), Value::String(entry.credential_incarnation.clone()));
    map.insert("present".to_owned(), Value::Bool(entry.present));
    Value::Object(map)
}

fn incarnations_to_value(incarnations: &StoredBotCapabilityIncarnations) -> Value {
    let mut map = Map::new();
    map.insert(
        "provider".to_owned(),
        Value::Array(incarnations.provider.iter().map(incarnation_entry_to_value).collect()),
    );
    map.insert("mcp".to_owned(), Value::Array(incarnations.mcp.iter().map(incarnation_entry_to_value).collect()));
    map.insert("skill".to_owned(), Value::Array(incarnations.skill.iter().map(incarnation_entry_to_value).collect()));
    Value::Object(map)
}

/// Serialize state in the exact `parseBotCapabilityState` key order.
pub fn bot_capability_state_to_value(state: &BotCapabilityState) -> Value {
    let mut map = Map::new();
    map.insert("version".to_owned(), Value::Number(state.version.into()));
    map.insert("sequence".to_owned(), Value::Number(state.sequence.into()));
    map.insert("policies".to_owned(), Value::Array(state.policies.iter().map(policy_to_value).collect()));
    map.insert("chats".to_owned(), Value::Array(state.chats.iter().map(chat_policy_to_value).collect()));
    map.insert("notices".to_owned(), Value::Array(state.notices.iter().map(notice_to_value).collect()));
    map.insert("incarnations".to_owned(), incarnations_to_value(&state.incarnations));
    if let Some(migration) = &state.legacy_migration {
        map.insert("legacyMigration".to_owned(), legacy_migration_to_value(migration));
    }
    if let Some(routine) = &state.routine_models {
        map.insert("routineModels".to_owned(), Value::String(routine.clone()));
    }
    if let Some(peer) = &state.peer_messaging {
        map.insert("peerMessaging".to_owned(), Value::String(peer.clone()));
    }
    if let Some(url) = &state.url_watch_authority {
        map.insert("urlWatchAuthority".to_owned(), Value::String(url.clone()));
    }
    Value::Object(map)
}

fn clone_policy(policy: &StoredBotCapabilityPolicy) -> CapResult<StoredBotCapabilityPolicy> {
    let mut cloned = policy.clone();
    if let Some(vision) = &policy.vision_model {
        cloned.vision_model = Some(clone_stored_model_authority(vision)?);
    }
    if policy.is_custom() {
        cloned.custom = policy.custom.as_ref().map(clone_bot_custom_selection);
        cloned.binding = match &policy.binding {
            Some(binding) => Some(
                clone_bound_bot_custom_selection(binding).map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
            ),
            None => None,
        };
    } else if let Some(model) = &policy.model {
        cloned.model = Some(clone_stored_model_authority(model)?);
    }
    Ok(cloned)
}

fn clone_chat_policy(policy: &StoredBotChatCapabilityPolicy) -> StoredBotChatCapabilityPolicy {
    let mut cloned = policy.clone();
    if policy.is_custom() {
        cloned.custom = policy.custom.as_ref().map(clone_bot_custom_selection);
    }
    cloned
}

fn runtime_platform() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("darwin")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else {
        None
    }
}

fn iso_timestamp_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let hour = day_secs / 3600;
    let minute = (day_secs % 3600) / 60;
    let second = day_secs % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// `projectBotNoticeStatus`.
pub fn project_bot_notice_status(state: &BotCapabilityState, audience_id: &str) -> CapResult<BotNoticeStatus> {
    let safe = assert_notice_audience(audience_id)?;
    match state.notices.iter().find(|entry| entry.audience_id == safe) {
        None => Ok(BotNoticeStatus::Pending),
        Some(notice) => Ok(BotNoticeStatus::Acknowledged {
            accepted_at: iso_timestamp_ms(notice.accepted_at),
            accepted_decision: notice.decision,
        }),
    }
}

/// `projectBotAccessView`.
pub fn project_bot_access_view(state: &BotCapabilityState, bot_id: &str) -> CapResult<BotAccessView> {
    let safe_bot = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let policy = state.policies.iter().find(|entry| entry.bot_id == safe_bot).ok_or_else(unavailable_default)?;
    let summaries = bot_access_summaries(runtime_platform());
    let summary = if policy.is_full() { summaries.0 } else { summaries.1 };
    Ok(BotAccessView {
        bot_id: safe_bot,
        revision: policy.revision.clone(),
        policy_epoch: format!("epoch:{}", policy.policy_epoch),
        summary,
        access_mode: policy.access_mode.clone(),
        custom: if policy.is_custom() { policy.custom.as_ref().map(clone_bot_custom_selection) } else { None },
    })
}

/// `projectBotWebSearchEnabled`.
pub fn project_bot_web_search_enabled(state: &BotCapabilityState, bot_id: &str) -> CapResult<bool> {
    let safe_bot = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let policy = state.policies.iter().find(|entry| entry.bot_id == safe_bot).ok_or_else(unavailable_default)?;
    Ok(policy.is_full() && policy.web_search_enabled == Some(true))
}

/// `projectBotChatAccessView`.
pub fn project_bot_chat_access_view(state: &BotCapabilityState, chat_id: &str) -> CapResult<BotChatAccessView> {
    let safe_chat = assert_bot_identity(chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
    let chat = state.chats.iter().find(|entry| entry.chat_id == safe_chat).ok_or_else(unavailable_default)?;
    let policy = state.policies.iter().find(|entry| entry.bot_id == chat.bot_id).ok_or_else(unavailable_default)?;
    let summaries = bot_access_summaries(runtime_platform());
    let summary = if chat.mode == "inherit" && policy.is_full() { summaries.0 } else { summaries.1 };
    Ok(BotChatAccessView {
        chat_id: safe_chat,
        bot_id: chat.bot_id.clone(),
        revision: chat.revision.clone(),
        bot_policy_revision: policy.revision.clone(),
        summary,
        mode: chat.mode.clone(),
        custom: if chat.is_custom() { chat.custom.as_ref().map(clone_bot_custom_selection) } else { None },
    })
}

/// `BotCapabilityPolicyAudit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityPolicyAudit {
    /// Whether every authoritative Bot has a policy.
    pub complete: bool,
    /// Authoritative Bots without a stored policy.
    pub missing_bot_ids: Vec<String>,
    /// Stored policies without an authoritative Bot.
    pub orphaned_bot_ids: Vec<String>,
}

/// `BotPolicyUpdateResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPolicyUpdateResult {
    /// Updated view.
    pub view: BotAccessView,
    /// Whether authority narrowed.
    pub narrowed: bool,
    /// Whether authority changed.
    pub authority_changed: bool,
    /// New policy epoch.
    pub policy_epoch: i64,
    /// Chats narrowed by this update.
    pub narrowed_chats: Vec<(String, i64)>,
}

/// `BotChatPolicyUpdateResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatPolicyUpdateResult {
    /// Updated view.
    pub view: BotChatAccessView,
    /// Whether authority narrowed.
    pub narrowed: bool,
    /// New policy epoch.
    pub policy_epoch: i64,
}

/// `botPolicyTransitionNarrows`.
pub fn bot_policy_transition_narrows(previous: &StoredBotCapabilityPolicy, next: &BotAccessUpdate) -> bool {
    match next {
        BotAccessUpdate::Full { .. } => false,
        BotAccessUpdate::Custom { custom, .. } => {
            if previous.is_full() {
                true
            } else {
                previous.custom.as_ref().is_some_and(|prev| bot_custom_selection_narrows(prev, custom))
            }
        }
    }
}

/// `botChatTransitionNarrows`.
pub fn bot_chat_transition_narrows(previous: &StoredBotChatCapabilityPolicy, next: &BotChatAccessUpdate) -> bool {
    match next {
        BotChatAccessUpdate::Inherit { .. } => false,
        BotChatAccessUpdate::Custom { custom, .. } => {
            if previous.mode == "inherit" {
                true
            } else {
                previous.custom.as_ref().is_some_and(|prev| bot_custom_selection_narrows(prev, custom))
            }
        }
    }
}

/// `BotArchivedReadAuthoritySnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotArchivedReadAuthoritySnapshot {
    /// Policy.
    pub policy: StoredBotCapabilityPolicy,
    /// Chat.
    pub chat: StoredBotChatCapabilityPolicy,
    /// Effective custom selection.
    pub effective_custom: Option<BotCustomSelection>,
}

/// Result of `assertBotMayAct`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActAuthority {
    /// Policy.
    pub policy: StoredBotCapabilityPolicy,
    /// Chat when given.
    pub chat: Option<StoredBotChatCapabilityPolicy>,
    /// Effective custom selection.
    pub effective_custom: Option<BotCustomSelection>,
}

/// Input for `createBotPolicy`.
pub struct CreateBotPolicyInput<'a> {
    /// Bot id.
    pub bot_id: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Access update JSON.
    pub access: &'a Value,
    /// Main-owned custom binding.
    pub binding: Option<&'a BoundBotCustomSelection>,
    /// Main-owned full model binding.
    pub model_binding: Option<&'a BoundBotProviderModel>,
    /// Main-owned vision model binding.
    pub vision_model_binding: Option<&'a BoundBotProviderModel>,
}

/// Input for `updateBotPolicy`.
pub struct UpdateBotPolicyInput<'a> {
    /// Bot id.
    pub bot_id: &'a str,
    /// Expected policy revision.
    pub expected_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Access update JSON.
    pub access: &'a Value,
    /// Main-owned custom binding.
    pub binding: Option<&'a BoundBotCustomSelection>,
    /// Main-owned full model binding.
    pub model_binding: Option<&'a BoundBotProviderModel>,
    /// Main-owned vision model binding.
    pub vision_model_binding: Option<&'a BoundBotProviderModel>,
    /// Canonical chat id to rebase.
    pub canonical_chat_id: Option<&'a str>,
}

/// Input for `createChatPolicy`.
pub struct CreateChatPolicyInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Bot id.
    pub bot_id: &'a str,
    /// Expected Bot policy revision.
    pub expected_bot_policy_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Optional custom selection JSON.
    pub custom: Option<&'a Value>,
}

/// Input for `updateChatPolicy`.
pub struct UpdateChatPolicyInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Expected chat revision.
    pub expected_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Chat access update JSON.
    pub access: &'a Value,
}

/// Input for `migrateLegacyBotsToFull`.
pub struct MigrateLegacyBotsInput<'a> {
    /// Authoritative Bot ids.
    pub bot_ids: &'a [String],
    /// Archived Bot ids subset.
    pub archived_bot_ids: Option<&'a [String]>,
    /// Authoritative chats.
    pub chats: Option<&'a [(String, String)]>,
    /// Catalog revision.
    pub catalog_revision: &'a str,
    /// Must be explicitly true.
    pub confirmed_explicit_full: bool,
}

/// Input for `assertAuthorityBindingsCurrent`.
pub struct AssertAuthorityBindingsCurrentInput<'a> {
    /// Bot id.
    pub bot_id: &'a str,
    /// Optional chat id.
    pub chat_id: Option<&'a str>,
    /// Current snapshot.
    pub snapshot: &'a BotCapabilityCatalogSnapshot,
    /// Closed global skills gate.
    pub skills_enabled: Option<bool>,
    /// A host-issued model grant for this routine turn, replacing the Bot's own model.
    pub routine_model_grant: Option<&'a BotRoutineModelGrant>,
}

/// `BotCapabilityStateEditor`.
pub struct BotCapabilityStateEditor {
    /// The mutated state.
    pub state: BotCapabilityState,
    dependencies: BotCapabilityCoreDependencies,
}

impl BotCapabilityStateEditor {
    /// Construct an editor over a state.
    pub fn new(state: BotCapabilityState, dependencies: BotCapabilityCoreDependencies) -> Self {
        Self { state, dependencies }
    }

    fn timestamp(&self) -> CapResult<i64> {
        let value = (self.dependencies.now)();
        if !(0..=MAX_DATE_MILLISECONDS).contains(&value) {
            return Err(CapabilityError::Message("Invalid Bot capability clock.".to_owned()));
        }
        Ok(value)
    }

    fn issue_revision(&mut self, kind: BotCapabilityRevisionKind) -> CapResult<(String, i64)> {
        if self.state.sequence >= MAX_SAFE_INTEGER {
            return Err(CapabilityError::Message("Bot capability revision sequence is exhausted.".to_owned()));
        }
        let sequence = self.state.sequence + 1;
        let revision = (self.dependencies.mint_revision)(kind, sequence);
        let revision =
            assert_bot_revision(&revision, "revision").map_err(|e| CapabilityError::Message(e.to_string()))?;
        let mut used: HashSet<String> = HashSet::new();
        for r in self
            .state
            .policies
            .iter()
            .map(|p| &p.revision)
            .chain(self.state.chats.iter().map(|c| &c.revision))
            .chain(self.state.notices.iter().map(|n| &n.revision))
            .chain(self.state.legacy_migration.iter().map(|m| &m.revision))
        {
            used.insert(r.clone());
        }
        if used.contains(&revision) {
            return Err(CapabilityError::Message("Bot capability revision identity was reused.".to_owned()));
        }
        self.state.sequence = sequence;
        Ok((revision, sequence))
    }

    fn issue_deletion_commit(&mut self) -> CapResult<()> {
        if self.state.sequence >= MAX_SAFE_INTEGER {
            return Err(CapabilityError::Message("Bot capability revision sequence is exhausted.".to_owned()));
        }
        self.state.sequence += 1;
        Ok(())
    }

    fn policy(&self, bot_id: &str) -> CapResult<&StoredBotCapabilityPolicy> {
        let safe = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        self.state.policies.iter().find(|entry| entry.bot_id == safe).ok_or_else(unavailable_default)
    }

    fn chat(&self, chat_id: &str) -> CapResult<&StoredBotChatCapabilityPolicy> {
        let safe = assert_bot_identity(chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        self.state.chats.iter().find(|entry| entry.chat_id == safe).ok_or_else(unavailable_default)
    }

    fn assert_catalog(catalog: &BotCapabilityCatalog, expected_revision: &str) -> CapResult<()> {
        let current = assert_bot_revision(&catalog.revision, "catalog revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let expected = assert_bot_revision(expected_revision, "catalog revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if current != expected {
            return Err(CapabilityError::CatalogConflict(current));
        }
        Ok(())
    }

    fn assert_policy_revision(policy: &StoredBotCapabilityPolicy, expected: &str) -> CapResult<()> {
        let expected = assert_bot_revision(expected, "expected policy revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if policy.revision != expected {
            return Err(CapabilityError::RevisionConflict(policy.revision.clone()));
        }
        Ok(())
    }

    fn assert_chat_revision(chat: &StoredBotChatCapabilityPolicy, expected: &str) -> CapResult<()> {
        let expected = assert_bot_revision(expected, "expected chat revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if chat.revision != expected {
            return Err(CapabilityError::RevisionConflict(chat.revision.clone()));
        }
        Ok(())
    }

    fn binding_for_custom_access(
        access: &BotAccessUpdate,
        binding_value: Option<&BoundBotCustomSelection>,
    ) -> CapResult<Option<BoundBotCustomSelection>> {
        match access {
            BotAccessUpdate::Full { .. } => {
                if binding_value.is_some() {
                    return Err(unavailable("Full Access cannot persist a Custom private binding."));
                }
                Ok(None)
            }
            BotAccessUpdate::Custom { catalog_revision, custom, .. } => {
                let Some(binding_value) = binding_value else {
                    return Err(unavailable("Custom Bot access requires an exact main-owned binding."));
                };
                let binding = clone_bound_bot_custom_selection(binding_value)
                    .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
                if binding.catalog_revision != *catalog_revision
                    || !bot_custom_selections_equal(&binding.selection, custom)
                {
                    return Err(unavailable("Custom Bot access binding does not match the requested policy."));
                }
                Ok(Some(binding))
            }
        }
    }

    fn model_for_full_access(
        access: &BotAccessUpdate,
        binding_value: Option<&BoundBotProviderModel>,
        previous: Option<&StoredBotCapabilityPolicy>,
    ) -> CapResult<Option<StoredBotModelAuthority>> {
        let BotAccessUpdate::Full { provider_id, model_id, .. } = access else {
            if binding_value.is_some() {
                return Err(unavailable("Custom Access cannot persist a separate Full model binding."));
            }
            return Ok(None);
        };
        let has_selection = provider_id.is_some() && model_id.is_some();
        if !has_selection {
            if binding_value.is_some() {
                return Err(unavailable("A Full model binding requires an exact provider and model selection."));
            }
            let retained = previous.and_then(stored_bot_model_authority);
            return match retained {
                Some(authority) => Ok(Some(clone_stored_model_authority(&authority)?)),
                None => Ok(None),
            };
        }
        let Some(binding_value) = binding_value else {
            return Err(unavailable("A Full Bot model selection requires an exact main-owned binding."));
        };
        let binding =
            clone_bound_bot_provider_model(binding_value).map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let provider_id = provider_id.as_deref().unwrap_or("");
        let model_id = model_id.as_deref().unwrap_or("");
        if binding.provider_option.id != provider_id || binding.model_option.id != model_id {
            return Err(unavailable("The Full Bot model binding does not match the requested selection."));
        }
        Ok(Some(StoredBotModelAuthority {
            selection: BotModelSelection { provider_id: provider_id.to_owned(), model_id: model_id.to_owned() },
            binding,
        }))
    }

    fn vision_model_for_access(
        access: &BotAccessUpdate,
        binding_value: Option<&BoundBotProviderModel>,
        previous: Option<&StoredBotModelAuthority>,
    ) -> CapResult<Option<StoredBotModelAuthority>> {
        match access.vision_model() {
            None => {
                if binding_value.is_some() {
                    return Err(unavailable(
                        "A companion vision binding requires an exact provider and model selection.",
                    ));
                }
                match previous {
                    Some(authority) => Ok(Some(clone_stored_model_authority(authority)?)),
                    None => Ok(None),
                }
            }
            Some(None) => {
                if binding_value.is_some() {
                    return Err(unavailable("A cleared companion vision model cannot include a binding."));
                }
                Ok(None)
            }
            Some(Some(selection)) => {
                let Some(binding_value) = binding_value else {
                    return Err(unavailable("A companion vision model requires an exact main-owned binding."));
                };
                let binding = clone_bound_bot_provider_model(binding_value)
                    .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
                if binding.provider_option.id != selection.provider_id
                    || binding.model_option.id != selection.model_id
                    || binding.model_option.supports_images != Some(true)
                {
                    return Err(unavailable("The companion vision binding does not match an image-capable selection."));
                }
                Ok(Some(StoredBotModelAuthority { selection: selection.clone(), binding }))
            }
        }
    }

    /// `auditBotInventory`.
    pub fn audit_bot_inventory(&self, bot_ids: &[String]) -> CapResult<BotCapabilityPolicyAudit> {
        if bot_ids.len() > limits::BOTS {
            return Err(unavailable("Bot inventory exceeds its limit."));
        }
        let mut authoritative: Vec<String> = Vec::with_capacity(bot_ids.len());
        let mut set = HashSet::new();
        for bot_id in bot_ids {
            let safe = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
            if !set.insert(safe.clone()) {
                return Err(unavailable("Bot inventory contains duplicate identities."));
            }
            authoritative.push(safe);
        }
        let stored: HashSet<&str> = self.state.policies.iter().map(|p| p.bot_id.as_str()).collect();
        let missing_bot_ids: Vec<String> =
            authoritative.iter().filter(|id| !stored.contains(id.as_str())).cloned().collect();
        let orphaned_bot_ids: Vec<String> =
            self.state.policies.iter().filter(|p| !set.contains(&p.bot_id)).map(|p| p.bot_id.clone()).collect();
        Ok(BotCapabilityPolicyAudit { complete: missing_bot_ids.is_empty(), missing_bot_ids, orphaned_bot_ids })
    }

    /// `getBotAuthorityStatus`.
    pub fn get_bot_authority_status(&self, bot_id: &str) -> CapResult<String> {
        Ok(self.policy(bot_id)?.authority_status.clone())
    }

    /// `assertBotAuthorityMatchesIdentity`.
    pub fn assert_bot_authority_matches_identity(&self, bot_id: &str, archived: bool) -> CapResult<()> {
        let policy = self.policy(bot_id)?;
        let expected = if archived { AUTHORITY_ARCHIVED } else { AUTHORITY_ACTIVE };
        if policy.authority_status != expected {
            return Err(unavailable(
                "Bot identity and protected authority state do not match; access remains disabled for repair.",
            ));
        }
        Ok(())
    }

    /// `deleteBotAuthority`.
    pub fn delete_bot_authority(&mut self, bot_id: &str) -> CapResult<bool> {
        let id = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let before = self.state.policies.len() + self.state.chats.len();
        self.state.policies.retain(|entry| entry.bot_id != id);
        self.state.chats.retain(|entry| entry.bot_id != id);
        if self.state.policies.len() + self.state.chats.len() == before {
            return Ok(false);
        }
        self.issue_deletion_commit()?;
        Ok(true)
    }

    /// `getBotBinding`.
    pub fn get_bot_binding(&self, bot_id: &str) -> CapResult<Option<BoundBotCustomSelection>> {
        let policy = self.policy(bot_id)?;
        match &policy.binding {
            Some(binding) if policy.is_custom() => Ok(Some(
                clone_bound_bot_custom_selection(binding).map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
            )),
            _ => Ok(None),
        }
    }

    /// `getBotModelAuthority`.
    pub fn get_bot_model_authority(&self, bot_id: &str) -> CapResult<Option<StoredBotModelAuthority>> {
        let policy = self.policy(bot_id)?;
        match stored_bot_model_authority(policy) {
            Some(authority) => Ok(Some(clone_stored_model_authority(&authority)?)),
            None => Ok(None),
        }
    }

    /// `getBotVisionModelAuthority`.
    pub fn get_bot_vision_model_authority(&self, bot_id: &str) -> CapResult<Option<StoredBotModelAuthority>> {
        let policy = self.policy(bot_id)?;
        match &policy.vision_model {
            Some(authority) => Ok(Some(clone_stored_model_authority(authority)?)),
            None => Ok(None),
        }
    }

    /// `migrateLegacyBotsToFull`.
    pub fn migrate_legacy_bots_to_full(&mut self, input: &MigrateLegacyBotsInput<'_>) -> CapResult<Vec<BotAccessView>> {
        if !input.confirmed_explicit_full {
            return Err(unavailable("Legacy Bot migration must explicitly choose Full Access."));
        }
        let catalog_revision = assert_bot_revision(input.catalog_revision, "catalog revision")
            .map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let audit = self.audit_bot_inventory(input.bot_ids)?;
        let authoritative_bots: HashSet<String> = input
            .bot_ids
            .iter()
            .map(|id| assert_bot_identity(id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string())))
            .collect::<CapResult<HashSet<_>>>()?;
        let archived_list = input.archived_bot_ids.unwrap_or(&[]);
        let archived_bots: HashSet<String> = archived_list
            .iter()
            .map(|id| assert_bot_identity(id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string())))
            .collect::<CapResult<HashSet<_>>>()?;
        if archived_bots.len() != archived_list.len() || archived_bots.iter().any(|id| !authoritative_bots.contains(id))
        {
            return Err(unavailable("Legacy archived Bot inventory is invalid."));
        }
        let mut authoritative_chats: Vec<(String, String)> = Vec::new();
        let mut authoritative_chat_ids: HashSet<String> = HashSet::new();
        for (chat_id, bot_id) in input.chats.unwrap_or(&[]) {
            let chat = assert_bot_identity(chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
            let bot = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
            if !authoritative_bots.contains(&bot) || !authoritative_chat_ids.insert(chat.clone()) {
                return Err(unavailable("Legacy Bot chat inventory is invalid."));
            }
            authoritative_chats.push((chat, bot));
        }
        let stored_chats: std::collections::HashMap<String, String> =
            self.state.chats.iter().map(|chat| (chat.chat_id.clone(), chat.bot_id.clone())).collect();
        let missing_chats: Vec<(String, String)> =
            authoritative_chats.iter().filter(|(chat_id, _)| !stored_chats.contains_key(chat_id)).cloned().collect();
        let orphaned_chats = stored_chats.keys().filter(|chat_id| !authoritative_chat_ids.contains(*chat_id)).count();
        let mismatched_chat = authoritative_chats
            .iter()
            .any(|(chat_id, bot_id)| stored_chats.get(chat_id).is_some_and(|stored| stored != bot_id));
        if orphaned_chats > 0 || mismatched_chat {
            return Err(unavailable("Bot chat access inventory does not match chat storage."));
        }
        if self.state.legacy_migration.is_some() {
            if !audit.missing_bot_ids.is_empty() || !missing_chats.is_empty() {
                return Err(unavailable("Legacy Bot migration is already sealed."));
            }
            for bot_id in input.bot_ids {
                self.assert_bot_authority_matches_identity(bot_id, archived_bots.contains(bot_id))?;
            }
            return input.bot_ids.iter().map(|bot_id| project_bot_access_view(&self.state, bot_id)).collect();
        }
        let timestamp = self.timestamp()?;
        for bot_id in &audit.missing_bot_ids {
            let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Policy)?;
            self.state.policies.push(StoredBotCapabilityPolicy {
                bot_id: bot_id.clone(),
                authority_status: if archived_bots.contains(bot_id) { AUTHORITY_ARCHIVED } else { AUTHORITY_ACTIVE }
                    .to_owned(),
                access_mode: "full".to_owned(),
                catalog_revision: catalog_revision.clone(),
                policy_epoch: 1,
                revision,
                revision_sequence,
                created_at: timestamp,
                updated_at: timestamp,
                vision_model: None,
                web_search_enabled: Some(false),
                model: None,
                custom: None,
                binding: None,
            });
        }
        if self.state.chats.len() + missing_chats.len() > limits::CHATS {
            return Err(unavailable("Bot chat access policy storage is at capacity."));
        }
        for (chat_id, bot_id) in missing_chats {
            let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Chat)?;
            self.state.chats.push(StoredBotChatCapabilityPolicy {
                chat_id,
                bot_id,
                mode: "inherit".to_owned(),
                catalog_revision: catalog_revision.clone(),
                policy_epoch: 1,
                revision,
                revision_sequence,
                created_at: timestamp,
                updated_at: timestamp,
                custom: None,
            });
        }
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Migration)?;
        self.state.legacy_migration =
            Some(StoredBotLegacyMigration { completed_at: timestamp, revision, revision_sequence });
        input.bot_ids.iter().map(|bot_id| project_bot_access_view(&self.state, bot_id)).collect()
    }

    /// `createBotPolicy`.
    pub fn create_bot_policy(&mut self, input: &CreateBotPolicyInput<'_>) -> CapResult<BotAccessView> {
        let bot_id =
            assert_bot_identity(input.bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if self.state.policies.iter().any(|entry| entry.bot_id == bot_id) {
            return Err(unavailable("This Bot already has an access policy."));
        }
        if self.state.policies.len() >= limits::BOTS {
            return Err(unavailable("Bot access policy storage is at capacity."));
        }
        let access = parse_bot_access_update(input.access)?;
        Self::assert_catalog(input.catalog, access.catalog_revision())?;
        if let BotAccessUpdate::Custom { custom, .. } = &access {
            validate_selection_against_catalog(custom, input.catalog, &SelectionValidationOptions::default())?;
        }
        validate_vision_selection_against_catalog(access.vision_model().and_then(|v| v), input.catalog)?;
        let binding = Self::binding_for_custom_access(&access, input.binding)?;
        let model = Self::model_for_full_access(&access, input.model_binding, None)?;
        let vision_model = Self::vision_model_for_access(&access, input.vision_model_binding, None)?;
        let timestamp = self.timestamp()?;
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Policy)?;
        let catalog_revision = access.catalog_revision().to_owned();
        let (access_mode, web_search_enabled, custom, binding_out) = match &access {
            BotAccessUpdate::Full { web_search_enabled, .. } => {
                ("full".to_owned(), Some(*web_search_enabled == Some(true)), None, None)
            }
            BotAccessUpdate::Custom { custom, .. } => {
                ("custom".to_owned(), None, Some(clone_bot_custom_selection(custom)), binding)
            }
        };
        self.state.policies.push(StoredBotCapabilityPolicy {
            bot_id: bot_id.clone(),
            authority_status: AUTHORITY_ACTIVE.to_owned(),
            access_mode,
            catalog_revision,
            policy_epoch: 1,
            revision,
            revision_sequence,
            created_at: timestamp,
            updated_at: timestamp,
            vision_model: match vision_model {
                Some(v) => Some(clone_stored_model_authority(&v)?),
                None => None,
            },
            web_search_enabled,
            model: match model {
                Some(m) => Some(clone_stored_model_authority(&m)?),
                None => None,
            },
            custom,
            binding: binding_out,
        });
        project_bot_access_view(&self.state, &bot_id)
    }

    /// `updateBotPolicy`.
    pub fn update_bot_policy(&mut self, input: &UpdateBotPolicyInput<'_>) -> CapResult<BotPolicyUpdateResult> {
        let policy = self.policy(input.bot_id)?.clone();
        Self::assert_policy_revision(&policy, input.expected_revision)?;
        let access = parse_bot_access_update(input.access)?;
        Self::assert_catalog(input.catalog, access.catalog_revision())?;
        if let BotAccessUpdate::Custom { custom, .. } = &access {
            let retained = if policy.is_custom() {
                policy.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            validate_selection_against_catalog(
                custom,
                input.catalog,
                &SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained) },
            )?;
        }
        validate_vision_selection_against_catalog(access.vision_model().and_then(|v| v), input.catalog)?;
        let binding = Self::binding_for_custom_access(&access, input.binding)?;
        let previous_model = stored_bot_model_authority(&policy);
        let previous_vision_model = policy.vision_model.as_ref();
        let full_model = Self::model_for_full_access(&access, input.model_binding, Some(&policy))?;
        let next_model = match &access {
            BotAccessUpdate::Custom { custom, .. } => binding.as_ref().map(|b| StoredBotModelAuthority {
                selection: BotModelSelection {
                    provider_id: custom.provider_id.clone(),
                    model_id: custom.model_id.clone(),
                },
                binding: b.provider.clone(),
            }),
            BotAccessUpdate::Full { .. } => full_model.clone(),
        };
        let next_vision_model =
            Self::vision_model_for_access(&access, input.vision_model_binding, previous_vision_model)?;
        let model_changed =
            model_authority_fingerprint(previous_model.as_ref()) != model_authority_fingerprint(next_model.as_ref());
        let vision_model_changed = model_authority_fingerprint(previous_vision_model)
            != model_authority_fingerprint(next_vision_model.as_ref());
        let binding_changed = policy.is_custom()
            && matches!(access, BotAccessUpdate::Custom { .. })
            && match (&policy.binding, &binding) {
                (Some(previous), Some(next)) => {
                    bound_bot_custom_selection_fingerprint(previous).ok()
                        != bound_bot_custom_selection_fingerprint(next).ok()
                }
                _ => true,
            };
        let full_web_search_enabled = match &access {
            BotAccessUpdate::Full { web_search_enabled, .. } => web_search_enabled.unwrap_or(if policy.is_full() {
                policy.web_search_enabled == Some(true)
            } else {
                false
            }),
            BotAccessUpdate::Custom { .. } => false,
        };
        let previous_full_web_search_enabled = policy.is_full() && policy.web_search_enabled == Some(true);
        let web_search_changed = previous_full_web_search_enabled
            != (matches!(access, BotAccessUpdate::Full { .. }) && full_web_search_enabled);
        let web_search_narrowed = previous_full_web_search_enabled && !full_web_search_enabled;
        let narrowed = bot_policy_transition_narrows(&policy, &access) || binding_changed || web_search_narrowed;
        let authority_changed = narrowed || model_changed || vision_model_changed || web_search_changed;
        if authority_changed && policy.policy_epoch >= MAX_SAFE_INTEGER {
            return Err(CapabilityError::Message("Bot capability policy epoch is exhausted.".to_owned()));
        }
        let unchanged = policy.access_mode == access_mode_string(&access)
            && policy.catalog_revision == access.catalog_revision()
            && !model_changed
            && !vision_model_changed
            && !web_search_changed
            && (policy.is_full()
                || match &access {
                    BotAccessUpdate::Custom { custom, .. } => {
                        policy.custom.as_ref().is_some_and(|prev| bot_custom_selections_equal(prev, custom))
                            && !binding_changed
                    }
                    BotAccessUpdate::Full { .. } => false,
                });
        if unchanged {
            return Ok(BotPolicyUpdateResult {
                view: project_bot_access_view(&self.state, &policy.bot_id)?,
                narrowed: false,
                authority_changed: false,
                policy_epoch: policy.policy_epoch,
                narrowed_chats: Vec::new(),
            });
        }
        let timestamp = self.timestamp()?;
        let policy_index = self.state.policies.iter().position(|entry| entry.bot_id == policy.bot_id).unwrap_or(0);
        let next_epoch = if authority_changed { policy.policy_epoch + 1 } else { policy.policy_epoch };
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Policy)?;
        let catalog_revision = access.catalog_revision().to_owned();
        let next_policy = match &access {
            BotAccessUpdate::Custom { custom, .. } => StoredBotCapabilityPolicy {
                bot_id: policy.bot_id.clone(),
                authority_status: policy.authority_status.clone(),
                access_mode: "custom".to_owned(),
                catalog_revision,
                policy_epoch: next_epoch,
                revision,
                revision_sequence,
                created_at: policy.created_at,
                updated_at: policy.updated_at.max(timestamp),
                vision_model: match &next_vision_model {
                    Some(v) => Some(clone_stored_model_authority(v)?),
                    None => None,
                },
                web_search_enabled: None,
                model: None,
                custom: Some(clone_bot_custom_selection(custom)),
                binding: binding.clone(),
            },
            BotAccessUpdate::Full { .. } => StoredBotCapabilityPolicy {
                bot_id: policy.bot_id.clone(),
                authority_status: policy.authority_status.clone(),
                access_mode: "full".to_owned(),
                catalog_revision,
                policy_epoch: next_epoch,
                revision,
                revision_sequence,
                created_at: policy.created_at,
                updated_at: policy.updated_at.max(timestamp),
                vision_model: match &next_vision_model {
                    Some(v) => Some(clone_stored_model_authority(v)?),
                    None => None,
                },
                web_search_enabled: Some(full_web_search_enabled),
                model: match &next_model {
                    Some(m) => Some(clone_stored_model_authority(m)?),
                    None => None,
                },
                custom: None,
                binding: None,
            },
        };
        self.state.policies[policy_index] = next_policy;
        let mut narrowed_chats: Vec<(String, i64)> = Vec::new();
        if (narrowed && self.state.policies[policy_index].is_custom()) || (model_changed && next_model.is_some()) {
            for index in 0..self.state.chats.len() {
                let chat = self.state.chats[index].clone();
                if chat.bot_id != policy.bot_id || chat.mode != "custom" {
                    continue;
                }
                if let Some(canonical) = input.canonical_chat_id
                    && chat.chat_id != canonical
                {
                    continue;
                }
                let current_policy = self.state.policies[policy_index].clone();
                let custom = if narrowed && current_policy.is_custom() {
                    let policy_custom =
                        current_policy.custom.as_ref().map(clone_bot_custom_selection).unwrap_or_else(|| {
                            BotCustomSelection {
                                provider_id: String::new(),
                                model_id: String::new(),
                                file_scope_ids: Vec::new(),
                                shell_enabled: false,
                                connection_ids: Vec::new(),
                                skill_ids: Vec::new(),
                                other_capability_ids: Vec::new(),
                            }
                        });
                    let chat_custom = chat.custom.clone().unwrap_or_else(|| policy_custom.clone());
                    intersect_bot_custom_selections(&chat_custom, &policy_custom, Some(&input.catalog.file_scopes))
                } else {
                    let Some(next_model) = &next_model else { continue };
                    let mut base = chat.custom.as_ref().map(clone_bot_custom_selection).unwrap_or(BotCustomSelection {
                        provider_id: String::new(),
                        model_id: String::new(),
                        file_scope_ids: Vec::new(),
                        shell_enabled: false,
                        connection_ids: Vec::new(),
                        skill_ids: Vec::new(),
                        other_capability_ids: Vec::new(),
                    });
                    base.provider_id = next_model.selection.provider_id.clone();
                    base.model_id = next_model.selection.model_id.clone();
                    base
                };
                if chat.custom.as_ref().is_some_and(|existing| bot_custom_selections_equal(&custom, existing)) {
                    continue;
                }
                if chat.policy_epoch >= MAX_SAFE_INTEGER {
                    return Err(CapabilityError::Message("Bot chat capability policy epoch is exhausted.".to_owned()));
                }
                let (chat_revision, chat_sequence) = self.issue_revision(BotCapabilityRevisionKind::Chat)?;
                let next_chat_epoch = chat.policy_epoch + 1;
                self.state.chats[index] = StoredBotChatCapabilityPolicy {
                    chat_id: chat.chat_id.clone(),
                    bot_id: chat.bot_id.clone(),
                    mode: "custom".to_owned(),
                    catalog_revision: access.catalog_revision().to_owned(),
                    policy_epoch: next_chat_epoch,
                    revision: chat_revision,
                    revision_sequence: chat_sequence,
                    created_at: chat.created_at,
                    updated_at: chat.updated_at.max(timestamp),
                    custom: Some(custom),
                };
                narrowed_chats.push((chat.chat_id, next_chat_epoch));
            }
        }
        let view = project_bot_access_view(&self.state, &policy.bot_id)?;
        Ok(BotPolicyUpdateResult { view, narrowed, authority_changed, policy_epoch: next_epoch, narrowed_chats })
    }

    /// `createChatPolicy`.
    pub fn create_chat_policy(&mut self, input: &CreateChatPolicyInput<'_>) -> CapResult<BotChatAccessView> {
        let chat_id =
            assert_bot_identity(input.chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let policy = self.policy(input.bot_id)?.clone();
        if policy.authority_status != AUTHORITY_ACTIVE {
            return Err(unavailable("Archived Bots cannot create conversations."));
        }
        Self::assert_policy_revision(&policy, input.expected_bot_policy_revision)?;
        Self::assert_catalog(input.catalog, &input.catalog.revision)?;
        if self.state.chats.iter().any(|entry| entry.chat_id == chat_id) {
            return Err(unavailable("This chat already has a Bot access policy."));
        }
        if self.state.chats.len() >= limits::CHATS {
            return Err(unavailable("Bot chat access policy storage is at capacity."));
        }
        let custom = match input.custom {
            Some(value) => Some(parse_bot_custom_selection(value)?),
            None => None,
        };
        if let Some(custom) = &custom {
            let retained = if policy.is_custom() {
                policy.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            validate_selection_against_catalog(
                custom,
                input.catalog,
                &SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained) },
            )?;
            if policy.is_custom()
                && !policy.custom.as_ref().is_some_and(|policy_custom| {
                    bot_custom_selection_is_subset(custom, policy_custom, Some(&input.catalog.file_scopes))
                })
            {
                return Err(CapabilityError::Subset);
            }
        }
        let timestamp = self.timestamp()?;
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Chat)?;
        let mode = if custom.is_some() { "custom" } else { "inherit" };
        self.state.chats.push(StoredBotChatCapabilityPolicy {
            chat_id: chat_id.clone(),
            bot_id: policy.bot_id.clone(),
            mode: mode.to_owned(),
            catalog_revision: input.catalog.revision.clone(),
            policy_epoch: 1,
            revision,
            revision_sequence,
            created_at: timestamp,
            updated_at: timestamp,
            custom: custom.map(|c| clone_bot_custom_selection(&c)),
        });
        project_bot_chat_access_view(&self.state, &chat_id)
    }

    /// `updateChatPolicy`.
    pub fn update_chat_policy(&mut self, input: &UpdateChatPolicyInput<'_>) -> CapResult<BotChatPolicyUpdateResult> {
        let chat = self.chat(input.chat_id)?.clone();
        Self::assert_chat_revision(&chat, input.expected_revision)?;
        let policy = self.policy(&chat.bot_id)?.clone();
        let access = parse_bot_chat_access_update(input.access)?;
        Self::assert_catalog(input.catalog, access.catalog_revision())?;
        Self::assert_policy_revision(&policy, access.expected_bot_policy_revision())?;
        if let BotChatAccessUpdate::Custom { custom, .. } = &access {
            let retained = if chat.is_custom() {
                chat.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else if policy.is_custom() {
                policy.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            validate_selection_against_catalog(
                custom,
                input.catalog,
                &SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained) },
            )?;
            if let Some(model) = stored_bot_model_authority(&policy)
                && (custom.provider_id != model.selection.provider_id || custom.model_id != model.selection.model_id)
            {
                return Err(CapabilityError::Subset);
            }
            if policy.is_custom()
                && !policy.custom.as_ref().is_some_and(|policy_custom| {
                    bot_custom_selection_is_subset(custom, policy_custom, Some(&input.catalog.file_scopes))
                })
            {
                return Err(CapabilityError::Subset);
            }
        }
        let narrowed = bot_chat_transition_narrows(&chat, &access);
        if narrowed && chat.policy_epoch >= MAX_SAFE_INTEGER {
            return Err(CapabilityError::Message("Bot chat capability policy epoch is exhausted.".to_owned()));
        }
        let access_mode = match &access {
            BotChatAccessUpdate::Inherit { .. } => "inherit",
            BotChatAccessUpdate::Custom { .. } => "custom",
        };
        let unchanged = chat.mode == access_mode
            && chat.catalog_revision == access.catalog_revision()
            && (chat.mode == "inherit"
                || match &access {
                    BotChatAccessUpdate::Custom { custom, .. } => {
                        chat.custom.as_ref().is_some_and(|prev| bot_custom_selections_equal(prev, custom))
                    }
                    BotChatAccessUpdate::Inherit { .. } => false,
                });
        if unchanged {
            return Ok(BotChatPolicyUpdateResult {
                view: project_bot_chat_access_view(&self.state, &chat.chat_id)?,
                narrowed: false,
                policy_epoch: chat.policy_epoch,
            });
        }
        let timestamp = self.timestamp()?;
        let epoch = if narrowed { chat.policy_epoch + 1 } else { chat.policy_epoch };
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Chat)?;
        let index = self.state.chats.iter().position(|entry| entry.chat_id == chat.chat_id).unwrap_or(0);
        self.state.chats[index] = StoredBotChatCapabilityPolicy {
            chat_id: chat.chat_id.clone(),
            bot_id: chat.bot_id.clone(),
            mode: access_mode.to_owned(),
            catalog_revision: access.catalog_revision().to_owned(),
            policy_epoch: epoch,
            revision,
            revision_sequence,
            created_at: chat.created_at,
            updated_at: chat.updated_at.max(timestamp),
            custom: match &access {
                BotChatAccessUpdate::Custom { custom, .. } => Some(clone_bot_custom_selection(custom)),
                BotChatAccessUpdate::Inherit { .. } => None,
            },
        };
        Ok(BotChatPolicyUpdateResult {
            view: project_bot_chat_access_view(&self.state, &chat.chat_id)?,
            narrowed,
            policy_epoch: epoch,
        })
    }

    /// `copyChatPolicy`.
    pub fn copy_chat_policy(
        &mut self,
        source_chat_id: &str,
        target_chat_id: &str,
        bot_id: &str,
    ) -> CapResult<BotChatAccessView> {
        let source = self.chat(source_chat_id)?.clone();
        let bot_id = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if self.policy(&bot_id)?.authority_status != AUTHORITY_ACTIVE {
            return Err(unavailable("Archived Bots cannot copy conversations."));
        }
        let target_chat_id =
            assert_bot_identity(target_chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        if source.bot_id != bot_id {
            return Err(unavailable_default());
        }
        if self.state.chats.iter().any(|entry| entry.chat_id == target_chat_id) {
            return Err(unavailable("The copied chat already has an access policy."));
        }
        if self.state.chats.len() >= limits::CHATS {
            return Err(unavailable("Bot chat access policy storage is at capacity."));
        }
        let timestamp = self.timestamp()?;
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Chat)?;
        self.state.chats.push(StoredBotChatCapabilityPolicy {
            chat_id: target_chat_id.clone(),
            bot_id,
            mode: source.mode.clone(),
            catalog_revision: source.catalog_revision.clone(),
            policy_epoch: 1,
            revision,
            revision_sequence,
            created_at: timestamp,
            updated_at: timestamp,
            custom: source.custom.as_ref().map(clone_bot_custom_selection),
        });
        project_bot_chat_access_view(&self.state, &target_chat_id)
    }

    /// `deleteChatPolicy`.
    pub fn delete_chat_policy(&mut self, chat_id: &str, bot_id: &str) -> CapResult<bool> {
        let chat_id = assert_bot_identity(chat_id, "chat").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let bot_id = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let Some(index) = self.state.chats.iter().position(|entry| entry.chat_id == chat_id) else {
            return Ok(false);
        };
        if self.state.chats[index].bot_id != bot_id {
            return Err(unavailable_default());
        }
        self.state.chats.remove(index);
        self.issue_deletion_commit()?;
        Ok(true)
    }

    /// `rollbackUncommittedBotPolicy`.
    pub fn rollback_uncommitted_bot_policy(&mut self, bot_id: &str, identity_committed: bool) -> CapResult<bool> {
        if identity_committed {
            return Err(unavailable("A committed Bot identity cannot hard-delete its access policy."));
        }
        let bot_id = assert_bot_identity(bot_id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        let Some(index) = self.state.policies.iter().position(|entry| entry.bot_id == bot_id) else {
            return Ok(false);
        };
        self.state.policies.remove(index);
        self.state.chats.retain(|entry| entry.bot_id != bot_id);
        self.issue_deletion_commit()?;
        Ok(true)
    }

    /// `reconcileIncarnationNamespace`.
    pub fn reconcile_incarnation_namespace(
        &mut self,
        namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        partition: Option<&str>,
    ) -> CapResult<Vec<BotCapabilityIncarnation>> {
        if resources.len() > MAX_INCARNATIONS_PER_NAMESPACE {
            return Err(unavailable("Bot capability incarnation request exceeds its bound."));
        }
        let partition = partition.unwrap_or("global").to_owned();
        if !is_incarnation_id(&partition) {
            return Err(unavailable("Bot capability incarnation partition is invalid."));
        }
        eprintln!(
            "DEBUGX reconcile {namespace:?} {partition} n={} had={:?} now={:?}",
            resources.len(),
            self.state.incarnations.namespace_mut(namespace).iter().find(|e| e.source_id == "custom:lmstudio"),
            resources.iter().find(|r| r.source_id == "custom:lmstudio").map(|r| &r.credential_signature),
        );
        let mut seen: HashSet<String> = HashSet::new();
        for resource in resources {
            if !is_incarnation_id(&resource.source_id)
                || !is_exact_hash(&resource.credential_signature)
                || !seen.insert(resource.source_id.clone())
            {
                return Err(unavailable("Bot capability incarnation request contains an invalid resource."));
            }
        }
        let namespace_entries = self.state.incarnations.namespace_mut(namespace);
        let partition_indices: Vec<usize> = namespace_entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.partition == partition)
            .map(|(index, _)| index)
            .collect();
        let previously_present: std::collections::HashMap<String, bool> = partition_indices
            .iter()
            .map(|&index| (namespace_entries[index].source_id.clone(), namespace_entries[index].present))
            .collect();
        let mut changed = false;
        let mut result = Vec::with_capacity(resources.len());
        for resource in resources {
            let existing_index = namespace_entries
                .iter()
                .position(|entry| entry.partition == partition && entry.source_id == resource.source_id);
            let index = match existing_index {
                Some(index) => index,
                None => {
                    if namespace_entries.len() >= MAX_INCARNATIONS_PER_NAMESPACE {
                        return Err(unavailable("Bot capability incarnation storage is at capacity."));
                    }
                    let resource_incarnation =
                        parse_incarnation_token(Some(&Value::String((self.dependencies.mint_incarnation)())))?;
                    let credential_incarnation =
                        parse_incarnation_token(Some(&Value::String((self.dependencies.mint_incarnation)())))?;
                    namespace_entries.push(StoredBotCapabilityIncarnation {
                        partition: partition.clone(),
                        source_id: resource.source_id.clone(),
                        resource_incarnation,
                        credential_signature: resource.credential_signature.clone(),
                        credential_incarnation,
                        present: true,
                    });
                    changed = true;
                    namespace_entries.len() - 1
                }
            };
            if existing_index.is_some() {
                let entry = &mut namespace_entries[index];
                if previously_present.get(&entry.source_id) == Some(&false) {
                    let resource_incarnation =
                        parse_incarnation_token(Some(&Value::String((self.dependencies.mint_incarnation)())))?;
                    let credential_incarnation =
                        parse_incarnation_token(Some(&Value::String((self.dependencies.mint_incarnation)())))?;
                    entry.resource_incarnation = resource_incarnation;
                    entry.credential_incarnation = credential_incarnation;
                    changed = true;
                } else if entry.credential_signature != resource.credential_signature {
                    entry.credential_incarnation =
                        parse_incarnation_token(Some(&Value::String((self.dependencies.mint_incarnation)())))?;
                    changed = true;
                }
                if entry.credential_signature != resource.credential_signature || !entry.present {
                    changed = true;
                }
                entry.credential_signature = resource.credential_signature.clone();
                entry.present = true;
            }
            let entry = &namespace_entries[index];
            result.push(BotCapabilityIncarnation {
                source_id: entry.source_id.clone(),
                resource_incarnation: entry.resource_incarnation.clone(),
                credential_incarnation: entry.credential_incarnation.clone(),
            });
        }
        for &index in &partition_indices {
            let present = seen.contains(&namespace_entries[index].source_id);
            if namespace_entries[index].present != present {
                changed = true;
            }
            namespace_entries[index].present = present;
        }
        if changed {
            eprintln!("DEBUGX changed at {}", std::backtrace::Backtrace::force_capture().to_string().lines().filter(|l| l.contains("aiden_")).take(40).collect::<Vec<_>>().join(" <"));
            namespace_entries.sort_by(|left, right| {
                let left_key = format!("{}\0{}", left.partition, left.source_id);
                let right_key = format!("{}\0{}", right.partition, right.source_id);
                left_key.cmp(&right_key)
            });
            self.issue_deletion_commit()?;
        }
        Ok(result)
    }

    /// `acknowledgeNotice`.
    pub fn acknowledge_notice(
        &mut self,
        audience_id: &str,
        value: &Value,
        keep_review_first: bool,
    ) -> CapResult<BotNoticeStatus> {
        let safe_audience = assert_notice_audience(audience_id)?;
        let acknowledgement = parse_bot_notice_acknowledgement(value)?;
        if let Some(existing) = self.state.notices.iter_mut().find(|entry| entry.audience_id == safe_audience) {
            if keep_review_first && existing.decision == BotNoticeDecision::CustomizeFirst {
                return project_bot_notice_status(&self.state, &safe_audience);
            }
            if existing.decision != acknowledgement.decision {
                if existing.decision != BotNoticeDecision::CustomizeFirst
                    || acknowledgement.decision != BotNoticeDecision::ContinueFull
                {
                    return Err(CapabilityError::RevisionConflict(existing.revision.clone()));
                }
                let timestamp = self.timestamp()?;
                let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Notice)?;
                let existing = self
                    .state
                    .notices
                    .iter_mut()
                    .find(|entry| entry.audience_id == safe_audience)
                    .ok_or_else(unavailable_default)?;
                existing.decision = BotNoticeDecision::ContinueFull;
                existing.accepted_at = timestamp;
                existing.revision = revision;
                existing.revision_sequence = revision_sequence;
            }
            return project_bot_notice_status(&self.state, &safe_audience);
        }
        if self.state.notices.len() >= limits::NOTICE_AUDIENCES {
            return Err(unavailable("Bot access notice storage is at capacity."));
        }
        let timestamp = self.timestamp()?;
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Notice)?;
        self.state.notices.push(StoredBotNoticeAcceptance {
            audience_id: safe_audience.clone(),
            version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
            decision: acknowledgement.decision,
            accepted_at: timestamp,
            revision,
            revision_sequence,
        });
        project_bot_notice_status(&self.state, &safe_audience)
    }

    /// `revokeNoticeAudience`.
    pub fn revoke_notice_audience(&mut self, audience_id: &str) -> CapResult<bool> {
        let safe_audience = assert_notice_audience(audience_id)?;
        let Some(index) = self.state.notices.iter().position(|entry| entry.audience_id == safe_audience) else {
            return Ok(false);
        };
        self.state.notices.remove(index);
        self.issue_deletion_commit()?;
        Ok(true)
    }

    /// `assertBotMayAct`.
    pub fn assert_bot_may_act(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: Option<&str>,
    ) -> CapResult<BotActAuthority> {
        let audience = assert_notice_audience(audience_id)?;
        let notice = self.state.notices.iter().find(|entry| entry.audience_id == audience);
        let Some(notice) = notice else {
            return Err(CapabilityError::NoticeRequired);
        };
        let policy = self.policy(bot_id)?;
        if policy.authority_status != AUTHORITY_ACTIVE {
            return Err(unavailable("This Bot is archived and cannot act."));
        }
        let Some(chat_id) = chat_id else {
            if notice.decision != BotNoticeDecision::ContinueFull && policy.is_full() {
                return Err(CapabilityError::NoticeRequired);
            }
            return Ok(BotActAuthority {
                policy: clone_policy(policy)?,
                chat: None,
                effective_custom: if policy.is_custom() {
                    policy.custom.as_ref().map(clone_bot_custom_selection)
                } else {
                    None
                },
            });
        };
        let chat = self.chat(chat_id)?;
        if chat.bot_id != policy.bot_id {
            return Err(unavailable_default());
        }
        let effective_custom = if chat.is_custom() {
            chat.custom.as_ref().map(clone_bot_custom_selection)
        } else if policy.is_custom() {
            policy.custom.as_ref().map(clone_bot_custom_selection)
        } else {
            None
        };
        if notice.decision != BotNoticeDecision::ContinueFull && effective_custom.is_none() {
            return Err(CapabilityError::NoticeRequired);
        }
        Ok(BotActAuthority { policy: clone_policy(policy)?, chat: Some(clone_chat_policy(chat)), effective_custom })
    }

    fn stale_model_refreshes(
        policy: &StoredBotCapabilityPolicy,
        snapshot: &BotCapabilityCatalogSnapshot,
    ) -> CapResult<(Option<BoundBotProviderModel>, Option<BoundBotProviderModel>)> {
        let model = if policy.is_full() {
            match &policy.model {
                Some(model) => refresh_bound_bot_provider_model(&model.binding, snapshot)
                    .map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
                None => None,
            }
        } else {
            None
        };
        let vision_model = match &policy.vision_model {
            Some(vision) => refresh_bound_bot_provider_model(&vision.binding, snapshot)
                .map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
            None => None,
        };
        Ok((model, vision_model))
    }

    /// `hasStaleModelBindings`.
    pub fn has_stale_model_bindings(&self, bot_id: &str, snapshot: &BotCapabilityCatalogSnapshot) -> CapResult<bool> {
        let policy = self.policy(bot_id)?;
        let (model, vision) = Self::stale_model_refreshes(policy, snapshot)?;
        Ok(model.is_some() || vision.is_some())
    }

    /// `refreshStaleModelBindings`.
    pub fn refresh_stale_model_bindings(
        &mut self,
        bot_id: &str,
        snapshot: &BotCapabilityCatalogSnapshot,
    ) -> CapResult<bool> {
        let policy = self.policy(bot_id)?.clone();
        let (model_refresh, vision_refresh) = Self::stale_model_refreshes(&policy, snapshot)?;
        if model_refresh.is_none() && vision_refresh.is_none() {
            return Ok(false);
        }
        let refreshed = |authority: &StoredBotModelAuthority,
                         binding: Option<BoundBotProviderModel>|
         -> CapResult<StoredBotModelAuthority> {
            match binding {
                Some(binding) => Ok(StoredBotModelAuthority {
                    selection: authority.selection.clone(),
                    binding: clone_bound_bot_provider_model(&binding)
                        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
                }),
                None => clone_stored_model_authority(authority),
            }
        };
        let vision_model = match &policy.vision_model {
            Some(vision) => Some(refreshed(vision, vision_refresh)?),
            None => None,
        };
        let (revision, revision_sequence) = self.issue_revision(BotCapabilityRevisionKind::Policy)?;
        let timestamp = self.timestamp()?;
        let updated_at = policy.updated_at.max(timestamp);
        let model = match &policy.model {
            Some(model) => Some(refreshed(model, model_refresh)?),
            None => None,
        };
        let next = StoredBotCapabilityPolicy {
            bot_id: policy.bot_id.clone(),
            authority_status: policy.authority_status.clone(),
            access_mode: policy.access_mode.clone(),
            catalog_revision: policy.catalog_revision.clone(),
            policy_epoch: policy.policy_epoch,
            revision,
            revision_sequence,
            created_at: policy.created_at,
            updated_at,
            vision_model,
            web_search_enabled: policy.web_search_enabled,
            model,
            custom: policy.custom.as_ref().map(clone_bot_custom_selection),
            binding: match &policy.binding {
                Some(binding) => Some(
                    clone_bound_bot_custom_selection(binding)
                        .map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
                ),
                None => None,
            },
        };
        let index = self.state.policies.iter().position(|entry| entry.bot_id == policy.bot_id).unwrap_or(0);
        self.state.policies[index] = next;
        Ok(true)
    }

    /// `assertAuthorityBindingsCurrent`.
    pub fn assert_authority_bindings_current(
        &self,
        input: &AssertAuthorityBindingsCurrentInput<'_>,
    ) -> CapResult<Option<BoundBotCustomSelection>> {
        let policy = self.policy(input.bot_id)?;
        let routine = match input.routine_model_grant {
            Some(grant) => Some(inspect_bot_routine_model_grant(grant).map_err(CapabilityError::Message)?),
            None => None,
        };
        if routine.as_ref().is_some_and(|routine| routine.claim.bot_id != input.bot_id) {
            return Err(unavailable_default());
        }
        if let Some(routine) = &routine {
            assert_bound_bot_provider_model_current(&routine.binding, input.snapshot)?;
        } else {
            if let Some(model) = stored_bot_model_authority(policy) {
                assert_bound_bot_provider_model_current(&model.binding, input.snapshot)?;
            }
            if let Some(vision) = &policy.vision_model {
                assert_bound_bot_provider_model_current(&vision.binding, input.snapshot)?;
            }
        }
        if policy.is_custom() {
            let choices = input.skills_enabled.or(input.snapshot.catalog.skills_enabled);
            if let Some(binding) = &policy.binding {
                if routine.is_some() {
                    // The grant replaces the model only; every other choice must still be exact.
                    let issues: Vec<_> = bot_custom_selection_drift(binding, input.snapshot, choices)?
                        .into_iter()
                        .filter(|issue| {
                            !matches!(issue.group, BotCapabilityDriftGroup::Provider | BotCapabilityDriftGroup::Model)
                        })
                        .collect();
                    if !issues.is_empty() {
                        return Err(CapabilityError::Drift(BotCapabilityBindingDriftError { issues }));
                    }
                } else {
                    assert_bound_bot_custom_selection_current(binding, input.snapshot, choices)?;
                }
            }
        }
        if let Some(chat_id) = input.chat_id {
            let chat = self.chat(chat_id)?;
            if chat.bot_id != policy.bot_id {
                return Err(unavailable_default());
            }
            if chat.is_custom() {
                let mut selection =
                    chat.custom.as_ref().map(clone_bot_custom_selection).unwrap_or(BotCustomSelection {
                        provider_id: String::new(),
                        model_id: String::new(),
                        file_scope_ids: Vec::new(),
                        shell_enabled: false,
                        connection_ids: Vec::new(),
                        skill_ids: Vec::new(),
                        other_capability_ids: Vec::new(),
                    });
                if let Some(routine) = &routine {
                    selection.provider_id = routine.binding.provider_option.id.clone();
                    selection.model_id = routine.binding.model_option.id.clone();
                }
                if input.skills_enabled.or(input.snapshot.catalog.skills_enabled) == Some(false) {
                    selection.skill_ids.clear();
                }
                validate_selection_against_catalog(
                    &selection,
                    &input.snapshot.catalog,
                    &SelectionValidationOptions::default(),
                )?;
            }
        }
        match &policy.binding {
            Some(binding) if policy.is_custom() => Ok(Some(
                clone_bound_bot_custom_selection(binding).map_err(|e| CapabilityError::Unavailable(e.to_string()))?,
            )),
            _ => Ok(None),
        }
    }

    /// `inspectArchivedReadAuthority`.
    pub fn inspect_archived_read_authority(
        &self,
        bot_id: &str,
        chat_id: &str,
    ) -> CapResult<BotArchivedReadAuthoritySnapshot> {
        let policy = self.policy(bot_id)?;
        if policy.authority_status != AUTHORITY_ARCHIVED {
            return Err(unavailable("This Bot is not archived."));
        }
        let chat = self.chat(chat_id)?;
        if chat.bot_id != policy.bot_id {
            return Err(unavailable_default());
        }
        let effective_custom = if chat.is_custom() {
            chat.custom.as_ref().map(clone_bot_custom_selection)
        } else if policy.is_custom() {
            policy.custom.as_ref().map(clone_bot_custom_selection)
        } else {
            None
        };
        Ok(BotArchivedReadAuthoritySnapshot {
            policy: clone_policy(policy)?,
            chat: clone_chat_policy(chat),
            effective_custom,
        })
    }
}

fn access_mode_string(access: &BotAccessUpdate) -> &'static str {
    match access {
        BotAccessUpdate::Full { .. } => "full",
        BotAccessUpdate::Custom { .. } => "custom",
    }
}

/// `BotNoticeRevokePolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotNoticeRevokePolicy {
    /// Bot storage unavailable errors propagate.
    Required,
    /// Bot storage unavailable errors skip the revoke and call onUnavailable.
    WhenAvailable,
}

/// `revokeBotNoticeAudience`.
pub fn revoke_bot_notice_audience<F, O>(revoke: F, policy: BotNoticeRevokePolicy, on_unavailable: O) -> CapResult<()>
where
    F: FnOnce() -> CapResult<()>,
    O: FnOnce(),
{
    match revoke() {
        Ok(()) => Ok(()),
        Err(error) => {
            if policy == BotNoticeRevokePolicy::Required || !error.is_unavailable() {
                Err(error)
            } else {
                on_unavailable();
                Ok(())
            }
        }
    }
}

/// Unused-import guard for drift re-export used by downstream crates.
pub type BotCapabilityDriftIssues = Vec<BotCapabilityDriftIssue>;
