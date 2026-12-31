//! Generated chat titles: `main/services/chat-title-request.ts` (the one model request behind a
//! title) and `main/services/chat-title-core.ts` (background first-turn titles and explicit Apple
//! Foundation Models renames).
//!
//! The service reads chats with image references only and hydrates at most one image, and only
//! when a vision chat model generates the title. The Apple Foundation Models connection is a port:
//! hosts without one pass [`UnavailableFoundationModels`] and a `false` host capability, so the
//! route resolves to the chat model (`automatic`) or the seed (`apple-foundation-models`), exactly
//! as TS does on a Mac without the native connection (plan D27 hides the Apple row).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_chats::contracts::{can_replace_generated_chat_title, derive_chat_title_seed};
use aiden_chats::message_fields::parse_hook_blocked_prompt;
use aiden_chats::title::{
    ChatTitleRoute, TitlePromptInput, assert_rename_allowed_from_chat, build_chat_rename_prompt,
    build_chat_title_prompt, resolve_chat_title_route, sanitize_generated_chat_title,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, CacheRetention, Content, Context, EventStream, ImageContent,
    Message, MessageContent, Model, SimpleStreamOptions, StopReason, UserMessage,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::usage::{ResponseCostStatus, ResponseUsage, ResponseUsageStatus, UsageRecorder};

/// `TITLE_TIMEOUT_MS`.
pub const TITLE_TIMEOUT_MS: u64 = 15_000;
/// The title request's system prompt.
pub const CHAT_TITLE_SYSTEM_PROMPT: &str = "You write short, specific titles for coding conversations.";
/// Usage source for every title request.
pub const CHAT_TITLE_USAGE_SOURCE: &str = "chat-title";
/// How often the request checks its abort handle while it waits for the next event.
const ABORT_POLL: Duration = Duration::from_millis(50);
/// Idle polls a stream gets to settle after the timeout aborts it (about two seconds).
const ABORT_GRACE_POLLS: u32 = 40;

/// `Pick<Models, "streamSimple">`.
pub trait TitleStreams: Send + Sync {
    /// `streamSimple(model, context, options)`.
    fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream, String>;
}

/// `Pick<ResolvedModelRuntime, "provider" | "model" | "apiKey" | "headers" | "streams">`.
#[derive(Clone)]
pub struct TitleModelRuntime {
    /// `provider.id`.
    pub provider_id: String,
    /// `provider.label`.
    pub provider_label: String,
    /// `isLocalModelProvider(provider)`.
    pub local: bool,
    /// The connection-bound model.
    pub model: Model,
    /// Its key, when the provider needs one.
    pub api_key: Option<String>,
    /// Extra headers.
    pub headers: Vec<(String, Option<String>)>,
    /// The transport.
    pub streams: Arc<dyn TitleStreams>,
}

/// A host's resolved provider transport (`ResolvedModelRuntime.streams.streamSimple`).
pub type TitleStreamSimple =
    dyn Fn(&Model, &Context, &SimpleStreamOptions) -> Result<EventStream, String> + Send + Sync;

/// [`TitleStreams`] over a host's resolved provider transport.
pub struct TitleStreamFn(pub Arc<TitleStreamSimple>);

impl TitleStreams for TitleStreamFn {
    fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream, String> {
        (self.0)(model, context, options)
    }
}

/// `ResolvedModelRuntime.headers` (a header object; non-string values clear the header) as
/// [`TitleModelRuntime::headers`].
pub fn title_headers(headers: Option<&Object>) -> Vec<(String, Option<String>)> {
    headers
        .map(|headers| headers.iter().map(|(name, value)| (name.clone(), value.as_str().map(str::to_owned))).collect())
        .unwrap_or_default()
}

/// `runtimeSupportsImages(model)`.
fn runtime_supports_images(model: &Model) -> bool {
    model.input.iter().any(|input| input == "image")
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn title_prompt(first_message: &Value) -> String {
    let attachments = first_message.get("attachments").and_then(Value::as_array).map(Vec::as_slice);
    let grabbed = first_message.get("grabbedElements").and_then(Value::as_array).map(Vec::as_slice);
    build_chat_title_prompt(TitlePromptInput {
        // What the person wrote, and not how a quote is framed for the model.
        content: &aiden_composer_core::draft_store::words_or_chips(
            str_field(first_message, "content").unwrap_or_default(),
        ),
        attachments,
        grabbed_elements: grabbed,
    })
}

/// `oneOffCallOptions`: a call that runs once never writes a prompt cache.
fn title_call_options(runtime: &TitleModelRuntime) -> SimpleStreamOptions {
    SimpleStreamOptions {
        api_key: runtime.api_key.clone(),
        temperature: Some(0.2),
        max_tokens: Some(48.0),
        cache_retention: Some(CacheRetention::None),
        headers: runtime.headers.clone(),
        ..SimpleStreamOptions::default()
    }
}

/// `readImage(sha256, size)`: one stored image's bytes, read on demand.
pub type ReadTitleImage = dyn Fn(&str, u64) -> Option<Vec<u8>>;

/// `requestChatTitle(runtime, firstMessage, signal, { readImage })`: tool-free, at most one image,
/// never cached. `abort` stands in for the signal: once set (the timeout or a caller), the stream
/// is aborted and its terminal message returned.
pub fn request_chat_title(
    runtime: &TitleModelRuntime,
    first_message: &Value,
    abort: &AbortHandle,
    read_image: Option<&ReadTitleImage>,
    now_ms: f64,
) -> Result<AssistantMessage, String> {
    let mut prompt_content = vec![Content::text(title_prompt(first_message))];
    let first_image = first_message.get("attachments").and_then(Value::as_array).and_then(|attachments| {
        attachments.iter().find(|attachment| {
            str_field(attachment, "kind") == Some("image")
                && (str_field(attachment, "data").is_some_and(|d| !d.is_empty())
                    || str_field(attachment, "sha256").is_some_and(|s| !s.is_empty()))
        })
    });
    if runtime_supports_images(&runtime.model)
        && let Some(image) = first_image
    {
        let mut data = str_field(image, "data").filter(|d| !d.is_empty()).map(str::to_owned);
        if data.is_none()
            && let (Some(sha256), Some(read)) = (str_field(image, "sha256"), read_image)
        {
            let size = image.get("size").and_then(Value::as_f64).unwrap_or_default();
            let size = if size.is_finite() && size > 0.0 { size as u64 } else { 0 };
            if let Some(bytes) = read(sha256, size).filter(|bytes| !bytes.is_empty()) {
                data = Some(STANDARD.encode(bytes));
            }
        }
        if let Some(data) = data {
            prompt_content.push(Content::Image(ImageContent {
                data,
                mime_type: str_field(image, "mimeType").unwrap_or_default().to_owned(),
            }));
        }
    }
    let context = Context {
        system_prompt: Some(CHAT_TITLE_SYSTEM_PROMPT.to_owned()),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Blocks(prompt_content),
            timestamp: now_ms,
        })],
        tools: None,
    };
    let stream = runtime.streams.stream_simple(&runtime.model, &context, &title_call_options(runtime))?;
    terminal_message(stream, abort).ok_or_else(|| "Title generation ended without a reply.".to_owned())
}

/// `stream.result()`, aborting the request once `abort` is set.
fn terminal_message(mut stream: EventStream, abort: &AbortHandle) -> Option<AssistantMessage> {
    let stream_abort = stream.abort_handle();
    // Idle polls since the abort, once it is set.
    let mut since_abort: Option<u32> = None;
    loop {
        if since_abort.is_none() && abort.is_aborted() {
            stream_abort.abort();
            since_abort = Some(0);
        }
        if since_abort.is_some_and(|polls| polls > ABORT_GRACE_POLLS) {
            return None;
        }
        match stream.next_event_timeout(ABORT_POLL) {
            Ok(Some(
                AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. },
            )) => {
                return Some(message);
            }
            Ok(Some(_)) => {}
            Err(_) => since_abort = since_abort.map(|polls| polls + 1),
            Ok(None) => return None,
        }
    }
}

/// The store calls the title service makes (`ChatTitleServiceDependencies.chatStore`).
pub trait ChatTitleStore: Send + Sync {
    /// `getWithImageReferences(id)`.
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, String>;
    /// `readImage(sha256, size)`.
    fn read_image(&self, sha256: &str, size: u64) -> Option<Vec<u8>>;
    /// `replaceAutoTitle(id, expectedSeed, title)`.
    fn replace_auto_title(
        &self,
        id: &str,
        expected_seed: &str,
        title: &str,
        first_user_message_id: Option<&str>,
    ) -> Result<Option<Object>, String>;
    /// `replaceTitleIfUnchanged(id, expectedTitle, title)`.
    fn replace_title_if_unchanged(&self, id: &str, expected: &str, title: &str) -> Result<Option<Object>, String>;
}

impl ChatTitleStore for aiden_chats::ChatStore {
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, String> {
        aiden_chats::ChatStore::get_with_image_references(self, id).map_err(|e| e.to_string())
    }
    fn read_image(&self, sha256: &str, size: u64) -> Option<Vec<u8>> {
        aiden_chats::ChatStore::read_image(self, sha256, size).ok().flatten()
    }
    fn replace_auto_title(
        &self,
        id: &str,
        expected_seed: &str,
        title: &str,
        first_user_message_id: Option<&str>,
    ) -> Result<Option<Object>, String> {
        aiden_chats::ChatStore::replace_auto_title(self, id, expected_seed, title, first_user_message_id)
            .map_err(|e| e.to_string())
    }
    fn replace_title_if_unchanged(&self, id: &str, expected: &str, title: &str) -> Result<Option<Object>, String> {
        aiden_chats::ChatStore::replace_title_if_unchanged(self, id, expected, title).map_err(|e| e.to_string())
    }
}

/// `ChatTitleServiceDependencies.foundationModelsConnection`.
pub trait FoundationModelsConnection: Send + Sync {
    /// `status()`: the connection status object, `None` when there is none.
    fn status(&self) -> Option<Value>;
    /// `generateTitle(prompt, signal)`.
    fn generate_title(&self, prompt: &str, abort: &AbortHandle) -> Result<String, String>;
}

/// The connection on a host without Apple Foundation Models.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableFoundationModels;

impl FoundationModelsConnection for UnavailableFoundationModels {
    fn status(&self) -> Option<Value> {
        None
    }
    fn generate_title(&self, _prompt: &str, _abort: &AbortHandle) -> Result<String, String> {
        Err("Apple Foundation Models are not available on this platform.".to_owned())
    }
}

/// `resolveModelRuntime(providerId, model, signal, chatId)`.
pub type ResolveTitleRuntime = dyn Fn(&str, &str, &str) -> Result<TitleModelRuntime, String> + Send + Sync;

/// `logWarn(message, { chatId, error })`.
pub type LogTitleWarning = dyn Fn(&str, &str, &str) + Send + Sync;

/// `Omit<ChatTitleRenameResult, "changed">`: the metadata broadcast.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTitleUpdate {
    /// `chatId`.
    pub chat_id: String,
    /// `workspaceId`.
    pub workspace_id: Option<String>,
    /// The new title.
    pub title: String,
    /// `updatedAt`.
    pub updated_at: f64,
    /// `ephemeral: true`.
    pub ephemeral: bool,
}

/// `ChatTitleRenameResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTitleRenameResult {
    /// The chat's title state.
    pub update: ChatTitleUpdate,
    /// Whether the title changed.
    pub changed: bool,
}

impl ChatTitleRenameResult {
    /// The title.
    pub fn title(&self) -> &str {
        &self.update.title
    }
}

/// `ChatTitleServiceDependencies`.
#[derive(Clone)]
pub struct ChatTitleServiceDeps {
    /// `chatStore`.
    pub chat_store: Arc<dyn ChatTitleStore>,
    /// `configStore.getSettings().chatTitleProviderId`.
    pub title_provider_id: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// `foundationModelsConnection`.
    pub foundation_models: Arc<dyn FoundationModelsConnection>,
    /// `hostPlatformCapabilities().appleFoundationModels`.
    pub apple_foundation_models: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `resolveModelRuntime`.
    pub resolve_model_runtime: Arc<ResolveTitleRuntime>,
    /// `usageStore.record`.
    pub usage: Arc<dyn UsageRecorder>,
    /// `broadcastMetadataUpdated`.
    pub broadcast_metadata_updated: Arc<dyn Fn(&ChatTitleUpdate) + Send + Sync>,
    /// `logWarn(message, details)`.
    pub log_warn: Arc<LogTitleWarning>,
    /// `Date.now()`.
    pub now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// `TITLE_TIMEOUT_MS`.
    pub timeout: Duration,
}

/// `isAcpHarnessProvider` (`renderer/shared/acp-harness.ts`).
fn is_acp_harness_provider(provider_id: &str) -> bool {
    provider_id == "antigravity"
}

/// `isHookBlockedPrompt` for a stored message.
fn is_hook_blocked_prompt(message: &Value) -> bool {
    str_field(message, "role") == Some("user") && parse_hook_blocked_prompt(message.get("hookBlocked")).is_some()
}

fn title_update(chat: &Object) -> ChatTitleUpdate {
    ChatTitleUpdate {
        chat_id: chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        workspace_id: chat.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
        title: chat.get("title").and_then(Value::as_str).unwrap_or_default().to_owned(),
        updated_at: chat.get("updatedAt").and_then(Value::as_f64).unwrap_or_default(),
        ephemeral: chat.get("ephemeral").and_then(Value::as_bool) == Some(true),
    }
}

fn assistant_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One in-flight task's completion, shared by its waiters.
struct Pending<T> {
    result: Mutex<Option<T>>,
    done: Condvar,
}

impl<T: Clone> Pending<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self { result: Mutex::new(None), done: Condvar::new() })
    }
    fn finish(&self, value: T) {
        *lock(&self.result) = Some(value);
        self.done.notify_all();
    }
    fn wait(&self) -> T {
        let mut guard = lock(&self.result);
        loop {
            if let Some(value) = guard.as_ref() {
                return value.clone();
            }
            guard = self.done.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

type RenameOutcome = Result<ChatTitleRenameResult, String>;

struct Inner {
    deps: ChatTitleServiceDeps,
    in_flight: Mutex<HashMap<String, Arc<Pending<()>>>>,
    manual_rename_in_flight: Mutex<HashMap<String, Arc<Pending<RenameOutcome>>>>,
}

/// `createChatTitleService(deps)`.
#[derive(Clone)]
pub struct ChatTitleService(Arc<Inner>);

/// Aborts `abort` once `timeout` passes, unless dropped first (`setTimeout` / `clearTimeout`).
struct TimeoutGuard(Arc<(Mutex<bool>, Condvar)>);

impl TimeoutGuard {
    fn start(abort: AbortHandle, timeout: Duration) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let timer = Arc::clone(&state);
        std::thread::spawn(move || {
            let (cleared, signal) = &*timer;
            let guard = lock(cleared);
            let (guard, result) =
                signal.wait_timeout_while(guard, timeout, |cleared| !*cleared).unwrap_or_else(PoisonError::into_inner);
            if result.timed_out() && !*guard {
                abort.abort();
            }
        });
        Self(state)
    }
}

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        *lock(&self.0.0) = true;
        self.0.1.notify_all();
    }
}

impl ChatTitleService {
    /// A service over `deps`.
    pub fn new(deps: ChatTitleServiceDeps) -> Self {
        Self(Arc::new(Inner {
            deps,
            in_flight: Mutex::new(HashMap::new()),
            manual_rename_in_flight: Mutex::new(HashMap::new()),
        }))
    }

    /// `isFirstTurnPending(chatId)`.
    pub fn is_first_turn_pending(&self, chat_id: &str) -> bool {
        lock(&self.0.in_flight).contains_key(chat_id)
    }

    /// `waitForFirstTurn(chatId)`: blocks until any in-flight first-turn title for the chat ends.
    pub fn wait_for_first_turn(&self, chat_id: &str) {
        let pending = lock(&self.0.in_flight).get(chat_id).cloned();
        if let Some(pending) = pending {
            pending.wait();
        }
    }

    /// `startForFirstTurn({ chatId, providerId, model })`: generates the title in the background.
    pub fn start_for_first_turn(&self, chat_id: &str, provider_id: &str, model: &str) {
        if chat_id.is_empty() {
            return;
        }
        let pending = {
            let mut in_flight = lock(&self.0.in_flight);
            if in_flight.contains_key(chat_id) {
                return;
            }
            let pending = Pending::new();
            in_flight.insert(chat_id.to_owned(), Arc::clone(&pending));
            pending
        };
        let inner = Arc::clone(&self.0);
        let (chat_id, provider_id, model) = (chat_id.to_owned(), provider_id.to_owned(), model.to_owned());
        std::thread::spawn(move || {
            if let Err(error) = inner.generate_first_turn_title(&chat_id, &provider_id, &model) {
                (inner.deps.log_warn)("Background title generation failed", &chat_id, &error);
            }
            lock(&inner.in_flight).remove(&chat_id);
            pending.finish(());
        });
    }

    /// `renameWithFoundationModels(chatId, { rejectFeatureOwned })`: a second call while one runs
    /// shares its result.
    pub fn rename_with_foundation_models(
        &self,
        chat_id: &str,
        reject_feature_owned: bool,
    ) -> Result<ChatTitleRenameResult, String> {
        let (pending, owner) = {
            let mut running = lock(&self.0.manual_rename_in_flight);
            if let Some(existing) = running.get(chat_id) {
                (Arc::clone(existing), false)
            } else {
                let pending = Pending::new();
                running.insert(chat_id.to_owned(), Arc::clone(&pending));
                (pending, true)
            }
        };
        if !owner {
            return pending.wait();
        }
        let result = self.0.generate_foundation_models_rename(chat_id, reject_feature_owned);
        {
            let mut running = lock(&self.0.manual_rename_in_flight);
            if running.get(chat_id).is_some_and(|current| Arc::ptr_eq(current, &pending)) {
                running.remove(chat_id);
            }
        }
        pending.finish(result.clone());
        result
    }
}

impl Inner {
    fn publish_title_update(&self, chat: &Object) -> ChatTitleUpdate {
        let update = title_update(chat);
        (self.deps.broadcast_metadata_updated)(&update);
        update
    }

    fn record_unreported(
        &self,
        provider_id: &str,
        model_id: &str,
        model_label: &str,
        local: bool,
        status: ResponseUsageStatus,
    ) {
        self.deps.usage.record(&ResponseUsage {
            timestamp: (self.deps.now_ms)(),
            source: CHAT_TITLE_USAGE_SOURCE.to_owned(),
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            model_label: if model_label.is_empty() { model_id.to_owned() } else { model_label.to_owned() },
            local,
            status,
            tokens: None,
            cost_status: if local { ResponseCostStatus::NotApplicable } else { ResponseCostStatus::Unavailable },
            cost_usd: None,
        });
    }

    fn generate_with_chat_model(
        &self,
        chat_id: &str,
        first_message: &Value,
        provider_id: &str,
        model: &str,
        abort: &AbortHandle,
    ) -> Result<String, String> {
        let runtime = (self.deps.resolve_model_runtime)(provider_id, model, chat_id)?;
        let store = Arc::clone(&self.deps.chat_store);
        let read_image = move |sha256: &str, size: u64| store.read_image(sha256, size);
        let result = match request_chat_title(&runtime, first_message, abort, Some(&read_image), (self.deps.now_ms)()) {
            Ok(result) => result,
            Err(error) => {
                self.record_unreported(
                    &runtime.provider_id,
                    &runtime.model.id,
                    &runtime.model.name,
                    runtime.local,
                    if abort.is_aborted() { ResponseUsageStatus::Cancelled } else { ResponseUsageStatus::Failed },
                );
                return Err(error);
            }
        };
        self.deps.usage.record(&ResponseUsage::from_assistant(
            &result,
            &runtime.model,
            runtime.local,
            CHAT_TITLE_USAGE_SOURCE,
            (self.deps.now_ms)(),
        ));
        if matches!(result.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Err(result.error_message.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| {
                format!(
                    "Title generation {}.",
                    if result.stop_reason == StopReason::Aborted { "aborted" } else { "error" }
                )
            }));
        }
        Ok(assistant_text(&result))
    }

    fn generate_with_apple_foundation_models(&self, prompt: &str, abort: &AbortHandle) -> Result<String, String> {
        let result = self.deps.foundation_models.generate_title(prompt, abort);
        let status = match &result {
            Ok(_) => ResponseUsageStatus::Completed,
            Err(_) if abort.is_aborted() => ResponseUsageStatus::Cancelled,
            Err(_) => ResponseUsageStatus::Failed,
        };
        self.record_unreported(
            "apple-foundation-models",
            "apple-foundation-model",
            "Apple Foundation Model",
            true,
            status,
        );
        result
    }

    fn generate_first_turn_title(&self, chat_id: &str, provider_id: &str, model: &str) -> Result<(), String> {
        let Some(chat) = self.deps.chat_store.get_with_image_references(chat_id)? else { return Ok(()) };
        // A prompt a hook refused never reached the model, so it neither earns a title nor stops
        // the next accepted prompt from being the first turn.
        let user_messages: Vec<&Value> = chat
            .get("messages")
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .filter(|message| str_field(message, "role") == Some("user") && !is_hook_blocked_prompt(message))
                    .collect()
            })
            .unwrap_or_default();
        let [first_message] = user_messages.as_slice() else { return Ok(()) };
        let title_seed = derive_chat_title_seed(first_message);
        let current_title = chat.get("title").and_then(Value::as_str).unwrap_or_default();
        if !can_replace_generated_chat_title(current_title, &title_seed) {
            return Ok(());
        }

        let title_provider_id = (self.deps.title_provider_id)().unwrap_or_else(|| "automatic".to_owned());
        let status = if title_provider_id == "chat-model" || !(self.deps.apple_foundation_models)() {
            None
        } else {
            self.deps.foundation_models.status()
        };
        let route = resolve_chat_title_route(&title_provider_id, status.as_ref());
        if route == ChatTitleRoute::SeedOnly {
            return Ok(());
        }
        // An agent harness only runs inside its chat turn; keep the seeded title.
        if route == ChatTitleRoute::ChatModel && is_acp_harness_provider(provider_id) {
            return Ok(());
        }

        let abort = AbortHandle::new();
        let _timeout = TimeoutGuard::start(abort.clone(), self.deps.timeout);
        let raw_title = if route == ChatTitleRoute::AppleFoundationModels {
            self.generate_with_apple_foundation_models(&title_prompt(first_message), &abort)?
        } else {
            self.generate_with_chat_model(chat_id, first_message, provider_id, model, &abort)?
        };
        let Some(generated) = sanitize_generated_chat_title(&raw_title) else { return Ok(()) };
        let Some(updated) = self.deps.chat_store.replace_auto_title(
            chat_id,
            &title_seed,
            &generated,
            str_field(first_message, "id"),
        )?
        else {
            return Ok(());
        };
        self.publish_title_update(&updated);
        Ok(())
    }

    fn generate_foundation_models_rename(
        &self,
        chat_id: &str,
        reject_feature_owned: bool,
    ) -> Result<ChatTitleRenameResult, String> {
        if !(self.deps.apple_foundation_models)() {
            return Err("Apple Foundation Models are not available on this platform.".to_owned());
        }
        let background = lock(&self.in_flight).get(chat_id).cloned();
        if let Some(background) = background {
            background.wait();
        }
        let Some(chat) = self.deps.chat_store.get_with_image_references(chat_id)? else {
            return Err("That chat no longer exists.".to_owned());
        };
        assert_rename_allowed_from_chat(&chat, reject_feature_owned)?;
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let has_user_context = messages.iter().any(|message| {
            str_field(message, "role") == Some("user")
                && (!aiden_shared::js::trim(str_field(message, "content").unwrap_or_default()).is_empty()
                    || message.get("attachments").and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
        });
        if !has_user_context {
            return Err("Start the conversation before asking Apple to rename it.".to_owned());
        }
        let status = self.deps.foundation_models.status();
        if status.as_ref().and_then(|s| str_field(s, "state")) != Some("ready") {
            return Err(status
                .as_ref()
                .and_then(|s| str_field(s, "detail"))
                .unwrap_or("Apple Foundation Models are available only on supported Macs.")
                .to_owned());
        }

        let expected_title = chat.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
        let abort = AbortHandle::new();
        let _timeout = TimeoutGuard::start(abort.clone(), self.deps.timeout);
        let raw_title = self.generate_with_apple_foundation_models(&build_chat_rename_prompt(&messages), &abort)?;
        let Some(generated) = sanitize_generated_chat_title(&raw_title) else {
            return Err("Apple Foundation Models did not return a usable title.".to_owned());
        };
        if generated == expected_title {
            return Ok(ChatTitleRenameResult { update: title_update(&chat), changed: false });
        }
        let Some(updated) = self.deps.chat_store.replace_title_if_unchanged(chat_id, &expected_title, &generated)?
        else {
            return Err("The chat title changed while Apple was generating. The newer title was kept.".to_owned());
        };
        Ok(ChatTitleRenameResult { update: self.publish_title_update(&updated), changed: true })
    }
}
