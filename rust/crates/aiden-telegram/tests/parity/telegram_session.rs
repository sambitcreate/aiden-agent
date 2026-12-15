//! port-of: main/services/telegram/telegram-session.test.ts

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_telegram::service_core::{TelegramRunInputRequest, TelegramRunInputResult};
use aiden_telegram::session::{
    CompactChatFailureReason, CompactChatResult, ContextLifecyclePort, TelegramCompactionResult,
    telegram_compaction_result,
};
use aiden_telegram::telegram_service::{
    TelegramConfigStorePatch, TelegramService, TelegramServiceProvider, TelegramServiceRuntimeDeps,
    TelegramServiceSettings,
};
use aiden_telegram::telegram_turn::{
    ChatTurnLease, CreateTelegramChatInput, TelegramBackgroundOwner, TelegramChatRecord, TelegramChatStore,
    TelegramLlmClient, TelegramLlmStartOptions, TelegramLlmStartParams, TelegramOwnerEvent,
};
use aiden_telegram::types::{PatchField, TelegramSettingsPatch, TelegramWorkspaceRef};
use async_trait::async_trait;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct RecordingLifecycle {
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl ContextLifecyclePort for RecordingLifecycle {
    async fn compact_chat(&self, chat_id: &str, profile: &str) -> CompactChatResult {
        self.calls.lock().unwrap().push(format!("compact:{profile}:{chat_id}"));
        CompactChatResult::Compacted { tokens_before: 100, estimated_tokens_after: 20 }
    }

    async fn cancel_chat(&self, chat_id: &str, profile: &str) {
        self.calls.lock().unwrap().push(format!("cancel:{profile}:{chat_id}"));
    }
}

struct NoopLease;
impl ChatTurnLease for NoopLease {
    fn release(&self) {}
    fn settle_async_work(&self) {}
}

struct HoldingLlmClient {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl TelegramLlmClient for HoldingLlmClient {
    fn begin_chat_turn(&self, _chat_id: &str, _turn_id: &str, _owner_id: &str) -> Option<Box<dyn ChatTurnLease>> {
        Some(Box::new(NoopLease))
    }

    async fn start(
        &self,
        stream_id: &str,
        _params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        _options: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        self.started.notify_one();
        let release = Arc::clone(&self.release);
        let sid = stream_id.to_owned();
        tokio::spawn(async move {
            release.notified().await;
            let _ = owner.send(TelegramOwnerEvent::Done { stream_id: sid, content: "done".to_owned() });
        });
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
struct MemoryChatStore {
    chats: Mutex<HashMap<String, TelegramChatRecord>>,
}

#[async_trait]
impl TelegramChatStore for MemoryChatStore {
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

struct SessionRuntimeDeps {
    user_data: PathBuf,
    api_base_url: String,
    settings: Mutex<TelegramServiceSettings>,
    secrets: Mutex<HashMap<String, String>>,
    llm: HoldingLlmClient,
    chats: MemoryChatStore,
    lifecycle: Arc<RecordingLifecycle>,
    release: Arc<Notify>,
}

fn apply_patch_field<T>(target: &mut Option<T>, field: PatchField<T>) {
    if let PatchField::Set(v) = field {
        *target = v;
    }
}

#[async_trait]
impl TelegramServiceRuntimeDeps for SessionRuntimeDeps {
    fn user_data_dir(&self) -> PathBuf {
        self.user_data.clone()
    }

    fn api_base_url(&self) -> Option<String> {
        Some(self.api_base_url.clone())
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
        Ok(Vec::new())
    }

    async fn get_workspace(&self, _workspace_id: &str) -> Result<Option<TelegramWorkspaceRef>, String> {
        Ok(None)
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
        Ok(vec![TelegramServiceProvider {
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
        }])
    }

    async fn get_provider(&self, provider_id: &str) -> Result<Option<TelegramServiceProvider>, String> {
        Ok(self.list_providers().await?.into_iter().find(|p| p.id == provider_id))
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
        self.release.notify_waiters();
        Ok(true)
    }

    async fn admit_run_input(&self, _request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        Ok(TelegramRunInputResult::default())
    }
}

async fn start_loopback_bot_api(
    token: &str,
    updates: Arc<Mutex<VecDeque<Value>>>,
    cancel: CancellationToken,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let prefix = format!("/bot{token}/");
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break };
                    let updates = Arc::clone(&updates);
                    let prefix = prefix.clone();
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
                        let method = path.strip_prefix(&prefix).unwrap_or(path);
                        let response_json = match method {
                            "getMe" => json!({
                                "ok": true,
                                "result": {
                                    "id": 999,
                                    "is_bot": true,
                                    "first_name": "Aiden",
                                    "username": "aiden_session_bot"
                                }
                            }),
                            "getUpdates" => {
                                let next = updates.lock().unwrap().pop_front();
                                if let Some(batch) = next {
                                    json!({ "ok": true, "result": batch })
                                } else {
                                    tokio::time::sleep(Duration::from_millis(20)).await;
                                    json!({ "ok": true, "result": [] })
                                }
                            }
                            "sendMessage" | "sendRichMessage" => json!({
                                "ok": true,
                                "result": {
                                    "message_id": 101,
                                    "date": 1_700_000_000,
                                    "chat": { "id": 42, "type": "private" },
                                    "text": "ok"
                                }
                            }),
                            _ => json!({ "ok": true, "result": true }),
                        };
                        let body = serde_json::to_vec(&response_json).unwrap();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.write_all(&body).await;
                    });
                }
            }
        }
    });
    format!("http://{addr}")
}

/// ts: Telegram compaction presents every closed lifecycle result without owning policy
#[test]
fn presents_every_closed_lifecycle_result_without_owning_policy() {
    let reasons = [
        CompactChatFailureReason::AlreadyCompact,
        CompactChatFailureReason::Busy,
        CompactChatFailureReason::Archived,
        CompactChatFailureReason::NotCanonical,
        CompactChatFailureReason::ProviderUnavailable,
        CompactChatFailureReason::ContextMetadataInvalid,
        CompactChatFailureReason::Cancelled,
        CompactChatFailureReason::CompactionFailed,
    ];

    for reason in reasons {
        let result = telegram_compaction_result(CompactChatResult::Failed { reason });
        assert!(!result.compacted);
        assert!(result.error.as_deref().is_some_and(|msg| !msg.is_empty()));
    }

    assert_eq!(
        telegram_compaction_result(CompactChatResult::Compacted { tokens_before: 100, estimated_tokens_after: 20 }),
        TelegramCompactionResult {
            compacted: true,
            error: None,
            tokens_before: Some(100),
            estimated_tokens_after: Some(20),
        }
    );
}

/// ts: Telegram manual compaction uses the production shared-lifecycle adapter
#[tokio::test]
async fn manual_compaction_uses_production_shared_lifecycle_adapter() {
    let dir = TempDir::new().unwrap();
    let token = "123456:SESSION_LIFECYCLE_TOKEN";
    let updates = Arc::new(Mutex::new(VecDeque::new()));
    let cancel = CancellationToken::new();
    let base_url = start_loopback_bot_api(token, Arc::clone(&updates), cancel.clone()).await;

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let recorder = Arc::new(RecordingLifecycle { calls: Mutex::new(Vec::new()) });
    let deps = Arc::new(SessionRuntimeDeps {
        user_data: dir.path().to_path_buf(),
        api_base_url: base_url,
        settings: Mutex::new(TelegramServiceSettings::default()),
        secrets: Mutex::new(HashMap::new()),
        llm: HoldingLlmClient { started: Arc::clone(&started), release: Arc::clone(&release) },
        chats: MemoryChatStore::default(),
        lifecycle: Arc::clone(&recorder),
        release: Arc::clone(&release),
    });

    let service = TelegramService::new(deps);
    service.create_profile("work").await.unwrap();
    service.set_key(token).await.unwrap();
    service.set_provider(Some("openai"), Some("gpt-5")).await.unwrap();
    service
        .set_active_settings(TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(42),
            ..Default::default()
        })
        .await
        .unwrap();

    // 1. Trigger manual compaction confirmation via the real TelegramService polling loop.
    updates.lock().unwrap().push_back(json!([
        {
            "update_id": 1,
            "callback_query": {
                "id": "cbq-compact-1",
                "from": { "id": 42, "is_bot": false, "first_name": "Alice" },
                "message": {
                    "message_id": 10,
                    "date": 1_700_000_000,
                    "chat": { "id": 42, "type": "private" }
                },
                "data": "compact:yes"
            }
        }
    ]));

    service.set_enabled(true).await.unwrap();

    for _ in 0..80 {
        if recorder.calls.lock().unwrap().iter().any(|c| c.starts_with("compact:work:")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 2. Start a real turn and stop_and_settle() to verify TelegramService routes abort through lifecycle.cancelChat(chatId).
    updates.lock().unwrap().push_back(json!([
        {
            "update_id": 2,
            "message": {
                "message_id": 11,
                "date": 1_700_000_001,
                "chat": { "id": 42, "type": "private" },
                "from": { "id": 42, "is_bot": false, "first_name": "Alice" },
                "text": "hold this turn"
            }
        }
    ]));
    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.unwrap();
    service.stop_and_settle().await;
    cancel.cancel();

    let calls = recorder.calls.lock().unwrap().clone();
    assert!(
        calls.iter().any(|c| c == "compact:work:telegram-work-42"),
        "expected TelegramService to route /compact through createTelegramLifecycleAdapter(contextLifecycleService, profile), got {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "cancel:work:telegram-work-42"),
        "expected TelegramService abortChat to call lifecycle.cancelChat(chatId), got {calls:?}"
    );
}
