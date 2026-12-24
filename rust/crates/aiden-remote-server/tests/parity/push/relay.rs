//! rust-only: a loopback stand-in for the push relay, shared by the hosts' tests.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_crypto::open_push_preview;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::push::{PushOutcome, PushSender, RelaySendRequest};
use base64::Engine as _;

/// The preview key of every phone in these tests.
const KEY: [u8; 32] = [3; 32];

/// Records each alert's title and text, opened with the phone's key.
#[derive(Default)]
pub struct Relay {
    /// Whether the build names no relay.
    pub off: AtomicBool,
    sent: Mutex<Vec<(String, String)>>,
}

impl PushSender for Relay {
    fn is_configured(&self) -> bool {
        !self.off.load(Ordering::SeqCst)
    }

    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
        let body = request.to_value();
        let sealed = body.get("sealed").and_then(Value::as_str).unwrap();
        let preview = open_push_preview(&KEY, request.kind(), sealed).unwrap();
        self.sent.lock().unwrap().push((preview.title, preview.body));
        Box::pin(async { PushOutcome::Sent })
    }
}

impl Relay {
    /// Every alert so far, once there are `count`.
    pub async fn next(&self, count: usize) -> Vec<(String, String)> {
        let filled = async {
            while self.sent.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), filled).await.expect("an alert");
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

/// The `PUT /device/push` body of an iPhone that wants every alert with its text.
pub fn registration() -> Value {
    json!({
        "platform": "ios",
        "apnsEnvironment": "production",
        "token": "a".repeat(64),
        "previewKey": base64::engine::general_purpose::STANDARD.encode(KEY),
        "preferences": {
            "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
            "scheduledTasks": true, "showMessageText": true
        }
    })
}
