//! The four stores' normalizers and safety checks (`portable-config-core.ts:367-383,550-790,
//! 951-1005`). Each takes the raw document and keeps every key it does not own, so a field the
//! Rust build does not know survives a Rust write.
//!
//! Deviations, all in the "keep" direction so the Electron app re-normalizes on its next load
//! and nothing is lost: the settings sub-documents whose parsers belong to the settings and
//! providers specs (`webSearch`, `webFetch`, `onboarding`) are kept raw when they have the right outer shape instead of
//! being re-parsed, and a model-cache entry with `overrides` is kept without
//! `parseCustomModelOptions`.

use aiden_json::{Object, Value};
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::js;

use crate::guards::{has_unique_ids, is_configured_skill_list, is_workspace};

fn object_or_empty(value: &Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

/// `emptyPortableConfig()`.
pub fn empty_portable_config() -> Value {
    let mut o = Object::new();
    o.insert("providers", Value::Array(Vec::new()));
    o.insert("providerIdAliases", Value::Object(Object::new()));
    o.insert("mcpServers", Value::Array(Vec::new()));
    o.insert("skills", Value::Array(Vec::new()));
    Value::Object(o)
}

/// `normalizePortableSkillBounds`.
pub fn normalize_portable_skill_bounds(value: &Value) -> Value {
    let mut normalized = object_or_empty(value);
    if let Some(skills) = normalized.get("skills")
        && !is_configured_skill_list(skills)
    {
        normalized.insert("skills", Value::Array(Vec::new()));
    }
    Value::Object(normalized)
}

/// `portableSkillBoundsAreSafe`.
pub fn portable_skill_bounds_are_safe(value: &Value) -> bool {
    value.as_object().is_some_and(|o| o.get("skills").is_none_or(is_configured_skill_list))
}

const SETTINGS_STRINGS: &[&str] = &[
    "lastProviderId",
    "lastModel",
    "lastWorkspaceId",
    "voiceModel",
    "localVoiceModel",
    "voiceLanguage",
    "shortcutAccelerator",
    "dictationAccelerator",
    "scheduledDefaultTimezone",
    "profileName",
    "telegramProviderId",
    "telegramModel",
    "compactionEngine",
    "telegramWorkspaceId",
    "telegramActiveProfile",
];

const SETTINGS_BOOLEANS: &[&str] = &[
    "exaEnabled",
    "telegramEnabled",
    "shortcutEnabled",
    "dictationEnabled",
    "dictationHoldToTalk",
    "dictationSilenceStop",
    "dictationCleanup",
    "dictationSounds",
    "voiceTranslateToEnglish",
    "voiceTrimSilence",
    "localVoicePreload",
    "showLocalModelReasoning",
    "memoryEnabled",
    "skillsEnabled",
    "remoteAppControlsEnabled",
    "computerUseEnabled",
    "computerUseAlwaysAllow",
    "aidenLiveEnabled",
    "aidenLiveButtonVisible",
    "quickChatKeepOpenOnBlur",
    "botBubblesEnabled",
    "botBubblesFloatOverApps",
    "aidenLiveChatAccess",
    "aidenLiveChatAccessNoticeShown",
    "aidenLiveVoiceApprovals",
    "aidenLiveAppControl",
    "scheduledTasksEnabled",
    "scheduledDefaultMcpEnabled",
    "scheduledDefaultNotify",
    "chatCheckBacks",
    "keepAwakeWhileWorking",
    "telegramDraftPreviews",
    "telegramThreadedMode",
];

/// Settings keys of retired features, dropped on every read (`RETIRED_SETTINGS_KEYS`).
pub const RETIRED_SETTINGS_KEYS: [&str; 2] = ["modelPadPlacements", "modelPadMetric"];

/// `QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES`.
pub const QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES: [&str; 3] = ["ephemeral", "noWorkspace", "lastWorkspace"];

fn is_thinking_level(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(is_generation_thinking_level)
}

fn is_safe_integer(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(js::is_safe_integer)
}

fn one_of(value: Option<&Value>, allowed: &[&str]) -> bool {
    value.and_then(Value::as_str).is_some_and(|s| allowed.contains(&s))
}

/// `String(value)` membership, as `[...].includes(String(x))` does.
fn string_of_one_of(value: Option<&Value>, allowed: &[&str]) -> bool {
    match value {
        Some(Value::String(s)) => allowed.contains(&s.as_str()),
        _ => false,
    }
}

fn is_lower_alnum_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `normalizeTelegramProfiles`.
pub fn normalize_telegram_profiles(value: Option<&Value>) -> Option<Value> {
    let source = value?.as_object()?;
    let mut result = Object::new();
    for (name, raw) in source.iter().take(16) {
        if !is_lower_alnum_name(name) || ["default", "main", "active"].contains(&name.as_str()) {
            continue;
        }
        let Some(raw) = raw.as_object() else { continue };
        let mut profile = Object::new();
        let short_string = |key: &str| raw.get(key).and_then(Value::as_str).filter(|s| crate::guards::js_len(s) <= 256);
        if let Some(b) = raw.get("enabled").and_then(Value::as_bool) {
            profile.insert("enabled", b.into());
        }
        if is_safe_integer(raw.get("allowedUserId"))
            && let Some(v) = raw.get("allowedUserId")
        {
            profile.insert("allowedUserId", v.clone());
        }
        if let Some(s) = short_string("providerId") {
            profile.insert("providerId", s.into());
        }
        if let Some(s) = short_string("model") {
            profile.insert("model", s.into());
        }
        if is_thinking_level(raw.get("thinkingLevel"))
            && let Some(v) = raw.get("thinkingLevel")
        {
            profile.insert("thinkingLevel", v.clone());
        }
        if let Some(b) = raw.get("draftPreviews").and_then(Value::as_bool) {
            profile.insert("draftPreviews", b.into());
        }
        if string_of_one_of(raw.get("activity"), &["quiet", "thinking", "tools", "verbose"])
            && let Some(v) = raw.get("activity")
        {
            profile.insert("activity", v.clone());
        }
        if one_of(raw.get("rendering"), &["rich", "html"])
            && let Some(v) = raw.get("rendering")
        {
            profile.insert("rendering", v.clone());
        }
        if string_of_one_of(raw.get("voiceMode"), &["hidden", "mirror", "always"])
            && let Some(v) = raw.get("voiceMode")
        {
            profile.insert("voiceMode", v.clone());
        }
        if let Some(s) = short_string("workspaceId") {
            profile.insert("workspaceId", s.into());
        }
        if let Some(b) = raw.get("threadedMode").and_then(Value::as_bool) {
            profile.insert("threadedMode", b.into());
        }
        result.insert(name.clone(), Value::Object(profile));
    }
    Some(Value::Object(result))
}

/// `normalizeSettingsShape`: the persistence normalizer for `settings.json`.
pub fn normalize_settings_shape(value: &Value) -> Value {
    let mut root = object_or_empty(value);
    let settings = root.remove("settings");
    let mut out = root;
    let Some(settings) = settings.as_ref().and_then(Value::as_object) else {
        out.insert("settings", Value::Object(Object::new()));
        return Value::Object(out);
    };
    let mut n = settings.clone();
    for key in SETTINGS_STRINGS {
        if settings.get(key).and_then(Value::as_str).is_none() {
            n.remove(key);
        }
    }
    for key in SETTINGS_BOOLEANS {
        if settings.get(key).and_then(Value::as_bool).is_none() {
            n.remove(key);
        }
    }
    if !is_safe_integer(settings.get("telegramAllowedUserId")) {
        n.remove("telegramAllowedUserId");
    }
    match settings.get("quickChatDefaultPersistence") {
        Some(v) if one_of(Some(v), &QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES) => {
            n.insert("quickChatDefaultPersistence", v.clone());
        }
        _ => {
            n.remove("quickChatDefaultPersistence");
        }
    }
    if !is_thinking_level(settings.get("telegramThinkingLevel")) {
        n.remove("telegramThinkingLevel");
    }
    if !string_of_one_of(settings.get("telegramActivity"), &["quiet", "thinking", "tools", "verbose"]) {
        n.remove("telegramActivity");
    }
    if !one_of(settings.get("telegramRendering"), &["rich", "html"]) {
        n.remove("telegramRendering");
    }
    if !string_of_one_of(settings.get("telegramVoiceMode"), &["hidden", "mirror", "always"]) {
        n.remove("telegramVoiceMode");
    }
    match normalize_telegram_profiles(settings.get("telegramProfiles")) {
        Some(profiles) => {
            n.insert("telegramProfiles", profiles);
        }
        None => {
            n.remove("telegramProfiles");
        }
    }
    for key in [
        "voiceProvider",
        "geminiUsageScope",
        "chatTitleProviderId",
        "scheduledDefaultMode",
        "scheduledDefaultPermission",
    ] {
        if settings.get(key).is_some_and(|v| v.as_str().is_none()) {
            n.remove(key);
        }
    }
    if let Some(policy) = settings.get("appControlPolicy") {
        let kept = if one_of(Some(policy), &["disabled", "ask", "safe"]) { policy.clone() } else { "disabled".into() };
        n.insert("appControlPolicy", kept);
    }
    if let Some(assistant) = settings.get("assistant")
        && !assistant.is_object()
    {
        n.remove("assistant");
    }
    match settings.get("onboarding") {
        Some(v) if v.is_object() => {}
        _ => {
            n.remove("onboarding");
        }
    }
    for key in ["googleThinkingByModel", "codexThinkingByModel", "anthropicThinkingByModel", "providerThinkingByModel"]
    {
        if settings.get(key).is_some_and(|v| !v.is_object()) {
            n.remove(key);
        }
    }
    if settings.get("botMessaging") != Some(&Value::Bool(false)) {
        n.remove("botMessaging");
    }
    if settings.get("childChats") != Some(&Value::Bool(false)) {
        n.remove("childChats");
    }
    // `normalizedSettingsVisibility`: Gemini usage scope is the sole authority for the Google
    // policy gate, so an imported or hand-edited rule is repaired on the next write.
    let hidden = aiden_shared::model_visibility::with_provider_policy_hidden(
        settings.get("hiddenModelsByProvider"),
        aiden_shared::google_provider::GOOGLE_PROVIDER_ID,
        settings.get("geminiUsageScope").and_then(Value::as_str) == Some("transcription_only"),
    )
    .ok()
    .flatten();
    match hidden {
        Some(hidden) => n.insert("hiddenModelsByProvider", Value::Object(hidden)),
        None => n.remove("hiddenModelsByProvider"),
    };
    for (key, cap) in [("pinnedModels", MAX_PINNED_MODELS), ("recentModels", MAX_RECENT_MODELS)] {
        match normalize_model_keys(settings.get(key), cap) {
            Some(list) => {
                n.insert(key, Value::Array(list));
            }
            None => {
                n.remove(key);
            }
        }
    }
    for key in RETIRED_SETTINGS_KEYS {
        n.remove(key);
    }
    n.remove("agentSlider");
    n.remove("agentSliderUnreadable");
    if !is_thinking_level(settings.get("lastThinkingLevel")) {
        n.remove("lastThinkingLevel");
    }
    out.insert("settings", Value::Object(n));
    Value::Object(out)
}

/// `MAX_MODEL_KEY_LENGTH`.
pub const MAX_MODEL_KEY_LENGTH: usize = 1_024;
/// `MAX_PINNED_MODELS`.
pub const MAX_PINNED_MODELS: usize = 200;
/// `MAX_RECENT_MODELS`.
pub const MAX_RECENT_MODELS: usize = 5;

/// `isModelKey`: a bounded `provider::model` key with both parts non-empty.
pub fn is_model_key(value: &str) -> bool {
    if crate::guards::js_len(value) > MAX_MODEL_KEY_LENGTH {
        return false;
    }
    value.find("::").is_some_and(|i| i > 0 && i + 2 < value.len())
}

/// `normalizePinnedModels` / `normalizeRecentModels`: distinct valid keys in order, capped.
pub fn normalize_model_keys(value: Option<&Value>, cap: usize) -> Option<Vec<Value>> {
    let list = value?.as_array()?;
    let mut out: Vec<Value> = Vec::new();
    for entry in list {
        if let Some(key) = entry.as_str()
            && is_model_key(key)
            && !out.iter().any(|v| v.as_str() == Some(key))
        {
            out.push(entry.clone());
        }
    }
    out.truncate(cap);
    Some(out)
}

/// `uniqueById`: every record whose id repeats is dropped, not only the later copies.
fn unique_by_id(values: Vec<Value>) -> Vec<Value> {
    let id = |v: &Value| v.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for value in &values {
        *counts.entry(id(value)).or_default() += 1;
    }
    values.into_iter().filter(|v| counts.get(&id(v)) == Some(&1)).collect()
}

/// `withCleanCapabilityLists`.
fn with_clean_capability_lists(workspace: &Value) -> Value {
    let mut o = object_or_empty(workspace);
    let skills = o.remove("disabledSkills");
    let mcp = o.remove("disabledMcpServerIds");
    let canonical = |s: &str| crate::guards::canonical_skill_identity(s);
    if let Some(list) = crate::guards::normalize_off_list(skills.as_ref(), Some(&canonical)) {
        o.insert("disabledSkills", Value::Array(list.into_iter().map(Value::from).collect()));
    }
    if let Some(list) = crate::guards::normalize_off_list(mcp.as_ref(), None) {
        o.insert("disabledMcpServerIds", Value::Array(list.into_iter().map(Value::from).collect()));
    }
    Value::Object(o)
}

/// `normalizeLocalConfigShape`.
pub fn normalize_local_config_shape(value: &Value) -> Value {
    let mut root = object_or_empty(value);
    let workspaces = root.remove("workspaces");
    let seeded = root.remove("seeded");
    let migrated = root.remove("aidenDirMigratedAt");
    let kind = root.remove("webSearchProfileKind");
    let valid: Vec<Value> = workspaces
        .as_ref()
        .and_then(Value::as_array)
        .map(|list| list.iter().filter(|w| is_workspace(w)).map(with_clean_capability_lists).collect())
        .unwrap_or_default();
    let mut out = root;
    out.insert("workspaces", Value::Array(unique_by_id(valid)));
    out.insert("seeded", (seeded == Some(Value::Bool(true))).into());
    if let Some(Value::Number(n)) = migrated {
        out.insert("aidenDirMigratedAt", Value::Number(n));
    }
    if let Some(kind @ Value::String(_)) = kind
        && one_of(Some(&kind), &["fresh", "upgrade"])
    {
        out.insert("webSearchProfileKind", kind);
    }
    Value::Object(out)
}

/// `isLocalConfigShapeSafe`.
pub fn is_local_config_shape_safe(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return true };
    let Some(workspaces) = o.get("workspaces") else { return true };
    workspaces.as_array().is_some_and(|list| list.iter().all(is_workspace) && has_unique_ids(list))
        && o.get("webSearchProfileKind").is_none_or(|k| one_of(Some(k), &["fresh", "upgrade"]))
}

fn is_provider_model_metadata(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    let opt = |key: &str, check: &dyn Fn(&Value) -> bool| o.get(key).is_none_or(check);
    let is_bool = |v: &Value| v.as_bool().is_some();
    let is_str = |v: &Value| v.as_str().is_some();
    one_of(o.get("source"), &["lmstudio", "ollama", "provider"])
        && opt("manuallyAdded", &is_bool)
        && opt("name", &is_str)
        && opt("type", &|v| one_of(Some(v), &["llm", "embedding", "reranker", "image", "audio", "video"]))
        && opt("vision", &is_bool)
        && opt("toolCall", &is_bool)
        && opt("reasoning", &is_bool)
        && opt("thinkingLevels", &|v| v.as_array().is_some_and(|a| a.iter().all(|l| is_thinking_level(Some(l)))))
        && opt("thinkingCanDisable", &is_bool)
        && opt("contextLength", &|v| v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0))
        && opt("parameterCount", &is_str)
        && opt("format", &is_str)
}

/// `normalizeModelIds`.
pub fn normalize_model_ids(value: Option<&Value>) -> Option<Vec<Value>> {
    let list = value?.as_array()?;
    let mut out: Vec<Value> = Vec::new();
    for model in list {
        if let Some(s) = model.as_str()
            && !js::trim(s).is_empty()
            && !out.iter().any(|m| m.as_str() == Some(s))
        {
            out.push(model.clone());
        }
    }
    Some(out)
}

/// `normalizeProviderModelMetadataMap`: a map with only the safe entries, or `None` when a
/// non-empty map has none.
pub fn normalize_provider_model_metadata_map(value: Option<&Value>) -> Option<Value> {
    normalize_model_metadata_map(value)
}

fn normalize_model_metadata_map(value: Option<&Value>) -> Option<Value> {
    let map = value?.as_object()?;
    let mut safe = Object::new();
    for (id, metadata) in map.iter() {
        if is_provider_model_metadata(metadata) {
            safe.insert(id.clone(), metadata.clone());
        }
    }
    if !map.is_empty() && safe.is_empty() {
        return None;
    }
    Some(Value::Object(safe))
}

/// `normalizeProviderModelCacheShape`.
pub fn normalize_provider_model_cache_shape(value: &Value) -> Value {
    let mut root = object_or_empty(value);
    let by_provider = root.remove("byProvider");
    let mut safe = Object::new();
    if let Some(map) = by_provider.as_ref().and_then(Value::as_object) {
        for (provider_id, raw) in map.iter() {
            let Some(raw) = raw.as_object() else { continue };
            let mut entry = Object::new();
            if let Some(models) = normalize_model_ids(raw.get("models")) {
                entry.insert("models", Value::Array(models));
            }
            if let Some(metadata) = normalize_model_metadata_map(raw.get("modelMetadata")) {
                entry.insert("modelMetadata", metadata);
            }
            if !entry.is_empty() {
                safe.insert(provider_id.clone(), Value::Object(entry));
            }
        }
    }
    let mut out = root;
    out.insert("byProvider", Value::Object(safe));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn settings_keep_unknown_keys_and_drop_wrong_types() {
        let raw = json!({
            "analytics": { "consent": "granted" },
            "settings": {
                "lastModel": 5, "profileName": "Pat", "memoryEnabled": "yes", "futureFlag": { "x": 1 },
                "modelPadPlacements": [1], "agentSlider": { "version": 1 }, "lastThinkingLevel": "ultra",
                "appControlPolicy": "wild", "botMessaging": true, "childChats": false
            }
        });
        assert_eq!(
            normalize_settings_shape(&raw),
            json!({
                "analytics": { "consent": "granted" },
                "settings": { "profileName": "Pat", "futureFlag": { "x": 1 }, "appControlPolicy": "disabled", "childChats": false }
            })
        );
        assert_eq!(normalize_settings_shape(&json!([])), json!({ "settings": {} }));
    }

    #[test]
    fn local_config_keeps_only_valid_workspaces_with_unrepeated_ids_and_unknown_state() {
        let ws = json!({ "id": "w", "name": "W", "permission": "ask", "createdAt": 1, "updatedAt": 2 });
        let other = json!({ "id": "x", "name": "X", "permission": "ask", "createdAt": 1, "updatedAt": 2 });
        let raw = json!({ "workspaces": [ws.clone(), other.clone(), ws, { "id": "" }], "seeded": "yes", "extra": true, "webSearchProfileKind": "odd" });
        // A repeated id hides every copy of it (`uniqueById`), not only the later ones.
        assert_eq!(
            normalize_local_config_shape(&raw),
            json!({ "extra": true, "workspaces": [other], "seeded": false })
        );
        assert!(!is_local_config_shape_safe(&raw));
    }
}
