//! The `settings:set` sub-parsers the Rust port had no home for yet, ported from
//! `renderer/shared/{voice-preferences,voice-language,dictation-preferences,dictation-history,
//! dictation-dictionary,dictation-vocabulary,aiden-live-settings,quick-chat,spending,
//! usage-limits}.ts`. Messages are the TS ones.

use aiden_json::{Object, Value};

use crate::patch::SettingsPatchError;

fn err<T>(message: &str) -> Result<T, SettingsPatchError> {
    Err(SettingsPatchError(message.to_owned()))
}

/// `normalizeLanguageIntent`: `"auto"` or a lowercase BCP-47-ish `xx[-yyyy]` code.
#[must_use]
pub fn normalize_language_intent(value: &Value) -> Option<String> {
    let lower = value.as_str()?.trim().to_lowercase();
    if lower == "auto" {
        return Some(lower);
    }
    let (base, region) = match lower.split_once('-') {
        Some((base, region)) => (base, Some(region)),
        None => (lower.as_str(), None),
    };
    let base_ok = (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_lowercase());
    let region_ok = region
        .is_none_or(|r| (2..=8).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    (base_ok && region_ok).then_some(lower)
}

/// `parseVoicePreferencePatch`.
#[must_use]
pub fn parse_voice_preference_patch(patch: &Object) -> Object {
    let mut out = Object::new();
    if let Some(language) = patch.get("voiceLanguage").and_then(normalize_language_intent) {
        out.insert("voiceLanguage", Value::from(language.as_str()));
    }
    for key in ["voiceTranslateToEnglish", "voiceTrimSilence", "localVoicePreload"] {
        if let Some(value) = patch.get(key).and_then(Value::as_bool) {
            out.insert(key, Value::Bool(value));
        }
    }
    out
}

/// `parseVoiceProviderPatch`'s three outcomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceProviderPatch {
    /// Not in the patch (or not a known choice).
    Unchanged,
    /// `null`: Automatic, the stored choice is removed.
    Automatic,
    /// `openai`, `gemini` or `local`.
    Set(&'static str),
}

/// `parseVoiceProviderPatch`.
#[must_use]
pub fn parse_voice_provider_patch(patch: &Object) -> VoiceProviderPatch {
    match patch.get("voiceProvider") {
        Some(Value::Null) => VoiceProviderPatch::Automatic,
        Some(v) => match v.as_str() {
            Some("openai") => VoiceProviderPatch::Set("openai"),
            Some("gemini") => VoiceProviderPatch::Set("gemini"),
            Some("local") => VoiceProviderPatch::Set("local"),
            _ => VoiceProviderPatch::Unchanged,
        },
        None => VoiceProviderPatch::Unchanged,
    }
}

const ACTIVATION_MODES: [&str; 3] = ["toggle", "hold", "hybrid"];
const LINUX_PASTE_METHODS: [&str; 5] = ["auto", "ctrl-shift-v", "shift-insert", "type", "copy"];
const MAX_IDLE_UNLOAD_MINUTES: f64 = 24.0 * 60.0;

fn is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// `parseDictationPreferencePatch`.
///
/// # Errors
/// An unknown activation mode, idle period or Linux paste method.
pub fn parse_dictation_preference_patch(patch: &Object) -> Result<Object, SettingsPatchError> {
    let mut out = Object::new();
    if let Some(mode) = patch.get("dictationActivationMode") {
        let Some(mode) = mode.as_str().filter(|m| ACTIVATION_MODES.contains(m)) else {
            return err("Invalid dictation activation mode.");
        };
        out.insert("dictationActivationMode", Value::from(mode));
        out.insert("dictationHoldToTalk", Value::Bool(mode != "toggle"));
    } else if let Some(hold) = patch.get("dictationHoldToTalk").and_then(Value::as_bool) {
        out.insert("dictationHoldToTalk", Value::Bool(hold));
    }
    if let Some(minutes) = patch.get("localVoiceIdleUnloadMinutes") {
        match minutes.as_f64() {
            Some(m) if is_integer(m) && (0.0..=MAX_IDLE_UNLOAD_MINUTES).contains(&m) => {
                out.insert("localVoiceIdleUnloadMinutes", Value::Number(m));
            }
            _ => return err("Invalid on-device model idle period."),
        }
    }
    if let Some(method) = patch.get("dictationLinuxPasteMethod") {
        let Some(method) = method.as_str().filter(|m| LINUX_PASTE_METHODS.contains(m)) else {
            return err("Invalid Linux paste method.");
        };
        out.insert("dictationLinuxPasteMethod", Value::from(method));
    }
    Ok(out)
}

const HISTORY_RETENTIONS: [&str; 5] = ["off", "1d", "7d", "30d", "90d"];
const HISTORY_AUDIO: [&str; 3] = ["none", "failed", "all"];

/// `parseDictationHistoryPatch`.
///
/// # Errors
/// An unknown retention or audio policy.
pub fn parse_dictation_history_patch(patch: &Object) -> Result<Object, SettingsPatchError> {
    let mut out = Object::new();
    if let Some(v) = patch.get("dictationHistoryRetention") {
        let Some(v) = v.as_str().filter(|s| HISTORY_RETENTIONS.contains(s)) else {
            return err("Invalid dictation history retention.");
        };
        out.insert("dictationHistoryRetention", Value::from(v));
    }
    if let Some(v) = patch.get("dictationHistoryAudio") {
        let Some(v) = v.as_str().filter(|s| HISTORY_AUDIO.contains(s)) else {
            return err("Invalid dictation history audio setting.");
        };
        out.insert("dictationHistoryAudio", Value::from(v));
    }
    Ok(out)
}

const DICTIONARY_MAX_ENTRIES: usize = 200;
const DICTIONARY_MAX_TERM_LENGTH: usize = 100;
const VOCABULARY_MAX_TERMS: usize = 100;
const VOCABULARY_MAX_TERM_LENGTH: usize = 48;

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn clean_dictionary_term(value: &Value) -> Option<String> {
    let collapsed = collapse_whitespace(value.as_str()?);
    (js_length(&collapsed) <= DICTIONARY_MAX_TERM_LENGTH).then_some(collapsed)
}

/// `parseDictationDictionary`: invalid rows dropped, later duplicates ignored, bounded.
#[must_use]
pub fn parse_dictation_dictionary(value: &Value) -> Value {
    let Some(items) = value.as_array() else { return Value::Array(Vec::new()) };
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for raw in items {
        if entries.len() >= DICTIONARY_MAX_ENTRIES {
            break;
        }
        let Some(record) = raw.as_object() else { continue };
        let from = record.get("from").and_then(clean_dictionary_term);
        let to = match record.get("to") {
            None => Some(String::new()),
            Some(v) => clean_dictionary_term(v),
        };
        let (Some(from), Some(to)) = (from, to) else { continue };
        if from.is_empty() || !seen.insert(from.to_lowercase()) {
            continue;
        }
        let mut entry = Object::new();
        entry.insert("from", Value::from(from.as_str()));
        entry.insert("to", Value::from(to.as_str()));
        entries.push(Value::Object(entry));
    }
    Value::Array(entries)
}

fn clean_vocabulary_term(value: &Value) -> Option<String> {
    let text: String =
        value.as_str()?.chars().map(|c| if c.is_control() || is_format_char(c) { ' ' } else { c }).collect();
    let collapsed = collapse_whitespace(&text);
    (!collapsed.is_empty() && js_length(&collapsed) <= VOCABULARY_MAX_TERM_LENGTH).then_some(collapsed)
}

/// Unicode general category Cf (the format characters the TS `\p{Cf}` strips).
fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD
        | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// `parseDictationVocabulary`: invalid and duplicate terms dropped, bounded.
#[must_use]
pub fn parse_dictation_vocabulary(value: &Value) -> Value {
    let Some(items) = value.as_array() else { return Value::Array(Vec::new()) };
    let mut seen = std::collections::HashSet::new();
    let mut terms = Vec::new();
    for raw in items {
        if terms.len() >= VOCABULARY_MAX_TERMS {
            break;
        }
        let Some(term) = clean_vocabulary_term(raw) else { continue };
        if seen.insert(term.to_lowercase()) {
            terms.push(Value::from(term.as_str()));
        }
    }
    Value::Array(terms)
}

/// `AIDEN_LIVE_VOICES` ids.
pub const AIDEN_LIVE_VOICES: [&str; 30] = [
    "Puck",
    "Kore",
    "Charon",
    "Aoede",
    "Zephyr",
    "Fenrir",
    "Leda",
    "Orus",
    "Callirrhoe",
    "Autonoe",
    "Enceladus",
    "Iapetus",
    "Umbriel",
    "Algieba",
    "Despina",
    "Erinome",
    "Algenib",
    "Rasalgethi",
    "Laomedeia",
    "Achernar",
    "Alnilam",
    "Schedar",
    "Gacrux",
    "Pulcherrima",
    "Achird",
    "Zubenelgenubi",
    "Vindemiatrix",
    "Sadachbia",
    "Sadaltager",
    "Sulafat",
];
const AIDEN_LIVE_SPEEDS: [f64; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];
const AIDEN_LIVE_BOOLEAN_KEYS: [&str; 4] =
    ["aidenLiveChatAccess", "aidenLiveChatAccessNoticeShown", "aidenLiveVoiceApprovals", "aidenLiveAppControl"];

/// `parseAidenLiveSettingsPatch`.
///
/// # Errors
/// A wrong type or an unknown voice, speed or colour choice.
pub fn parse_aiden_live_settings_patch(patch: &Object) -> Result<Object, SettingsPatchError> {
    let mut out = Object::new();
    if let Some(v) = patch.get("aidenLiveVoice") {
        let Some(voice) = v.as_str().filter(|s| AIDEN_LIVE_VOICES.contains(s)) else {
            return err("Invalid Aiden Live voice.");
        };
        out.insert("aidenLiveVoice", Value::from(voice));
    }
    if let Some(v) = patch.get("aidenLiveSpeed") {
        let Some(speed) = v.as_f64().filter(|s| AIDEN_LIVE_SPEEDS.contains(s)) else {
            return err("Invalid Aiden Live speed.");
        };
        out.insert("aidenLiveSpeed", Value::Number(speed));
    }
    if let Some(v) = patch.get("aidenLiveRibbonColors") {
        let Some(colors) = v.as_str().filter(|s| *s == "spectrum" || *s == "accent") else {
            return err("Invalid Aiden Live ribbon colours.");
        };
        out.insert("aidenLiveRibbonColors", Value::from(colors));
    }
    for key in AIDEN_LIVE_BOOLEAN_KEYS {
        if let Some(v) = patch.get(key) {
            let Some(b) = v.as_bool() else { return err("Invalid Aiden Live setting.") };
            out.insert(key, Value::Bool(b));
        }
    }
    Ok(out)
}

/// `QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES`.
pub const QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES: [&str; 3] = ["ephemeral", "noWorkspace", "lastWorkspace"];

/// `USAGE_LIMIT_WAIT_HOURS`.
pub const USAGE_LIMIT_WAIT_HOURS: [f64; 5] = [0.0, 1.0, 6.0, 12.0, 24.0];

/// `isUsageLimitWaitHours`.
#[must_use]
pub fn is_usage_limit_wait_hours(value: &Value) -> bool {
    value.as_f64().is_some_and(|h| USAGE_LIMIT_WAIT_HOURS.contains(&h))
}

/// `SPENDING_LIMIT_MAX_USD`.
pub const SPENDING_LIMIT_MAX_USD: f64 = 100_000.0;
const SPENDING_MONTH_START_DAY_MAX: f64 = 28.0;

/// `parseSpendingLimitUsd`: more than zero, at most the maximum, whole cents.
#[must_use]
pub fn parse_spending_limit_usd(value: &Value) -> Option<f64> {
    let v = value.as_f64().filter(|v| v.is_finite() && *v > 0.0 && *v <= SPENDING_LIMIT_MAX_USD)?;
    // `Math.round` rounds half up.
    let cents = (v * 100.0 + 0.5).floor();
    (cents > 0.0).then_some(cents / 100.0)
}

/// `parseSpendingLimitsSettings`: strict; `None` refuses the whole value.
#[must_use]
pub fn parse_spending_limits_settings(value: &Value) -> Option<Value> {
    let input = value.as_object()?;
    const ALLOWED: [&str; 4] = ["chatUsd", "botMonthUsd", "routineRunUsd", "monthStartDay"];
    if input.iter().any(|(key, _)| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    let mut out = Object::new();
    for key in ["chatUsd", "botMonthUsd", "routineRunUsd"] {
        if let Some(raw) = input.get(key) {
            out.insert(key, Value::Number(parse_spending_limit_usd(raw)?));
        }
    }
    if let Some(day) = input.get("monthStartDay") {
        let day = day.as_f64().filter(|d| is_integer(*d) && (1.0..=SPENDING_MONTH_START_DAY_MAX).contains(d))?;
        out.insert("monthStartDay", Value::Number(day));
    }
    Some(Value::Object(out))
}
