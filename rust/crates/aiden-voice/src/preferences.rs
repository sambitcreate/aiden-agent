//! Dictation preferences (`renderer/shared/dictation-preferences.ts`).

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// How the global dictation shortcut starts and stops a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationActivationMode {
    /// Press to start, press again to stop.
    Toggle,
    /// Hold while speaking, release to stop.
    Hold,
    /// Quick tap latches like toggle; longer hold is push-to-talk.
    Hybrid,
}

impl DictationActivationMode {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Hold => "hold",
            Self::Hybrid => "hybrid",
        }
    }

    /// Parse from string representation.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "toggle" => Some(Self::Toggle),
            "hold" => Some(Self::Hold),
            "hybrid" => Some(Self::Hybrid),
            _ => None,
        }
    }
}

/// A press shorter than this in hybrid mode is a tap and latches recording on.
pub const HYBRID_TAP_THRESHOLD_MS: u64 = 300;

/// Resolve the effective activation mode.
#[must_use]
pub fn resolve_dictation_activation_mode(settings: &Object, release_capable: bool) -> DictationActivationMode {
    if !release_capable || settings.get("dictationHoldToTalk") != Some(&Value::Bool(true)) {
        return DictationActivationMode::Toggle;
    }
    if settings.get("dictationActivationMode").and_then(Value::as_str) == Some("hybrid") {
        DictationActivationMode::Hybrid
    } else {
        DictationActivationMode::Hold
    }
}

/// How a finished dictation reaches the focused app on Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DictationLinuxPasteMethod {
    /// Put on clipboard and send Ctrl+V.
    #[serde(rename = "auto")]
    Auto,
    /// Ctrl+Shift+V (terminals).
    #[serde(rename = "ctrl-shift-v")]
    CtrlShiftV,
    /// Shift+Insert (also offered on primary selection).
    #[serde(rename = "shift-insert")]
    ShiftInsert,
    /// Super+V (Omarchy and other universal-paste setups).
    #[serde(rename = "super-v")]
    SuperV,
    /// Type with a keystroke tool, leaving clipboard alone.
    #[serde(rename = "type")]
    Type,
    /// Copy only.
    #[serde(rename = "copy")]
    Copy,
}

impl DictationLinuxPasteMethod {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::CtrlShiftV => "ctrl-shift-v",
            Self::ShiftInsert => "shift-insert",
            Self::SuperV => "super-v",
            Self::Type => "type",
            Self::Copy => "copy",
        }
    }

    /// Parse from string representation.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "ctrl-shift-v" => Some(Self::CtrlShiftV),
            "shift-insert" => Some(Self::ShiftInsert),
            "super-v" => Some(Self::SuperV),
            "type" => Some(Self::Type),
            "copy" => Some(Self::Copy),
            _ => None,
        }
    }
}

/// Default Linux paste method.
pub const DEFAULT_DICTATION_LINUX_PASTE_METHOD: DictationLinuxPasteMethod = DictationLinuxPasteMethod::Auto;

/// Saved Linux paste method, or `Auto` when absent/unknown.
#[must_use]
pub fn resolve_dictation_linux_paste_method(value: Option<&Value>) -> DictationLinuxPasteMethod {
    value
        .and_then(Value::as_str)
        .and_then(DictationLinuxPasteMethod::parse)
        .unwrap_or(DEFAULT_DICTATION_LINUX_PASTE_METHOD)
}

/// Choices offered for unloading an idle on-device model, in minutes; 0 = never.
pub const LOCAL_VOICE_IDLE_UNLOAD_CHOICES: [u64; 7] = [0, 2, 5, 10, 15, 30, 60];
/// Default idle unload period in minutes.
pub const DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES: u64 = 10;
const MAX_IDLE_UNLOAD_MINUTES: f64 = 24.0 * 60.0;

/// Whether a JSON value is a valid integer idle-unload duration in minutes.
#[must_use]
pub fn is_local_voice_idle_unload_minutes(value: &Value) -> bool {
    value.as_f64().is_some_and(|v| v.is_finite() && v.fract() == 0.0 && (0.0..=MAX_IDLE_UNLOAD_MINUTES).contains(&v))
}

/// Milliseconds before an idle model is unloaded, or `None` to keep it loaded.
#[must_use]
pub fn local_voice_idle_unload_ms(value: Option<&Value>) -> Option<u64> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let minutes = value
        .filter(|v| is_local_voice_idle_unload_minutes(v))
        .and_then(Value::as_f64)
        .map_or(DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES, |v| v as u64);
    (minutes != 0).then_some(minutes * 60_000)
}

/// Validate the activation-mode, idle-unload and Linux paste fields of an untrusted settings patch.
///
/// # Errors
/// Returns an error message when a field has an invalid value.
pub fn parse_dictation_preference_patch(patch: &Object) -> Result<Object, String> {
    let mut out = Object::new();
    if let Some(mode) = patch.get("dictationActivationMode") {
        let Some(mode) = mode.as_str().and_then(DictationActivationMode::parse) else {
            return Err("Invalid dictation activation mode.".into());
        };
        out.insert("dictationActivationMode", Value::from(mode.as_str()));
        out.insert("dictationHoldToTalk", Value::Bool(mode != DictationActivationMode::Toggle));
    } else if let Some(hold) = patch.get("dictationHoldToTalk").and_then(Value::as_bool) {
        out.insert("dictationHoldToTalk", Value::Bool(hold));
    }
    if let Some(minutes) = patch.get("localVoiceIdleUnloadMinutes") {
        if !is_local_voice_idle_unload_minutes(minutes) {
            return Err("Invalid on-device model idle period.".into());
        }
        out.insert("localVoiceIdleUnloadMinutes", minutes.clone());
    }
    if let Some(method) = patch.get("dictationLinuxPasteMethod") {
        let Some(method) = method.as_str().and_then(DictationLinuxPasteMethod::parse) else {
            return Err("Invalid Linux paste method.".into());
        };
        out.insert("dictationLinuxPasteMethod", Value::from(method.as_str()));
    }
    Ok(out)
}
