//! Integration tests for `TelegramService` against a real loopback Bot API HTTP server.
//! Zero real network calls to `api.telegram.org`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    reason = "integration tests fail loudly on unexpected Err/None"
)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_telegram::binding_store::{
    TelegramBotBindingInput, TelegramBotBindingStore, TelegramBotBindingStoreOptions, TelegramBotBindingStorePort,
};
use aiden_telegram::binding_validation::{ValidatedChatAccess, ValidatedManagedWorkspace};
use aiden_telegram::bot_reply_outbox::{
    BotReplyOutcome, BotSessionPort, BotSessionSendError, BotSessionSendInput, BotSessionSendResult,
    BotSessionStateKind,
};
use aiden_telegram::direct_runtime::{
    TelegramDirectAttachmentInput, TelegramDirectMessageInput, TelegramDirectRuntime,
};
use aiden_telegram::service_core::{
    DurableBotSessionState, TelegramRunInputRequest, TelegramRunInputResult, TelegramServiceStatus,
};
use aiden_telegram::session::{CompactChatResult, ContextLifecyclePort};
use aiden_telegram::telegram_service::{
    DeliverBotRoutineResultInput, TelegramBotInfo, TelegramConfigStorePatch, TelegramExperienceInput, TelegramService,
    TelegramServiceBotDeps, TelegramServiceProvider, TelegramServiceRuntimeDeps, TelegramServiceSettings,
    telegram_status_response_json, validate_voice_result,
};
use aiden_telegram::telegram_turn::{
    BotTurnAuthorityPreflightInput, ChatTurnLease, CreateTelegramChatInput, TelegramBackgroundOwner,
    TelegramChatRecord, TelegramChatStore, TelegramLlmClient, TelegramLlmStartOptions, TelegramLlmStartParams,
    TelegramOwnerEvent,
};
use aiden_telegram::types::{
    PatchField, TelegramActivityLevel, TelegramRenderingMode, TelegramVoiceMode, TelegramWorkspaceRef,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
struct RecordedApiCall {
    method: String,
    body: Value,
}

struct LoopbackBotApi {
    base_url: String,
    calls: Arc<Mutex<Vec<RecordedApiCall>>>,
    updates: Arc<Mutex<VecDeque<Value>>>,
    topics_enabled: Arc<AtomicBool>,
    fail_rich_400: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl LoopbackBotApi {
    async fn start(expected_token: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let updates = Arc::new(Mutex::new(VecDeque::new()));
        let topics_enabled = Arc::new(AtomicBool::new(true));
        let fail_rich_400 = Arc::new(AtomicBool::new(false));
        let cancel = CancellationToken::new();
        let next_msg_id = Arc::new(AtomicI64::new(100));

        let srv_calls = Arc::clone(&calls);
        let srv_updates = Arc::clone(&updates);
        let srv_topics = Arc::clone(&topics_enabled);
        let srv_fail_rich = Arc::clone(&fail_rich_400);
        let srv_cancel = cancel.clone();
        let expected_prefix = format!("/bot{expected_token}/");

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = srv_cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        let calls = Arc::clone(&srv_calls);
                        let updates = Arc::clone(&srv_updates);
                        let topics = Arc::clone(&srv_topics);
                        let fail_rich = Arc::clone(&srv_fail_rich);
                        let msg_id = Arc::clone(&next_msg_id);
                        let prefix = expected_prefix.clone();
                        tokio::spawn(async move {
                            let mut buf = Vec::new();
                            let mut tmp = [0u8; 4096];
                            let header_end;
                            loop {
                                let n = match stream.read(&mut tmp).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => n,
                                };
                                buf.extend_from_slice(&tmp[..n]);
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = pos + 4;
                                    break;
                                }
                            }
                            let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                            let content_length: usize = header_str
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
                                })
                                .unwrap_or(0);
                            while buf.len() < header_end + content_length {
                                let n = match stream.read(&mut tmp).await {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => n,
                                };
                                buf.extend_from_slice(&tmp[..n]);
                            }
                            let first_line = header_str.lines().next().unwrap_or("");
                            let path = first_line.split_whitespace().nth(1).unwrap_or("");
                            let body_bytes = &buf[header_end..buf.len().min(header_end + content_length)];
                            let body_json: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);

                            let method = path.strip_prefix(&prefix).unwrap_or(path).to_owned();
                            calls.lock().unwrap().push(RecordedApiCall {
                                method: method.clone(),
                                body: body_json.clone(),
                            });

                            let response_json = match method.as_str() {
                                "getMe" => json!({
                                    "ok": true,
                                    "result": {
                                        "id": 999,
                                        "is_bot": true,
                                        "first_name": "Aiden",
                                        "username": "aiden_test_bot",
                                        "has_topics_enabled": topics.load(Ordering::SeqCst),
                                    }
                                }),
                                "getUpdates" => {
                                    let next = updates.lock().unwrap().pop_front();
                                    if let Some(batch) = next {
                                        json!({ "ok": true, "result": batch })
                                    } else {
                                        tokio::time::sleep(Duration::from_millis(25)).await;
                                        json!({ "ok": true, "result": [] })
                                    }
                                }
                                "sendRichMessage" if fail_rich.load(Ordering::SeqCst) => json!({
                                    "ok": false,
                                    "error_code": 400,
                                    "description": "Bad Request: rich message unsupported"
                                }),
                                "sendMessage" | "sendRichMessage" | "sendDocument" | "sendVoice" => {
                                    let id = msg_id.fetch_add(1, Ordering::SeqCst);
                                    let chat_id = body_json.get("chat_id").and_then(Value::as_i64).unwrap_or(42);
                                    json!({
                                        "ok": true,
                                        "result": {
                                            "message_id": id,
                                            "date": 1_700_000_000,
                                            "chat": { "id": chat_id, "type": "private" },
                                            "text": body_json.get("text").and_then(Value::as_str).unwrap_or("ok")
                                        }
                                    })
                                }
                                "createForumTopic" => {
                                    let id = msg_id.fetch_add(1, Ordering::SeqCst);
                                    let name = body_json.get("name").and_then(Value::as_str).unwrap_or("Topic");
                                    json!({
                                        "ok": true,
                                        "result": {
                                            "message_thread_id": id,
                                            "name": name
                                        }
                                    })
                                }
                                _ => json!({ "ok": true, "result": true }),
                            };

                            let resp_body = serde_json::to_vec(&response_json).unwrap();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                resp_body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            let _ = stream.write_all(&resp_body).await;
                        });
                    }
                }
            }
        });

        Self { base_url: format!("http://{addr}"), calls, updates, topics_enabled, fail_rich_400, cancel }
    }

    fn push_updates(&self, batch: Value) {
        self.updates.lock().unwrap().push_back(batch);
    }

    fn calls(&self) -> Vec<RecordedApiCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for LoopbackBotApi {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct NoopLease;
impl ChatTurnLease for NoopLease {
    fn release(&self) {}
    fn settle_async_work(&self) {}
}

struct TestLlmClient;

#[async_trait]
impl TelegramLlmClient for TestLlmClient {
    fn begin_chat_turn(&self, _chat_id: &str, _turn_id: &str, _owner_id: &str) -> Option<Box<dyn ChatTurnLease>> {
        Some(Box::new(NoopLease))
    }

    async fn start(
        &self,
        stream_id: &str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        _options: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        let reply = format!("Echo: {}", params.user_content);
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: reply });
        Ok(true)
    }

    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }

    async fn wait_for_chat_idle(&self, _chat_id: &str) -> bool {
        true
    }
}

#[derive(Default)]
struct TestChatStore {
    chats: Mutex<HashMap<String, TelegramChatRecord>>,
}

#[async_trait]
impl TelegramChatStore for TestChatStore {
    async fn create(&self, input: CreateTelegramChatInput) -> Result<TelegramChatRecord, String> {
        let rec = TelegramChatRecord {
            id: input.id.clone(),
            workspace_id: input.workspace_id,
            bot_id: input.bot_id,
            provider_id: input.provider_id,
            model: input.model,
            title: input.title,
            updated_at: 1_700_000_000_000,
        };
        self.chats.lock().unwrap().insert(input.id, rec.clone());
        Ok(rec)
    }

    async fn get(&self, id: &str) -> Result<Option<TelegramChatRecord>, String> {
        Ok(self.chats.lock().unwrap().get(id).cloned())
    }

    async fn append_message(
        &self,
        id: &str,
        _role: &str,
        _content: &str,
        _attachments: &[aiden_telegram::queue::TelegramAttachment],
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<TelegramChatRecord, String> {
        self.chats.lock().unwrap().get(id).cloned().ok_or_else(|| format!("missing chat {id}"))
    }
}

#[derive(Default)]
struct TestLifecycle {
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl ContextLifecyclePort for TestLifecycle {
    async fn compact_chat(&self, chat_id: &str, profile: &str) -> CompactChatResult {
        self.calls.lock().unwrap().push(format!("compact:{profile}:{chat_id}"));
        CompactChatResult::Compacted { tokens_before: 200, estimated_tokens_after: 50 }
    }

    async fn cancel_chat(&self, chat_id: &str, profile: &str) {
        self.calls.lock().unwrap().push(format!("cancel:{profile}:{chat_id}"));
    }
}

struct TestBotSessionPort;

#[async_trait]
impl BotSessionPort for TestBotSessionPort {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        Ok(BotSessionSendResult { submission_id: "sub-1".to_owned(), deduped: false })
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Completed { text: "Bot reply".to_owned() })
    }
}

struct TestBotDeps {
    binding_store: Arc<TelegramBotBindingStore>,
    bots: Mutex<HashMap<String, TelegramBotInfo>>,
    revoked_audiences: Mutex<Vec<String>>,
    inbound_attachments: Mutex<Vec<String>>,
}

impl TestBotDeps {
    fn new(root: PathBuf) -> Self {
        Self {
            binding_store: Arc::new(TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(root))),
            bots: Mutex::new(HashMap::new()),
            revoked_audiences: Mutex::new(Vec::new()),
            inbound_attachments: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl TelegramServiceBotDeps for TestBotDeps {
    fn binding_store(&self) -> Arc<dyn TelegramBotBindingStorePort> {
        self.binding_store.clone()
    }

    fn bot_session_port(&self) -> Arc<dyn BotSessionPort> {
        Arc::new(TestBotSessionPort)
    }

    async fn bot_session_state(&self, _bot_id: &str) -> Result<DurableBotSessionState, String> {
        Ok(DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None })
    }

    async fn bot_session_stop(
        &self,
        _bot_id: &str,
        _expected_submission_id: Option<&str>,
    ) -> Result<DurableBotSessionState, String> {
        Ok(DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None })
    }

    async fn get_bot(&self, bot_id: &str) -> Result<Option<TelegramBotInfo>, String> {
        Ok(self.bots.lock().unwrap().get(bot_id).cloned())
    }

    async fn is_bot_deletion_pending(&self, _bot_id: &str) -> Result<bool, String> {
        Ok(false)
    }

    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String> {
        Ok(ValidatedManagedWorkspace { bot_id: bot_id.to_owned(), workspace_id: format!("ws-{bot_id}") })
    }

    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String> {
        Ok(ValidatedChatAccess { bot_id: "bot-1".to_owned(), chat_id: chat_id.to_owned() })
    }

    async fn revoke_notice_audience(&self, audience_id: &str) -> Result<(), String> {
        self.revoked_audiences.lock().unwrap().push(audience_id.to_owned());
        Ok(())
    }

    async fn preflight_bot_turn_authority(&self, _input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        Ok(())
    }

    async fn write_bot_inbound_attachment(
        &self,
        bot_id: &str,
        _workspace_id: Option<&str>,
        profile: &str,
        leaf: &str,
        _bytes: &[u8],
    ) -> Result<String, String> {
        let dest = format!("/bot-home/{bot_id}/.aiden/telegram-inbox/{profile}/{leaf}");
        self.inbound_attachments.lock().unwrap().push(dest.clone());
        Ok(dest)
    }
}

struct TestRuntimeDeps {
    user_data: PathBuf,
    api_base_url: String,
    settings: Mutex<TelegramServiceSettings>,
    secrets: Mutex<HashMap<String, String>>,
    workspaces: Mutex<Vec<TelegramWorkspaceRef>>,
    providers: Mutex<Vec<TelegramServiceProvider>>,
    llm: TestLlmClient,
    chats: TestChatStore,
    lifecycle: Arc<TestLifecycle>,
    bot_deps: Option<Arc<TestBotDeps>>,
    model_broadcasts: Mutex<Vec<(String, String)>>,
}

impl TestRuntimeDeps {
    fn new(user_data: PathBuf, api_base_url: String, bot_deps: Option<Arc<TestBotDeps>>) -> Self {
        let provider = TelegramServiceProvider {
            id: "openai".to_owned(),
            kind: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: None,
            models: vec!["gpt-5".to_owned()],
            model_metadata: BTreeMap::new(),
            default_model: Some("gpt-5".to_owned()),
            needs_key: true,
            has_key: true,
            deployment: None,
            is_builtin: true,
        };
        Self {
            user_data,
            api_base_url,
            settings: Mutex::new(TelegramServiceSettings::default()),
            secrets: Mutex::new(HashMap::new()),
            workspaces: Mutex::new(Vec::new()),
            providers: Mutex::new(vec![provider]),
            llm: TestLlmClient,
            chats: TestChatStore::default(),
            lifecycle: Arc::new(TestLifecycle::default()),
            bot_deps,
            model_broadcasts: Mutex::new(Vec::new()),
        }
    }
}

fn apply_patch_field<T>(target: &mut Option<T>, field: PatchField<T>) {
    if let PatchField::Set(v) = field {
        *target = v;
    }
}

#[async_trait]
impl TelegramServiceRuntimeDeps for TestRuntimeDeps {
    fn user_data_dir(&self) -> PathBuf {
        self.user_data.clone()
    }

    fn api_base_url(&self) -> Option<String> {
        Some(self.api_base_url.clone())
    }

    fn bot_deps(&self) -> Option<Arc<dyn TelegramServiceBotDeps>> {
        self.bot_deps.clone().map(|b| b as Arc<dyn TelegramServiceBotDeps>)
    }

    async fn get_settings(&self) -> Result<TelegramServiceSettings, String> {
        Ok(self.settings.lock().unwrap().clone())
    }

    async fn set_settings(&self, patch: TelegramConfigStorePatch) -> Result<TelegramServiceSettings, String> {
        let mut s = self.settings.lock().unwrap();
        apply_patch_field(&mut s.telegram.telegram_enabled, patch.telegram_enabled);
        apply_patch_field(&mut s.telegram.telegram_allowed_user_id, patch.telegram_allowed_user_id);
        apply_patch_field(&mut s.telegram.telegram_provider_id, patch.telegram_provider_id);
        apply_patch_field(&mut s.telegram.telegram_model, patch.telegram_model);
        apply_patch_field(&mut s.telegram.telegram_thinking_level, patch.telegram_thinking_level);
        apply_patch_field(&mut s.telegram.telegram_draft_previews, patch.telegram_draft_previews);
        apply_patch_field(&mut s.telegram.telegram_activity, patch.telegram_activity);
        apply_patch_field(&mut s.telegram.telegram_rendering, patch.telegram_rendering);
        apply_patch_field(&mut s.telegram.telegram_voice_mode, patch.telegram_voice_mode);
        apply_patch_field(&mut s.telegram.telegram_workspace_id, patch.telegram_workspace_id);
        apply_patch_field(&mut s.telegram.telegram_threaded_mode, patch.telegram_threaded_mode);
        apply_patch_field(&mut s.telegram.telegram_active_profile, patch.telegram_active_profile);
        apply_patch_field(&mut s.telegram.telegram_profiles, patch.telegram_profiles);
        apply_patch_field(&mut s.telegram.last_provider_id, patch.last_provider_id);
        apply_patch_field(&mut s.telegram.last_model, patch.last_model);
        Ok(s.clone())
    }

    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceRef>, String> {
        Ok(self.workspaces.lock().unwrap().clone())
    }

    async fn get_workspace(&self, workspace_id: &str) -> Result<Option<TelegramWorkspaceRef>, String> {
        Ok(self.workspaces.lock().unwrap().iter().find(|w| w.id == workspace_id).cloned())
    }

    async fn get_secret(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }

    async fn has_secret(&self, key: &str) -> Result<bool, String> {
        Ok(self.secrets.lock().unwrap().contains_key(key))
    }

    async fn set_secret(&self, key: &str, value: &str) -> Result<(), String> {
        self.secrets.lock().unwrap().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    async fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }

    async fn list_providers(&self) -> Result<Vec<TelegramServiceProvider>, String> {
        Ok(self.providers.lock().unwrap().clone())
    }

    async fn get_provider(&self, provider_id: &str) -> Result<Option<TelegramServiceProvider>, String> {
        Ok(self.providers.lock().unwrap().iter().find(|p| p.id == provider_id).cloned())
    }

    fn llm_client(&self) -> &dyn TelegramLlmClient {
        &self.llm
    }

    fn chat_store(&self) -> &dyn TelegramChatStore {
        &self.chats
    }

    fn context_lifecycle(&self) -> Arc<dyn ContextLifecyclePort> {
        self.lifecycle.clone()
    }

    async fn stop_chat_work(&self, _chat_id: &str) -> Result<bool, String> {
        Ok(true)
    }

    async fn admit_run_input(&self, _request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        Ok(TelegramRunInputResult::default())
    }

    fn broadcast_model_selection_changed(&self, provider_id: &str, model: &str) {
        self.model_broadcasts.lock().unwrap().push((provider_id.to_owned(), model.to_owned()));
    }
}

#[tokio::test]
async fn polls_loopback_bot_api_dispatches_message_and_shuts_down_cleanly() {
    let dir = TempDir::new().unwrap();
    let token = "123456:SECRET_LOOPBACK_TOKEN";
    let api = LoopbackBotApi::start(token).await;
    let deps = Arc::new(TestRuntimeDeps::new(dir.path().to_path_buf(), api.base_url.clone(), None));

    let service = TelegramService::new(deps.clone());
    assert!(service.set_key(token).await.unwrap());
    service.set_provider(Some("openai"), Some("gpt-5")).await.unwrap();
    assert_eq!(deps.model_broadcasts.lock().unwrap().as_slice(), &[("openai".to_owned(), "gpt-5".to_owned())]);

    // Pair owner 42 and enqueue one inbound user message before enabling.
    service
        .set_active_settings(aiden_telegram::types::TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(42),
            ..Default::default()
        })
        .await
        .unwrap();
    api.push_updates(json!([
        {
            "update_id": 1,
            "message": {
                "message_id": 10,
                "date": 1_700_000_000,
                "chat": { "id": 42, "type": "private" },
                "from": { "id": 42, "is_bot": false, "first_name": "Alice" },
                "text": "hello from loopback"
            }
        }
    ]));

    service.set_enabled(true).await.unwrap();

    // Wait for the loopback server to receive the reply.
    let mut replied = false;
    for _ in 0..80 {
        let calls = api.calls();
        if calls.iter().any(|c| {
            (c.method == "sendRichMessage" || c.method == "sendMessage")
                && c.body.to_string().contains("Echo: hello from loopback")
        }) {
            replied = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(replied, "expected reply sent to loopback Bot API, got calls: {:?}", api.calls());

    let status = service.get_status_snapshot().await.unwrap();
    assert!(status.enabled);
    assert!(status.has_token);
    assert!(status.polling);
    assert_eq!(status.bot_username.as_deref(), Some("aiden_test_bot"));

    // The wire shape the settings page reads: each profile nests its own status, and an undefined
    // field is absent rather than null.
    let wire = telegram_status_response_json(&status);
    assert_eq!(wire["profiles"][0]["name"], "default");
    assert_eq!(wire["profiles"][0]["hasToken"], true);
    assert!(wire["profiles"][0]["status"]["status"].is_string(), "{wire}");
    assert!(wire.as_object().unwrap().values().all(|field| !field.is_null()), "{wire}");
    assert!(wire.get("lastError").is_none());
    assert!(!wire.to_string().contains(token));

    // Debug output must never leak the token.
    let debug_text = format!("{service:?}");
    assert!(!debug_text.contains(token), "Debug output leaked token: {debug_text}");

    service.stop_and_settle().await;
    assert_eq!(service.get_status().status, TelegramServiceStatus::Disabled);
}

#[tokio::test]
async fn profile_lifecycle_and_binding_cleanup_on_delete_and_reset() {
    let dir = TempDir::new().unwrap();
    let token = "123456:PROFILE_TOKEN";
    let api = LoopbackBotApi::start(token).await;
    let bot_deps = Arc::new(TestBotDeps::new(dir.path().to_path_buf()));
    bot_deps.bots.lock().unwrap().insert(
        "bot-1".to_owned(),
        TelegramBotInfo { id: "bot-1".to_owned(), name: "Helper".to_owned(), created_at: 1000 },
    );
    let deps = Arc::new(TestRuntimeDeps::new(dir.path().to_path_buf(), api.base_url.clone(), Some(bot_deps.clone())));
    let service = TelegramService::new(deps.clone());

    assert_eq!(service.create_profile("work").await.unwrap(), "work");
    assert_eq!(service.active_profile(), "work");
    assert!(service.set_key(token).await.unwrap());
    service
        .set_active_settings(aiden_telegram::types::TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(77),
            ..Default::default()
        })
        .await
        .unwrap();

    // Bind bot-1 to profile "work".
    bot_deps
        .binding_store
        .bind(TelegramBotBindingInput {
            bot_id: "bot-1".to_owned(),
            profile: "work".to_owned(),
            chat_id: 77,
            thread_id: None,
            owner_user_id: 77,
            workspace_id: "ws-bot-1".to_owned(),
            backing_workspace_id: "ws-bot-1".to_owned(),
        })
        .await
        .unwrap();

    // Deliver a routine result for bot-1 and verify it reaches loopback Bot API.
    service
        .deliver_bot_routine_result(DeliverBotRoutineResultInput {
            bot_id: "bot-1".to_owned(),
            request_id: "req-1".to_owned(),
            routine_name: "Daily Digest".to_owned(),
            text: "All systems green.".to_owned(),
            bot_incarnation: Some("1000".to_owned()),
            publication: None,
        })
        .await
        .unwrap();

    let mut delivered = false;
    for _ in 0..80 {
        if api.calls().iter().any(|c| c.method == "sendMessage" && c.body.to_string().contains("All systems green.")) {
            delivered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(delivered, "expected routine delivery via loopback Bot API");

    // Turning the profile off stops polling only: a later Bot reply still goes out.
    service.disconnect().await.unwrap();
    service
        .deliver_bot_routine_result(DeliverBotRoutineResultInput {
            bot_id: "bot-1".to_owned(),
            request_id: "req-2".to_owned(),
            routine_name: "Daily Digest".to_owned(),
            text: "Still delivering.".to_owned(),
            bot_incarnation: Some("1000".to_owned()),
            publication: None,
        })
        .await
        .unwrap();
    let mut redelivered = false;
    for _ in 0..80 {
        if api.calls().iter().any(|c| c.method == "sendMessage" && c.body.to_string().contains("Still delivering.")) {
            redelivered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(redelivered, "a disconnected profile must keep its Bot reply outbox");

    // Deleting the profile disables bindings, revokes notice audience, deletes secret, and falls back to default.
    service.delete_profile("work").await.unwrap();
    assert_eq!(service.active_profile(), "default");
    assert!(bot_deps.binding_store.get("bot-1", false).await.unwrap().is_none());
    assert_eq!(bot_deps.revoked_audiences.lock().unwrap().as_slice(), &["telegram:work:owner:77".to_owned()]);
    assert!(!deps.has_secret("telegram:work").await.unwrap());

    // Default profile cannot be deleted.
    assert!(service.delete_profile("default").await.is_err());
}

#[tokio::test]
async fn direct_delivery_rich_fallback_attachment_containment_and_experience_rollback() {
    let dir = TempDir::new().unwrap();
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::write(ws_dir.join("note.txt"), b"hello workspace").unwrap();
    std::fs::write(dir.path().join("secret.txt"), b"outside workspace").unwrap();

    let token = "123456:DIRECT_TOKEN";
    let api = LoopbackBotApi::start(token).await;
    api.fail_rich_400.store(true, Ordering::SeqCst);

    let deps = Arc::new(TestRuntimeDeps::new(dir.path().to_path_buf(), api.base_url.clone(), None));
    deps.workspaces.lock().unwrap().push(TelegramWorkspaceRef {
        id: "ws-1".to_owned(),
        name: "Project".to_owned(),
        folder_path: Some(ws_dir.to_string_lossy().into_owned()),
    });

    let service = TelegramService::new(deps.clone());
    service.set_key(token).await.unwrap();
    service.set_workspace(Some("ws-1")).await.unwrap();
    service
        .set_active_settings(aiden_telegram::types::TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(55),
            ..Default::default()
        })
        .await
        .unwrap();

    // Rich mode 400 falls back to HTML sendMessage.
    let runtime: Arc<dyn TelegramDirectRuntime> = service.clone();
    runtime
        .send_direct_message(TelegramDirectMessageInput {
            profile: None,
            thread: None,
            text: "**bold** fallback".to_owned(),
        })
        .await
        .unwrap();
    assert!(api.calls().iter().any(|c| c.method == "sendRichMessage"));
    assert!(api.calls().iter().any(|c| c.method == "sendMessage" && c.body["parse_mode"] == "HTML"));

    // Attachment inside workspace succeeds; path traversal outside workspace is rejected.
    runtime
        .send_direct_attachment(TelegramDirectAttachmentInput {
            profile: None,
            thread: None,
            path: "note.txt".to_owned(),
            caption: Some("note".to_owned()),
        })
        .await
        .unwrap();
    assert!(api.calls().iter().any(|c| c.method == "sendDocument"));

    let traversal = runtime
        .send_direct_attachment(TelegramDirectAttachmentInput {
            profile: None,
            thread: None,
            path: "../secret.txt".to_owned(),
            caption: None,
        })
        .await;
    assert_eq!(traversal.unwrap_err(), "Attachments must stay inside the selected workspace.");

    // Threaded mode rolls back if BotFather topics are not enabled.
    api.topics_enabled.store(false, Ordering::SeqCst);
    let exp_err = service
        .set_experience(TelegramExperienceInput {
            thinking_level: Some("high".to_owned()),
            draft_previews: true,
            activity: TelegramActivityLevel::Tools,
            rendering: TelegramRenderingMode::Rich,
            voice_mode: TelegramVoiceMode::Mirror,
            threaded_mode: true,
        })
        .await;
    assert!(exp_err.is_err());
    assert_eq!(service.get_active_settings().await.unwrap().telegram_threaded_mode, Some(false));

    // Voice result validation enforces OGG/Opus and non-empty bytes.
    assert!(
        validate_voice_result(aiden_telegram::extension_registry::TelegramVoiceSynthesisResult {
            bytes: Vec::new(),
            name: None,
            mime_type: None,
            caption: None,
        })
        .is_err()
    );
    assert!(
        validate_voice_result(aiden_telegram::extension_registry::TelegramVoiceSynthesisResult {
            bytes: vec![1, 2, 3],
            name: Some("clip.mp3".to_owned()),
            mime_type: Some("audio/mpeg".to_owned()),
            caption: None,
        })
        .is_err()
    );
}
