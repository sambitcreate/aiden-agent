//! port-of: renderer/shared/dictation-history.test.ts

use aiden_json::{Object, json};
use aiden_voice::history::{
    DictationHistoryAudioPolicy, DictationHistoryPolicy, DictationHistoryRetention, DictationOutcomeKind,
    dictation_history_capture, dictation_history_retention_ms, resolve_dictation_history_policy,
    should_send_dictation_audio,
};

fn obj(v: aiden_json::Value) -> Object {
    v.as_object().cloned().unwrap()
}

/// ts: History defaults to seven days with recordings kept only for failures
#[test]
fn history_defaults_to_seven_days_with_recordings_kept_only_for_failures() {
    assert_eq!(
        resolve_dictation_history_policy(&Object::new()),
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        }
    );
    assert_eq!(
        resolve_dictation_history_policy(&obj(json!({
            "dictationHistoryRetention": "forever",
            "dictationHistoryAudio": null,
        }))),
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        }
    );
    assert_eq!(
        resolve_dictation_history_policy(&obj(json!({
            "dictationHistoryRetention": "off",
            "dictationHistoryAudio": "all",
        }))),
        DictationHistoryPolicy { retention: DictationHistoryRetention::Off, audio: DictationHistoryAudioPolicy::All }
    );
}

/// ts: retention windows are whole days and off has none
#[test]
fn retention_windows_are_whole_days_and_off_has_none() {
    assert_eq!(dictation_history_retention_ms(DictationHistoryRetention::Off), None);
    assert_eq!(dictation_history_retention_ms(DictationHistoryRetention::OneDay), Some(86_400_000));
    assert_eq!(dictation_history_retention_ms(DictationHistoryRetention::NinetyDays), Some(90 * 86_400_000));
}

/// ts: the pill sends a recording only when History is on and keeps that kind
#[test]
fn pill_sends_recording_only_when_history_is_on_and_keeps_that_kind() {
    let send = |retention, audio, outcome| {
        should_send_dictation_audio(dictation_history_capture(DictationHistoryPolicy { retention, audio }), outcome)
    };
    assert!(!send(DictationHistoryRetention::Off, DictationHistoryAudioPolicy::All, DictationOutcomeKind::Error));
    assert!(!send(DictationHistoryRetention::Off, DictationHistoryAudioPolicy::All, DictationOutcomeKind::Result));
    assert!(!send(
        DictationHistoryRetention::SevenDays,
        DictationHistoryAudioPolicy::None,
        DictationOutcomeKind::Error
    ));
    assert!(send(
        DictationHistoryRetention::SevenDays,
        DictationHistoryAudioPolicy::Failed,
        DictationOutcomeKind::Error
    ));
    assert!(!send(
        DictationHistoryRetention::SevenDays,
        DictationHistoryAudioPolicy::Failed,
        DictationOutcomeKind::Result
    ));
    assert!(send(DictationHistoryRetention::SevenDays, DictationHistoryAudioPolicy::All, DictationOutcomeKind::Result));
    assert_eq!(
        dictation_history_capture(DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::None,
        }),
        Some(DictationHistoryAudioPolicy::None)
    );
    assert_eq!(
        dictation_history_capture(DictationHistoryPolicy {
            retention: DictationHistoryRetention::Off,
            audio: DictationHistoryAudioPolicy::None,
        }),
        None
    );
}
