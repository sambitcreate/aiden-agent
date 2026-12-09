//! Dictation history policy and record shapes (`renderer/shared/dictation-history.ts`).

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// How long finished and failed dictations stay in History. `Off` keeps nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DictationHistoryRetention {
    /// Keep nothing.
    #[serde(rename = "off")]
    Off,
    /// 1 day.
    #[serde(rename = "1d")]
    OneDay,
    /// 7 days (default).
    #[serde(rename = "7d")]
    SevenDays,
    /// 30 days.
    #[serde(rename = "30d")]
    ThirtyDays,
    /// 90 days.
    #[serde(rename = "90d")]
    NinetyDays,
}

impl DictationHistoryRetention {
    /// Canonical string wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::OneDay => "1d",
            Self::SevenDays => "7d",
            Self::ThirtyDays => "30d",
            Self::NinetyDays => "90d",
        }
    }

    /// Parse from string wire value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "1d" => Some(Self::OneDay),
            "7d" => Some(Self::SevenDays),
            "30d" => Some(Self::ThirtyDays),
            "90d" => Some(Self::NinetyDays),
            _ => None,
        }
    }
}

/// Which recordings History keeps beside their text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DictationHistoryAudioPolicy {
    /// Never keep audio.
    #[serde(rename = "none")]
    None,
    /// Keep audio only for failed dictations (default).
    #[serde(rename = "failed")]
    Failed,
    /// Keep audio for every dictation.
    #[serde(rename = "all")]
    All,
}

impl DictationHistoryAudioPolicy {
    /// Canonical string wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Failed => "failed",
            Self::All => "all",
        }
    }

    /// Parse from string wire value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "failed" => Some(Self::Failed),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// Default history retention window.
pub const DEFAULT_DICTATION_HISTORY_RETENTION: DictationHistoryRetention = DictationHistoryRetention::SevenDays;
/// Default audio retention policy.
pub const DEFAULT_DICTATION_HISTORY_AUDIO: DictationHistoryAudioPolicy = DictationHistoryAudioPolicy::Failed;
/// Maximum number of history entries retained.
pub const DICTATION_HISTORY_MAX_ENTRIES: usize = 500;
/// Maximum total audio bytes retained on disk (1 GiB).
pub const DICTATION_HISTORY_MAX_AUDIO_BYTES: u64 = 1024 * 1024 * 1024;
/// Maximum single audio upload from pill to main (64 MiB).
pub const DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How long an unstarred entry may stay in milliseconds, or `None` when History is off.
#[must_use]
pub const fn dictation_history_retention_ms(retention: DictationHistoryRetention) -> Option<u64> {
    match retention {
        DictationHistoryRetention::Off => None,
        DictationHistoryRetention::OneDay => Some(DAY_MS),
        DictationHistoryRetention::SevenDays => Some(7 * DAY_MS),
        DictationHistoryRetention::ThirtyDays => Some(30 * DAY_MS),
        DictationHistoryRetention::NinetyDays => Some(90 * DAY_MS),
    }
}

/// Effective history policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DictationHistoryPolicy {
    /// Retention window.
    pub retention: DictationHistoryRetention,
    /// Audio storage policy.
    pub audio: DictationHistoryAudioPolicy,
}

/// Stored settings with unknown or missing values read as the defaults.
#[must_use]
pub fn resolve_dictation_history_policy(settings: &Object) -> DictationHistoryPolicy {
    let retention = settings
        .get("dictationHistoryRetention")
        .and_then(Value::as_str)
        .and_then(DictationHistoryRetention::parse)
        .unwrap_or(DEFAULT_DICTATION_HISTORY_RETENTION);
    let audio = settings
        .get("dictationHistoryAudio")
        .and_then(Value::as_str)
        .and_then(DictationHistoryAudioPolicy::parse)
        .unwrap_or(DEFAULT_DICTATION_HISTORY_AUDIO);
    DictationHistoryPolicy { retention, audio }
}

/// What the pill should hand to main for this policy, or `None` when History is off.
#[must_use]
pub const fn dictation_history_capture(policy: DictationHistoryPolicy) -> Option<DictationHistoryAudioPolicy> {
    match policy.retention {
        DictationHistoryRetention::Off => None,
        _ => Some(policy.audio),
    }
}

/// Outcome of a dictation attempt for deciding whether to attach audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationOutcomeKind {
    /// Dictation produced text.
    Result,
    /// Dictation failed with an error.
    Error,
}

/// Whether the pill should attach the recording to this report.
#[must_use]
pub const fn should_send_dictation_audio(
    capture: Option<DictationHistoryAudioPolicy>,
    outcome: DictationOutcomeKind,
) -> bool {
    match capture {
        Some(DictationHistoryAudioPolicy::All) => true,
        Some(DictationHistoryAudioPolicy::Failed) => matches!(outcome, DictationOutcomeKind::Error),
        Some(DictationHistoryAudioPolicy::None) | None => false,
    }
}

/// Status of a stored history entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationHistoryStatus {
    /// Transcribed successfully.
    Completed,
    /// Failed during transcription or capture.
    Failed,
}

/// Voice provider recorded on a history item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationHistoryProvider {
    /// On-device local speech.
    Local,
    /// OpenAI cloud transcription.
    Openai,
    /// Google Gemini cloud transcription.
    Gemini,
}

/// Delivery outcome of a completed dictation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationHistoryOutcome {
    /// Pasted into the focused app.
    Pasted,
    /// Copied to the clipboard.
    Copied,
}

/// Audio metadata exposed to Settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationHistoryAudioMeta {
    /// `"audio/wav"` or `"audio/webm"`.
    pub mime_type: String,
    /// Audio file size in bytes.
    pub bytes: u64,
}

/// One History row as Settings sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationHistoryItem {
    /// Unique identifier.
    pub id: String,
    /// Epoch milliseconds.
    pub created_at: u64,
    /// Completed or failed.
    pub status: DictationHistoryStatus,
    /// Final pasted/copied text; empty for a failure.
    pub text: String,
    /// Recognizer words before cleanup and dictionary, when different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Error message for failed entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Provider that ran the dictation.
    pub provider: DictationHistoryProvider,
    /// Model id when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Duration of the recording in seconds.
    pub duration_seconds: f64,
    /// Present when the recording was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<DictationHistoryAudioMeta>,
    /// Starred entries survive automatic pruning.
    pub starred: bool,
    /// Pasted or copied for completed entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<DictationHistoryOutcome>,
}
