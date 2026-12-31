//! Desktop `/btw` side-question service, per-chat card state, and [`BtwCardHost`] implementation.
//!
//! Mirrors `renderer/main/chat-pane.tsx`'s `btwView` / `btwStart` lifecycle:
//! - Starting a side question transitions only that chat's card to [`BtwCardStatus::Starting`]
//!   while saving its previous view and submitted text.
//! - If the start is refused while the person is still on that chat, the previous card and the
//!   typed follow-up text are restored and an error toast is shown.
//! - If the start is refused *after* the person navigated to another chat, the late refusal
//!   cannot overwrite the new chat's card or draft (`chat-transition.test.tsx`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_agent_core::CancelSignal;
use aiden_agent_runtime::{CompletionRequest, ContinuationRequest, ModelRuntimePort};
use aiden_chat_orchestration::ModelCatalog as _;
use aiden_chat_orchestration::usage::{ResponseCostStatus, ResponseUsage};
use aiden_chats::store::ChatStore;
use aiden_core::Clock;
use aiden_extensions::btw_shared::{BtwEventV1, BtwStartReceiptV1};
use aiden_extensions::rpiv_btw::{
    BtwChatMessage, BtwChatSnapshot, BtwOperationRegistry, BtwOwner, BtwReplyIdentity, BtwRequest, BtwRequestFn,
    BtwResolvedRuntime, BtwService, BtwServiceDependencies, BtwStreamFn, BtwUsageRecord, InvalidationDisposer,
};
use aiden_feature_composer::{
    BtwCardHost, BtwCardStatus, BtwCardView, BtwLiveView, btw_slash_blocked_reason, reduce_btw_view,
};
use aiden_json::Value;
use aiden_pi_ai::{AssistantMessageEvent, Message, Model, StopReason, TranscriptContext};
use async_trait::async_trait;
use rune::TextEdit;
use tokio::sync::mpsc;

use crate::app::{App, UiEvent, UiSender};
use crate::turns::Event;
use crate::turns::extensions::DESKTOP_OWNER_DOCUMENT_ID;
use crate::turns::generation::{PiRuntime, ProviderBook};
use crate::turns::goal_engine::GoalLinks;
use crate::turns::limits::Limits;

struct DesktopBtwOwner {
    ui: UiSender,
}

impl BtwOwner for DesktopBtwOwner {
    fn document_id(&self) -> &str {
        DESKTOP_OWNER_DOCUMENT_ID
    }

    fn is_destroyed(&self) -> bool {
        false
    }

    fn send(&self, event: BtwEventV1) -> Result<(), String> {
        self.ui.send(UiEvent::Turns(Event::BtwEvent(Box::new(event))));
        Ok(())
    }

    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send + Sync>) -> Result<InvalidationDisposer, String> {
        Ok(Box::new(|| Ok(())))
    }
}

struct DesktopBtwDeps {
    chats: Arc<ChatStore>,
    providers: ProviderBook,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    registry: Arc<BtwOperationRegistry>,
    limits: Limits,
    /// Which chats answer now, once the app runs.
    chats_at_work: Arc<OnceLock<Arc<GoalLinks>>>,
    clock: Arc<dyn Clock>,
}

fn parse_stop_reason(raw: Option<&str>) -> Option<StopReason> {
    match raw? {
        "stop" => Some(StopReason::Stop),
        "length" => Some(StopReason::Length),
        "toolUse" => Some(StopReason::ToolUse),
        "error" => Some(StopReason::Error),
        "aborted" => Some(StopReason::Aborted),
        _ => None,
    }
}

#[async_trait]
impl BtwServiceDependencies for DesktopBtwDeps {
    async fn get_chat(&self, chat_id: &str) -> Result<Option<BtwChatSnapshot>, String> {
        let Some(doc) = self.chats.get(chat_id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let provider_id = doc.get("providerId").and_then(Value::as_str).map(str::to_owned);
        let model = doc.get("model").and_then(Value::as_str).map(str::to_owned);
        let is_bot = doc.get("botId").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        let messages = doc
            .get("messages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        let role = m.get("role").and_then(Value::as_str)?.to_owned();
                        let content = m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let stop_reason =
                            parse_stop_reason(m.get("pi").and_then(|pi| pi.get("stopReason")).and_then(Value::as_str));
                        let hook_blocked = m.get("hookBlocked").and_then(Value::as_bool).unwrap_or(false);
                        let created_at = m.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0);
                        // `message.pi`'s identity: a side question continues the chat's cached
                        // prefix only while that reply is still the chat's last message.
                        let pi = m.get("pi").and_then(|pi| {
                            Some(BtwReplyIdentity {
                                timestamp: pi.get("timestamp").and_then(Value::as_f64)?,
                                provider: pi.get("provider").and_then(Value::as_str)?.to_owned(),
                                model: pi.get("model").and_then(Value::as_str)?.to_owned(),
                            })
                        });
                        Some(BtwChatMessage { role, content, stop_reason, hook_blocked, created_at, pi })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Some(BtwChatSnapshot { id: chat_id.to_owned(), provider_id, model, is_regular_surface: !is_bot, messages }))
    }

    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<BtwResolvedRuntime, String> {
        let pi_runtime = self
            .pi_runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "Model runtime is not available.".to_owned())?;
        let (model, _) = self
            .providers
            .resolve(provider_id, model_id)
            .ok_or_else(|| format!("Model {provider_id}/{model_id} is not available."))?;
        let stream_fn: BtwStreamFn =
            Arc::new(move |model: &Model, context: TranscriptContext, signal: CancelSignal| {
                let (tx, rx) = mpsc::unbounded_channel();
                let pi_runtime = pi_runtime.clone();
                let model = model.clone();
                tokio::spawn(async move {
                    let mut system_prompt = String::new();
                    let mut messages = Vec::new();
                    for msg in context.messages {
                        match msg {
                            Message::System(sys) => {
                                if let aiden_pi_ai::MessageContent::Text(t) = sys.content {
                                    if !system_prompt.is_empty() {
                                        system_prompt.push('\n');
                                    }
                                    system_prompt.push_str(&t);
                                }
                            }
                            other => messages.push(other),
                        }
                    }
                    // `Math.min(4_096, runtime.model.maxTokens)` (rpiv-btw service-core).
                    let max_tokens = model.max_tokens.min(4_096.0);
                    let req = CompletionRequest {
                        model,
                        system_prompt,
                        messages,
                        max_tokens,
                        temperature: None,
                        reasoning: None,
                        signal,
                    };
                    match pi_runtime.complete(req).await {
                        Ok(message) => {
                            let text: String = message
                                .content
                                .iter()
                                .filter_map(|c| match c {
                                    aiden_pi_ai::Content::Text(t) => Some(t.text.as_str()),
                                    _ => None,
                                })
                                .collect();
                            if !text.is_empty() {
                                drop(tx.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: text }));
                            }
                            drop(tx.send(AssistantMessageEvent::Done { reason: message.stop_reason, message }));
                        }
                        Err(err) => {
                            let partial = aiden_pi_ai::AssistantMessage {
                                content: Vec::new(),
                                api: String::new(),
                                provider: String::new(),
                                model: String::new(),
                                response_model: None,
                                response_id: None,
                                provider_thinking_level: None,
                                thinking_level: None,
                                diagnostics: None,
                                usage: aiden_pi_ai::Usage::default(),
                                stop_reason: StopReason::Error,
                                deferred: None,
                                error_message: Some(err.to_string()),
                                raw_stop_reason: None,
                                end_turn: None,
                                timestamp: 0.0,
                                duration_ms: None,
                            };
                            drop(tx.send(AssistantMessageEvent::Error { reason: StopReason::Error, error: partial }));
                        }
                    }
                });
                rx
            });
        // `runtime.streams.streamSimple(model, context, options)`: the whole request goes out as
        // is, with its retention and output cap (a continuation of the chat's cached prefix, or
        // the isolated one-off request).
        let request_runtime = self
            .pi_runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "Model runtime is not available.".to_owned())?;
        let request_fn: BtwRequestFn = Arc::new(move |model: &Model, request: BtwRequest| {
            let (tx, rx) = mpsc::unbounded_channel();
            let runtime = request_runtime.clone();
            let model = model.clone();
            tokio::spawn(async move {
                let reply = runtime
                    .complete_continuation(ContinuationRequest {
                        model,
                        messages: request.messages,
                        options: request.options,
                        signal: request.signal,
                    })
                    .await;
                for event in reply_events(reply) {
                    drop(tx.send(event));
                }
            });
            Ok(rx)
        });
        Ok(BtwResolvedRuntime {
            provider_id: provider_id.to_owned(),
            model,
            stream_fn,
            api_key: None,
            headers: Vec::new(),
            request_fn: Some(request_fn),
        })
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.chats_at_work.get().is_some_and(|links| links.is_chat_busy(chat_id))
    }

    /// `usageStore.record`: how many tokens and what price, never the words.
    async fn record_usage(&self, record: BtwUsageRecord) -> Result<(), String> {
        let reported = record.reply.is_some();
        let now = self.clock.now_ms() as f64;
        let reply = record.reply.unwrap_or_else(|| {
            let mut message = aiden_pi_ai::AssistantMessage::pending(&record.model, now);
            message.stop_reason = if record.status == "cancelled" { StopReason::Aborted } else { StopReason::Error };
            message
        });
        // The recorder knows which providers are local.
        let mut usage = ResponseUsage::from_assistant(&reply, &record.model, false, record.source, now);
        usage.provider_id = record.provider_id;
        if !reported {
            // `unreportedUsageRecord`
            usage.tokens = None;
            usage.cost_usd = None;
            usage.cost_status = ResponseCostStatus::Unavailable;
        }
        self.limits.usage_recorder(self.providers.clone()).record(&usage);
        Ok(())
    }

    fn registry(&self) -> &Arc<BtwOperationRegistry> {
        &self.registry
    }

    /// `parentPrefix: (chatId) => chatSideCallPrefixes.latest(chatId)`.
    async fn parent_prefix(&self, chat_id: &str) -> Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix> {
        aiden_agent_runtime::side_call_prefix::chat_side_call_prefixes().latest(chat_id).await
    }
}

/// One finished request as stream events: its text, then `done`; a failed request is the
/// provider's `error` event.
fn reply_events(
    reply: Result<aiden_pi_ai::AssistantMessage, aiden_agent_core::AgentError>,
) -> Vec<AssistantMessageEvent> {
    match reply {
        Ok(message) if !matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) => {
            let text = aiden_extensions::rpiv_btw::assistant_text(&message);
            let mut events = Vec::with_capacity(2);
            if !text.is_empty() {
                events.push(AssistantMessageEvent::TextDelta { content_index: 0, delta: text });
            }
            events.push(AssistantMessageEvent::Done { reason: message.stop_reason, message });
            events
        }
        Ok(message) => vec![AssistantMessageEvent::Error { reason: message.stop_reason, error: message }],
        Err(error) => {
            let mut message = aiden_pi_ai::AssistantMessage::pending(&Model::default(), 0.0);
            message.stop_reason = StopReason::Error;
            message.error_message = Some(error.to_string());
            vec![AssistantMessageEvent::Error { reason: StopReason::Error, error: message }]
        }
    }
}

/// Desktop-owned [`BtwService`] wrapper stored on [`Services`](crate::app::Services).
pub struct DesktopBtwService {
    service: Arc<BtwService>,
    owner: Arc<dyn BtwOwner>,
    ui: UiSender,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    chats_at_work: Arc<OnceLock<Arc<GoalLinks>>>,
}

impl DesktopBtwService {
    /// Creates a desktop [`BtwService`] backed by the desktop stores and [`PiRuntime`].
    pub fn new(
        chats: Arc<ChatStore>,
        providers: ProviderBook,
        limits: Limits,
        clock: Arc<dyn Clock>,
        ui: UiSender,
    ) -> Arc<Self> {
        let registry = BtwOperationRegistry::new(aiden_extensions::btw_shared::BTW_CONCURRENT_CHATS);
        let pi_runtime = Arc::new(Mutex::new(None));
        let chats_at_work = Arc::new(OnceLock::new());
        let deps: Arc<dyn BtwServiceDependencies> = Arc::new(DesktopBtwDeps {
            chats,
            providers,
            pi_runtime: Arc::clone(&pi_runtime),
            registry,
            limits,
            chats_at_work: Arc::clone(&chats_at_work),
            clock,
        });
        let service = Arc::new(BtwService::new(deps));
        let owner: Arc<dyn BtwOwner> = Arc::new(DesktopBtwOwner { ui: ui.clone() });
        Arc::new(Self { service, owner, ui, pi_runtime, chats_at_work })
    }

    /// Attaches the live [`PiRuntime`] once [`App::start`](crate::app::App::start) builds it, and
    /// what knows which chats are answering (`configureBtwChatBusyCheck`).
    pub(crate) fn set_pi_runtime(&self, runtime: PiRuntime, chats_at_work: &Arc<GoalLinks>) {
        self.chats_at_work.get_or_init(|| Arc::clone(chats_at_work));
        *self.pi_runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
    }

    /// Lets go of the attached [`PiRuntime`] (`crate::quit`).
    pub fn detach(&self) {
        drop(self.pi_runtime.lock().unwrap_or_else(PoisonError::into_inner).take());
    }

    /// Starts a side question on the tokio runtime and delivers its receipt/refusal to the UI thread.
    pub fn start_async(&self, handle: &tokio::runtime::Handle, chat_id: String, question: String, token: u64) {
        let service = Arc::clone(&self.service);
        let owner = Arc::clone(&self.owner);
        let ui = self.ui.clone();
        handle.spawn(async move {
            let result = service.start(&chat_id, &question, owner).await;
            ui.send(UiEvent::Turns(Event::BtwStartSettled { chat_id, token, result }));
        });
    }

    /// Cancels an active side question.
    pub fn cancel(&self, chat_id: &str, request_id: &str) -> bool {
        self.service.cancel(chat_id, request_id, DESKTOP_OWNER_DOCUMENT_ID)
    }

    /// Clears side-question history for `chat_id`.
    pub fn clear(&self, chat_id: &str) {
        self.service.clear(chat_id);
    }

    /// Shuts down all in-flight side questions.
    pub fn shutdown(&self) {
        self.service.shutdown();
    }
}

/// Saved pre-start state for one in-flight `/btw` start so a refusal restores the previous card
/// and follow-up text only if the chat is still waiting on that start.
#[derive(Debug, Clone)]
pub struct PendingBtwStart {
    pub token: u64,
    pub previous_view: Option<BtwLiveView>,
    pub question: String,
    /// Asked with `/btw` in the message box, and not in the card.
    pub from_composer: bool,
}

/// Test-only seams for driving deterministic `chats:btwStart` refusals and held starts
/// (`renderer/main/chat-transition.test.tsx`).
#[derive(Default)]
pub struct BtwTestSeams {
    /// When set, `btw_ask` refuses immediately with this error message.
    pub refuse_start: Option<String>,
    /// When true, `btw_ask` holds starts in `held_starts` until tests settle them via
    /// [`App::settle_held_btw_start`].
    pub hold_starts: bool,
    /// Held starts keyed by `chat_id` → `(token, question)`.
    pub held_starts: HashMap<String, (u64, String)>,
}

/// Per-chat `/btw` card and follow-up draft state held on [`TurnsState`](crate::turns::TurnsState).
#[derive(Default)]
pub struct BtwState {
    pub views: HashMap<String, BtwLiveView>,
    pub drafts: HashMap<String, TextEdit>,
    pub pending: HashMap<String, PendingBtwStart>,
    pub empty_draft: TextEdit,
    pub next_token: u64,
    pub test_seams: BtwTestSeams,
}

impl BtwState {
    /// The rendered card view for `chat_id`, if any.
    pub fn view_for(&self, chat_id: &str) -> Option<&BtwCardView> {
        self.views.get(chat_id).map(|live| &live.view)
    }

    /// The follow-up draft for `chat_id`.
    pub fn draft_for(&self, chat_id: &str) -> &TextEdit {
        self.drafts.get(chat_id).unwrap_or(&self.empty_draft)
    }

    /// Clears all BTW UI state for a deleted chat.
    pub fn clear_chat(&mut self, chat_id: &str) {
        self.views.remove(chat_id);
        self.drafts.remove(chat_id);
        self.pending.remove(chat_id);
        self.test_seams.held_starts.remove(chat_id);
    }
}

/// Handles a live `chats:btw-event` on the UI thread.
pub fn apply_btw_event(s: &mut App, event: BtwEventV1) {
    let chat_id = event.chat_id.clone();
    let current = s.turns.btw.views.remove(&chat_id);
    let next = reduce_btw_view(current, &event);
    if let Some(live) = next {
        s.turns.btw.views.insert(chat_id, live);
    }
    s.sync();
}

/// Settles an async `btwStart` call on the UI thread.
///
/// Mirrors `chat-pane.tsx`:
/// - On success: clears the pending record (the `"started"` event owns the card).
/// - On refusal: the previous card comes back, unless a later start owns it. A follow-up typed in
///   the card returns there, with an error toast, if that chat is still the open one. A `/btw`
///   typed in the message box returns to that chat's box or, with another chat open, to its draft
///   (`sendComposerPayload` in `composer.tsx`), and the toast shows either way.
pub fn apply_btw_start_settled(s: &mut App, chat_id: &str, token: u64, result: Result<BtwStartReceiptV1, String>) {
    let Some(pending) = s.turns.btw.pending.get(chat_id).cloned() else {
        return;
    };
    if pending.token != token {
        return;
    }
    s.turns.btw.pending.remove(chat_id);
    match result {
        Ok(_receipt) => {}
        Err(error) => {
            // Restore that chat's previous view only when it is still in its own optimistic
            // starting state; never touch any other chat's card or draft.
            let is_still_starting =
                s.turns.btw.views.get(chat_id).is_some_and(|live| live.view.status == BtwCardStatus::Starting);
            if is_still_starting {
                if let Some(prev) = pending.previous_view {
                    s.turns.btw.views.insert(chat_id.to_owned(), prev);
                } else {
                    s.turns.btw.views.remove(chat_id);
                }
            }
            if pending.from_composer {
                refuse_slash_question(s, chat_id, &pending.question, &error);
            } else if s.open_chat_id() == Some(chat_id) {
                // Only restore the follow-up draft and toast if the person is still on this chat.
                let draft = s.turns.btw.drafts.entry(chat_id.to_owned()).or_default();
                if draft.text.is_empty() {
                    *draft = TextEdit::new(&pending.question);
                }
                s.toast_error_now(refusal(&error), None);
            }
            s.sync();
        }
    }
}

fn refusal(error: &str) -> &str {
    if error.is_empty() { "Couldn't ask the side question." } else { error }
}

/// A `/btw` from the message box was refused: its words go back there, and the person hears why.
fn refuse_slash_question(s: &mut App, chat_id: &str, question: &str, error: &str) {
    // Only the person's own text runs `/btw`.
    s.return_to_draft(chat_id, &format!("/btw {question}"), true);
    s.toast_error_now(refusal(error), None);
}

/// Starts a `/btw` side question from the composer slash command.
pub fn start_btw_from_slash(s: &mut App, argument: &str) {
    let chat_id = s.open_chat_id().map(str::to_owned).unwrap_or_default();
    let is_ordinary_chat = !chat_id.is_empty();
    let has_messages = !s.transcript.messages.is_empty();
    let is_assistant_workspace = false;
    if let Some(reason) = btw_slash_blocked_reason(is_ordinary_chat, has_messages, is_assistant_workspace) {
        let owner = s.composer_owner.clone();
        refuse_slash_question(s, &owner, argument.trim(), reason);
        return;
    }
    let question = argument.trim().to_owned();
    if question.is_empty() {
        s.toast_error_now("Enter a side question after /btw.", None);
        return;
    }
    if let Err(error) = ask(s, question.clone(), true) {
        refuse_slash_question(s, &chat_id, &question, &error);
    }
}

/// Starts a side question about the open chat.
fn ask(s: &mut App, question: String, from_composer: bool) -> Result<(), String> {
    let Some(chat_id) = s.open_chat_id().map(str::to_owned) else {
        return Err("Send the first message before asking a side question.".to_owned());
    };
    if let Some(err) = s.turns.btw.test_seams.refuse_start.clone() {
        return Err(err);
    }

    s.turns.btw.next_token += 1;
    let token = s.turns.btw.next_token;
    let previous_view = s.turns.btw.views.get(&chat_id).cloned();
    let has_history = previous_view.as_ref().is_some_and(|v| v.view.has_history);

    let pending = PendingBtwStart { token, previous_view, question: question.clone(), from_composer };
    s.turns.btw.pending.insert(chat_id.clone(), pending);
    s.turns.btw.views.insert(
        chat_id.clone(),
        BtwLiveView {
            view: BtwCardView {
                request_id: "pending".to_owned(),
                question: question.clone(),
                answer: String::new(),
                status: BtwCardStatus::Starting,
                message: None,
                has_history,
                context_trimmed: false,
            },
            sequence: -1,
        },
    );

    if s.turns.btw.test_seams.hold_starts {
        s.turns.btw.test_seams.held_starts.insert(chat_id, (token, question));
        s.sync();
        return Ok(());
    }

    if let Some(bg) = &s.services.background {
        s.services.btw.start_async(bg.runtime.handle(), chat_id, question, token);
    } else {
        apply_btw_start_settled(s, &chat_id, token, Err("Side questions are unavailable.".to_owned()));
    }
    s.sync();
    Ok(())
}

impl BtwCardHost for App {
    fn btw_draft(&self) -> &TextEdit {
        match self.open_chat_id() {
            Some(chat_id) => self.turns.btw.draft_for(chat_id),
            None => &self.turns.btw.empty_draft,
        }
    }

    fn btw_draft_mut(&mut self) -> &mut TextEdit {
        let key = self.open_chat_id().unwrap_or(&self.draft_id).to_owned();
        self.turns.btw.drafts.entry(key).or_default()
    }

    fn btw_ask(&mut self, question: String) -> Result<(), String> {
        ask(self, question, false)
    }

    fn btw_cancel(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        let Some(request_id) =
            self.turns.btw.views.get(&chat_id).map(|live| live.view.request_id.clone()).filter(|id| id != "pending")
        else {
            return;
        };
        self.services.btw.cancel(&chat_id, &request_id);
    }

    fn btw_clear(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        self.services.btw.clear(&chat_id);
        self.turns.btw.clear_chat(&chat_id);
        self.sync();
    }

    fn btw_close(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        self.turns.btw.views.remove(&chat_id);
        // A `/btw` still being asked gives its words back if it is refused, card or no card.
        self.turns.btw.pending.retain(|id, start| *id != chat_id || start.from_composer);
        self.sync();
    }

    fn btw_keys(&self) -> aiden_kernel::composer_keys::ComposerKeys {
        self.composer_keys_now()
    }

    fn btw_toast_error(&mut self, message: &str) {
        self.toast_error_now(message, None);
    }
}

impl App {
    /// Test helper: injects a `chats:btw-event` directly onto the UI thread.
    #[doc(hidden)]
    pub fn inject_btw_event_for_tests(&mut self, event: BtwEventV1) {
        apply_btw_event(self, event);
    }

    /// Test helper: settles a held `btwStart` for `chat_id` (simulating a late refusal or receipt).
    #[doc(hidden)]
    pub fn settle_held_btw_start_for_tests(&mut self, chat_id: &str, result: Result<BtwStartReceiptV1, String>) {
        if let Some((token, _)) = self.turns.btw.test_seams.held_starts.remove(chat_id) {
            apply_btw_start_settled(self, chat_id, token, result);
        }
    }
}
