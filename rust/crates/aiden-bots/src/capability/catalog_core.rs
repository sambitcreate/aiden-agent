//! Deterministic Bot capability catalog projection: `main/services/bot-capability-catalog-core.ts`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::capability::connection_identity::{
    bot_connection_capability_identity, parse_bot_connection_access_identity,
};
use crate::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCapabilityCatalog, BotCapabilityOption, BotFileScopeKind, BotFileScopeOption,
    BotModelOption, BotNoticeDecision, BotNoticeStatus, BotProviderOption, CapResult, CapabilityError,
    bot_capability_facts_fingerprint, is_bounded_bot_text, is_path_safe_id, limits,
};
use crate::js_regex::js_regex;

/// `BOT_CAPABILITY_CATALOG_MAX_PUBLIC_BYTES`.
pub const BOT_CAPABILITY_CATALOG_MAX_PUBLIC_BYTES: usize = 900 * 1024;

/// `BOT_CAPABILITY_PRIVATE_LIMITS`.
pub mod private_limits {
    /// `sourceIdChars`.
    pub const SOURCE_ID_CHARS: usize = 512;
    /// `connectionTools`.
    pub const CONNECTION_TOOLS: usize = 256;
    /// `aggregateConnectionTools`.
    pub const AGGREGATE_CONNECTION_TOOLS: usize = 4_096;
    /// `toolNameChars`.
    pub const TOOL_NAME_CHARS: usize = 256;
}

/// `BOT_ORDINARY_CAPABILITY_KINDS`.
pub const BOT_ORDINARY_CAPABILITY_KINDS: [&str; 7] =
    ["web", "browser", "computer_use", "computer", "schedules", "subagents", "tasks"];

/// Recursively private public keys from `PRIVATE_PUBLIC_KEYS` (normalized lowercase).
const PRIVATE_PUBLIC_KEYS: &[&str] = &[
    "credential",
    "credentials",
    "secret",
    "secrets",
    "apikey",
    "token",
    "accesstoken",
    "refreshtoken",
    "header",
    "headers",
    "endpoint",
    "path",
    "prompt",
    "instructions",
    "openinggreeting",
    "argument",
    "arguments",
    "args",
    "toolargument",
    "toolarguments",
    "toolargs",
    "result",
    "results",
    "toolresult",
    "toolresults",
    "reasoning",
    "reasoningcontent",
    "authorization",
    "credentialdigest",
    "providerfingerprint",
    "mcpserverbindings",
    "folderpath",
    "repositorypath",
    "worktreepath",
    "worktreegitdir",
    "ownershiptoken",
    "worktreedevice",
    "worktreeinode",
    "createdfromhead",
    "canonicalpath",
    "absolutepath",
    "scriptpath",
    "managedhomepath",
    "managedworkspacepath",
    "workspacepath",
    "bothomepath",
    "systemprompt",
    "skillcontent",
    "skillcontents",
    "skillpath",
    "skillpaths",
    "providercredential",
    "mcpcredential",
    "connectioncredential",
    "authorizationheader",
    "accessidentity",
    "fingerprint",
];

/// An opaque id namespace (`BotCapabilityOpaqueNamespace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpaqueNamespace {
    /// Provider.
    Provider,
    /// Model.
    Model,
    /// File scope.
    File,
    /// Connection.
    Connection,
    /// Skill.
    Skill,
    /// Ordinary capability.
    Other,
}

impl OpaqueNamespace {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Model => "model",
            Self::File => "file",
            Self::Connection => "connection",
            Self::Skill => "skill",
            Self::Other => "other",
        }
    }
}

/// `BotCapabilityOpaqueIdMint` — mint a public selection id.
pub trait BotCapabilityOpaqueIdMint: Send + Sync {
    /// Mint a public id from namespace, source identity and exact fingerprint.
    fn mint(&self, namespace: OpaqueNamespace, source_identity: &str, exact_fingerprint: &str) -> String;

    /// The legacy v1 id for persisted-id verification (only key-backed mints support it).
    fn legacy_mint(
        &self,
        _namespace: OpaqueNamespace,
        _source_identity: &str,
        _exact_fingerprint: &str,
    ) -> Option<String> {
        None
    }
}

/// A closure-backed mint for tests and dependency injection.
pub struct ClosureOpaqueIdMint<F: Fn(OpaqueNamespace, &str, &str) -> String + Send + Sync>(pub F);

impl<F: Fn(OpaqueNamespace, &str, &str) -> String + Send + Sync> BotCapabilityOpaqueIdMint for ClosureOpaqueIdMint<F> {
    fn mint(&self, namespace: OpaqueNamespace, source_identity: &str, exact_fingerprint: &str) -> String {
        (self.0)(namespace, source_identity, exact_fingerprint)
    }
}

/// `BotCandidateModel` resource (`BotCatalogModelResource`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogModelResource {
    /// Public option.
    pub option: BotModelOption,
    /// Main-only source id.
    pub source_id: String,
    /// Main-only model fingerprint.
    pub model_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCatalogProviderResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogProviderResource {
    /// Public option.
    pub option: BotProviderOption,
    /// Main-only source id.
    pub source_id: String,
    /// Main-only connection fingerprint.
    pub connection_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
    /// Models sorted by public id.
    pub models: Vec<BotCatalogModelResource>,
}

/// `BotCatalogFileScopeResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogFileScopeResource {
    /// Public option.
    pub option: BotFileScopeOption,
    /// Main-only source id.
    pub source_id: String,
    /// Main-only scope fingerprint.
    pub scope_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCatalogShellResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogShellResource {
    /// Availability.
    pub available: bool,
    /// Main-only shell fingerprint.
    pub shell_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCatalogMcpToolResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogMcpToolResource {
    /// Tool name.
    pub name: String,
    /// Input schema fingerprint.
    pub input_schema_fingerprint: String,
    /// Output schema fingerprint.
    pub output_schema_fingerprint: String,
    /// `read` or `mutating`.
    pub effect: String,
    /// Effect fingerprint.
    pub effect_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCatalogConnectionResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogConnectionResource {
    /// Public option.
    pub option: BotCapabilityOption,
    /// Main-only source id.
    pub source_id: String,
    /// Host-authored access identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_identity: Option<String>,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Toolset fingerprint.
    pub toolset_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
    /// Tools sorted by name.
    pub tools: Vec<BotCatalogMcpToolResource>,
}

/// `BotCatalogSkillResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogSkillResource {
    /// Public option.
    pub option: BotCapabilityOption,
    /// Main-only source id.
    pub source_id: String,
    /// Identity fingerprint.
    pub identity_fingerprint: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCatalogOrdinaryCapabilityResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCatalogOrdinaryCapabilityResource {
    /// Public option.
    pub option: BotCapabilityOption,
    /// The ordinary kind.
    pub kind: String,
    /// Capability fingerprint.
    pub capability_fingerprint: String,
    /// Exact facts fingerprint.
    pub exact_fingerprint: String,
}

/// `BotCapabilityCatalogResources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityCatalogResources {
    /// Providers.
    pub providers: Vec<BotCatalogProviderResource>,
    /// File scopes.
    pub file_scopes: Vec<BotCatalogFileScopeResource>,
    /// Shell.
    pub shell: BotCatalogShellResource,
    /// Connections.
    pub connections: Vec<BotCatalogConnectionResource>,
    /// Skills.
    pub skills: Vec<BotCatalogSkillResource>,
    /// Ordinary capabilities.
    pub other_capabilities: Vec<BotCatalogOrdinaryCapabilityResource>,
}

/// `BotCapabilityCatalogSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotCapabilityCatalogSnapshot {
    /// Public catalog.
    pub catalog: BotCapabilityCatalog,
    /// Main-only exact resources.
    pub resources: BotCapabilityCatalogResources,
}

/// `BotProviderModelInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderModelInventory {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Image support (omitted when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
    /// Model fingerprint.
    pub model_fingerprint: String,
}

/// `BotProviderInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderInventory {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Models.
    pub models: Vec<BotProviderModelInventory>,
}

/// `BotFileScopeInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotFileScopeInventory {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Availability.
    pub available: bool,
    /// Kind.
    pub kind: String,
    /// Scope fingerprint.
    pub scope_fingerprint: String,
}

/// `BotShellInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotShellInventory {
    /// Availability.
    pub available: bool,
    /// Shell fingerprint.
    pub shell_fingerprint: String,
}

/// `BotMcpToolInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMcpToolInventory {
    /// Tool name.
    pub name: String,
    /// Input schema fingerprint.
    pub input_schema_fingerprint: String,
    /// Output schema fingerprint.
    pub output_schema_fingerprint: String,
    /// Effect.
    pub effect: String,
    /// Effect fingerprint.
    pub effect_fingerprint: String,
}

/// `BotConnectionInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectionInventory {
    /// Source id.
    pub source_id: String,
    /// Host-authored access identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_identity: Option<String>,
    /// Label.
    pub label: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Availability.
    pub available: bool,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Tools.
    pub tools: Vec<BotMcpToolInventory>,
}

/// `BotSkillInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSkillInventory {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Availability.
    pub available: bool,
    /// Identity fingerprint.
    pub identity_fingerprint: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
}

/// `BotOrdinaryCapabilityInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOrdinaryCapabilityInventory {
    /// Kind.
    pub kind: String,
    /// Label.
    pub label: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Availability.
    pub available: bool,
    /// Capability fingerprint.
    pub capability_fingerprint: String,
}

/// `BotCapabilityInventory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityInventory {
    /// Providers.
    pub providers: Vec<BotProviderInventory>,
    /// File scopes.
    pub file_scopes: Vec<BotFileScopeInventory>,
    /// Shell.
    pub shell: BotShellInventory,
    /// Connections.
    pub connections: Vec<BotConnectionInventory>,
    /// Skills.
    pub skills: Vec<BotSkillInventory>,
    /// Other capabilities.
    pub other_capabilities: Vec<BotOrdinaryCapabilityInventory>,
}

fn normalize_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

static UNSAFE_PUBLIC_TEXT: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        (r#"(?:^|[\s('"`])(?:~/|/(?:Users|Volumes|private|var|tmp|home|etc)/)"#, false),
        (r"(?:^|\s)[A-Za-z]:[\\/]", false),
        (r"\b(?:file|https?)://", true),
        (r"-----BEGIN [A-Z ]+-----", false),
        (r"\bBearer\s+[A-Za-z0-9._~+/=-]{8,}", true),
        (r"\b(?:api[_ -]?key|access[_ -]?token|refresh[_ -]?token|password)\s*[:=]", true),
    ]
    .map(|(pattern, ignore_case)| js_regex(pattern, ignore_case))
});

fn assert_plain_record<'a>(value: &'a Value, label: &str, allowed: &[&str]) -> CapResult<&'a Map<String, Value>> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Message(format!("{label} must be plain data.")));
    };
    if map.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(CapabilityError::Message(format!("{label} contains an unsafe or unexpected field.")));
    }
    Ok(map)
}

fn assert_plain_array<'a>(value: &'a Value, label: &str, maximum: usize) -> CapResult<&'a Vec<Value>> {
    let Some(items) = value.as_array() else {
        return Err(CapabilityError::Message(format!("{label} exceeds its safe limit.")));
    };
    if items.len() > maximum {
        return Err(CapabilityError::Message(format!("{label} exceeds its safe limit.")));
    }
    if items.iter().any(Value::is_null) {
        return Err(CapabilityError::Message(format!("{label} has a sparse or unsafe entry.")));
    }
    Ok(items)
}

fn scalar_length(value: &str) -> usize {
    value.chars().count()
}

fn has_unsafe_identity_character(value: &str) -> bool {
    value.chars().any(|character| {
        let point = character as u32;
        point <= 0x1f
            || (0x7f..=0x9f).contains(&point)
            || (0x202a..=0x202e).contains(&point)
            || (0x2066..=0x2069).contains(&point)
    })
}

fn private_identity(value: Option<&Value>, label: &str) -> CapResult<String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(CapabilityError::Message(format!("{label} has an invalid private identity.")));
    };
    if text.is_empty()
        || scalar_length(text) > private_limits::SOURCE_ID_CHARS
        || !is_bounded_bot_text(text, private_limits::SOURCE_ID_CHARS, false)
        || has_unsafe_identity_character(text)
    {
        return Err(CapabilityError::Message(format!("{label} has an invalid private identity.")));
    }
    Ok(text.to_owned())
}

fn public_text(value: Option<&Value>, label: &str, maximum: usize, allow_empty: bool) -> CapResult<String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(CapabilityError::Message(format!("{label} must be text.")));
    };
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(text).into_owned();
    let normalized = normalized.trim().to_owned();
    if !is_bounded_bot_text(&normalized, maximum, allow_empty)
        || has_unsafe_identity_character(&normalized)
        || UNSAFE_PUBLIC_TEXT.iter().any(|pattern| pattern.is_match(&normalized))
    {
        return Err(CapabilityError::Message(format!("{label} cannot be projected safely.")));
    }
    Ok(normalized)
}

fn fingerprint(value: Option<&Value>, label: &str) -> CapResult<String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(CapabilityError::Message(format!("{label} must be an exact SHA-256 digest.")));
    };
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(CapabilityError::Message(format!("{label} must be an exact SHA-256 digest.")));
    }
    Ok(text.to_owned())
}

fn boolean_value(value: Option<&Value>, label: &str) -> CapResult<bool> {
    value.and_then(Value::as_bool).ok_or_else(|| CapabilityError::Message(format!("{label} must be a boolean.")))
}

fn safe_opaque_id(
    mint: &dyn BotCapabilityOpaqueIdMint,
    namespace: OpaqueNamespace,
    source_identity: &str,
    exact_fingerprint: &str,
) -> CapResult<String> {
    let id = mint.mint(namespace, source_identity, exact_fingerprint);
    if !is_path_safe_id(&id, limits::OPAQUE_ID_CHARS) {
        return Err(CapabilityError::Message(format!(
            "The {} opaque id mint returned an unsafe identity.",
            namespace.as_str()
        )));
    }
    Ok(id)
}

fn option_from(
    id: String,
    label: Option<&Value>,
    available: bool,
    description: Option<&Value>,
    label_label: &str,
) -> CapResult<BotCapabilityOption> {
    let label = public_text(label, label_label, limits::LABEL_CHARS, false)?;
    let description = match description {
        None => None,
        Some(value) => Some(public_text(Some(value), "Bot capability description", limits::DESCRIPTION_CHARS, true)?),
    };
    Ok(BotCapabilityOption { id, label, available, description })
}

fn assert_unique(values: &[String], label: &str) -> CapResult<()> {
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value.as_str()) {
            return Err(CapabilityError::Message(format!("{label} contains duplicate identities.")));
        }
    }
    Ok(())
}

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.cmp(right)
}

fn parse_notice(value: &Value) -> CapResult<BotNoticeStatus> {
    let record = assert_plain_record(
        value,
        "Bot capability notice",
        &["version", "requiresAcknowledgement", "acceptedAt", "acceptedDecision"],
    )?;
    if record.get("version").and_then(Value::as_str) != Some(BOT_FULL_ACCESS_NOTICE_VERSION)
        || !matches!(record.get("requiresAcknowledgement"), Some(Value::Bool(_)))
    {
        return Err(CapabilityError::Message("Bot capability notice is invalid.".to_owned()));
    }
    let keys = record.len();
    if record.get("requiresAcknowledgement").and_then(Value::as_bool) == Some(true) {
        if keys != 2 || record.contains_key("acceptedAt") || record.contains_key("acceptedDecision") {
            return Err(CapabilityError::Message(
                "A pending Bot capability notice cannot contain acceptance data.".to_owned(),
            ));
        }
        return Ok(BotNoticeStatus::Pending);
    }
    let accepted_at = record.get("acceptedAt").and_then(Value::as_str);
    let decision = record.get("acceptedDecision").and_then(Value::as_str).and_then(BotNoticeDecision::parse);
    let (Some(accepted_at), Some(decision)) = (accepted_at, decision) else {
        return Err(CapabilityError::Message("An acknowledged Bot capability notice is invalid.".to_owned()));
    };
    if keys != 4 {
        return Err(CapabilityError::Message("An acknowledged Bot capability notice is invalid.".to_owned()));
    }
    let full = BotNoticeStatus::Acknowledged { accepted_at: accepted_at.to_owned(), accepted_decision: decision };
    // Reuse the shared strict timestamp check.
    match BotNoticeStatus::from_value(&full.to_value()) {
        Ok(status) => Ok(status),
        Err(_) => Err(CapabilityError::Message("An acknowledged Bot capability notice is invalid.".to_owned())),
    }
}

fn parse_providers(value: &Value, mint: &dyn BotCapabilityOpaqueIdMint) -> CapResult<Vec<BotCatalogProviderResource>> {
    let input = assert_plain_array(value, "Bot provider inventory", limits::PROVIDERS)?;
    let mut total_models = 0usize;
    let mut resources = Vec::with_capacity(input.len());
    for (provider_index, candidate) in input.iter().enumerate() {
        let provider_label = format!("Bot provider {provider_index}");
        let provider = assert_plain_record(
            candidate,
            &provider_label,
            &["sourceId", "label", "available", "connectionFingerprint", "models"],
        )?;
        if provider.len() != 5 {
            return Err(CapabilityError::Message(format!("Bot provider {provider_index} is incomplete.")));
        }
        let source_id = private_identity(provider.get("sourceId"), &provider_label)?;
        let connection_fingerprint = fingerprint(
            provider.get("connectionFingerprint"),
            &format!("Bot provider {provider_index} connection fingerprint"),
        )?;
        let exact_fingerprint =
            bot_capability_facts_fingerprint(&json!({ "connectionFingerprint": connection_fingerprint }));
        let id = safe_opaque_id(mint, OpaqueNamespace::Provider, &source_id, &exact_fingerprint)?;
        let models_input = assert_plain_array(
            provider.get("models").unwrap_or(&Value::Null),
            &format!("Bot provider {provider_index} models"),
            limits::MODELS_PER_PROVIDER,
        )?;
        if models_input.is_empty() {
            return Err(CapabilityError::Message(format!(
                "Bot provider {provider_index} must contain at least one model."
            )));
        }
        total_models += models_input.len();
        if total_models > limits::MODELS_TOTAL {
            return Err(CapabilityError::Message(
                "Bot provider inventory exceeds the aggregate model limit.".to_owned(),
            ));
        }
        let mut models = Vec::with_capacity(models_input.len());
        for (model_index, raw_model) in models_input.iter().enumerate() {
            let model_label = format!("Bot provider {provider_index} model {model_index}");
            let model = assert_plain_record(
                raw_model,
                &model_label,
                &["sourceId", "label", "available", "supportsImages", "modelFingerprint"],
            )?;
            if model.len() != 4 && model.len() != 5 {
                return Err(CapabilityError::Message(format!(
                    "Bot provider {provider_index} model {model_index} is incomplete."
                )));
            }
            let source_model_id = private_identity(model.get("sourceId"), &model_label)?;
            let model_fingerprint = fingerprint(model.get("modelFingerprint"), &format!("{model_label} fingerprint"))?;
            let model_exact_fingerprint = bot_capability_facts_fingerprint(&json!({
                "connectionFingerprint": connection_fingerprint,
                "modelFingerprint": model_fingerprint,
            }));
            let option_id = safe_opaque_id(
                mint,
                OpaqueNamespace::Model,
                &format!("{source_id}\0{source_model_id}"),
                &model_exact_fingerprint,
            )?;
            models.push(BotCatalogModelResource {
                option: BotModelOption {
                    id: option_id,
                    label: public_text(model.get("label"), &format!("{model_label} label"), 160, false)?,
                    available: boolean_value(model.get("available"), &format!("{model_label} availability"))?,
                    supports_images: Some({
                        let supports = model.get("supportsImages").and_then(Value::as_bool).unwrap_or(false);
                        boolean_value(Some(&Value::Bool(supports)), &format!("{model_label} image capability"))?
                    }),
                },
                source_id: source_model_id,
                model_fingerprint,
                exact_fingerprint: model_exact_fingerprint,
            });
        }
        assert_unique(
            &models.iter().map(|m| m.source_id.clone()).collect::<Vec<_>>(),
            &format!("Bot provider {provider_index} models"),
        )?;
        assert_unique(
            &models.iter().map(|m| m.option.id.clone()).collect::<Vec<_>>(),
            &format!("Bot provider {provider_index} opaque models"),
        )?;
        models.sort_by(|a, b| compare_text(&a.option.id, &b.option.id));
        resources.push(BotCatalogProviderResource {
            option: BotProviderOption {
                id,
                label: public_text(provider.get("label"), &format!("Bot provider {provider_index} label"), 120, false)?,
                available: boolean_value(
                    provider.get("available"),
                    &format!("Bot provider {provider_index} availability"),
                )?,
                models: models.iter().map(|m| m.option.clone()).collect(),
            },
            source_id,
            connection_fingerprint,
            exact_fingerprint,
            models,
        });
    }
    assert_unique(&resources.iter().map(|r| r.source_id.clone()).collect::<Vec<_>>(), "Bot providers")?;
    assert_unique(&resources.iter().map(|r| r.option.id.clone()).collect::<Vec<_>>(), "Bot provider opaque ids")?;
    resources.sort_by(|a, b| compare_text(&a.option.id, &b.option.id));
    Ok(resources)
}

fn parse_file_scopes(
    value: &Value,
    mint: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<Vec<BotCatalogFileScopeResource>> {
    let input = assert_plain_array(value, "Bot file-scope inventory", limits::FILE_SCOPES)?;
    let mut resources = Vec::with_capacity(input.len());
    for (index, candidate) in input.iter().enumerate() {
        let label = format!("Bot file scope {index}");
        let scope = assert_plain_record(
            candidate,
            &label,
            &["sourceId", "label", "description", "available", "kind", "scopeFingerprint"],
        )?;
        let kind_text = scope.get("kind").and_then(Value::as_str).unwrap_or("");
        let kind = BotFileScopeKind::parse(kind_text);
        if kind.is_none() || (scope.len() != 5 && scope.len() != 6) {
            return Err(CapabilityError::Message(format!("Bot file scope {index} is invalid.")));
        }
        let kind = kind.unwrap_or(BotFileScopeKind::FullMac);
        let source_id = private_identity(scope.get("sourceId"), &label)?;
        let scope_fingerprint = fingerprint(scope.get("scopeFingerprint"), &format!("{label} fingerprint"))?;
        let exact_fingerprint = bot_capability_facts_fingerprint(&json!({
            "kind": kind.as_str(),
            "scopeFingerprint": scope_fingerprint,
        }));
        let id = safe_opaque_id(mint, OpaqueNamespace::File, &source_id, &exact_fingerprint)?;
        let option = BotFileScopeOption {
            id,
            label: public_text(scope.get("label"), "Bot capability label", limits::LABEL_CHARS, false)?,
            available: boolean_value(scope.get("available"), &format!("{label} availability"))?,
            description: match scope.get("description") {
                None => None,
                Some(v) => Some(public_text(Some(v), "Bot capability description", limits::DESCRIPTION_CHARS, true)?),
            },
            kind,
        };
        resources.push(BotCatalogFileScopeResource { option, source_id, scope_fingerprint, exact_fingerprint });
    }
    assert_unique(&resources.iter().map(|r| r.source_id.clone()).collect::<Vec<_>>(), "Bot file scopes")?;
    assert_unique(&resources.iter().map(|r| r.option.id.clone()).collect::<Vec<_>>(), "Bot file-scope opaque ids")?;
    let full_mac = resources.iter().filter(|r| r.option.kind == BotFileScopeKind::FullMac).count();
    let bot_home = resources.iter().filter(|r| r.option.kind == BotFileScopeKind::BotHome).count();
    if full_mac != 1 || bot_home != 1 {
        return Err(CapabilityError::Message(
            "Bot file scopes require exactly one Full Mac and one Bot folder choice.".to_owned(),
        ));
    }
    let rank = |kind: BotFileScopeKind| match kind {
        BotFileScopeKind::FullMac => 0,
        BotFileScopeKind::BotHome => 1,
        BotFileScopeKind::ApprovedLocation => 2,
    };
    resources.sort_by(|a, b| {
        rank(a.option.kind).cmp(&rank(b.option.kind)).then_with(|| compare_text(&a.option.id, &b.option.id))
    });
    Ok(resources)
}

fn parse_shell(value: &Value) -> CapResult<BotCatalogShellResource> {
    let shell = assert_plain_record(value, "Bot shell inventory", &["available", "shellFingerprint"])?;
    if shell.len() != 2 {
        return Err(CapabilityError::Message("Bot shell inventory is incomplete.".to_owned()));
    }
    let shell_fingerprint = fingerprint(shell.get("shellFingerprint"), "Bot shell fingerprint")?;
    Ok(BotCatalogShellResource {
        available: boolean_value(shell.get("available"), "Bot shell availability")?,
        exact_fingerprint: bot_capability_facts_fingerprint(&json!({ "shellFingerprint": shell_fingerprint })),
        shell_fingerprint,
    })
}

fn parse_connections(
    value: &Value,
    mint: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<Vec<BotCatalogConnectionResource>> {
    let input = assert_plain_array(value, "Bot connection inventory", limits::CONNECTIONS)?;
    let mut aggregate_tools = 0usize;
    let mut resources = Vec::with_capacity(input.len());
    for (connection_index, candidate) in input.iter().enumerate() {
        let label = format!("Bot connection {connection_index}");
        let connection = assert_plain_record(
            candidate,
            &label,
            &["sourceId", "accessIdentity", "label", "description", "available", "connectionFingerprint", "tools"],
        )?;
        let expected_len = 5
            + usize::from(connection.contains_key("description"))
            + usize::from(connection.contains_key("accessIdentity"));
        if connection.len() != expected_len {
            return Err(CapabilityError::Message(format!("Bot connection {connection_index} is incomplete.")));
        }
        let source_id = private_identity(connection.get("sourceId"), &label)?;
        let connection_fingerprint = fingerprint(
            connection.get("connectionFingerprint"),
            &format!("Bot connection {connection_index} fingerprint"),
        )?;
        let tools_input = assert_plain_array(
            connection.get("tools").unwrap_or(&Value::Null),
            &format!("Bot connection {connection_index} tools"),
            private_limits::CONNECTION_TOOLS,
        )?;
        aggregate_tools += tools_input.len();
        if aggregate_tools > private_limits::AGGREGATE_CONNECTION_TOOLS {
            return Err(CapabilityError::Message("Bot connections exceed the aggregate MCP tool limit.".to_owned()));
        }
        let mut tools = Vec::with_capacity(tools_input.len());
        for (tool_index, candidate_tool) in tools_input.iter().enumerate() {
            let tool_label = format!("Bot connection {connection_index} tool {tool_index}");
            let tool = assert_plain_record(
                candidate_tool,
                &tool_label,
                &["name", "inputSchemaFingerprint", "outputSchemaFingerprint", "effect", "effectFingerprint"],
            )?;
            let effect = tool.get("effect").and_then(Value::as_str).unwrap_or("");
            if tool.len() != 5 || (effect != "read" && effect != "mutating") {
                return Err(CapabilityError::Message(format!(
                    "Bot connection {connection_index} tool {tool_index} is invalid."
                )));
            }
            let name = private_identity(tool.get("name"), &tool_label)?;
            if scalar_length(&name) > private_limits::TOOL_NAME_CHARS {
                return Err(CapabilityError::Message(format!(
                    "Bot connection {connection_index} tool {tool_index} name is too long."
                )));
            }
            let input_schema_fingerprint =
                fingerprint(tool.get("inputSchemaFingerprint"), &format!("{tool_label} input schema"))?;
            let output_schema_fingerprint =
                fingerprint(tool.get("outputSchemaFingerprint"), &format!("{tool_label} output schema"))?;
            let effect_fingerprint = fingerprint(tool.get("effectFingerprint"), &format!("{tool_label} effect"))?;
            let exact_fingerprint = bot_capability_facts_fingerprint(&json!({
                "name": name,
                "inputSchemaFingerprint": input_schema_fingerprint,
                "outputSchemaFingerprint": output_schema_fingerprint,
                "effect": effect,
                "effectFingerprint": effect_fingerprint,
            }));
            tools.push(BotCatalogMcpToolResource {
                name,
                input_schema_fingerprint,
                output_schema_fingerprint,
                effect: effect.to_owned(),
                effect_fingerprint,
                exact_fingerprint,
            });
        }
        assert_unique(&tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(), &format!("{label} tools"))?;
        tools.sort_by(|a, b| compare_text(&a.name, &b.name));
        let toolset_fingerprint = bot_capability_facts_fingerprint(&Value::Array(
            tools.iter().map(|t| json!({ "name": t.name, "exactFingerprint": t.exact_fingerprint })).collect(),
        ));
        let tool_pairs: Vec<(String, String)> = tools.iter().map(|t| (t.name.clone(), t.effect.clone())).collect();
        let access_value = connection.get("accessIdentity");
        let access_str = match access_value {
            None => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => Some("\0invalid"),
        };
        let access_identity = parse_bot_connection_access_identity(access_str, &source_id, &tool_pairs)
            .map_err(CapabilityError::Message)?;
        let mut facts = Map::new();
        facts.insert("connectionFingerprint".to_owned(), Value::String(connection_fingerprint.clone()));
        facts.insert("toolsetFingerprint".to_owned(), Value::String(toolset_fingerprint.clone()));
        if let Some(identity) = &access_identity {
            facts.insert("accessIdentity".to_owned(), Value::String(identity.clone()));
        }
        let exact_fingerprint = bot_capability_facts_fingerprint(&Value::Object(facts));
        let available = boolean_value(connection.get("available"), &format!("{label} availability"))?;
        if available && tools.is_empty() {
            return Err(CapabilityError::Message(format!(
                "Bot connection {connection_index} cannot be available without tools."
            )));
        }
        let option_id = safe_opaque_id(
            mint,
            OpaqueNamespace::Connection,
            &bot_connection_capability_identity(&source_id, access_identity.as_deref()),
            &exact_fingerprint,
        )?;
        let option = option_from(
            option_id,
            connection.get("label"),
            available,
            connection.get("description"),
            "Bot capability label",
        )?;
        resources.push(BotCatalogConnectionResource {
            option,
            source_id,
            access_identity,
            connection_fingerprint,
            toolset_fingerprint,
            exact_fingerprint,
            tools,
        });
    }
    assert_unique(&resources.iter().map(|r| r.source_id.clone()).collect::<Vec<_>>(), "Bot connections")?;
    assert_unique(&resources.iter().map(|r| r.option.id.clone()).collect::<Vec<_>>(), "Bot connection opaque ids")?;
    resources.sort_by(|a, b| compare_text(&a.option.id, &b.option.id));
    Ok(resources)
}

fn parse_skills(value: &Value, mint: &dyn BotCapabilityOpaqueIdMint) -> CapResult<Vec<BotCatalogSkillResource>> {
    let input = assert_plain_array(value, "Bot skill inventory", limits::SKILLS)?;
    let mut resources = Vec::with_capacity(input.len());
    for (index, candidate) in input.iter().enumerate() {
        let label = format!("Bot skill {index}");
        let skill = assert_plain_record(
            candidate,
            &label,
            &["sourceId", "label", "description", "available", "identityFingerprint", "contentFingerprint"],
        )?;
        if skill.len() != 5 && skill.len() != 6 {
            return Err(CapabilityError::Message(format!("Bot skill {index} is incomplete.")));
        }
        let source_id = private_identity(skill.get("sourceId"), &label)?;
        let identity_fingerprint =
            fingerprint(skill.get("identityFingerprint"), &format!("Bot skill {index} identity"))?;
        let content_fingerprint = fingerprint(skill.get("contentFingerprint"), &format!("Bot skill {index} content"))?;
        let exact_fingerprint = bot_capability_facts_fingerprint(&json!({
            "identityFingerprint": identity_fingerprint,
            "contentFingerprint": content_fingerprint,
        }));
        let option_id = safe_opaque_id(mint, OpaqueNamespace::Skill, &source_id, &exact_fingerprint)?;
        let option = option_from(
            option_id,
            skill.get("label"),
            boolean_value(skill.get("available"), &format!("Bot skill {index} availability"))?,
            skill.get("description"),
            "Bot capability label",
        )?;
        resources.push(BotCatalogSkillResource {
            option,
            source_id,
            identity_fingerprint,
            content_fingerprint,
            exact_fingerprint,
        });
    }
    assert_unique(&resources.iter().map(|r| r.source_id.clone()).collect::<Vec<_>>(), "Bot skills")?;
    assert_unique(&resources.iter().map(|r| r.option.id.clone()).collect::<Vec<_>>(), "Bot skill opaque ids")?;
    resources.sort_by(|a, b| compare_text(&a.option.id, &b.option.id));
    Ok(resources)
}

fn parse_other_capabilities(
    value: &Value,
    mint: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<Vec<BotCatalogOrdinaryCapabilityResource>> {
    let input = assert_plain_array(value, "Bot ordinary capability inventory", limits::OTHER_CAPABILITIES)?;
    let mut resources = Vec::with_capacity(input.len());
    for (index, candidate) in input.iter().enumerate() {
        let label = format!("Bot ordinary capability {index}");
        let capability = assert_plain_record(
            candidate,
            &label,
            &["kind", "label", "description", "available", "capabilityFingerprint"],
        )?;
        let kind = capability.get("kind").and_then(Value::as_str).unwrap_or("");
        if (capability.len() != 4 && capability.len() != 5) || !BOT_ORDINARY_CAPABILITY_KINDS.contains(&kind) {
            return Err(CapabilityError::Message(format!("Bot ordinary capability {index} is invalid.")));
        }
        let capability_fingerprint = fingerprint(
            capability.get("capabilityFingerprint"),
            &format!("Bot ordinary capability {index} fingerprint"),
        )?;
        let exact_fingerprint = bot_capability_facts_fingerprint(&json!({
            "kind": kind,
            "capabilityFingerprint": capability_fingerprint,
        }));
        let option_id = safe_opaque_id(mint, OpaqueNamespace::Other, kind, &exact_fingerprint)?;
        let option = option_from(
            option_id,
            capability.get("label"),
            boolean_value(capability.get("available"), &format!("Bot ordinary capability {index} availability"))?,
            capability.get("description"),
            "Bot capability label",
        )?;
        resources.push(BotCatalogOrdinaryCapabilityResource {
            option,
            kind: kind.to_owned(),
            capability_fingerprint,
            exact_fingerprint,
        });
    }
    assert_unique(&resources.iter().map(|r| r.kind.clone()).collect::<Vec<_>>(), "Bot ordinary capabilities")?;
    assert_unique(
        &resources.iter().map(|r| r.option.id.clone()).collect::<Vec<_>>(),
        "Bot ordinary capability opaque ids",
    )?;
    resources.sort_by(|a, b| compare_text(&a.option.id, &b.option.id));
    Ok(resources)
}

fn catalog_revision_input(
    providers: &[BotProviderOption],
    file_scopes: &[BotFileScopeOption],
    shell_available: bool,
    connections: &[BotCapabilityOption],
    skills: &[BotCapabilityOption],
    skills_enabled: Option<bool>,
    other_capabilities: &[BotCapabilityOption],
) -> Value {
    let mut map = Map::new();
    map.insert("providers".to_owned(), serde_json::to_value(providers).unwrap_or(Value::Null));
    map.insert("fileScopes".to_owned(), serde_json::to_value(file_scopes).unwrap_or(Value::Null));
    map.insert("shellAvailable".to_owned(), Value::Bool(shell_available));
    map.insert("connections".to_owned(), serde_json::to_value(connections).unwrap_or(Value::Null));
    map.insert("skills".to_owned(), serde_json::to_value(skills).unwrap_or(Value::Null));
    if let Some(enabled) = skills_enabled {
        map.insert("skillsEnabled".to_owned(), Value::Bool(enabled));
    }
    map.insert("otherCapabilities".to_owned(), serde_json::to_value(other_capabilities).unwrap_or(Value::Null));
    Value::Object(map)
}

/// `botCapabilityCatalogRevision`.
pub fn bot_capability_catalog_revision(
    providers: &[BotProviderOption],
    file_scopes: &[BotFileScopeOption],
    shell_available: bool,
    connections: &[BotCapabilityOption],
    skills: &[BotCapabilityOption],
    skills_enabled: Option<bool>,
    other_capabilities: &[BotCapabilityOption],
) -> String {
    let input = catalog_revision_input(
        providers,
        file_scopes,
        shell_available,
        connections,
        skills,
        skills_enabled,
        other_capabilities,
    );
    format!("bot_catalog_{}", bot_capability_facts_fingerprint(&input))
}

/// Input for `finalizeBotCapabilityCatalog`.
#[derive(Debug, Clone)]
pub struct FinalizeBotCapabilityCatalogInput {
    /// Providers.
    pub providers: Vec<BotProviderOption>,
    /// File scopes.
    pub file_scopes: Vec<BotFileScopeOption>,
    /// Shell availability.
    pub shell_available: bool,
    /// Connections.
    pub connections: Vec<BotCapabilityOption>,
    /// Skills.
    pub skills: Vec<BotCapabilityOption>,
    /// Skills gate.
    pub skills_enabled: Option<bool>,
    /// Other capabilities.
    pub other_capabilities: Vec<BotCapabilityOption>,
    /// Notice.
    pub notice: BotNoticeStatus,
}

/// `finalizeBotCapabilityCatalog`.
pub fn finalize_bot_capability_catalog(input: &FinalizeBotCapabilityCatalogInput) -> CapResult<BotCapabilityCatalog> {
    let revision = bot_capability_catalog_revision(
        &input.providers,
        &input.file_scopes,
        input.shell_available,
        &input.connections,
        &input.skills,
        input.skills_enabled,
        &input.other_capabilities,
    );
    let catalog = BotCapabilityCatalog {
        revision,
        providers: input.providers.clone(),
        file_scopes: input.file_scopes.clone(),
        shell_available: input.shell_available,
        connections: input.connections.clone(),
        skills: input.skills.clone(),
        skills_enabled: input.skills_enabled,
        other_capabilities: input.other_capabilities.clone(),
        notice: input.notice.to_value(),
    };
    assert_safe_bot_capability_catalog_projection(&catalog)?;
    let encoded = serde_json::to_string(&catalog).map_err(|e| CapabilityError::Message(e.to_string()))?;
    if encoded.len() > BOT_CAPABILITY_CATALOG_MAX_PUBLIC_BYTES {
        return Err(CapabilityError::Message("Bot capability catalog exceeds the safe public byte limit.".to_owned()));
    }
    Ok(catalog)
}

/// `buildBotCapabilityCatalogSnapshot` from a JSON inventory value.
pub fn build_bot_capability_catalog_snapshot_from_value(
    inventory: &Value,
    notice: BotNoticeStatus,
    mint: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<BotCapabilityCatalogSnapshot> {
    let record = assert_plain_record(
        inventory,
        "Bot capability inventory",
        &["providers", "fileScopes", "shell", "connections", "skills", "otherCapabilities"],
    )?;
    if record.len() != 6 {
        return Err(CapabilityError::Message("Bot capability inventory is incomplete.".to_owned()));
    }
    let resources = BotCapabilityCatalogResources {
        providers: parse_providers(record.get("providers").unwrap_or(&Value::Null), mint)?,
        file_scopes: parse_file_scopes(record.get("fileScopes").unwrap_or(&Value::Null), mint)?,
        shell: parse_shell(record.get("shell").unwrap_or(&Value::Null))?,
        connections: parse_connections(record.get("connections").unwrap_or(&Value::Null), mint)?,
        skills: parse_skills(record.get("skills").unwrap_or(&Value::Null), mint)?,
        other_capabilities: parse_other_capabilities(record.get("otherCapabilities").unwrap_or(&Value::Null), mint)?,
    };
    let catalog = finalize_bot_capability_catalog(&FinalizeBotCapabilityCatalogInput {
        providers: resources.providers.iter().map(|p| p.option.clone()).collect(),
        file_scopes: resources.file_scopes.iter().map(|f| f.option.clone()).collect(),
        shell_available: resources.shell.available,
        connections: resources.connections.iter().map(|c| c.option.clone()).collect(),
        skills: resources.skills.iter().map(|s| s.option.clone()).collect(),
        skills_enabled: None,
        other_capabilities: resources.other_capabilities.iter().map(|o| o.option.clone()).collect(),
        notice,
    })?;
    Ok(BotCapabilityCatalogSnapshot { catalog, resources })
}

/// `buildBotCapabilityCatalogSnapshot` from the typed inventory.
pub fn build_bot_capability_catalog_snapshot(
    inventory: &BotCapabilityInventory,
    notice: BotNoticeStatus,
    mint: &dyn BotCapabilityOpaqueIdMint,
) -> CapResult<BotCapabilityCatalogSnapshot> {
    let value = serde_json::to_value(inventory).map_err(|e| CapabilityError::Message(e.to_string()))?;
    build_bot_capability_catalog_snapshot_from_value(&value, notice, mint)
}

/// `assertSafeBotCapabilityCatalogProjection` over a JSON value.
pub fn assert_safe_bot_capability_catalog_projection_value(value: &Value) -> CapResult<()> {
    fn visit(candidate: &Value) -> CapResult<()> {
        match candidate {
            Value::Array(items) => {
                for item in items {
                    visit(item)?;
                }
                Ok(())
            }
            Value::Object(map) => {
                for (key, child) in map {
                    let normalized = normalize_key(key);
                    if PRIVATE_PUBLIC_KEYS.contains(&normalized.as_str()) {
                        return Err(CapabilityError::Message(
                            "Bot capability catalog contains private main-process data.".to_owned(),
                        ));
                    }
                    visit(child)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    visit(value)?;
    let catalog = assert_plain_record(
        value,
        "Bot capability catalog",
        &[
            "revision",
            "providers",
            "fileScopes",
            "shellAvailable",
            "connections",
            "skills",
            "skillsEnabled",
            "otherCapabilities",
            "notice",
        ],
    )?;
    let expected_keys = if catalog.contains_key("skillsEnabled") { 9 } else { 8 };
    if catalog.len() != expected_keys
        || catalog.get("skillsEnabled").is_some_and(|v| !v.is_boolean())
        || !catalog.get("revision").and_then(Value::as_str).is_some_and(|v| is_path_safe_id(v, limits::OPAQUE_ID_CHARS))
        || catalog.get("shellAvailable").is_some_and(|v| !v.is_boolean())
    {
        return Err(CapabilityError::Message("Bot capability catalog projection is invalid.".to_owned()));
    }
    let check_option = |candidate: &Value, label: &str| -> CapResult<String> {
        let projected = assert_plain_record(candidate, label, &["id", "label", "available", "description"])?;
        let id = projected.get("id").and_then(Value::as_str).unwrap_or("");
        if !(projected.len() == 3 || projected.len() == 4)
            || !is_path_safe_id(id, limits::OPAQUE_ID_CHARS)
            || !projected.get("available").is_some_and(Value::is_boolean)
        {
            return Err(CapabilityError::Message(format!("{label} is not a safe public option.")));
        }
        let label_text = public_text(projected.get("label"), &format!("{label} label"), limits::LABEL_CHARS, false)?;
        if projected.get("label").and_then(Value::as_str) != Some(label_text.as_str()) {
            return Err(CapabilityError::Message(format!("{label} is not a safe public option.")));
        }
        if let Some(description) = projected.get("description") {
            let description_text =
                public_text(Some(description), &format!("{label} description"), limits::DESCRIPTION_CHARS, true)?;
            if description.as_str() != Some(description_text.as_str()) {
                return Err(CapabilityError::Message(format!("{label} is not a safe public option.")));
            }
        }
        Ok(id.to_owned())
    };
    let providers = assert_plain_array(
        catalog.get("providers").unwrap_or(&Value::Null),
        "Bot capability providers",
        limits::PROVIDERS,
    )?;
    let mut model_count = 0usize;
    let mut provider_ids = Vec::with_capacity(providers.len());
    for (provider_index, candidate) in providers.iter().enumerate() {
        let provider_label = format!("Bot capability provider {provider_index}");
        let provider = assert_plain_record(candidate, &provider_label, &["id", "label", "available", "models"])?;
        let mut identity = Map::new();
        identity.insert("id".to_owned(), provider.get("id").cloned().unwrap_or(Value::Null));
        identity.insert("label".to_owned(), provider.get("label").cloned().unwrap_or(Value::Null));
        identity.insert("available".to_owned(), provider.get("available").cloned().unwrap_or(Value::Null));
        let provider_id = check_option(&Value::Object(identity), &provider_label)?;
        let models = assert_plain_array(
            provider.get("models").unwrap_or(&Value::Null),
            &format!("{provider_label} models"),
            limits::MODELS_PER_PROVIDER,
        )?;
        model_count += models.len();
        let mut model_ids = Vec::with_capacity(models.len());
        for (model_index, model) in models.iter().enumerate() {
            let projected = assert_plain_record(
                model,
                &format!("Bot capability provider {provider_index} model {model_index}"),
                &["id", "label", "available", "supportsImages"],
            )?;
            let id = projected.get("id").and_then(Value::as_str).unwrap_or("");
            if projected.len() != 4
                || !is_path_safe_id(id, limits::OPAQUE_ID_CHARS)
                || !projected.get("available").is_some_and(Value::is_boolean)
                || !projected.get("supportsImages").is_some_and(Value::is_boolean)
            {
                return Err(CapabilityError::Message(format!(
                    "Bot capability provider {provider_index} model {model_index} is unsafe."
                )));
            }
            let model_label_text = public_text(
                projected.get("label"),
                &format!("Bot capability provider {provider_index} model {model_index} label"),
                160,
                false,
            )?;
            let ok = projected.get("label").and_then(Value::as_str) == Some(model_label_text.as_str());
            if !ok {
                return Err(CapabilityError::Message(format!(
                    "Bot capability provider {provider_index} model {model_index} is unsafe."
                )));
            }
            model_ids.push(id.to_owned());
        }
        assert_unique(&model_ids, &format!("Bot capability provider {provider_index} models"))?;
        provider_ids.push(provider_id);
    }
    if model_count > limits::MODELS_TOTAL {
        return Err(CapabilityError::Message("Bot capability catalog exceeds the aggregate model limit.".to_owned()));
    }
    assert_unique(&provider_ids, "Bot capability providers")?;
    let file_scopes = assert_plain_array(
        catalog.get("fileScopes").unwrap_or(&Value::Null),
        "Bot capability file scopes",
        limits::FILE_SCOPES,
    )?;
    let mut file_ids = Vec::with_capacity(file_scopes.len());
    for (index, candidate) in file_scopes.iter().enumerate() {
        let projected = assert_plain_record(
            candidate,
            &format!("Bot capability file scope {index}"),
            &["id", "label", "available", "description", "kind"],
        )?;
        let mut identity = Map::new();
        for key in ["id", "label", "available", "description"] {
            if let Some(v) = projected.get(key) {
                identity.insert(key.to_owned(), v.clone());
            }
        }
        let id = check_option(&Value::Object(identity), &format!("Bot capability file scope {index}"))?;
        if !projected.get("kind").and_then(Value::as_str).is_some_and(|k| BotFileScopeKind::parse(k).is_some()) {
            return Err(CapabilityError::Message(format!("Bot capability file scope {index} has an unsafe kind.")));
        }
        file_ids.push(id);
    }
    assert_unique(&file_ids, "Bot capability file scopes")?;
    let check_option_array = |candidate: Option<&Value>, label: &str, maximum: usize| -> CapResult<()> {
        let values = assert_plain_array(candidate.unwrap_or(&Value::Null), label, maximum)?;
        let mut ids = Vec::with_capacity(values.len());
        for (index, entry) in values.iter().enumerate() {
            ids.push(check_option(entry, &format!("{label} {index}"))?);
        }
        assert_unique(&ids, label)
    };
    check_option_array(catalog.get("connections"), "Bot capability connections", limits::CONNECTIONS)?;
    check_option_array(catalog.get("skills"), "Bot capability skills", limits::SKILLS)?;
    check_option_array(
        catalog.get("otherCapabilities"),
        "Bot capability ordinary capabilities",
        limits::OTHER_CAPABILITIES,
    )?;
    parse_notice(catalog.get("notice").unwrap_or(&Value::Null))?;
    let parsed = BotCapabilityCatalog {
        revision: catalog.get("revision").and_then(Value::as_str).unwrap_or("").to_owned(),
        providers: catalog
            .get("providers")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| CapabilityError::Message(e.to_string()))?
            .unwrap_or_default(),
        file_scopes: catalog
            .get("fileScopes")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| CapabilityError::Message(e.to_string()))?
            .unwrap_or_default(),
        shell_available: catalog.get("shellAvailable").and_then(Value::as_bool).unwrap_or(false),
        connections: catalog
            .get("connections")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| CapabilityError::Message(e.to_string()))?
            .unwrap_or_default(),
        skills: catalog
            .get("skills")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| CapabilityError::Message(e.to_string()))?
            .unwrap_or_default(),
        skills_enabled: catalog.get("skillsEnabled").and_then(Value::as_bool),
        other_capabilities: catalog
            .get("otherCapabilities")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| CapabilityError::Message(e.to_string()))?
            .unwrap_or_default(),
        notice: catalog.get("notice").cloned().unwrap_or(Value::Null),
    };
    let expected_revision = bot_capability_catalog_revision(
        &parsed.providers,
        &parsed.file_scopes,
        parsed.shell_available,
        &parsed.connections,
        &parsed.skills,
        parsed.skills_enabled,
        &parsed.other_capabilities,
    );
    if parsed.revision != expected_revision {
        return Err(CapabilityError::Message(
            "Bot capability catalog revision does not match its safe public data.".to_owned(),
        ));
    }
    Ok(())
}

/// `assertSafeBotCapabilityCatalogProjection` for the typed catalog.
pub fn assert_safe_bot_capability_catalog_projection(catalog: &BotCapabilityCatalog) -> CapResult<()> {
    let value = serde_json::to_value(catalog).map_err(|e| CapabilityError::Message(e.to_string()))?;
    assert_safe_bot_capability_catalog_projection_value(&value)
}
