//! `main/services/skill-registry-core.ts`: candidates, one deterministic collision winner, opaque
//! invocation leases, and the exact renderer catalog projection.
//!
//! The registry never lets a lower-priority skill shadow a higher one: configured beats workspace,
//! workspace beats global, and the stable id breaks same-source ties. Duplicate stable ids fail
//! closed instead of aliasing. The renderer only ever sees [`SkillCatalogEntry`]; instructions,
//! paths and internal tool keys cannot cross the projection.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use aiden_json::{JsString, Object, Value};
use aiden_shared::skill_provenance::{
    SAFE_NAME_CHARACTERS as SHARED_SAFE_NAME_CHARACTERS, SKILL_SOURCES, SkillInvocationError, SkillInvocationErrorCode,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{KeyInit as _, Mac as _};
use icu_normalizer::ComposingNormalizerBorrowed;

/// `SLASH_LIMITS.catalogEntries`.
pub const CATALOG_ENTRIES: usize = 500;
/// `SLASH_LIMITS.safeNameCharacters`.
pub const SAFE_NAME_CHARACTERS: usize = SHARED_SAFE_NAME_CHARACTERS;
/// `SLASH_LIMITS.safeDescriptionCharacters`.
pub const SAFE_DESCRIPTION_CHARACTERS: usize = 240;
/// `SLASH_LIMITS.unavailableReasonCharacters`.
pub const UNAVAILABLE_REASON_CHARACTERS: usize = 160;
/// `SLASH_LIMITS.invocationIdCharacters` (`sk1_` plus 43 base64url characters).
pub const INVOCATION_ID_CHARACTERS: usize = 47;
/// `SLASH_LIMITS.instructionBytes`.
pub const INSTRUCTION_BYTES: usize = 256 * 1024;
/// `SLASH_LIMITS.formattedInvocationBytes`.
pub const FORMATTED_INVOCATION_BYTES: usize = 1024 * 1024;

/// The one model-facing tool that loads any available skill by name (`SKILL_TOOL_NAME`).
pub const SKILL_TOOL_NAME: &str = "skill";

/// `SkillSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SkillSource {
    /// A bundled, owned skill (`"builtin"`).
    Builtin,
    /// A skill saved in Skills settings (`"configured"`).
    Configured,
    /// A skill discovered in the workspace (`"workspace"`).
    Workspace,
    /// A skill discovered in a global root (`"global"`).
    Global,
}

impl SkillSource {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Configured => "configured",
            Self::Workspace => "workspace",
            Self::Global => "global",
        }
    }

    /// `SOURCE_PRECEDENCE`.
    fn precedence(self) -> i32 {
        match self {
            Self::Builtin => -1,
            Self::Configured => 0,
            Self::Workspace => 1,
            Self::Global => 2,
        }
    }

    /// Parse a wire source.
    pub fn parse(value: &str) -> Option<Self> {
        SKILL_SOURCES
            .into_iter()
            .zip([Self::Builtin, Self::Configured, Self::Workspace, Self::Global])
            .find_map(|(name, source)| (name == value).then_some(source))
    }
}

/// A configured `Skill` (`main/services/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredSkill {
    /// Skill id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Instructions.
    pub instructions: String,
    /// Whether the skill is switched on in Skills settings.
    pub enabled: bool,
}

/// A discovered `DiscoveredSkill` (`main/services/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkill {
    /// Stable id (`source:priority:[namespace:]path`).
    pub id: String,
    /// Authored or folder-derived name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Markdown body used as instructions.
    pub instructions: String,
    /// Whether the model may load it (`disable-model-invocation`).
    pub model_invocable: Option<bool>,
    /// Whether the person may run it by name (`user-invocable`).
    pub user_invocable: Option<bool>,
    /// Which root produced it.
    pub source: SkillSource,
    /// `SKILL.md` path.
    pub path: String,
}

/// `SkillRegistryCandidate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRegistryCandidate {
    /// `modelInvocable` (`None` means the default `true`).
    pub model_invocable: Option<bool>,
    /// `userInvocable` (`None` means the default `true`).
    pub user_invocable: Option<bool>,
    /// Internal identity (`configured:<id>`, discovered id).
    pub stable_id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Instructions.
    pub instructions: String,
    /// Which registry source it came from.
    pub source: SkillSource,
    /// Enabled in settings.
    pub enabled: bool,
    /// Discovered file path.
    pub path: Option<String>,
    /// A reason the skill is unavailable in this workspace.
    pub blocked_reason: Option<String>,
}

impl SkillRegistryCandidate {
    /// A candidate with the defaults every source shares.
    pub fn new(
        stable_id: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
        instructions: impl Into<String>,
        source: SkillSource,
        enabled: bool,
    ) -> Self {
        Self {
            model_invocable: None,
            user_invocable: None,
            stable_id: stable_id.into(),
            name: name.into(),
            description: description.into(),
            instructions: instructions.into(),
            source,
            enabled,
            path: None,
            blocked_reason: None,
        }
    }
}

/// `configuredSkillCandidate`.
pub fn configured_skill_candidate(skill: &ConfiguredSkill) -> SkillRegistryCandidate {
    SkillRegistryCandidate::new(
        format!("configured:{}", skill.id),
        skill.name.clone(),
        skill.description.clone(),
        skill.instructions.clone(),
        SkillSource::Configured,
        skill.enabled,
    )
}

/// `discoveredSkillCandidate`.
pub fn discovered_skill_candidate(
    skill: &DiscoveredSkill,
    permission: Option<WorkspacePermission>,
) -> SkillRegistryCandidate {
    let mut candidate = SkillRegistryCandidate::new(
        skill.id.clone(),
        skill.name.clone(),
        skill.description.clone(),
        skill.instructions.clone(),
        skill.source,
        true,
    );
    candidate.model_invocable = Some(skill.model_invocable.unwrap_or(true));
    candidate.user_invocable = Some(skill.user_invocable.unwrap_or(true));
    candidate.path = Some(skill.path.clone());
    if skill.source == SkillSource::Workspace && permission == Some(WorkspacePermission::None) {
        candidate.blocked_reason = Some("Workspace skills require workspace access.".to_owned());
    }
    candidate
}

/// The workspace permission values relevant to skills (`Workspace["permission"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePermission {
    /// `"full"`.
    Full,
    /// `"ask"`.
    Ask,
    /// `"none"`.
    None,
}

impl WorkspacePermission {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Ask => "ask",
            Self::None => "none",
        }
    }

    /// Parse a wire value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full" => Some(Self::Full),
            "ask" => Some(Self::Ask),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// `ResolvedSkillCandidate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSkillCandidate {
    /// The (normalized) candidate.
    pub candidate: SkillRegistryCandidate,
    /// Whether the skill won its collisions.
    pub available: bool,
    /// Why it is unavailable.
    pub unavailable_reason: Option<String>,
    /// Switched off for this workspace: hidden from the model, still runnable by name.
    pub workspace_off: bool,
}

impl ResolvedSkillCandidate {
    /// The resolved display name.
    pub fn name(&self) -> &str {
        &self.candidate.name
    }
}

/// `SkillCatalogProjectionContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogProjectionContext {
    /// Workspace id.
    pub workspace_id: String,
    /// Registry revision (`rf_<fingerprint>`).
    pub registry_revision: String,
    /// At least 32 bytes of app-local invocation key material.
    pub invocation_key: Vec<u8>,
}

/// One skill in the collision set (`skillCollisionKeys`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SkillCollision {
    /// The visible display name.
    Name(String),
    /// The internal model-facing tool key.
    Tool(String),
}

fn compare_stable(left: &str, right: &str) -> Ordering {
    // JS `<` compares UTF-16 code units, not UTF-8 bytes or code points.
    let (left, right) = (JsString::from(left), JsString::from(right));
    left.to_utf16().cmp(&right.to_utf16())
}

/// `canonicalSkillIdentity`: NFKC, case-folded, display-safe.
pub fn canonical_skill_identity(value: &str) -> Result<String, SkillInvocationError> {
    Ok(normalize_safe_skill_text(Some(value), "skill name", SAFE_NAME_CHARACTERS, false)?.to_lowercase())
}

/// `normalizeSafeSkillText` (re-exported so the registry and tools share one definition).
pub fn normalize_safe_skill_text(
    value: Option<&str>,
    label: &str,
    maximum: usize,
    allow_empty: bool,
) -> Result<String, SkillInvocationError> {
    aiden_shared::skill_provenance::normalize_safe_skill_text(value, label, maximum, allow_empty)
}

fn tool_slug(value: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value).to_lowercase();
    let mut out = String::new();
    let mut pending = false;
    for c in normalized.chars() {
        if c.is_ascii_alphanumeric() {
            if pending && !out.is_empty() {
                out.push('_');
            }
            pending = false;
            out.push(c);
        } else {
            pending = true;
        }
    }
    out.chars().take(40).collect()
}

fn sha256_hex_prefix(value: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(value.as_bytes());
    digest.iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

/// `skillToolKey`: the internal per-skill identity used by Bot grants and collision checks.
pub fn skill_tool_key(candidate: &SkillRegistryCandidate) -> String {
    let slug = tool_slug(&candidate.name);
    let fallback = sha256_hex_prefix(&candidate.stable_id);
    if slug.is_empty() { format!("skill_unnamed_{fallback}") } else { format!("skill_{slug}") }
}

/// `skillCollisionKeys`: the model-facing tool namespace and the visible-name identity.
pub fn skill_collision_keys(candidate: &SkillRegistryCandidate) -> Result<Vec<SkillCollision>, SkillInvocationError> {
    Ok(vec![
        SkillCollision::Name(canonical_skill_identity(&candidate.name)?),
        SkillCollision::Tool(skill_tool_key(candidate)),
    ])
}

fn instruction_bytes(candidate: &SkillRegistryCandidate) -> usize {
    candidate.instructions.len()
}

/// `resolveSkillCandidates`: one deterministic winner across display-name and tool-key collisions.
pub fn resolve_skill_candidates(candidates: &[SkillRegistryCandidate]) -> Vec<ResolvedSkillCandidate> {
    let mut ordered: Vec<SkillRegistryCandidate> = candidates.to_vec();
    ordered.sort_by(|left, right| {
        left.source
            .precedence()
            .cmp(&right.source.precedence())
            .then_with(|| compare_stable(&left.stable_id, &right.stable_id))
            .then_with(|| compare_stable(&left.name, &right.name))
            .then_with(|| compare_stable(&left.description, &right.description))
    });

    let mut stable_id_counts: HashMap<String, usize> = HashMap::new();
    for candidate in &ordered {
        *stable_id_counts.entry(candidate.stable_id.clone()).or_default() += 1;
    }

    let mut claims: HashMap<SkillCollision, (SkillSource, String)> = HashMap::new();
    let mut resolved: Vec<ResolvedSkillCandidate> = Vec::with_capacity(ordered.len());
    for candidate in ordered {
        let normalized = (|| -> Result<SkillRegistryCandidate, SkillInvocationError> {
            Ok(SkillRegistryCandidate {
                name: normalize_safe_skill_text(Some(&candidate.name), "skill name", SAFE_NAME_CHARACTERS, false)?,
                description: normalize_safe_skill_text(
                    Some(&candidate.description),
                    "skill description",
                    SAFE_DESCRIPTION_CHARACTERS,
                    true,
                )?,
                ..candidate.clone()
            })
        })();
        let Ok(normalized) = normalized else {
            let mut outcome = candidate;
            outcome.name = "Invalid skill".to_owned();
            outcome.description = String::new();
            resolved.push(ResolvedSkillCandidate {
                candidate: outcome,
                available: false,
                unavailable_reason: Some("Skill metadata contains unsafe characters or exceeds its limit.".to_owned()),
                workspace_off: false,
            });
            continue;
        };
        if stable_id_counts.get(&candidate.stable_id).copied().unwrap_or(0) > 1 {
            resolved.push(unavailable(normalized, "Duplicate internal skill identity."));
            continue;
        }
        if let Some(reason) = candidate.blocked_reason.clone() {
            resolved.push(unavailable(normalized, reason));
            continue;
        }
        if !candidate.enabled {
            resolved.push(unavailable(normalized, "Disabled in Skills settings."));
            continue;
        }
        if instruction_bytes(&candidate) > INSTRUCTION_BYTES {
            resolved.push(unavailable(normalized, "Skill instructions exceed Aiden’s safety limit."));
            continue;
        }
        let Ok(keys) = skill_collision_keys(&normalized) else {
            resolved.push(unavailable(normalized, "Skill metadata contains unsafe characters."));
            continue;
        };
        let winner = keys.iter().find_map(|key| claims.get(key).cloned());
        if let Some((source, name)) = winner {
            resolved.push(unavailable(normalized, format!("Shadowed by {} skill “{name}”.", source.as_str())));
            continue;
        }
        for key in keys {
            claims.insert(key, (normalized.source, normalized.name.clone()));
        }
        resolved.push(ResolvedSkillCandidate {
            candidate: normalized,
            available: true,
            unavailable_reason: None,
            workspace_off: false,
        });
    }
    resolved
}

fn unavailable(candidate: SkillRegistryCandidate, reason: impl Into<String>) -> ResolvedSkillCandidate {
    ResolvedSkillCandidate {
        candidate,
        available: false,
        unavailable_reason: Some(reason.into()),
        workspace_off: false,
    }
}

/// `mintSkillInvocationId`: HMAC-SHA256 over `workspace`, revision, source, stable id and name.
pub fn mint_skill_invocation_id(
    context: &SkillCatalogProjectionContext,
    candidate: &SkillRegistryCandidate,
) -> Result<String, SkillInvocationError> {
    if context.invocation_key.len() < 32 || context.workspace_id.is_empty() || context.registry_revision.is_empty() {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "Invalid skill registry identity context.",
        ));
    }
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&context.invocation_key).map_err(|_| {
        SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "Invalid skill registry identity context.",
        )
    })?;
    mac.update(b"aiden-skill-invocation-v1\0");
    mac.update(context.workspace_id.as_bytes());
    mac.update(b"\0");
    mac.update(context.registry_revision.as_bytes());
    mac.update(b"\0");
    mac.update(candidate.source.as_str().as_bytes());
    mac.update(b"\0");
    mac.update(candidate.stable_id.as_bytes());
    mac.update(b"\0");
    mac.update(canonical_skill_identity(&candidate.name)?.as_bytes());
    Ok(format!("sk1_{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
}

/// `SkillCatalogEntry`: the only skill shape the renderer ever receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogEntry {
    /// Opaque invocation id.
    pub invocation_id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Source.
    pub source: SkillSource,
    /// Whether the skill can run here.
    pub available: bool,
    /// Why it cannot run.
    pub unavailable_reason: Option<String>,
}

impl SkillCatalogEntry {
    /// The exact JSON object the mutual parser accepts (no extra fields).
    pub fn to_json(&self) -> Value {
        let mut object = Object::new();
        object.insert("invocationId", Value::from(self.invocation_id.as_str()));
        object.insert("name", Value::from(self.name.as_str()));
        object.insert("description", Value::from(self.description.as_str()));
        object.insert("source", Value::from(self.source.as_str()));
        object.insert("available", Value::Bool(self.available));
        if let Some(reason) = &self.unavailable_reason {
            object.insert("unavailableReason", Value::from(reason.as_str()));
        }
        Value::Object(object)
    }

    /// Parse the exact JSON object (`parseSkillCatalogEntry`).
    pub fn parse(value: &Value) -> Result<Self, SkillInvocationError> {
        let invalid =
            |message: &str| SkillInvocationError::new(SkillInvocationErrorCode::InvalidReference, message.to_owned());
        let Some(record) = value.as_object() else {
            return Err(invalid("Invalid skill catalog entry."));
        };
        let Some(source) = record.get("source").and_then(Value::as_str).and_then(SkillSource::parse) else {
            return Err(invalid("Invalid skill catalog entry."));
        };
        let Some(available) = record.get("available").and_then(Value::as_bool) else {
            return Err(invalid("Invalid skill catalog entry."));
        };
        let mut expected = vec!["available", "description", "invocationId", "name", "source"];
        if record.contains_key("unavailableReason") {
            expected.push("unavailableReason");
        }
        let exact = expected.iter().all(|key| record.contains_key(key))
            && record.keys().all(|key| expected.contains(&key.as_str()));
        if !exact {
            return Err(invalid("Invalid skill catalog fields."));
        }
        let Some(invocation_id) = record.get("invocationId").and_then(Value::as_str) else {
            return Err(invalid("Invalid skill catalog fields."));
        };
        if !is_opaque_skill_invocation_id(invocation_id) {
            return Err(invalid("Invalid skill catalog fields."));
        }
        let unavailable_reason = record.get("unavailableReason");
        if available && unavailable_reason.is_some() {
            return Err(invalid("Available skills cannot have an unavailable reason."));
        }
        if !available && unavailable_reason.is_none() {
            return Err(invalid("Unavailable skills require a reason."));
        }
        Ok(Self {
            invocation_id: invocation_id.to_owned(),
            name: normalize_safe_skill_text(
                record.get("name").and_then(Value::as_str),
                "skill name",
                SAFE_NAME_CHARACTERS,
                false,
            )?,
            description: normalize_safe_skill_text(
                record.get("description").and_then(Value::as_str),
                "skill description",
                SAFE_DESCRIPTION_CHARACTERS,
                true,
            )?,
            source,
            available,
            unavailable_reason: match unavailable_reason {
                None => None,
                Some(value) => Some(normalize_safe_skill_text(
                    value.as_str(),
                    "skill unavailable reason",
                    UNAVAILABLE_REASON_CHARACTERS,
                    false,
                )?),
            },
        })
    }
}

/// `isOpaqueSkillInvocationId`.
pub fn is_opaque_skill_invocation_id(value: &str) -> bool {
    value.len() == INVOCATION_ID_CHARACTERS
        && value.starts_with("sk1_")
        && value.bytes().skip(4).all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// `parseSkillCatalog`: exact entries, at most [`CATALOG_ENTRIES`], unique invocation ids.
pub fn parse_skill_catalog(value: &[Value]) -> Result<Vec<SkillCatalogEntry>, SkillInvocationError> {
    let invalid =
        |message: &str| SkillInvocationError::new(SkillInvocationErrorCode::InvalidReference, message.to_owned());
    if value.len() > CATALOG_ENTRIES {
        return Err(invalid("Invalid skill catalog."));
    }
    let entries: Vec<SkillCatalogEntry> = value.iter().map(SkillCatalogEntry::parse).collect::<Result<_, _>>()?;
    let unique: HashSet<&str> = entries.iter().map(|entry| entry.invocation_id.as_str()).collect();
    if unique.len() != entries.len() {
        return Err(invalid("Duplicate skill invocation ID."));
    }
    Ok(entries)
}

/// `projectSkillCatalogEntry`: name and description re-normalized, reason bounded on failure.
pub fn project_skill_catalog_entry(
    candidate: &ResolvedSkillCandidate,
    context: &SkillCatalogProjectionContext,
) -> Result<SkillCatalogEntry, SkillInvocationError> {
    Ok(SkillCatalogEntry {
        invocation_id: mint_skill_invocation_id(context, &candidate.candidate)?,
        name: normalize_safe_skill_text(Some(&candidate.candidate.name), "skill name", SAFE_NAME_CHARACTERS, false)?,
        description: normalize_safe_skill_text(
            Some(&candidate.candidate.description),
            "skill description",
            SAFE_DESCRIPTION_CHARACTERS,
            true,
        )?,
        source: candidate.candidate.source,
        available: candidate.available,
        unavailable_reason: if candidate.available {
            None
        } else {
            Some(normalize_safe_skill_text(
                Some(candidate.unavailable_reason.as_deref().unwrap_or("Unavailable.")),
                "skill unavailable reason",
                UNAVAILABLE_REASON_CHARACTERS,
                false,
            )?)
        },
    })
}

/// `projectSkillCatalog`: skips user-only skills, caps the list, drops duplicates and unsafe rows.
pub fn project_skill_catalog(
    candidates: &[ResolvedSkillCandidate],
    context: &SkillCatalogProjectionContext,
) -> Vec<SkillCatalogEntry> {
    let mut projected: Vec<SkillCatalogEntry> = Vec::new();
    let mut invocation_ids: HashSet<String> = HashSet::new();
    for candidate in candidates {
        if candidate.candidate.user_invocable == Some(false) {
            continue;
        }
        if projected.len() == CATALOG_ENTRIES {
            break;
        }
        let Ok(entry) = project_skill_catalog_entry(candidate, context) else {
            continue;
        };
        if !invocation_ids.insert(entry.invocation_id.clone()) {
            continue;
        }
        projected.push(entry);
    }
    let values: Vec<Value> = projected.iter().map(SkillCatalogEntry::to_json).collect();
    parse_skill_catalog(&values).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_ids_are_exact() {
        assert!(is_opaque_skill_invocation_id(&format!("sk1_{}", "a".repeat(43))));
        assert!(!is_opaque_skill_invocation_id(&format!("sk1_{}", "a".repeat(42))));
        assert!(!is_opaque_skill_invocation_id(&format!("sk1_{}", "a".repeat(44))));
        assert!(!is_opaque_skill_invocation_id(&format!("sk2_{}", "a".repeat(43))));
    }
}
