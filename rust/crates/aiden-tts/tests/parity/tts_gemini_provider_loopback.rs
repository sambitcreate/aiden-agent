//! port-of: main/services/tts/gemini-provider.loopback.test.ts

use aiden_tts::{
    GeminiTtsProvider, TtsErrorCode, TtsModelId, TtsProviderPort, TtsSynthesisUsage, TtsSynthesisWireRequest,
    TtsWireAudioMime, build_tts_interaction_body,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

struct CapturedRequest {
    method: String,
    path: String,
    auth_header: Option<String>,
    body: Value,
}

fn wav_base64() -> String {
    let samples = vec![0u8; 32];
    let mut bytes = vec![0u8; 44 + samples.len()];
    bytes[0..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&((36 + samples.len()) as u32).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&1u16.to_le_bytes());
    bytes[24..28].copy_from_slice(&24000u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&48000u32.to_le_bytes());
    bytes[32..34].copy_from_slice(&2u16.to_le_bytes());
    bytes[34..36].copy_from_slice(&16u16.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&(samples.len() as u32).to_le_bytes());
    bytes[44..].copy_from_slice(&samples);
    BASE64.encode(bytes)
}

fn interaction_json() -> Value {
    json!({
        "id": "interaction-test-1",
        "status": "completed",
        "steps": [
            {
                "type": "model_output",
                "content": [
                    {
                        "type": "audio",
                        "mime_type": "audio/wav",
                        "data": wav_base64(),
                        "sample_rate": 24000,
                        "channels": 1,
                    }
                ]
            }
        ],
        "usage": { "total_input_tokens": 7, "total_output_tokens": 640 }
    })
}

fn run_loopback_once(status: u16, response_json: Value) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_owned();
            let path = parts.next().unwrap_or("").to_owned();

            let mut content_length: usize = 0;
            let mut auth_header = None;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let k_lower = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_owned();
                    if k_lower == "content-length" {
                        content_length = val.parse().unwrap_or(0);
                    } else if k_lower == "x-goog-api-key" {
                        auth_header = Some(val);
                    }
                }
            }
            let mut body_buf = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body_buf);
            let body: Value = serde_json::from_slice(&body_buf).unwrap_or(Value::Null);
            captured_bg.lock().unwrap().push(CapturedRequest { method, path, auth_header, body });
            let body_str = serde_json::to_string(&response_json).unwrap();
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                body_str.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), captured)
}

/// ts: provider synthesis serializes the exact reviewed body through the real SDK
#[test]
fn provider_synthesis_serializes_the_exact_reviewed_body_through_the_real_sdk() {
    let (base_url, captured) = run_loopback_once(200, interaction_json());
    let provider = GeminiTtsProvider::with_base_url(base_url);
    let body = build_tts_interaction_body(&TtsSynthesisWireRequest {
        model: TtsModelId::Gemini38FlashTts,
        transcript: "Read this segment exactly.".to_owned(),
        voice: "Kore".to_owned(),
        style: "calm delivery".to_owned(),
    })
    .unwrap();
    let abort = Arc::new(AtomicBool::new(false));
    let result = provider.synthesize("loopback-only-key", &body, &abort).unwrap();
    assert_eq!(result.audio.mime_type, TtsWireAudioMime::AudioWav);
    assert_eq!(result.audio.sample_rate, 24_000);
    assert_eq!(result.audio.channels, 1);
    assert_eq!(result.usage, TtsSynthesisUsage { input_tokens: Some(7), output_tokens: Some(640) });

    let reqs = captured.lock().unwrap();
    let req = reqs.last().unwrap();
    assert_eq!(req.method, "POST");
    assert!(req.path.contains("/v1beta/interactions"));
    assert_eq!(req.auth_header.as_deref(), Some("loopback-only-key"));
    assert_eq!(req.body["store"], json!(false));
    assert_eq!(req.body["stream"], json!(false));
    assert_eq!(req.body["model"], json!("gemini-3.8-flash-tts"));
    let json_str = serde_json::to_string(&req.body).unwrap();
    assert_eq!(json_str.matches("Read this segment exactly.").count(), 1);
    assert!(!json_str.contains("previous_interaction_id"));
    assert!(!json_str.contains("system_instruction"));
    assert!(!json_str.contains("\"tools\""));
}

/// ts: provider maps provider rejections onto the closed error union
#[test]
fn provider_maps_provider_rejections_onto_the_closed_error_union() {
    let (base_url, _captured) = run_loopback_once(
        429,
        json!({ "error": { "code": 429, "message": "Resource exhausted", "status": "RESOURCE_EXHAUSTED" } }),
    );
    let provider = GeminiTtsProvider::with_base_url(base_url);
    let body = build_tts_interaction_body(&TtsSynthesisWireRequest {
        model: TtsModelId::Gemini38FlashTts,
        transcript: "Any text.".to_owned(),
        voice: "Kore".to_owned(),
        style: String::new(),
    })
    .unwrap();
    let abort = Arc::new(AtomicBool::new(false));
    let err = provider.synthesize("loopback-only-key", &body, &abort).unwrap_err();
    assert_eq!(err.code, TtsErrorCode::Quota);
}

/// Rust only: the HTTP client's own 10 MB default must not reject a valid, already billed segment.
#[test]
fn a_segment_at_the_audio_limit_is_read_whole() {
    let data = 8 * 1024 * 1024 - 44;
    let mut wav = BASE64.decode(wav_base64()).unwrap()[..44].to_vec();
    wav[4..8].copy_from_slice(&(36 + data as u32).to_le_bytes());
    wav[40..44].copy_from_slice(&(data as u32).to_le_bytes());
    wav.resize(44 + data, 0);
    let mut reply = interaction_json();
    reply["steps"][0]["content"][0]["data"] = json!(BASE64.encode(&wav));
    let (base_url, _) = run_loopback_once(200, reply);
    let body = build_tts_interaction_body(&TtsSynthesisWireRequest {
        model: TtsModelId::Gemini38FlashTts,
        transcript: "Long.".into(),
        voice: "Kore".into(),
        style: String::new(),
    })
    .unwrap();
    let result =
        GeminiTtsProvider::with_base_url(base_url).synthesize("key", &body, &Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(result.audio.bytes.len(), 8 * 1024 * 1024);
}

/// Rust only: a job stopped before its request leaves must not be billed.
#[test]
fn an_aborted_request_is_never_sent() {
    let (base_url, captured) = run_loopback_once(200, interaction_json());
    let body = build_tts_interaction_body(&TtsSynthesisWireRequest {
        model: TtsModelId::Gemini38FlashTts,
        transcript: "Stop.".into(),
        voice: "Kore".into(),
        style: String::new(),
    })
    .unwrap();
    let error = GeminiTtsProvider::with_base_url(base_url)
        .synthesize("key", &body, &Arc::new(AtomicBool::new(true)))
        .unwrap_err();
    assert_eq!(error.code, TtsErrorCode::Network);
    assert!(captured.lock().unwrap().is_empty());
}
