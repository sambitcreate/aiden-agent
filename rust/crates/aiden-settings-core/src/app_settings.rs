//! Typed `AppSettings` (`renderer/shared/ipc-settings-usage-contracts.ts`) over the stored
//! settings object. The fields v0.1 reads are typed; everything else, and any known key whose
//! stored value does not parse, stays in [`AppSettings::extra`] untouched, so a file written
//! by Electron (or a later Rust milestone) round-trips without losing a key.

use aiden_json::{Object, Value};
use aiden_theme::AppearanceConfig;

use crate::onboarding::{OnboardingState, parse_onboarding_state};

/// The typed view of `settings.json`'s `settings` object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppSettings {
    pub last_provider_id: Option<String>,
    pub last_model: Option<String>,
    pub last_thinking_level: Option<String>,
    pub last_workspace_id: Option<String>,
    pub approval_mode: Option<String>,
    pub approval_mode_origin: Option<String>,
    pub approval_changes_seen: Option<bool>,
    /// `{ providerId, model }`.
    pub approval_model: Option<(String, String)>,
    pub profile_name: Option<String>,
    pub onboarding: Option<OnboardingState>,
    pub pinned_models: Option<Vec<String>>,
    pub recent_models: Option<Vec<String>>,
    pub chat_title_provider_id: Option<String>,
    /// Stored appearance, normalized (`normalizeAppearanceConfig`); `None` when unset.
    pub appearance: Option<AppearanceConfig>,
    /// Every other key, in stored order, with its stored value.
    pub extra: Object,
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(string).collect()
}

impl AppSettings {
    /// Reads the stored object. Never fails: what does not parse stays in `extra`.
    #[must_use]
    pub fn from_object(object: &Object) -> Self {
        let mut out = Self::default();
        for (key, value) in object.iter() {
            let taken = match key.as_str() {
                "lastProviderId" => string(value).map(|v| out.last_provider_id = Some(v)),
                "lastModel" => string(value).map(|v| out.last_model = Some(v)),
                "lastThinkingLevel" => string(value).map(|v| out.last_thinking_level = Some(v)),
                "lastWorkspaceId" => string(value).map(|v| out.last_workspace_id = Some(v)),
                "approvalMode" => string(value).map(|v| out.approval_mode = Some(v)),
                "approvalModeOrigin" => string(value).map(|v| out.approval_mode_origin = Some(v)),
                "approvalChangesSeen" => value.as_bool().map(|v| out.approval_changes_seen = Some(v)),
                "approvalModel" => {
                    let pair = value
                        .get("providerId")
                        .and_then(Value::as_str)
                        .zip(value.get("model").and_then(Value::as_str))
                        .filter(|_| value.is_object());
                    pair.map(|(p, m)| out.approval_model = Some((p.to_owned(), m.to_owned())))
                }
                "profileName" => string(value).map(|v| out.profile_name = Some(v)),
                "onboarding" => parse_onboarding_state(value).map(|v| out.onboarding = Some(v)),
                "pinnedModels" => strings(value).map(|v| out.pinned_models = Some(v)),
                "recentModels" => strings(value).map(|v| out.recent_models = Some(v)),
                "chatTitleProviderId" => string(value).map(|v| out.chat_title_provider_id = Some(v)),
                "appearance" if value.is_object() => {
                    out.appearance = Some(aiden_theme::normalize(value));
                    // The stored form is kept verbatim; the typed copy is the normalized read.
                    None
                }
                _ => None,
            };
            if taken.is_none() {
                out.extra.insert(key.clone(), value.clone());
            }
        }
        out
    }

    /// The object to store: typed fields first (TS names), then `extra` in its order. A stored
    /// `appearance` stays in `extra` verbatim.
    #[must_use]
    pub fn to_object(&self) -> Object {
        let mut o = Object::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                o.insert(key, value);
            }
        };
        let s = |v: &Option<String>| v.as_deref().map(Value::from);
        let list = |v: &Option<Vec<String>>| {
            v.as_ref().map(|l| Value::Array(l.iter().map(|s| Value::from(s.as_str())).collect()))
        };
        put("lastProviderId", s(&self.last_provider_id));
        put("lastModel", s(&self.last_model));
        put("lastThinkingLevel", s(&self.last_thinking_level));
        put("lastWorkspaceId", s(&self.last_workspace_id));
        put("approvalMode", s(&self.approval_mode));
        put("approvalModeOrigin", s(&self.approval_mode_origin));
        put("approvalChangesSeen", self.approval_changes_seen.map(Value::Bool));
        put(
            "approvalModel",
            self.approval_model.as_ref().map(|(p, m)| {
                let mut model = Object::new();
                model.insert("providerId", Value::from(p.as_str()));
                model.insert("model", Value::from(m.as_str()));
                Value::Object(model)
            }),
        );
        put("profileName", s(&self.profile_name));
        put("onboarding", self.onboarding.as_ref().map(OnboardingState::to_value));
        put("pinnedModels", list(&self.pinned_models));
        put("recentModels", list(&self.recent_models));
        put("chatTitleProviderId", s(&self.chat_title_provider_id));
        if self.appearance.is_some() && self.extra.get("appearance").is_none() {
            put("appearance", self.appearance.as_ref().map(AppearanceConfig::to_value));
        }
        for (key, value) in self.extra.iter() {
            o.insert(key.clone(), value.clone());
        }
        o
    }

    /// The appearance to apply: stored (normalized) or the default.
    #[must_use]
    pub fn appearance_or_default(&self) -> AppearanceConfig {
        self.appearance.clone().unwrap_or_default()
    }
}
