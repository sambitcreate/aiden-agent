//! Mock Bot API, config, turn and host behind the service-core tests: the fixtures of
//! `telegram-service-core.test.ts`. The core itself, `TelegramBotApi` and the queue are real.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_telegram::bot_api::{
    TelegramApiError, TelegramApiResponse, TelegramBotApi, TelegramCallbackQuery, TelegramChat, TelegramFileDownloader,
    TelegramInlineKeyboardMarkup, TelegramMessage, TelegramRequestOptions, TelegramTransport, TelegramUpdate,
    TelegramUploadFile, TelegramUploadTransport, TelegramUser,
};
use aiden_telegram::bot_reply_outbox::{AdmitError, AdmitResult, TelegramBotMessage};
use aiden_telegram::config::TelegramConfigSnapshot;
use aiden_telegram::controls::{TelegramModelChoice, TelegramWorkspaceChoice};
use aiden_telegram::extension_registry::TelegramVoiceSynthesisResult;
use aiden_telegram::inbound::StoreInboundFileInput;
use aiden_telegram::outbound::TelegramButtonStore;
use aiden_telegram::ownership::OwnershipAcquireResult;
use aiden_telegram::queue::{TelegramAttachment, TelegramBotBindingSnapshot, TelegramSkillInvocation};
use aiden_telegram::service_core::{
    DurableBotSessionState, OutboundAttachmentBytes, TelegramBotBindingLookup, TelegramPromptCommand,
    TelegramRunInputRequest, TelegramRunInputResult, TelegramServiceConfig, TelegramServiceCore,
    TelegramServiceExtensionContext, TelegramServiceHost,
};
use aiden_telegram::session::TelegramCompactionResult;
use aiden_telegram::telegram_turn::{
    BotTurnAuthorityPreflightInput, ChatTurnLease, CreateTelegramChatInput, ResolvedTelegramProvider,
    TelegramBackgroundOwner, TelegramChatRecord, TelegramChatStore, TelegramLlmClient, TelegramLlmStartOptions,
    TelegramLlmStartParams, TelegramOwnerEvent, TelegramStoredProviderRef, TelegramTurnDeps,
    TelegramWorkspaceResolution,
};
use aiden_telegram::types::{
    PatchField, TelegramAppSettings, TelegramRenderingMode, TelegramSettingsPatch, TelegramVoiceMode,
};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub type Fut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type Hook<A, T> = Arc<dyn Fn(A) -> Fut<T> + Send + Sync>;

/// Wrap an async closure as an injectable dependency.
pub fn hook<A, T, F, R>(f: F) -> Hook<A, T>
where
    F: Fn(A) -> R + Send + Sync + 'static,
    R: Future<Output = T> + Send + 'static,
{
    Arc::new(move |input| Box::pin(f(input)))
}

/// A counter or log a hook shares with its test.
pub type Shared<T> = Arc<Mutex<T>>;

pub fn shared<T: Default>() -> Shared<T> {
    Arc::default()
}

pub fn read<T: Clone>(value: &Shared<T>) -> T {
    value.lock().unwrap().clone()
}

/// `n += 1; return n`.
pub fn bump(value: &Shared<usize>) -> usize {
    let mut value = value.lock().unwrap();
    *value += 1;
    *value
}

// ---- Fixtures ----------------------------------------------------------

pub const OWNER: i64 = 42;

pub fn bot_user() -> TelegramUser {
    TelegramUser {
        id: 1,
        is_bot: true,
        first_name: "Aiden".into(),
        last_name: None,
        username: Some("aiden_bot".into()),
        has_topics_enabled: None,
    }
}

pub fn person(id: i64) -> TelegramUser {
    TelegramUser {
        id,
        is_bot: false,
        first_name: "Owner".into(),
        last_name: None,
        username: Some("owner".into()),
        has_topics_enabled: None,
    }
}

pub fn private_chat(id: i64) -> TelegramChat {
    TelegramChat { id, chat_type: "private".into(), title: None, username: None, first_name: None, last_name: None }
}

pub fn message_from(message_id: i64, from: TelegramUser, text: &str) -> TelegramMessage {
    let mut message: TelegramMessage =
        serde_json::from_value(json!({ "message_id": message_id, "chat": private_chat(100), "date": 0 })).unwrap();
    message.from = Some(from);
    message.text = Some(text.to_owned());
    message
}

/// A message of the paired owner in chat 100.
pub fn message(message_id: i64, text: &str) -> TelegramMessage {
    message_from(message_id, person(OWNER), text)
}

pub fn blank_update(update_id: i64) -> TelegramUpdate {
    TelegramUpdate { update_id, message: None, edited_message: None, callback_query: None, message_reaction: None }
}

pub fn update(update_id: i64, message: TelegramMessage) -> TelegramUpdate {
    TelegramUpdate { message: Some(message), ..blank_update(update_id) }
}

/// Update `update_id` carrying the owner's `text` as message `message_id`.
pub fn says(update_id: i64, message_id: i64, text: &str) -> TelegramUpdate {
    update(update_id, message(message_id, text))
}

pub fn edits(update_id: i64, message_id: i64, text: &str) -> TelegramUpdate {
    TelegramUpdate { edited_message: Some(message(message_id, text)), ..blank_update(update_id) }
}

pub fn taps(update_id: i64, id: &str, data: &str, message: TelegramMessage) -> TelegramUpdate {
    TelegramUpdate {
        callback_query: Some(TelegramCallbackQuery {
            id: id.into(),
            from: person(OWNER),
            message: Some(message),
            data: Some(data.into()),
        }),
        ..blank_update(update_id)
    }
}

pub fn in_thread(thread_id: i64, mut message: TelegramMessage) -> TelegramMessage {
    message.message_thread_id = Some(thread_id);
    message
}

pub fn workspace(id: &str, name: &str, folder_path: &str) -> TelegramWorkspaceChoice {
    TelegramWorkspaceChoice { id: id.into(), name: name.into(), folder_path: folder_path.into() }
}

pub fn binding(bot_id: &str, backing_chat_id: &str) -> TelegramBotBindingSnapshot {
    TelegramBotBindingSnapshot {
        bot_id: bot_id.into(),
        profile: "work".into(),
        chat_id: 100,
        thread_id: None,
        owner_user_id: OWNER,
        workspace_id: "work".into(),
        backing_workspace_id: "bot-home-a".into(),
        backing_chat_id: backing_chat_id.into(),
        enabled: None,
    }
}

pub fn durable_binding() -> TelegramBotBindingSnapshot {
    binding("bot-a", "telegram-work-bot-a")
}

/// Every lookup resolves to `binding`.
pub fn bound_to(
    binding: TelegramBotBindingSnapshot,
) -> Option<Hook<TelegramBotBindingLookup, Result<Option<TelegramBotBindingSnapshot>, String>>> {
    Some(hook(move |_| {
        let binding = binding.clone();
        async move { Ok(Some(binding)) }
    }))
}

// ---- Mock Bot API ------------------------------------------------------

/// `Some` answers the request, `None` falls through to the fixture's own answer.
pub type ApiHook = Hook<(Value, TelegramRequestOptions), Option<Result<Value, TelegramApiError>>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub text: String,
    pub parse_mode: Option<String>,
    pub disable_preview: bool,
    pub reply_markup: Option<TelegramInlineKeyboardMarkup>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edited {
    pub message_id: i64,
    pub text: String,
    pub reply_markup: Option<TelegramInlineKeyboardMarkup>,
}

#[derive(Default)]
pub struct ApiMock {
    me: Option<TelegramUser>,
    batches: Mutex<VecDeque<Vec<TelegramUpdate>>>,
    auto_stop: bool,
    delay_after_first_batch: bool,
    service: OnceLock<TelegramServiceCore>,
    /// Every request and its JSON body, in order.
    requests: Mutex<Vec<(String, Value)>>,
    hooks: Mutex<HashMap<String, ApiHook>>,
    pub voices: Mutex<Vec<Vec<u8>>>,
    pub documents: Mutex<Vec<String>>,
}

fn markup(body: &Value) -> Option<TelegramInlineKeyboardMarkup> {
    body.get("reply_markup").map(|value| serde_json::from_value(value.clone()).unwrap())
}

impl ApiMock {
    /// Replace what one method answers.
    pub fn on<F, R>(&self, method: &str, f: F)
    where
        F: Fn((Value, TelegramRequestOptions)) -> R + Send + Sync + 'static,
        R: Future<Output = Option<Result<Value, TelegramApiError>>> + Send + 'static,
    {
        self.hooks.lock().unwrap().insert(method.to_owned(), hook(f));
    }

    /// Answer as the fixture does again.
    pub fn restore(&self, method: &str) {
        self.hooks.lock().unwrap().remove(method);
    }

    /// Fail one method with a transport error.
    pub fn fails(&self, method: &str, message: &'static str) {
        self.on(method, move |_| async move { Some(Err(TelegramApiError::transport(message))) });
    }

    pub fn methods(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().map(|(method, _)| method.clone()).collect()
    }

    pub fn bodies(&self, method: &str) -> Vec<Value> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, body)| body.clone()).collect()
    }

    pub fn count(&self, method: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m == method).count()
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.bodies("sendMessage")
            .iter()
            .map(|body| Sent {
                chat_id: body["chat_id"].as_i64().unwrap(),
                thread_id: body["message_thread_id"].as_i64(),
                text: body["text"].as_str().unwrap().to_owned(),
                parse_mode: body["parse_mode"].as_str().map(str::to_owned),
                disable_preview: body["disable_web_page_preview"].as_bool().unwrap_or(false),
                reply_markup: markup(body),
            })
            .collect()
    }

    pub fn texts(&self) -> Vec<String> {
        self.sent().into_iter().map(|sent| sent.text).collect()
    }

    /// Whether some sent message contains `text`.
    pub fn said(&self, text: &str) -> bool {
        self.texts().iter().any(|sent| sent.contains(text))
    }

    /// The one sent message containing `text`.
    pub fn message_with(&self, text: &str) -> Sent {
        self.sent().into_iter().find(|sent| sent.text.contains(text)).expect("the message was sent")
    }

    pub fn edited(&self) -> Vec<Edited> {
        self.bodies("editMessageText")
            .iter()
            .map(|body| Edited {
                message_id: body["message_id"].as_i64().unwrap(),
                text: body["text"].as_str().unwrap().to_owned(),
                reply_markup: markup(body),
            })
            .collect()
    }

    pub fn callback_answers(&self) -> Vec<(String, Option<String>)> {
        self.bodies("answerCallbackQuery")
            .iter()
            .map(|body| {
                (body["callback_query_id"].as_str().unwrap().to_owned(), body["text"].as_str().map(str::to_owned))
            })
            .collect()
    }

    async fn updates(&self, options: &TelegramRequestOptions) -> Value {
        if self.delay_after_first_batch && self.count("getUpdates") > 1 {
            tokio::task::yield_now().await;
        }
        if let Some(batch) = self.batches.lock().unwrap().pop_front() {
            return json!(batch);
        }
        if self.auto_stop {
            self.service.get().expect("the service is wired").stop();
        } else if let Some(cancel) = &options.cancel {
            // Park the loop without busy-spinning; stopping the service releases it.
            cancel.cancelled().await;
        }
        json!([])
    }

    async fn answer(&self, method: &str, body: &Value, options: &TelegramRequestOptions) -> Value {
        match method {
            "getMe" => json!(self.me.clone().unwrap_or_else(bot_user)),
            "getUpdates" => self.updates(options).await,
            "sendMessage" | "sendRichMessage" => {
                json!({ "message_id": self.count(method), "chat": { "id": body["chat_id"], "type": "private" }, "date": 0 })
            }
            "editMessageText" => {
                json!({ "message_id": body["message_id"], "chat": { "id": body["chat_id"], "type": "private" }, "date": 0 })
            }
            "getFile" => {
                let id = body["file_id"].as_str().unwrap();
                json!({ "file_id": id, "file_unique_id": format!("unique-{id}"), "file_path": id })
            }
            _ => json!(true),
        }
    }
}

fn response(result: Value) -> TelegramApiResponse {
    TelegramApiResponse { ok: true, result: Some(result), description: None, error_code: None, parameters: None }
}

/// The test's handle on the mock and the transports it plugs in.
#[derive(Clone)]
struct Wire(Arc<ApiMock>);

#[async_trait]
impl TelegramTransport for Wire {
    async fn call(
        &self,
        method: &str,
        body: Map<String, Value>,
        options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        let body = Value::Object(body);
        self.0.requests.lock().unwrap().push((method.to_owned(), body.clone()));
        let replaced = self.0.hooks.lock().unwrap().get(method).cloned();
        if let Some(replaced) = replaced
            && let Some(answer) = replaced((body.clone(), options.clone())).await
        {
            return answer.map(response);
        }
        Ok(response(self.0.answer(method, &body, &options).await))
    }
}

#[async_trait]
impl TelegramFileDownloader for Wire {
    async fn download(&self, file_path: &str, _options: TelegramRequestOptions) -> Result<Vec<u8>, TelegramApiError> {
        Ok(vec![1, 2, 3, file_path.bytes().last().unwrap_or(0)])
    }
}

#[async_trait]
impl TelegramUploadTransport for Wire {
    async fn upload(
        &self,
        method: &str,
        fields: BTreeMap<String, String>,
        file: TelegramUploadFile,
        _options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        if method == "sendVoice" {
            self.0.voices.lock().unwrap().push(file.bytes);
        } else {
            self.0.documents.lock().unwrap().push(file.name);
        }
        let chat_id: i64 = fields["chat_id"].parse().unwrap();
        Ok(response(json!({ "message_id": 1, "chat": { "id": chat_id, "type": "private" }, "date": 0 })))
    }
}

// ---- Mock config -------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ConfigState {
    pub enabled: bool,
    pub has_token: bool,
    pub settings: TelegramAppSettings,
}

#[derive(Default)]
pub struct ConfigMock {
    state: Mutex<ConfigState>,
    pub set_settings_calls: Mutex<Vec<TelegramSettingsPatch>>,
    pub clear_offset_calls: AtomicUsize,
    /// Offsets handed to `persist_offset`, including the refused ones.
    pub offsets: Mutex<Vec<i64>>,
    pub on_persist: Mutex<Option<Hook<i64, Result<(), String>>>>,
    pub fail_settings: Mutex<Option<String>>,
    /// Runs before every settings read; an error fails that read.
    pub on_get_settings: Mutex<Option<Hook<(), Result<(), String>>>>,
}

impl ConfigMock {
    pub fn state(&self) -> ConfigState {
        self.state.lock().unwrap().clone()
    }

    pub fn patches(&self) -> Vec<TelegramSettingsPatch> {
        self.set_settings_calls.lock().unwrap().clone()
    }

    pub fn persist_calls(&self) -> usize {
        self.offsets.lock().unwrap().len()
    }
}

fn apply<T: Clone>(target: &mut Option<T>, patch: &PatchField<T>) {
    if let PatchField::Set(value) = patch {
        target.clone_from(value);
    }
}

#[async_trait]
impl TelegramServiceConfig for ConfigMock {
    async fn snapshot(&self) -> Result<TelegramConfigSnapshot, String> {
        let state = self.state();
        Ok(TelegramConfigSnapshot {
            enabled: state.enabled,
            has_token: state.has_token,
            allowed_user_id: state.settings.telegram_allowed_user_id,
            last_update_id: None,
        })
    }

    async fn get_offset(&self) -> Result<Option<i64>, String> {
        Ok(None)
    }

    async fn persist_offset(&self, update_id: i64) -> Result<(), String> {
        self.offsets.lock().unwrap().push(update_id);
        let replaced = self.on_persist.lock().unwrap().clone();
        match replaced {
            Some(replaced) => replaced(update_id).await,
            None => Ok(()),
        }
    }

    async fn clear_offset(&self) -> Result<(), String> {
        self.clear_offset_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn get_settings(&self) -> Result<TelegramAppSettings, String> {
        let hooked = self.on_get_settings.lock().unwrap().clone();
        if let Some(hooked) = hooked {
            hooked(()).await?;
        }
        Ok(self.state().settings)
    }

    async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String> {
        if let Some(cause) = self.fail_settings.lock().unwrap().clone() {
            return Err(cause);
        }
        let mut state = self.state.lock().unwrap();
        if let Some(enabled) = patch.telegram_enabled {
            state.enabled = enabled;
        }
        let settings = &mut state.settings;
        apply(&mut settings.telegram_allowed_user_id, &patch.telegram_allowed_user_id);
        apply(&mut settings.telegram_provider_id, &patch.telegram_provider_id);
        apply(&mut settings.telegram_model, &patch.telegram_model);
        apply(&mut settings.telegram_thinking_level, &patch.telegram_thinking_level);
        apply(&mut settings.telegram_workspace_id, &patch.telegram_workspace_id);
        apply(&mut settings.last_provider_id, &patch.last_provider_id);
        apply(&mut settings.last_model, &patch.last_model);
        settings.telegram_enabled = patch.telegram_enabled.or(settings.telegram_enabled);
        settings.telegram_draft_previews = patch.telegram_draft_previews.or(settings.telegram_draft_previews);
        settings.telegram_activity = patch.telegram_activity.or(settings.telegram_activity);
        settings.telegram_rendering = patch.telegram_rendering.or(settings.telegram_rendering);
        settings.telegram_voice_mode = patch.telegram_voice_mode.or(settings.telegram_voice_mode);
        self.set_settings_calls.lock().unwrap().push(patch);
        Ok(state.settings.clone())
    }
}

// ---- Mock turn ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedChat {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
}

#[derive(Default)]
pub struct TurnMock {
    reply: String,
    draft: Option<String>,
    /// Keep turns running until [`TurnMock::complete_pending_turn`].
    pending: bool,
    busy: bool,
    fail_message: Option<String>,
    workspace_resolver: Option<Hook<Option<String>, Result<TelegramWorkspaceResolution, String>>>,
    workspace: Option<TelegramWorkspaceResolution>,
    workspace_ids: Vec<String>,
    existing_chats: Mutex<Vec<CreatedChat>>,
    complete: Notify,
    /// Replaces `llmClient.start`.
    pub on_start: Mutex<Option<Hook<(String, TelegramBackgroundOwner), Result<bool, String>>>>,
    pub created_chats: Mutex<Vec<CreatedChat>>,
    pub started: Mutex<Vec<TelegramLlmStartParams>>,
    pub streams: Mutex<Vec<(String, String)>>,
    pub appended: AtomicUsize,
    pub released: Arc<AtomicUsize>,
    pub settled: Arc<AtomicUsize>,
}

impl TurnMock {
    pub fn starts(&self) -> usize {
        self.started.lock().unwrap().len()
    }

    pub fn started(&self) -> Vec<TelegramLlmStartParams> {
        self.started.lock().unwrap().clone()
    }

    pub fn prompts(&self) -> Vec<String> {
        self.started().into_iter().map(|params| params.user_content).collect()
    }

    pub fn created(&self) -> Vec<CreatedChat> {
        self.created_chats.lock().unwrap().clone()
    }

    /// End the turn that is running now.
    pub fn complete_pending_turn(&self) {
        self.complete.notify_waiters();
    }
}

struct Lease {
    released: Arc<AtomicUsize>,
    settled: Arc<AtomicUsize>,
}

impl ChatTurnLease for Lease {
    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
    fn settle_async_work(&self) {
        self.settled.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl TelegramLlmClient for TurnMock {
    fn begin_chat_turn(&self, _chat_id: &str, _turn_id: &str, _owner_id: &str) -> Option<Box<dyn ChatTurnLease>> {
        if self.busy {
            return None;
        }
        Some(Box::new(Lease { released: Arc::clone(&self.released), settled: Arc::clone(&self.settled) }))
    }

    async fn start(
        &self,
        stream_id: &str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        _options: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        let completed = self.complete.notified();
        self.started.lock().unwrap().push(params);
        self.streams.lock().unwrap().push((stream_id.to_owned(), owner.document_id().to_owned()));
        let replaced = self.on_start.lock().unwrap().clone();
        if let Some(replaced) = replaced {
            return replaced((stream_id.to_owned(), owner)).await;
        }
        if self.pending {
            completed.await;
        }
        let stream_id = stream_id.to_owned();
        if let Some(message) = self.fail_message.clone() {
            owner.send(TelegramOwnerEvent::Error { stream_id, message, content: None })?;
            return Ok(true);
        }
        if let Some(draft) = self.draft.clone() {
            owner.send(TelegramOwnerEvent::Delta(draft))?;
        }
        owner.send(TelegramOwnerEvent::Done { stream_id, content: self.reply.clone() })?;
        Ok(true)
    }

    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }

    async fn wait_for_chat_idle(&self, _chat_id: &str) -> bool {
        true
    }
}

fn chat_record(chat: CreatedChat) -> TelegramChatRecord {
    TelegramChatRecord {
        id: chat.id,
        workspace_id: chat.workspace_id,
        bot_id: chat.bot_id,
        provider_id: Some("openai".into()),
        model: Some("gpt-4".into()),
        title: "Telegram bot".into(),
        updated_at: 0,
    }
}

#[async_trait]
impl TelegramChatStore for TurnMock {
    async fn create(&self, input: CreateTelegramChatInput) -> Result<TelegramChatRecord, String> {
        let chat = CreatedChat { id: input.id, workspace_id: input.workspace_id, bot_id: input.bot_id };
        self.created_chats.lock().unwrap().push(chat.clone());
        Ok(chat_record(chat))
    }

    async fn get(&self, id: &str) -> Result<Option<TelegramChatRecord>, String> {
        Ok(self.existing_chats.lock().unwrap().iter().find(|chat| chat.id == id).cloned().map(chat_record))
    }

    async fn append_message(
        &self,
        id: &str,
        _role: &str,
        _content: &str,
        _attachments: &[TelegramAttachment],
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<TelegramChatRecord, String> {
        self.appended.fetch_add(1, Ordering::SeqCst);
        Ok(chat_record(CreatedChat { id: id.into(), workspace_id: None, bot_id: None }))
    }
}

#[async_trait]
impl TelegramTurnDeps for TurnMock {
    fn llm_client(&self) -> &dyn TelegramLlmClient {
        self
    }
    fn chat_store(&self) -> &dyn TelegramChatStore {
        self
    }
    async fn resolve_provider(
        &self,
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<Option<ResolvedTelegramProvider>, String> {
        Ok(Some(ResolvedTelegramProvider {
            provider_id: "openai".into(),
            model: "gpt-4".into(),
            provider: TelegramStoredProviderRef {
                id: "openai".into(),
                kind: "openai".into(),
                label: "OpenAI".into(),
                base_url: Some("https://api.openai.com/v1".into()),
                needs_key: true,
                deployment: None,
                is_builtin: None,
            },
        }))
    }
    fn broadcast_metadata(&self, _chat: &TelegramChatRecord) {}
    async fn resolve_workspace(&self, workspace_id: Option<&str>) -> Result<TelegramWorkspaceResolution, String> {
        if let Some(resolver) = &self.workspace_resolver {
            return resolver(workspace_id.map(str::to_owned)).await;
        }
        Ok(match workspace_id {
            Some(id) if self.workspace_ids.iter().any(|known| known == id) => {
                TelegramWorkspaceResolution::Project { workspace_id: id.to_owned() }
            }
            Some(_) => TelegramWorkspaceResolution::Stale,
            None => self.workspace.clone().unwrap_or(TelegramWorkspaceResolution::Assistant),
        })
    }
    async fn preflight_bot_turn_authority(&self, _input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        Ok(())
    }
}

// ---- Manual album timers -----------------------------------------------

/// Album timers that fire only when the test says so; a cancelled one is forgotten.
#[derive(Default)]
pub struct ManualTimers {
    waiting: Mutex<Vec<(usize, Arc<Notify>)>>,
    next_id: AtomicUsize,
}

struct WaitingTimer<'a>(&'a ManualTimers, usize);

impl Drop for WaitingTimer<'_> {
    fn drop(&mut self) {
        self.0.waiting.lock().unwrap().retain(|(id, _)| *id != self.1);
    }
}

impl ManualTimers {
    async fn wait(&self) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let fire = Arc::new(Notify::new());
        self.waiting.lock().unwrap().push((id, Arc::clone(&fire)));
        let _forget = WaitingTimer(self, id);
        fire.notified().await;
    }

    pub fn waiting(&self) -> usize {
        self.waiting.lock().unwrap().len()
    }

    pub fn fire_all(&self) {
        for (_, fire) in self.waiting.lock().unwrap().iter() {
            fire.notify_one();
        }
    }
}

// ---- Host --------------------------------------------------------------

pub type SessionStop = Hook<(String, String), Result<DurableBotSessionState, String>>;

/// Everything a test may configure; the defaults are the ones of the TypeScript harness.
pub struct Options {
    pub enabled: bool,
    pub has_token: bool,
    pub allowed_user_id: Option<i64>,
    pub me: Option<TelegramUser>,
    pub batches: Vec<Vec<TelegramUpdate>>,
    pub auto_stop: bool,
    pub delay_after_first_batch: bool,
    pub draft: Option<String>,
    pub reply: String,
    pub pending_turn: bool,
    pub busy_turn: bool,
    pub fail_message: Option<String>,
    pub workspace: Option<TelegramWorkspaceResolution>,
    pub workspace_resolver: Option<Hook<Option<String>, Result<TelegramWorkspaceResolution, String>>>,
    pub workspaces: Vec<TelegramWorkspaceChoice>,
    pub existing_chats: Vec<CreatedChat>,
    pub settings: TelegramAppSettings,
    pub profile: String,
    pub button_store: Option<Arc<TelegramButtonStore>>,
    pub timers: Option<Arc<ManualTimers>>,
    pub debounce_ms: u64,
    pub sleep: Option<Hook<(u64, CancellationToken), ()>>,
    pub resolve_bot_binding: Option<Hook<TelegramBotBindingLookup, Result<Option<TelegramBotBindingSnapshot>, String>>>,
    pub validate_bot_binding: Option<Hook<TelegramBotBindingSnapshot, Result<(), String>>>,
    pub unhealthy_store: Option<String>,
    pub list_models: Option<Hook<(), Result<Vec<TelegramModelChoice>, String>>>,
    pub apply_model_selection: Option<Hook<TelegramModelChoice, Result<(), String>>>,
    pub list_prompt_commands: Option<Hook<Option<String>, Result<Vec<TelegramPromptCommand>, String>>>,
    pub validate_skill: Option<Hook<TelegramSkillInvocation, Result<(), String>>>,
    pub compact_chat: Option<Hook<String, Result<TelegramCompactionResult, String>>>,
    pub abort_chat: Option<Hook<String, Result<(), String>>>,
    pub ownership: OwnershipAcquireResult,
    pub admit_run_input: Option<Hook<TelegramRunInputRequest, Result<TelegramRunInputResult, String>>>,
    pub resolve_thread_workspace: Option<Hook<i64, Result<Option<String>, String>>>,
    pub clear_thread_targets: Option<Hook<(), Result<(), String>>>,
    pub handle_extension_update: Option<Hook<(TelegramUpdate, TelegramServiceExtensionContext), Result<bool, String>>>,
    pub synthesize_voice: Option<Hook<String, Result<Option<TelegramVoiceSynthesisResult>, String>>>,
    pub store_inbound_file:
        Option<Hook<(StoreInboundFileInput, Option<String>, Option<String>), Result<String, String>>>,
    pub read_outbound: Option<Hook<(Option<String>, String), Result<OutboundAttachmentBytes, String>>>,
    pub bot_ingress: Option<Hook<TelegramBotMessage, Result<AdmitResult, AdmitError>>>,
    pub bot_state: Option<Hook<String, Result<DurableBotSessionState, String>>>,
    pub bot_stop: Option<SessionStop>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: true,
            has_token: true,
            allowed_user_id: Some(OWNER),
            me: None,
            batches: Vec::new(),
            auto_stop: true,
            delay_after_first_batch: false,
            draft: None,
            reply: "Mock reply".into(),
            pending_turn: false,
            busy_turn: false,
            fail_message: None,
            workspace: None,
            workspace_resolver: None,
            workspaces: Vec::new(),
            existing_chats: Vec::new(),
            settings: TelegramAppSettings {
                last_provider_id: Some("openai".into()),
                last_model: Some("gpt-4".into()),
                // Preserve the legacy delivery assertions in this compatibility fixture.
                telegram_rendering: Some(TelegramRenderingMode::Html),
                ..TelegramAppSettings::default()
            },
            profile: "default".into(),
            button_store: None,
            timers: None,
            debounce_ms: 1_200,
            sleep: None,
            resolve_bot_binding: None,
            validate_bot_binding: None,
            unhealthy_store: None,
            list_models: None,
            apply_model_selection: None,
            list_prompt_commands: None,
            validate_skill: None,
            compact_chat: None,
            abort_chat: None,
            ownership: OwnershipAcquireResult { acquired: true, recovered: false, owner_pid: None },
            admit_run_input: None,
            resolve_thread_workspace: None,
            clear_thread_targets: None,
            handle_extension_update: None,
            synthesize_voice: None,
            store_inbound_file: None,
            read_outbound: None,
            bot_ingress: None,
            bot_state: None,
            bot_stop: None,
        }
    }
}

impl Options {
    pub fn rich_voice(mut self, mode: TelegramVoiceMode) -> Self {
        self.settings.telegram_rendering = Some(TelegramRenderingMode::Rich);
        self.settings.telegram_voice_mode = Some(mode);
        self
    }

    /// Profile `work`, whose chat 100 belongs to durable Bot `bot-a`.
    pub fn bound() -> Self {
        Self {
            profile: "work".into(),
            resolve_bot_binding: bound_to(durable_binding()),
            existing_chats: vec![CreatedChat {
                id: "telegram-work-bot-a".into(),
                workspace_id: Some("bot-home-a".into()),
                bot_id: Some("bot-a".into()),
            }],
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub struct Logs {
    pub info: Mutex<Vec<String>>,
    pub warn: Mutex<Vec<String>>,
    pub errors: Mutex<Vec<(String, Option<String>)>>,
}

impl Logs {
    pub fn warned(&self, text: &str) -> bool {
        self.warn.lock().unwrap().iter().any(|line| line.contains(text))
    }
    pub fn errors(&self) -> Vec<(String, Option<String>)> {
        self.errors.lock().unwrap().clone()
    }
}

struct Host {
    options: Options,
    api: TelegramBotApi,
    config: Arc<ConfigMock>,
    turn: Arc<TurnMock>,
    logs: Arc<Logs>,
    sleeps: Arc<Mutex<Vec<u64>>>,
    released: Arc<AtomicUsize>,
    owned: AtomicBool,
}

#[async_trait]
impl TelegramServiceHost for Host {
    fn api(&self) -> &TelegramBotApi {
        &self.api
    }
    fn config(&self) -> &dyn TelegramServiceConfig {
        self.config.as_ref()
    }
    fn turn_deps(&self) -> &dyn TelegramTurnDeps {
        self.turn.as_ref()
    }
    fn now(&self) -> i64 {
        0
    }
    fn profile(&self) -> &str {
        &self.options.profile
    }
    fn button_store(&self) -> Option<Arc<TelegramButtonStore>> {
        self.options.button_store.clone()
    }
    async fn sleep(&self, ms: u64, cancel: CancellationToken) {
        self.sleeps.lock().unwrap().push(ms);
        match &self.options.sleep {
            Some(sleep) => sleep((ms, cancel)).await,
            None => tokio::task::yield_now().await,
        }
    }
    fn media_group_debounce_ms(&self) -> u64 {
        self.options.debounce_ms
    }
    async fn debounce(&self, ms: u64) {
        match &self.options.timers {
            Some(timers) => timers.wait().await,
            None => tokio::time::sleep(Duration::from_millis(ms)).await,
        }
    }
    fn warn(&self, message: &str) {
        self.logs.warn.lock().unwrap().push(message.to_owned());
    }
    fn error(&self, message: &str, cause: Option<&str>) {
        self.logs.errors.lock().unwrap().push((message.to_owned(), cause.map(str::to_owned)));
    }
    fn info(&self, message: &str) {
        self.logs.info.lock().unwrap().push(message.to_owned());
    }
    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceChoice>, String> {
        Ok(self.options.workspaces.clone())
    }
    async fn list_models(&self) -> Result<Vec<TelegramModelChoice>, String> {
        match &self.options.list_models {
            Some(list) => list(()).await,
            None => Ok(Vec::new()),
        }
    }
    async fn assert_bot_binding_store_healthy(&self) -> Result<(), String> {
        self.options.unhealthy_store.clone().map_or(Ok(()), Err)
    }
    async fn resolve_bot_binding(
        &self,
        lookup: TelegramBotBindingLookup,
    ) -> Result<Option<TelegramBotBindingSnapshot>, String> {
        match &self.options.resolve_bot_binding {
            Some(resolve) => resolve(lookup).await,
            None => Ok(None),
        }
    }
    async fn validate_bot_binding(&self, binding: &TelegramBotBindingSnapshot) -> Result<(), String> {
        match &self.options.validate_bot_binding {
            Some(validate) => validate(binding.clone()).await,
            None => Ok(()),
        }
    }
    fn has_bot_ingress(&self) -> bool {
        self.options.bot_ingress.is_some()
    }
    async fn admit_bot_message(&self, message: TelegramBotMessage) -> Result<AdmitResult, AdmitError> {
        self.options.bot_ingress.as_ref().unwrap()(message).await
    }
    fn has_bot_session(&self) -> bool {
        self.options.bot_state.is_some()
    }
    async fn bot_session_state(&self, bot_id: &str) -> Result<DurableBotSessionState, String> {
        self.options.bot_state.as_ref().unwrap()(bot_id.to_owned()).await
    }
    async fn bot_session_stop(&self, bot_id: &str, expected: &str) -> Result<DurableBotSessionState, String> {
        self.options.bot_stop.as_ref().unwrap()((bot_id.to_owned(), expected.to_owned())).await
    }
    fn can_abort_chat(&self) -> bool {
        self.options.abort_chat.is_some()
    }
    async fn abort_chat(&self, chat_id: &str) -> Result<(), String> {
        self.options.abort_chat.as_ref().unwrap()(chat_id.to_owned()).await
    }
    fn can_admit_run_input(&self) -> bool {
        self.options.admit_run_input.is_some()
    }
    async fn admit_run_input(&self, request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        self.options.admit_run_input.as_ref().unwrap()(request).await
    }
    async fn compact_chat(&self, chat_id: &str) -> Option<Result<TelegramCompactionResult, String>> {
        Some(self.options.compact_chat.as_ref()?(chat_id.to_owned()).await)
    }
    async fn store_inbound_file(
        &self,
        input: StoreInboundFileInput,
        workspace_id: Option<&str>,
        bot_id: Option<&str>,
    ) -> Option<Result<String, String>> {
        let store = self.options.store_inbound_file.as_ref()?;
        Some(store((input, workspace_id.map(str::to_owned), bot_id.map(str::to_owned))).await)
    }
    async fn read_outbound_attachment(
        &self,
        workspace_id: Option<&str>,
        path: &str,
    ) -> Option<Result<OutboundAttachmentBytes, String>> {
        let read = self.options.read_outbound.as_ref()?;
        Some(read((workspace_id.map(str::to_owned), path.to_owned())).await)
    }
    async fn synthesize_voice(
        &self,
        text: &str,
        _lang: Option<&str>,
        _rate: Option<&str>,
        _context: &TelegramServiceExtensionContext,
    ) -> Option<Result<Option<TelegramVoiceSynthesisResult>, String>> {
        Some(self.options.synthesize_voice.as_ref()?(text.to_owned()).await)
    }
    async fn list_prompt_commands(&self, workspace_id: Option<&str>) -> Result<Vec<TelegramPromptCommand>, String> {
        match &self.options.list_prompt_commands {
            Some(list) => list(workspace_id.map(str::to_owned)).await,
            None => Ok(Vec::new()),
        }
    }
    async fn validate_skill_invocation(&self, selection: &TelegramSkillInvocation) -> Option<Result<(), String>> {
        Some(self.options.validate_skill.as_ref()?(selection.clone()).await)
    }
    async fn apply_model_selection(&self, choice: &TelegramModelChoice) -> Option<Result<(), String>> {
        Some(self.options.apply_model_selection.as_ref()?(choice.clone()).await)
    }
    async fn handle_extension_update(
        &self,
        update: &TelegramUpdate,
        context: &TelegramServiceExtensionContext,
    ) -> Result<bool, String> {
        match &self.options.handle_extension_update {
            Some(handle) => handle((update.clone(), context.clone())).await,
            None => Ok(false),
        }
    }
    async fn resolve_thread_workspace(&self, thread_id: i64) -> Result<Option<String>, String> {
        match &self.options.resolve_thread_workspace {
            Some(resolve) => resolve(thread_id).await,
            None => Ok(None),
        }
    }
    async fn clear_thread_targets(&self) -> Result<(), String> {
        match &self.options.clear_thread_targets {
            Some(clear) => clear(()).await,
            None => Ok(()),
        }
    }
    fn acquire_ownership(&self) -> Result<OwnershipAcquireResult, String> {
        self.owned.store(self.options.ownership.acquired, Ordering::SeqCst);
        Ok(self.options.ownership.clone())
    }
    fn release_ownership(&self) {
        if self.owned.swap(false, Ordering::SeqCst) {
            self.released.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// One wired core with handles on every mock.
pub struct Harness {
    pub service: TelegramServiceCore,
    pub api: Arc<ApiMock>,
    pub config: Arc<ConfigMock>,
    pub turn: Arc<TurnMock>,
    pub logs: Arc<Logs>,
    sleeps: Arc<Mutex<Vec<u64>>>,
    /// Ownership leases given back.
    pub released: Arc<AtomicUsize>,
}

impl Harness {
    /// Every `sleep`, except the typing indicator's.
    pub fn pauses(&self) -> Vec<u64> {
        self.sleeps.lock().unwrap().iter().copied().filter(|ms| *ms != 2_500).collect()
    }

    /// What the paired chat was told.
    pub fn told(&self) -> Vec<String> {
        self.api.sent().into_iter().filter(|sent| sent.chat_id == 100).map(|sent| sent.text).collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.service.stop();
    }
}

pub fn harness(mut options: Options) -> Harness {
    options.settings.telegram_allowed_user_id = options.allowed_user_id;
    options.settings.telegram_enabled = Some(options.enabled);
    let api = Arc::new(ApiMock {
        me: options.me.take(),
        batches: Mutex::new(std::mem::take(&mut options.batches).into()),
        auto_stop: options.auto_stop,
        delay_after_first_batch: options.delay_after_first_batch,
        ..ApiMock::default()
    });
    let config = Arc::new(ConfigMock {
        state: Mutex::new(ConfigState {
            enabled: options.enabled,
            has_token: options.has_token,
            settings: options.settings.clone(),
        }),
        ..ConfigMock::default()
    });
    let turn = Arc::new(TurnMock {
        reply: options.reply.clone(),
        draft: options.draft.take(),
        pending: options.pending_turn,
        busy: options.busy_turn,
        fail_message: options.fail_message.take(),
        workspace_resolver: options.workspace_resolver.take(),
        workspace: options.workspace.take(),
        workspace_ids: options.workspaces.iter().map(|workspace| workspace.id.clone()).collect(),
        existing_chats: Mutex::new(std::mem::take(&mut options.existing_chats)),
        ..TurnMock::default()
    });
    let wire = Arc::new(Wire(Arc::clone(&api)));
    let logs = Arc::new(Logs::default());
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let released = Arc::new(AtomicUsize::new(0));
    let service = TelegramServiceCore::new(Arc::new(Host {
        options,
        api: TelegramBotApi::new(wire.clone(), Some(wire.clone()), Some(wire)),
        config: Arc::clone(&config),
        turn: Arc::clone(&turn),
        logs: Arc::clone(&logs),
        sleeps: Arc::clone(&sleeps),
        released: Arc::clone(&released),
        owned: AtomicBool::new(false),
    }));
    assert!(api.service.set(service.clone()).is_ok(), "the service is wired once");
    Harness { service, api, config, turn, logs, sleeps, released }
}

/// Let every task that can run do so.
pub async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// Run the other tasks until `predicate` holds.
#[track_caller]
pub fn wait_for(predicate: impl Fn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !predicate() {
            assert!(tokio::time::Instant::now() < deadline, "wait_for timed out at {caller}");
            tokio::task::yield_now().await;
        }
    }
}
