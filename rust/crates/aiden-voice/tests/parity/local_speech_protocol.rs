//! port-of: main/services/local-speech-protocol.test.ts

use aiden_json::{Object, Value, json};
use aiden_voice::local_speech::catalog::{SPEECH_MODELS, SpeechModelSpec, speech_model};
use aiden_voice::local_speech::protocol::{
    LOCAL_SPEECH_PROTOCOL_VERSION, MAX_PCM_SAMPLES, MAX_STREAM_FEED_SAMPLES, ProtocolAudioPayload,
    is_local_speech_parent_message, is_local_speech_worker_message,
};

fn spec_value(spec: &SpeechModelSpec) -> Value {
    let mut files = Object::new();
    for &(k, v) in spec.files {
        files.insert(k, Value::from(v));
    }
    json!({
        "id": spec.id,
        "family": spec.family.as_str(),
        "files": Value::Object(files),
    })
}

fn transcribe(overrides: &[(String, Value)]) -> Object {
    let spec = speech_model("parakeet-v3").unwrap();
    let mut obj = json!({
        "version": LOCAL_SPEECH_PROTOCOL_VERSION,
        "kind": "transcribe",
        "requestId": "r1",
        "modelId": spec.id,
        "modelDirectory": "/tmp/model",
        "spec": spec_value(spec),
        "language": null,
        "translate": false,
        "trimSilence": true,
        "vadModelPath": "/tmp/silero_vad.onnx",
    })
    .as_object()
    .cloned()
    .unwrap();
    for (k, v) in overrides {
        obj.insert(k.as_str(), v.clone());
    }
    obj
}

fn obj(v: Value) -> Object {
    v.as_object().cloned().unwrap()
}

/// ts: a v2 transcribe request carrying PCM16 validates
#[test]
fn v2_transcribe_request_carrying_pcm16_validates() {
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(is_local_speech_parent_message(&transcribe(&[]), Some(&mut audio)));
}

/// ts: PCM longer than the sample cap is rejected
#[test]
fn pcm_longer_than_sample_cap_is_rejected() {
    let mut too_long = ProtocolAudioPayload::Pcm16(vec![0; MAX_PCM_SAMPLES + 1]);
    assert!(!is_local_speech_parent_message(&transcribe(&[]), Some(&mut too_long)));
    let mut exact = ProtocolAudioPayload::Pcm16(vec![0; MAX_PCM_SAMPLES]);
    assert!(is_local_speech_parent_message(&transcribe(&[]), Some(&mut exact)));
}

/// ts: PCM that is not a typed array is rejected
#[test]
fn pcm_that_is_not_typed_array_is_rejected() {
    let mut invalid = ProtocolAudioPayload::Invalid;
    assert!(!is_local_speech_parent_message(&transcribe(&[]), Some(&mut invalid)));
}

/// ts: PCM delivered as another typed-array view or Buffer is normalized to Int16Array
#[test]
fn pcm_delivered_as_buffer_is_normalized_to_int16() {
    let source = [1i16, -2, 3, 32_767];
    let bytes: Vec<u8> = source.iter().flat_map(|s| s.to_ne_bytes()).collect();
    let mut payload = ProtocolAudioPayload::RawPcmBytes(bytes);
    assert!(is_local_speech_parent_message(&transcribe(&[]), Some(&mut payload)));
    assert_eq!(payload, ProtocolAudioPayload::Pcm16(source.to_vec()));

    let mut odd = ProtocolAudioPayload::RawPcmBytes(vec![0, 1, 2]);
    assert!(!is_local_speech_parent_message(&transcribe(&[]), Some(&mut odd)));
}

/// ts: ogg-opus audio needs non-empty bytes
#[test]
fn ogg_opus_audio_needs_non_empty_bytes() {
    let mut ok_opus = ProtocolAudioPayload::OggOpus(vec![0; 8]);
    assert!(is_local_speech_parent_message(&transcribe(&[]), Some(&mut ok_opus)));
    let mut empty = ProtocolAudioPayload::OggOpus(vec![]);
    assert!(!is_local_speech_parent_message(&transcribe(&[]), Some(&mut empty)));
    let mut invalid = ProtocolAudioPayload::Invalid;
    assert!(!is_local_speech_parent_message(&transcribe(&[]), Some(&mut invalid)));
}

/// ts: language must be a short lowercase code or null
#[test]
fn language_must_be_short_lowercase_code_or_null() {
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(!is_local_speech_parent_message(&transcribe(&[("language".into(), json!("Deutsch"))]), Some(&mut audio)));
    assert!(is_local_speech_parent_message(&transcribe(&[("language".into(), json!("de"))]), Some(&mut audio)));
    assert!(is_local_speech_parent_message(&transcribe(&[("language".into(), Value::Null)]), Some(&mut audio)));
    let mut missing_lang = transcribe(&[]);
    missing_lang.remove("language");
    assert!(!is_local_speech_parent_message(&missing_lang, Some(&mut audio)));
}

/// ts: translate and trimSilence must be booleans
#[test]
fn translate_and_trim_silence_must_be_booleans() {
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(!is_local_speech_parent_message(&transcribe(&[("translate".into(), json!("yes"))]), Some(&mut audio)));
    assert!(!is_local_speech_parent_message(&transcribe(&[("trimSilence".into(), json!(1))]), Some(&mut audio)));
}

/// ts: every catalog model, the Metal GGUF one included, is a valid request spec
#[test]
fn every_catalog_model_is_a_valid_request_spec() {
    for model in SPEECH_MODELS {
        let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
        let frame = transcribe(&[("modelId".into(), json!(model.id)), ("spec".into(), spec_value(model))]);
        assert!(is_local_speech_parent_message(&frame, Some(&mut audio)), "{}", model.id);
    }
}

/// ts: the spec must describe the requested model
#[test]
fn spec_must_describe_the_requested_model() {
    let spec = speech_model("parakeet-v3").unwrap();
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(!is_local_speech_parent_message(
        &transcribe(&[("modelId".into(), json!("whisper-turbo"))]),
        Some(&mut audio)
    ));
    let mut bad_family = spec_value(spec);
    bad_family.as_object_mut().unwrap().insert("family", json!("kaldi"));
    assert!(!is_local_speech_parent_message(&transcribe(&[("spec".into(), bad_family)]), Some(&mut audio)));
    let mut bad_files = spec_value(spec);
    bad_files.as_object_mut().unwrap().insert("files", json!({ "encoder": 3 }));
    assert!(!is_local_speech_parent_message(&transcribe(&[("spec".into(), bad_files)]), Some(&mut audio)));

    let load = obj(json!({
        "version": 2,
        "kind": "load",
        "requestId": "l1",
        "modelId": spec.id,
        "modelDirectory": "/tmp/model",
        "spec": spec_value(spec),
    }));
    assert!(is_local_speech_parent_message(&load, None));
    let mut mismatched = load;
    let mut other_spec = spec_value(spec);
    other_spec.as_object_mut().unwrap().insert("id", json!("other"));
    mismatched.insert("spec", other_spec);
    assert!(!is_local_speech_parent_message(&mismatched, None));
}

/// ts: version 1 frames are rejected
#[test]
fn version_1_frames_are_rejected() {
    assert!(!is_local_speech_parent_message(&obj(json!({ "version": 1, "kind": "status", "requestId": "s1" })), None));
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(!is_local_speech_parent_message(&transcribe(&[("version".into(), json!(1))]), Some(&mut audio)));
    assert!(!is_local_speech_worker_message(&obj(
        json!({ "version": 1, "kind": "result", "requestId": "r1", "text": "hi" })
    )));
    assert!(is_local_speech_parent_message(&obj(json!({ "version": 2, "kind": "status", "requestId": "s1" })), None));
    assert!(is_local_speech_parent_message(&obj(json!({ "version": 2, "kind": "release", "requestId": "x1" })), None));
}

/// ts: a status frame may name the family whose engine to check, and only a known one
#[test]
fn status_frame_may_name_known_family_only() {
    assert!(is_local_speech_parent_message(
        &obj(json!({ "version": 2, "kind": "status", "requestId": "s1", "family": "parakeet-gguf" })),
        None
    ));
    assert!(!is_local_speech_parent_message(
        &obj(json!({ "version": 2, "kind": "status", "requestId": "s1", "family": "llama" })),
        None
    ));
}

/// ts: worker results and failures are validated
#[test]
fn worker_results_and_failures_are_validated() {
    assert!(is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "result", "requestId": "r1", "text": "hello", "language": "en", "decodeMs": 12
    }))));
    assert!(!is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "result", "requestId": "r1", "text": 12
    }))));
    assert!(!is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "result", "requestId": "r1", "decodeMs": "fast"
    }))));
    assert!(is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "failure", "requestId": "r1", "message": "nope", "code": "model-missing"
    }))));
    assert!(is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "failure", "requestId": "r1", "message": "nope"
    }))));
    assert!(is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "failure", "requestId": "r1", "message": "bad frame", "code": "invalid-request"
    }))));
    assert!(!is_local_speech_worker_message(&obj(json!({
        "version": 2, "kind": "failure", "requestId": "r1", "message": "nope", "code": "exploded"
    }))));
}

/// ts: stream frames name a safe stream id, and feeds carry bounded PCM16
#[test]
fn stream_frames_name_safe_stream_id_and_feeds_carry_bounded_pcm16() {
    let unified = speech_model("parakeet-unified-en-0.6b").unwrap();
    let start = obj(json!({
        "version": LOCAL_SPEECH_PROTOCOL_VERSION,
        "requestId": "r1",
        "kind": "streamStart",
        "streamId": "4f1c-9",
        "modelId": unified.id,
        "modelDirectory": "/m",
        "spec": spec_value(unified),
        "language": null,
    }));
    assert!(is_local_speech_parent_message(&start, None));
    let mut bad_id = start.clone();
    bad_id.insert("streamId", json!("../x"));
    assert!(!is_local_speech_parent_message(&bad_id, None));
    let mut bad_lang = start;
    bad_lang.insert("language", json!("en-US"));
    assert!(!is_local_speech_parent_message(&bad_lang, None));

    let feed = obj(json!({
        "version": LOCAL_SPEECH_PROTOCOL_VERSION,
        "requestId": "r1",
        "kind": "streamFeed",
        "streamId": "s1",
    }));
    let mut ok_pcm = ProtocolAudioPayload::Pcm16(vec![0; 1_600]);
    assert!(is_local_speech_parent_message(&feed, Some(&mut ok_pcm)));
    let mut empty_pcm = ProtocolAudioPayload::Pcm16(vec![]);
    assert!(!is_local_speech_parent_message(&feed, Some(&mut empty_pcm)));
    let mut too_big = ProtocolAudioPayload::Pcm16(vec![0; MAX_STREAM_FEED_SAMPLES + 1]);
    assert!(!is_local_speech_parent_message(&feed, Some(&mut too_big)));
    let raw: Vec<u8> = [7i16, -7i16].iter().flat_map(|s| s.to_ne_bytes()).collect();
    let mut buffered = ProtocolAudioPayload::RawPcmBytes(raw);
    assert!(is_local_speech_parent_message(&feed, Some(&mut buffered)));
    assert_eq!(buffered, ProtocolAudioPayload::Pcm16(vec![7, -7]));

    assert!(is_local_speech_parent_message(
        &obj(
            json!({ "version": LOCAL_SPEECH_PROTOCOL_VERSION, "requestId": "r1", "kind": "streamFinalize", "streamId": "s1" })
        ),
        None
    ));
    assert!(!is_local_speech_parent_message(
        &obj(json!({ "version": LOCAL_SPEECH_PROTOCOL_VERSION, "requestId": "r1", "kind": "streamCancel" })),
        None
    ));
}

/// ts: bias words are optional, bounded in count and length
#[test]
fn bias_words_are_optional_bounded_in_count_and_length() {
    let mut audio = ProtocolAudioPayload::Pcm16(vec![0; 10]);
    assert!(is_local_speech_parent_message(
        &transcribe(&[("vocabulary".into(), json!(["Aiden", "Kubernetes"]))]),
        Some(&mut audio)
    ));
    assert!(!is_local_speech_parent_message(&transcribe(&[("vocabulary".into(), json!([""]))]), Some(&mut audio)));
    assert!(!is_local_speech_parent_message(
        &transcribe(&[("vocabulary".into(), json!(["x".repeat(49)]))]),
        Some(&mut audio)
    ));
    let too_many: Vec<_> = (0..101).map(|i| json!(format!("w{i}"))).collect();
    assert!(!is_local_speech_parent_message(
        &transcribe(&[("vocabulary".into(), Value::Array(too_many))]),
        Some(&mut audio)
    ));
    assert!(!is_local_speech_parent_message(&transcribe(&[("vocabulary".into(), json!("Aiden"))]), Some(&mut audio)));
}

/// ts: a stream feed's reply carries its committed and tentative text
#[test]
fn stream_feed_reply_carries_committed_and_tentative_text() {
    assert!(is_local_speech_worker_message(&obj(json!({
        "version": LOCAL_SPEECH_PROTOCOL_VERSION,
        "requestId": "r1",
        "kind": "result",
        "committed": "hello",
        "tentative": "wor",
    }))));
    assert!(!is_local_speech_worker_message(&obj(json!({
        "version": LOCAL_SPEECH_PROTOCOL_VERSION,
        "requestId": "r1",
        "kind": "result",
        "committed": 1,
    }))));
}
