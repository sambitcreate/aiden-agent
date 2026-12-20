//! The cloud transcription requests against a loopback server: the text, and the usage the answer
//! reported, which `recordTranscription` (`main/services/transcription.ts`) counts.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

use aiden_json::{Value, json};
use aiden_voice::transcription::{
    CloudTranscriptionInput, GEMINI_TRANSCRIPTION_MODEL, transcribe_gemini_with_usage, transcribe_openai,
    transcribe_openai_with_usage,
};

/// Answers one request with `status` and `body`.
fn answers(status: u16, body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let body = body.to_owned();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        reader.read_exact(&mut vec![0; length]).unwrap();
        write!(stream, "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            .unwrap();
    });
    origin
}

fn input(model: Option<&str>) -> CloudTranscriptionInput<'_> {
    CloudTranscriptionInput {
        bytes: b"RIFF",
        mime_type: "audio/wav",
        model,
        language: None,
        vocabulary: &[],
        budget_ms: None,
    }
}

#[test]
fn openai_returns_the_text_its_model_and_the_usage_it_reported() {
    let usage = json!({ "type": "tokens", "input_tokens": 14, "output_tokens": 31, "total_tokens": 45 });
    let body = aiden_json::to_string(&json!({ "text": " hello ", "usage": usage.clone() }));
    let done = transcribe_openai_with_usage(&answers(200, &body), "key", &input(Some("gpt-4o-transcribe"))).unwrap();
    assert_eq!((done.text.as_str(), done.model.as_str()), ("hello", "gpt-4o-transcribe"));
    assert_eq!(done.usage, Some(usage));
}

#[test]
fn an_answer_without_usage_is_still_a_transcript() {
    let done = transcribe_openai_with_usage(&answers(200, r#"{"text":"hello"}"#), "key", &input(None)).unwrap();
    assert_eq!((done.text.as_str(), done.usage), ("hello", None));
    assert_eq!(transcribe_openai(&answers(200, r#"{"text":"hello"}"#), "key", &input(None)).unwrap(), "hello");
}

#[test]
fn gemini_returns_the_text_and_the_usage_it_reported() {
    let body = r#"{"steps":[{"type":"model_output","content":[{"type":"text","text":"hello"}]}],"usage":{"total_tokens":140}}"#;
    let done = transcribe_gemini_with_usage(&answers(200, body), "key", &input(None)).unwrap();
    assert_eq!((done.text.as_str(), done.model.as_str()), ("hello", GEMINI_TRANSCRIPTION_MODEL));
    assert_eq!(done.usage.and_then(|u| u.get("total_tokens").and_then(Value::as_f64)), Some(140.0));
}

#[test]
fn a_refused_unreadable_or_unreachable_request_is_a_failure() {
    let refused = transcribe_openai_with_usage(&answers(401, "bad key"), "key", &input(None)).unwrap_err();
    assert!(refused.starts_with("Transcription failed: 401") && refused.ends_with("bad key"), "{refused}");
    assert!(transcribe_openai_with_usage(&answers(200, "not json"), "key", &input(None)).is_err());
    assert!(transcribe_gemini_with_usage(&answers(500, ""), "key", &input(None)).is_err());

    // A port nothing listens on any more.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let unreachable = transcribe_gemini_with_usage(&format!("http://{closed}"), "key", &input(None)).unwrap_err();
    assert!(unreachable.starts_with("fetch failed"), "{unreachable}");
}
