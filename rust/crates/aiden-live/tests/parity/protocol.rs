//! port-of: main/services/gemini-live/protocol.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_live::b64;
use aiden_live::gemini_live::protocol::{
    GEMINI_LIVE_INPUT_SAMPLE_RATE, GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS,
    GEMINI_LIVE_OUTPUT_SAMPLE_RATE, GeminiLiveClock, GeminiLiveConnectionError, GeminiLiveConnectionErrorCode,
    GeminiLiveConnector, GeminiLiveHistoryTurn, GeminiLiveMalformedStage, GeminiLiveProtocol,
    GeminiLiveProtocolErrorCode, GeminiLiveProtocolEvent, GeminiLiveProtocolOptions, GeminiLiveProtocolState,
    GeminiLiveToolResult, GeminiLiveWireSession, LiveConnectParams,
};
use aiden_live::signal::{AbortController, AbortSignal};

struct TimerEntry {
    at: i64,
    callback: Box<dyn FnOnce() + Send>,
}

struct ManualClockState {
    time: i64,
    next_id: u64,
    timers: BTreeMap<u64, TimerEntry>,
}

struct ManualClock {
    state: Mutex<ManualClockState>,
}

impl ManualClock {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(ManualClockState { time: 0, next_id: 1, timers: BTreeMap::new() }) })
    }

    fn advance(&self, delay_ms: i64) {
        let target = { self.state.lock().unwrap().time + delay_ms };
        loop {
            let next = {
                let mut st = self.state.lock().unwrap();
                let candidate = st
                    .timers
                    .iter()
                    .filter(|(_, t)| t.at <= target)
                    .min_by_key(|(id, t)| (t.at, **id))
                    .map(|(id, _)| *id);
                let Some(id) = candidate else {
                    st.time = target;
                    break;
                };
                let entry = st.timers.remove(&id).unwrap();
                st.time = entry.at;
                entry.callback
            };
            next();
        }
    }
}

impl GeminiLiveClock for ManualClock {
    fn now(&self) -> i64 {
        self.state.lock().unwrap().time
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, delay_ms: i64) -> u64 {
        let mut st = self.state.lock().unwrap();
        let id = st.next_id;
        st.next_id += 1;
        let at = st.time + delay_ms;
        st.timers.insert(id, TimerEntry { at, callback });
        id
    }

    fn clear_timeout(&self, timer: u64) {
        self.state.lock().unwrap().timers.remove(&timer);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ReceivedWire {
    kind: &'static str,
    value: Value,
}

struct FakeConnection {
    params: LiveConnectParams,
    received: Mutex<Vec<ReceivedWire>>,
    closed: AtomicBool,
}

impl FakeConnection {
    fn emit(&self, message: Value) {
        (self.params.callbacks.on_message)(message);
    }

    fn disconnect(&self) {
        self.closed.store(true, Ordering::SeqCst);
        (self.params.callbacks.on_close)(1006, "fake provider detail".to_owned(), false);
    }

    fn fail(&self) {
        self.closed.store(true, Ordering::SeqCst);
        (self.params.callbacks.on_error)(Some(GeminiLiveConnectionError {
            code: GeminiLiveConnectionErrorCode::Network,
        }));
    }

    fn received(&self) -> Vec<ReceivedWire> {
        self.received.lock().unwrap().clone()
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl GeminiLiveWireSession for FakeConnection {
    fn send_client_content(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "client_content", value: value.clone() });
        Ok(())
    }

    fn send_realtime_input(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "realtime_input", value: value.clone() });
        Ok(())
    }

    fn send_tool_response(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "tool_response", value: value.clone() });
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

struct FakeLiveServer {
    connections: Mutex<Vec<Arc<FakeConnection>>>,
}

impl FakeLiveServer {
    fn new() -> Arc<Self> {
        Arc::new(Self { connections: Mutex::new(Vec::new()) })
    }

    fn connector(self: &Arc<Self>) -> GeminiLiveConnector {
        let server = Arc::clone(self);
        Arc::new(move |params: LiveConnectParams| {
            let server = Arc::clone(&server);
            Box::pin(async move {
                let conn = Arc::new(FakeConnection {
                    params,
                    received: Mutex::new(Vec::new()),
                    closed: AtomicBool::new(false),
                });
                server.connections.lock().unwrap().push(Arc::clone(&conn));
                (conn.params.callbacks.on_open)();
                Ok(conn as Arc<dyn GeminiLiveWireSession>)
            })
        })
    }

    fn latest(&self) -> Arc<FakeConnection> {
        self.connections.lock().unwrap().last().cloned().expect("connection")
    }

    fn connections(&self) -> Vec<Arc<FakeConnection>> {
        self.connections.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct HarnessOpts {
    clock: Option<Arc<ManualClock>>,
    connect_timeout_ms: Option<i64>,
    connector: Option<GeminiLiveConnector>,
    idle_timeout_ms: Option<i64>,
    model: Option<String>,
    signal: Option<AbortSignal>,
    tools: Option<Value>,
    voice: Option<String>,
}

struct Harness {
    clock: Arc<ManualClock>,
    events: Arc<Mutex<Vec<GeminiLiveProtocolEvent>>>,
    protocol: GeminiLiveProtocol,
    server: Arc<FakeLiveServer>,
}

impl Harness {
    fn new(opts: HarnessOpts) -> Self {
        let server = FakeLiveServer::new();
        let clock = opts.clock.unwrap_or_else(ManualClock::new);
        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
            clock: Some(clock.clone()),
            connect_timeout_ms: opts.connect_timeout_ms,
            connector: opts.connector.unwrap_or_else(|| server.connector()),
            idle_timeout_ms: opts.idle_timeout_ms,
            model: opts.model.unwrap_or_else(|| "gemini-3.1-flash-live-preview".to_owned()),
            on_event: Arc::new(move |ev| events_clone.lock().unwrap().push(ev)),
            signal: opts.signal,
            tools: opts.tools,
            instructions: Vec::new(),
            voice: opts.voice,
        })
        .expect("protocol");
        Self { clock, events, protocol, server }
    }

    fn events(&self) -> Vec<GeminiLiveProtocolEvent> {
        self.events.lock().unwrap().clone()
    }
}

fn jpeg(marker: u8) -> Vec<u8> {
    vec![0xff, 0xd8, marker, 0xff, 0xd9]
}

fn emit_tool_calls(server: &FakeLiveServer, start: usize, count: usize) {
    let mut offset = 0;
    while offset < count {
        let batch = (count - offset).min(8);
        let calls: Vec<Value> = (0..batch)
            .map(|i| {
                Value::from(json!({
                    "id": format!("call-{}", start + offset + i),
                    "name": "computer_use",
                    "args": { "action": "capture" }
                }))
            })
            .collect();
        server.latest().emit(Value::from(json!({ "toolCall": { "functionCalls": calls } })));
        offset += 8;
    }
}

/// ts: seeds ordered history once, then sends conversational text through realtime input
#[tokio::test]
async fn seeds_ordered_history_once_then_sends_text_via_realtime_input() {
    let subject = Harness::new(HarnessOpts::default());
    subject
        .protocol
        .start(&[
            GeminiLiveHistoryTurn { role: "user".to_owned(), text: "Earlier question".to_owned() },
            GeminiLiveHistoryTurn { role: "model".to_owned(), text: "Earlier answer".to_owned() },
        ])
        .await
        .unwrap();

    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    assert_eq!(
        subject.server.latest().received()[0],
        ReceivedWire {
            kind: "client_content",
            value: Value::from(json!({
                "turns": [
                    { "role": "user", "parts": [{ "text": "Earlier question" }] },
                    { "role": "model", "parts": [{ "text": "Earlier answer" }] }
                ],
                "turnComplete": true
            })),
        }
    );

    subject.protocol.send_text("What is visible now?").unwrap();
    assert_eq!(
        subject.server.latest().received()[1],
        ReceivedWire { kind: "realtime_input", value: Value::from(json!({ "text": "What is visible now?" })) }
    );
    let err = subject.protocol.seed_history(&[]).unwrap_err();
    assert!(err.contains("only be seeded once"), "err={err}");

    let config = &subject.server.latest().params.config;
    assert_eq!(config.response_modalities, vec!["AUDIO"]);
    assert_eq!(config.input_audio_transcription, Value::from(json!({})));
    assert_eq!(config.output_audio_transcription, Value::from(json!({})));
    assert_eq!(config.history_config, Some(Value::from(json!({ "initialHistoryInClientContent": true }))));
    assert_eq!(config.context_window_compression, Value::from(json!({ "slidingWindow": {} })));
    assert_eq!(config.session_resumption, Value::from(json!({})));
}

/// ts: a chosen voice asks Gemini for that prebuilt voice; without one the provider default stays
#[tokio::test]
async fn chosen_voice_requests_prebuilt_voice_otherwise_default() {
    let chosen = Harness::new(HarnessOpts { voice: Some("Kore".to_owned()), ..Default::default() });
    chosen.protocol.start(&[]).await.unwrap();
    assert_eq!(
        chosen.server.latest().params.config.speech_config,
        Some(Value::from(json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Kore" } } })))
    );

    let unchosen = Harness::new(HarnessOpts::default());
    unchosen.protocol.start(&[]).await.unwrap();
    assert_eq!(unchosen.server.latest().params.config.speech_config, None);
}

/// ts: Gemini 4 Live and extended-thinking sessions enable low thinking and a voice-first action contract
#[tokio::test]
async fn gemini_4_live_and_extended_thinking_enable_low_thinking_and_voice_first_contract() {
    for model in ["gemini-4-live", "gemini-3.8-live-extended-thinking"] {
        let subject = Harness::new(HarnessOpts {
            model: Some(model.to_owned()),
            tools: Some(Value::from(json!([
                { "functionDeclarations": [{ "name": "computer_use", "description": "Act on the screen." }] }
            ]))),
            ..Default::default()
        });
        subject.protocol.start(&[]).await.unwrap();
        let config = &subject.server.latest().params.config;
        assert_eq!(config.thinking_config, Some(Value::from(json!({ "thinkingLevel": "LOW" }))), "{model}");
        let instr = config.system_instruction.as_deref().unwrap_or("");
        assert!(instr.contains("fully voice-first"), "{model}");
        assert!(instr.contains("without per-action approval prompts"), "{model}");
    }
    let legacy = Harness::new(HarnessOpts { model: Some("gemini-3.8-live".to_owned()), ..Default::default() });
    legacy.protocol.start(&[]).await.unwrap();
    assert_eq!(legacy.server.latest().params.config.thinking_config, None);
}

/// ts: without screen tools, Live is told it cannot act on the screen
#[tokio::test]
async fn without_screen_tools_live_is_told_it_cannot_act_on_screen() {
    let subject = Harness::new(HarnessOpts { model: Some("gemini-4-live".to_owned()), ..Default::default() });
    subject.protocol.start(&[]).await.unwrap();
    let latest = subject.server.latest();
    let instr = latest.params.config.system_instruction.as_deref().unwrap_or("");
    assert!(instr.contains("fully voice-first"));
    assert!(instr.contains("cannot click, type or act on the user's screen"));
    assert!(!instr.contains("Execute the user's requested screen actions"));
}

/// ts: with Aiden's own window tools, Live may act only inside Aiden
#[tokio::test]
async fn with_aiden_window_tools_live_may_act_only_inside_aiden() {
    let subject = Harness::new(HarnessOpts {
        model: Some("gemini-4-live".to_owned()),
        tools: Some(Value::from(json!([
            { "functionDeclarations": [{ "name": "look_at_aiden" }, { "name": "use_aiden" }] }
        ]))),
        ..Default::default()
    });
    subject.protocol.start(&[]).await.unwrap();
    let latest = subject.server.latest();
    let instr = latest.params.config.system_instruction.as_deref().unwrap_or("");
    assert!(instr.contains("act inside Aiden's own window only through your Aiden tools"));
    assert!(instr.contains("cannot act on other apps or the user's screen outside Aiden"));
    assert!(!instr.contains("Execute the user's requested screen actions"));
}

/// ts: accepts only bounded 16 kHz 20-40 ms PCM and emits an exact SDK audio blob
#[tokio::test]
async fn accepts_only_bounded_16khz_pcm_and_emits_exact_sdk_audio_blob() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let mut pcm20ms = vec![0u8; (GEMINI_LIVE_INPUT_SAMPLE_RATE as usize * 2 * 20) / 1_000];
    pcm20ms[0] = 17;
    subject.protocol.send_audio(&pcm20ms).unwrap();
    pcm20ms[0] = 99;

    let mut expected = vec![0u8; 640];
    expected[0] = 17;
    assert_eq!(
        subject.server.latest().received()[1],
        ReceivedWire {
            kind: "realtime_input",
            value: Value::from(json!({
                "audio": { "data": b64::encode(&expected), "mimeType": "audio/pcm;rate=16000" }
            })),
        }
    );
    assert!(subject.protocol.send_audio(&vec![0u8; 638]).unwrap_err().contains("20 and 40"));
    assert!(subject.protocol.send_audio(&vec![0u8; 641]).unwrap_err().contains("signed 16-bit"));
    assert!(subject.protocol.send_audio(&vec![0u8; 1_282]).unwrap_err().contains("20 and 40"));

    let jitter = Harness::new(HarnessOpts::default());
    jitter.protocol.start(&[]).await.unwrap();
    for packet in 0..51 {
        jitter.protocol.send_audio(&vec![0u8; 640]).unwrap();
        if packet < 50 {
            jitter.clock.advance(20);
        }
    }
    assert_eq!(jitter.server.latest().received().len(), 52);

    let rate = Harness::new(HarnessOpts::default());
    rate.protocol.start(&[]).await.unwrap();
    for _ in 0..60 {
        rate.protocol.send_audio(&vec![0u8; 640]).unwrap();
    }
    assert!(rate.protocol.send_audio(&vec![0u8; 640]).unwrap_err().contains("packet-rate limit"));

    let byte_rate = Harness::new(HarnessOpts::default());
    byte_rate.protocol.start(&[]).await.unwrap();
    for _ in 0..30 {
        byte_rate.protocol.send_audio(&vec![0u8; 1_280]).unwrap();
    }
    assert!(byte_rate.protocol.send_audio(&vec![0u8; 1_280]).unwrap_err().contains("packet-rate limit"));
}

/// ts: limits JPEG video to one per second with a one-slot latest-frame-wins queue
#[tokio::test]
async fn limits_jpeg_video_to_one_per_second_with_latest_frame_wins_queue() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    assert_eq!(subject.protocol.send_jpeg(&jpeg(1)).unwrap(), "sent");
    assert_eq!(subject.protocol.send_jpeg(&jpeg(2)).unwrap(), "queued");
    assert_eq!(subject.protocol.send_jpeg(&jpeg(3)).unwrap(), "replaced");
    assert_eq!(subject.server.latest().received().len(), 2);

    subject.clock.advance(999);
    assert_eq!(subject.server.latest().received().len(), 2);
    subject.clock.advance(1);
    assert_eq!(subject.server.latest().received().len(), 3);
    assert_eq!(
        subject.server.latest().received()[2],
        ReceivedWire {
            kind: "realtime_input",
            value: Value::from(json!({
                "video": { "data": b64::encode(&jpeg(3)), "mimeType": "image/jpeg" }
            })),
        }
    );
    assert!(subject.protocol.send_jpeg(&[1, 2, 3, 4]).unwrap_err().contains("JPEG"));
}

/// ts: processes every bounded part and every top-level member of a compound server event
#[tokio::test]
async fn processes_every_bounded_part_and_top_level_member_of_compound_server_event() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let output_pcm = vec![1u8, 0, 2, 0];
    subject.server.latest().emit(Value::from(json!({
        "setupComplete": {},
        "serverContent": {
            "interrupted": true,
            "modelTurn": {
                "parts": [
                    {
                        "inlineData": {
                            "data": b64::encode(&output_pcm),
                            "mimeType": format!("audio/pcm;rate={GEMINI_LIVE_OUTPUT_SAMPLE_RATE}")
                        }
                    },
                    { "text": "visible model text" }
                ]
            },
            "interimInputTranscription": { "text": "hel", "finished": false },
            "inputTranscription": { "text": "hello", "finished": true },
            "outputTranscription": { "text": "hi", "finished": true },
            "generationComplete": true,
            "turnComplete": true,
            "turnCompleteReason": "STOP",
            "waitingForInput": true,
            "groundingMetadata": { "opaque": "ignored" },
            "urlContextMetadata": { "opaque": "ignored" }
        },
        "toolCall": {
            "functionCalls": [
                { "id": "call-1", "name": "computer_use", "args": { "action": "capture" } },
                { "id": "call-2", "name": "computer_use", "args": { "action": "click" } }
            ]
        },
        "toolCallCancellation": { "ids": ["call-2"] },
        "usageMetadata": {
            "promptTokenCount": 12,
            "responseTokenCount": 4,
            "totalTokenCount": 16,
            "thoughtsTokenCount": 2,
            "cachedContentTokenCount": 0,
            "promptTokensDetails": [{ "modality": "AUDIO", "tokenCount": 12 }],
            "responseTokensDetails": [{ "modality": "AUDIO", "tokenCount": 4 }]
        },
        "sessionResumptionUpdate": { "resumable": true, "newHandle": "resume-handle" },
        "goAway": { "timeLeft": "5s" }
    })));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let types: Vec<&str> = subject.events().iter().map(|e| e.type_name()).collect();
    assert_eq!(
        types,
        vec![
            "state",
            "state",
            "ready",
            "playback_flush",
            "audio",
            "model_text",
            "caption",
            "caption",
            "caption",
            "turn",
            "turn",
            "turn",
            "function_call",
            "function_call",
            "function_cancel",
            "usage",
            "resumption",
            "go_away",
            "state",
            "state",
        ]
    );
    let audio = subject.events().into_iter().find(|e| matches!(e, GeminiLiveProtocolEvent::Audio { .. }));
    assert_eq!(audio, Some(GeminiLiveProtocolEvent::Audio { pcm: output_pcm, sample_rate: 24_000 }));
    let conns = subject.server.connections();
    assert_eq!(conns.len(), 2);
    assert!(conns[0].is_closed());
    assert_eq!(conns[1].params.config.session_resumption, Value::from(json!({ "handle": "resume-handle" })));

    subject.protocol.send_text("continues on resumed connection").unwrap();
    assert_eq!(
        subject.server.latest().received()[0],
        ReceivedWire {
            kind: "realtime_input",
            value: Value::from(json!({ "text": "continues on resumed connection" })),
        }
    );
}

/// ts: accepts bounded metadata declared by the pinned Live server schema
#[tokio::test]
async fn accepts_bounded_metadata_declared_by_pinned_live_server_schema() {
    let words64: Vec<Value> = (0..64)
        .map(|i| Value::from(json!({ "word": format!("word-{i}"), "startOffset": format!("{i}s"), "endOffset": format!("{}s", i + 1) })))
        .collect();
    let mut cases: Vec<Value> = vec![
        Value::from(json!({ "setupComplete": { "sessionId": "provider-session" } })),
        Value::from(json!({ "voiceActivity": { "voiceActivityType": "ACTIVITY_START", "audioOffset": "0.5s" } })),
        Value::from(json!({ "voiceActivity": { "type": "ACTIVITY_START", "audioOffset": "0.5s" } })),
        Value::from(json!({ "voiceActivityDetectionSignal": { "vadSignalType": "VAD_SIGNAL_TYPE_SOS" } })),
        Value::from(json!({
            "serverContent": {
                "inputTranscription": {
                    "text": "hello",
                    "finished": true,
                    "languageCode": "en-US",
                    "speakerLabel": "spk_1",
                    "startOffset": "0.25s",
                    "endOffset": "1.5s",
                    "words": []
                }
            }
        })),
        Value::from(json!({
            "serverContent": {
                "modelTurn": {
                    "role": "model",
                    "parts": [{
                        "text": "hello",
                        "thought": false,
                        "thoughtSignature": "c2ln",
                        "audioTranscription": { "text": "hello", "finished": true },
                        "mediaResolution": { "level": "MEDIA_RESOLUTION_LOW" },
                        "partMetadata": { "source": "live" }
                    }]
                }
            }
        })),
        Value::from(json!({
            "serverContent": {
                "modelTurn": {
                    "role": "model",
                    "parts": [{
                        "inlineData": {
                            "data": b64::encode(&vec![0u8; 640]),
                            "displayName": "provider-audio",
                            "mimeType": "audio/pcm;rate=24000"
                        },
                        "audioTranscription": { "text": "hello" }
                    }]
                }
            }
        })),
        Value::from(json!({
            "serverContent": {
                "outputTranscription": { "finished": true, "languageCode": "en-US", "words": [] }
            }
        })),
        Value::from(
            json!({ "serverContent": { "inputTranscription": { "text": "a bounded long utterance", "words": words64 } } }),
        ),
        Value::from(
            json!({ "sessionResumptionUpdate": { "resumable": true, "newHandle": "resume-handle", "lastConsumedClientMessageIndex": "17" } }),
        ),
        Value::from(json!({ "sessionResumptionUpdate": { "resumable": false, "newHandle": "" } })),
        Value::from(
            json!({ "serverContent": { "modelTurn": { "role": "model", "parts": [{ "text": "", "thoughtSignature": "c2ln" }] } } }),
        ),
    ];
    for status in ["INTERACTION_STATUS_UNSPECIFIED", "IN_PROGRESS", "REQUIRES_ACTION", "IDLE"] {
        cases.push(Value::from(json!({ "serverContent": { "turnComplete": true, "interactionStatus": status } })));
    }
    for msg in cases {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg.clone());
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open, "msg={msg:?}");
    }
}

/// ts: default idle guard does not terminate a documented quiet listening interval
#[tokio::test]
async fn default_idle_guard_allows_quiet_listening_interval() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.clock.advance(10 * 60_000);
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    subject.clock.advance(60_000);
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
}

/// ts: bounded thought parts remain private while the session stays open
#[tokio::test]
async fn bounded_thought_parts_remain_private_while_session_stays_open() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "role": "model",
                "parts": [{ "text": "private reasoning", "thought": true, "thoughtSignature": "c2ln" }]
            }
        }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    assert!(
        !subject
            .events()
            .iter()
            .any(|e| matches!(e, GeminiLiveProtocolEvent::ModelText(t) if t == "private reasoning"))
    );

    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "role": "model",
                "parts": [{
                    "inlineData": { "data": b64::encode(&vec![0u8; 640]), "mimeType": "audio/pcm;rate=24000" },
                    "thought": true,
                    "thoughtSignature": "c2ln"
                }]
            }
        }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    assert!(!subject.events().iter().any(|e| matches!(e, GeminiLiveProtocolEvent::Audio { .. })));
}

/// ts: malformed documented metadata fails closed instead of extending provider activity
#[tokio::test]
async fn malformed_documented_metadata_fails_closed() {
    let cases: Vec<Value> = vec![
        Value::from(json!({ "serverContent": { "modelTurn": { "role": "user", "parts": [{ "text": "hello" }] } } })),
        Value::from(json!({ "setupComplete": { "sessionId": 42 } })),
        Value::from(json!({ "setupComplete": { "voiceConsentSignature": "bad" } })),
        Value::from(json!({ "voiceActivity": "bad" })),
        Value::from(json!({ "voiceActivity": { "voiceActivityType": "BAD" } })),
        Value::from(json!({ "voiceActivity": { "type": "BAD" } })),
        Value::from(json!({ "voiceActivity": { "audioOffset": "soon" } })),
        Value::from(json!({ "voiceActivityDetectionSignal": { "vadSignalType": "START_OF_SPEECH" } })),
        Value::from(
            json!({ "serverContent": { "inputTranscription": { "text": "hello", "words": { "word": "hello" } } } }),
        ),
        Value::from(json!({ "serverContent": { "inputTranscription": { "text": "hello", "startOffset": "soon" } } })),
        Value::from(json!({ "serverContent": { "outputTranscription": { "text": "hi", "endOffset": 42 } } })),
        Value::from(
            json!({ "serverContent": { "inputTranscription": { "text": "hello", "words": [{ "word": "hello", "startOffset": "soon" }] } } }),
        ),
        Value::from(json!({ "sessionResumptionUpdate": { "resumable": false, "newHandle": "stale" } })),
        Value::from(json!({ "serverContent": { "modelTurn": { "role": "model", "parts": [{ "text": "" }] } } })),
    ];
    for msg in cases {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg.clone());
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed, "msg={msg:?}");
        assert!(subject.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. }
        )));
    }
}

/// ts: malformed inbound traffic fails the transport closed without extending provider idle
#[tokio::test]
async fn malformed_inbound_traffic_fails_closed_without_extending_idle() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.clock.advance(90);
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [
                    { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": "not base64" } },
                    { "inlineData": { "mimeType": "image/png", "data": "AAAA" } },
                    { "text": "still processed" }
                ]
            }
        },
        "toolCall": {
            "functionCalls": [
                { "id": "bad id", "name": "computer_use", "args": {} },
                { "id": "good-id", "name": "computer_use", "args": { "action": "capture" } }
            ]
        }
    })));

    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.server.latest().is_closed());
    assert_eq!(
        subject
            .events()
            .iter()
            .filter(|e| matches!(
                e,
                GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. }
            ))
            .count(),
        1
    );
    assert!(!subject.events().iter().any(|e| matches!(e, GeminiLiveProtocolEvent::ModelText(_))));
    subject.clock.advance(100);
    assert!(
        !subject.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::IdleTimeout, .. }
        ))
    );
}

/// ts: malformed diagnostics expose only a fixed schema branch
#[tokio::test]
async fn malformed_diagnostics_expose_only_fixed_schema_branch() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "role": "model",
                "parts": [{ "text": "hello", "providerSecretField": "never-log-this" }]
            }
        }
    })));
    let error = subject.events().into_iter().find(|e| {
        matches!(e, GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. })
    });
    assert_eq!(
        error,
        Some(GeminiLiveProtocolEvent::Error {
            code: GeminiLiveProtocolErrorCode::MalformedServerEvent,
            message: "The Live provider sent an invalid event.",
            diagnostic: Some(GeminiLiveMalformedStage::ServerPart),
            diagnostic_detail: None,
        })
    );
    assert!(!format!("{error:?}").contains("never-log-this"));
}

/// ts: an exact empty serverContent envelope is a bounded provider no-op
#[tokio::test]
async fn exact_empty_server_content_is_bounded_noop() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({ "serverContent": {} })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    assert!(!subject.events().iter().any(|e| matches!(e, GeminiLiveProtocolEvent::Error { .. })));
}

/// ts: unsupported Part payload arms fail closed instead of being discarded
#[tokio::test]
async fn unsupported_part_payload_arms_fail_closed() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "role": "model",
                "parts": [{ "text": "hello", "functionCall": { "id": "call", "name": "unsafe", "args": {} } }]
            }
        }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
}

/// ts: rejects unknown server roles and interaction statuses
#[tokio::test]
async fn rejects_unknown_server_roles_and_interaction_statuses() {
    let cases = vec![
        Value::from(
            json!({ "serverContent": { "modelTurn": { "role": "assistant", "parts": [{ "text": "hello" }] } } }),
        ),
        Value::from(json!({ "serverContent": { "turnComplete": true, "interactionStatus": "DONE" } })),
        Value::from(json!({ "serverContent": { "turnComplete": true, "interactionStatus": 1 } })),
    ];
    for msg in cases {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg.clone());
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed, "msg={msg:?}");
    }
}

/// ts: interaction-status diagnostics expose only fixed metadata categories
#[tokio::test]
async fn interaction_status_diagnostics_expose_only_fixed_categories() {
    let cases = [
        (
            Value::from(json!({ "serverContent": { "turnComplete": false, "interactionStatus": "IN_PROGRESS" } })),
            "interaction_turn_false_status_official",
        ),
        (
            Value::from(json!({ "serverContent": { "interactionStatus": "KEY_SENTINEL" } })),
            "interaction_turn_absent_status_invalid",
        ),
    ];
    for (msg, expected_detail) in cases {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg);
        let error = subject.events().into_iter().find(|e| {
            matches!(e, GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. })
        });
        match error {
            Some(GeminiLiveProtocolEvent::Error { diagnostic_detail, .. }) => {
                assert_eq!(diagnostic_detail, Some(expected_detail));
                assert!(!format!("{diagnostic_detail:?}").contains("KEY_SENTINEL"));
            }
            other => panic!("expected error, got {other:?}"),
        }
    }
}

/// ts: validated completion metadata remains meaningful without inventing turn events
#[tokio::test]
async fn validated_completion_metadata_remains_meaningful_without_inventing_turn_events() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": { "turnComplete": true, "interactionStatus": "REQUIRES_ACTION" }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    assert_eq!(
        subject.events().iter().filter(|e| matches!(e, GeminiLiveProtocolEvent::Turn("turn_complete"))).count(),
        1
    );

    let isolated = Harness::new(HarnessOpts::default());
    isolated.protocol.start(&[]).await.unwrap();
    isolated.server.latest().emit(Value::from(json!({ "serverContent": { "interactionStatus": "IN_PROGRESS" } })));
    assert_eq!(isolated.protocol.state(), GeminiLiveProtocolState::Failed);

    let false_flags = Harness::new(HarnessOpts::default());
    false_flags.protocol.start(&[]).await.unwrap();
    false_flags.server.latest().emit(Value::from(json!({
        "serverContent": {
            "generationComplete": false,
            "turnComplete": false,
            "waitingForInput": false,
            "interrupted": false
        }
    })));
    assert_eq!(false_flags.protocol.state(), GeminiLiveProtocolState::Open);
    assert!(!false_flags.events().iter().any(|e| matches!(e, GeminiLiveProtocolEvent::Turn(_))));
}

/// ts: compound server-content diagnostics restore the parent schema branch
#[tokio::test]
async fn compound_server_content_diagnostics_restore_parent_schema_branch() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": { "role": "model", "parts": [{ "text": "hello" }] },
            "turnComplete": "yes"
        }
    })));
    let error = subject.events().into_iter().find(|e| {
        matches!(e, GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. })
    });
    match error {
        Some(GeminiLiveProtocolEvent::Error { diagnostic, .. }) => {
            assert_eq!(diagnostic, Some(GeminiLiveMalformedStage::ServerContentCompletionFlags));
        }
        other => panic!("expected error, got {other:?}"),
    }
}

/// ts: compound events validate atomically before emitting or mutating tool state
#[tokio::test]
async fn compound_events_validate_atomically_before_emitting() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let pcm = vec![1u8, 0, 2, 0];
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [
                    { "text": "must not escape" },
                    { "inlineData": { "data": b64::encode(&pcm), "mimeType": "audio/pcm;rate=24000" } }
                ]
            }
        },
        "toolCall": {
            "functionCalls": [
                { "id": "atomic-good", "name": "computer_use", "args": { "action": "capture" } },
                { "id": "invalid id", "name": "computer_use", "args": {} }
            ]
        }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(!subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::ModelText(_)
            | GeminiLiveProtocolEvent::Audio { .. }
            | GeminiLiveProtocolEvent::FunctionCall { .. }
    )));
}

/// ts: nested inbound schemas reject unknown keys and wrong types
#[tokio::test]
async fn nested_inbound_schemas_reject_unknown_keys_and_wrong_types() {
    let invalid = vec![
        Value::from(json!({ "setupComplete": { "privateSession": "no" } })),
        Value::from(json!({ "serverContent": { "interrupted": "yes" } })),
        Value::from(
            json!({ "serverContent": { "modelTurn": { "role": "model", "parts": [{ "text": "ok", "extra": true }] } } }),
        ),
        Value::from(json!({ "serverContent": { "outputTranscription": { "text": "ok", "confidence": 1 } } })),
        Value::from(
            json!({ "toolCall": { "functionCalls": [{ "id": "call-1", "name": "computer_use", "args": {}, "extra": true }] } }),
        ),
        Value::from(json!({ "toolCallCancellation": { "ids": [], "extra": false } })),
        Value::from(json!({ "usageMetadata": {} })),
        Value::from(json!({ "sessionResumptionUpdate": { "resumable": false, "newHandle": "stale" } })),
        Value::from(json!({ "goAway": { "timeLeft": "1s", "reason": "unknown" } })),
    ];
    for msg in invalid {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg.clone());
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed, "msg={msg:?}");
        assert!(subject.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. }
        )));
    }
}

/// ts: one compound event has a total decoded-content budget
#[tokio::test]
async fn one_compound_event_has_total_decoded_content_budget() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let parts: Vec<Value> = (0..32).map(|_| Value::from(json!({ "text": "x".repeat(16_384) }))).collect();
    let calls: Vec<Value> = (0..4)
        .map(|i| Value::from(json!({ "id": format!("budget-{i}"), "name": "computer_use", "args": { "payload": "a".repeat(32_000) } })))
        .collect();
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": { "parts": parts },
            "inputTranscription": { "text": "i".repeat(16_384) },
            "outputTranscription": { "text": "o".repeat(16_384) }
        },
        "toolCall": { "functionCalls": calls }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ProviderRateLimit, .. }
    )));
    assert!(
        !subject
            .events()
            .iter()
            .any(|e| matches!(e, GeminiLiveProtocolEvent::ModelText(_) | GeminiLiveProtocolEvent::FunctionCall { .. }))
    );
}

/// ts: empty provider envelopes are ignored without refreshing the idle deadline
#[tokio::test]
async fn empty_provider_envelopes_ignored_without_refreshing_idle() {
    let subject = Harness::new(HarnessOpts { idle_timeout_ms: Some(100), ..Default::default() });
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({})));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Open);
    subject.clock.advance(101);
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
}

/// ts: unknown and invalid aggregate events are transport-terminal
#[tokio::test]
async fn unknown_and_invalid_aggregate_events_are_transport_terminal() {
    for msg in [
        Value::from(json!({ "unsupportedProviderField": {} })),
        Value::from(json!({ "usageMetadata": { "totalTokenCount": "1" } })),
    ] {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg);
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
        assert!(subject.server.latest().is_closed());
        assert!(subject.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. }
        )));
    }
}

/// ts: oversized ignored Gemini metadata fails closed within the event budget
#[tokio::test]
async fn oversized_ignored_gemini_metadata_fails_closed() {
    for msg in [
        Value::from(
            json!({ "serverContent": { "groundingMetadata": { "blob": "x".repeat(33_000) }, "turnComplete": true } }),
        ),
        Value::from(
            json!({ "usageMetadata": { "totalTokenCount": 1, "promptTokensDetails": [{ "modality": "AUDIO", "detail": "x".repeat(33_000) }] } }),
        ),
    ] {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        subject.server.latest().emit(msg);
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
        assert!(subject.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::MalformedServerEvent, .. }
        )));
    }
}

/// ts: tool responses preserve correlation but bound the structured result
#[tokio::test]
async fn tool_responses_preserve_correlation_and_bound_result() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "call-1", "name": "computer_use", "args": { "action": "capture" } }] }
    })));
    subject
        .protocol
        .send_tool_result(GeminiLiveToolResult {
            id: "call-1".to_owned(),
            name: "computer_use".to_owned(),
            response: Value::from(json!({ "output": { "ok": true } })),
        })
        .unwrap();
    assert_eq!(
        subject.server.latest().received()[1],
        ReceivedWire {
            kind: "tool_response",
            value: Value::from(json!({
                "functionResponses": {
                    "id": "call-1",
                    "name": "computer_use",
                    "response": { "output": { "ok": true } }
                }
            })),
        }
    );
    assert!(
        subject
            .protocol
            .send_tool_result(GeminiLiveToolResult {
                id: "call-1".to_owned(),
                name: "computer_use".to_owned(),
                response: Value::from(json!({ "output": "x".repeat(40_000) })),
            })
            .unwrap_err()
            .contains("size limit")
    );
    assert!(
        subject
            .protocol
            .send_tool_result(GeminiLiveToolResult {
                id: "call-1".to_owned(),
                name: "computer_use".to_owned(),
                response: Value::from(json!({ "output": { "ok": true } })),
            })
            .unwrap_err()
            .contains("already completed")
    );
    assert!(
        subject
            .protocol
            .send_tool_result(GeminiLiveToolResult {
                id: "never-issued".to_owned(),
                name: "computer_use".to_owned(),
                response: Value::from(json!({ "output": { "ok": true } })),
            })
            .unwrap_err()
            .contains("issued call")
    );
}

/// ts: tool call IDs are session-scoped, idempotent, and cancellation blocks completion
#[tokio::test]
async fn tool_call_ids_are_session_scoped_idempotent_and_cancellation_blocks_completion() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let call = Value::from(json!({ "id": "call-1", "name": "computer_use", "args": { "action": "click" } }));
    subject.server.latest().emit(Value::from(json!({ "toolCall": { "functionCalls": [call.clone(), call.clone()] } })));
    subject.server.latest().emit(Value::from(json!({ "toolCall": { "functionCalls": [call] } })));
    assert_eq!(
        subject.events().iter().filter(|e| matches!(e, GeminiLiveProtocolEvent::FunctionCall { .. })).count(),
        1
    );

    subject.server.latest().emit(Value::from(json!({ "toolCallCancellation": { "ids": ["call-1", "call-1"] } })));
    assert_eq!(
        subject.events().iter().filter(|e| matches!(e, GeminiLiveProtocolEvent::FunctionCancel { .. })).count(),
        1
    );
    assert!(
        subject
            .protocol
            .send_tool_result(GeminiLiveToolResult {
                id: "call-1".to_owned(),
                name: "computer_use".to_owned(),
                response: Value::from(json!({ "output": { "ok": true } })),
            })
            .unwrap_err()
            .contains("already cancelled")
    );
}

/// ts: tool ID ledger has one hard session ceiling across completion, cancellation, and duplicates
#[tokio::test]
async fn tool_id_ledger_has_hard_session_ceiling() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    emit_tool_calls(&subject.server, 0, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS);

    subject
        .protocol
        .send_tool_result(GeminiLiveToolResult {
            id: "call-0".to_owned(),
            name: "computer_use".to_owned(),
            response: Value::from(json!({ "output": { "ok": true } })),
        })
        .unwrap();
    subject.server.latest().emit(Value::from(json!({ "toolCallCancellation": { "ids": ["call-1"] } })));
    subject.server.latest().emit(Value::from(json!({
        "toolCall": {
            "functionCalls": [
                { "id": "call-0", "name": "computer_use", "args": { "action": "capture" } },
                { "id": "call-1", "name": "computer_use", "args": { "action": "capture" } }
            ]
        }
    })));
    assert_eq!(
        subject.events().iter().filter(|e| matches!(e, GeminiLiveProtocolEvent::FunctionCall { .. })).count(),
        GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS
    );

    emit_tool_calls(&subject.server, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS, 1);
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ProviderRateLimit, .. }
    )));
}

/// ts: controlled resumption cannot reset or bypass the session tool ID ledger ceiling
#[tokio::test]
async fn controlled_resumption_cannot_reset_tool_id_ledger_ceiling() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    emit_tool_calls(&subject.server, 0, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS - 1);
    subject.server.latest().emit(Value::from(json!({
        "sessionResumptionUpdate": { "resumable": true, "newHandle": "resume-tool-ledger" },
        "goAway": { "timeLeft": "2s" }
    })));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    emit_tool_calls(&subject.server, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS - 1, 1);
    emit_tool_calls(&subject.server, GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS, 1);
    assert_eq!(subject.server.connections().len(), 2);
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ProviderRateLimit, .. }
    )));
}

/// ts: large provider PCM is rechunked to the renderer queue contract and rate-bounded
#[tokio::test]
async fn large_provider_pcm_is_rechunked_and_rate_bounded() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    let pcm = vec![0u8; GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES * 2 + 48_000];
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [{
                    "inlineData": {
                        "data": b64::encode(&pcm),
                        "mimeType": format!("audio/pcm;rate={GEMINI_LIVE_OUTPUT_SAMPLE_RATE}")
                    }
                }]
            }
        }
    })));
    let audio_lens: Vec<usize> = subject
        .events()
        .into_iter()
        .filter_map(|e| match e {
            GeminiLiveProtocolEvent::Audio { pcm, .. } => Some(pcm.len()),
            _ => None,
        })
        .collect();
    assert_eq!(audio_lens, vec![96_000, 96_000, 48_000]);
    assert!(audio_lens.iter().all(|&len| len <= GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES));

    let burst = vec![0u8; 300_000];
    subject.server.latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [
                    { "inlineData": { "data": b64::encode(&burst), "mimeType": "audio/pcm;rate=24000" } },
                    { "inlineData": { "data": b64::encode(&burst), "mimeType": "audio/pcm;rate=24000" } }
                ]
            }
        }
    })));
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ProviderRateLimit, .. }
    )));
}

/// ts: provider event count has an aggregate rolling rate budget
#[tokio::test]
async fn provider_event_count_has_aggregate_rolling_rate_budget() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    for index in 0..101 {
        if subject.protocol.state() != GeminiLiveProtocolState::Open {
            break;
        }
        subject.server.latest().emit(Value::from(json!({ "usageMetadata": { "totalTokenCount": index } })));
    }
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(subject.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ProviderRateLimit, .. }
    )));
}

/// ts: unexpected disconnect and provider error never auto-restart or expose provider detail
#[tokio::test]
async fn unexpected_disconnect_and_provider_error_never_auto_restart_or_expose_detail() {
    let disconnected = Harness::new(HarnessOpts::default());
    disconnected.protocol.start(&[]).await.unwrap();
    disconnected.server.latest().disconnect();
    assert_eq!(disconnected.protocol.state(), GeminiLiveProtocolState::Disconnected);
    assert_eq!(disconnected.server.connections().len(), 1);
    assert!(
        disconnected
            .events()
            .iter()
            .any(|e| matches!(e, GeminiLiveProtocolEvent::ReconnectRequired { reason: "unexpected_disconnect" }))
    );
    assert!(!format!("{:?}", disconnected.events()).contains("fake provider detail"));

    let errored = Harness::new(HarnessOpts::default());
    errored.protocol.start(&[]).await.unwrap();
    errored.server.latest().fail();
    assert_eq!(errored.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(!format!("{:?}", errored.events()).contains("fake provider detail"));
}

/// ts: GoAway without a resumable handle fails closed instead of reconnecting
#[tokio::test]
async fn go_away_without_resumable_handle_fails_closed() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({ "goAway": { "timeLeft": "1.5s" } })));
    tokio::task::yield_now().await;
    assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
    assert_eq!(subject.server.connections().len(), 1);
    assert!(
        subject
            .events()
            .iter()
            .any(|e| matches!(e, GeminiLiveProtocolEvent::ReconnectRequired { reason: "resumption_unavailable" }))
    );
}

/// ts: connection timeout, idle timeout, and AbortSignal cancellation close every local path
#[tokio::test]
async fn connection_timeout_idle_timeout_and_abort_close_every_path() {
    let connect_clock = ManualClock::new();
    let connecting = Harness::new(HarnessOpts {
        clock: Some(Arc::clone(&connect_clock)),
        connect_timeout_ms: Some(100),
        connector: Some(Arc::new(|_| Box::pin(std::future::pending()))),
        ..Default::default()
    });
    let start_res = tokio::join!(connecting.protocol.start(&[]), async {
        tokio::task::yield_now().await;
        connect_clock.advance(100);
    })
    .0;
    assert!(start_res.is_err());
    assert_eq!(connecting.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(connecting.events().iter().any(|e| matches!(
        e,
        GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::ConnectTimeout, .. }
    )));

    let idle = Harness::new(HarnessOpts { idle_timeout_ms: Some(100), ..Default::default() });
    idle.protocol.start(&[]).await.unwrap();
    idle.clock.advance(100);
    assert_eq!(idle.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(idle.server.latest().is_closed());
    assert!(
        idle.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::IdleTimeout, .. }
        ))
    );

    let controller = AbortController::new();
    let cancelled = Harness::new(HarnessOpts { signal: Some(controller.signal()), ..Default::default() });
    cancelled.protocol.start(&[]).await.unwrap();
    controller.abort();
    assert_eq!(cancelled.protocol.state(), GeminiLiveProtocolState::Closed);
    assert!(cancelled.server.latest().is_closed());
    assert!(
        cancelled
            .events()
            .iter()
            .any(|e| matches!(e, GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::Cancelled, .. }))
    );
}

/// ts: provider idle deadline is independent of continuous outbound media activity
#[tokio::test]
async fn provider_idle_deadline_is_independent_of_outbound_media() {
    let outbound_only = Harness::new(HarnessOpts { idle_timeout_ms: Some(100), ..Default::default() });
    outbound_only.protocol.start(&[]).await.unwrap();
    for _ in 0..4 {
        outbound_only.protocol.send_audio(&vec![0u8; 640]).unwrap();
        outbound_only.clock.advance(25);
    }
    assert_eq!(outbound_only.protocol.state(), GeminiLiveProtocolState::Failed);
    assert!(
        outbound_only.events().iter().any(|e| matches!(
            e,
            GeminiLiveProtocolEvent::Error { code: GeminiLiveProtocolErrorCode::IdleTimeout, .. }
        ))
    );

    let inbound = Harness::new(HarnessOpts { idle_timeout_ms: Some(100), ..Default::default() });
    inbound.protocol.start(&[]).await.unwrap();
    inbound.clock.advance(90);
    inbound.server.latest().emit(Value::from(json!({ "usageMetadata": { "totalTokenCount": 1 } })));
    inbound.clock.advance(90);
    assert_eq!(inbound.protocol.state(), GeminiLiveProtocolState::Open);
    inbound.clock.advance(10);
    assert_eq!(inbound.protocol.state(), GeminiLiveProtocolState::Failed);
}

/// ts: controlled resumption keeps realtime audio and video available without reseeding
#[tokio::test]
async fn controlled_resumption_keeps_realtime_media_available_without_reseeding() {
    let subject = Harness::new(HarnessOpts::default());
    subject.protocol.start(&[]).await.unwrap();
    subject.server.latest().emit(Value::from(json!({
        "sessionResumptionUpdate": { "resumable": true, "newHandle": "resume-media" },
        "goAway": { "timeLeft": "2s" }
    })));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    subject.protocol.send_audio(&vec![0u8; 640]).unwrap();
    subject.protocol.send_jpeg(&jpeg(7)).unwrap();
    let kinds: Vec<&str> = subject.server.latest().received().iter().map(|m| m.kind).collect();
    assert_eq!(kinds, vec!["realtime_input", "realtime_input"]);
    assert_eq!(subject.server.connections().len(), 2);
    assert_eq!(subject.server.latest().params.config.history_config, None);
}

/// Rust only: a reused tool id or an unknown cancellation ends the call instead of hanging it.
///
/// Runs the message off the test thread so a deadlock fails the test.
#[tokio::test]
async fn inconsistent_tool_ids_fail_closed_without_deadlocking() {
    let call = |name: &str| {
        Value::from(json!({ "toolCall": { "functionCalls": [{ "id": "call-1", "name": name, "args": {} }] } }))
    };
    for messages in [
        vec![call("computer_use"), call("app_control")],
        vec![Value::from(json!({ "toolCallCancellation": { "ids": ["never-issued"] } }))],
    ] {
        let subject = Harness::new(HarnessOpts::default());
        subject.protocol.start(&[]).await.unwrap();
        let connection = subject.server.latest();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for message in messages {
                connection.emit(message);
            }
            done.send(()).unwrap();
        });
        finished.recv_timeout(std::time::Duration::from_secs(5)).expect("the message is handled");
        assert_eq!(subject.protocol.state(), GeminiLiveProtocolState::Failed);
        assert!(subject.server.latest().is_closed());
    }
}
