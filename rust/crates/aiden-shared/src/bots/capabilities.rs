//! Renderer-safe Bot capability vocabulary: `renderer/shared/bot-capabilities.ts`.
//!
//! These values are limited to display metadata and opaque grant ids. Runtime bindings,
//! fingerprints, credentials, and filesystem paths are main-process only.

use aiden_json::{Object, Value};
use icu_normalizer::ComposingNormalizerBorrowed;
use std::collections::BTreeSet;

use super::computer_noun::{local_computer_noun_str, runtime_computer_platform};
use super::util::{has_exact_keys, is_bounded_bot_text_value, well_formed_js_string};

/// `BOT_CAPABILITY_STORE_VERSION`.
pub const BOT_CAPABILITY_STORE_VERSION: u8 = 3;
/// `BOT_FULL_ACCESS_NOTICE_VERSION`.
pub const BOT_FULL_ACCESS_NOTICE_VERSION: &str = "bot-full-access-v1";
/// `BOT_WEB_SEARCH_CAPABILITY_LABEL`.
pub const BOT_WEB_SEARCH_CAPABILITY_LABEL: &str = "Web search";

/// `BOT_CAPABILITY_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotCapabilityLimits {
    /// Bots per profile.
    pub bots: usize,
    /// Chats per profile.
    pub chats: usize,
    /// Bot id characters.
    pub bot_id_chars: usize,
    /// Chat id characters.
    pub chat_id_chars: usize,
    /// Revision characters.
    pub revision_chars: usize,
    /// Catalog revision characters.
    pub catalog_revision_chars: usize,
    /// Opaque selection id characters.
    pub opaque_id_chars: usize,
    /// Provider id characters.
    pub provider_id_chars: usize,
    /// Model id characters.
    pub model_id_chars: usize,
    /// Label characters.
    pub label_chars: usize,
    /// Description characters.
    pub description_chars: usize,
    /// Providers.
    pub providers: usize,
    /// Models per provider.
    pub models_per_provider: usize,
    /// Models total.
    pub models_total: usize,
    /// File scopes.
    pub file_scopes: usize,
    /// Connections.
    pub connections: usize,
    /// Skills.
    pub skills: usize,
    /// Other capabilities.
    pub other_capabilities: usize,
    /// Notice audiences.
    pub notice_audiences: usize,
}

/// `BOT_CAPABILITY_LIMITS`.
pub const BOT_CAPABILITY_LIMITS: BotCapabilityLimits = BotCapabilityLimits {
    bots: 256,
    chats: 10_000,
    bot_id_chars: 160,
    chat_id_chars: 128,
    revision_chars: 128,
    catalog_revision_chars: 128,
    opaque_id_chars: 128,
    provider_id_chars: 256,
    model_id_chars: 512,
    label_chars: 120,
    description_chars: 280,
    providers: 64,
    models_per_provider: 256,
    models_total: 512,
    file_scopes: 64,
    connections: 128,
    skills: 256,
    other_capabilities: 128,
    notice_audiences: 256,
};

/// `BotCapabilityValidationError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BotCapabilityValidationError(pub String);

impl BotCapabilityValidationError {
    /// Create an error with its exact message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Shorthand result for the capability parsers and validators.
pub type BotCapabilityResult<T> = Result<T, BotCapabilityValidationError>;

fn invalid<T>(message: &str) -> BotCapabilityResult<T> {
    Err(BotCapabilityValidationError::new(message))
}

/// `botAccessSummaries`: the Full Access and Custom summaries.
pub fn bot_access_summaries(platform: Option<&str>) -> (String, String) {
    let noun = local_computer_noun_str(platform);
    (
        format!("Can use your {noun}, shell, enabled connections, and skills."),
        "Uses only the access you select. This chat can reduce it further.".to_owned(),
    )
}

/// `botFullComputerLabel`: "Full Mac" on macOS, "Full computer" elsewhere.
pub fn bot_full_computer_label(platform: Option<&str>) -> String {
    format!("Full {}", local_computer_noun_str(platform))
}

/// `BotNoticeDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotNoticeDecision {
    /// `"continue_full"`.
    ContinueFull,
    /// `"customize_first"`.
    CustomizeFirst,
}

impl BotNoticeDecision {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContinueFull => "continue_full",
            Self::CustomizeFirst => "customize_first",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "continue_full" => Some(Self::ContinueFull),
            "customize_first" => Some(Self::CustomizeFirst),
            _ => None,
        }
    }
}

/// `BotFileScopeKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotFileScopeKind {
    /// `"full_mac"`.
    FullMac,
    /// `"bot_home"`.
    BotHome,
    /// `"approved_location"`.
    ApprovedLocation,
}

impl BotFileScopeKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullMac => "full_mac",
            Self::BotHome => "bot_home",
            Self::ApprovedLocation => "approved_location",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full_mac" => Some(Self::FullMac),
            "bot_home" => Some(Self::BotHome),
            "approved_location" => Some(Self::ApprovedLocation),
            _ => None,
        }
    }
}

/// `BotModelSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotModelSelection {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
}

/// `BotCapabilityOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityOption {
    /// Opaque, main-minted grant id.
    pub id: String,
    /// Public label.
    pub label: String,
    /// Whether the option is available.
    pub available: bool,
    /// Optional description.
    pub description: Option<String>,
}

/// `BotFileScopeOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFileScopeOption {
    /// Opaque id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Optional description.
    pub description: Option<String>,
    /// Scope kind.
    pub kind: BotFileScopeKind,
}

/// `BotModelOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotModelOption {
    /// Model id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Whether the model supports images.
    pub supports_images: Option<bool>,
}

/// `BotProviderOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotProviderOption {
    /// Provider id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Models.
    pub models: Vec<BotModelOption>,
}

/// `BotNoticeStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotNoticeStatus {
    /// Requires acknowledgement.
    Pending {
        /// `version`.
        version: String,
        /// `requiresAcknowledgement`.
        requires_acknowledgement: bool,
    },
    /// Acknowledged.
    Acknowledged {
        /// Accepted timestamp.
        accepted_at: String,
        /// Accepted decision.
        accepted_decision: BotNoticeDecision,
    },
}

impl BotNoticeStatus {
    /// The pending status for the current notice version.
    pub fn pending() -> Self {
        Self::Pending { version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(), requires_acknowledgement: true }
    }
}

/// `BotCapabilityCatalog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityCatalog {
    /// Catalog revision.
    pub revision: String,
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
    /// Omitted means enabled; false suppresses execution while saved grants remain dormant.
    pub skills_enabled: Option<bool>,
    /// Other capabilities.
    pub other_capabilities: Vec<BotCapabilityOption>,
    /// Notice status.
    pub notice: BotNoticeStatus,
}

/// `BotCustomSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCustomSelection {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// File scope ids.
    pub file_scope_ids: Vec<String>,
    /// Shell enabled.
    pub shell_enabled: bool,
    /// Connection ids.
    pub connection_ids: Vec<String>,
    /// Skill ids.
    pub skill_ids: Vec<String>,
    /// Other capability ids.
    pub other_capability_ids: Vec<String>,
}

/// `BotAccessUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessUpdate {
    /// Full access.
    Full {
        /// Catalog revision.
        catalog_revision: String,
        /// Foreground confirmation is always true.
        confirmed_foreground: bool,
        /// Optional provider id (paired with model id).
        provider_id: Option<String>,
        /// Optional model id (paired with provider id).
        model_id: Option<String>,
        /// Explicit Web Search authority; omission never grants network access.
        web_search_enabled: Option<bool>,
        /// Omitted preserves, null clears, an object exact-binds a companion.
        vision_model: Option<Option<BotModelSelection>>,
    },
    /// Custom access.
    Custom {
        /// Catalog revision.
        catalog_revision: String,
        /// Custom selection.
        custom: BotCustomSelection,
        /// Omitted preserves, null clears, an object exact-binds a companion.
        vision_model: Option<Option<BotModelSelection>>,
    },
}

/// `BotChatAccessUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatAccessUpdate {
    /// Inherit from the Bot.
    Inherit {
        /// Catalog revision.
        catalog_revision: String,
        /// Expected Bot policy revision.
        expected_bot_policy_revision: String,
    },
    /// Custom chat reduction.
    Custom {
        /// Catalog revision.
        catalog_revision: String,
        /// Expected Bot policy revision.
        expected_bot_policy_revision: String,
        /// Custom selection.
        custom: BotCustomSelection,
    },
}

/// `BotNoticeAcknowledgement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotNoticeAcknowledgement {
    /// The decision.
    pub decision: BotNoticeDecision,
    /// Foreground confirmation is always true.
    pub confirmed_foreground: bool,
}

/// `isBoundedBotText`: well-formed UTF-16, non-empty unless allowed, bounded scalar count.
pub fn is_bounded_bot_text(value: &Value, maximum_scalars: usize, allow_empty: bool) -> bool {
    is_bounded_bot_text_value(Some(value), maximum_scalars, allow_empty)
}

/// `isBoundedBotText` for a Rust string.
pub fn is_bounded_bot_text_str(value: &str, maximum_scalars: usize, allow_empty: bool) -> bool {
    super::util::is_bounded_bot_text_str(value, maximum_scalars, allow_empty)
}

fn nfkc_stable(value: &str) -> bool {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    normalized.as_ref() == value
}

/// `isPathSafeBotCapabilityId`: bounded text, NFKC-stable, `^[A-Za-z0-9._:-]+$`.
pub fn is_path_safe_bot_capability_id(value: &str, maximum_scalars: usize) -> bool {
    is_bounded_bot_text_str(value, maximum_scalars, false)
        && nfkc_stable(value)
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `assertBotIdentity`.
pub fn assert_bot_identity(value: &Value, kind: &str) -> BotCapabilityResult<String> {
    let maximum = if kind == "bot" { BOT_CAPABILITY_LIMITS.bot_id_chars } else { BOT_CAPABILITY_LIMITS.chat_id_chars };
    let Some(text) = well_formed_js_string(value).filter(|text| is_path_safe_bot_capability_id(text, maximum)) else {
        return invalid(&format!("Invalid Bot {kind} identity."));
    };
    Ok(text.to_owned())
}

/// `assertBotRevision`.
pub fn assert_bot_revision(value: Option<&Value>, label: &str) -> BotCapabilityResult<String> {
    let Some(text) = value
        .and_then(well_formed_js_string)
        .filter(|text| is_path_safe_bot_capability_id(text, BOT_CAPABILITY_LIMITS.revision_chars))
    else {
        return invalid(&format!("Invalid Bot {label}."));
    };
    Ok(text.to_owned())
}

fn parse_unique_opaque_ids(value: Option<&Value>, maximum: usize, label: &str) -> BotCapabilityResult<Vec<String>> {
    let Some(items) = value.and_then(Value::as_array) else {
        return invalid(&format!("Invalid Bot {label}."));
    };
    if items.len() > maximum {
        return invalid(&format!("Invalid Bot {label}."));
    }
    let mut result = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for entry in items {
        let Some(text) = well_formed_js_string(entry) else {
            return invalid(&format!("Invalid Bot {label}."));
        };
        if !is_path_safe_bot_capability_id(text, BOT_CAPABILITY_LIMITS.opaque_id_chars) {
            return invalid(&format!("Invalid Bot {label}."));
        }
        if !seen.insert(text.to_owned()) {
            return invalid(&format!("Invalid Bot {label}."));
        }
        result.push(text.to_owned());
    }
    Ok(result)
}

/// `parseBotCustomSelection`: strict parser, unknown fields rejected.
pub fn parse_bot_custom_selection(value: &Value) -> BotCapabilityResult<BotCustomSelection> {
    let Some(map) = value.as_object() else {
        return invalid("Invalid Bot Custom access selection.");
    };
    let required =
        ["providerId", "modelId", "fileScopeIds", "shellEnabled", "connectionIds", "skillIds", "otherCapabilityIds"];
    if !has_exact_keys(map, &required, &[]) || map.len() != 7 {
        return invalid("Invalid Bot Custom access selection.");
    }
    let provider_id = map.get("providerId").and_then(well_formed_js_string);
    let model_id = map.get("modelId").and_then(well_formed_js_string);
    let shell_enabled = map.get("shellEnabled").and_then(Value::as_bool);
    let (Some(provider_id), Some(model_id), Some(shell_enabled)) = (provider_id, model_id, shell_enabled) else {
        return invalid("Invalid Bot Custom access selection.");
    };
    if !is_bounded_bot_text_str(provider_id, BOT_CAPABILITY_LIMITS.provider_id_chars, false)
        || !is_bounded_bot_text_str(model_id, BOT_CAPABILITY_LIMITS.model_id_chars, false)
    {
        return invalid("Invalid Bot Custom access selection.");
    }
    Ok(BotCustomSelection {
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
        file_scope_ids: parse_unique_opaque_ids(
            map.get("fileScopeIds"),
            BOT_CAPABILITY_LIMITS.file_scopes,
            "Custom file scopes",
        )?,
        shell_enabled,
        connection_ids: parse_unique_opaque_ids(
            map.get("connectionIds"),
            BOT_CAPABILITY_LIMITS.connections,
            "Custom connections",
        )?,
        skill_ids: parse_unique_opaque_ids(map.get("skillIds"), BOT_CAPABILITY_LIMITS.skills, "Custom skills")?,
        other_capability_ids: parse_unique_opaque_ids(
            map.get("otherCapabilityIds"),
            BOT_CAPABILITY_LIMITS.other_capabilities,
            "Custom capabilities",
        )?,
    })
}

fn valid_model_selection(map: &Object) -> bool {
    has_exact_keys(map, &["providerId", "modelId"], &[])
        && map.len() == 2
        && map
            .get("providerId")
            .and_then(well_formed_js_string)
            .is_some_and(|v| is_bounded_bot_text_str(v, BOT_CAPABILITY_LIMITS.provider_id_chars, false))
        && map
            .get("modelId")
            .and_then(well_formed_js_string)
            .is_some_and(|v| is_bounded_bot_text_str(v, BOT_CAPABILITY_LIMITS.model_id_chars, false))
}

fn valid_optional_model_selection(map: &Object, key: &str) -> bool {
    if !map.contains_key(key) {
        return true;
    }
    let value = map.get(key);
    value.is_none_or(|v| v.is_null() || v.as_object().is_some_and(valid_model_selection))
}

fn parse_nullable_model_selection(value: &Value) -> BotCapabilityResult<BotModelSelection> {
    if let Some(map) = value.as_object().filter(|map| valid_model_selection(map)) {
        let provider_id = map.get("providerId").and_then(well_formed_js_string).unwrap_or_default().to_owned();
        let model_id = map.get("modelId").and_then(well_formed_js_string).unwrap_or_default().to_owned();
        return Ok(BotModelSelection { provider_id, model_id });
    }
    invalid("Invalid Bot companion vision model.")
}

fn parse_optional_vision_model(map: &Object) -> BotCapabilityResult<Option<Option<BotModelSelection>>> {
    if !map.contains_key("visionModel") {
        return Ok(None);
    }
    let value = map.get("visionModel").cloned().unwrap_or(Value::Null);
    if value.is_null() {
        return Ok(Some(None));
    }
    Ok(Some(Some(parse_nullable_model_selection(&value)?)))
}

/// `parseBotAccessUpdate`.
pub fn parse_bot_access_update(value: &Value) -> BotCapabilityResult<BotAccessUpdate> {
    let Some(map) = value.as_object() else {
        return invalid("Invalid Bot access update.");
    };
    if map.get("accessMode").and_then(Value::as_str) == Some("full") {
        let allowed = [
            "accessMode",
            "catalogRevision",
            "confirmedForeground",
            "providerId",
            "modelId",
            "webSearchEnabled",
            "visionModel",
        ];
        let has_provider_id = map.contains_key("providerId");
        let has_model_id = map.contains_key("modelId");
        let bad = !has_exact_keys(map, &[], &allowed)
            || map.get("confirmedForeground").and_then(Value::as_bool) != Some(true)
            || has_provider_id != has_model_id
            || (has_provider_id
                && (!map
                    .get("providerId")
                    .and_then(well_formed_js_string)
                    .is_some_and(|v| is_bounded_bot_text_str(v, BOT_CAPABILITY_LIMITS.provider_id_chars, false))
                    || !map
                        .get("modelId")
                        .and_then(well_formed_js_string)
                        .is_some_and(|v| is_bounded_bot_text_str(v, BOT_CAPABILITY_LIMITS.model_id_chars, false))))
            || map.get("webSearchEnabled").is_some_and(|v| v.as_bool().is_none())
            || !valid_optional_model_selection(map, "visionModel");
        if bad {
            return invalid("Full Access requires foreground confirmation.");
        }
        return Ok(BotAccessUpdate::Full {
            catalog_revision: assert_bot_revision(map.get("catalogRevision"), "catalog revision")?,
            confirmed_foreground: true,
            provider_id: map.get("providerId").and_then(well_formed_js_string).map(str::to_owned),
            model_id: map.get("modelId").and_then(well_formed_js_string).map(str::to_owned),
            web_search_enabled: map.get("webSearchEnabled").and_then(Value::as_bool),
            vision_model: parse_optional_vision_model(map)?,
        });
    }
    if map.get("accessMode").and_then(Value::as_str) != Some("custom")
        || !has_exact_keys(map, &[], &["accessMode", "catalogRevision", "custom", "visionModel"])
        || !valid_optional_model_selection(map, "visionModel")
    {
        return invalid("Invalid Bot access update.");
    }
    Ok(BotAccessUpdate::Custom {
        catalog_revision: assert_bot_revision(map.get("catalogRevision"), "catalog revision")?,
        custom: parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))?,
        vision_model: parse_optional_vision_model(map)?,
    })
}

/// `parseBotChatAccessUpdate`.
pub fn parse_bot_chat_access_update(value: &Value) -> BotCapabilityResult<BotChatAccessUpdate> {
    let Some(map) = value.as_object() else {
        return invalid("Invalid Bot chat access update.");
    };
    if map.get("mode").and_then(Value::as_str) == Some("inherit") {
        if !has_exact_keys(map, &[], &["mode", "catalogRevision", "expectedBotPolicyRevision"]) || map.len() != 3 {
            return invalid("Invalid inherited Bot chat access update.");
        }
        return Ok(BotChatAccessUpdate::Inherit {
            catalog_revision: assert_bot_revision(map.get("catalogRevision"), "catalog revision")?,
            expected_bot_policy_revision: assert_bot_revision(
                map.get("expectedBotPolicyRevision"),
                "expected policy revision",
            )?,
        });
    }
    if map.get("mode").and_then(Value::as_str) != Some("custom")
        || !has_exact_keys(map, &[], &["mode", "catalogRevision", "expectedBotPolicyRevision", "custom"])
        || map.len() != 4
    {
        return invalid("Invalid Custom Bot chat access update.");
    }
    Ok(BotChatAccessUpdate::Custom {
        catalog_revision: assert_bot_revision(map.get("catalogRevision"), "catalog revision")?,
        expected_bot_policy_revision: assert_bot_revision(
            map.get("expectedBotPolicyRevision"),
            "expected policy revision",
        )?,
        custom: parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))?,
    })
}

/// `parseBotNoticeAcknowledgement`.
pub fn parse_bot_notice_acknowledgement(value: &Value) -> BotCapabilityResult<BotNoticeAcknowledgement> {
    let Some(map) = value.as_object() else {
        return invalid("Invalid Bot access notice acknowledgement.");
    };
    let decision = map.get("decision").and_then(well_formed_js_string).and_then(BotNoticeDecision::parse);
    let valid = has_exact_keys(map, &[], &["version", "decision", "confirmedForeground"])
        && map.len() == 3
        && map.get("version").and_then(Value::as_str) == Some(BOT_FULL_ACCESS_NOTICE_VERSION)
        && decision.is_some()
        && map.get("confirmedForeground").and_then(Value::as_bool) == Some(true);
    let Some(decision) = decision.filter(|_| valid) else {
        return invalid("Invalid Bot access notice acknowledgement.");
    };
    Ok(BotNoticeAcknowledgement { decision, confirmed_foreground: true })
}

/// `cloneBotCustomSelection`.
pub fn clone_bot_custom_selection(selection: &BotCustomSelection) -> BotCustomSelection {
    selection.clone()
}

/// `botFileScopeSelectionGuidance`.
pub fn bot_file_scope_selection_guidance(platform: Option<&str>) -> String {
    let platform = match platform {
        Some(platform) => Some(platform),
        None => runtime_computer_platform(),
    };
    format!(
        "Choose {}, Bot folder, approved locations with the Bot folder, or Files Off.",
        bot_full_computer_label(platform)
    )
}

/// `botFileScopeSelectionIsCoherent`: true when the selected scopes match the binder's rules.
pub fn bot_file_scope_selection_is_coherent(file_scope_ids: &[String], file_scopes: &[BotFileScopeOption]) -> bool {
    let mut kinds = Vec::with_capacity(file_scope_ids.len());
    for id in file_scope_ids {
        let Some(scope) = file_scopes.iter().find(|scope| &scope.id == id) else {
            return false;
        };
        kinds.push(scope.kind);
    }
    let full_mac = kinds.iter().filter(|kind| **kind == BotFileScopeKind::FullMac).count();
    let bot_home = kinds.iter().filter(|kind| **kind == BotFileScopeKind::BotHome).count();
    let approved = kinds.iter().filter(|kind| **kind == BotFileScopeKind::ApprovedLocation).count();
    if full_mac > 0 {
        return full_mac == 1 && kinds.len() == 1;
    }
    if approved > 0 {
        return bot_home == 1;
    }
    bot_home <= 1
}

/// `nextBotFileScopeIds`: apply one toggle while preserving binder-coherent grants.
pub fn next_bot_file_scope_ids(
    file_scope_ids: &[String],
    file_scopes: &[BotFileScopeOption],
    id: &str,
    enabled: bool,
) -> Vec<String> {
    let Some(option) = file_scopes.iter().find(|scope| scope.id == id) else {
        return file_scope_ids.to_vec();
    };
    let mut selected: Vec<String> = file_scope_ids.to_vec();
    let remove_kind = |selected: &mut Vec<String>, kind: BotFileScopeKind| {
        for scope in file_scopes {
            if scope.kind == kind {
                selected.retain(|entry| entry != &scope.id);
            }
        }
    };
    if !enabled {
        selected.retain(|entry| entry != id);
        if option.kind == BotFileScopeKind::BotHome {
            remove_kind(&mut selected, BotFileScopeKind::ApprovedLocation);
        }
        return selected;
    }
    if option.kind == BotFileScopeKind::FullMac {
        return vec![id.to_owned()];
    }
    remove_kind(&mut selected, BotFileScopeKind::FullMac);
    if !selected.iter().any(|entry| entry == id) {
        selected.push(id.to_owned());
    }
    if option.kind == BotFileScopeKind::ApprovedLocation
        && let Some(bot_home) = file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome)
        && !selected.iter().any(|entry| entry == &bot_home.id)
    {
        selected.push(bot_home.id.clone());
    }
    selected
}

fn subset(values: &[String], allowed: &[String]) -> bool {
    values.iter().all(|value| allowed.contains(value))
}

/// `botCustomSelectionIsSubset`.
pub fn bot_custom_selection_is_subset(
    candidate: &BotCustomSelection,
    ceiling: &BotCustomSelection,
    file_scopes: Option<&[BotFileScopeOption]>,
) -> bool {
    let raw_file_subset = subset(&candidate.file_scope_ids, &ceiling.file_scope_ids);
    let ceiling_has_full_mac = file_scopes.is_some_and(|scopes| {
        scopes.iter().any(|scope| scope.kind == BotFileScopeKind::FullMac && ceiling.file_scope_ids.contains(&scope.id))
    });
    candidate.provider_id == ceiling.provider_id
        && candidate.model_id == ceiling.model_id
        && (!candidate.shell_enabled || ceiling.shell_enabled)
        && (raw_file_subset || ceiling_has_full_mac)
        && subset(&candidate.connection_ids, &ceiling.connection_ids)
        && subset(&candidate.skill_ids, &ceiling.skill_ids)
        && subset(&candidate.other_capability_ids, &ceiling.other_capability_ids)
}

/// `botCustomSelectionsEqual`.
pub fn bot_custom_selections_equal(left: &BotCustomSelection, right: &BotCustomSelection) -> bool {
    bot_custom_selection_is_subset(left, right, None) && bot_custom_selection_is_subset(right, left, None)
}

/// `botCustomSelectionNarrows`.
pub fn bot_custom_selection_narrows(previous: &BotCustomSelection, next: &BotCustomSelection) -> bool {
    !bot_custom_selection_is_subset(previous, next, None)
}

/// `intersectBotCustomSelections`: keep only grants allowed by both selections.
pub fn intersect_bot_custom_selections(
    chat: &BotCustomSelection,
    bot: &BotCustomSelection,
    file_scopes: Option<&[BotFileScopeOption]>,
) -> BotCustomSelection {
    let intersection = |left: &[String], right: &[String]| -> Vec<String> {
        left.iter().filter(|value| right.contains(value)).cloned().collect()
    };
    let includes_full_mac = |selection: &BotCustomSelection| -> bool {
        file_scopes.is_some_and(|scopes| {
            scopes
                .iter()
                .any(|scope| scope.kind == BotFileScopeKind::FullMac && selection.file_scope_ids.contains(&scope.id))
        })
    };
    let file_scope_ids = if includes_full_mac(bot) {
        chat.file_scope_ids.clone()
    } else if includes_full_mac(chat) {
        bot.file_scope_ids.clone()
    } else {
        intersection(&chat.file_scope_ids, &bot.file_scope_ids)
    };
    BotCustomSelection {
        provider_id: bot.provider_id.clone(),
        model_id: bot.model_id.clone(),
        file_scope_ids,
        shell_enabled: chat.shell_enabled && bot.shell_enabled,
        connection_ids: intersection(&chat.connection_ids, &bot.connection_ids),
        skill_ids: intersection(&chat.skill_ids, &bot.skill_ids),
        other_capability_ids: intersection(&chat.other_capability_ids, &bot.other_capability_ids),
    }
}

/// Options for [`validate_selection_against_catalog`].
#[derive(Debug, Clone, Default)]
pub struct SelectionValidationOptions {
    /// Require options to be available (default true).
    pub require_available: Option<bool>,
    /// Saved skill grants retained while the catalog's skills gate is closed.
    pub retained_skill_ids: Option<Vec<String>>,
}

/// `validateSelectionAgainstCatalog`.
pub fn validate_selection_against_catalog(
    selection: &BotCustomSelection,
    catalog: &BotCapabilityCatalog,
    options: &SelectionValidationOptions,
) -> BotCapabilityResult<()> {
    let require_available = options.require_available.unwrap_or(true);
    let require_options =
        |ids: &[String], choices: &dyn Fn(&str) -> Option<bool>, label: &str| -> BotCapabilityResult<()> {
            for id in ids {
                let unavailable = match choices(id) {
                    Some(available) => require_available && !available,
                    None => true,
                };
                if unavailable {
                    return invalid(&format!("Bot Custom access contains an unavailable {label}."));
                }
            }
            Ok(())
        };
    let provider = catalog.providers.iter().find(|provider| provider.id == selection.provider_id);
    let model = provider.and_then(|provider| provider.models.iter().find(|model| model.id == selection.model_id));
    if provider.is_none()
        || model.is_none()
        || (require_available
            && (!provider.is_some_and(|provider| provider.available) || !model.is_some_and(|model| model.available)))
    {
        return invalid("Bot Custom access contains an unavailable AI connection.");
    }
    if require_available && selection.shell_enabled && !catalog.shell_available {
        return invalid("Bot Custom access enables unavailable shell access.");
    }
    require_options(
        &selection.file_scope_ids,
        &|id| catalog.file_scopes.iter().find(|option| option.id == id).map(|option| option.available),
        "file scope",
    )?;
    require_options(
        &selection.connection_ids,
        &|id| catalog.connections.iter().find(|option| option.id == id).map(|option| option.available),
        "connection",
    )?;
    let retained = options.retained_skill_ids.as_deref().unwrap_or(&[]);
    let skills_to_validate: Vec<String> = if catalog.skills_enabled == Some(false) {
        selection.skill_ids.iter().filter(|id| !retained.contains(id)).cloned().collect()
    } else {
        selection.skill_ids.clone()
    };
    if catalog.skills_enabled == Some(false) && !skills_to_validate.is_empty() {
        return invalid("Skills are disabled. Only saved skill grants may be retained.");
    }
    require_options(
        &skills_to_validate,
        &|id| catalog.skills.iter().find(|option| option.id == id).map(|option| option.available),
        "skill",
    )?;
    require_options(
        &selection.other_capability_ids,
        &|id| catalog.other_capabilities.iter().find(|option| option.id == id).map(|option| option.available),
        "capability",
    )?;
    Ok(())
}

/// `validateVisionSelectionAgainstCatalog`.
pub fn validate_vision_selection_against_catalog(
    selection: Option<&BotModelSelection>,
    catalog: &BotCapabilityCatalog,
) -> BotCapabilityResult<()> {
    let Some(selection) = selection else { return Ok(()) };
    let provider = catalog.providers.iter().find(|provider| provider.id == selection.provider_id);
    let model = provider.and_then(|provider| provider.models.iter().find(|model| model.id == selection.model_id));
    let valid = provider.is_some_and(|provider| provider.available)
        && model.is_some_and(|model| model.available && model.supports_images == Some(true));
    if !valid {
        return invalid("Choose an available image-capable model for image understanding.");
    }
    Ok(())
}
