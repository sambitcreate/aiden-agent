//! Main-only Bot capability bindings: `main/services/bot-capability-bindings.ts`.
//!
//! Strict fail-closed decoders for the 0600 policy companion fields, opaque id minting
//! (HMAC-SHA256 with the persisted 32-byte key), drift detection, binding and tombstones.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, BotCapabilityOpaqueIdMint, BotCatalogConnectionResource, BotCatalogFileScopeResource,
    BotCatalogMcpToolResource, BotCatalogModelResource, BotCatalogProviderResource, FinalizeBotCapabilityCatalogInput,
    OpaqueNamespace, finalize_bot_capability_catalog, private_limits,
};
use crate::capability::connection_identity::{
    bot_connection_capability_identity, is_composio_service_capability, parse_bot_connection_access_identity,
};
use crate::capability::shared::{
    BotCapabilityOption, BotCustomSelection, BotFileScopeKind, BotFileScopeOption, BotModelOption, BotNoticeStatus,
    BotProviderOption, CapResult, CapabilityError, SelectionValidationOptions, bot_capability_facts_fingerprint,
    bot_file_scope_selection_guidance, bot_file_scope_selection_is_coherent, clone_bot_custom_selection,
    is_bounded_bot_text, is_path_safe_id, limits, parse_bot_custom_selection, validate_selection_against_catalog,
};
use crate::capability::shared::{base64url_no_pad, hmac_sha256};

/// `BOT_CAPABILITY_OPAQUE_KEY_BYTES`.
pub const BOT_CAPABILITY_OPAQUE_KEY_BYTES: usize = 32;
/// `BOT_CAPABILITY_BINDING_VERSION`.
pub const BOT_CAPABILITY_BINDING_VERSION: i64 = 1;

const OPAQUE_ID_DOMAIN_V1: &str = "aiden-bot-capability-v1";
const OPAQUE_ID_DOMAIN_V2: &str = "aiden-bot-capability-v2";

/// Key-backed opaque id mint (`createBotCapabilityOpaqueIdMint`).
#[derive(Debug, Clone)]
pub struct KeyedOpaqueIdMint {
    key: Vec<u8>,
}

impl KeyedOpaqueIdMint {
    /// Validate and copy a persisted 32-byte key.
    pub fn new(key: &[u8]) -> Result<Self, CapabilityError> {
        if key.len() != BOT_CAPABILITY_OPAQUE_KEY_BYTES {
            return Err(CapabilityError::Message(
                "Bot capability opaque ids require a persisted 32-byte key.".to_owned(),
            ));
        }
        Ok(Self { key: key.to_vec() })
    }

    fn with_domain(
        &self,
        domain: &str,
        namespace: OpaqueNamespace,
        source_identity: &str,
        exact_fingerprint: &str,
    ) -> Result<String, CapabilityError> {
        if exact_fingerprint.len() != 64
            || !exact_fingerprint.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || source_identity.is_empty()
        {
            return Err(CapabilityError::Message(
                "Cannot mint a Bot capability id from invalid exact facts.".to_owned(),
            ));
        }
        let mut chunks: Vec<&[u8]> =
            vec![domain.as_bytes(), b"\0", namespace.as_str().as_bytes(), b"\0", source_identity.as_bytes()];
        if domain == OPAQUE_ID_DOMAIN_V1 {
            chunks.push(b"\0");
            chunks.push(exact_fingerprint.as_bytes());
        }
        let digest = hmac_sha256(&self.key, &chunks);
        let id = format!("bc_{}_{}", namespace.as_str(), base64url_no_pad(&digest));
        if !is_path_safe_id(&id, limits::OPAQUE_ID_CHARS) {
            return Err(CapabilityError::Message(
                "Minted Bot capability id exceeded the public identity contract.".to_owned(),
            ));
        }
        Ok(id)
    }
}

impl BotCapabilityOpaqueIdMint for KeyedOpaqueIdMint {
    fn mint(&self, namespace: OpaqueNamespace, source_identity: &str, exact_fingerprint: &str) -> String {
        self.with_domain(OPAQUE_ID_DOMAIN_V2, namespace, source_identity, exact_fingerprint).unwrap_or_default()
    }

    fn legacy_mint(
        &self,
        namespace: OpaqueNamespace,
        source_identity: &str,
        exact_fingerprint: &str,
    ) -> Option<String> {
        self.with_domain(OPAQUE_ID_DOMAIN_V1, namespace, source_identity, exact_fingerprint).ok()
    }
}

/// `createBotCapabilityOpaqueIdMint`.
pub fn create_bot_capability_opaque_id_mint(persisted_key: &[u8]) -> Result<KeyedOpaqueIdMint, CapabilityError> {
    KeyedOpaqueIdMint::new(persisted_key)
}

/// `mintLegacyBotCapabilityOpaqueId`.
pub fn mint_legacy_bot_capability_opaque_id(
    persisted_key: &[u8],
    namespace: OpaqueNamespace,
    source_identity: &str,
    exact_fingerprint: &str,
) -> Result<String, CapabilityError> {
    let mint = KeyedOpaqueIdMint::new(persisted_key)?;
    mint.with_domain(OPAQUE_ID_DOMAIN_V1, namespace, source_identity, exact_fingerprint)
}

fn opaque_id_matches_mint(
    mint: &dyn BotCapabilityOpaqueIdMint,
    namespace: OpaqueNamespace,
    source_identity: &str,
    exact_fingerprint: &str,
    actual_id: &str,
) -> bool {
    if actual_id == mint.mint(namespace, source_identity, exact_fingerprint) {
        return true;
    }
    mint.legacy_mint(namespace, source_identity, exact_fingerprint).is_some_and(|legacy| actual_id == legacy)
}

/// `BotCapabilityDriftGroup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotCapabilityDriftGroup {
    /// Provider.
    Provider,
    /// Model.
    Model,
    /// File scope.
    FileScope,
    /// Shell.
    Shell,
    /// Connection.
    Connection,
    /// Skill.
    Skill,
    /// Ordinary capability.
    OtherCapability,
}

impl BotCapabilityDriftGroup {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Model => "model",
            Self::FileScope => "file_scope",
            Self::Shell => "shell",
            Self::Connection => "connection",
            Self::Skill => "skill",
            Self::OtherCapability => "other_capability",
        }
    }
}

/// `BotCapabilityDriftIssue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityDriftIssue {
    /// The drift group.
    pub group: BotCapabilityDriftGroup,
    /// Opaque public selection id when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_id: Option<String>,
    /// `unavailable` or `changed_or_removed`.
    pub reason: String,
}

/// `BotCapabilityBindingDriftError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityBindingDriftError {
    /// The drift issues.
    pub issues: Vec<BotCapabilityDriftIssue>,
}

impl std::fmt::Display for BotCapabilityBindingDriftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Some selected Bot access changed or is unavailable. Review it before this Bot acts.")
    }
}

impl std::error::Error for BotCapabilityBindingDriftError {}

/// `BoundBotProviderModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotProviderModel {
    /// Provider public option without models.
    pub provider_option: BotCapabilityOption,
    /// Model public option.
    pub model_option: BotModelOption,
    /// Main-only source provider id.
    pub source_provider_id: String,
    /// Main-only source model id.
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

/// `BoundBotFileScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotFileScope {
    /// Public option.
    pub option: BotFileScopeOption,
    /// Source id.
    pub source_id: String,
    /// Scope fingerprint.
    pub scope_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BoundBotShell`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotShell {
    /// Shell fingerprint.
    pub shell_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BoundBotConnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotConnection {
    /// Public option.
    pub option: BotCapabilityOption,
    /// Source id.
    pub source_id: String,
    /// Host-authored access identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_identity: Option<String>,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Toolset fingerprint.
    pub toolset_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
    /// Tools.
    pub tools: Vec<BotCatalogMcpToolResource>,
}

/// `BoundBotSkill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotSkill {
    /// Public option.
    pub option: BotCapabilityOption,
    /// Source id.
    pub source_id: String,
    /// Identity fingerprint.
    pub identity_fingerprint: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BoundBotOrdinaryCapability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotOrdinaryCapability {
    /// Public option.
    pub option: BotCapabilityOption,
    /// Kind.
    pub kind: String,
    /// Capability fingerprint.
    pub capability_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BoundBotCustomSelection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundBotCustomSelection {
    /// Version (always 1).
    pub version: i64,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Public selection.
    pub selection: BotCustomSelection,
    /// Bound provider/model.
    pub provider: BoundBotProviderModel,
    /// Bound file scopes.
    pub file_scopes: Vec<BoundBotFileScope>,
    /// Bound shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<BoundBotShell>,
    /// Bound connections.
    pub connections: Vec<BoundBotConnection>,
    /// Bound skills.
    pub skills: Vec<BoundBotSkill>,
    /// Bound ordinary capabilities.
    pub other_capabilities: Vec<BoundBotOrdinaryCapability>,
}

/// `ReconciledBotCustomSelection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconciledBotCustomSelection {
    /// `ready` or `drifted`.
    pub state: String,
    /// The public selection.
    pub selection: BotCustomSelection,
    /// Drift issues.
    pub issues: Vec<BotCapabilityDriftIssue>,
    /// Tombstone-augmented snapshot.
    pub catalog_snapshot: BotCapabilityCatalogSnapshot,
}

fn stored_record<'a>(
    value: &'a Value,
    label: &str,
    required: &[&str],
    optional: &[&str],
) -> CapResult<&'a Map<String, Value>> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Message(format!("{label} must be plain private data.")));
    };
    for key in map.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(CapabilityError::Message(format!("{label} contains an unsafe or unexpected field.")));
        }
    }
    if !required.iter().all(|key| map.contains_key(*key)) {
        return Err(CapabilityError::Message(format!("{label} is incomplete.")));
    }
    Ok(map)
}

fn stored_array<'a>(value: Option<&'a Value>, label: &str, maximum: usize) -> CapResult<&'a Vec<Value>> {
    let Some(Value::Array(items)) = value else {
        return Err(CapabilityError::Message(format!("{label} exceeds its private storage limit.")));
    };
    if items.len() > maximum {
        return Err(CapabilityError::Message(format!("{label} exceeds its private storage limit.")));
    }
    if items.iter().any(Value::is_null) {
        return Err(CapabilityError::Message(format!("{label} has a sparse or unsafe entry.")));
    }
    Ok(items)
}

fn is_exact_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn stored_fingerprint(value: Option<&Value>, label: &str) -> CapResult<String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(CapabilityError::Message(format!("{label} must be an exact SHA-256 digest.")));
    };
    if !is_exact_sha256(text) {
        return Err(CapabilityError::Message(format!("{label} must be an exact SHA-256 digest.")));
    }
    Ok(text.to_owned())
}

fn has_unsafe_identity_character(value: &str) -> bool {
    value.chars().any(|c| {
        let p = c as u32;
        p <= 0x1f || (0x7f..=0x9f).contains(&p) || (0x202a..=0x202e).contains(&p) || (0x2066..=0x2069).contains(&p)
    })
}

fn stored_source_identity(value: Option<&Value>, label: &str) -> CapResult<String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(CapabilityError::Message(format!("{label} has an invalid private identity.")));
    };
    let lower = text.to_ascii_lowercase();
    if !is_bounded_bot_text(text, private_limits::SOURCE_ID_CHARS, false)
        || has_unsafe_identity_character(text)
        || lower.starts_with("~/")
        || lower.starts_with('/')
        || text.as_bytes().get(1) == Some(&b':')
        || lower.starts_with("file://")
        || (text.len() >= 2
            && text.as_bytes()[1].is_ascii_alphabetic()
            && (text.as_bytes().get(2) == Some(&b'\\') || text.as_bytes().get(2) == Some(&b'/')))
    {
        return Err(CapabilityError::Message(format!("{label} has an invalid private identity.")));
    }
    Ok(text.to_owned())
}

fn stored_option(value: &Value, label: &str, allows_description: bool) -> CapResult<BotCapabilityOption> {
    let optional: &[&str] = if allows_description { &["description"] } else { &[] };
    let option = stored_record(value, label, &["id", "label", "available"], optional)?;
    let has_description = option.contains_key("description");
    let id = option.get("id").and_then(Value::as_str).unwrap_or("");
    let label_value = option.get("label").and_then(Value::as_str).unwrap_or("");
    let valid = is_path_safe_id(id, limits::OPAQUE_ID_CHARS)
        && is_bounded_bot_text(label_value, limits::LABEL_CHARS, false)
        && option.get("available").and_then(Value::as_bool) == Some(true)
        && (!has_description
            || option
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|d| is_bounded_bot_text(d, limits::DESCRIPTION_CHARS, true)));
    if !valid {
        return Err(CapabilityError::Message(format!("{label} is not a valid selected public option.")));
    }
    Ok(BotCapabilityOption {
        id: id.to_owned(),
        label: label_value.to_owned(),
        available: true,
        description: if has_description {
            Some(option.get("description").and_then(Value::as_str).unwrap_or("").to_owned())
        } else {
            None
        },
    })
}

fn stored_selection_ids(value: Option<&Value>, maximum: usize, label: &str) -> CapResult<Vec<String>> {
    let items = stored_array(value, label, maximum)?;
    let mut ids = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for candidate in items {
        let Some(id) = candidate.as_str() else {
            return Err(CapabilityError::Message(format!("{label} contains an invalid opaque id.")));
        };
        if !is_path_safe_id(id, limits::OPAQUE_ID_CHARS) {
            return Err(CapabilityError::Message(format!("{label} contains an invalid opaque id.")));
        }
        if !seen.insert(id.to_owned()) {
            return Err(CapabilityError::Message(format!("{label} contains duplicate opaque ids.")));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

fn parse_stored_selection(value: &Value) -> CapResult<BotCustomSelection> {
    let selection = stored_record(
        value,
        "Bot Custom private selection",
        &["providerId", "modelId", "fileScopeIds", "shellEnabled", "connectionIds", "skillIds", "otherCapabilityIds"],
        &[],
    )?;
    let provider_id = selection.get("providerId").and_then(Value::as_str).unwrap_or("");
    let model_id = selection.get("modelId").and_then(Value::as_str).unwrap_or("");
    let shell = selection.get("shellEnabled").and_then(Value::as_bool);
    if !is_path_safe_id(provider_id, limits::OPAQUE_ID_CHARS)
        || !is_path_safe_id(model_id, limits::OPAQUE_ID_CHARS)
        || shell.is_none()
    {
        return Err(CapabilityError::Message("Bot Custom private selection is invalid.".to_owned()));
    }
    let mut map = Map::new();
    map.insert("providerId".to_owned(), Value::String(provider_id.to_owned()));
    map.insert("modelId".to_owned(), Value::String(model_id.to_owned()));
    map.insert(
        "fileScopeIds".to_owned(),
        serde_json::to_value(stored_selection_ids(
            selection.get("fileScopeIds"),
            limits::FILE_SCOPES,
            "Bot Custom private file scopes",
        )?)
        .unwrap_or(Value::Null),
    );
    map.insert("shellEnabled".to_owned(), Value::Bool(shell.unwrap_or(false)));
    map.insert(
        "connectionIds".to_owned(),
        serde_json::to_value(stored_selection_ids(
            selection.get("connectionIds"),
            limits::CONNECTIONS,
            "Bot Custom private connections",
        )?)
        .unwrap_or(Value::Null),
    );
    map.insert(
        "skillIds".to_owned(),
        serde_json::to_value(stored_selection_ids(
            selection.get("skillIds"),
            limits::SKILLS,
            "Bot Custom private skills",
        )?)
        .unwrap_or(Value::Null),
    );
    map.insert(
        "otherCapabilityIds".to_owned(),
        serde_json::to_value(stored_selection_ids(
            selection.get("otherCapabilityIds"),
            limits::OTHER_CAPABILITIES,
            "Bot Custom private ordinary capabilities",
        )?)
        .unwrap_or(Value::Null),
    );
    parse_bot_custom_selection(&Value::Object(map))
}

fn stored_model_option(value: &Value) -> CapResult<BotModelOption> {
    let model = stored_record(value, "Bot bound model", &["id", "label", "available"], &["supportsImages"])?;
    let id = model.get("id").and_then(Value::as_str).unwrap_or("");
    let label = model.get("label").and_then(Value::as_str).unwrap_or("");
    let supports = model.get("supportsImages");
    let valid = is_path_safe_id(id, limits::OPAQUE_ID_CHARS)
        && is_bounded_bot_text(label, 160, false)
        && model.get("available").and_then(Value::as_bool) == Some(true)
        && supports.is_none_or(Value::is_boolean);
    if !valid {
        return Err(CapabilityError::Message("Bot bound model is not a valid selected public option.".to_owned()));
    }
    Ok(BotModelOption {
        id: id.to_owned(),
        label: label.to_owned(),
        available: true,
        supports_images: supports.and_then(Value::as_bool),
    })
}

fn exact_facts(stored: &str, calculated: Value, label: &str) -> CapResult<String> {
    let expected = bot_capability_facts_fingerprint(&calculated);
    if stored != expected {
        return Err(CapabilityError::Message(format!("{label} does not match its exact private facts.")));
    }
    Ok(stored.to_owned())
}

fn parse_bound_provider(value: &Value) -> CapResult<BoundBotProviderModel> {
    let provider = stored_record(
        value,
        "Bot bound provider/model",
        &[
            "providerOption",
            "modelOption",
            "sourceProviderId",
            "sourceModelId",
            "connectionFingerprint",
            "providerExactFingerprint",
            "modelFingerprint",
            "modelExactFingerprint",
        ],
        &[],
    )?;
    let provider_option =
        stored_option(provider.get("providerOption").unwrap_or(&Value::Null), "Bot bound provider", false)?;
    let model_option = stored_model_option(provider.get("modelOption").unwrap_or(&Value::Null))?;
    let source_provider_id = stored_source_identity(provider.get("sourceProviderId"), "Bot bound provider")?;
    let source_model_id = stored_source_identity(provider.get("sourceModelId"), "Bot bound model")?;
    let connection_fingerprint =
        stored_fingerprint(provider.get("connectionFingerprint"), "Bot bound provider connection")?;
    let provider_exact_fingerprint = exact_facts(
        &stored_fingerprint(provider.get("providerExactFingerprint"), "Bot bound provider exact fingerprint")?,
        json!({ "connectionFingerprint": connection_fingerprint }),
        "Bot bound provider fingerprint",
    )?;
    let model_fingerprint = stored_fingerprint(provider.get("modelFingerprint"), "Bot bound model fingerprint")?;
    let model_exact_fingerprint = exact_facts(
        &stored_fingerprint(provider.get("modelExactFingerprint"), "Bot bound model exact fingerprint")?,
        json!({ "connectionFingerprint": connection_fingerprint, "modelFingerprint": model_fingerprint }),
        "Bot bound model fingerprint",
    )?;
    Ok(BoundBotProviderModel {
        provider_option,
        model_option,
        source_provider_id,
        source_model_id,
        connection_fingerprint,
        provider_exact_fingerprint,
        model_fingerprint,
        model_exact_fingerprint,
    })
}

/// `parseBoundBotProviderModel`.
pub fn parse_bound_bot_provider_model(value: &Value) -> CapResult<BoundBotProviderModel> {
    parse_bound_provider(value)
}

/// `cloneBoundBotProviderModel`.
pub fn clone_bound_bot_provider_model(value: &BoundBotProviderModel) -> CapResult<BoundBotProviderModel> {
    parse_bound_provider(&serde_json::to_value(value).map_err(|e| CapabilityError::Message(e.to_string()))?)
}

/// `boundBotProviderModelFingerprint`.
pub fn bound_bot_provider_model_fingerprint(value: &BoundBotProviderModel) -> CapResult<String> {
    let provider = clone_bound_bot_provider_model(value)?;
    Ok(bot_capability_facts_fingerprint(&json!({
        "providerId": provider.provider_option.id,
        "providerExactFingerprint": provider.provider_exact_fingerprint,
        "modelId": provider.model_option.id,
        "modelExactFingerprint": provider.model_exact_fingerprint,
    })))
}

fn issue(group: BotCapabilityDriftGroup, selection_id: Option<String>, reason: &str) -> BotCapabilityDriftIssue {
    BotCapabilityDriftIssue { group, selection_id, reason: reason.to_owned() }
}

/// `botProviderModelDrift`.
pub fn bot_provider_model_drift(
    binding: &BoundBotProviderModel,
    current: &BotCapabilityCatalogSnapshot,
) -> CapResult<Vec<BotCapabilityDriftIssue>> {
    let binding = clone_bound_bot_provider_model(binding)?;
    let mut issues = Vec::new();
    let provider = current.resources.providers.iter().find(|p| p.option.id == binding.provider_option.id);
    match provider {
        Some(provider)
            if provider.source_id == binding.source_provider_id
                && provider.exact_fingerprint == binding.provider_exact_fingerprint =>
        {
            if !provider.option.available {
                issues.push(issue(
                    BotCapabilityDriftGroup::Provider,
                    Some(binding.provider_option.id.clone()),
                    "unavailable",
                ));
            }
        }
        _ => issues.push(issue(
            BotCapabilityDriftGroup::Provider,
            Some(binding.provider_option.id.clone()),
            "changed_or_removed",
        )),
    }
    let model = provider.and_then(|p| p.models.iter().find(|m| m.option.id == binding.model_option.id));
    match model {
        Some(model)
            if model.source_id == binding.source_model_id
                && model.exact_fingerprint == binding.model_exact_fingerprint
                && binding.model_option.supports_images.is_none_or(|v| model.option.supports_images == Some(v)) =>
        {
            if !model.option.available {
                issues.push(issue(
                    BotCapabilityDriftGroup::Model,
                    Some(binding.model_option.id.clone()),
                    "unavailable",
                ));
            }
        }
        _ => issues.push(issue(
            BotCapabilityDriftGroup::Model,
            Some(binding.model_option.id.clone()),
            "changed_or_removed",
        )),
    }
    Ok(issues)
}

/// `assertBoundBotProviderModelCurrent`.
pub fn assert_bound_bot_provider_model_current(
    binding: &BoundBotProviderModel,
    current: &BotCapabilityCatalogSnapshot,
) -> CapResult<()> {
    let issues = bot_provider_model_drift(binding, current)?;
    if !issues.is_empty() {
        return Err(CapabilityError::Drift(BotCapabilityBindingDriftError { issues }));
    }
    Ok(())
}

/// `refreshBoundBotProviderModel`.
pub fn refresh_bound_bot_provider_model(
    binding: &BoundBotProviderModel,
    current: &BotCapabilityCatalogSnapshot,
) -> CapResult<Option<BoundBotProviderModel>> {
    let binding = clone_bound_bot_provider_model(binding)?;
    let Some(provider) = current.resources.providers.iter().find(|p| p.source_id == binding.source_provider_id) else {
        return Ok(None);
    };
    if provider.option.id != binding.provider_option.id
        || provider.exact_fingerprint != binding.provider_exact_fingerprint
        || !provider.option.available
    {
        return Ok(None);
    }
    let Some(model) = provider.models.iter().find(|m| m.source_id == binding.source_model_id) else {
        return Ok(None);
    };
    if model.option.id != binding.model_option.id
        || model.exact_fingerprint == binding.model_exact_fingerprint
        || !model.option.available
        || model.option.supports_images != binding.model_option.supports_images
    {
        return Ok(None);
    }
    Ok(Some(BoundBotProviderModel {
        provider_option: BotCapabilityOption {
            id: provider.option.id.clone(),
            label: provider.option.label.clone(),
            available: provider.option.available,
            description: None,
        },
        model_option: model.option.clone(),
        source_provider_id: provider.source_id.clone(),
        source_model_id: model.source_id.clone(),
        connection_fingerprint: provider.connection_fingerprint.clone(),
        provider_exact_fingerprint: provider.exact_fingerprint.clone(),
        model_fingerprint: model.model_fingerprint.clone(),
        model_exact_fingerprint: model.exact_fingerprint.clone(),
    }))
}

fn parse_bound_file_scope(value: &Value, index: usize) -> CapResult<BoundBotFileScope> {
    let label = format!("Bot bound file scope {index}");
    let scope = stored_record(value, &label, &["option", "sourceId", "scopeFingerprint", "exactFingerprint"], &[])?;
    let raw_option = stored_record(
        scope.get("option").unwrap_or(&Value::Null),
        &format!("{label} option"),
        &["id", "label", "available", "kind"],
        &["description"],
    )?;
    let mut base_map = Map::new();
    for key in ["id", "label", "available", "description"] {
        if let Some(v) = raw_option.get(key) {
            base_map.insert(key.to_owned(), v.clone());
        }
    }
    let base_option = stored_option(&Value::Object(base_map), &format!("{label} option"), true)?;
    let kind_str = raw_option.get("kind").and_then(Value::as_str).unwrap_or("");
    let Some(kind) = BotFileScopeKind::parse(kind_str) else {
        return Err(CapabilityError::Message(format!("Bot bound file scope {index} has an invalid kind.")));
    };
    let source_id = stored_source_identity(scope.get("sourceId"), &label)?;
    let scope_fingerprint = stored_fingerprint(scope.get("scopeFingerprint"), &format!("{label} fingerprint"))?;
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(scope.get("exactFingerprint"), &format!("{label} exact fingerprint"))?,
        json!({ "kind": kind_str, "scopeFingerprint": scope_fingerprint }),
        &format!("{label} fingerprint"),
    )?;
    Ok(BoundBotFileScope {
        option: BotFileScopeOption {
            id: base_option.id,
            label: base_option.label,
            available: base_option.available,
            description: base_option.description,
            kind,
        },
        source_id,
        scope_fingerprint,
        exact_fingerprint,
    })
}

fn parse_bound_shell(value: &Value) -> CapResult<BoundBotShell> {
    let shell = stored_record(value, "Bot bound shell", &["shellFingerprint", "exactFingerprint"], &[])?;
    let shell_fingerprint = stored_fingerprint(shell.get("shellFingerprint"), "Bot bound shell fingerprint")?;
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(shell.get("exactFingerprint"), "Bot bound shell exact fingerprint")?,
        json!({ "shellFingerprint": shell_fingerprint }),
        "Bot bound shell fingerprint",
    )?;
    Ok(BoundBotShell { shell_fingerprint, exact_fingerprint })
}

fn parse_bound_tool(value: &Value, connection_index: usize, tool_index: usize) -> CapResult<BotCatalogMcpToolResource> {
    let label = format!("Bot bound connection {connection_index} tool {tool_index}");
    let tool = stored_record(
        value,
        &label,
        &[
            "name",
            "inputSchemaFingerprint",
            "outputSchemaFingerprint",
            "effect",
            "effectFingerprint",
            "exactFingerprint",
        ],
        &[],
    )?;
    let name = stored_source_identity(tool.get("name"), &label)?;
    let effect = tool.get("effect").and_then(Value::as_str).unwrap_or("");
    if !is_bounded_bot_text(&name, private_limits::TOOL_NAME_CHARS, false) || (effect != "read" && effect != "mutating")
    {
        return Err(CapabilityError::Message(format!("{label} is invalid.")));
    }
    let input_schema_fingerprint =
        stored_fingerprint(tool.get("inputSchemaFingerprint"), &format!("{label} input schema"))?;
    let output_schema_fingerprint =
        stored_fingerprint(tool.get("outputSchemaFingerprint"), &format!("{label} output schema"))?;
    let effect_fingerprint = stored_fingerprint(tool.get("effectFingerprint"), &format!("{label} effect"))?;
    let facts = json!({
        "name": name,
        "inputSchemaFingerprint": input_schema_fingerprint,
        "outputSchemaFingerprint": output_schema_fingerprint,
        "effect": effect,
        "effectFingerprint": effect_fingerprint,
    });
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(tool.get("exactFingerprint"), &format!("{label} exact fingerprint"))?,
        facts,
        &format!("{label} fingerprint"),
    )?;
    Ok(BotCatalogMcpToolResource {
        name,
        input_schema_fingerprint,
        output_schema_fingerprint,
        effect: effect.to_owned(),
        effect_fingerprint,
        exact_fingerprint,
    })
}

fn parse_bound_connection(value: &Value, index: usize) -> CapResult<BoundBotConnection> {
    let label = format!("Bot bound connection {index}");
    let connection = stored_record(
        value,
        &label,
        &["option", "sourceId", "connectionFingerprint", "toolsetFingerprint", "exactFingerprint", "tools"],
        &["accessIdentity"],
    )?;
    let option = stored_option(connection.get("option").unwrap_or(&Value::Null), &format!("{label} option"), true)?;
    let source_id = stored_source_identity(connection.get("sourceId"), &label)?;
    let connection_fingerprint =
        stored_fingerprint(connection.get("connectionFingerprint"), &format!("{label} connection fingerprint"))?;
    let tools_items =
        stored_array(connection.get("tools"), &format!("{label} tools"), private_limits::CONNECTION_TOOLS)?;
    let mut tools = Vec::with_capacity(tools_items.len());
    for (tool_index, tool) in tools_items.iter().enumerate() {
        tools.push(parse_bound_tool(tool, index, tool_index)?);
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    let names: BTreeSet<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    if names.len() != tools.len() || tools.is_empty() {
        return Err(CapabilityError::Message(format!("{label} has duplicate or missing tools.")));
    }
    let toolset_fingerprint = exact_facts(
        &stored_fingerprint(connection.get("toolsetFingerprint"), &format!("{label} toolset fingerprint"))?,
        Value::Array(
            tools.iter().map(|t| json!({ "name": t.name, "exactFingerprint": t.exact_fingerprint })).collect(),
        ),
        &format!("{label} toolset fingerprint"),
    )?;
    let access_value = connection.get("accessIdentity");
    let access_str = match access_value {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => Some("\0invalid"),
    };
    let tool_pairs: Vec<(String, String)> = tools.iter().map(|t| (t.name.clone(), t.effect.clone())).collect();
    let access_identity =
        parse_bot_connection_access_identity(access_str, &source_id, &tool_pairs).map_err(CapabilityError::Message)?;
    let mut facts = Map::new();
    facts.insert("connectionFingerprint".to_owned(), Value::String(connection_fingerprint.clone()));
    facts.insert("toolsetFingerprint".to_owned(), Value::String(toolset_fingerprint.clone()));
    if let Some(identity) = &access_identity {
        facts.insert("accessIdentity".to_owned(), Value::String(identity.clone()));
    }
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(connection.get("exactFingerprint"), &format!("{label} exact fingerprint"))?,
        Value::Object(facts),
        &format!("{label} fingerprint"),
    )?;
    Ok(BoundBotConnection {
        option,
        source_id,
        access_identity,
        connection_fingerprint,
        toolset_fingerprint,
        exact_fingerprint,
        tools,
    })
}

fn parse_bound_skill(value: &Value, index: usize) -> CapResult<BoundBotSkill> {
    let label = format!("Bot bound skill {index}");
    let skill = stored_record(
        value,
        &label,
        &["option", "sourceId", "identityFingerprint", "contentFingerprint", "exactFingerprint"],
        &[],
    )?;
    let option = stored_option(skill.get("option").unwrap_or(&Value::Null), &format!("{label} option"), true)?;
    let source_id = stored_source_identity(skill.get("sourceId"), &label)?;
    let identity_fingerprint =
        stored_fingerprint(skill.get("identityFingerprint"), &format!("{label} identity fingerprint"))?;
    let content_fingerprint =
        stored_fingerprint(skill.get("contentFingerprint"), &format!("{label} content fingerprint"))?;
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(skill.get("exactFingerprint"), &format!("{label} exact fingerprint"))?,
        json!({ "identityFingerprint": identity_fingerprint, "contentFingerprint": content_fingerprint }),
        &format!("{label} fingerprint"),
    )?;
    Ok(BoundBotSkill { option, source_id, identity_fingerprint, content_fingerprint, exact_fingerprint })
}

fn parse_bound_other(value: &Value, index: usize) -> CapResult<BoundBotOrdinaryCapability> {
    let label = format!("Bot bound ordinary capability {index}");
    let capability =
        stored_record(value, &label, &["option", "kind", "capabilityFingerprint", "exactFingerprint"], &[])?;
    let kind = capability.get("kind").and_then(Value::as_str).unwrap_or("");
    if !crate::capability::catalog_core::BOT_ORDINARY_CAPABILITY_KINDS.contains(&kind) {
        return Err(CapabilityError::Message(format!("{label} has an invalid kind.")));
    }
    let option = stored_option(capability.get("option").unwrap_or(&Value::Null), &format!("{label} option"), true)?;
    let capability_fingerprint =
        stored_fingerprint(capability.get("capabilityFingerprint"), &format!("{label} fingerprint"))?;
    let exact_fingerprint = exact_facts(
        &stored_fingerprint(capability.get("exactFingerprint"), &format!("{label} exact fingerprint"))?,
        json!({ "kind": kind, "capabilityFingerprint": capability_fingerprint }),
        &format!("{label} fingerprint"),
    )?;
    Ok(BoundBotOrdinaryCapability { option, kind: kind.to_owned(), capability_fingerprint, exact_fingerprint })
}

fn selection_matches_binding(binding: &BoundBotCustomSelection) -> CapResult<()> {
    let ids_match = |selected: &[String], bound: &[String]| -> bool {
        let mut left = selected.to_vec();
        let mut right = bound.to_vec();
        left.sort();
        right.sort();
        left == right
    };
    if binding.selection.provider_id != binding.provider.provider_option.id
        || binding.selection.model_id != binding.provider.model_option.id
        || binding.selection.shell_enabled != binding.shell.is_some()
        || !ids_match(
            &binding.selection.file_scope_ids,
            &binding.file_scopes.iter().map(|f| f.option.id.clone()).collect::<Vec<_>>(),
        )
        || !ids_match(
            &binding.selection.connection_ids,
            &binding.connections.iter().map(|c| c.option.id.clone()).collect::<Vec<_>>(),
        )
        || !ids_match(
            &binding.selection.skill_ids,
            &binding.skills.iter().map(|s| s.option.id.clone()).collect::<Vec<_>>(),
        )
        || !ids_match(
            &binding.selection.other_capability_ids,
            &binding.other_capabilities.iter().map(|o| o.option.id.clone()).collect::<Vec<_>>(),
        )
    {
        return Err(CapabilityError::Message("Bot Custom binding does not match its public selection.".to_owned()));
    }
    let kinds: Vec<BotFileScopeKind> = binding.file_scopes.iter().map(|s| s.option.kind).collect();
    let full_mac = kinds.iter().filter(|k| **k == BotFileScopeKind::FullMac).count();
    let bot_home = kinds.iter().filter(|k| **k == BotFileScopeKind::BotHome).count();
    let approved = kinds.iter().filter(|k| **k == BotFileScopeKind::ApprovedLocation).count();
    if full_mac > 1 || bot_home > 1 || (full_mac == 1 && kinds.len() != 1) || (approved > 0 && bot_home != 1) {
        return Err(CapabilityError::Message("Bot Custom binding contains an incoherent Files selection.".to_owned()));
    }
    Ok(())
}

/// `parseBoundBotCustomSelection`.
pub fn parse_bound_bot_custom_selection(value: &Value) -> CapResult<BoundBotCustomSelection> {
    let binding = stored_record(
        value,
        "Bot Custom private binding",
        &[
            "version",
            "catalogRevision",
            "selection",
            "provider",
            "fileScopes",
            "connections",
            "skills",
            "otherCapabilities",
        ],
        &["shell"],
    )?;
    if binding.get("version").and_then(Value::as_i64) != Some(BOT_CAPABILITY_BINDING_VERSION)
        || !binding
            .get("catalogRevision")
            .and_then(Value::as_str)
            .is_some_and(|v| is_path_safe_id(v, limits::CATALOG_REVISION_CHARS))
    {
        return Err(CapabilityError::Message("Bot Custom binding has an invalid version or revision.".to_owned()));
    }
    let selection = parse_stored_selection(binding.get("selection").unwrap_or(&Value::Null))?;
    let provider = parse_bound_provider(binding.get("provider").unwrap_or(&Value::Null))?;
    let file_scopes_items = stored_array(binding.get("fileScopes"), "Bot bound file scopes", limits::FILE_SCOPES)?;
    let mut file_scopes = Vec::with_capacity(file_scopes_items.len());
    for (index, item) in file_scopes_items.iter().enumerate() {
        file_scopes.push(parse_bound_file_scope(item, index)?);
    }
    file_scopes.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let connection_items = stored_array(binding.get("connections"), "Bot bound connections", limits::CONNECTIONS)?;
    let mut connections = Vec::with_capacity(connection_items.len());
    for (index, item) in connection_items.iter().enumerate() {
        connections.push(parse_bound_connection(item, index)?);
    }
    connections.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let aggregate_tools: usize = connections.iter().map(|c| c.tools.len()).sum();
    if aggregate_tools > private_limits::AGGREGATE_CONNECTION_TOOLS {
        return Err(CapabilityError::Message("Bot bound connections exceed the aggregate MCP tool limit.".to_owned()));
    }
    let skill_items = stored_array(binding.get("skills"), "Bot bound skills", limits::SKILLS)?;
    let mut skills = Vec::with_capacity(skill_items.len());
    for (index, item) in skill_items.iter().enumerate() {
        skills.push(parse_bound_skill(item, index)?);
    }
    skills.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let other_items =
        stored_array(binding.get("otherCapabilities"), "Bot bound ordinary capabilities", limits::OTHER_CAPABILITIES)?;
    let mut other_capabilities = Vec::with_capacity(other_items.len());
    for (index, item) in other_items.iter().enumerate() {
        other_capabilities.push(parse_bound_other(item, index)?);
    }
    other_capabilities.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    for (label, ids) in [
        ("file scopes", file_scopes.iter().map(|f| f.source_id.clone()).collect::<Vec<_>>()),
        ("connections", connections.iter().map(|c| c.source_id.clone()).collect::<Vec<_>>()),
        ("skills", skills.iter().map(|s| s.source_id.clone()).collect::<Vec<_>>()),
        ("ordinary capabilities", other_capabilities.iter().map(|o| o.kind.clone()).collect::<Vec<_>>()),
    ] {
        let unique: BTreeSet<&String> = ids.iter().collect();
        if unique.len() != ids.len() {
            return Err(CapabilityError::Message(format!("Bot Custom binding contains duplicate {label}.")));
        }
    }
    let has_shell = binding.contains_key("shell");
    let mut sorted_selection = selection;
    sorted_selection.file_scope_ids.sort();
    sorted_selection.connection_ids.sort();
    sorted_selection.skill_ids.sort();
    sorted_selection.other_capability_ids.sort();
    let parsed = BoundBotCustomSelection {
        version: BOT_CAPABILITY_BINDING_VERSION,
        catalog_revision: binding.get("catalogRevision").and_then(Value::as_str).unwrap_or("").to_owned(),
        selection: sorted_selection,
        provider,
        file_scopes,
        shell: if has_shell { Some(parse_bound_shell(binding.get("shell").unwrap_or(&Value::Null))?) } else { None },
        connections,
        skills,
        other_capabilities,
    };
    selection_matches_binding(&parsed)?;
    // Reuse the public projection guards.
    let provider_option = parsed.provider.provider_option.clone();
    finalize_bot_capability_catalog(&FinalizeBotCapabilityCatalogInput {
        providers: vec![BotProviderOption {
            id: provider_option.id,
            label: provider_option.label,
            available: provider_option.available,
            models: vec![parsed.provider.model_option.clone()],
        }],
        file_scopes: parsed.file_scopes.iter().map(|f| f.option.clone()).collect(),
        shell_available: parsed.shell.is_some(),
        connections: parsed.connections.iter().map(|c| c.option.clone()).collect(),
        skills: parsed.skills.iter().map(|s| s.option.clone()).collect(),
        skills_enabled: None,
        other_capabilities: parsed.other_capabilities.iter().map(|o| o.option.clone()).collect(),
        notice: BotNoticeStatus::Pending,
    })?;
    Ok(parsed)
}

/// `cloneBoundBotCustomSelection`.
pub fn clone_bound_bot_custom_selection(binding: &BoundBotCustomSelection) -> CapResult<BoundBotCustomSelection> {
    parse_bound_bot_custom_selection(
        &serde_json::to_value(binding).map_err(|e| CapabilityError::Message(e.to_string()))?,
    )
}

/// `assertBoundBotCustomSelectionOpaqueIds`.
pub fn assert_bound_bot_custom_selection_opaque_ids(
    value: &BoundBotCustomSelection,
    mint_opaque_id: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<()> {
    let binding = clone_bound_bot_custom_selection(value)?;
    let ids_match = opaque_id_matches_mint(
        mint_opaque_id,
        OpaqueNamespace::Provider,
        &binding.provider.source_provider_id,
        &binding.provider.provider_exact_fingerprint,
        &binding.provider.provider_option.id,
    ) && opaque_id_matches_mint(
        mint_opaque_id,
        OpaqueNamespace::Model,
        &format!("{}\0{}", binding.provider.source_provider_id, binding.provider.source_model_id),
        &binding.provider.model_exact_fingerprint,
        &binding.provider.model_option.id,
    ) && binding.file_scopes.iter().all(|scope| {
        opaque_id_matches_mint(
            mint_opaque_id,
            OpaqueNamespace::File,
            &scope.source_id,
            &scope.exact_fingerprint,
            &scope.option.id,
        )
    }) && binding.connections.iter().all(|connection| {
        opaque_id_matches_mint(
            mint_opaque_id,
            OpaqueNamespace::Connection,
            &bot_connection_capability_identity(&connection.source_id, connection.access_identity.as_deref()),
            &connection.exact_fingerprint,
            &connection.option.id,
        )
    }) && binding.skills.iter().all(|skill| {
        opaque_id_matches_mint(
            mint_opaque_id,
            OpaqueNamespace::Skill,
            &skill.source_id,
            &skill.exact_fingerprint,
            &skill.option.id,
        )
    }) && binding.other_capabilities.iter().all(|capability| {
        opaque_id_matches_mint(
            mint_opaque_id,
            OpaqueNamespace::Other,
            &capability.kind,
            &capability.exact_fingerprint,
            &capability.option.id,
        )
    });
    if !ids_match {
        return Err(CapabilityError::Message(
            "Bot Custom binding opaque ids do not match their persisted exact facts.".to_owned(),
        ));
    }
    Ok(())
}

fn bind_provider(
    selection: &BotCustomSelection,
    snapshot: &BotCapabilityCatalogSnapshot,
) -> CapResult<BoundBotProviderModel> {
    let provider = snapshot.resources.providers.iter().find(|p| p.option.id == selection.provider_id);
    let model = provider.and_then(|p| p.models.iter().find(|m| m.option.id == selection.model_id));
    let (Some(provider), Some(model)) = (provider, model) else {
        return Err(CapabilityError::Validation("Bot Custom access contains an unavailable AI connection.".to_owned()));
    };
    if !provider.option.available || !model.option.available {
        return Err(CapabilityError::Validation("Bot Custom access contains an unavailable AI connection.".to_owned()));
    }
    Ok(BoundBotProviderModel {
        provider_option: BotCapabilityOption {
            id: provider.option.id.clone(),
            label: provider.option.label.clone(),
            available: provider.option.available,
            description: None,
        },
        model_option: model.option.clone(),
        source_provider_id: provider.source_id.clone(),
        source_model_id: model.source_id.clone(),
        connection_fingerprint: provider.connection_fingerprint.clone(),
        provider_exact_fingerprint: provider.exact_fingerprint.clone(),
        model_fingerprint: model.model_fingerprint.clone(),
        model_exact_fingerprint: model.exact_fingerprint.clone(),
    })
}

/// `bindBotProviderModel` input.
pub struct BindBotProviderModelInput<'a> {
    /// Provider public id.
    pub provider_id: &'a str,
    /// Model public id.
    pub model_id: &'a str,
    /// Catalog revision the client saw.
    pub catalog_revision: &'a str,
    /// Current snapshot.
    pub snapshot: &'a BotCapabilityCatalogSnapshot,
    /// Require image input support.
    pub require_images: Option<bool>,
}

/// `bindBotProviderModel`.
pub fn bind_bot_provider_model(input: &BindBotProviderModelInput<'_>) -> CapResult<BoundBotProviderModel> {
    if input.catalog_revision != input.snapshot.catalog.revision {
        return Err(CapabilityError::Validation(
            "Bot capability choices changed. Review the current choices and try again.".to_owned(),
        ));
    }
    let selection = BotCustomSelection {
        provider_id: input.provider_id.to_owned(),
        model_id: input.model_id.to_owned(),
        file_scope_ids: Vec::new(),
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: Vec::new(),
        other_capability_ids: Vec::new(),
    };
    let binding = bind_provider(&selection, input.snapshot)?;
    if input.require_images == Some(true) && binding.model_option.supports_images != Some(true) {
        return Err(CapabilityError::Validation("The companion model must support image input.".to_owned()));
    }
    Ok(binding)
}

/// `bindBotCustomSelection` input.
pub struct BindBotCustomSelectionInput<'a> {
    /// Renderer-safe selection JSON.
    pub selection: &'a Value,
    /// Catalog revision the client saw.
    pub catalog_revision: &'a str,
    /// Current snapshot.
    pub snapshot: &'a BotCapabilityCatalogSnapshot,
    /// Main-owned current binding, never from the client.
    pub retained_binding: Option<&'a BoundBotCustomSelection>,
}

/// `bindBotCustomSelection`.
pub fn bind_bot_custom_selection(input: &BindBotCustomSelectionInput<'_>) -> CapResult<BoundBotCustomSelection> {
    if input.catalog_revision != input.snapshot.catalog.revision {
        return Err(CapabilityError::Validation(
            "Bot capability choices changed. Review the current choices and try again.".to_owned(),
        ));
    }
    let selection = parse_bot_custom_selection(input.selection)?;
    let retained = match input.retained_binding {
        Some(binding) => Some(clone_bound_bot_custom_selection(binding)?),
        None => None,
    };
    validate_selection_against_catalog(
        &selection,
        &input.snapshot.catalog,
        &SelectionValidationOptions {
            require_available: None,
            retained_skill_ids: retained.as_ref().map(|r| r.selection.skill_ids.clone()),
        },
    )?;
    if !bot_file_scope_selection_is_coherent(&selection.file_scope_ids, &input.snapshot.catalog.file_scopes) {
        let platform = match std::env::consts::OS {
            "macos" => Some("darwin"),
            "linux" => Some("linux"),
            _ => None,
        };
        return Err(CapabilityError::Validation(bot_file_scope_selection_guidance(platform)));
    }
    let file_scopes =
        lookup_resources(&input.snapshot.resources.file_scopes, &selection.file_scope_ids, "file scope", |scope| {
            (&scope.option.id, scope.option.available)
        })?;
    let connections = lookup_resources(
        &input.snapshot.resources.connections,
        &selection.connection_ids,
        "connection",
        |connection| (&connection.option.id, connection.option.available),
    )?;
    let skills: Vec<BoundBotSkill> = if input.snapshot.catalog.skills_enabled == Some(false) {
        let retained_skills = retained.as_ref().map(|r| r.skills.clone()).unwrap_or_default();
        retained_skills.into_iter().filter(|skill| selection.skill_ids.contains(&skill.option.id)).collect()
    } else {
        lookup_resources(&input.snapshot.resources.skills, &selection.skill_ids, "skill", |skill| {
            (&skill.option.id, skill.option.available)
        })?
        .into_iter()
        .map(|skill| BoundBotSkill {
            option: skill.option,
            source_id: skill.source_id,
            identity_fingerprint: skill.identity_fingerprint,
            content_fingerprint: skill.content_fingerprint,
            exact_fingerprint: skill.exact_fingerprint,
        })
        .collect()
    };
    let other_capabilities = lookup_resources(
        &input.snapshot.resources.other_capabilities,
        &selection.other_capability_ids,
        "capability",
        |capability| (&capability.option.id, capability.option.available),
    )?;
    if selection.shell_enabled && !input.snapshot.resources.shell.available {
        return Err(CapabilityError::Validation("Bot Custom access enables unavailable shell access.".to_owned()));
    }
    let shell_enabled = selection.shell_enabled;
    let mut normalized_selection = selection;
    normalized_selection.file_scope_ids.sort();
    normalized_selection.connection_ids.sort();
    normalized_selection.skill_ids.sort();
    normalized_selection.other_capability_ids.sort();
    let mut bound_file_scopes: Vec<BoundBotFileScope> = file_scopes
        .into_iter()
        .map(|scope| BoundBotFileScope {
            option: scope.option.clone(),
            source_id: scope.source_id.clone(),
            scope_fingerprint: scope.scope_fingerprint.clone(),
            exact_fingerprint: scope.exact_fingerprint.clone(),
        })
        .collect();
    bound_file_scopes.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let mut bound_connections: Vec<BoundBotConnection> = connections
        .into_iter()
        .map(|connection| BoundBotConnection {
            option: connection.option.clone(),
            source_id: connection.source_id.clone(),
            access_identity: connection.access_identity.clone(),
            connection_fingerprint: connection.connection_fingerprint.clone(),
            toolset_fingerprint: connection.toolset_fingerprint.clone(),
            exact_fingerprint: connection.exact_fingerprint.clone(),
            tools: connection.tools.clone(),
        })
        .collect();
    bound_connections.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let mut bound_skills: Vec<BoundBotSkill> = skills;
    bound_skills.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let mut bound_other: Vec<BoundBotOrdinaryCapability> = other_capabilities
        .into_iter()
        .map(|capability| BoundBotOrdinaryCapability {
            option: capability.option.clone(),
            kind: capability.kind.clone(),
            capability_fingerprint: capability.capability_fingerprint.clone(),
            exact_fingerprint: capability.exact_fingerprint.clone(),
        })
        .collect();
    bound_other.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let provider = bind_provider(&normalized_selection, input.snapshot)?;
    Ok(BoundBotCustomSelection {
        version: BOT_CAPABILITY_BINDING_VERSION,
        catalog_revision: input.snapshot.catalog.revision.clone(),
        selection: normalized_selection,
        provider,
        file_scopes: bound_file_scopes,
        shell: shell_enabled.then(|| BoundBotShell {
            shell_fingerprint: input.snapshot.resources.shell.shell_fingerprint.clone(),
            exact_fingerprint: input.snapshot.resources.shell.exact_fingerprint.clone(),
        }),
        connections: bound_connections,
        skills: bound_skills,
        other_capabilities: bound_other,
    })
}

fn lookup_resources<T: Clone>(
    resources: &[T],
    ids: &[String],
    label: &str,
    id_and_available: impl Fn(&T) -> (&str, bool),
) -> CapResult<Vec<T>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(choice) = resources.iter().find(|choice| id_and_available(choice).0 == id) else {
            return Err(CapabilityError::Validation(format!("Bot Custom access contains an unavailable {label}.")));
        };
        if !id_and_available(choice).1 {
            return Err(CapabilityError::Validation(format!("Bot Custom access contains an unavailable {label}.")));
        }
        out.push(choice.clone());
    }
    Ok(out)
}

fn resource_issue(
    group: BotCapabilityDriftGroup,
    selection_id: String,
    expected_fingerprint: &str,
    current: Option<(&str, bool, &str)>,
) -> Option<BotCapabilityDriftIssue> {
    match current {
        Some((_, _, exact)) if exact == expected_fingerprint => {
            if current.is_some_and(|(_, available, _)| available) {
                None
            } else {
                Some(issue(group, Some(selection_id), "unavailable"))
            }
        }
        _ => Some(issue(group, Some(selection_id), "changed_or_removed")),
    }
}

fn find_resource<'a, T>(
    items: &'a [T],
    selection_id: &str,
    source_id: &str,
    get_option_id: impl Fn(&T) -> &str,
    get_source_id: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    items
        .iter()
        .find(|item| get_option_id(item) == selection_id)
        .or_else(|| items.iter().find(|item| get_source_id(item) == source_id))
}

/// `botCustomSelectionDrift`.
pub fn bot_custom_selection_drift(
    binding: &BoundBotCustomSelection,
    current: &BotCapabilityCatalogSnapshot,
    skills_enabled: Option<bool>,
) -> CapResult<Vec<BotCapabilityDriftIssue>> {
    let binding = clone_bound_bot_custom_selection(binding)?;
    let mut issues = Vec::new();
    let provider = find_resource(
        &current.resources.providers,
        &binding.provider.provider_option.id,
        &binding.provider.source_provider_id,
        |p| &p.option.id,
        |p| &p.source_id,
    );
    match provider {
        Some(provider)
            if provider.source_id == binding.provider.source_provider_id
                && provider.exact_fingerprint == binding.provider.provider_exact_fingerprint =>
        {
            if !provider.option.available {
                issues.push(issue(
                    BotCapabilityDriftGroup::Provider,
                    Some(binding.provider.provider_option.id.clone()),
                    "unavailable",
                ));
            }
        }
        _ => issues.push(issue(
            BotCapabilityDriftGroup::Provider,
            Some(binding.provider.provider_option.id.clone()),
            "changed_or_removed",
        )),
    }
    let model = provider.and_then(|p| {
        find_resource(
            &p.models,
            &binding.provider.model_option.id,
            &binding.provider.source_model_id,
            |m| &m.option.id,
            |m| &m.source_id,
        )
    });
    match model {
        Some(model)
            if model.source_id == binding.provider.source_model_id
                && model.exact_fingerprint == binding.provider.model_exact_fingerprint
                && binding
                    .provider
                    .model_option
                    .supports_images
                    .is_none_or(|v| model.option.supports_images == Some(v)) =>
        {
            if !model.option.available {
                issues.push(issue(
                    BotCapabilityDriftGroup::Model,
                    Some(binding.provider.model_option.id.clone()),
                    "unavailable",
                ));
            }
        }
        _ => issues.push(issue(
            BotCapabilityDriftGroup::Model,
            Some(binding.provider.model_option.id.clone()),
            "changed_or_removed",
        )),
    }
    if let Some(shell) = &binding.shell {
        if current.resources.shell.exact_fingerprint != shell.exact_fingerprint {
            issues.push(issue(BotCapabilityDriftGroup::Shell, None, "changed_or_removed"));
        } else if !current.resources.shell.available {
            issues.push(issue(BotCapabilityDriftGroup::Shell, None, "unavailable"));
        }
    }
    for bound in &binding.file_scopes {
        let found = find_resource(
            &current.resources.file_scopes,
            &bound.option.id,
            &bound.source_id,
            |f| &f.option.id,
            |f| &f.source_id,
        );
        let found_issue = if found.is_some_and(|f| f.source_id != bound.source_id) {
            Some(issue(BotCapabilityDriftGroup::FileScope, Some(bound.option.id.clone()), "changed_or_removed"))
        } else {
            resource_issue(
                BotCapabilityDriftGroup::FileScope,
                bound.option.id.clone(),
                &bound.exact_fingerprint,
                found.map(|f| (f.option.id.as_str(), f.option.available, f.exact_fingerprint.as_str())),
            )
        };
        if let Some(found_issue) = found_issue {
            issues.push(found_issue);
        }
    }
    for bound in &binding.connections {
        let found = find_resource(
            &current.resources.connections,
            &bound.option.id,
            &bound.source_id,
            |c| &c.option.id,
            |c| &c.source_id,
        );
        let found_issue = if found.is_some_and(|c| c.source_id != bound.source_id) {
            Some(issue(BotCapabilityDriftGroup::Connection, Some(bound.option.id.clone()), "changed_or_removed"))
        } else {
            resource_issue(
                BotCapabilityDriftGroup::Connection,
                bound.option.id.clone(),
                &bound.exact_fingerprint,
                found.map(|c| (c.option.id.as_str(), c.option.available, c.exact_fingerprint.as_str())),
            )
        };
        if let Some(found_issue) = found_issue {
            issues.push(found_issue);
        }
    }
    if (skills_enabled.or(current.catalog.skills_enabled)) != Some(false) {
        for bound in &binding.skills {
            let found = find_resource(
                &current.resources.skills,
                &bound.option.id,
                &bound.source_id,
                |s| &s.option.id,
                |s| &s.source_id,
            );
            let found_issue = if found.is_some_and(|s| s.source_id != bound.source_id) {
                Some(issue(BotCapabilityDriftGroup::Skill, Some(bound.option.id.clone()), "changed_or_removed"))
            } else {
                resource_issue(
                    BotCapabilityDriftGroup::Skill,
                    bound.option.id.clone(),
                    &bound.exact_fingerprint,
                    found.map(|s| (s.option.id.as_str(), s.option.available, s.exact_fingerprint.as_str())),
                )
            };
            if let Some(found_issue) = found_issue {
                issues.push(found_issue);
            }
        }
    }
    for bound in &binding.other_capabilities {
        let found = current
            .resources
            .other_capabilities
            .iter()
            .find(|capability| capability.option.id == bound.option.id || capability.kind == bound.kind);
        let found_issue = resource_issue(
            BotCapabilityDriftGroup::OtherCapability,
            bound.option.id.clone(),
            &bound.exact_fingerprint,
            found
                .filter(|found| found.kind == bound.kind)
                .map(|found| (found.option.id.as_str(), found.option.available, found.exact_fingerprint.as_str())),
        );
        if let Some(found_issue) = found_issue {
            issues.push(found_issue);
        }
    }
    issues.sort_by(|a, b| {
        a.group
            .as_str()
            .cmp(b.group.as_str())
            .then_with(|| a.selection_id.as_deref().unwrap_or("").cmp(b.selection_id.as_deref().unwrap_or("")))
    });
    Ok(issues)
}

/// `assertBoundBotCustomSelectionCurrent`.
pub fn assert_bound_bot_custom_selection_current(
    binding: &BoundBotCustomSelection,
    current: &BotCapabilityCatalogSnapshot,
    skills_enabled: Option<bool>,
) -> CapResult<()> {
    let issues = bot_custom_selection_drift(binding, current, skills_enabled)?;
    if !issues.is_empty() {
        return Err(CapabilityError::Drift(BotCapabilityBindingDriftError { issues }));
    }
    Ok(())
}

fn clone_model(model: &BotCatalogModelResource) -> BotCatalogModelResource {
    model.clone()
}

fn clone_provider(provider: &BotCatalogProviderResource) -> BotCatalogProviderResource {
    let mut cloned = provider.clone();
    cloned.models = provider.models.iter().map(clone_model).collect();
    cloned.option.models = cloned.models.iter().map(|m| m.option.clone()).collect();
    cloned
}

fn clone_connection(connection: &BotCatalogConnectionResource) -> BotCatalogConnectionResource {
    connection.clone()
}

fn find_or_adopt_by_identity<T: Clone>(
    collection: &mut [T],
    retained_id: &str,
    match_identity: impl Fn(&T) -> bool,
    label: &str,
    get_id: impl Fn(&T) -> &str,
    set_id: impl Fn(&mut T, String),
) -> CapResult<Option<usize>> {
    if let Some(index) = collection.iter().position(|item| get_id(item) == retained_id) {
        if !match_identity(&collection[index]) {
            return Err(CapabilityError::Message(format!("Bot {label} opaque id collision detected.")));
        }
        return Ok(Some(index));
    }
    if let Some(index) = collection.iter().position(match_identity) {
        set_id(&mut collection[index], retained_id.to_owned());
        return Ok(Some(index));
    }
    Ok(None)
}

/// `withBotCapabilityTombstones`.
pub fn with_bot_capability_tombstones(
    current: &BotCapabilityCatalogSnapshot,
    retained_bindings: &[BoundBotCustomSelection],
) -> CapResult<BotCapabilityCatalogSnapshot> {
    let mut resources = current.resources.clone();
    resources.providers = current.resources.providers.iter().map(clone_provider).collect();
    resources.connections = current.resources.connections.iter().map(clone_connection).collect();
    for candidate in retained_bindings {
        let binding = parse_bound_bot_custom_selection(
            &serde_json::to_value(candidate).map_err(|e| CapabilityError::Message(e.to_string()))?,
        )?;
        let provider_index = {
            let binding_provider_source = binding.provider.source_provider_id.clone();
            find_or_adopt_by_identity(
                &mut resources.providers,
                &binding.provider.provider_option.id,
                |candidate| candidate.source_id == binding_provider_source,
                "provider",
                |p| &p.option.id,
                |p, id| p.option.id = id,
            )?
        };
        let provider_index = match provider_index {
            Some(index) => index,
            None => {
                resources.providers.push(BotCatalogProviderResource {
                    option: BotProviderOption {
                        id: binding.provider.provider_option.id.clone(),
                        label: binding.provider.provider_option.label.clone(),
                        available: false,
                        models: Vec::new(),
                    },
                    source_id: binding.provider.source_provider_id.clone(),
                    connection_fingerprint: binding.provider.connection_fingerprint.clone(),
                    exact_fingerprint: binding.provider.provider_exact_fingerprint.clone(),
                    models: Vec::new(),
                });
                resources.providers.len() - 1
            }
        };
        let model_index = {
            let provider = &mut resources.providers[provider_index];
            find_or_adopt_by_identity(
                &mut provider.models,
                &binding.provider.model_option.id,
                |candidate| candidate.source_id == binding.provider.source_model_id,
                "model",
                |m| &m.option.id,
                |m, id| m.option.id = id,
            )?
        };
        if model_index.is_none() {
            let mut option = binding.provider.model_option.clone();
            option.available = false;
            resources.providers[provider_index].models.push(BotCatalogModelResource {
                option,
                source_id: binding.provider.source_model_id.clone(),
                model_fingerprint: binding.provider.model_fingerprint.clone(),
                exact_fingerprint: binding.provider.model_exact_fingerprint.clone(),
            });
        }
        {
            let provider = &mut resources.providers[provider_index];
            provider.models.sort_by(|a, b| a.option.id.cmp(&b.option.id));
            provider.option.models = provider.models.iter().map(|m| m.option.clone()).collect();
        }
        for scope in &binding.file_scopes {
            let source_id = scope.source_id.clone();
            let existing = find_or_adopt_by_identity(
                &mut resources.file_scopes,
                &scope.option.id,
                |candidate| candidate.source_id == source_id,
                "file-scope",
                |f| &f.option.id,
                |f, id| f.option.id = id,
            )?;
            if existing.is_none() {
                let mut option = scope.option.clone();
                option.available = false;
                resources.file_scopes.push(BotCatalogFileScopeResource {
                    option,
                    source_id: scope.source_id.clone(),
                    scope_fingerprint: scope.scope_fingerprint.clone(),
                    exact_fingerprint: scope.exact_fingerprint.clone(),
                });
            }
        }
        for connection in &binding.connections {
            let service_migration =
                !is_composio_service_capability(&connection.source_id, connection.access_identity.as_deref())
                    && resources.connections.iter().any(|item| {
                        item.source_id == connection.source_id
                            && is_composio_service_capability(&item.source_id, item.access_identity.as_deref())
                    });
            if service_migration {
                let existing_index =
                    resources.connections.iter().position(|item| item.option.id == connection.option.id);
                if let Some(index) = existing_index {
                    let existing = &resources.connections[index];
                    if existing.source_id != connection.source_id
                        || is_composio_service_capability(&existing.source_id, existing.access_identity.as_deref())
                    {
                        return Err(CapabilityError::Message(
                            "Bot connection opaque id collision detected.".to_owned(),
                        ));
                    }
                    resources.connections[index].option.available = false;
                    resources.connections[index].option.label = "Previous Composio access".to_owned();
                } else {
                    let mut cloned = connection.clone();
                    cloned.option.available = false;
                    cloned.option.label = "Previous Composio access".to_owned();
                    resources.connections.push(BotCatalogConnectionResource {
                        option: cloned.option,
                        source_id: cloned.source_id,
                        access_identity: cloned.access_identity,
                        connection_fingerprint: cloned.connection_fingerprint,
                        toolset_fingerprint: cloned.toolset_fingerprint,
                        exact_fingerprint: cloned.exact_fingerprint,
                        tools: cloned.tools,
                    });
                }
                continue;
            }
            let source_id = connection.source_id.clone();
            let access = connection.access_identity.clone();
            let identity = bot_connection_capability_identity(&source_id, access.as_deref());
            let existing = find_or_adopt_by_identity(
                &mut resources.connections,
                &connection.option.id,
                |candidate| {
                    bot_connection_capability_identity(&candidate.source_id, candidate.access_identity.as_deref())
                        == identity
                },
                "connection",
                |c| &c.option.id,
                |c, id| c.option.id = id,
            )?;
            if existing.is_none() {
                let mut cloned = connection.clone();
                cloned.option.available = false;
                resources.connections.push(BotCatalogConnectionResource {
                    option: cloned.option,
                    source_id: cloned.source_id,
                    access_identity: cloned.access_identity,
                    connection_fingerprint: cloned.connection_fingerprint,
                    toolset_fingerprint: cloned.toolset_fingerprint,
                    exact_fingerprint: cloned.exact_fingerprint,
                    tools: cloned.tools,
                });
            }
        }
        for skill in &binding.skills {
            let source_id = skill.source_id.clone();
            let existing = find_or_adopt_by_identity(
                &mut resources.skills,
                &skill.option.id,
                |candidate| candidate.source_id == source_id,
                "skill",
                |s| &s.option.id,
                |s, id| s.option.id = id,
            )?;
            if existing.is_none() {
                let mut cloned = skill.clone();
                cloned.option.available = false;
                resources.skills.push(crate::capability::catalog_core::BotCatalogSkillResource {
                    option: cloned.option,
                    source_id: cloned.source_id,
                    identity_fingerprint: cloned.identity_fingerprint,
                    content_fingerprint: cloned.content_fingerprint,
                    exact_fingerprint: cloned.exact_fingerprint,
                });
            }
        }
        for capability in &binding.other_capabilities {
            let kind = capability.kind.clone();
            let existing = find_or_adopt_by_identity(
                &mut resources.other_capabilities,
                &capability.option.id,
                |candidate| candidate.kind == kind,
                "ordinary-capability",
                |o| &o.option.id,
                |o, id| o.option.id = id,
            )?;
            if existing.is_none() {
                let mut cloned = capability.clone();
                cloned.option.available = false;
                resources.other_capabilities.push(
                    crate::capability::catalog_core::BotCatalogOrdinaryCapabilityResource {
                        option: cloned.option,
                        kind: cloned.kind,
                        capability_fingerprint: cloned.capability_fingerprint,
                        exact_fingerprint: cloned.exact_fingerprint,
                    },
                );
            }
        }
    }
    let model_count: usize = resources.providers.iter().map(|p| p.models.len()).sum();
    if resources.providers.len() > limits::PROVIDERS
        || resources.providers.iter().any(|p| p.models.len() > limits::MODELS_PER_PROVIDER)
        || model_count > limits::MODELS_TOTAL
        || resources.file_scopes.len() > limits::FILE_SCOPES
        || resources.connections.len() > limits::CONNECTIONS
        || resources.skills.len() > limits::SKILLS
        || resources.other_capabilities.len() > limits::OTHER_CAPABILITIES
    {
        return Err(CapabilityError::Message("Bot capability tombstones exceed the public catalog limits.".to_owned()));
    }
    resources.providers.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    resources.file_scopes.sort_by(super::catalog_core::file_scope_order);
    resources.connections.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    resources.skills.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    resources.other_capabilities.sort_by(|a, b| a.option.id.cmp(&b.option.id));
    let catalog = finalize_bot_capability_catalog(&FinalizeBotCapabilityCatalogInput {
        providers: resources.providers.iter().map(|p| p.option.clone()).collect(),
        file_scopes: resources.file_scopes.iter().map(|f| f.option.clone()).collect(),
        shell_available: resources.shell.available,
        connections: resources.connections.iter().map(|c| c.option.clone()).collect(),
        skills: resources.skills.iter().map(|s| s.option.clone()).collect(),
        skills_enabled: current.catalog.skills_enabled,
        other_capabilities: resources.other_capabilities.iter().map(|o| o.option.clone()).collect(),
        notice: BotNoticeStatus::from_value(&current.catalog.notice)?,
    })?;
    Ok(BotCapabilityCatalogSnapshot { catalog, resources })
}

/// `reconcileBoundBotCustomSelection`.
pub fn reconcile_bound_bot_custom_selection(
    binding: &BoundBotCustomSelection,
    current: &BotCapabilityCatalogSnapshot,
) -> CapResult<ReconciledBotCustomSelection> {
    let binding = clone_bound_bot_custom_selection(binding)?;
    let issues = bot_custom_selection_drift(&binding, current, None)?;
    Ok(ReconciledBotCustomSelection {
        state: if issues.is_empty() { "ready".to_owned() } else { "drifted".to_owned() },
        selection: clone_bot_custom_selection(&binding.selection),
        issues,
        catalog_snapshot: with_bot_capability_tombstones(current, &[binding])?,
    })
}

/// `boundBotCustomSelectionFingerprint`.
pub fn bound_bot_custom_selection_fingerprint(binding: &BoundBotCustomSelection) -> CapResult<String> {
    let binding = clone_bound_bot_custom_selection(binding)?;
    let mut provider = Map::new();
    provider.insert("providerId".to_owned(), Value::String(binding.provider.provider_option.id.clone()));
    provider.insert(
        "providerExactFingerprint".to_owned(),
        Value::String(binding.provider.provider_exact_fingerprint.clone()),
    );
    provider.insert("modelId".to_owned(), Value::String(binding.provider.model_option.id.clone()));
    provider
        .insert("modelExactFingerprint".to_owned(), Value::String(binding.provider.model_exact_fingerprint.clone()));
    let mut facts = Map::new();
    facts.insert("provider".to_owned(), Value::Object(provider));
    facts.insert(
        "fileScopes".to_owned(),
        Value::Array(
            binding
                .file_scopes
                .iter()
                .map(|f| json!({ "id": f.option.id, "exactFingerprint": f.exact_fingerprint }))
                .collect(),
        ),
    );
    facts.insert(
        "shell".to_owned(),
        binding.shell.as_ref().map(|s| Value::String(s.exact_fingerprint.clone())).unwrap_or(Value::Null),
    );
    facts.insert(
        "connections".to_owned(),
        Value::Array(
            binding
                .connections
                .iter()
                .map(|c| json!({ "id": c.option.id, "exactFingerprint": c.exact_fingerprint }))
                .collect(),
        ),
    );
    facts.insert(
        "skills".to_owned(),
        Value::Array(
            binding
                .skills
                .iter()
                .map(|s| json!({ "id": s.option.id, "exactFingerprint": s.exact_fingerprint }))
                .collect(),
        ),
    );
    facts.insert(
        "otherCapabilities".to_owned(),
        Value::Array(
            binding
                .other_capabilities
                .iter()
                .map(|o| json!({ "id": o.option.id, "exactFingerprint": o.exact_fingerprint }))
                .collect(),
        ),
    );
    Ok(bot_capability_facts_fingerprint(&Value::Object(facts)))
}
