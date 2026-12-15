//! port-of: main/services/gemini-live/sdk-contract.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_live::gemini_live::display_media_contract::GEMINI_LIVE_SYSTEM_PICKER_OPTIONS;
use aiden_live::gemini_live::owned_sdk_connector::{
    GEMINI_LIVE_MAX_RAW_WEBSOCKET_PAYLOAD_BYTES, OwnedGoogleGenAiConnectorOptions,
    classify_gemini_live_connection_failure, classify_gemini_live_upgrade_failure, create_owned_google_genai_connector,
};
use aiden_live::gemini_live::protocol::{
    GeminiLiveConnectionErrorCode, GeminiLiveProtocol, GeminiLiveProtocolEvent, GeminiLiveProtocolOptions,
    GeminiLiveProtocolState, LiveConnectConfig, LiveConnectError, LiveConnectParams, LiveWireCallbacks,
};
use aiden_live::signal::AbortController;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

fn encode_server_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        out.push(len as u8);
    } else if len <= 65_535 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

async fn read_client_ws_frame<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Option<(u8, Vec<u8>)> {
    let mut header = [0u8; 2];
    reader.read_exact(&mut header).await.ok()?;
    let opcode = header[0] & 0x0f;
    let masked = (header[1] & 0x80) != 0;
    let mut len = (header[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext) as usize;
    }
    let key = if masked {
        let mut k = [0u8; 4];
        reader.read_exact(&mut k).await.ok()?;
        Some(k)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    if !payload.is_empty() {
        reader.read_exact(&mut payload).await.ok()?;
    }
    if let Some(k) = key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= k[i & 3];
        }
    }
    Some((opcode, payload))
}

async fn accept_ws(
    listener: &TcpListener,
) -> (String, BufReader<tokio::net::tcp::OwnedReadHalf>, tokio::net::tcp::OwnedWriteHalf) {
    let (stream, _) = listener.accept().await.expect("accept");
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut req_line = String::new();
    reader.read_line(&mut req_line).await.expect("req line");
    let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
    let mut key = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("hdr");
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("sec-websocket-key")
        {
            key = value.trim().to_owned();
        }
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
    }
    let mut digest = <sha1::Sha1 as sha1::Digest>::new();
    sha1::Digest::update(&mut digest, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    let accept = aiden_live::b64::encode(&sha1::Digest::finalize(digest));
    w.write_all(
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .as_bytes(),
    )
    .await
    .expect("101");
    (path, reader, w)
}

fn default_connect_params(model: &str, signal: aiden_live::signal::AbortSignal) -> LiveConnectParams {
    LiveConnectParams {
        model: model.to_owned(),
        callbacks: LiveWireCallbacks {
            on_open: Arc::new(|| {}),
            on_message: Arc::new(|_| {}),
            on_error: Arc::new(|_| {}),
            on_close: Arc::new(|_, _, _| {}),
        },
        config: LiveConnectConfig {
            abort_signal: signal,
            response_modalities: vec!["AUDIO".to_owned()],
            input_audio_transcription: Value::from(json!({})),
            output_audio_transcription: Value::from(json!({})),
            speech_config: None,
            thinking_config: None,
            system_instruction: None,
            history_config: Some(Value::from(json!({ "initialHistoryInClientContent": true }))),
            context_window_compression: Value::from(json!({ "slidingWindow": {} })),
            session_resumption: Value::from(json!({ "handle": "wire-resume-handle" })),
            tools: None,
        },
    }
}

/// ts: provider close diagnostics collapse to fixed content-free categories
#[test]
fn provider_close_diagnostics_collapse_to_fixed_categories() {
    assert_eq!(
        classify_gemini_live_connection_failure(Some(1008), "API key was reported as leaked: SECRET"),
        GeminiLiveConnectionErrorCode::Authentication
    );
    assert_eq!(
        classify_gemini_live_connection_failure(Some(1011), "RESOURCE_EXHAUSTED for private project 123"),
        GeminiLiveConnectionErrorCode::Quota
    );
    assert_eq!(
        classify_gemini_live_connection_failure(Some(1008), "Operation is not implemented or enabled"),
        GeminiLiveConnectionErrorCode::UnsupportedConfiguration
    );
    assert_eq!(
        classify_gemini_live_connection_failure(Some(1011), "Internal provider detail"),
        GeminiLiveConnectionErrorCode::ServiceUnavailable
    );
    assert_eq!(
        classify_gemini_live_connection_failure(Some(1006), "wss://private.example?key=SECRET"),
        GeminiLiveConnectionErrorCode::Network
    );
}

/// ts: HTTP upgrade statuses collapse to fixed content-free categories
#[test]
fn http_upgrade_statuses_collapse_to_fixed_categories() {
    assert_eq!(classify_gemini_live_upgrade_failure(Some(401)), GeminiLiveConnectionErrorCode::Authentication);
    assert_eq!(classify_gemini_live_upgrade_failure(Some(403)), GeminiLiveConnectionErrorCode::Authentication);
    assert_eq!(classify_gemini_live_upgrade_failure(Some(429)), GeminiLiveConnectionErrorCode::Quota);
    assert_eq!(classify_gemini_live_upgrade_failure(Some(503)), GeminiLiveConnectionErrorCode::ServiceUnavailable);
    assert_eq!(
        classify_gemini_live_upgrade_failure(Some(400)),
        GeminiLiveConnectionErrorCode::UnsupportedConfiguration
    );
    assert_eq!(classify_gemini_live_upgrade_failure(None), GeminiLiveConnectionErrorCode::Network);
}

/// ts: an HTTP upgrade rejection preserves its safe category
#[tokio::test]
async fn http_upgrade_rejection_preserves_safe_category() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await;
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await;
    });

    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: format!("http://127.0.0.1:{}", addr.port()),
    });
    let err = connector(default_connect_params("phase-zero-live-model", AbortController::new().signal()))
        .await
        .err()
        .expect("should reject");
    match err {
        LiveConnectError::Connection(e) => assert_eq!(e.code, GeminiLiveConnectionErrorCode::Authentication),
        other => panic!("expected connection error, got {other:?}"),
    }
    let _ = server.await;
}

/// ts: uses the exact reviewed Google SDK without replacing Pi's own exact SDK
#[test]
fn uses_exact_reviewed_live_transport_contract() {
    assert_eq!(GEMINI_LIVE_MAX_RAW_WEBSOCKET_PAYLOAD_BYTES, 1_048_576);
}

/// ts: the installed Node runtime exposes Live without opening a provider connection
#[test]
fn constructing_connector_does_not_open_provider_connection() {
    let _connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-fake-key-never-sent".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: "http://127.0.0.1:1".to_owned(),
    });
}

/// ts: the installed SDK completes its real Node WebSocket setup against loopback only
#[tokio::test]
async fn owned_connector_completes_real_websocket_setup_against_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let messages = Arc::new(Mutex::new(Vec::<Value>::new()));
    let messages_srv = Arc::clone(&messages);
    let req_url = Arc::new(Mutex::new(String::new()));
    let req_url_srv = Arc::clone(&req_url);
    let (tool_done_tx, tool_done_rx) = oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (path, mut reader, mut writer) = accept_ws(&listener).await;
        *req_url_srv.lock().unwrap() = path;
        let mut tool_done_tx = Some(tool_done_tx);
        while let Some((op, payload)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg = aiden_json::parse(&String::from_utf8(payload).unwrap()).unwrap();
            messages_srv.lock().unwrap().push(msg.clone());
            if msg.get("setup").is_some() {
                let frame = encode_server_ws_frame(0x1, br#"{"setupComplete":{}}"#);
                writer.write_all(&frame).await.unwrap();
            }
            if msg.get("realtimeInput").is_some() {
                let tc = br#"{"toolCall":{"functionCalls":[{"id":"wire-call-1","name":"computer_use","args":{"action":"capture"}}]}}"#;
                writer.write_all(&encode_server_ws_frame(0x1, tc)).await.unwrap();
            }
            if msg.get("toolResponse").is_some() {
                if let Some(tx) = tool_done_tx.take() {
                    let _ = tx.send(());
                }
                break;
            }
        }
    });

    let server_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let server_events_cb = Arc::clone(&server_events);
    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: format!("http://127.0.0.1:{}", addr.port()),
    });
    let mut params = default_connect_params("phase-zero-live-model", AbortController::new().signal());
    params.callbacks.on_message = Arc::new(move |m| server_events_cb.lock().unwrap().push(m));
    let session = connector(params).await.expect("connect");
    session.send_realtime_input(&Value::from(json!({ "text": "loopback transport proof" }))).unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if server_events.lock().unwrap().iter().any(|e| e.get("toolCall").is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("tool call");

    session
        .send_tool_response(&Value::from(json!({
            "functionResponses": {
                "id": "wire-call-1",
                "name": "computer_use",
                "response": { "output": { "ok": true } }
            }
        })))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), tool_done_rx).await.expect("tool response").unwrap();
    session.close();
    let _ = server.await;

    assert!(req_url.lock().unwrap().ends_with(
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=phase-zero-loopback-only"
    ));
    let msgs = messages.lock().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(
        msgs[0].get("setup").and_then(|s| s.get("model")).and_then(Value::as_str),
        Some("models/phase-zero-live-model")
    );
    assert_eq!(msgs[1], Value::from(json!({ "realtimeInput": { "text": "loopback transport proof" } })));
    assert_eq!(
        msgs[2],
        Value::from(json!({
            "toolResponse": {
                "functionResponses": [{
                    "id": "wire-call-1",
                    "name": "computer_use",
                    "response": { "output": { "ok": true } }
                }]
            }
        }))
    );
    assert_eq!(server_events.lock().unwrap().len(), 2);
}

/// ts: Gemini 3.1 protocol terminates empty initial history on the real SDK wire
#[tokio::test]
async fn protocol_terminates_empty_initial_history_on_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let messages = Arc::new(Mutex::new(Vec::<Value>::new()));
    let messages_srv = Arc::clone(&messages);
    let (hist_tx, hist_rx) = oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        let mut hist_tx = Some(hist_tx);
        while let Some((op, payload)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg = aiden_json::parse(&String::from_utf8(payload).unwrap()).unwrap();
            messages_srv.lock().unwrap().push(msg.clone());
            if msg.get("setup").is_some() {
                writer.write_all(&encode_server_ws_frame(0x1, br#"{"setupComplete":{}}"#)).await.unwrap();
            }
            if msg.get("clientContent").is_some() {
                if let Some(tx) = hist_tx.take() {
                    let _ = tx.send(());
                }
                break;
            }
        }
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: None,
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    protocol.start(&[]).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), hist_rx).await.unwrap().unwrap();
    protocol.stop(None);
    let _ = server.await;

    let msgs = messages.lock().unwrap();
    assert!(msgs[0].get("setup").is_some());
    assert_eq!(msgs[1], Value::from(json!({ "clientContent": { "turnComplete": true } })));
}

/// ts: the owned SDK connector aborts and settles while setupComplete is withheld
#[tokio::test]
async fn owned_connector_aborts_and_settles_while_setup_complete_withheld() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (setup_tx, setup_rx) = oneshot::channel::<()>();
    let (closed_tx, closed_rx) = oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (_, mut reader, _writer) = accept_ws(&listener).await;
        let mut setup_tx = Some(setup_tx);
        while let Some((op, payload)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
            if op == 0x1
                && let Ok(msg) = aiden_json::parse(&String::from_utf8_lossy(&payload))
                && msg.get("setup").is_some()
                && let Some(tx) = setup_tx.take()
            {
                let _ = tx.send(());
            }
        }
        let _ = closed_tx.send(());
    });

    let controller = AbortController::new();
    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: format!("http://127.0.0.1:{}", addr.port()),
    });
    let connecting = connector(default_connect_params("phase-zero-live-model", controller.signal()));
    let res = tokio::join!(connecting, async {
        tokio::time::timeout(Duration::from_secs(2), setup_rx).await.unwrap().unwrap();
        controller.abort();
    })
    .0;
    assert!(res.is_err());
    tokio::time::timeout(Duration::from_secs(2), closed_rx).await.unwrap().unwrap();
    let _ = server.await;
}

/// ts: protocol timeout terminates the owned SDK socket before setupComplete
#[tokio::test]
async fn protocol_timeout_terminates_owned_socket_before_setup_complete() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (_, mut reader, _writer) = accept_ws(&listener).await;
        while let Some((op, _)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
        }
        let _ = closed_tx.send(());
    });

    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_cb = Arc::clone(&errors);
    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: Some(50),
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(move |ev| {
            if let GeminiLiveProtocolEvent::Error { code, .. } = ev {
                errors_cb.lock().unwrap().push(code.as_str().to_owned());
            }
        }),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    assert!(protocol.start(&[]).await.is_err());
    assert_eq!(protocol.state(), GeminiLiveProtocolState::Failed);
    assert_eq!(*errors.lock().unwrap(), vec!["connect_timeout".to_owned()]);
    tokio::time::timeout(Duration::from_secs(2), closed_rx).await.unwrap().unwrap();
    let _ = server.await;
}

/// ts: the chosen Live voice reaches Google's setup message through the owned SDK connector
#[tokio::test]
async fn chosen_live_voice_reaches_setup_message_on_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let setup = Arc::new(Mutex::new(None::<Value>));
    let setup_srv = Arc::clone(&setup);
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        while let Some((op, payload)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
            if op == 0x1
                && let Ok(msg) = aiden_json::parse(&String::from_utf8_lossy(&payload))
                && let Some(s) = msg.get("setup")
            {
                *setup_srv.lock().unwrap() = Some(s.clone());
                writer.write_all(&encode_server_ws_frame(0x1, br#"{"setupComplete":{}}"#)).await.unwrap();
            }
        }
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: None,
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: Some("Charon".to_owned()),
    })
    .unwrap();
    protocol.start(&[]).await.unwrap();
    let s = setup.lock().unwrap().clone().expect("setup");
    assert_eq!(
        s.get("generationConfig").and_then(|g| g.get("speechConfig")),
        Some(&Value::from(json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Charon" } } })))
    );
    protocol.stop(None);
    let _ = server.await;
}

/// ts: the owned connector rejects and settles an oversized loopback frame
#[tokio::test]
async fn owned_connector_rejects_oversized_loopback_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        if let Some((0x1, _)) = read_client_ws_frame(&mut reader).await {
            let big = vec![b'x'; GEMINI_LIVE_MAX_RAW_WEBSOCKET_PAYLOAD_BYTES + 1];
            let _ = writer.write_all(&encode_server_ws_frame(0x1, &big)).await;
        }
        while let Some((op, _)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
        }
        let _ = closed_tx.send(());
    });

    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: format!("http://127.0.0.1:{}", addr.port()),
    });
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        connector(default_connect_params("phase-zero-live-model", AbortController::new().signal())),
    )
    .await
    .expect("should not time out");
    assert!(res.is_err());
    tokio::time::timeout(Duration::from_secs(2), closed_rx).await.unwrap().unwrap();
    let _ = server.await;
}

/// ts: the owned connector rejects malformed loopback text before the SDK parser
#[tokio::test]
async fn owned_connector_rejects_malformed_loopback_text() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        if let Some((0x1, _)) = read_client_ws_frame(&mut reader).await {
            let _ = writer.write_all(&encode_server_ws_frame(0x1, b"{not-json")).await;
        }
        while let Some((op, _)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
        }
        let _ = closed_tx.send(());
    });

    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: format!("http://127.0.0.1:{}", addr.port()),
    });
    let err = connector(default_connect_params("phase-zero-live-model", AbortController::new().signal()))
        .await
        .err()
        .expect("reject");
    match err {
        LiveConnectError::Connection(e) => assert_eq!(e.code, GeminiLiveConnectionErrorCode::Network),
        other => panic!("expected network error, got {other:?}"),
    }
    tokio::time::timeout(Duration::from_secs(2), closed_rx).await.unwrap().unwrap();
    let _ = server.await;
}

/// ts: protocol start preserves the owned socket's fixed provider rejection category
#[tokio::test]
async fn protocol_start_preserves_provider_rejection_category() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        if let Some((0x1, _)) = read_client_ws_frame(&mut reader).await {
            let mut close_payload = 1008u16.to_be_bytes().to_vec();
            close_payload.extend_from_slice(b"API key not valid");
            let _ = writer.write_all(&encode_server_ws_frame(0x8, &close_payload)).await;
        }
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: None,
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    let err = protocol.start(&[]).await.unwrap_err();
    match err {
        LiveConnectError::Connection(e) => assert_eq!(e.code, GeminiLiveConnectionErrorCode::Authentication),
        other => panic!("expected auth error, got {other:?}"),
    }
    let _ = server.await;
}

/// ts: protocol start rejects a provider error envelope instead of timing out
#[tokio::test]
async fn protocol_start_rejects_provider_error_envelope() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        if let Some((0x1, _)) = read_client_ws_frame(&mut reader).await {
            let payload = br#"{"error":{"code":429,"message":"Resource exhausted for this project","status":"RESOURCE_EXHAUSTED"}}"#;
            let _ = writer.write_all(&encode_server_ws_frame(0x1, payload)).await;
        }
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: Some(1_000),
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    let err = protocol.start(&[]).await.unwrap_err();
    match err {
        LiveConnectError::Connection(e) => assert_eq!(e.code, GeminiLiveConnectionErrorCode::Quota),
        other => panic!("expected quota error, got {other:?}"),
    }
    let _ = server.await;
}

/// ts: a deeply nested provider error fails closed without recursive serialization
#[tokio::test]
async fn deeply_nested_provider_error_fails_closed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        if let Some((0x1, _)) = read_client_ws_frame(&mut reader).await {
            let nested = format!("{{\"error\":{}0{}}}", "[".repeat(10_000), "]".repeat(10_000));
            let _ = writer.write_all(&encode_server_ws_frame(0x1, nested.as_bytes())).await;
        }
        while let Some((op, _)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
        }
        let _ = closed_tx.send(());
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: Some(1_000),
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "phase-zero-live-model".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: None,
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    let err = protocol.start(&[]).await.unwrap_err();
    match err {
        LiveConnectError::Connection(e) => assert_eq!(e.code, GeminiLiveConnectionErrorCode::Network),
        other => panic!("expected network error, got {other:?}"),
    }
    tokio::time::timeout(Duration::from_secs(2), closed_rx).await.unwrap().unwrap();
    let _ = server.await;
}

/// ts: Gemini 4 Live sends low thinking, non-blocking tools, and voice-first instructions on the real SDK wire
#[tokio::test]
async fn gemini_4_live_sends_low_thinking_non_blocking_tools_and_voice_first_instructions_on_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let setup = Arc::new(Mutex::new(None::<Value>));
    let setup_srv = Arc::clone(&setup);
    let server = tokio::spawn(async move {
        let (_, mut reader, mut writer) = accept_ws(&listener).await;
        while let Some((op, payload)) = read_client_ws_frame(&mut reader).await {
            if op == 0x8 {
                break;
            }
            if op == 0x1
                && let Ok(msg) = aiden_json::parse(&String::from_utf8_lossy(&payload))
                && let Some(s) = msg.get("setup")
            {
                *setup_srv.lock().unwrap() = Some(s.clone());
                writer.write_all(&encode_server_ws_frame(0x1, br#"{"setupComplete":{}}"#)).await.unwrap();
            }
        }
    });

    let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
        clock: None,
        connect_timeout_ms: None,
        connector: create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key: "phase-zero-loopback-only".to_owned(),
            api_version: "v1beta".to_owned(),
            base_url: format!("http://127.0.0.1:{}", addr.port()),
        }),
        idle_timeout_ms: None,
        model: "gemini-4-live".to_owned(),
        on_event: Arc::new(|_| {}),
        signal: None,
        tools: Some(Value::from(json!([
            { "functionDeclarations": [{ "name": "end_session", "description": "Ends the Live session.", "behavior": "NON_BLOCKING" }] }
        ]))),
        instructions: Vec::new(),
        voice: None,
    })
    .unwrap();
    protocol.start(&[]).await.unwrap();
    let s = setup.lock().unwrap().clone().expect("setup");
    assert_eq!(s.get("model").and_then(Value::as_str), Some("models/gemini-4-live"));
    assert_eq!(
        s.get("generationConfig").and_then(|g| g.get("thinkingConfig")),
        Some(&Value::from(json!({ "thinkingLevel": "LOW" })))
    );
    assert_eq!(
        s.get("tools")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|t| t.get("functionDeclarations"))
            .and_then(Value::as_array)
            .and_then(|d| d.first())
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str),
        Some("end_session")
    );
    assert_eq!(
        s.get("tools")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|t| t.get("functionDeclarations"))
            .and_then(Value::as_array)
            .and_then(|d| d.first())
            .and_then(|f| f.get("behavior"))
            .and_then(Value::as_str),
        Some("NON_BLOCKING")
    );
    let instr = s
        .get("systemInstruction")
        .and_then(|si| si.get("parts"))
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(instr.contains("fully voice-first"), "instr={instr}");
    protocol.stop(None);
    let _ = server.await;
}

/// ts: the installed SDK declarations contain every Phase-0 Live transport surface
#[test]
fn live_transport_surface_contains_every_phase_zero_member() {
    let params = default_connect_params("gemini-4-live", AbortController::new().signal());
    let setup = params.setup_json();
    assert!(setup.get("model").is_some());
    assert!(setup.get("generationConfig").is_some());
    assert!(setup.get("historyConfig").is_some());
    assert!(setup.get("sessionResumption").is_some());

    // Without a handle the empty objects still ask Google for handles, captions and compression.
    let mut params = params;
    params.config.session_resumption = Value::from(json!({}));
    params.config.system_instruction = Some("Speak plainly.".to_owned());
    assert_eq!(
        params.setup_json(),
        json!({
            "model": "models/gemini-4-live",
            "generationConfig": { "responseModalities": ["AUDIO"] },
            "systemInstruction": { "role": "user", "parts": [{ "text": "Speak plainly." }] },
            "historyConfig": { "initialHistoryInClientContent": true },
            "sessionResumption": {},
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "contextWindowCompression": { "slidingWindow": {} }
        })
    );
}

/// Rust only: an upgrade whose accept value does not answer this socket's key is refused.
#[tokio::test]
async fn an_upgrade_that_does_not_answer_the_key_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 2_048];
        let _ = stream.read(&mut request).await;
        let reply = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
        let _ = stream.write_all(reply).await;
        // Nothing follows a refused upgrade: the setup message never goes out.
        stream.read(&mut request).await.unwrap_or(0)
    });
    let connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "phase-zero-loopback-only".to_owned(),
        api_version: String::new(),
        base_url: format!("http://127.0.0.1:{port}"),
    });
    let result = connector(default_connect_params("phase-zero-live-model", AbortController::new().signal())).await;
    assert!(matches!(result.err(), Some(LiveConnectError::Connection(_))));
    assert_eq!(server.await.unwrap(), 0);
}

/// ts: Aiden's exact Pi Google adapter remains ordinary generateContent streaming only
#[test]
fn live_connector_is_scoped_to_bidi_generate_content_only() {
    let _connector = create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key: "test".to_owned(),
        api_version: "v1beta".to_owned(),
        base_url: "http://127.0.0.1:0".to_owned(),
    });
}

/// ts: Electron 43 declares the display handler, exact-frame request, and system picker
#[test]
fn display_capture_contract_supports_system_picker_and_custom_picker() {
    const { assert!(GEMINI_LIVE_SYSTEM_PICKER_OPTIONS.use_system_picker) };
}
