//! `renderer/shared/slash-commands.ts`: the persisted skill provenance marker and
//! `SkillInvocationError`. The rest of the slash-command catalog ports with `aiden-slash`.

use std::sync::LazyLock;

use aiden_json::Value;
use aiden_json::guards::has_exact_keys;
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

/// `SKILL_SOURCES`.
pub const SKILL_SOURCES: [&str; 4] = ["builtin", "configured", "workspace", "global"];

/// `SLASH_LIMITS.safeNameCharacters`.
pub const SAFE_NAME_CHARACTERS: usize = 80;

/// `SkillInvocationErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkillInvocationErrorCode {
    /// `invalid_reference`.
    InvalidReference,
    /// `skill_unavailable`.
    SkillUnavailable,
    /// `skill_changed`.
    SkillChanged,
    /// `workspace_changed`.
    WorkspaceChanged,
    /// `instructions_too_large`.
    InstructionsTooLarge,
    /// `turn_unavailable`.
    TurnUnavailable,
}

impl SkillInvocationErrorCode {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidReference => "invalid_reference",
            Self::SkillUnavailable => "skill_unavailable",
            Self::SkillChanged => "skill_changed",
            Self::WorkspaceChanged => "workspace_changed",
            Self::InstructionsTooLarge => "instructions_too_large",
            Self::TurnUnavailable => "turn_unavailable",
        }
    }
}

/// `SkillInvocationError` (`name` is always `"SkillInvocationError"`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SkillInvocationError {
    /// Closed code.
    pub code: SkillInvocationErrorCode,
    /// Fixed message.
    pub message: String,
}

impl SkillInvocationError {
    /// A new error.
    pub fn new(code: SkillInvocationErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// `SkillProvenanceV1`: the safe historical marker of an invoked skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillProvenanceV1 {
    /// Normalized display name.
    pub name: String,
    /// One of [`SKILL_SOURCES`].
    pub source: &'static str,
}

static UNSAFE_DISPLAY_CHARACTER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}]").ok());
static WHITESPACE_RUN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\s+").ok());

/// `normalizeSafeSkillText`: NFKC, whitespace runs collapsed, trimmed, bounded in code points.
pub fn normalize_safe_skill_text(
    value: Option<&str>,
    label: &str,
    maximum: usize,
    allow_empty: bool,
) -> Result<String, SkillInvocationError> {
    let invalid = || SkillInvocationError::new(SkillInvocationErrorCode::InvalidReference, format!("Invalid {label}."));
    let value = value.ok_or_else(invalid)?;
    let unsafe_char = UNSAFE_DISPLAY_CHARACTER.as_ref().is_none_or(|re| re.is_match(value));
    if value.encode_utf16().count() > maximum * 8 || unsafe_char {
        return Err(invalid());
    }
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let collapsed = match WHITESPACE_RUN.as_ref() {
        Some(re) => re.replace_all(&normalized, " ").into_owned(),
        None => return Err(invalid()),
    };
    let normalized = crate::js::trim(&collapsed).to_owned();
    if (!allow_empty && normalized.is_empty()) || normalized.chars().count() > maximum {
        return Err(invalid());
    }
    Ok(normalized)
}

/// `isSkillSource`.
pub fn skill_source(value: Option<&Value>) -> Option<&'static str> {
    let value = value?.as_str()?;
    SKILL_SOURCES.into_iter().find(|source| *source == value)
}

/// `skillProvenance`.
pub fn skill_provenance(name: &str, source: &'static str) -> Result<SkillProvenanceV1, SkillInvocationError> {
    Ok(SkillProvenanceV1 {
        name: normalize_safe_skill_text(Some(name), "skill name", SAFE_NAME_CHARACTERS, false)?,
        source,
    })
}

/// `parseSkillProvenanceV1`: exactly `{version: 1, name, source}`, name re-normalized.
pub fn parse_skill_provenance_v1(value: &Value) -> Option<SkillProvenanceV1> {
    let record = value.as_object()?;
    if record.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    let source = skill_source(record.get("source"))?;
    if !has_exact_keys(record, ["name", "source", "version"], [] as [&str; 0]) {
        return None;
    }
    normalize_safe_skill_text(record.get("name").and_then(Value::as_str), "skill name", SAFE_NAME_CHARACTERS, false)
        .ok()
        .map(|name| SkillProvenanceV1 { name, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    #[test]
    fn provenance_is_exact_and_normalized() {
        let parsed = parse_skill_provenance_v1(&json!({"version": 1, "name": "  Ｒeview   code ", "source": "global"}));
        assert_eq!(parsed, Some(SkillProvenanceV1 { name: "Review code".into(), source: "global" }));
        assert_eq!(
            parse_skill_provenance_v1(&json!({"version": 1, "name": "x", "source": "global", "extra": 1})),
            None
        );
        assert_eq!(parse_skill_provenance_v1(&json!({"version": 1, "name": "a\u{200b}b", "source": "global"})), None);
        assert_eq!(parse_skill_provenance_v1(&json!({"version": 1, "name": "a\tb", "source": "global"})), None);
        assert_eq!(parse_skill_provenance_v1(&json!({"version": 1, "name": " ", "source": "global"})), None);
        assert_eq!(parse_skill_provenance_v1(&json!({"version": 2, "name": "x", "source": "global"})), None);
        let error = skill_provenance("", "builtin").unwrap_err();
        assert_eq!(error.code, SkillInvocationErrorCode::InvalidReference);
        assert_eq!(error.to_string(), "Invalid skill name.");
    }
}
