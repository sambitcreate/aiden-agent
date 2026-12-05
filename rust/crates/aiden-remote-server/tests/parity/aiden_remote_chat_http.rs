//! port-of: main/services/aiden-remote-chat-http.test.ts
//!
//! Chat projections over real HTTPS: a stored chat the projection cannot represent fails with
//! a bounded `internal_error` before any success header, and never leaks the stored value.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_remote_host::HostResult;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_server::chats::{ChatBackend, ChatService, ChatServiceDeps};
use aiden_remote_server::server::BindMode;

use crate::aiden_remote_service::Service;
use crate::support::{FakeModels, FakeTurns, text, token};

/// The TS `projectionReadServer`'s `application` and `chatStore`.
#[derive(Default)]
struct Chats(Mutex<Vec<Object>>);

impl Chats {
    fn set(&self, chats: Vec<Value>) {
        *self.0.lock().unwrap() = chats.into_iter().map(|c| c.as_object().cloned().unwrap()).collect();
    }
}

impl ChatBackend for Chats {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.list_all()
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn list_regular(&self, _workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        Ok(self.0.lock().unwrap().iter().filter(|c| c.get("botId").is_none()).cloned().collect())
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok(self.0.lock().unwrap().iter().find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id)).cloned())
    }

    fn create(&self, _workspace_id: &str, _provider_id: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        Ok(self.0.lock().unwrap()[0].clone())
    }

    fn append(&self, chat_id: &str, _message: &Value, _provider_id: &str, _model: &str) -> HostResult<Object> {
        Ok(self.get(chat_id)?.unwrap_or_default())
    }
}

/// Parses JSON text, so stored strings can carry lone surrogates as JS strings can.
fn stored(text: &str) -> Value {
    aiden_json::parse(text).unwrap()
}

fn base_chat(patch: &str) -> Value {
    let mut chat = stored(
        r#"{"id":"chat-1","title":"Remote chat","workspaceId":"workspace-1","providerId":"provider-1","model":"model-1","createdAt":1000,"updatedAt":2000,"messages":[]}"#,
    );
    let patch = stored(patch);
    for (key, value) in patch.as_object().unwrap().iter() {
        chat.as_object_mut().unwrap().insert(key, value.clone());
    }
    chat
}

/// ts: HTTP Chat projections reject invalid stored fields before success headers
#[tokio::test]
async fn http_chat_projections_reject_invalid_stored_fields_before_success_headers() {
    let service = Service::new().await;
    let chats = Arc::new(Chats::default());
    let now = service.now.clone();
    let streams = StreamService::new(StreamOptions::new(
        Arc::new(move || now.load(Ordering::SeqCst)),
        Arc::new(|_, _| false),
        Arc::new(|_, _, _, _| false),
    ))
    .unwrap();
    let chat_service = ChatService::new(ChatServiceDeps {
        store: chats.clone(),
        streams: streams.clone(),
        models: Arc::new(FakeModels),
        turns: Arc::new(FakeTurns::default()),
        now: Arc::new(|| 5_000),
        random: Arc::new(crate::support::CountingRandom::default()),
        uuid: Arc::new(|| "00000001".to_owned()),
    })
    .unwrap();
    let devices = Arc::new(crate::support::FakeDevices {
        auth: crate::support::Auth::Valid,
        device_id: "device-authorized-12345678".to_owned(),
        device_type: aiden_remote_host::state::DeviceType::Iphone,
        capabilities: vec![aiden_remote_proto::Capability::ChatRead],
        accepts_bot: false,
        accepts_progress: false,
        blocked: std::sync::atomic::AtomicBool::new(false),
        calls: Arc::default(),
    });
    let router = Arc::new(aiden_remote_server::router::Router::new(aiden_remote_server::router::RouterDeps {
        instance_id: "instance-1".to_owned(),
        display_name: Arc::new(|| "Studio Mac".to_owned()),
        app_version: "0.30.0".to_owned(),
        platform: None,
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices,
        pairing: None,
        chats: Some(Arc::new(chat_service)),
        streams: Some(streams),
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 5_000),
        random: Arc::new(crate::support::CountingRandom::default()),
        log: Arc::new(|_: &aiden_remote_server::router::RequestLog| {}),
        sse: aiden_remote_server::sse::SseTiming::default(),
        shutdown: tokio_util::sync::CancellationToken::new(),
    }));
    let mut options =
        aiden_remote_server::server::ListenerOptions::new(0, aiden_remote_tls::server_config(&service.tls).unwrap());
    options.bind = BindMode::Loopback;
    let listener = aiden_remote_server::server::bind(&options).await.unwrap();
    let running = aiden_remote_server::server::serve(router, listener, &options).unwrap();
    let client = service.client(&running);
    let credential = token();

    let invalid = [
        (format!(r#"{{"providerId":"{}"}}"#, "p".repeat(257)), "p".repeat(257)),
        (r#"{"createdAt":2000,"updatedAt":1999}"#.to_owned(), "Remote chat".to_owned()),
        (
            format!(r#"{{"messages":[{{"id":"{}","role":"user","content":"Hello","createdAt":1500}}]}}"#, "i".repeat(129)),
            "i".repeat(129),
        ),
        (r#"{"title":"private-title-\ud800-tail"}"#.to_owned(), "private-title".to_owned()),
        (
            r#"{"messages":[{"id":"message-invalid-text","role":"assistant","content":"private-text-\udc00-tail","createdAt":1500}]}"#
                .to_owned(),
            "private-text".to_owned(),
        ),
    ];
    for (patch, forbidden) in &invalid {
        chats.set(vec![base_chat(patch)]);
        let response = client.get("/api/aiden/v1/chats", &credential, &[]).await;
        let serialized = String::from_utf8(response.body.clone()).unwrap();
        assert_eq!(response.status, 500, "{patch}: {serialized}");
        assert_eq!(text(response.json().get("error").unwrap(), "code"), "internal_error");
        assert!(!serialized.contains(forbidden.as_str()), "{patch}");
        assert_eq!(response.header("content-length"), Some(serialized.len().to_string().as_str()));
    }

    chats.set(vec![base_chat("{}")]);
    let valid = client.get("/api/aiden/v1/chats", &credential, &[]).await;
    assert_eq!(valid.status, 200);
    assert_eq!(text(&valid.json().get("chats").unwrap().as_array().unwrap()[0], "id"), "chat-1");

    chats.set(vec![base_chat(
        r#"{"messages":[{"id":"message-emoji-timeline","role":"assistant","content":"😀","createdAt":1500,"timeline":{"version":3,"generationId":"generation-emoji-timeline","status":"completed","startedAt":1000,"finishedAt":1500,"steps":[{"id":"think-1","order":0,"kind":"thinking","startedAt":1000,"updatedAt":1500,"finishedAt":1500,"contentOffset":2}]}}]}"#,
    )]);
    let emoji = client.get("/api/aiden/v1/chats", &credential, &[]).await;
    assert_eq!(emoji.status, 200);
    let body = emoji.json();
    let message = &body.get("chats").unwrap().as_array().unwrap()[0].get("messages").unwrap().as_array().unwrap()[0];
    let offset = message.get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array).unwrap()[0]
        .get("contentOffset")
        .and_then(Value::as_f64);
    assert_eq!(offset, Some(2.0));

    let prefix = "x".repeat(200_000);
    let over = format!(
        r#"{{"id":"chat-over-limit-timeline","title":"Over-limit timeline","messages":[{{"id":"message-over-limit-timeline","role":"assistant","content":"{prefix}private-tail","createdAt":1500,"timeline":{{"version":3,"generationId":"generation-over-limit-timeline","status":"completed","startedAt":1000,"finishedAt":1500,"steps":[{{"id":"think-1","order":0,"kind":"thinking","startedAt":1000,"updatedAt":1500,"finishedAt":1500,"contentOffset":{}}}]}}}}]}}"#,
        prefix.len() + 1
    );
    chats.set(vec![base_chat("{}"), base_chat(&over)]);
    let limited = client.get("/api/aiden/v1/chats", &credential, &[]).await;
    assert_eq!(limited.status, 200);
    let serialized = String::from_utf8(limited.decoded()).unwrap();
    let body = limited.json();
    let listed = body.get("chats").unwrap().as_array().unwrap();
    let ids: Vec<String> = listed.iter().map(|c| text(c, "id")).collect();
    assert_eq!(ids, vec!["chat-1".to_owned(), "chat-over-limit-timeline".to_owned()]);
    let truncated = &listed[1].get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(text(truncated, "text"), prefix);
    assert!(truncated.get("timeline").is_none());
    assert!(!serialized.contains("private-tail"));
    running.stop(Duration::from_secs(1)).await;
}
