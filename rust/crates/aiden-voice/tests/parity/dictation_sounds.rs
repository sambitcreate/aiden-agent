//! port-of: renderer/lib/dictation-sounds.test.ts

use aiden_voice::sounds::{
    DeviceStorage, DictationCue, LiveAudioDeviceError, LiveAudioDevices, LiveCueKind, MediaCaptureError,
    capture_live_microphone, cue_oscillator_config, live_cue_oscillator_config, read_live_audio_devices,
    route_live_audio_output, save_live_audio_devices,
};

struct MemStorage {
    saved: Option<String>,
    fail_write: bool,
}

impl DeviceStorage for MemStorage {
    fn get_item(&self, _key: &str) -> Option<String> {
        self.saved.clone()
    }
    fn set_item(&mut self, _key: &str, value: &str) -> Result<(), String> {
        if self.fail_write {
            return Err("full".into());
        }
        self.saved = Some(value.to_owned());
        Ok(())
    }
}

/// ts: Live device preferences persist locally and tolerate invalid storage
#[test]
fn live_device_preferences_persist_locally_and_tolerate_invalid_storage() {
    let mut storage = MemStorage { saved: None, fail_write: false };
    assert_eq!(
        read_live_audio_devices(&storage),
        LiveAudioDevices { input: "default".into(), output: "default".into() }
    );
    save_live_audio_devices(&LiveAudioDevices { input: "mic-1".into(), output: "speaker-1".into() }, &mut storage)
        .unwrap();
    assert_eq!(
        read_live_audio_devices(&storage),
        LiveAudioDevices { input: "mic-1".into(), output: "speaker-1".into() }
    );
    storage.saved = Some("broken".into());
    assert_eq!(
        read_live_audio_devices(&storage),
        LiveAudioDevices { input: "default".into(), output: "default".into() }
    );
    storage.saved = Some(r#"{"input":false,"output":""}"#.into());
    assert_eq!(
        read_live_audio_devices(&storage),
        LiveAudioDevices { input: "default".into(), output: "default".into() }
    );
    let mut full = MemStorage { saved: None, fail_write: true };
    assert!(save_live_audio_devices(&LiveAudioDevices::default(), &mut full).is_err());
}

/// ts: Live microphone capture uses exact selected input, not silent fallback
#[test]
fn live_microphone_capture_uses_exact_selected_input_not_silent_fallback() {
    let mut recorded = Vec::new();
    capture_live_microphone("mic-1", |c| {
        recorded.push(c);
        Ok(())
    })
    .unwrap();
    assert_eq!(recorded[0].exact_device_id.as_deref(), Some("mic-1"));
    capture_live_microphone("default", |c| {
        recorded.push(c);
        Ok(())
    })
    .unwrap();
    assert_eq!(recorded[1].exact_device_id, None);

    let missing = capture_live_microphone("gone", |_| {
        Err::<(), _>(MediaCaptureError { name: "OverconstrainedError".into(), message: "missing".into() })
    });
    assert!(matches!(missing, Err(Ok(LiveAudioDeviceError(_)))));

    let denied_err = MediaCaptureError { name: "NotAllowedError".into(), message: "denied".into() };
    let denied = capture_live_microphone("mic", |_| Err::<(), _>(denied_err.clone()));
    assert_eq!(denied, Err(Err(denied_err)));
}

/// ts: Live output routes explicitly and rejects unavailable or unsupported sinks
#[test]
fn live_output_routes_explicitly_and_rejects_unavailable_or_unsupported_sinks() {
    let mut calls = Vec::new();
    route_live_audio_output(
        "default",
        Some(|id: &str| {
            calls.push(id.to_owned());
            Ok(())
        }),
    )
    .unwrap();
    assert!(calls.is_empty());
    route_live_audio_output(
        "speaker-1",
        Some(|id: &str| {
            calls.push(id.to_owned());
            Ok(())
        }),
    )
    .unwrap();
    assert_eq!(calls, vec!["speaker-1"]);
    assert!(route_live_audio_output("speaker", None::<fn(&str) -> Result<(), String>>).is_err());
    assert!(route_live_audio_output("speaker", Some(|_: &str| Err("missing".into()))).is_err());
}

/// ts: Live connection cues are distinct and more audible than dictation ticks
#[test]
fn live_connection_cues_are_distinct_and_more_audible_than_dictation_ticks() {
    let start = live_cue_oscillator_config(LiveCueKind::Connected);
    let stop = live_cue_oscillator_config(LiveCueKind::Disconnected);
    assert!(start.frequency > stop.frequency);
    assert!(start.duration_ms > cue_oscillator_config(DictationCue::Success).duration_ms);
    assert!(stop.duration_ms > cue_oscillator_config(DictationCue::Stop).duration_ms);
    assert!(start.gain <= 0.15 && stop.gain <= 0.15);
}

/// ts: dictation cues stay short and quiet
#[test]
fn dictation_cues_stay_short_and_quiet() {
    for kind in [DictationCue::Start, DictationCue::Stop, DictationCue::Success, DictationCue::Error] {
        let cue = cue_oscillator_config(kind);
        assert!(cue.duration_ms <= 120);
        assert!(cue.gain <= 0.08);
        assert!(cue.frequency > 200.0);
    }
}
