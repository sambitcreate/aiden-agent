//! Ported from renderer/shared/aiden-live-settings.test.ts (implementation: `renderer/shared/aiden-live-settings.ts`)

use aiden_json::{Object, Value};

/// Gemini Live's prebuilt voices with their character.
pub const AIDEN_LIVE_VOICES: &[(&str, &str)] = &[
    ("Puck", "Upbeat"),
    ("Kore", "Firm"),
    ("Charon", "Informative"),
    ("Aoede", "Breezy"),
    ("Zephyr", "Bright"),
    ("Fenrir", "Excitable"),
    ("Leda", "Youthful"),
    ("Orus", "Firm"),
    ("Callirrhoe", "Easy-going"),
    ("Autonoe", "Bright"),
    ("Enceladus", "Breathy"),
    ("Iapetus", "Clear"),
    ("Umbriel", "Easy-going"),
    ("Algieba", "Smooth"),
    ("Despina", "Smooth"),
    ("Erinome", "Clear"),
    ("Algenib", "Gravelly"),
    ("Rasalgethi", "Informative"),
    ("Laomedeia", "Upbeat"),
    ("Achernar", "Soft"),
    ("Alnilam", "Firm"),
    ("Schedar", "Even"),
    ("Gacrux", "Mature"),
    ("Pulcherrima", "Forward"),
    ("Achird", "Friendly"),
    ("Zubenelgenubi", "Casual"),
    ("Vindemiatrix", "Gentle"),
    ("Sadachbia", "Lively"),
    ("Sadaltager", "Knowledgeable"),
    ("Sulafat", "Warm"),
];

/// Live's voice when the user has not picked one.
pub const AIDEN_LIVE_DEFAULT_VOICE: &str = "Puck";
/// Playback speeds offered in the ribbon menu.
pub const AIDEN_LIVE_SPEEDS: &[f64] = &[0.75, 1.0, 1.25, 1.5, 2.0];

/// Ribbon colour choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidenLiveRibbonColors {
    /// Accent-derived spectrum.
    Spectrum,
    /// Theme accent only.
    Accent,
}

/// Resolved Aiden Live preferences.
#[derive(Clone, Debug, PartialEq)]
pub struct AidenLivePreferences {
    /// Voice id.
    pub voice: String,
    /// Playback speed.
    pub speed: f64,
    /// Ribbon colours.
    pub ribbon_colors: AidenLiveRibbonColors,
    /// Live may read/send/stop/find/start chats.
    pub chat_access: bool,
    /// The one-time notice was shown.
    pub chat_access_notice_shown: bool,
    /// Approvals in the open chat can be answered by voice.
    pub voice_approvals: bool,
    /// Live may act in Aiden's own window.
    pub app_control: bool,
}

/// The AppSettings fields these preferences live in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AidenLiveSettingsFields {
    /// `aidenLiveVoice`.
    pub aiden_live_voice: Option<String>,
    /// `aidenLiveSpeed`.
    pub aiden_live_speed: Option<f64>,
    /// `aidenLiveRibbonColors`.
    pub aiden_live_ribbon_colors: Option<AidenLiveRibbonColors>,
    /// `aidenLiveChatAccess`.
    pub aiden_live_chat_access: Option<bool>,
    /// `aidenLiveChatAccessNoticeShown`.
    pub aiden_live_chat_access_notice_shown: Option<bool>,
    /// `aidenLiveVoiceApprovals`.
    pub aiden_live_voice_approvals: Option<bool>,
    /// `aidenLiveAppControl`.
    pub aiden_live_app_control: Option<bool>,
}

impl AidenLiveSettingsFields {
    /// Serializes only the fields that are present.
    pub fn to_object(&self) -> Object {
        let mut object = Object::new();
        if let Some(voice) = &self.aiden_live_voice {
            object.insert("aidenLiveVoice", Value::from(voice.as_str()));
        }
        if let Some(speed) = self.aiden_live_speed {
            object.insert("aidenLiveSpeed", Value::from(speed));
        }
        if let Some(colors) = self.aiden_live_ribbon_colors {
            object.insert(
                "aidenLiveRibbonColors",
                Value::from(match colors {
                    AidenLiveRibbonColors::Spectrum => "spectrum",
                    AidenLiveRibbonColors::Accent => "accent",
                }),
            );
        }
        if let Some(value) = self.aiden_live_chat_access {
            object.insert("aidenLiveChatAccess", Value::from(value));
        }
        if let Some(value) = self.aiden_live_chat_access_notice_shown {
            object.insert("aidenLiveChatAccessNoticeShown", Value::from(value));
        }
        if let Some(value) = self.aiden_live_voice_approvals {
            object.insert("aidenLiveVoiceApprovals", Value::from(value));
        }
        if let Some(value) = self.aiden_live_app_control {
            object.insert("aidenLiveAppControl", Value::from(value));
        }
        object
    }
}

/// Whether a value is one of the offered voice ids.
pub fn is_aiden_live_voice(value: &Value) -> bool {
    value.as_str().is_some_and(|voice| AIDEN_LIVE_VOICES.iter().any(|(id, _)| *id == voice))
}

/// Whether a value is one of the offered speeds.
pub fn is_aiden_live_speed(value: &Value) -> bool {
    value.as_f64().is_some_and(|speed| AIDEN_LIVE_SPEEDS.contains(&speed))
}

/// Whether a value is a ribbon colour choice.
pub fn is_aiden_live_ribbon_colors(value: &Value) -> bool {
    matches!(value.as_str(), Some("spectrum" | "accent"))
}

fn ribbon_colors(value: Option<&Value>) -> Option<AidenLiveRibbonColors> {
    match value.and_then(Value::as_str) {
        Some("spectrum") => Some(AidenLiveRibbonColors::Spectrum),
        Some("accent") => Some(AidenLiveRibbonColors::Accent),
        _ => None,
    }
}

/// Reads stored settings (as a JSON object, or None) into preferences.
pub fn aiden_live_preferences(settings: Option<&Object>) -> AidenLivePreferences {
    let field = |key: &str| settings.and_then(|object| object.get(key));
    let voice = field("aidenLiveVoice")
        .filter(|value| is_aiden_live_voice(value))
        .and_then(Value::as_str)
        .unwrap_or(AIDEN_LIVE_DEFAULT_VOICE)
        .to_owned();
    let speed =
        field("aidenLiveSpeed").filter(|value| is_aiden_live_speed(value)).and_then(Value::as_f64).unwrap_or(1.0);
    let ribbon_colors = ribbon_colors(field("aidenLiveRibbonColors")).unwrap_or(AidenLiveRibbonColors::Spectrum);
    let _boolean = |key: &str, default: bool| match field(key).and_then(Value::as_bool) {
        Some(value) => value,
        None => default,
    };
    AidenLivePreferences {
        voice,
        speed,
        ribbon_colors,
        chat_access: field("aidenLiveChatAccess").and_then(Value::as_bool).unwrap_or(true),
        chat_access_notice_shown: field("aidenLiveChatAccessNoticeShown").and_then(Value::as_bool).unwrap_or(false),
        voice_approvals: field("aidenLiveVoiceApprovals").and_then(Value::as_bool).unwrap_or(true),
        app_control: field("aidenLiveAppControl").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// Reads preferences from typed fields (as the settings parser has them).
pub fn aiden_live_preferences_from_fields(settings: &AidenLiveSettingsFields) -> AidenLivePreferences {
    aiden_live_preferences(Some(&settings.to_object()))
}

/// Validates a settings patch's Live fields; returns only present fields.
pub fn parse_aiden_live_settings_patch(patch: &Object) -> Result<AidenLiveSettingsFields, String> {
    let mut next = AidenLiveSettingsFields::default();
    if let Some(value) = patch.get("aidenLiveVoice") {
        if !is_aiden_live_voice(value) {
            return Err("Invalid Aiden Live voice.".to_owned());
        }
        next.aiden_live_voice = value.as_str().map(str::to_owned);
    }
    if let Some(value) = patch.get("aidenLiveSpeed") {
        if !is_aiden_live_speed(value) {
            return Err("Invalid Aiden Live speed.".to_owned());
        }
        next.aiden_live_speed = value.as_f64();
    }
    if let Some(value) = patch.get("aidenLiveRibbonColors") {
        match ribbon_colors(Some(value)) {
            Some(colors) => next.aiden_live_ribbon_colors = Some(colors),
            None => return Err("Invalid Aiden Live ribbon colours.".to_owned()),
        }
    }
    for (key, slot) in [
        ("aidenLiveChatAccess", &mut next.aiden_live_chat_access),
        ("aidenLiveChatAccessNoticeShown", &mut next.aiden_live_chat_access_notice_shown),
        ("aidenLiveVoiceApprovals", &mut next.aiden_live_voice_approvals),
        ("aidenLiveAppControl", &mut next.aiden_live_app_control),
    ] {
        if let Some(value) = patch.get(key) {
            match value.as_bool() {
                Some(boolean) => *slot = Some(boolean),
                None => return Err("Invalid Aiden Live setting.".to_owned()),
            }
        }
    }
    Ok(next)
}
