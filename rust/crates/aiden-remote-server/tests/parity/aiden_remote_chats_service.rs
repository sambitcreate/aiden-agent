//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! The chat service's phone surface over a real `aiden-chats` store.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code, reason = "test helpers fail loudly")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions};
use aiden_json::{Value, json};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{ChatService, ChatServiceDeps};

use crate::chats_fixture::{Catalog, CountingRandom, FakeTurns, FixtureOptions, fixture, service_error, summary_page};

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const ONE_PIXEL_GIF: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

#[tokio::test]
async fn stream_inputs_reject_terminal_runs_and_require_a_wired_admission() {
    let mut options = StreamOptions::new(Arc::new(|| 5_000), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true));
    options.submit_input = Some(Arc::new(|input| {
        Box::pin(async move {
            Ok(aiden_remote_host::streams::InputAdmission {
                admitted: true,
                queue: Some(aiden_remote_proto::dto::StreamInputQueue::FollowUp),
                reason: None,
                committed: true,
                message_id: Some(format!("message-{}", input.stream_id)),
            })
        })
    }));
    let streams = StreamService::new(options).unwrap();
    let owner = streams.create("device-1", "stream_1", "chat-1", "turn_1").unwrap();
    owner.send("chat:done", &json!({"chat": {"messages": []}})).unwrap();
    let result = streams
        .submit_input("device-1", "stream_1", &json!({"mode": "steer", "text": "Later"}), "stream-input-key-11")
        .await
        .unwrap();
    assert_eq!(result.get("status").and_then(Value::as_str), Some("rejected"));
    assert_eq!(result.get("reason").and_then(Value::as_str), Some("run_not_active"));
    assert_eq!(result.get("committed").and_then(Value::as_bool), Some(false));

    let plain =
        StreamService::new(StreamOptions::new(Arc::new(|| 5_000), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true)))
            .unwrap();
    plain.create("device-1", "stream_2", "chat-1", "turn_2").unwrap();
    let error = plain
        .submit_input("device-1", "stream_2", &json!({"mode": "queue", "text": "Later"}), "stream-input-key-12")
        .await
        .unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
    assert_eq!(
        service_error(
            &plain
                .submit_input("device-1", "stream_2", &json!({"mode": "shout", "text": "x"}), "stream-input-key-13")
                .await
                .unwrap_err()
        ),
        ErrorCode::InvalidRequest
    );
}

/// ts: chat create is device-scoped idempotent and CRUD checks exact revisions
#[tokio::test]
async fn chat_create_is_device_scoped_idempotent_and_crud_checks_exact_revisions() {
    let fixture = fixture(FixtureOptions::default());
    let key = "chat-create-key-00001";
    let created = fixture.service.create("device-1", key, &json!({"workspaceId": "workspace-1"})).await.unwrap();
    let replay = fixture.service.create("device-1", key, &json!({"workspaceId": "workspace-1"})).await.unwrap();
    assert_eq!(replay, created);
    let chats = fixture.store.list(None).unwrap();
    assert_eq!(chats.len(), 2, "the fixture chat plus one created chat");
    let id = created.get("id").and_then(Value::as_str).unwrap().to_owned();
    let stale = fixture.service.rename(&id, "rev_stale", &json!({"title": "Changed"})).unwrap_err();
    assert_eq!(service_error(&stale), ErrorCode::RevisionConflict);
    let revision = created.get("revision").and_then(Value::as_str).unwrap().to_owned();
    let renamed = fixture.service.rename(&id, &revision, &json!({"title": "Changed"})).unwrap();
    assert_eq!(renamed.get("title").and_then(Value::as_str), Some("Changed"));
    let revision = renamed.get("revision").and_then(Value::as_str).unwrap().to_owned();
    fixture.service.remove(&id, &revision).unwrap();
    assert!(fixture.store.get(&id).unwrap().is_none());
}

/// ts: remote chat reads fail closed while image artifacts need recovery or repair
#[tokio::test]
async fn remote_chat_reads_fail_closed_while_image_artifacts_need_recovery_or_repair() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
    let chat = store.create(aiden_chats::store::NewChat { ..Default::default() }).unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let now = Arc::new(|| 5_000i64) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let build = |pending: bool, unavailable: bool| {
        ChatService::new(ChatServiceDeps {
            store: store.clone(),
            streams: StreamService::new(StreamOptions::new(
                now.clone(),
                Arc::new(|_, _| true),
                Arc::new(|_, _, _, _| true),
            ))
            .unwrap(),
            models: Arc::new(Catalog),
            turns: Arc::new(FakeTurns::default()),
            now: now.clone(),
            random: Arc::new(CountingRandom(AtomicU64::new(1))),
            uuid: Arc::new(|| "u".to_owned()),
        })
        .unwrap()
        .with_image_artifacts(Arc::new(move |_| aiden_remote_server::chats::ImageArtifactState {
            pending,
            unavailable,
        }))
    };
    let pending = build(true, false);
    let error = pending.get(&chat_id).unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::OperationInProgress);
    assert!(error.to_string().contains("recovering an interrupted image response"), "{error}");
    let unavailable = build(false, true);
    let error = unavailable.get(&chat_id).unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::OperationInProgress);
    assert!(error.to_string().contains("storage repair"), "{error}");
    let fine = build(false, false);
    assert!(fine.get(&chat_id).is_ok());
}

/// ts: workspace chat lists use the regular-only application classification
#[tokio::test]
async fn workspace_chat_lists_use_the_regular_only_application_classification() {
    let fixture = fixture(FixtureOptions::default());
    let bot = fixture
        .store
        .create(aiden_chats::store::NewChat {
            bot_id: Some("bot-1".to_owned()),
            workspace_id: Some("workspace-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let bot_id = bot.get("id").and_then(Value::as_str).unwrap().to_owned();
    let list = fixture.service.list(Some("workspace-1")).unwrap();
    let ids: Vec<&str> = list
        .get("chats")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|chat| chat.get("id").and_then(Value::as_str))
        .collect();
    assert!(!ids.contains(&bot_id.as_str()), "a Bot chat is never a workspace chat: {ids:?}");
    assert!(ids.contains(&fixture.chat_id.as_str()));
    assert!(fixture.service.list(Some("../bad")).is_err());
}

/// ts: chat classification reads only main-owned metadata before payload access
#[tokio::test]
async fn chat_classification_reads_only_main_owned_metadata_before_payload_access() {
    use aiden_remote_server::chats::ChatBackend;
    struct Counting {
        inner: Arc<ChatStore>,
        payload_reads: Arc<AtomicU64>,
    }
    impl ChatBackend for Counting {
        fn list_summary_metadata(&self) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list_summary_metadata().map_err(|error| HostError::msg(error.to_string()))
        }
        fn list_all(&self) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list(None).map_err(|error| HostError::msg(error.to_string()))
        }
        fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list_regular(workspace_id).map_err(|error| HostError::msg(error.to_string()))
        }
        fn get(&self, chat_id: &str) -> HostResult<Option<aiden_json::Object>> {
            self.payload_reads.fetch_add(1, Ordering::SeqCst);
            self.inner.get(chat_id).map_err(|error| HostError::msg(error.to_string()))
        }
        fn create(
            &self,
            workspace_id: &str,
            provider_id: Option<&str>,
            model: Option<&str>,
        ) -> HostResult<aiden_json::Object> {
            self.inner
                .create(aiden_chats::store::NewChat {
                    workspace_id: Some(workspace_id.to_owned()),
                    provider_id: provider_id.map(str::to_owned),
                    model: model.map(str::to_owned),
                    ..Default::default()
                })
                .map_err(|error| HostError::msg(error.to_string()))
        }
        fn append(
            &self,
            chat_id: &str,
            message: &Value,
            provider_id: &str,
            model: &str,
        ) -> HostResult<aiden_json::Object> {
            self.inner
                .append_message(
                    chat_id,
                    message,
                    AppendMeta {
                        provider_id: Some(provider_id.to_owned()),
                        model: Some(model.to_owned()),
                        ..Default::default()
                    },
                )
                .map_err(|error| HostError::msg(error.to_string()))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
    let bot =
        store.create(aiden_chats::store::NewChat { bot_id: Some("bot-1".to_owned()), ..Default::default() }).unwrap();
    let bot_id = bot.get("id").and_then(Value::as_str).unwrap().to_owned();
    let payload_reads = Arc::new(AtomicU64::new(0));
    let backend = Arc::new(Counting { inner: store.clone(), payload_reads: payload_reads.clone() });
    let now = Arc::new(|| 5_000i64) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let turns = Arc::new(FakeTurns::default());
    let service = ChatService::new(ChatServiceDeps {
        store: backend,
        streams: StreamService::new(StreamOptions::new(
            now.clone(),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap(),
        models: Arc::new(Catalog),
        turns,
        now,
        random: Arc::new(CountingRandom(AtomicU64::new(1))),
        uuid: Arc::new(|| "u".to_owned()),
    })
    .unwrap();
    let classification = service.classify(&bot_id).unwrap();
    assert_eq!(classification.bot_id.as_deref(), Some("bot-1"));
    assert_eq!(payload_reads.load(Ordering::SeqCst), 0, "classification never reads a transcript");
    service.get(&bot_id).unwrap();
    assert_eq!(payload_reads.load(Ordering::SeqCst), 1);
}

/// ts: Remote classification refuses feature-owned chats before any payload read
#[tokio::test]
async fn remote_classification_refuses_feature_owned_chats_before_any_payload_read() {
    let fixture = fixture(FixtureOptions::default());
    let owned = fixture
        .store
        .create(aiden_chats::store::NewChat {
            workspace_id: Some("workspace-1".to_owned()),
            owner: Some(json!({"kind": "design-project", "projectId": "project-1"})),
            ..Default::default()
        })
        .unwrap();
    let owned_id = owned.get("id").and_then(Value::as_str).unwrap().to_owned();
    let error = fixture.service.classify(&owned_id).unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
    let list = fixture.service.list(Some("workspace-1")).unwrap();
    let ids: Vec<&str> = list
        .get("chats")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|chat| chat.get("id").and_then(Value::as_str))
        .collect();
    assert!(!ids.contains(&owned_id.as_str()));
}

/// ts: ordinary chat deletion cannot remove a Bot's persistent chat
#[tokio::test]
async fn ordinary_chat_deletion_cannot_remove_a_bot_s_persistent_chat() {
    let fixture = fixture(FixtureOptions::default());
    let bot = fixture
        .store
        .create(aiden_chats::store::NewChat {
            bot_id: Some("bot-1".to_owned()),
            workspace_id: Some("bot-home-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let bot_id = bot.get("id").and_then(Value::as_str).unwrap().to_owned();
    let revision = aiden_remote_host::chats::chat_revision(&bot);
    let error = fixture.service.remove(&bot_id, &revision).unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
    assert!(fixture.store.get(&bot_id).unwrap().is_some());
}

/// ts: remote chat reads and turns read zero historical image files while attachmentContent reads only the requested hash
#[tokio::test]
async fn remote_chat_reads_and_turns_read_zero_historical_image_files_while_attachment_content_reads_only_the_requested_hash()
 {
    use aiden_remote_server::chats::ChatBackend;
    use std::sync::atomic::AtomicU64;
    struct Images {
        inner: Arc<ChatStore>,
        reads: Arc<Mutex<Vec<String>>>,
    }
    impl ChatBackend for Images {
        fn list_summary_metadata(&self) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list_summary_metadata().map_err(|error| HostError::msg(error.to_string()))
        }
        fn list_all(&self) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list(None).map_err(|error| HostError::msg(error.to_string()))
        }
        fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<aiden_json::Object>> {
            self.inner.list_regular(workspace_id).map_err(|error| HostError::msg(error.to_string()))
        }
        fn get(&self, chat_id: &str) -> HostResult<Option<aiden_json::Object>> {
            self.inner.get_with_image_references(chat_id).map_err(|error| HostError::msg(error.to_string()))
        }
        fn create(
            &self,
            workspace_id: &str,
            provider_id: Option<&str>,
            model: Option<&str>,
        ) -> HostResult<aiden_json::Object> {
            self.inner
                .create(aiden_chats::store::NewChat {
                    workspace_id: Some(workspace_id.to_owned()),
                    provider_id: provider_id.map(str::to_owned),
                    model: model.map(str::to_owned),
                    ..Default::default()
                })
                .map_err(|error| HostError::msg(error.to_string()))
        }
        fn append(
            &self,
            chat_id: &str,
            message: &Value,
            provider_id: &str,
            model: &str,
        ) -> HostResult<aiden_json::Object> {
            self.inner
                .append_message(
                    chat_id,
                    message,
                    AppendMeta {
                        provider_id: Some(provider_id.to_owned()),
                        model: Some(model.to_owned()),
                        ..Default::default()
                    },
                )
                .map_err(|error| HostError::msg(error.to_string()))
        }
        fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
            self.reads.lock().unwrap().push(sha256.to_owned());
            self.inner.read_image(sha256, size).map_err(|error| HostError::msg(error.to_string()))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
    let chat = store
        .create(aiden_chats::store::NewChat {
            workspace_id: Some("workspace-1".to_owned()),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let png = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap()
    };
    store
        .append_message(
            &chat_id,
            &json!({
                "id": "msg-remote-seed-1",
                "role": "user",
                "content": "Check this screenshot",
                "createdAt": 1_000.0,
                "attachments": [{
                    "id": "att-remote-1",
                    "name": "first.png",
                    "mimeType": "image/png",
                    "kind": "image",
                    "size": png.len() as f64,
                    "data": ONE_PIXEL_PNG,
                }],
            }),
            AppendMeta { auto_title: false, ..Default::default() },
        )
        .unwrap();
    let stored = store.get_with_image_references(&chat_id).unwrap().unwrap();
    let sha = stored.get("messages").and_then(Value::as_array).unwrap()[0]
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()[0]
        .get("sha256")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let reads = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(Images { inner: store.clone(), reads: reads.clone() });
    let now = Arc::new(|| 5_000i64) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let turns = Arc::new(FakeTurns::default());
    let service = ChatService::new(ChatServiceDeps {
        store: backend,
        streams: StreamService::new(StreamOptions::new(
            now.clone(),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap(),
        models: Arc::new(Catalog),
        turns,
        now,
        random: Arc::new(CountingRandom(AtomicU64::new(1))),
        uuid: Arc::new(|| "u".to_owned()),
    })
    .unwrap();
    let projected = service.get(&chat_id).unwrap();
    let _ = service.messages_window(&chat_id, None, 20).unwrap();
    let _ = service
        .start_turn("device-1", &chat_id, "remote-turn-key-0001", &json!({"text": "Send follow-up"}))
        .await
        .unwrap();
    assert!(reads.lock().unwrap().is_empty(), "get, messagesWindow and startTurn read zero historical image files");
    let attachment_id = projected.get("messages").and_then(Value::as_array).unwrap()[0]
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()[0]
        .get("id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let content = service.attachment_content(&chat_id, &attachment_id).unwrap();
    let expected = sha.as_deref().unwrap_or_default();
    assert_eq!(reads.lock().unwrap().as_slice(), [expected.to_owned()]);
    assert_eq!(content.mime_type, "image/png");
    assert_eq!(content.bytes, png);
    assert_eq!(content.sha256.as_deref(), sha.as_deref());
}

/// ts: summary revisions are valid optimistic-concurrency tokens for chat mutations
#[tokio::test]
async fn summary_revisions_are_valid_optimistic_concurrency_tokens_for_chat_mutations() {
    let fixture = fixture(FixtureOptions::default());
    let page = summary_page(&fixture.service, 100, None);
    let summary = page.get("summaries").and_then(Value::as_array).unwrap()[0].clone();
    let id = summary.get("id").and_then(Value::as_str).unwrap();
    let revision = summary.get("revision").and_then(Value::as_str).unwrap();
    let renamed = fixture.service.rename(id, revision, &json!({"title": "Changed from summary"})).unwrap();
    assert_eq!(renamed.get("title").and_then(Value::as_str), Some("Changed from summary"));
}

/// ts: ordinary chat creation rejects a client-authored bot id
#[tokio::test]
async fn ordinary_chat_creation_rejects_a_client_authored_bot_id() {
    let fixture = fixture(FixtureOptions::default());
    let error = fixture
        .service
        .create("device-1", "chat-create-key-00002", &json!({"workspaceId": "workspace-1", "botId": "bot-forged"}))
        .await
        .unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::InvalidRequest);
    assert_eq!(fixture.store.list(None).unwrap().len(), 1);
}

/// ts: remote turn atomically appends once, owns its stream, and replays the accepted response
#[tokio::test]
async fn remote_turn_atomically_appends_once_owns_its_stream_and_replays_the_accepted_response() {
    let fixture = fixture(FixtureOptions::default());
    let key = "turn-start-key-000001";
    let first = fixture.service.start_turn("device-1", &fixture.chat_id, key, &json!({"text": "Hello"})).await.unwrap();
    let replay =
        fixture.service.start_turn("device-1", &fixture.chat_id, key, &json!({"text": "Hello"})).await.unwrap();
    assert_eq!(replay, first);
    assert_eq!(fixture.turns.started.lock().unwrap().len(), 1);
    let chat = fixture.store.get(&fixture.chat_id).unwrap().unwrap();
    let user_messages: Vec<&Value> = chat
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .collect();
    assert_eq!(user_messages.len(), 1, "one user message saved");
    assert_eq!(first.get("message").and_then(|m| m.get("text")).and_then(Value::as_str), Some("Hello"));
    let stream_id = first.get("streamId").and_then(Value::as_str).unwrap();
    let status = fixture.streams.status("device-1", stream_id).unwrap();
    assert_eq!(status.state, aiden_remote_host::streams::StreamState::Done);
    assert_eq!(service_error(&fixture.streams.status("device-2", stream_id).unwrap_err()), ErrorCode::NotFound);
}

/// ts: chat reads expose an in-flight background title without changing the revision
#[tokio::test]
async fn chat_reads_expose_an_in_flight_background_title_without_changing_the_revision() {
    let fixture = fixture(FixtureOptions { title_pending: true, ..FixtureOptions::default() });
    let while_pending = fixture.service.get(&fixture.chat_id).unwrap();
    assert_eq!(while_pending.get("titlePending").and_then(Value::as_bool), Some(true));
    let revision = while_pending.get("revision").cloned();
    let settled = fixture.service.get(&fixture.chat_id).unwrap();
    assert_eq!(settled.get("revision"), revision.as_ref(), "the revision never covers a transient title");
    let window = fixture.service.messages_window(&fixture.chat_id, None, 2).unwrap();
    assert_eq!(window.get("titlePending").and_then(Value::as_bool), Some(true));
}

/// ts: attachment content fails closed when projected identifiers are ambiguous
#[test]
fn attachment_content_fails_closed_when_projected_identifiers_are_ambiguous() {
    let attachment = json!({
        "id": "attachment-duplicate",
        "name": "duplicate.png",
        "mimeType": "image/png",
        "kind": "image",
        "size": 70.0,
        "data": ONE_PIXEL_PNG,
    });
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "message-1",
            "role": "user",
            "content": "Two copies",
            "createdAt": 1_500.0,
            "attachments": [attachment.clone(), attachment],
        }]),
        ..FixtureOptions::default()
    });
    let error = fixture.service.attachment_content(&fixture.chat_id, "attachment-duplicate").unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

/// ts: attachment content never exposes images from hidden message roles
#[test]
fn attachment_content_never_exposes_images_from_hidden_message_roles() {
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "system-image-message",
            "role": "system",
            "content": "private",
            "createdAt": 1_500.0,
            "attachments": [{
                "id": "hidden-system-image",
                "name": "hidden.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": 70.0,
                "data": ONE_PIXEL_PNG,
            }],
        }]),
        ..FixtureOptions::default()
    });
    let error = fixture.service.attachment_content(&fixture.chat_id, "hidden-system-image").unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

/// ts: assistant image attachments project to paired clients and retain authenticated content
#[test]
fn assistant_image_attachments_project_to_paired_clients_and_retain_authenticated_content() {
    let bytes = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap()
    };
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "assistant-image-message",
            "role": "assistant",
            "content": "Here it is.",
            "createdAt": 1_500.0,
            "attachments": [{
                "id": "assistant-shared-image",
                "name": "Result.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": bytes.len() as f64,
                "data": ONE_PIXEL_PNG,
            }],
        }]),
        ..FixtureOptions::default()
    });
    let projected = fixture.service.get(&fixture.chat_id).unwrap();
    let attachment = projected.get("messages").and_then(Value::as_array).unwrap()[0]
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()[0]
        .clone();
    assert_eq!(attachment.get("id").and_then(Value::as_str), Some("assistant-shared-image"));
    assert_eq!(attachment.get("name").and_then(Value::as_str), Some("Result.png"));
    assert_eq!(attachment.get("kind").and_then(Value::as_str), Some("image"));
    assert_eq!(attachment.get("size").and_then(Value::as_f64), Some(bytes.len() as f64));
    let content = fixture.service.attachment_content(&fixture.chat_id, "assistant-shared-image").unwrap();
    assert_eq!(content.mime_type, "image/png");
    assert_eq!(content.bytes, bytes);
}

/// ts: attachment content rejects stored raster bytes that do not match their MIME type
#[test]
fn attachment_content_rejects_stored_raster_bytes_that_do_not_match_their_mime_type() {
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "message-1",
            "role": "assistant",
            "content": "Generated image",
            "createdAt": 1_500.0,
            "attachments": [{
                "id": "mismatched-image",
                "name": "mismatched.jpg",
                "mimeType": "image/jpeg",
                "kind": "image",
                "size": 70.0,
                "data": ONE_PIXEL_PNG,
            }],
        }]),
        ..FixtureOptions::default()
    });
    let error = fixture.service.attachment_content(&fixture.chat_id, "mismatched-image").unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

/// ts: attachment content rejects canonical raster formats outside the public PNG and JPEG contract
#[test]
fn attachment_content_rejects_canonical_raster_formats_outside_the_public_png_and_jpeg_contract() {
    let size = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_GIF).unwrap().len()
    };
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "message-1",
            "role": "assistant",
            "content": "Generated animation",
            "createdAt": 1_500.0,
            "attachments": [{
                "id": "unsupported-gif",
                "name": "animation.gif",
                "mimeType": "image/gif",
                "kind": "image",
                "size": size as f64,
                "data": ONE_PIXEL_GIF,
            }],
        }]),
        ..FixtureOptions::default()
    });
    let error = fixture.service.attachment_content(&fixture.chat_id, "unsupported-gif").unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

/// ts: attachment content rejects a truncated image even when its header and metadata remain readable
#[test]
fn attachment_content_rejects_a_truncated_image_even_when_its_header_and_metadata_remain_readable() {
    use base64::Engine as _;
    let complete = base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap();
    let truncated = &complete[..complete.len() - 12];
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "message-1",
            "role": "assistant",
            "content": "Incomplete image",
            "createdAt": 1_500.0,
            "attachments": [{
                "id": "truncated-image",
                "name": "truncated.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": truncated.len() as f64,
                "data": base64::engine::general_purpose::STANDARD.encode(truncated),
            }],
        }]),
        ..FixtureOptions::default()
    });
    let error = fixture.service.attachment_content(&fixture.chat_id, "truncated-image").unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

#[test]
fn read_marker_wiring_and_no_op_reads() {
    let markers = Arc::new(aiden_chats::ChatReadMarkerStore::new(
        tempfile::tempdir().unwrap().path(),
        Some(Arc::new(aiden_core::FakeClock::new(5_000))),
        None,
    ));
    let reader = fixture(FixtureOptions { markers: Some(markers.clone()), ..FixtureOptions::default() });
    assert!(reader.service.supports_read_markers());
    assert!(!reader.service.supports_triage());
    let plain = fixture(FixtureOptions::default());
    assert!(!plain.service.supports_read_markers());
    // A read through a message records that message's time; an unknown one is a harmless no-op.
    let chat = reader.store.get(&reader.chat_id).unwrap().unwrap();
    let message = chat.get("messages").and_then(Value::as_array).and_then(|m| m.first()).cloned();
    if let Some(message) = message {
        let id = message.get("id").and_then(Value::as_str).unwrap();
        reader.service.mark_read(&reader.chat_id, Some(id)).unwrap();
        let snapshot = markers.snapshot().unwrap();
        assert!(snapshot.read_through(&reader.chat_id).is_some());
    }
    assert!(reader.service.mark_read("chat-missing", None).is_ok(), "unknown chats still answer 204");
    let error = plain.service.mark_read(&plain.chat_id, None).unwrap_err();
    assert_eq!(service_error(&error), ErrorCode::NotFound);
}

/// ts: a remote turn brings a snoozed chat back once, keeps Done, and writes nothing for an unsnoozed chat
#[tokio::test]
async fn a_remote_turn_brings_a_snoozed_chat_back_once_keeps_done_and_writes_nothing_for_an_unsnoozed_chat() {
    let directory = tempfile::tempdir().unwrap();
    let published = Arc::new(AtomicU64::new(0));
    let counter = published.clone();
    let clock = Arc::new(aiden_core::FakeClock::new(1_793_613_600_000));
    let store = Arc::new(aiden_chats::ChatTriageStore::new(
        directory.path(),
        Some(clock.clone()),
        Some(Arc::new(move |_: &aiden_chats::TriageSnapshot| {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
    ));
    let now = 1_793_613_600_000.0;
    let fixture = fixture(FixtureOptions { triage: Some(store.clone()), ..FixtureOptions::default() });
    let patch = aiden_chats::TriagePatch {
        done: Some(true),
        snooze_until: Some(Some(now + 3_600_000.0)),
        ..Default::default()
    };
    store.set(&fixture.chat_id, &patch, None).unwrap();
    let before = published.load(Ordering::SeqCst);

    fixture
        .service
        .start_turn("device-1", &fixture.chat_id, "triage-turn-key-0001", &json!({"text": "Back to this"}))
        .await
        .unwrap();
    let woken = store.get(&fixture.chat_id).unwrap().unwrap();
    assert_eq!(woken.snoozed_until, None);
    assert!(woken.done_at.is_some());
    assert_eq!(woken.revision, 2.0);
    assert_eq!(published.load(Ordering::SeqCst), before + 1);

    fixture
        .service
        .start_turn("device-1", &fixture.chat_id, "triage-turn-key-0002", &json!({"text": "And again"}))
        .await
        .unwrap();
    assert_eq!(published.load(Ordering::SeqCst), before + 1, "no snooze, no write");
    assert_eq!(store.get(&fixture.chat_id).unwrap().map(|entry| entry.revision), Some(2.0));
}

/// ts: a provider setup failure after append returns the one accepted message with a terminal error stream
#[tokio::test]
async fn a_provider_setup_failure_after_append_returns_the_one_accepted_message_with_a_terminal_error_stream() {
    let fixture = fixture(FixtureOptions::default());
    fixture.turns.start_throws.store(true, Ordering::SeqCst);
    let user_messages = || {
        fixture
            .store
            .get(&fixture.chat_id)
            .unwrap()
            .unwrap()
            .get("messages")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
            .count()
    };
    let accepted = fixture
        .service
        .start_turn("device-1", &fixture.chat_id, "turn-failure-key-0001", &json!({"text": "Keep this once"}))
        .await
        .unwrap();
    assert_eq!(accepted.get("status").and_then(Value::as_str), Some("accepted"));
    assert_eq!(accepted.get("message").and_then(|m| m.get("text")).and_then(Value::as_str), Some("Keep this once"));
    assert_eq!(user_messages(), 1);
    let stream_id = accepted.get("streamId").and_then(Value::as_str).unwrap();
    assert_eq!(
        fixture.streams.status("device-1", stream_id).unwrap().state,
        aiden_remote_host::streams::StreamState::Error
    );
    assert_eq!(
        fixture
            .service
            .start_turn("device-1", &fixture.chat_id, "turn-failure-key-0001", &json!({"text": "Keep this once"}))
            .await
            .unwrap(),
        accepted
    );
    assert_eq!(user_messages(), 1);
}

fn padded_ids(fill: char) -> Arc<dyn Fn() -> String + Send + Sync> {
    let sequence = Arc::new(AtomicU64::new(0));
    Arc::new(move || {
        let n = sequence.fetch_add(1, Ordering::SeqCst).to_string();
        format!("att_{}{n}", fill.to_string().repeat(43 - n.len()))
    })
}

fn upload_store(now: i64, fill: char) -> aiden_remote_host::attachments::AttachmentStore {
    aiden_remote_host::attachments::AttachmentStore::new(aiden_remote_host::attachments::AttachmentStoreOptions {
        now: Some(Arc::new(move || now)),
        random_id: Some(padded_ids(fill)),
        ..Default::default()
    })
}

/// ts: remote attachments are one-use, bounded, and projected without inline contents
#[tokio::test]
async fn remote_attachments_are_one_use_bounded_and_projected_without_inline_contents() {
    let fixture = fixture(FixtureOptions { attachments: Some(upload_store(10_000, 'A')), ..FixtureOptions::default() });
    let chat_id = fixture.chat_id.as_str();
    let image = fixture
        .service
        .upload_attachment(
            "device-1",
            chat_id,
            &json!({"name": "diagram.png", "mimeType": "image/png", "kind": "image", "data": ONE_PIXEL_PNG}),
        )
        .unwrap();
    let text = fixture
        .service
        .upload_attachment(
            "device-1",
            chat_id,
            &json!({"name": "notes.md", "mimeType": "text/markdown", "kind": "text", "text": "# Notes"}),
        )
        .unwrap();
    let image_id = image.get("id").and_then(Value::as_str).unwrap().to_owned();
    let text_id = text.get("id").and_then(Value::as_str).unwrap().to_owned();

    let accepted = fixture
        .service
        .start_turn(
            "device-1",
            chat_id,
            "turn-attachments-0001",
            &json!({"text": "", "attachmentIds": [image_id.as_str(), text_id.as_str()]}),
        )
        .await
        .unwrap();
    let message = accepted.get("message").unwrap();
    assert_eq!(
        message.get("attachments"),
        Some(&json!([
            {"id": image_id.as_str(), "name": "diagram.png", "mimeType": "image/png", "kind": "image", "size": 70.0},
            {"id": text_id.as_str(), "name": "notes.md", "mimeType": "text/markdown", "kind": "text", "size": 7.0},
        ]))
    );
    let serialized = aiden_json::to_string(message);
    assert!(!serialized.contains(ONE_PIXEL_PNG));
    assert!(!serialized.contains("# Notes"));
    let stored = fixture.store.get(chat_id).unwrap().unwrap();
    let stored_attachments: Vec<(String, String)> = stored.get("messages").and_then(Value::as_array).unwrap()[0]
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|a| {
            (
                a.get("name").and_then(Value::as_str).unwrap().to_owned(),
                a.get("kind").and_then(Value::as_str).unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        stored_attachments,
        vec![("diagram.png".to_owned(), "image".to_owned()), ("notes.md".to_owned(), "text".to_owned())]
    );
    let content = fixture.service.attachment_content(chat_id, &image_id).unwrap();
    assert_eq!(content.mime_type, "image/png");
    use base64::Engine as _;
    assert_eq!(base64::engine::general_purpose::STANDARD.encode(&content.bytes), ONE_PIXEL_PNG);
    assert_eq!(service_error(&fixture.service.attachment_content(chat_id, &text_id).unwrap_err()), ErrorCode::NotFound);
    assert_eq!(
        service_error(&fixture.service.attachment_content("chat-2", &image_id).unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(
        service_error(&fixture.service.attachment_content(chat_id, "missing-attachment").unwrap_err()),
        ErrorCode::NotFound
    );
    let reuse = fixture
        .service
        .start_turn(
            "device-1",
            chat_id,
            "turn-attachments-0002",
            &json!({"text": "Do not reuse", "attachmentIds": [image_id.as_str()]}),
        )
        .await
        .unwrap_err();
    assert_eq!(service_error(&reuse), ErrorCode::HandleInvalid);
}

/// The real store, with `get` held until the test lets it finish (`onPayloadGet`).
struct HeldGet {
    inner: Arc<ChatStore>,
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    resume: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl aiden_remote_server::chats::ChatBackend for HeldGet {
    fn list_summary_metadata(&self) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_summary_metadata(&*self.inner)
    }
    fn list_all(&self) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_all(&*self.inner)
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_regular(&*self.inner, workspace_id)
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<aiden_json::Object>> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            entered.send(()).unwrap();
            let resume = self.resume.lock().unwrap().take().unwrap();
            resume.recv().unwrap();
        }
        aiden_remote_server::chats::ChatBackend::get(&*self.inner, chat_id)
    }
    fn create(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> HostResult<aiden_json::Object> {
        aiden_remote_server::chats::ChatBackend::create(&*self.inner, workspace_id, provider_id, model)
    }
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<aiden_json::Object> {
        aiden_remote_server::chats::ChatBackend::append(&*self.inner, chat_id, message, provider_id, model)
    }
}

/// ts: attachment uploads cannot finish after device revocation or chat deletion during lookup
#[test]
fn attachment_uploads_cannot_finish_after_device_revocation_or_chat_deletion_during_lookup() {
    for revoke in ["device", "chat"] {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let attachments = aiden_remote_host::attachments::AttachmentStore::default();
        let fixture = fixture(FixtureOptions {
            attachments: Some(attachments.clone()),
            backend: Some(Box::new(move |inner| {
                Arc::new(HeldGet { inner, entered: Mutex::new(Some(entered_tx)), resume: Mutex::new(Some(resume_rx)) })
            })),
            ..FixtureOptions::default()
        });
        let chat_id = fixture.chat_id.clone();
        let result = std::thread::scope(|scope| {
            let pending = scope.spawn(|| {
                fixture.service.upload_attachment(
                    "device-1",
                    &chat_id,
                    &json!({"kind": "text", "name": "private.txt", "mimeType": "text/plain", "text": "private"}),
                )
            });
            entered_rx.recv().unwrap();
            if revoke == "device" {
                fixture.service.revoke_device("device-1");
            } else {
                attachments.begin_chat_deletion(&chat_id).unwrap().finish();
            }
            resume_tx.send(()).unwrap();
            pending.join().unwrap()
        });
        assert_eq!(service_error(&result.unwrap_err()), ErrorCode::HandleInvalid, "{revoke}");
    }
}

fn no_workspace(
    target: impl Fn(&ChatStore, &str) -> HostResult<String> + Send + Sync + 'static,
    release: impl Fn(&str) -> HostResult<()> + Send + Sync + 'static,
) -> Box<dyn FnOnce(Arc<ChatStore>) -> aiden_remote_server::chats::NoWorkspace> {
    Box::new(move |store| aiden_remote_server::chats::NoWorkspace {
        target: Arc::new(move |workspace_id: &str| target(&store, workspace_id)),
        release: Arc::new(release),
    })
}

fn workspace_of(chat: &Value) -> String {
    chat.get("workspaceId").and_then(Value::as_str).unwrap().to_owned()
}

/// ts: a phone's chat aimed at a used No workspace folder is saved in a fresh one (revision 51)
#[tokio::test]
async fn a_phones_chat_aimed_at_a_used_no_workspace_folder_is_saved_in_a_fresh_one_revision_51() {
    let released = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = released.clone();
    let app = fixture(FixtureOptions {
        no_workspace: Some(no_workspace(
            // The home already holds a chat; any other workspace is used as asked.
            |_, workspace_id| {
                Ok(if workspace_id == "default" { "hidden-fresh".to_owned() } else { workspace_id.to_owned() })
            },
            move |workspace_id| {
                recorded.lock().unwrap().push(workspace_id.to_owned());
                Ok(())
            },
        )),
        ..FixtureOptions::default()
    });
    let request = json!({"workspaceId": "default", "noWorkspace": true});
    let created = app.service.create("device-1", "chat-create-key-nows1", &request).await.unwrap();
    assert_eq!(workspace_of(&created), "hidden-fresh");
    assert_eq!(
        workspace_of(&app.service.create("device-1", "chat-create-key-nows1", &request).await.unwrap()),
        "hidden-fresh",
        "a retried create keeps the folder it was given"
    );

    // A phone from before revision 51 doesn't ask, so its chat stays in the workspace it named.
    let older =
        app.service.create("device-2", "chat-create-key-nows2", &json!({"workspaceId": "default"})).await.unwrap();
    assert_eq!(workspace_of(&older), "default");
    let refused = app
        .service
        .create("device-1", "chat-create-key-nows3", &json!({"workspaceId": "default", "noWorkspace": false}))
        .await
        .unwrap_err();
    assert_eq!(service_error(&refused), ErrorCode::InvalidRequest);

    // Moving the empty chat to a project lets go of the hidden folder it left.
    let moved = app
        .service
        .move_chat(
            "device-2",
            older.get("id").and_then(Value::as_str).unwrap(),
            older.get("revision").and_then(Value::as_str).unwrap(),
            "chat-move-key-nows01",
            &json!({"workspaceId": "project", "confirmedForeground": true}),
        )
        .await
        .unwrap();
    assert_eq!(workspace_of(&moved), "project");
    assert_eq!(*released.lock().unwrap(), ["default"]);
}

/// ts: a phone's move out of a No workspace folder still answers when the folder can't be released
#[tokio::test]
async fn a_phones_move_out_of_a_no_workspace_folder_still_answers_when_the_folder_cant_be_released() {
    let app = fixture(FixtureOptions {
        no_workspace: Some(no_workspace(
            |_, _| Ok("hidden-fresh".to_owned()),
            |_| Err(HostError::msg("The folder couldn't be read.")),
        )),
        ..FixtureOptions::default()
    });
    let created = app
        .service
        .create("device-1", "chat-create-key-nows4", &json!({"workspaceId": "default", "noWorkspace": true}))
        .await
        .unwrap();
    assert_eq!(workspace_of(&created), "hidden-fresh");
    // The move is saved before the release, so a failed release must not turn it into an error.
    let moved = app
        .service
        .move_chat(
            "device-1",
            created.get("id").and_then(Value::as_str).unwrap(),
            created.get("revision").and_then(Value::as_str).unwrap(),
            "chat-move-key-nows03",
            &json!({"workspaceId": "project", "confirmedForeground": true}),
        )
        .await
        .unwrap();
    assert_eq!(workspace_of(&moved), "project");
}

/// ts: two phones starting No workspace chats at once never share a hidden folder (revision 51)
#[test]
fn two_phones_starting_no_workspace_chats_at_once_never_share_a_hidden_folder_revision_51() {
    use std::sync::mpsc;
    // The first phone's folder lookup holds its answer until the second phone has looked too (or
    // a bound passes), so both see the same empty folder unless the host runs one assignment at a
    // time: serialized, the second phone is queued behind this lookup and never looks meanwhile.
    let (looking_tx, looking_rx) = mpsc::channel::<()>();
    let (looked_tx, looked_rx) = mpsc::channel::<()>();
    let gate = Mutex::new(Some((looking_tx, looked_rx)));
    let looked_tx = Mutex::new(looked_tx);
    let fresh = Arc::new(AtomicU64::new(0));
    let app = fixture(FixtureOptions {
        no_workspace: Some(no_workspace(
            // Like the host: the folder is free only while no saved chat is in it.
            move |store, workspace_id| {
                let used = store
                    .list_summary_metadata()
                    .unwrap()
                    .iter()
                    .any(|entry| entry.get("workspaceId").and_then(Value::as_str) == Some(workspace_id));
                let first_lookup = gate.lock().unwrap().take();
                if let Some((looking, looked)) = first_lookup {
                    looking.send(()).unwrap();
                    looked.recv_timeout(std::time::Duration::from_millis(300)).ok();
                } else {
                    looked_tx.lock().unwrap().send(()).ok();
                }
                Ok(if used {
                    format!("hidden-{}", fresh.fetch_add(1, Ordering::SeqCst) + 1)
                } else {
                    workspace_id.to_owned()
                })
            },
            |_| Ok(()),
        )),
        ..FixtureOptions::default()
    });
    let create = |device: &str, key: &str| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime
            .block_on(app.service.create(device, key, &json!({"workspaceId": "default", "noWorkspace": true})))
            .unwrap()
    };
    let [first, second] = std::thread::scope(|scope| {
        let first = scope.spawn(|| create("device-1", "chat-create-key-race1"));
        let second = scope.spawn(move || {
            // The second phone asks once the first is looking at the folder.
            looking_rx.recv().unwrap();
            create("device-2", "chat-create-key-race2")
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_ne!(first.get("id"), second.get("id"));
    let mut folders = [workspace_of(&first), workspace_of(&second)];
    folders.sort();
    assert_eq!(folders, ["default", "hidden-1"]);
}

/// `modelThinkingLevels`: `plain-model` offers no levels, every other model low and high.
struct SliderCatalog;

impl aiden_remote_host::ports::ModelsPort for SliderCatalog {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [{
                "id": "provider-1",
                "models": [
                    {"id": "model-1", "thinkingLevels": ["low", "high"], "supportsImages": true},
                    {"id": "plain-model", "thinkingLevels": [], "supportsImages": true},
                ],
            }],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

fn slider(host_has: Option<bool>) -> aiden_remote_server::chats::AgentSlider {
    aiden_remote_server::chats::AgentSlider {
        device_supports: Arc::new(|device_id: &str| device_id == "slider-phone"),
        host_has: host_has.map(|has| Arc::new(move || has) as Arc<dyn Fn() -> bool + Send + Sync>),
    }
}

fn chat_level(store: &ChatStore, chat_id: &str) -> Option<String> {
    store.get(chat_id).unwrap().unwrap().get("thinkingLevel").and_then(Value::as_str).map(str::to_owned)
}

/// ts: a slider phone's turn saves the level that runs as the chat's own only when it asks, names its model, and the host keeps a slider
#[tokio::test]
async fn a_slider_phones_turn_saves_the_level_that_runs_as_the_chats_own_only_when_it_asks_names_its_model_and_the_host_keeps_a_slider()
 {
    let app = fixture(FixtureOptions {
        models: Some(Arc::new(SliderCatalog)),
        agent_slider: Some(slider(Some(true))),
        ..FixtureOptions::default()
    });
    let chat_id = app.chat_id.clone();
    app.store.set_chat_model_selection(&chat_id, "provider-1", "model-1", None, Some(Some("low"))).unwrap();
    assert!(app.service.supports_agent_slider());
    assert_eq!(
        app.service.get(&chat_id).unwrap().get("thinkingLevel").and_then(Value::as_str),
        Some("low"),
        "the chat's own level is projected"
    );
    let keys = AtomicU64::new(0);
    let send = |device_id: &'static str, body: Value| {
        let mut input = json!({"text": "Hello"}).as_object().cloned().unwrap();
        for (key, value) in body.as_object().cloned().unwrap() {
            input.insert(key, value);
        }
        let key = format!("turn-start-key-slider-{:02}", keys.fetch_add(1, Ordering::SeqCst) + 1);
        let (service, chat_id) = (&app.service, chat_id.clone());
        async move { service.start_turn(device_id, &chat_id, &key, &Value::Object(input)).await }
    };
    let appends = || app.store.get(&chat_id).unwrap().unwrap().get("messages").and_then(Value::as_array).unwrap().len();
    let last_level = || app.turns.levels.lock().unwrap().last().cloned().flatten();

    send(
        "older-phone",
        json!({"providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high", "saveSelection": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        chat_level(&app.store, &chat_id).as_deref(),
        Some("low"),
        "a phone without the slider never changes the chat's level"
    );
    // A phone without the slider is still refused a level the model does not offer, before anything is written.
    let appends_before = appends();
    let refused =
        send("older-phone", json!({"providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "xhigh"}))
            .await
            .unwrap_err();
    assert!(refused.to_string().contains("That thinking level is unavailable"), "{refused}");
    assert_eq!(appends(), appends_before);

    // Without saveSelection, or without naming the model, the level runs for this turn only.
    send("slider-phone", json!({"providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high"}))
        .await
        .unwrap();
    assert_eq!(last_level().as_deref(), Some("high"));
    assert_eq!(chat_level(&app.store, &chat_id).as_deref(), Some("low"));
    send("slider-phone", json!({"thinkingLevel": "high", "saveSelection": true})).await.unwrap();
    assert_eq!(chat_level(&app.store, &chat_id).as_deref(), Some("low"), "a turn that names no model is not a stop");
    send("slider-phone", json!({})).await.unwrap();
    assert_eq!(chat_level(&app.store, &chat_id).as_deref(), Some("low"), "a bare turn never clears the chat's level");

    send(
        "slider-phone",
        json!({"text": "Think harder", "providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high", "saveSelection": true}),
    )
    .await
    .unwrap();
    let projected = app.service.get(&chat_id).unwrap();
    assert_eq!(projected.get("thinkingLevel").and_then(Value::as_str), Some("high"));
    let messages = projected.get("messages").and_then(Value::as_array).unwrap();
    // The fake runner here saves no reply, so the prompt is the chat's last user message.
    let last_prompt = messages.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("user")).unwrap();
    assert_eq!(
        last_prompt.get("text").and_then(Value::as_str),
        Some("Think harder"),
        "the level arrived with the message it was sent with"
    );

    // A level the desktop saved unfitted runs, and is saved, at the level the model offers instead of failing the send.
    send(
        "slider-phone",
        json!({"providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "xhigh", "saveSelection": true}),
    )
    .await
    .unwrap();
    assert_eq!(last_level().as_deref(), Some("high"));
    assert_eq!(chat_level(&app.store, &chat_id).as_deref(), Some("high"));

    // A model with no levels runs with none and saves none.
    send(
        "slider-phone",
        json!({"providerId": "provider-1", "modelId": "plain-model", "thinkingLevel": "high", "saveSelection": true}),
    )
    .await
    .unwrap();
    assert_eq!(last_level(), None);
    assert_eq!(app.service.get(&chat_id).unwrap().get("thinkingLevel"), None);

    // A chosen stop without a level clears the chat's own, so the model's saved level applies again.
    send(
        "slider-phone",
        json!({"providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high", "saveSelection": true}),
    )
    .await
    .unwrap();
    send("slider-phone", json!({"providerId": "provider-1", "modelId": "model-1", "saveSelection": true}))
        .await
        .unwrap();
    assert_eq!(app.service.get(&chat_id).unwrap().get("thinkingLevel"), None);

    let malformed = send("slider-phone", json!({"saveSelection": "yes"})).await.unwrap_err();
    assert!(malformed.to_string().contains("bounded text"), "{malformed}");

    // No readable slider on the host (or no answer), or a Bot chat: the level is never saved.
    for host_has in [Some(false), None] {
        let no_slider = fixture(FixtureOptions {
            models: Some(Arc::new(SliderCatalog)),
            agent_slider: Some(slider(host_has)),
            ..FixtureOptions::default()
        });
        let id = no_slider.chat_id.clone();
        no_slider.store.set_chat_model_selection(&id, "provider-1", "model-1", None, Some(Some("low"))).unwrap();
        no_slider
            .service
            .start_turn(
                "slider-phone",
                &id,
                "turn-start-key-no-slider",
                &json!({"text": "Hello", "providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high", "saveSelection": true}),
            )
            .await
            .unwrap();
        assert_eq!(chat_level(&no_slider.store, &id).as_deref(), Some("low"));
    }
    let bot = fixture(FixtureOptions {
        models: Some(Arc::new(SliderCatalog)),
        agent_slider: Some(slider(Some(true))),
        ..FixtureOptions::default()
    });
    let bot_chat = bot
        .store
        .create(aiden_chats::store::NewChat {
            workspace_id: Some("workspace-1".to_owned()),
            bot_id: Some("bot-1".to_owned()),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let bot_id = bot_chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    bot.service
        .start_turn(
            "slider-phone",
            &bot_id,
            "turn-start-key-bot-slider",
            &json!({"text": "Hello", "providerId": "provider-1", "modelId": "model-1", "thinkingLevel": "high", "saveSelection": true}),
        )
        .await
        .unwrap();
    assert_eq!(chat_level(&bot.store, &bot_id), None, "a Bot chat keeps its own level");

    let unwired = fixture(FixtureOptions::default());
    assert!(!unwired.service.supports_agent_slider());
}

// ---- Chat skills (`chat-skills-v1`, `skills:invoke`) ----

/// What the client refuses for a turn started with `question_prompts_unavailable`
/// (`chatTurnToolRefusal(surface, chatTurnAudienceFor(options, {}))("ask_user_question")`).
fn question_refusal(question_prompts_unavailable: bool) -> Option<String> {
    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_audience_for,
        chat_turn_tool_refusal,
    };
    let surface = ChatToolSurface { usage_source: Some("chat".to_owned()), ..ChatToolSurface::default() };
    let audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { question_prompts_unavailable, ..ChatTurnAudienceOptions::default() },
        &ChatTurnAudienceParams::default(),
    );
    chat_turn_tool_refusal(surface, audience)("ask_user_question", &Value::Null)
}

fn question_lookup(supported: Option<&'static str>) -> aiden_remote_server::chats::SkillGrantLookup {
    Arc::new(move |device_id: &str| {
        let answer = supported.is_some_and(|device| device == device_id);
        Box::pin(async move { answer })
    })
}

/// ts: a device without question prompts keeps the question tool declared and has its call refused
#[tokio::test]
async fn a_device_without_question_prompts_keeps_the_question_tool_declared_and_has_its_call_refused() {
    // The Rust turn start carries no per-turn tool exclusions at all, so "the chat's tool list
    // stays the same" holds structurally; the refusal is the turn's only difference.
    let supported = fixture(FixtureOptions {
        question_prompts: Some(question_lookup(Some("device-1"))),
        ..FixtureOptions::default()
    });
    supported
        .service
        .start_turn("device-1", &supported.chat_id, "question-turn-001", &json!({ "text": "help me choose" }))
        .await
        .unwrap();
    let flag = *supported.turns.question_prompts_unavailable.lock().unwrap().last().unwrap();
    assert_eq!(question_refusal(flag), None, "capable devices can answer ask_user_question");

    let unsupported =
        fixture(FixtureOptions { question_prompts: Some(question_lookup(None)), ..FixtureOptions::default() });
    unsupported
        .service
        .start_turn("device-1", &unsupported.chat_id, "question-turn-002", &json!({ "text": "help me choose" }))
        .await
        .unwrap();
    let flag = *unsupported.turns.question_prompts_unavailable.lock().unwrap().last().unwrap();
    let refusal = question_refusal(flag).unwrap_or_default();
    assert!(refusal.starts_with("ask_user_question is not available in this turn: "), "{refusal}");
    assert!(refusal.contains("question prompts"), "{refusal}");

    let missing_gate = fixture(FixtureOptions::default());
    missing_gate
        .service
        .start_turn("device-1", &missing_gate.chat_id, "question-turn-003", &json!({ "text": "help me choose" }))
        .await
        .unwrap();
    let flag = *missing_gate.turns.question_prompts_unavailable.lock().unwrap().last().unwrap();
    assert!(
        question_refusal(flag).unwrap_or_default().contains("not available in this turn"),
        "without a host capability lookup the question call must be refused"
    );
}

mod skills {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use aiden_json::{Value, json};
    use aiden_remote_host::HostError;
    use aiden_remote_proto::ErrorCode;
    use aiden_remote_server::chats::ChatSkills;
    use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode};
    use aiden_skills::{
        RegisteredSkill, ResolveFreshSkill, SkillCatalogEntry, SkillRegistryCandidate, SkillSource, WorkspaceMutation,
        WorkspaceMutationGate,
    };

    use crate::chats_fixture::{Fixture, FixtureOptions, fixture};

    fn invocation_id(fill: char) -> String {
        format!("sk1_{}", fill.to_string().repeat(43))
    }

    fn entry(fill: char, name: &str, description: &str, source: SkillSource) -> SkillCatalogEntry {
        SkillCatalogEntry {
            invocation_id: invocation_id(fill),
            name: name.to_owned(),
            description: description.to_owned(),
            source,
            available: true,
            unavailable_reason: None,
        }
    }

    /// `resolvedSkill`.
    fn resolved_skill() -> RegisteredSkill {
        RegisteredSkill {
            candidate: SkillRegistryCandidate::new(
                "skill:review",
                "review-code",
                "Review changes.",
                "Review the diff carefully.",
                SkillSource::Workspace,
                true,
            ),
            available: true,
            unavailable_reason: None,
            workspace_off: false,
            invocation_id: invocation_id('a'),
            tool_key: "skill_review_code".to_owned(),
        }
    }

    /// `skillInvocation`.
    fn skill_invocation() -> Value {
        json!({"version": 1, "invocationId": invocation_id('a'), "displayName": "review-code", "source": "workspace"})
    }

    type ResolveFn = dyn Fn(&str, &str) -> Result<RegisteredSkill, SkillInvocationError> + Send + Sync;

    struct Resolver(Box<ResolveFn>);

    #[async_trait::async_trait]
    impl ResolveFreshSkill for Resolver {
        async fn resolve_fresh(
            &self,
            workspace_id: &str,
            invocation_id: &str,
        ) -> Result<RegisteredSkill, SkillInvocationError> {
            (self.0)(workspace_id, invocation_id)
        }
    }

    fn resolver(
        resolve: impl Fn(&str, &str) -> Result<RegisteredSkill, SkillInvocationError> + Send + Sync + 'static,
    ) -> Option<Arc<dyn ResolveFreshSkill>> {
        Some(Arc::new(Resolver(Box::new(resolve))))
    }

    fn grant(answer: bool) -> Option<aiden_remote_server::chats::SkillGrantLookup> {
        Some(Arc::new(move |_: &str| Box::pin(async move { answer })))
    }

    fn catalog(
        list: impl Fn(&str) -> Result<Vec<SkillCatalogEntry>, SkillInvocationError> + Send + Sync + 'static,
    ) -> Option<aiden_remote_server::chats::SkillCatalogLookup> {
        Some(Arc::new(move |workspace_id: &str| {
            let listed = list(workspace_id);
            Box::pin(async move { listed })
        }))
    }

    fn skill_fixture(workspace_id: &str, bot_id: Option<&str>, skills: ChatSkills) -> Fixture {
        fixture(FixtureOptions {
            workspace_id: Some(workspace_id.to_owned()),
            bot_id: bot_id.map(str::to_owned),
            skills: Some(skills),
            ..FixtureOptions::default()
        })
    }

    fn status(error: &HostError) -> (ErrorCode, u16) {
        let service = error.as_service_error();
        (service.code, service.status)
    }

    /// `app.appends()`: user messages saved in the chat.
    fn appends(app: &Fixture) -> usize {
        let chat = app.store.get(&app.chat_id).unwrap().unwrap();
        chat.get("messages").and_then(Value::as_array).map_or(0, |messages| {
            messages.iter().filter(|message| message.get("role").and_then(Value::as_str) == Some("user")).count()
        })
    }

    /// ts: chat skill catalog revalidates the workspace projection and narrows Bot chats
    #[tokio::test]
    async fn chat_skill_catalog_revalidates_the_workspace_projection_and_narrows_bot_chats() {
        let entries = vec![entry('a', "review-code", "Review changes.", SkillSource::Workspace)];
        let listed = entries.clone();
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&asked);
        let app = skill_fixture(
            "workspace-9",
            None,
            ChatSkills {
                catalog: catalog(move |workspace_id| {
                    seen.lock().unwrap().push(workspace_id.to_owned());
                    Ok(listed.clone())
                }),
                ..ChatSkills::default()
            },
        );
        let listing = app.service.chat_skill_catalog("device-1", &app.chat_id, false).await.unwrap();
        assert_eq!(*asked.lock().unwrap(), vec!["workspace-9".to_owned()]);
        assert_eq!(listing, json!({"skills": entries.iter().map(SkillCatalogEntry::to_json).collect::<Vec<_>>()}));

        let bot_entries = vec![entry('b', "bot-skill", "Bot scoped.", SkillSource::Configured)];
        let bot_listed = bot_entries.clone();
        let raw_read = Arc::new(AtomicBool::new(false));
        let raw = Arc::clone(&raw_read);
        let bot_args = Arc::new(Mutex::new(Vec::<[String; 4]>::new()));
        let bot_seen = Arc::clone(&bot_args);
        let bot_app = skill_fixture(
            "workspace-9",
            Some("bot-1"),
            ChatSkills {
                catalog: catalog(move |_| {
                    // Bot chats must not read the raw workspace catalog.
                    raw.store(true, Ordering::SeqCst);
                    Ok(Vec::new())
                }),
                bot_catalog: Some(Arc::new(move |device_id: &str, bot_id: &str, chat_id: &str, workspace_id: &str| {
                    bot_seen.lock().unwrap().push([
                        device_id.to_owned(),
                        bot_id.to_owned(),
                        chat_id.to_owned(),
                        workspace_id.to_owned(),
                    ]);
                    let listed = bot_listed.clone();
                    Box::pin(async move { Ok(listed) })
                })),
                ..ChatSkills::default()
            },
        );
        let bot_catalog = bot_app.service.chat_skill_catalog("device-1", &bot_app.chat_id, false).await.unwrap();
        assert!(!raw_read.load(Ordering::SeqCst), "bot chats must not read the raw workspace catalog");
        assert_eq!(
            *bot_args.lock().unwrap(),
            vec![["device-1".to_owned(), "bot-1".to_owned(), bot_app.chat_id.clone(), "workspace-9".to_owned()]]
        );
        assert_eq!(
            bot_catalog,
            json!({"skills": bot_entries.iter().map(SkillCatalogEntry::to_json).collect::<Vec<_>>()})
        );
    }

    /// ts: chat skill catalog fails closed without a wired registry
    #[tokio::test]
    async fn chat_skill_catalog_fails_closed_without_a_wired_registry() {
        let app = fixture(FixtureOptions::default());
        // The catalog method always exists, so hosts ask whether skills are wired.
        assert!(!app.service.supports_skills());
        let catalog_only = skill_fixture(
            "workspace-1",
            None,
            ChatSkills { catalog: catalog(|_| Ok(Vec::new())), ..ChatSkills::default() },
        );
        assert!(!catalog_only.service.supports_skills(), "listing without running would offer skills a turn refuses");
        let wired = skill_fixture(
            "workspace-1",
            None,
            ChatSkills {
                catalog: catalog(|_| Ok(Vec::new())),
                device_supports: grant(true),
                resolve: resolver(|_, _| panic!("not reached")),
                ..ChatSkills::default()
            },
        );
        assert!(wired.service.supports_skills());
        let error = app.service.chat_skill_catalog("device-1", &app.chat_id, false).await.unwrap_err();
        assert_eq!(status(&error), (ErrorCode::NotFound, 404));
    }

    /// ts: chat skill catalog returns empty for chats without a real workspace
    #[tokio::test]
    async fn chat_skill_catalog_returns_empty_for_chats_without_a_real_workspace() {
        let reached = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&reached);
        let app = skill_fixture(
            "assistant",
            None,
            ChatSkills {
                catalog: catalog(move |_| {
                    // Assistant chats must not reach the workspace catalog.
                    flag.store(true, Ordering::SeqCst);
                    Ok(Vec::new())
                }),
                ..ChatSkills::default()
            },
        );
        assert_eq!(
            app.service.chat_skill_catalog("device-1", &app.chat_id, false).await.unwrap(),
            json!({"skills": []})
        );
        assert!(!reached.load(Ordering::SeqCst), "assistant chats must not reach the workspace catalog");
    }

    /// ts: remote skill turn requires the negotiated grant and rides the desktop lease
    #[tokio::test]
    async fn remote_skill_turn_requires_the_negotiated_grant_and_rides_the_desktop_lease() {
        let resolved = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let seen = Arc::clone(&resolved);
        let app = skill_fixture(
            "workspace-9",
            None,
            ChatSkills {
                device_supports: grant(true),
                resolve: resolver(move |workspace_id, invocation_id| {
                    seen.lock().unwrap().push((workspace_id.to_owned(), invocation_id.to_owned()));
                    let mut skill = resolved_skill();
                    skill.invocation_id = invocation_id.to_owned();
                    Ok(skill)
                }),
                ..ChatSkills::default()
            },
        );
        let accepted = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-turn-00000001",
                &json!({"text": "check this diff", "skill": skill_invocation()}),
            )
            .await
            .unwrap();
        assert_eq!(*resolved.lock().unwrap(), vec![("workspace-9".to_owned(), invocation_id('a'))]);
        assert_eq!(accepted.get("status").and_then(Value::as_str), Some("accepted"));
        let prepared = app.turns.prepared.lock().unwrap().clone();
        assert_eq!(prepared.len(), 1, "the turn lease must receive the expanded prompt");
        assert!(prepared[0].formatted_prompt.contains("Review the diff carefully."));
        let chat = app.store.get(&app.chat_id).unwrap().unwrap();
        let user_message = chat
            .get("messages")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .find(|message| message.get("content").and_then(Value::as_str) == Some("check this diff"))
            .cloned()
            .unwrap();
        assert_eq!(
            user_message.get("skill"),
            Some(&json!({"version": 1, "name": "review-code", "source": "workspace"}))
        );

        let denied = skill_fixture(
            "workspace-1",
            None,
            ChatSkills {
                device_supports: grant(false),
                resolve: resolver(|_, _| panic!("must not resolve without the grant")),
                ..ChatSkills::default()
            },
        );
        let error = denied
            .service
            .start_turn(
                "device-1",
                &denied.chat_id,
                "skill-denied-00001",
                &json!({"text": "hi", "skill": skill_invocation()}),
            )
            .await
            .unwrap_err();
        assert_eq!(status(&error), (ErrorCode::CapabilityDenied, 403));
        assert_eq!(appends(&denied), 0);
    }

    /// ts: remote skill turn maps lease failures onto the remote vocabulary
    #[tokio::test]
    async fn remote_skill_turn_maps_lease_failures_onto_the_remote_vocabulary() {
        let app = skill_fixture(
            "workspace-1",
            None,
            ChatSkills {
                device_supports: grant(true),
                resolve: resolver(|_, _| {
                    Err(SkillInvocationError::new(
                        SkillInvocationErrorCode::SkillChanged,
                        "The skill changed after it was listed.",
                    ))
                }),
                ..ChatSkills::default()
            },
        );
        let error = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-stale-0000001",
                &json!({"text": "hi", "skill": skill_invocation()}),
            )
            .await
            .unwrap_err();
        assert_eq!(status(&error), (ErrorCode::SkillUnavailable, 409));
        assert_eq!(appends(&app), 0);
        // A failed preparation must release the turn so the next send is admitted.
        let retry = app
            .service
            .start_turn("device-1", &app.chat_id, "skill-retry-0000001", &json!({"text": "plain"}))
            .await
            .unwrap();
        assert_eq!(retry.get("status").and_then(Value::as_str), Some("accepted"));
    }

    /// ts: chat skill catalog maps registry failures onto the remote vocabulary
    #[tokio::test]
    async fn chat_skill_catalog_maps_registry_failures_onto_the_remote_vocabulary() {
        let app = skill_fixture(
            "workspace-9",
            None,
            ChatSkills {
                catalog: catalog(|_| {
                    Err(SkillInvocationError::new(SkillInvocationErrorCode::WorkspaceChanged, "The workspace changed."))
                }),
                ..ChatSkills::default()
            },
        );
        let error = app.service.chat_skill_catalog("device-1", &app.chat_id, false).await.unwrap_err();
        assert_eq!(status(&error), (ErrorCode::SkillUnavailable, 409));
    }

    /// ts: remote skill turn rejects while its workspace is changing, keeping its attachment for the resend
    #[tokio::test]
    async fn remote_skill_turn_rejects_while_its_workspace_is_changing_keeping_its_attachment_for_the_resend() {
        let gate = Arc::new(WorkspaceMutationGate::new());
        let app = fixture(FixtureOptions {
            workspace_id: Some("workspace-9".to_owned()),
            attachments: Some(aiden_remote_host::attachments::AttachmentStore::default()),
            skills: Some(ChatSkills {
                device_supports: grant(true),
                resolve: resolver(|_, _| Ok(resolved_skill())),
                gate: Arc::clone(&gate),
                ..ChatSkills::default()
            }),
            ..FixtureOptions::default()
        });
        let notes = app
            .service
            .upload_attachment(
                "device-1",
                &app.chat_id,
                &json!({"name": "diff-notes.md", "mimeType": "text/markdown", "kind": "text", "text": "# Diff notes"}),
            )
            .unwrap();
        let notes_id = notes.get("id").and_then(Value::as_str).unwrap().to_owned();
        let end_mutation = gate.begin("workspace-9").unwrap();
        let error = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-gated-000001",
                &json!({"text": "check this diff", "skill": skill_invocation(), "attachmentIds": [notes_id.as_str()]}),
            )
            .await
            .unwrap_err();
        assert_eq!(status(&error), (ErrorCode::RateLimited, 429));
        assert_eq!(appends(&app), 0);
        end_mutation.end();
        // Once the workspace settles, the phone's resend under a fresh key is admitted with the
        // same attachment, which the refused send gave back.
        let retry = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-gated-retry1",
                &json!({"text": "check this diff", "skill": skill_invocation(), "attachmentIds": [notes_id.as_str()]}),
            )
            .await
            .unwrap();
        assert_eq!(retry.get("status").and_then(Value::as_str), Some("accepted"));
        let names: Vec<&str> = retry
            .get("message")
            .and_then(|message| message.get("attachments"))
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter_map(|attachment| attachment.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, vec!["diff-notes.md"]);
        // Spent by the accepted send: a third send can no longer use it.
        let spent = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-gated-again1",
                &json!({"text": "check this diff", "attachmentIds": [notes_id.as_str()]}),
            )
            .await
            .unwrap_err();
        assert_eq!(spent.as_service_error().status, 409);
    }

    /// ts: remote skill turn aborts the append when its workspace changes mid-prepare
    #[tokio::test]
    async fn remote_skill_turn_aborts_the_append_when_its_workspace_changes_mid_prepare() {
        let gate = Arc::new(WorkspaceMutationGate::new());
        let mutation: Arc<Mutex<Option<WorkspaceMutation>>> = Arc::default();
        let held = Arc::clone(&mutation);
        let begin_gate = Arc::clone(&gate);
        let app = skill_fixture(
            "workspace-9",
            None,
            ChatSkills {
                device_supports: grant(true),
                resolve: resolver(move |_, _| {
                    // The registry still resolves, but the workspace begins changing before the
                    // append commits; the admission abort must release the turn.
                    *held.lock().unwrap() = Some(begin_gate.begin("workspace-9").unwrap());
                    Ok(resolved_skill())
                }),
                gate,
                ..ChatSkills::default()
            },
        );
        let error = app
            .service
            .start_turn(
                "device-1",
                &app.chat_id,
                "skill-abort-000001",
                &json!({"text": "check this diff", "skill": skill_invocation()}),
            )
            .await
            .unwrap_err();
        assert_eq!(status(&error), (ErrorCode::RateLimited, 429));
        assert_eq!(appends(&app), 0);
        if let Some(end) = mutation.lock().unwrap().take() {
            end.end();
        }
    }
}

/// ts: an outside MCP app's turns are never offered child_chats; a phone's are
#[tokio::test]
async fn an_outside_mcp_apps_turns_are_never_offered_child_chats_a_phones_are() {
    let lookup = || -> aiden_remote_server::chats::AsyncFlagLookup {
        Arc::new(|device_id: &str| {
            let outside = device_id == "mcp-app-1";
            Box::pin(async move { outside })
        })
    };
    let remote = fixture(FixtureOptions { device_is_outside_app: Some(lookup()), ..FixtureOptions::default() });
    remote
        .service
        .start_turn("mcp-app-1", &remote.chat_id, "outside-app-turn-001", &json!({ "text": "start some chats" }))
        .await
        .unwrap();
    let excluded = remote.turns.excluded_tools.lock().unwrap().last().cloned().unwrap();
    assert!(excluded.contains("child_chats"), "outside MCP app must exclude child_chats");

    let phone = fixture(FixtureOptions { device_is_outside_app: Some(lookup()), ..FixtureOptions::default() });
    phone
        .service
        .start_turn("device-1", &phone.chat_id, "phone-turn-00001", &json!({ "text": "start some chats" }))
        .await
        .unwrap();
    let excluded = phone.turns.excluded_tools.lock().unwrap().last().cloned().unwrap();
    assert!(excluded.is_empty(), "phone turns must not exclude child_chats");
}

/// ts: a lead chat's started chat records its lead, sends no usage data and can ask questions
#[tokio::test]
async fn a_lead_chats_started_chat_records_its_lead_sends_no_usage_data_and_can_ask_questions() {
    use aiden_remote_server::chats::{ChatAnalytics, ChatBackend, ChatCreateOptions, SentMessageFacts};

    struct RecordingBackend {
        inner: Arc<aiden_chats::store::ChatStore>,
        create_options: Arc<Mutex<Vec<ChatCreateOptions>>>,
    }

    impl ChatBackend for RecordingBackend {
        fn list_summary_metadata(&self) -> aiden_remote_host::HostResult<Vec<aiden_json::Object>> {
            ChatBackend::list_summary_metadata(self.inner.as_ref())
        }
        fn list_all(&self) -> aiden_remote_host::HostResult<Vec<aiden_json::Object>> {
            ChatBackend::list_all(self.inner.as_ref())
        }
        fn list_regular(&self, workspace_id: Option<&str>) -> aiden_remote_host::HostResult<Vec<aiden_json::Object>> {
            ChatBackend::list_regular(self.inner.as_ref(), workspace_id)
        }
        fn get(&self, chat_id: &str) -> aiden_remote_host::HostResult<Option<aiden_json::Object>> {
            ChatBackend::get(self.inner.as_ref(), chat_id)
        }
        fn create(
            &self,
            workspace_id: &str,
            provider_id: Option<&str>,
            model: Option<&str>,
        ) -> aiden_remote_host::HostResult<aiden_json::Object> {
            ChatBackend::create(self.inner.as_ref(), workspace_id, provider_id, model)
        }
        fn create_with(
            &self,
            workspace_id: &str,
            provider_id: Option<&str>,
            model: Option<&str>,
            options: &ChatCreateOptions,
        ) -> aiden_remote_host::HostResult<aiden_json::Object> {
            self.create_options.lock().unwrap().push(options.clone());
            ChatBackend::create_with(self.inner.as_ref(), workspace_id, provider_id, model, options)
        }
        fn append(
            &self,
            chat_id: &str,
            message: &Value,
            provider_id: &str,
            model: &str,
        ) -> aiden_remote_host::HostResult<aiden_json::Object> {
            ChatBackend::append(self.inner.as_ref(), chat_id, message, provider_id, model)
        }
    }

    let create_options = Arc::new(Mutex::new(Vec::new()));
    let sent: Arc<Mutex<Vec<SentMessageFacts>>> = Arc::default();
    let sent_sink = Arc::clone(&sent);
    let recorded_options = Arc::clone(&create_options);

    let app = fixture(FixtureOptions {
        workspace_id: Some("workspace-9".to_owned()),
        backend: Some(Box::new(move |store| {
            Arc::new(RecordingBackend { inner: store, create_options: recorded_options })
        })),
        analytics: Some(ChatAnalytics {
            device_reports: Some(Arc::new(|_| Box::pin(async { true }))),
            sink: Some(Arc::new(move |facts| sent_sink.lock().unwrap().push(facts))),
            ..ChatAnalytics::default()
        }),
        ..FixtureOptions::default()
    });

    app.service.create("chat:lead-1", "agent-chat:lead-1:k:0", &json!({ "workspaceId": "workspace-1" })).await.unwrap();
    app.service.create("device-1", "chat-create-key-phone9", &json!({ "workspaceId": "workspace-1" })).await.unwrap();
    {
        let opts = create_options.lock().unwrap();
        assert!(!opts[0].report_analytics);
        assert_eq!(opts[0].started_by.as_ref().and_then(|v| v.get("chatId")).and_then(Value::as_str), Some("lead-1"));
        assert!(opts[1].started_by.is_none());
    }

    app.service
        .start_turn("chat:lead-1", &app.chat_id, "agent-turn-0000000001", &json!({ "text": "Run the tests" }))
        .await
        .unwrap();
    assert!(sent.lock().unwrap().is_empty(), "lead chat turn sends no analytics");
    assert_eq!(app.turns.lead_chat_turns.lock().unwrap().last().copied(), Some(true));
    assert_eq!(app.turns.question_prompts_unavailable.lock().unwrap().last().copied(), Some(false));

    let last_user_message = |store: &aiden_chats::store::ChatStore, id: &str| {
        let chat = store.get(id).unwrap().unwrap();
        chat.get("messages")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .rfind(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .cloned()
            .unwrap()
    };
    let lead_msg = last_user_message(&app.store, &app.chat_id);
    assert_eq!(lead_msg.get("content").and_then(Value::as_str), Some("Run the tests"));
    assert_eq!(lead_msg.get("fromLeadChat").and_then(Value::as_bool), Some(true));

    app.service
        .start_turn("device-1", &app.chat_id, "agent-turn-0000000002", &json!({ "text": "From the phone" }))
        .await
        .unwrap();
    let phone_msg = last_user_message(&app.store, &app.chat_id);
    assert_eq!(phone_msg.get("content").and_then(Value::as_str), Some("From the phone"));
    assert_eq!(phone_msg.get("fromLeadChat"), None);
}
