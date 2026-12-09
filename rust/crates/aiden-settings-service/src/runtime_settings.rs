//! `runtimeSettingsFrom` (`portable-config-core.ts`): the settings every runtime consumer reads,
//! projected from the stored object so a hand edit can only reach a consumer in a supported
//! shape. Fields of features after v0.2 (voice and dictation, Telegram Bots, Text to Speech)
//! pass through as stored until their milestone ports their parsers.

use aiden_json::{Object, Value};

/// `WEB_FETCH_SETTINGS_VERSION`.
pub const WEB_FETCH_SETTINGS_VERSION: f64 = 1.0;
const WEB_EXTRACT_MODEL_IDS: [&str; 1] = ["cloudflare-clairic"];
const QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES: [&str; 3] = ["ephemeral", "noWorkspace", "lastWorkspace"];
/// Settings keys of retired features, dropped whenever settings are read.
const RETIRED_SETTINGS_KEYS: [&str; 2] = ["modelPadPlacements", "modelPadMetric"];

/// `defaultWebFetchSettings()`.
#[must_use]
pub fn default_web_fetch_settings() -> Value {
    aiden_json::json!({
        "version": 1,
        "enabled": true,
        "extract": { "enabled": false, "model": "cloudflare-clairic" },
    })
}

/// `normalizeWebExtractAccountId`.
#[must_use]
pub fn normalize_web_extract_account_id(value: &Value) -> Option<String> {
    let trimmed = aiden_shared::js::trim(value.as_str()?).to_lowercase();
    (trimmed.len() == 32 && trimmed.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then_some(trimmed)
}

/// `parseWebFetchSettings`: strictly parse a stored document; anything else (or a newer
/// version) is `None`.
#[must_use]
pub fn parse_web_fetch_settings(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if record.get("version").and_then(Value::as_f64) != Some(WEB_FETCH_SETTINGS_VERSION) {
        return None;
    }
    let enabled = record.get("enabled")?.as_bool()?;
    let extract = record.get("extract")?.as_object()?;
    let extract_enabled = extract.get("enabled")?.as_bool()?;
    let model = extract.get("model")?.as_str().filter(|m| WEB_EXTRACT_MODEL_IDS.contains(m))?;
    let account = match extract.get("accountId") {
        None => None,
        Some(raw) => {
            let normalized = normalize_web_extract_account_id(raw)?;
            if raw.as_str() != Some(normalized.as_str()) {
                return None;
            }
            Some(normalized)
        }
    };
    let mut out_extract = Object::new();
    out_extract.insert("enabled", Value::Bool(extract_enabled));
    out_extract.insert("model", Value::from(model));
    if let Some(account) = account {
        out_extract.insert("accountId", Value::from(account.as_str()));
    }
    let mut out = Object::new();
    out.insert("version", Value::from(1));
    out.insert("enabled", Value::Bool(enabled));
    out.insert("extract", Value::Object(out_extract));
    Some(Value::Object(out))
}

/// `webFetchRendererSnapshot`: the renderer-safe snapshot plus whether extract mode is active.
/// `settings` must already be a parsed document; keys never appear here.
#[must_use]
pub fn web_fetch_renderer_snapshot(settings: &Value, web_search_enabled: bool, key_count: usize) -> Value {
    let extract = settings.get("extract");
    let has_account_id = extract.and_then(|e| e.get("accountId")).is_some_and(|id| id.as_str().is_some());
    let extract_enabled = extract.and_then(|e| e.get("enabled")).and_then(Value::as_bool).unwrap_or(false);
    let ready = has_account_id && key_count > 0;
    aiden_json::json!({
        "settings": settings.clone(),
        "webSearchEnabled": web_search_enabled,
        "extract": {
            "hasAccountId": has_account_id,
            "keyCount": key_count,
            "ready": ready,
            "active": extract_enabled && ready,
        },
    })
}

fn retain_known(settings: &Object, runtime: &mut Object, key: &str, allowed: &[&str]) {
    if let Some(value) = settings.get(key)
        && !value.as_str().is_some_and(|v| allowed.contains(&v))
    {
        runtime.remove(key);
    }
}

fn project_thinking_map(
    settings: &Object,
    runtime: &mut Object,
    key: &str,
    family: &aiden_provider_prefs::thinking::ThinkingFamily,
) {
    let Some(raw) = settings.get(key) else { return };
    let Some(entries) = raw.as_object() else {
        runtime.remove(key);
        return;
    };
    let mut safe = Object::new();
    for (model_id, value) in entries.iter().take(256) {
        let mut single = Object::new();
        single.insert(model_id.clone(), value.clone());
        if let Ok(parsed) = family.parse_preferences(Some(&Value::Object(single)))
            && let Some(level) = parsed.get(model_id)
        {
            safe.insert(model_id.clone(), level.clone());
        }
    }
    if safe.is_empty() {
        runtime.remove(key);
    } else {
        runtime.insert(key, Value::Object(safe));
    }
}

/// `assistantConfigFrom` (`main/handlers/assistant-parse.ts`): fill defaults and fail closed
/// around malformed device-local persisted data; unknown fields are dropped.
#[must_use]
pub fn assistant_config_from(settings: &Object) -> Object {
    let empty = Object::new();
    let input = settings.get("assistant").and_then(Value::as_object).unwrap_or(&empty);
    let boolean = |key: &str, fallback: bool| Value::Bool(input.get(key).and_then(Value::as_bool).unwrap_or(fallback));
    let integer = |key: &str, fallback: f64, min: f64, max: f64| {
        let value = input.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
        // `Math.round` rounds halves toward positive infinity.
        Value::from(value.map_or(fallback, |v| (v + 0.5).floor().clamp(min, max)))
    };
    let time = |key: &str, fallback: &str| {
        let value = input.get(key).and_then(Value::as_str).filter(|v| {
            let b = v.as_bytes();
            b.len() == 5
                && b[2] == b':'
                && b.iter().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit())
                && (b[0] < b'2' || (b[0] == b'2' && b[1] <= b'3'))
                && b[3] <= b'5'
        });
        Value::from(value.unwrap_or(fallback))
    };
    let pin = |key: &str| {
        input.get(key).and_then(Value::as_str).map(aiden_shared::js::trim).filter(|v| !v.is_empty()).map(Value::from)
    };
    let accelerator = input
        .get("hotkeyAccelerator")
        .and_then(Value::as_str)
        .filter(|v| !aiden_shared::js::trim(v).is_empty() && aiden_config::guards::js_len(v) <= 128)
        .map_or("Command+Alt+A", aiden_shared::js::trim);
    let permission = input
        .get("settingsPermission")
        .and_then(Value::as_str)
        .filter(|v| ["full", "ask", "none"].contains(v))
        .unwrap_or("ask");
    let mut out = Object::new();
    out.insert("enabled", boolean("enabled", false));
    out.insert("hotkeyEnabled", boolean("hotkeyEnabled", true));
    out.insert("hotkeyAccelerator", Value::from(accelerator));
    if let Some(provider_id) = pin("providerId") {
        out.insert("providerId", provider_id);
    }
    if let Some(model) = pin("model") {
        out.insert("model", model);
    }
    out.insert("watchUncommitted", boolean("watchUncommitted", true));
    out.insert("watchUntouchedProjects", boolean("watchUntouchedProjects", true));
    out.insert("watchConfigChanges", boolean("watchConfigChanges", true));
    out.insert("pollIntervalMinutes", integer("pollIntervalMinutes", 30.0, 5.0, 1440.0));
    out.insert("untouchedThresholdDays", integer("untouchedThresholdDays", 14.0, 1.0, 365.0));
    out.insert("quietHoursEnabled", boolean("quietHoursEnabled", false));
    out.insert("quietHoursStart", time("quietHoursStart", "22:00"));
    out.insert("quietHoursEnd", time("quietHoursEnd", "08:00"));
    out.insert("maxNudgesPerDay", integer("maxNudgesPerDay", 5.0, 1.0, 50.0));
    out.insert("urgencyThreshold", integer("urgencyThreshold", 7.0, 0.0, 10.0));
    out.insert("settingsPermission", Value::from(permission));
    out
}

/// `runtimeSettingsFrom(settings)`.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one TS projection, kept field by field in its order")]
pub fn runtime_settings_from(settings: &Object) -> Object {
    let mut runtime = settings.clone();
    if settings.get("botMessaging") != Some(&Value::Bool(false)) {
        runtime.remove("botMessaging");
    }
    if settings.get("childChats") != Some(&Value::Bool(false)) {
        runtime.remove("childChats");
    }
    let engine = aiden_generation_core::compaction::compaction_engine_from(settings.get("compactionEngine"));
    runtime.insert("compactionEngine", Value::from(engine.as_str()));
    for key in ["cacheWarmingEnabled", "longPromptCacheRetention"] {
        // Only a literal true pays for warmed or hour-long caches; a hand edit reads as off.
        if let Some(value) = settings.get(key) {
            runtime.insert(key, Value::Bool(value == &Value::Bool(true)));
        }
    }
    if let Some(hours) = settings.get("usageLimitWaitHours")
        && !aiden_limits::usage_limits::is_usage_limit_wait_hours(hours)
    {
        runtime.remove("usageLimitWaitHours");
    }
    // Only a literal true lets routines go ahead.
    if settings.get("botRoutinesGoAhead").is_some_and(|v| v != &Value::Bool(true)) {
        runtime.remove("botRoutinesGoAhead");
    }
    // A hand-edited approval mode that isn't one of the three reads as Ask, never as unset.
    if settings.contains_key("approvalMode")
        && aiden_approvals::approval_mode::parse_approval_mode(settings.get("approvalMode")).is_none()
    {
        runtime.insert("approvalMode", Value::from("ask"));
    }
    if let Some(model) = settings.get("approvalModel")
        && aiden_approvals::approval_mode::parse_approval_model(model).is_none()
    {
        runtime.remove("approvalModel");
    }
    if let Some(limits) = settings.get("spendingLimits") {
        match aiden_settings_core::subparsers::parse_spending_limits_settings(limits) {
            Some(parsed) => runtime.insert("spendingLimits", parsed),
            None => runtime.remove("spendingLimits"),
        };
    }
    if let Some(overrides) = settings.get("compactionModelOverrides") {
        match aiden_generation_core::compaction::parse_compaction_model_overrides(overrides) {
            Ok(parsed) => {
                let mut out = Object::new();
                for (key, budget) in &parsed {
                    out.insert(key.clone(), crate::config_store::budget_value(budget));
                }
                runtime.insert("compactionModelOverrides", Value::Object(out));
            }
            Err(_) => {
                runtime.remove("compactionModelOverrides");
            }
        }
    }
    if settings.get("onboarding").and_then(aiden_settings_core::onboarding::parse_onboarding_state).is_none() {
        runtime.remove("onboarding");
    }
    if settings.contains_key("quickChatDefaultPersistence") {
        retain_known(settings, &mut runtime, "quickChatDefaultPersistence", &QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES);
    }
    for key in ["quickChatKeepOpenOnBlur", "botBubblesEnabled", "botBubblesFloatOverApps"] {
        if settings.get(key).is_some_and(|v| v.as_bool().is_none()) {
            runtime.remove(key);
        }
    }
    if let Some(web_search) = settings.get("webSearch") {
        match aiden_web::search::registry::parse_web_search_settings(web_search) {
            Some(parsed) => runtime.insert("webSearch", parsed.to_value()),
            None => runtime.remove("webSearch"),
        };
    }
    if let Some(web_fetch) = settings.get("webFetch") {
        match parse_web_fetch_settings(web_fetch) {
            Some(parsed) => runtime.insert("webFetch", parsed),
            None => runtime.remove("webFetch"),
        };
    }
    let hidden = aiden_shared::model_visibility::with_provider_policy_hidden(
        settings.get("hiddenModelsByProvider"),
        aiden_shared::google_provider::GOOGLE_PROVIDER_ID,
        settings.get("geminiUsageScope").and_then(Value::as_str) == Some("transcription_only"),
    )
    .ok()
    .flatten();
    match hidden {
        Some(hidden) => runtime.insert("hiddenModelsByProvider", Value::Object(hidden)),
        None => runtime.remove("hiddenModelsByProvider"),
    };
    let pins = aiden_provider_prefs::model_preferences::normalize_pinned_models(settings.get("pinnedModels"));
    match pins {
        Some(pins) => runtime.insert("pinnedModels", strings(pins)),
        None => runtime.remove("pinnedModels"),
    };
    let recents = aiden_provider_prefs::model_preferences::normalize_recent_models(settings.get("recentModels"));
    match recents {
        Some(recents) => runtime.insert("recentModels", strings(recents)),
        None => runtime.remove("recentModels"),
    };
    for key in RETIRED_SETTINGS_KEYS {
        runtime.remove(key);
    }
    // The Agent Slider lives only in the portable config.json; a stray copy here is dropped.
    runtime.remove("agentSlider");
    runtime.remove("agentSliderUnreadable");
    if !settings
        .get("lastThinkingLevel")
        .and_then(Value::as_str)
        .is_some_and(aiden_shared::generation_thinking::is_generation_thinking_level)
    {
        runtime.remove("lastThinkingLevel");
    }
    retain_known(settings, &mut runtime, "voiceProvider", &["openai", "gemini", "local"]);
    retain_known(settings, &mut runtime, "geminiUsageScope", &["transcription_only", "models_and_transcription"]);
    retain_known(
        settings,
        &mut runtime,
        "chatTitleProviderId",
        &["automatic", "apple-foundation-models", "chat-model"],
    );
    retain_known(settings, &mut runtime, "scheduledDefaultMode", &["llm", "script"]);
    retain_known(settings, &mut runtime, "scheduledDefaultPermission", &["read-only", "full"]);
    retain_known(settings, &mut runtime, "dictationActivationMode", &["toggle", "hold", "hybrid"]);
    retain_known(
        settings,
        &mut runtime,
        "dictationLinuxPasteMethod",
        &["auto", "ctrl-shift-v", "shift-insert", "type", "copy"],
    );
    retain_known(settings, &mut runtime, "dictationHistoryRetention", &["off", "1d", "7d", "30d", "90d"]);
    retain_known(settings, &mut runtime, "dictationHistoryAudio", &["none", "failed", "all"]);
    if let Some(dictionary) = settings.get("dictationDictionary") {
        runtime.insert("dictationDictionary", aiden_settings_core::subparsers::parse_dictation_dictionary(dictionary));
    }
    if let Some(vocabulary) = settings.get("dictationVocabulary") {
        runtime.insert("dictationVocabulary", aiden_settings_core::subparsers::parse_dictation_vocabulary(vocabulary));
    }
    if let Some(minutes) = settings.get("localVoiceIdleUnloadMinutes")
        && !minutes.as_f64().is_some_and(|m| m.is_finite() && m.fract() == 0.0 && (0.0..=1440.0).contains(&m))
    {
        runtime.remove("localVoiceIdleUnloadMinutes");
    }
    if let Some(language) = settings.get("voiceLanguage") {
        match aiden_settings_core::subparsers::normalize_language_intent(language) {
            Some(normalized) => {
                runtime.insert("voiceLanguage", Value::from(normalized.as_str()));
            }
            None => {
                runtime.remove("voiceLanguage");
            }
        }
    }
    for key in ["voiceTranslateToEnglish", "voiceTrimSilence", "localVoicePreload"] {
        if settings.get(key).is_some_and(|v| v.as_bool().is_none()) {
            runtime.remove(key);
        }
    }
    if settings.contains_key("assistant") {
        runtime.insert("assistant", Value::Object(assistant_config_from(settings)));
    }
    project_thinking_map(settings, &mut runtime, "googleThinkingByModel", &aiden_provider_prefs::thinking::GOOGLE);
    project_thinking_map(settings, &mut runtime, "codexThinkingByModel", &aiden_provider_prefs::thinking::CODEX);
    project_thinking_map(
        settings,
        &mut runtime,
        "anthropicThinkingByModel",
        &aiden_provider_prefs::thinking::ANTHROPIC,
    );
    if let Some(raw) = settings.get("providerThinkingByModel") {
        match raw.as_object() {
            None => {
                runtime.remove("providerThinkingByModel");
            }
            Some(entries) => {
                let mut providers = Object::new();
                let mut retained = 0usize;
                for (provider_id, models) in entries.iter().take(128) {
                    let Some(models) = models.as_object() else { continue };
                    if provider_id.is_empty() || aiden_config::guards::js_len(provider_id) > 256 {
                        continue;
                    }
                    let mut kept = Object::new();
                    for (model_id, level) in models.iter().take(256) {
                        if retained >= 512 {
                            break;
                        }
                        if model_id.is_empty()
                            || aiden_config::guards::js_len(model_id) > 256
                            || !level
                                .as_str()
                                .is_some_and(aiden_shared::generation_thinking::is_generation_thinking_level)
                        {
                            continue;
                        }
                        kept.insert(model_id.clone(), level.clone());
                        retained += 1;
                    }
                    if !kept.is_empty() {
                        providers.insert(provider_id.clone(), Value::Object(kept));
                    }
                }
                if providers.is_empty() {
                    runtime.remove("providerThinkingByModel");
                } else {
                    runtime.insert("providerThinkingByModel", Value::Object(providers));
                }
            }
        }
    }
    runtime
}

fn strings(list: Vec<String>) -> Value {
    Value::Array(list.into_iter().map(|s| Value::from(s.as_str())).collect())
}
