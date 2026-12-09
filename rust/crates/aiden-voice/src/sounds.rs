//! Dictation audio cues (`renderer/lib/dictation-sounds.ts`) and live audio device
//! routing helpers (`renderer/lib/live-audio-devices.ts`).

use serde::{Deserialize, Serialize};

/// Dictation cue kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationCue {
    /// Recording started.
    Start,
    /// Recording stopped.
    Stop,
    /// Transcription succeeded.
    Success,
    /// Transcription failed.
    Error,
}

/// Live connection cue kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveCueKind {
    /// Connected to Live session.
    Connected,
    /// Disconnected from Live session.
    Disconnected,
}

/// Sine oscillator specification for a UI sound cue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OscillatorConfig {
    /// Frequency in Hz.
    pub frequency: f64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Linear gain (0.0..=1.0).
    pub gain: f64,
}

/// Oscillator parameters for a dictation cue.
#[must_use]
pub const fn cue_oscillator_config(kind: DictationCue) -> OscillatorConfig {
    match kind {
        DictationCue::Start => OscillatorConfig { frequency: 660.0, duration_ms: 70, gain: 0.05 },
        DictationCue::Stop => OscillatorConfig { frequency: 520.0, duration_ms: 60, gain: 0.04 },
        DictationCue::Success => OscillatorConfig { frequency: 784.0, duration_ms: 90, gain: 0.05 },
        DictationCue::Error => OscillatorConfig { frequency: 330.0, duration_ms: 110, gain: 0.04 },
    }
}

/// Oscillator parameters for a Live connection cue.
#[must_use]
pub const fn live_cue_oscillator_config(kind: LiveCueKind) -> OscillatorConfig {
    match kind {
        LiveCueKind::Connected => OscillatorConfig { frequency: 880.0, duration_ms: 220, gain: 0.14 },
        LiveCueKind::Disconnected => OscillatorConfig { frequency: 440.0, duration_ms: 160, gain: 0.12 },
    }
}

/// Storage key for persisted live audio device ids.
pub const LIVE_AUDIO_DEVICES_STORAGE_KEY: &str = "aiden.live.audio-devices.v1";

/// Selected input and output audio device ids.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAudioDevices {
    /// Input microphone device id (`"default"` for system default).
    pub input: String,
    /// Output speaker device id (`"default"` for system default).
    pub output: String,
}

impl Default for LiveAudioDevices {
    fn default() -> Self {
        Self { input: "default".into(), output: "default".into() }
    }
}

/// Error returned when a specifically selected microphone or speaker is unavailable.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LiveAudioDeviceError(pub String);

/// Key-value storage abstraction for device preferences.
pub trait DeviceStorage {
    /// Read a value by key.
    fn get_item(&self, key: &str) -> Option<String>;
    /// Write a value by key.
    ///
    /// # Errors
    /// Storage quota or write failure.
    fn set_item(&mut self, key: &str, value: &str) -> Result<(), String>;
}

/// Read persisted audio device preferences, falling back to defaults on invalid storage.
#[must_use]
pub fn read_live_audio_devices(storage: &dyn DeviceStorage) -> LiveAudioDevices {
    let Some(raw) = storage.get_item(LIVE_AUDIO_DEVICES_STORAGE_KEY) else {
        return LiveAudioDevices::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return LiveAudioDevices::default();
    };
    let input = value
        .get("input")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();
    let output = value
        .get("output")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();
    LiveAudioDevices { input, output }
}

/// Persist audio device preferences.
///
/// # Errors
/// Propagates storage write errors.
pub fn save_live_audio_devices(value: &LiveAudioDevices, storage: &mut dyn DeviceStorage) -> Result<(), String> {
    let encoded = serde_json::to_string(value).map_err(|e| e.to_string())?;
    storage.set_item(LIVE_AUDIO_DEVICES_STORAGE_KEY, &encoded)
}

/// Audio capture constraints built for `capture_live_microphone`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicConstraints {
    /// Exact device id when not `"default"`.
    pub exact_device_id: Option<String>,
    /// Always 1 (mono).
    pub channel_count: u8,
    /// Always true.
    pub echo_cancellation: bool,
    /// Always true.
    pub noise_suppression: bool,
}

/// Error returned by a media-capture backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCaptureError {
    /// DOM error name (`"NotFoundError"`, `"OverconstrainedError"`, `"NotReadableError"`, `"NotAllowedError"`, etc.).
    pub name: String,
    /// Error message.
    pub message: String,
}

/// Capture the exact selected microphone without silent fallback.
///
/// # Errors
/// Maps unavailable/overconstrained device errors to `LiveAudioDeviceError` and preserves other errors (e.g. `NotAllowedError`).
pub fn capture_live_microphone<T, F>(
    device_id: &str,
    get_user_media: F,
) -> Result<T, Result<LiveAudioDeviceError, MediaCaptureError>>
where
    F: FnOnce(MicConstraints) -> Result<T, MediaCaptureError>,
{
    let constraints = MicConstraints {
        exact_device_id: (device_id != "default").then(|| device_id.to_owned()),
        channel_count: 1,
        echo_cancellation: true,
        noise_suppression: true,
    };
    get_user_media(constraints).map_err(|err| {
        if matches!(err.name.as_str(), "NotFoundError" | "OverconstrainedError" | "NotReadableError") {
            Ok(LiveAudioDeviceError(
                "The selected microphone is unavailable or busy. Reconnect it or choose another input in Aiden Live settings."
                    .into(),
            ))
        } else {
            Err(err)
        }
    })
}

/// Route audio output explicitly; reject unavailable or unsupported sinks.
///
/// # Errors
/// Returns `LiveAudioDeviceError` when sink selection is unsupported or fails.
pub fn route_live_audio_output<F>(device_id: &str, set_sink_id: Option<F>) -> Result<(), LiveAudioDeviceError>
where
    F: FnOnce(&str) -> Result<(), String>,
{
    if device_id == "default" {
        return Ok(());
    }
    let Some(setter) = set_sink_id else {
        return Err(LiveAudioDeviceError(
            "Speaker selection is unavailable. Choose System default in Aiden Live settings.".into(),
        ));
    };
    setter(device_id).map_err(|_| {
        LiveAudioDeviceError(
            "The selected speaker is unavailable. Reconnect it or choose another output in Aiden Live settings.".into(),
        )
    })
}
