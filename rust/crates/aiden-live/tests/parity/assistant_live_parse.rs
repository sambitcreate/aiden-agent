//! port-of: main/handlers/assistant-live-parse.test.ts

use aiden_live::assistant_live_parse::{
    LiveValue, parse_assistant_live_audio_intent, parse_assistant_live_display_bind_intent,
    parse_assistant_live_display_release_intent, parse_assistant_live_empty_intent, parse_assistant_live_frame_intent,
    parse_assistant_live_note_intent, parse_assistant_live_start_intent, parse_assistant_live_stop_intent,
    parse_assistant_live_tool_result_intent,
};
use aiden_live::gemini_live::protocol::GEMINI_LIVE_MAX_JPEG_BYTES;

fn s(text: &str) -> LiveValue {
    LiveValue::String(text.to_owned())
}

fn obj(entries: &[(&str, LiveValue)]) -> LiveValue {
    LiveValue::object(entries)
}

/// ts: Assistant Live audio admission accepts only one exact 20 ms PCM chunk
#[test]
fn assistant_live_audio_admission_accepts_only_one_exact_20_ms_pcm_chunk() {
    let pcm = LiveValue::Bytes(vec![0u8; 640]);
    let parsed =
        parse_assistant_live_audio_intent(&obj(&[("sessionId", s("session-1")), ("pcm", pcm.clone())])).unwrap();
    assert_eq!(parsed.session_id, "session-1");
    assert_eq!(parsed.pcm, vec![0u8; 640]);
    let bad = [
        obj(&[("sessionId", s("session-1")), ("pcm", LiveValue::Bytes(vec![0u8; 638]))]),
        obj(&[("sessionId", s("")), ("pcm", pcm.clone())]),
        obj(&[("sessionId", s("session-1")), ("pcm", LiveValue::ArrayBuffer)]),
        obj(&[("sessionId", s("session-1")), ("pcm", pcm.clone()), ("apiKey", s("secret"))]),
    ];
    for value in bad {
        let error = parse_assistant_live_audio_intent(&value).unwrap_err();
        assert!(error.contains("audio request"), "{error}");
    }
}

/// ts: Assistant Live start intent accepts only an exact bounded authorization record
#[test]
fn assistant_live_start_intent_accepts_only_an_exact_bounded_authorization_record() {
    assert_eq!(
        parse_assistant_live_start_intent(&obj(&[
            ("microphone", LiveValue::Bool(true)),
            ("screen", LiveValue::Bool(true)),
            ("computerUseAuthorization", LiveValue::Null)
        ]))
        .unwrap()
        .screen,
        Some(true)
    );
    assert!(
        parse_assistant_live_start_intent(&obj(&[
            ("microphone", LiveValue::Bool(true)),
            ("screen", s("true")),
            ("computerUseAuthorization", LiveValue::Null)
        ]))
        .is_err()
    );
    assert!(
        parse_assistant_live_start_intent(&obj(&[
            ("microphone", LiveValue::Bool(true)),
            ("screen", LiveValue::Bool(true))
        ]))
        .is_err()
    );
    let parsed = parse_assistant_live_start_intent(&obj(&[
        ("microphone", LiveValue::Bool(true)),
        ("computerUseAuthorization", LiveValue::Null),
    ]))
    .unwrap();
    assert_eq!(parsed.screen, None);
    assert_eq!(parsed.computer_use_authorization, None);
    assert_eq!(
        parse_assistant_live_start_intent(&obj(&[
            ("microphone", LiveValue::Bool(true)),
            ("computerUseAuthorization", s("token"))
        ]))
        .unwrap()
        .computer_use_authorization
        .as_deref(),
        Some("token")
    );
    let bad = [
        LiveValue::Null,
        obj(&[]),
        obj(&[("microphone", LiveValue::Bool(true))]),
        obj(&[
            ("microphone", LiveValue::Bool(true)),
            ("computerUseAuthorization", LiveValue::Null),
            ("apiKey", s("secret")),
        ]),
        obj(&[("microphone", LiveValue::Number(1.0)), ("computerUseAuthorization", LiveValue::Null)]),
        obj(&[("microphone", LiveValue::Bool(false)), ("computerUseAuthorization", LiveValue::Bytes(vec![1]))]),
        obj(&[("microphone", LiveValue::Bool(false)), ("computerUseAuthorization", s(&"x".repeat(129)))]),
    ];
    for value in bad {
        let error = parse_assistant_live_start_intent(&value).unwrap_err();
        assert!(error.contains("Invalid Assistant Live"), "{error}");
    }
}

/// ts: Assistant Live stop intent accepts only an exact empty record
#[test]
fn assistant_live_stop_intent_accepts_only_an_exact_empty_record() {
    assert!(parse_assistant_live_stop_intent(&obj(&[])).is_ok());
    assert!(parse_assistant_live_stop_intent(&LiveValue::Null).is_err());
    assert!(parse_assistant_live_stop_intent(&obj(&[("sessionId", s("forged"))])).is_err());
}

/// ts: Assistant Live frame admission accepts only one bounded copied JPEG byte range
#[test]
fn assistant_live_frame_admission_accepts_only_one_bounded_copied_jpeg_byte_range() {
    let frame = LiveValue::Bytes(vec![0xff, 0xd8, 0x2a, 0xff, 0xd9]);
    let parsed =
        parse_assistant_live_frame_intent(&obj(&[("sessionId", s("session-1")), ("frame", frame.clone())])).unwrap();
    assert_eq!(parsed.session_id, "session-1");
    assert_eq!(parsed.frame, vec![0xff, 0xd8, 0x2a, 0xff, 0xd9]);
    let bad = [
        obj(&[("sessionId", s("session-1")), ("frame", LiveValue::Bytes(vec![0; 3]))]),
        obj(&[("sessionId", s("session-1")), ("frame", LiveValue::Bytes(vec![0; GEMINI_LIVE_MAX_JPEG_BYTES + 1]))]),
        obj(&[("sessionId", s("")), ("frame", frame.clone())]),
        obj(&[("sessionId", s("session-1")), ("frame", LiveValue::ArrayBuffer)]),
        obj(&[("sessionId", s("session-1")), ("frame", frame.clone()), ("apiKey", s("secret"))]),
        obj(&[("frame", frame.clone())]),
    ];
    for value in bad {
        let error = parse_assistant_live_frame_intent(&value).unwrap_err();
        assert!(error.contains("frame request"), "{error}");
    }
}

/// ts: Assistant Live display bind accepts an empty record or one well-formed chosen source
#[test]
fn assistant_live_display_bind_accepts_an_empty_record_or_one_well_formed_chosen_source() {
    assert_eq!(parse_assistant_live_display_bind_intent(&obj(&[])).unwrap().source_id, None);
    assert_eq!(
        parse_assistant_live_display_bind_intent(&obj(&[("sourceId", s("screen:0:0"))])).unwrap().source_id.as_deref(),
        Some("screen:0:0")
    );
    assert_eq!(
        parse_assistant_live_display_bind_intent(&obj(&[("sourceId", s("window:73400323:0"))]))
            .unwrap()
            .source_id
            .as_deref(),
        Some("window:73400323:0")
    );
    let long_window = format!("window:{}:0", "9".repeat(80));
    for bad in [
        LiveValue::Null,
        obj(&[("sessionId", s("forged"))]),
        obj(&[("sourceId", s(""))]),
        obj(&[("sourceId", s("tab:1:0"))]),
        obj(&[("sourceId", s("screen:0:0")), ("extra", LiveValue::Bool(true))]),
        obj(&[("sourceId", s("screen:../../x:0"))]),
        obj(&[("sourceId", s(&long_window))]),
        obj(&[("sourceId", LiveValue::Number(7.0))]),
    ] {
        let error = parse_assistant_live_display_bind_intent(&bad).unwrap_err();
        assert!(error.contains("Invalid Assistant Live display-bind"), "{error}");
    }
}

/// ts: Assistant Live display sources takes only an exact empty record
#[test]
fn assistant_live_display_sources_takes_only_an_exact_empty_record() {
    assert!(parse_assistant_live_empty_intent(&obj(&[]), "display-sources").is_ok());
    let error =
        parse_assistant_live_empty_intent(&obj(&[("all", LiveValue::Bool(true))]), "display-sources").unwrap_err();
    assert!(error.contains("display-sources"));
}

/// ts: Assistant Live display release requires one bounded binding token
#[test]
fn assistant_live_display_release_requires_one_bounded_binding_token() {
    assert_eq!(
        parse_assistant_live_display_release_intent(&obj(&[("bindingId", s("binding-1"))])).unwrap().binding_id,
        "binding-1"
    );
    for bad in [
        obj(&[]),
        obj(&[("bindingId", s(""))]),
        obj(&[("bindingId", s("x")), ("extra", LiveValue::Bool(true))]),
        LiveValue::Null,
    ] {
        let error = parse_assistant_live_display_release_intent(&bad).unwrap_err();
        assert!(error.contains("Invalid Assistant Live display-release"), "{error}");
    }
}

/// ts: Assistant Live tool results accept one bounded JSON record for a broker request id
#[test]
fn assistant_live_tool_results_accept_one_bounded_json_record_for_a_broker_request_id() {
    let parsed = parse_assistant_live_tool_result_intent(&obj(&[
        ("sessionId", s("session-1")),
        ("requestId", s("r12")),
        (
            "response",
            obj(&[
                ("ok", LiveValue::Bool(true)),
                ("title", s("Fix login")),
                ("when", LiveValue::Date("1970-01-01T00:00:00.000Z".into())),
            ]),
        ),
    ]))
    .unwrap();
    assert_eq!(parsed.request_id, "r12");
    assert_eq!(parsed.response.get("when").and_then(aiden_json::Value::as_str), Some("1970-01-01T00:00:00.000Z"));
    for bad in [
        obj(&[
            ("sessionId", s("session-1")),
            ("requestId", s("12")),
            ("response", obj(&[("ok", LiveValue::Bool(true))])),
        ]),
        obj(&[("sessionId", s("session-1")), ("requestId", s("r1")), ("response", LiveValue::Array(vec![s("ok")]))]),
        obj(&[
            ("sessionId", s("session-1")),
            ("requestId", s("r1")),
            ("response", LiveValue::Object(vec![("self".into(), LiveValue::Cyclic)])),
        ]),
        obj(&[
            ("sessionId", s("session-1")),
            ("requestId", s("r1")),
            ("response", obj(&[("ok", LiveValue::Bool(true))])),
            ("extra", LiveValue::Number(1.0)),
        ]),
        obj(&[("sessionId", s("")), ("requestId", s("r1")), ("response", obj(&[("ok", LiveValue::Bool(true))]))]),
    ] {
        assert!(parse_assistant_live_tool_result_intent(&bad).is_err());
    }
    let error = parse_assistant_live_tool_result_intent(&obj(&[
        ("sessionId", s("session-1")),
        ("requestId", s("r1")),
        ("response", obj(&[("text", s(&"x".repeat(40_000)))])),
    ]))
    .unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

/// ts: Assistant Live notes need a session and 1 to 2,000 characters of text
#[test]
fn assistant_live_notes_need_a_session_and_1_to_2_000_characters_of_text() {
    assert_eq!(
        parse_assistant_live_note_intent(&obj(&[("sessionId", s("session-1")), ("text", s("Tests passed."))]))
            .unwrap()
            .text,
        "Tests passed."
    );
    let bad = [
        obj(&[("sessionId", s("session-1")), ("text", s("   "))]),
        obj(&[("sessionId", s("session-1")), ("text", s(&"x".repeat(2_001)))]),
        obj(&[("sessionId", s("session-1")), ("text", LiveValue::Number(5.0))]),
        obj(&[("sessionId", s("session-1"))]),
        obj(&[("sessionId", s("session-1")), ("text", s("Run npm test?")), ("awaitDelivery", LiveValue::Bool(false))]),
        obj(&[("sessionId", s("session-1")), ("text", s("Run npm test?")), ("awaitDelivery", s("yes"))]),
        obj(&[("sessionId", s("session-1")), ("text", s("Run npm test?")), ("urgent", LiveValue::Bool(true))]),
    ];
    for value in bad {
        let error = parse_assistant_live_note_intent(&value).unwrap_err();
        assert!(error.contains("note"), "{error}");
    }
    assert_eq!(
        parse_assistant_live_note_intent(&obj(&[("sessionId", s("session-1")), ("text", s("Tests passed."))]))
            .unwrap()
            .await_delivery,
        None
    );
    assert_eq!(
        parse_assistant_live_note_intent(&obj(&[
            ("sessionId", s("session-1")),
            ("text", s("Run npm test?")),
            ("awaitDelivery", LiveValue::Bool(true)),
        ]))
        .unwrap()
        .await_delivery,
        Some(true)
    );
}
