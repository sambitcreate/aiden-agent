//! `profile-core.ts` and the first-read default of `profile.ts`.

use std::sync::LazyLock;

use aiden_json::Value;

use crate::stores::PortableConfigStores;

/// `MAX_PROFILE_NAME_LENGTH` (code points).
pub const MAX_PROFILE_NAME_LENGTH: usize = 80;

/// Profile-name validation failures, with the TS copy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileNameError {
    /// Empty after normalization.
    #[error("Enter the name you want shown on your profile.")]
    Empty,
    /// More than 80 code points.
    #[error("Profile names can be up to 80 characters.")]
    TooLong,
}

static CONTROLS: LazyLock<Option<regex::Regex>> = LazyLock::new(|| regex::Regex::new(r"\p{Cc}+").ok());
static WHITESPACE: LazyLock<Option<regex::Regex>> = LazyLock::new(|| regex::Regex::new(r"\s+").ok());

/// `normalizeProfileName`: NFKC, control runs to one space, whitespace collapsed, trimmed.
pub fn normalize_profile_name(value: &str) -> String {
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(value).into_owned();
    let without_controls = match CONTROLS.as_ref() {
        Some(re) => re.replace_all(&nfkc, " ").into_owned(),
        None => nfkc,
    };
    let collapsed = match WHITESPACE.as_ref() {
        Some(re) => re.replace_all(&without_controls, " ").into_owned(),
        None => without_controls,
    };
    aiden_shared::js::trim(&collapsed).to_owned()
}

/// `validateProfileName`.
pub fn validate_profile_name(value: &str) -> Result<String, ProfileNameError> {
    let normalized = normalize_profile_name(value);
    if normalized.is_empty() {
        return Err(ProfileNameError::Empty);
    }
    if normalized.chars().count() > MAX_PROFILE_NAME_LENGTH {
        return Err(ProfileNameError::TooLong);
    }
    Ok(normalized)
}

/// `titleCaseUsername`: the Linux (and fallback) default name.
pub fn title_case_username(username: &str) -> String {
    let mut spaced = String::new();
    let mut prev_lower = false;
    for c in username.chars() {
        if prev_lower && c.is_ascii_uppercase() {
            spaced.push(' ');
        }
        prev_lower = c.is_ascii_lowercase();
        spaced.push(c);
    }
    let words: Vec<String> = spaced
        .split(|c: char| c == '.' || c == '_' || c == '-' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect();
    if words.is_empty() { "Aiden User".to_owned() } else { words.join(" ") }
}

impl PortableConfigStores {
    /// The saved profile name, normalized, when present.
    pub fn profile_name(&self) -> Result<Option<String>, aiden_fs::StoreError> {
        let settings = self.settings.load()?;
        let saved =
            settings.get("settings").and_then(|s| s.get("profileName")).and_then(Value::as_str).unwrap_or_default();
        let name = normalize_profile_name(saved);
        Ok((!name.is_empty()).then_some(name))
    }

    /// `profileService.setName`: validate and save `settings.profileName`.
    pub fn set_profile_name(&self, value: &str) -> Result<String, SetProfileNameError> {
        let name = validate_profile_name(value)?;
        let mut patch = aiden_json::Object::new();
        patch.insert("profileName", name.clone().into());
        self.patch_settings(patch)?;
        Ok(name)
    }
}

/// `profile.ts` `systemDisplayName` given what the app read: the macOS full name
/// (`/usr/bin/id -F`) when it normalizes to something, else the title-cased account name.
pub fn default_profile_name(full_name: Option<&str>, username: &str) -> String {
    if let Some(full) = full_name.map(normalize_profile_name).filter(|n| !n.is_empty()) {
        return full.chars().take(MAX_PROFILE_NAME_LENGTH).collect();
    }
    title_case_username(username)
}

/// Why a profile name was not saved.
#[derive(Debug, thiserror::Error)]
pub enum SetProfileNameError {
    /// Validation copy.
    #[error(transparent)]
    Invalid(#[from] ProfileNameError),
    /// Storage.
    #[error(transparent)]
    Store(#[from] crate::stores::SettingsWriteError),
}
