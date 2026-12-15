//! Rust only: the desktop's phone relay over a fake Google socket
//! (`main/services/aiden-remote-live-voice-main.ts` has no TypeScript test of its own).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_live::gemini_live::protocol::{
    GeminiLiveConnectionError, GeminiLiveConnectionErrorCode, GeminiLiveConnector, GeminiLiveWireSession,
    LiveConnectError, LiveConnectParams, LiveConnectorFuture,
};
use aiden_live::gemini_live::service::{LiveStartFailure, safe_gemini_live_start_error};
use aiden_live::remote_live_voice::{
    AidenRemoteLiveVoiceAuthority, AidenRemoteLiveVoiceService, AidenRemoteLiveVoiceStatus,
};
use aiden_live::remote_live_voice_desktop::{
    DesktopLiveVoiceDeps, SavedGoogleCredential, create_desktop_live_voice_service, live_voice_start_failure_message,
};

#[derive(Default)]
struct Google {
    keys: Mutex<Vec<String>>,
    setups: Mutex<Vec<Value>>,
    sent: Mutex<Vec<Value>>,
    closed: Mutex<bool>,
    refuse: Mutex<Option<GeminiLiveConnectionErrorCode>>,
}

struct Wire(Arc<Google>);

impl GeminiLiveWireSession for Wire {
    fn send_client_content(&self, _value: &Value) -> Result<(), String> {
        Ok(())
    }
    fn send_realtime_input(&self, value: &Value) -> Result<(), String> {
        self.0.sent.lock().unwrap().push(value.clone());
        Ok(())
    }
    fn send_tool_response(&self, _value: &Value) -> Result<(), String> {
        Ok(())
    }
    fn close(&self) {
        *self.0.closed.lock().unwrap() = true;
    }
}

fn connector(google: &Arc<Google>) -> Arc<dyn Fn(String) -> GeminiLiveConnector + Send + Sync> {
    let google = Arc::clone(google);
    Arc::new(move |key| {
        google.keys.lock().unwrap().push(key);
        let google = Arc::clone(&google);
        Arc::new(move |params: LiveConnectParams| {
            let google = Arc::clone(&google);
            let opened: LiveConnectorFuture = Box::pin(async move {
                google.setups.lock().unwrap().push(params.setup_json());
                if let Some(code) = google.refuse.lock().unwrap().take() {
                    return Err(LiveConnectError::Connection(GeminiLiveConnectionError { code }));
                }
                (params.callbacks.on_open)();
                (params.callbacks.on_message)(Value::from(serde_json::json!({ "setupComplete": {} })));
                Ok(Arc::new(Wire(google)) as Arc<dyn GeminiLiveWireSession>)
            });
            opened
        })
    })
}

struct Phone;

impl AidenRemoteLiveVoiceAuthority for Phone {
    fn device_id(&self) -> String {
        "phone-1".to_owned()
    }
    fn current(&self) -> bool {
        true
    }
}

struct Desktop {
    google: Arc<Google>,
    settings: Arc<Mutex<Option<Object>>>,
    credential: Arc<Mutex<SavedGoogleCredential>>,
    environment: HashMap<String, String>,
}

impl Desktop {
    fn new() -> Self {
        Self {
            google: Arc::default(),
            settings: Arc::new(Mutex::new(Some(Object::new()))),
            credential: Arc::new(Mutex::new(Ok(Some(("api_key".to_owned(), Some(" saved-key ".to_owned())))))),
            environment: HashMap::new(),
        }
    }

    fn relay(&self) -> Option<AidenRemoteLiveVoiceService> {
        let settings = Arc::clone(&self.settings);
        let credential = Arc::clone(&self.credential);
        create_desktop_live_voice_service(DesktopLiveVoiceDeps {
            environment: self.environment.clone(),
            settings: Arc::new(move || {
                let settings = settings.lock().unwrap().clone();
                Box::pin(async move { settings })
            }),
            credential: Arc::new(move || {
                let credential = credential.lock().unwrap().clone();
                Box::pin(async move { credential })
            }),
            connector: Some(connector(&self.google)),
        })
    }

    fn set(&self, key: &str, value: Value) {
        self.settings.lock().unwrap().get_or_insert_with(Object::new).insert(key, value);
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the relay settles");
}

fn empty() -> Value {
    Value::Object(Object::new())
}

async fn unavailable_reason(relay: &AidenRemoteLiveVoiceService) -> Option<String> {
    match relay.status().await {
        AidenRemoteLiveVoiceStatus::Available { .. } => None,
        AidenRemoteLiveVoiceStatus::Unavailable { reason, .. } => Some(reason.as_str().to_owned()),
    }
}

/// Rust only: a phone's call opens a Google session with the saved key and voice, carries audio, and closes it.
#[tokio::test]
async fn a_phone_call_uses_the_computers_key_and_voice() {
    let desktop = Desktop::new();
    desktop.set("aidenLiveVoice", Value::from("Puck"));
    let relay = desktop.relay().expect("Live ships on");
    assert!(desktop.google.keys.lock().unwrap().is_empty());
    let phone: Arc<dyn AidenRemoteLiveVoiceAuthority> = Arc::new(Phone);
    let call = relay.start(Arc::clone(&phone), &empty()).await.expect("the call starts");
    assert!(call.camera);
    relay.send_audio(&phone, &call.session_id, &[0u8; 1_280]).expect("audio is accepted");
    let google = Arc::clone(&desktop.google);
    until(move || google.sent.lock().unwrap().iter().any(|value| value.get("audio").is_some())).await;
    assert_eq!(*desktop.google.keys.lock().unwrap(), ["saved-key"]);
    let setup = desktop.google.setups.lock().unwrap()[0].clone();
    let setup = serde_json::to_string(&setup).unwrap();
    assert!(setup.contains("models/gemini-4-live"), "{setup}");
    assert!(setup.contains(r#""voiceName":"Puck""#), "{setup}");
    // Turning Aiden Live off ends the call that is already running.
    desktop.set("aidenLiveEnabled", Value::Bool(false));
    relay.recheck_availability().await;
    assert!(*desktop.google.closed.lock().unwrap());
    assert_eq!(relay.active_count(), 0);
}

/// Rust only: a refused call ends with fixed text, never Google's.
///
/// As in TypeScript, the protocol's `error` event ends the call before `start` rejects, so the phone
/// gets the general text here and the specific one only when `start` fails without that event.
#[tokio::test]
async fn a_refused_call_ends_with_fixed_text() {
    let desktop = Desktop::new();
    *desktop.google.refuse.lock().unwrap() = Some(GeminiLiveConnectionErrorCode::Authentication);
    let relay = desktop.relay().expect("Live ships on");
    let phone: Arc<dyn AidenRemoteLiveVoiceAuthority> = Arc::new(Phone);
    let call = relay.start(Arc::clone(&phone), &empty()).await.expect("the call is admitted");
    let mut events = relay.subscribe(&phone, &call.session_id, Arc::new(|| {})).expect("events");
    until(|| relay.active_count() == 0).await;
    let ended = events.pull().events.last().expect("an event").to_value();
    assert_eq!(ended.get("type").and_then(Value::as_str), Some("ended"));
    assert_eq!(ended.get("reason").and_then(Value::as_str), Some("failed"));
    assert_eq!(ended.get("message").and_then(Value::as_str), Some("The Live call stopped on your computer."));
}

/// Rust only: each Google refusal has its own fixed text.
#[test]
fn start_failures_have_fixed_text() {
    use GeminiLiveConnectionErrorCode as Code;
    for (code, message) in [
        (Code::Authentication, "Google rejected the API key on your computer. Replace it in Aiden's Settings."),
        (Code::Quota, "Google Live quota is used up for the API key on your computer."),
        (Code::ModelUnavailable, "Google Live is unavailable for the API key or region on your computer."),
        (Code::ServiceUnavailable, "Google Live is temporarily unavailable. Try again shortly."),
        (Code::Network, "Your computer could not reach Google Live. Check its network and try again."),
    ] {
        let failure = LiveStartFailure::Connection(GeminiLiveConnectionError { code });
        assert_eq!(live_voice_start_failure_message(&safe_gemini_live_start_error(failure).reason), message);
    }
    let other = LiveStartFailure::Other("AIza-secret rejected".to_owned());
    assert_eq!(
        live_voice_start_failure_message(&safe_gemini_live_start_error(other).reason),
        "The Live call could not start."
    );
}

/// Rust only: what is saved on the computer decides whether phones may call.
#[tokio::test]
async fn availability_follows_the_saved_key_and_the_switches() {
    let desktop = Desktop::new();
    let relay = desktop.relay().expect("Live ships on");
    assert_eq!(unavailable_reason(&relay).await, None);
    for (saved, reason) in [
        (Err("locked".to_owned()), "unavailable"),
        (Ok(None), "missing_google_credential"),
        (Ok(Some(("oauth".to_owned(), None))), "google_oauth_unsupported"),
        (Ok(Some(("api_key".to_owned(), Some("  ".to_owned())))), "google_api_key_invalid"),
    ] {
        *desktop.credential.lock().unwrap() = saved;
        assert_eq!(unavailable_reason(&relay).await.as_deref(), Some(reason));
    }
    // Settings that can't be read don't prove Live is on.
    let desktop = Desktop::new();
    *desktop.settings.lock().unwrap() = None;
    assert!(unavailable_reason(&desktop.relay().expect("Live ships on")).await.is_some());
    // The kill switches: no relay at all, or a relay without camera stills.
    let mut desktop = Desktop::new();
    desktop.environment.insert("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN".to_owned(), "0".to_owned());
    let status = desktop.relay().expect("voice stays on").status().await;
    assert!(matches!(status, AidenRemoteLiveVoiceStatus::Available { camera: false, .. }));
    desktop.environment.insert("AIDEN_EXPERIMENTAL_GEMINI_LIVE".to_owned(), "0".to_owned());
    assert!(desktop.relay().is_none());
}
