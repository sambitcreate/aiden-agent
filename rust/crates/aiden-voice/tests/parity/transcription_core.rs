//! port-of: main/services/transcription-core.test.ts

use aiden_json::{Value, json};
use aiden_voice::transcription::{
    GEMINI_INTERACTIONS_ENDPOINT, GEMINI_TRANSCRIPTION_MODEL, GeminiTranscription, MultipartBody,
    TranscriptionDeadline, TranscriptionEnd, build_gemini_transcription_request, build_openai_transcription_form,
    parse_gemini_transcription, transcription_timeout_ms,
};

struct Part {
    headers: String,
    body: Vec<u8>,
}

/// The form's part called `name`, read back as a server does.
fn part(form: &MultipartBody, name: &str) -> Option<Part> {
    let boundary = form.content_type.strip_prefix("multipart/form-data; boundary=").expect("boundary");
    let delimiter = format!("--{boundary}").into_bytes();
    let find = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).position(|window| window == needle);
    let mut rest = &form.bytes[..];
    while let Some(at) = find(rest, &delimiter) {
        rest = &rest[at + delimiter.len()..];
        let end = find(rest, &delimiter)?;
        let split = find(&rest[..end], b"\r\n\r\n")?;
        let headers = String::from_utf8(rest[..split].to_vec()).expect("headers");
        if headers.contains(&format!("name=\"{name}\"")) {
            return Some(Part { headers, body: rest[split + 4..end - 2].to_vec() });
        }
    }
    None
}

fn field(form: &MultipartBody, name: &str) -> Option<String> {
    part(form, name).map(|part| String::from_utf8(part.body).expect("text field"))
}

fn config(request: &Value) -> &Value {
    request.get("generation_config").and_then(|c| c.get("transcription_config")).expect("config")
}

/// ts: Gemini 3.5 transcription uses a non-stored verbatim Interactions request
#[test]
fn gemini_3_5_transcription_uses_a_non_stored_verbatim_interactions_request() {
    assert_eq!(GEMINI_INTERACTIONS_ENDPOINT, "https://generativelanguage.googleapis.com/v1beta/interactions");
    assert_eq!(
        build_gemini_transcription_request("UklGRg==", "audio/wav", None, None, &[]),
        json!({
            "model": GEMINI_TRANSCRIPTION_MODEL,
            "input": [{ "type": "audio", "data": "UklGRg==", "mime_type": "audio/wav" }],
            "generation_config": { "transcription_config": { "mode": { "type": "verbatim" } } },
            "store": false,
        })
    );
}

/// ts: Gemini Interactions responses return only model transcript text and usage
#[test]
fn gemini_interactions_responses_return_only_model_transcript_text_and_usage() {
    let usage = json!({ "total_input_tokens": 12, "total_output_tokens": 4, "total_tokens": 16 });
    let response = json!({
        "steps": [
            { "type": "user_input", "content": [{ "type": "text", "text": "private input" }] },
            {
                "type": "model_output",
                "content": [
                    { "type": "text", "text": "Hello from" },
                    { "type": "audio", "data": "ignored" },
                    { "type": "text", "text": "Gemini." },
                ],
            },
        ],
        "usage": usage.clone(),
    });
    assert_eq!(
        parse_gemini_transcription(&response),
        GeminiTranscription { text: "Hello from Gemini.".to_owned(), usage: Some(usage) }
    );
    assert_eq!(parse_gemini_transcription(&Value::Null), GeminiTranscription::default());
}

/// ts: a transcription without a caller signal is still aborted at its deadline and reported as a timeout
#[test]
fn a_transcription_without_a_caller_signal_is_still_aborted_at_its_deadline_and_reported_as_a_timeout() {
    let mut deadline = TranscriptionDeadline::start(64 * 1024, None);
    let timeout = transcription_timeout_ms(64 * 1024);
    assert_eq!(deadline.check(timeout - 1, false), None);
    assert_eq!(deadline.check(timeout, false), Some(TranscriptionEnd::TimedOut));
    assert_eq!(deadline.failure("aborted".to_owned()), "Voice transcription timed out after 121 s.");
}

/// ts: caller cancellation passes through unchanged and a disposed deadline never fires
#[test]
fn caller_cancellation_passes_through_unchanged_and_a_disposed_deadline_never_fires() {
    let mut cancelled = TranscriptionDeadline::start(0, None);
    assert_eq!(cancelled.check(5, true), Some(TranscriptionEnd::Cancelled));
    let reason = "user stopped dictation".to_owned();
    assert_eq!(cancelled.failure(reason.clone()), reason, "a user cancel is not a timeout");
    // The time running out later does not turn it into one.
    assert_eq!(cancelled.check(10 * 60_000, false), Some(TranscriptionEnd::Cancelled));

    let mut finished = TranscriptionDeadline::start(0, None);
    finished.dispose();
    assert_eq!(finished.check(10 * 60_000, false), None);
}

/// ts: transcription deadlines grow with audio size up to a cap
#[test]
fn transcription_deadlines_grow_with_audio_size_up_to_a_cap() {
    let short = transcription_timeout_ms(100 * 1024);
    assert!(short >= 120_000 && short < transcription_timeout_ms(10 * 1024 * 1024));
    assert_eq!(transcription_timeout_ms(1024 * 1024 * 1024), 5 * 60_000);
    // A byte count can't be NaN here; nothing recorded is the smallest input.
    assert_eq!(transcription_timeout_ms(0), 120_000);
}

/// ts: Gemini batch requests carry a language hint only when one is chosen
#[test]
fn gemini_batch_requests_carry_a_language_hint_only_when_one_is_chosen() {
    let hinted = build_gemini_transcription_request("AA==", "audio/wav", None, Some("de"), &[]);
    assert_eq!(*config(&hinted), json!({ "mode": { "type": "verbatim" }, "language_codes": ["de"] }));
    let automatic = build_gemini_transcription_request("AA==", "audio/wav", None, None, &[]);
    assert_eq!(config(&automatic).get("language_codes"), None);
}

/// ts: OpenAI transcription forms send the language field only when one is chosen
#[test]
fn openai_transcription_forms_send_the_language_field_only_when_one_is_chosen() {
    let hinted = build_openai_transcription_form(&[1, 2, 3], "audio/ogg", "gpt-4o-transcribe", Some("fr"), None);
    assert_eq!(field(&hinted, "model").as_deref(), Some("gpt-4o-transcribe"));
    assert_eq!(field(&hinted, "language").as_deref(), Some("fr"));
    let file = part(&hinted, "file").expect("file");
    assert!(file.headers.contains("Content-Type: audio/ogg"), "{}", file.headers);
    assert_eq!(file.body, [1, 2, 3]);

    let automatic = build_openai_transcription_form(&[1], "", "whisper-1", None, None);
    assert_eq!(field(&automatic, "language"), None);
    assert!(part(&automatic, "file").expect("file").headers.contains("Content-Type: audio/webm"));
}

/// ts: cloud requests carry the dictation vocabulary only when there is one
#[test]
fn cloud_requests_carry_the_dictation_vocabulary_only_when_there_is_one() {
    let words = ["Aiden".to_owned(), "Kubernetes".to_owned()];
    let gemini = build_gemini_transcription_request("AA==", "audio/wav", None, None, &words);
    assert_eq!(config(&gemini).get("custom_vocabulary"), Some(&json!(["Aiden", "Kubernetes"])));
    let plain = build_gemini_transcription_request("AA==", "audio/wav", None, None, &[]);
    assert_eq!(config(&plain).get("custom_vocabulary"), None);

    let prompt = "Vocabulary: Aiden, Kubernetes.";
    let openai = build_openai_transcription_form(&[1], "audio/wav", "whisper-1", None, Some(prompt));
    assert_eq!(field(&openai, "prompt").as_deref(), Some(prompt));
    let unprompted = build_openai_transcription_form(&[1], "audio/wav", "whisper-1", None, None);
    assert_eq!(field(&unprompted, "prompt"), None);
}

/// ts: OpenAI uploads are named after their format, since the API infers it from the name
#[test]
fn openai_uploads_are_named_after_their_format_since_the_api_infers_it_from_the_name() {
    for (mime_type, name) in [
        ("audio/wav", "audio.wav"),
        ("audio/ogg; codecs=opus", "audio.ogg"),
        ("audio/webm;codecs=opus", "audio.webm"),
        ("audio/mp4", "audio.m4a"),
        ("", "audio.webm"),
    ] {
        let form = build_openai_transcription_form(&[1], mime_type, "whisper-1", None, None);
        let headers = part(&form, "file").expect("file").headers;
        assert!(headers.contains(&format!("filename=\"{name}\"")), "{mime_type}: {headers}");
    }
}
