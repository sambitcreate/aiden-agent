//! port-of: main/services/aiden-remote-chat-http.test.ts
//!
//! Chat projections over real HTTPS: a stored chat the projection cannot represent fails with
//! a bounded `internal_error` before any success header, and never leaks the stored value.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chats::store::{ChatStore, ChatStoreOptions, NewChat};
use aiden_json::{Object, Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::streams::{StreamOptions, StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{ChatBackend, ChatService, ChatServiceDeps, TurnRefusal, TurnRunner, TurnStart};
use aiden_remote_server::server::BindMode;

use crate::aiden_remote_service::Service;
use crate::support::{FakeModels, FakeTurns, text, token};

/// The TS `projectionReadServer`'s `application` and `chatStore`.
#[derive(Default)]
struct Chats {
    chats: Mutex<Vec<Object>>,
    image: Mutex<Option<(String, u64, Vec<u8>)>>,
    reads: Mutex<Vec<String>>,
}

impl Chats {
    fn set(&self, chats: Vec<Value>) {
        *self.chats.lock().unwrap() = chats.into_iter().map(|c| c.as_object().cloned().unwrap()).collect();
    }

    fn with_image(&self, sha256: &str, bytes: &[u8]) {
        *self.image.lock().unwrap() = Some((sha256.to_owned(), bytes.len() as u64, bytes.to_vec()));
    }
}

impl ChatBackend for Chats {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.list_all()
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        Ok(self.chats.lock().unwrap().clone())
    }

    fn list_regular(&self, _workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        Ok(self.chats.lock().unwrap().iter().filter(|c| c.get("botId").is_none()).cloned().collect())
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok(self.chats.lock().unwrap().iter().find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id)).cloned())
    }

    fn create(&self, _workspace_id: &str, _provider_id: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        Ok(self.chats.lock().unwrap()[0].clone())
    }

    fn append(&self, chat_id: &str, _message: &Value, _provider_id: &str, _model: &str) -> HostResult<Object> {
        Ok(self.get(chat_id)?.unwrap_or_default())
    }

    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        self.reads.lock().unwrap().push(sha256.to_owned());
        let image = self.image.lock().unwrap();
        Ok(image
            .as_ref()
            .filter(|(hash, bytes, _)| hash == sha256 && *bytes == size)
            .map(|(_, _, bytes)| bytes.clone()))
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

/// ts: HTTP attachment content serves a stored chat image by hash and revalidates it
#[tokio::test]
async fn http_attachment_content_serves_a_stored_chat_image_by_hash_and_revalidates_it() {
    use base64::Engine as _;
    use sha2::Digest as _;

    const ONE_PIXEL_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let service = Service::new().await;
    let chats = Arc::new(Chats::default());
    let bytes = base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap();
    let sha256: String = sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    chats.with_image(&sha256, &bytes);
    chats.set(vec![base_chat(&format!(
        r#"{{"messages":[{{"id":"message-1","role":"assistant","content":"Here it is","createdAt":1500,"attachments":[{{"id":"image-1","name":"result.png","mimeType":"image/png","kind":"image","size":{},"sha256":"{}"}}]}}]}}"#,
        bytes.len(),
        sha256
    ))]);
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

    let url = "/api/aiden/v1/chats/chat-1/attachments/image-1/content";
    let first = client.get(url, &credential, &[]).await;
    assert_eq!(first.status, 200, "{:?}", first.json());
    assert_eq!(first.header("content-type"), Some("image/png"));
    assert_eq!(first.header("cache-control"), Some("no-store"));
    assert_eq!(first.header("etag"), Some(format!("\"{sha256}\"").as_str()));
    assert_eq!(first.body, bytes);

    let etag = format!("\"{sha256}\"");
    let again = client.get(url, &credential, &[("if-none-match", &etag)]).await;
    assert_eq!(again.status, 304);
    assert!(again.body.is_empty());

    let stale_etag = format!("\"{}\"", "0".repeat(64));
    let stale = client.get(url, &credential, &[("if-none-match", &stale_etag)]).await;
    assert_eq!(stale.status, 200);
    assert_eq!(stale.body, bytes);

    let chat = client.get("/api/aiden/v1/chats/chat-1", &credential, &[]).await.json();
    let attachment =
        &chat.get("messages").unwrap().as_array().unwrap()[0].get("attachments").unwrap().as_array().unwrap()[0];
    assert_eq!(
        attachment,
        &aiden_json::json!({
            "id": "image-1", "name": "result.png", "mimeType": "image/png", "kind": "image", "size": bytes.len(),
        })
    );
    assert!(chats.reads.lock().unwrap().len() >= 3);
    running.stop(Duration::from_secs(1)).await;
}

/// A turn start over the real HTTP surface, with attachments when the case uses them.
async fn start_turn(
    client: &crate::client::Client,
    credential: &str,
    chat_id: &str,
    key: &str,
    prompt: &str,
    attachments: Option<Vec<String>>,
) -> crate::client::Response {
    let body = match attachments {
        Some(ids) => json!({ "text": prompt, "attachmentIds": ids }),
        None => json!({ "text": prompt }),
    };
    client.post(&format!("/api/aiden/v1/chats/{chat_id}/turns"), credential, key, &body).await
}

/// The case's scripted runner: every turn streams a delta, the first two turns ask for an
/// approval, and an approval's answer streams the assistant text and ends the turn. Cancel
/// ends the turn the way a stopped generation does.
#[derive(Default)]
struct MockedTurns {
    owners: Mutex<HashMap<String, StreamOwner>>,
    approval_streams: Mutex<HashMap<String, String>>,
    turns: AtomicU64,
}

impl MockedTurns {
    fn owner(&self, approval_id: &str) -> Option<(String, StreamOwner)> {
        let stream_id = self.approval_streams.lock().unwrap().get(approval_id).cloned()?;
        let owner = self.owners.lock().unwrap().get(&stream_id).cloned()?;
        Some((stream_id, owner))
    }
}

impl TurnRunner for MockedTurns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        false
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let number = self.turns.fetch_add(1, Ordering::SeqCst) + 1;
            self.owners.lock().unwrap().insert(start.stream_id.clone(), start.owner.clone());
            start.owner.send("chat:delta", &json!({ "streamId": start.stream_id, "delta": "Working" })).ok();
            if start.text.starts_with("Approve") || start.text.starts_with("Deny") {
                let approval_id = format!("approval-{number}");
                self.approval_streams.lock().unwrap().insert(approval_id.clone(), start.stream_id.clone());
                start
                    .owner
                    .send(
                        "chat:approval",
                        &json!({
                            "streamId": start.stream_id,
                            "approvalId": approval_id,
                            "summary": "Change the workspace",
                        }),
                    )
                    .ok();
            }
            Ok(())
        })
    }

    fn cancel(&self, stream_id: &str, _owner_document_id: &str) -> bool {
        if let Some(owner) = self.owners.lock().unwrap().get(stream_id) {
            owner.send("chat:done", &json!({ "streamId": stream_id, "content": "" })).ok();
        }
        true
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        _owner_document_id: &str,
        _scope: Option<ApprovalScope>,
    ) -> bool {
        let Some((stream_id, owner)) = self.owner(approval_id) else { return false };
        let text = match decision {
            ApprovalDecision::Allow => "Allowed",
            ApprovalDecision::Deny => "Denied",
        };
        owner.send("chat:delta", &json!({ "streamId": stream_id, "delta": text })).ok();
        owner
            .send(
                "chat:done",
                &json!({
                    "streamId": stream_id,
                    "chat": { "messages": [{
                        "id": format!("assistant-{}", approval_id.trim_start_matches("approval-")),
                        "role": "assistant",
                        "content": text,
                        "createdAt": 5_000.0,
                    }]},
                }),
            )
            .ok();
        true
    }
}

/// ts: HTTP client resumes, approves, denies, and cancels device-owned mocked turns without duplicate messages
#[tokio::test]
async fn http_client_resumes_approves_denies_and_cancels_device_owned_mocked_turns_without_duplicate_messages() {
    use base64::Engine as _;

    const ONE_PIXEL_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let service = Service::new().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(
        dir.path().join("chats"),
        ChatStoreOptions {
            clock: Some(Arc::new(aiden_core::FakeClock::new(5_000))),
            ids: Some(Arc::new(aiden_core::SequentialIds::new(1, 1))),
            ..ChatStoreOptions::default()
        },
    ));
    let chat = store
        .create(NewChat {
            workspace_id: Some("workspace-1".to_owned()),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..NewChat::default()
        })
        .unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();

    let turns = Arc::new(MockedTurns::default());
    let cancel_turns = turns.clone();
    let approve_turns = turns.clone();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(5_000));
    let now_fn = {
        let now = now.clone();
        Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let streams = StreamService::new(StreamOptions::new(
        now_fn.clone(),
        Arc::new(move |stream: &str, owner: &str| cancel_turns.cancel(stream, owner)),
        Arc::new(move |approval: &str, decision, owner: &str, scope| {
            approve_turns.approve(approval, decision, owner, scope)
        }),
    ))
    .unwrap();
    let attachments =
        AttachmentStore::new(AttachmentStoreOptions { now: Some(now_fn.clone()), ..AttachmentStoreOptions::default() });
    let backend: Arc<dyn ChatBackend> = store.clone();
    let uuid = Arc::new(AtomicU64::new(0));
    let chat_service = ChatService::new(ChatServiceDeps {
        store: backend,
        streams: streams.clone(),
        models: Arc::new(crate::chats_fixture::Catalog),
        turns: turns.clone(),
        now: now_fn.clone(),
        random: Arc::new(crate::chats_fixture::CountingRandom(AtomicU64::new(1))),
        uuid: Arc::new(move || format!("{:08}", uuid.fetch_add(1, Ordering::SeqCst) + 1)),
    })
    .unwrap()
    .with_attachments(attachments);
    let devices = Arc::new(crate::support::FakeDevices {
        auth: crate::support::Auth::Valid,
        device_id: "device-1".to_owned(),
        device_type: aiden_remote_host::state::DeviceType::Iphone,
        capabilities: vec![
            aiden_remote_proto::Capability::ChatRead,
            aiden_remote_proto::Capability::ChatWrite,
            aiden_remote_proto::Capability::ApprovalRespond,
        ],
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
        streams: Some(streams.clone()),
        workspaces: None,
        models: None,
        usage: None,
        now: now_fn,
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
    let base = "/api/aiden/v1";
    let user_messages = || {
        store
            .get(&chat_id)
            .unwrap()
            .unwrap()
            .get("messages")
            .and_then(Value::as_array)
            .map(|messages| messages.iter().filter(|m| m.get("role").and_then(Value::as_str) == Some("user")).count())
            .unwrap_or_default()
    };

    let uploaded = {
        let body = json!({
            "name": "proof.png",
            "mimeType": "image/png",
            "kind": "image",
            "data": ONE_PIXEL_PNG,
        });
        let response = client
            .send(
                "POST",
                &format!("{base}/chats/{chat_id}/attachments"),
                &[
                    ("authorization", &format!("Bearer {credential}")),
                    ("aiden-protocol-version", "1"),
                    ("content-type", "application/json"),
                ],
                Some(aiden_json::to_string(&body).as_bytes()),
            )
            .await;
        assert_eq!(response.status, 201, "{:?}", response.json());
        let uploaded = response.json();
        let id = text(&uploaded, "id");
        assert!(aiden_remote_host::attachments::is_attachment_id(&id), "{id}");
        assert_eq!(text(&uploaded, "name"), "proof.png");
        assert!(!aiden_json::to_string(&uploaded).contains("contents"));
        uploaded
    };
    let discarded = {
        let body = json!({
            "name": "discard.txt",
            "mimeType": "text/plain",
            "kind": "text",
            "text": "discard me",
        });
        let response = client
            .send(
                "POST",
                &format!("{base}/chats/{chat_id}/attachments"),
                &[
                    ("authorization", &format!("Bearer {credential}")),
                    ("aiden-protocol-version", "1"),
                    ("content-type", "application/json"),
                ],
                Some(aiden_json::to_string(&body).as_bytes()),
            )
            .await;
        assert_eq!(response.status, 201, "{:?}", response.json());
        response.json()
    };
    let removed = client
        .send(
            "DELETE",
            &format!("{base}/chats/{chat_id}/attachments/{}", text(&discarded, "id")),
            &[("authorization", &format!("Bearer {credential}")), ("aiden-protocol-version", "1")],
            None,
        )
        .await;
    assert_eq!(removed.status, 204);

    let upload_id = text(&uploaded, "id");
    let first_response = start_turn(
        &client,
        &credential,
        &chat_id,
        "turn-http-key-000001",
        "Approve this",
        Some(vec![upload_id.clone()]),
    )
    .await;
    assert_eq!(first_response.status, 202, "{:?}", first_response.json());
    let first = first_response.json();
    let replay_response = start_turn(
        &client,
        &credential,
        &chat_id,
        "turn-http-key-000001",
        "Approve this",
        Some(vec![upload_id.clone()]),
    )
    .await;
    assert_eq!(replay_response.status, 202);
    assert_eq!(replay_response.json(), first, "the same turn replays its accepted answer");
    let attachments: Vec<(String, String)> = first
        .get("message")
        .and_then(|m| m.get("attachments"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|a| (text(a, "id"), text(a, "name")))
        .collect();
    assert_eq!(attachments, vec![(upload_id.clone(), "proof.png".to_owned())]);
    assert_eq!(user_messages(), 1, "the replay saved no second user message");

    let content =
        client.get(&format!("{base}/chats/{chat_id}/attachments/{upload_id}/content"), &credential, &[]).await;
    assert_eq!(content.status, 200);
    assert_eq!(content.header("content-type"), Some("image/png"));
    assert_eq!(content.header("cache-control"), Some("no-store"));
    assert_eq!(base64::engine::general_purpose::STANDARD.encode(&content.body), ONE_PIXEL_PNG);
    let unauthenticated = client
        .send(
            "GET",
            &format!("{base}/chats/{chat_id}/attachments/{upload_id}/content"),
            &[("aiden-protocol-version", "1")],
            None,
        )
        .await;
    assert_eq!(unauthenticated.status, 401);

    let stream_id = text(&first, "streamId");
    let waiting = client.get(&format!("{base}/streams/{stream_id}"), &credential, &[]).await;
    assert_eq!(waiting.status, 200);
    assert_eq!(text(&waiting.json(), "state"), "waiting_for_approval");

    let allowed = client
        .post(
            &format!("{base}/approvals/approval-1/respond"),
            &credential,
            "allow-http-key-000001",
            &json!({ "decision": "allow" }),
        )
        .await;
    assert_eq!(allowed.status, 200, "{:?}", allowed.json());
    let (status, first_replay) = client
        .sse_until_with(&format!("{base}/streams/{stream_id}/events?after=1"), &credential, &[], |text| {
            text.contains("event: done")
        })
        .await;
    assert_eq!(status, 200);
    assert!(first_replay.contains("event: approval_required"), "{first_replay}");
    assert!(first_replay.contains("event: done"), "{first_replay}");
    let event_ids: Vec<u64> =
        first_replay.lines().filter_map(|line| line.strip_prefix("id: ")).filter_map(|id| id.parse().ok()).collect();
    let last_event_id = *event_ids.last().expect("a terminal event id");
    let cursor = (last_event_id - 1).to_string();
    let (status, terminal_replay) = client
        .sse_until_with(
            &format!("{base}/streams/{stream_id}/events"),
            &credential,
            &[("last-event-id", &cursor)],
            |text| text.contains("event: done"),
        )
        .await;
    assert_eq!(status, 200);
    assert!(terminal_replay.contains("event: done"), "{terminal_replay}");

    let second_response = start_turn(&client, &credential, &chat_id, "turn-http-key-000002", "Deny this", None).await;
    assert_eq!(second_response.status, 202, "{:?}", second_response.json());
    let second = second_response.json();
    let denied = client
        .post(
            &format!("{base}/approvals/approval-2/respond"),
            &credential,
            "deny-http-key-000001",
            &json!({ "decision": "deny" }),
        )
        .await;
    assert_eq!(denied.status, 200, "{:?}", denied.json());
    assert_eq!(streams.status("device-1", &text(&second, "streamId")).unwrap().state.as_str(), "done");

    let third_response = start_turn(&client, &credential, &chat_id, "turn-http-key-000003", "Cancel this", None).await;
    assert_eq!(third_response.status, 202, "{:?}", third_response.json());
    let third = third_response.json();
    let cancel_response = client
        .send(
            "POST",
            &format!("{base}/streams/{}/cancel", text(&third, "streamId")),
            &[
                ("authorization", &format!("Bearer {credential}")),
                ("aiden-protocol-version", "1"),
                ("idempotency-key", "cancel-http-key-0001"),
            ],
            None,
        )
        .await;
    assert_eq!(cancel_response.status, 202, "{:?}", cancel_response.json());
    assert_eq!(streams.status("device-1", &text(&third, "streamId")).unwrap().state.as_str(), "cancelled");
    assert_eq!(user_messages(), 3, "each turn saved exactly one user message");
    running.stop(Duration::from_secs(1)).await;
}
