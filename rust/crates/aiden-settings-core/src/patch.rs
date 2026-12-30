//! `parseSettingsPatch` (`main/handlers/settings-patch.ts`): validates the renderer's
//! `settings:set` patch into the `AppSettings` fields it may change, in the same order, so the
//! first invalid field checked is the one reported.
//!
//! Three field kinds, as in TS: `strict` (a present but invalid value is an error), `lenient`
//! (an invalid value is ignored) and `present` (a present value goes through a parser that
//! errors on its own). Sub-parsers the Rust port already has are reused (approvals, model
//! preferences, Agent Slider, compaction, appearance); the voice, dictation, Live, Quick Chat,
//! spending and usage-limit parsers live in [`crate::subparsers`].

use aiden_core::Platform;
use aiden_json::{Object, Value};

use crate::subparsers;

/// A rejected patch; the message is the one the TS handler throws.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsPatchError(pub String);

impl SettingsPatchError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// `ParsedSettingsPatch`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedSettingsPatch {
    /// The accepted values, in the order TS assigns them.
    pub settings: Object,
    /// Keys the patch clears (TS assigns an own `undefined`: `voiceProvider: null` means
    /// Automatic, `lastThinkingLevel: null` clears the new-chat level).
    pub removed: Vec<&'static str>,
    /// The patch asks to change the approval mode.
    pub approval_mode_changed: bool,
}

const APP_CONTROL_POLICIES: [&str; 3] = ["disabled", "ask", "safe"];

struct Parser<'p> {
    p: &'p Object,
    next: ParsedSettingsPatch,
}

impl Parser<'_> {
    fn set(&mut self, key: &str, value: Value) {
        self.next.removed.retain(|k| *k != key);
        self.next.settings.insert(key, value);
    }

    fn remove(&mut self, key: &'static str) {
        self.next.settings.remove(key);
        if !self.next.removed.contains(&key) {
            self.next.removed.push(key);
        }
    }

    fn strict(
        &mut self,
        key: &str,
        parse: impl Fn(&Value) -> Option<Value>,
        message: &str,
    ) -> Result<(), SettingsPatchError> {
        let Some(raw) = self.p.get(key) else { return Ok(()) };
        let value = parse(raw).ok_or_else(|| SettingsPatchError::new(message))?;
        self.set(key, value);
        Ok(())
    }

    fn lenient(&mut self, key: &str, parse: impl Fn(&Value) -> Option<Value>) {
        if let Some(value) = self.p.get(key).and_then(parse) {
            self.set(key, value);
        }
    }

    fn present(
        &mut self,
        key: &str,
        parse: impl Fn(&Value) -> Result<Value, SettingsPatchError>,
    ) -> Result<(), SettingsPatchError> {
        if let Some(raw) = self.p.get(key) {
            let value = parse(raw)?;
            self.set(key, value);
        }
        Ok(())
    }

    fn assign(&mut self, fields: Object) {
        for (key, value) in fields.iter() {
            self.set(key, value.clone());
        }
    }
}

fn as_boolean(value: &Value) -> Option<Value> {
    value.as_bool().map(Value::Bool)
}

fn as_text(value: &Value) -> Option<Value> {
    value.as_str().map(Value::from)
}

/// `parseSettingsPatch(patch, platform)`. `None` is a missing argument (`undefined`).
///
/// # Errors
/// The first invalid strict or present field, with its TS message.
pub fn parse_settings_patch(
    patch: Option<&Value>,
    platform: Platform,
) -> Result<ParsedSettingsPatch, SettingsPatchError> {
    let Some(p) = patch.and_then(Value::as_object) else {
        return Err(SettingsPatchError::new("Invalid settings patch."));
    };
    let patch_value = patch.cloned().unwrap_or(Value::Null);
    let mut x = Parser { p, next: ParsedSettingsPatch::default() };

    x.strict("remoteAppControlsEnabled", as_boolean, "Invalid paired controls setting.")?;
    x.strict(
        "appControlPolicy",
        |v| v.as_str().filter(|s| APP_CONTROL_POLICIES.contains(s)).map(Value::from),
        "Invalid app controls policy.",
    )?;
    x.lenient("lastProviderId", as_text);
    x.lenient("lastModel", as_text);
    match aiden_composer_core::agent_slider::parse_agent_slider_settings_patch(p) {
        Ok(None) => {}
        Ok(Some(None)) => x.remove("lastThinkingLevel"),
        Ok(Some(Some(level))) => x.set("lastThinkingLevel", Value::from(level.as_str())),
        Err(error) => return Err(SettingsPatchError::new(error.0)),
    }
    x.lenient("lastWorkspaceId", |v| {
        v.as_str().filter(|s| s.encode_utf16().count() <= 256 && !s.contains('\0')).map(Value::from)
    });
    x.lenient("exaEnabled", as_boolean);
    match subparsers::parse_voice_provider_patch(p) {
        subparsers::VoiceProviderPatch::Unchanged => {}
        subparsers::VoiceProviderPatch::Automatic => x.remove("voiceProvider"),
        subparsers::VoiceProviderPatch::Set(choice) => x.set("voiceProvider", Value::from(choice)),
    }
    x.lenient("voiceModel", as_text);
    x.lenient("localVoiceModel", as_text);
    x.lenient("shortcutEnabled", as_boolean);
    x.lenient("shortcutAccelerator", as_text);
    x.lenient("dictationEnabled", as_boolean);
    x.assign(subparsers::parse_dictation_preference_patch(p)?);
    x.assign(subparsers::parse_voice_preference_patch(p));
    x.present("dictationDictionary", |v| Ok(subparsers::parse_dictation_dictionary(v)))?;
    x.present("dictationVocabulary", |v| Ok(subparsers::parse_dictation_vocabulary(v)))?;
    x.lenient("dictationSilenceStop", as_boolean);
    x.lenient("dictationCleanup", as_boolean);
    x.lenient("dictationSounds", as_boolean);
    x.assign(subparsers::parse_dictation_history_patch(p)?);
    x.lenient("showLocalModelReasoning", as_boolean);
    x.strict(
        "compactionEngine",
        |v| aiden_generation_core::compaction::is_compaction_engine(Some(v)).then(|| v.clone()),
        "Invalid compaction engine.",
    )?;
    x.present("compactionModelOverrides", |v| {
        let parsed = aiden_generation_core::compaction::parse_compaction_model_overrides(v)
            .map_err(|e| SettingsPatchError::new(e.0))?;
        let mut out = Object::new();
        for (key, budget) in &parsed {
            let mut entry = Object::new();
            if let Some(reserve) = budget.reserve_tokens {
                entry.insert("reserveTokens", Value::Number(reserve));
            }
            if let Some(keep) = budget.keep_recent_tokens {
                entry.insert("keepRecentTokens", Value::Number(keep));
            }
            out.insert(key.clone(), Value::Object(entry));
        }
        Ok(Value::Object(out))
    })?;
    x.strict("longPromptCacheRetention", as_boolean, "Invalid prompt cache lifetime setting.")?;
    x.strict("cacheWarmingEnabled", as_boolean, "Invalid cache warming setting.")?;
    x.strict(
        "usageLimitWaitHours",
        |v| subparsers::is_usage_limit_wait_hours(v).then(|| v.clone()),
        "Invalid usage limit wait setting.",
    )?;
    // The legacy switch is no longer offered; it can only be turned off.
    x.strict(
        "botRoutinesGoAhead",
        |v| (v == &Value::Bool(false)).then_some(Value::Bool(false)),
        "Invalid Bot routines setting.",
    )?;
    let approval =
        aiden_approvals::approval_mode::parse_approval_settings_patch(&patch_value).map_err(SettingsPatchError::new)?;
    if let Some(mode) = approval.approval_mode {
        x.set("approvalMode", Value::from(mode.as_str()));
    }
    if approval.approval_changes_seen {
        x.set("approvalChangesSeen", Value::Bool(true));
    }
    match &approval.approval_model {
        None => {}
        Some(None) => x.remove("approvalModel"),
        Some(Some((provider, model))) => {
            let mut o = Object::new();
            o.insert("providerId", Value::from(provider.as_str()));
            o.insert("model", Value::from(model.as_str()));
            x.set("approvalModel", Value::Object(o));
        }
    }
    x.strict("botMessaging", as_boolean, "Invalid Bot messaging setting.")?;
    x.strict("childChats", as_boolean, "Invalid started chats setting.")?;
    x.strict("spendingLimits", subparsers::parse_spending_limits_settings, "Invalid spending limits.")?;
    x.lenient("memoryEnabled", as_boolean);
    x.strict("computerUseAlwaysAllow", as_boolean, "Invalid Computer Use setting.")?;
    x.strict("aidenLiveEnabled", as_boolean, "Invalid Aiden Live setting.")?;
    x.strict("aidenLiveButtonVisible", as_boolean, "Invalid Aiden Live setting.")?;
    x.strict(
        "quickChatDefaultPersistence",
        |v| v.as_str().filter(|s| subparsers::QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES.contains(s)).map(Value::from),
        "Invalid Quick Chat default mode.",
    )?;
    x.strict("quickChatKeepOpenOnBlur", as_boolean, "Invalid Quick Chat blur setting.")?;
    x.strict("botBubblesEnabled", as_boolean, "Invalid Bot bubbles setting.")?;
    x.strict("botBubblesFloatOverApps", as_boolean, "Invalid Bot bubbles setting.")?;
    x.strict("notificationPreviews", as_boolean, "Invalid notification previews setting.")?;
    x.assign(subparsers::parse_aiden_live_settings_patch(p)?);
    x.strict("skillsEnabled", as_boolean, "Invalid skills enabled setting.")?;
    x.lenient("dictationAccelerator", as_text);
    x.lenient("chatTitleProviderId", |v| {
        v.as_str()
            .filter(|s| {
                *s == "automatic"
                    || (*s == "apple-foundation-models" && platform == Platform::MacOs)
                    || *s == "chat-model"
            })
            .map(Value::from)
    });
    x.present("appearance", |v| {
        aiden_theme::parse_strict(v)
            .map(|config| aiden_theme::preserve_unknown_appearance_fields(Some(v), config.to_value()))
            .map_err(|e| SettingsPatchError::new(e.to_string()))
    })?;
    let prefs = aiden_provider_prefs::model_preferences::parse_model_preferences_patch(p)
        .map_err(|e| SettingsPatchError::new(e.0))?;
    x.assign(prefs.to_object());

    x.next.approval_mode_changed = approval.approval_mode.is_some();
    Ok(x.next)
}
