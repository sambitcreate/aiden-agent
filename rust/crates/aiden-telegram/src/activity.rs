//! Ordered, bounded Telegram projection for Aiden generation activity.
//! Port of `main/services/telegram/telegram-activity.ts`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::bot_api::{
    EditMessageTextParams, SendMessageParams, SendRichMessageDraftParams, TelegramBotApi, TelegramDeadline,
    system_deadline,
};
use crate::controls::escape_html;
use crate::markdown::{chunk_for_telegram, markdown_to_telegram_html, safe_rich_draft_prefix};
use crate::outbound::strip_telegram_action_markup_for_preview;
use crate::types::{TelegramActivityLevel, TelegramRenderingMode};

const DRAFT_INTERVAL_MS: i64 = 900;
const THINKING_LIMIT: usize = 3_500;

/// Options for [`TelegramActivityProjector`].
pub struct TelegramActivityOptions {
    pub api: TelegramBotApi,
    pub chat_id: i64,
    pub draft_previews: bool,
    pub verbosity: TelegramActivityLevel,
    pub rendering: TelegramRenderingMode,
    pub thread_id: Option<i64>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Waits out the coalescing interval; the system timer when `None`.
    pub sleep: Option<TelegramDeadline>,
}

/// Incoming generation notification observed by [`TelegramActivityProjector`].
#[derive(Debug, Clone)]
pub enum TelegramActivityEvent {
    Delta(String),
    ReasoningDelta(String),
    Tool { tool_name: String, phase: String },
}

/// One step of the ordered delivery queue.
enum Delivery {
    Draft,
    Thinking,
    Message(String),
}

#[derive(Default)]
struct ActivityState {
    draft: String,
    reasoning: String,
    draft_message_id: Option<i64>,
    thinking_message_id: Option<i64>,
    last_draft_at: i64,
    last_draft_sent: String,
    // Thinking edits are coalesced: at most one per interval, carrying the latest reasoning, and
    // skipped when the rendered text is unchanged.
    thinking_dirty: bool,
    thinking_pending: bool,
    thinking_timer: Option<CancellationToken>,
    last_thinking_at: Option<i64>,
    last_thinking_sent: String,
    finished: bool,
    deliveries: VecDeque<Delivery>,
    delivering: bool,
}

/// Ordered, bounded projector from Aiden generation events to Telegram drafts/thinking/tool messages.
#[derive(Clone)]
pub struct TelegramActivityProjector {
    inner: Arc<ActivityInner>,
}

struct ActivityInner {
    api: TelegramBotApi,
    chat_id: i64,
    draft_previews: bool,
    verbosity: TelegramActivityLevel,
    rendering: TelegramRenderingMode,
    thread_id: Option<i64>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    sleep: TelegramDeadline,
    native_draft_id: i64,
    /// Generation events may arrive on a thread that has no runtime of its own.
    runtime: Option<Handle>,
    state: Mutex<ActivityState>,
    idle: Notify,
}

impl ActivityInner {
    fn state(&self) -> MutexGuard<'_, ActivityState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) -> bool {
        match self.runtime.clone().or_else(|| Handle::try_current().ok()) {
            Some(runtime) => {
                runtime.spawn(work);
                true
            }
            None => false,
        }
    }
}

/// Hands the delivery queue back when its worker ends, however it ends.
struct DeliveryWorker {
    inner: Arc<ActivityInner>,
    finished: bool,
}

impl Drop for DeliveryWorker {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self.inner.state();
            state.deliveries.clear();
            state.delivering = false;
        }
        self.inner.idle.notify_waiters();
    }
}

impl DeliveryWorker {
    async fn run(mut self) {
        let inner = Arc::clone(&self.inner);
        loop {
            let next = {
                let mut state = inner.state();
                let next = state.deliveries.pop_front();
                if next.is_none() {
                    // Cleared under the same lock as the check, so nothing queued now is missed.
                    state.delivering = false;
                }
                next
            };
            match next {
                None => {
                    self.finished = true;
                    return;
                }
                Some(Delivery::Draft) => TelegramActivityProjector::update_draft(&inner).await,
                Some(Delivery::Thinking) => TelegramActivityProjector::update_thinking(&inner).await,
                Some(Delivery::Message(text)) => {
                    let _undelivered = inner
                        .api
                        .send_message(SendMessageParams {
                            chat_id: inner.chat_id,
                            thread_id: inner.thread_id,
                            text,
                            parse_mode: Some("HTML".into()),
                            reply_markup: None,
                            disable_preview: true,
                        })
                        .await;
                }
            }
        }
    }
}

/// `read_file` as `Read File`.
fn title_case(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut after_word = false;
    for ch in value.chars() {
        if matches!(ch, '_' | '-') {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            after_word = false;
        } else {
            out.push(if after_word { ch } else { ch.to_ascii_uppercase() });
            after_word = ch.is_ascii_alphanumeric();
        }
    }
    out
}

/// The last `max_units` UTF-16 code units of `text`, without a split character.
fn tail_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0;
    let mut start = text.len();
    for (at, ch) in text.char_indices().rev() {
        units += ch.len_utf16();
        if units > max_units {
            break;
        }
        start = at;
    }
    &text[start..]
}

impl TelegramActivityProjector {
    pub fn new(options: TelegramActivityOptions) -> Self {
        let native_draft_id = (options.now)().rem_euclid(2_147_483_647).max(1);
        Self {
            inner: Arc::new(ActivityInner {
                api: options.api,
                chat_id: options.chat_id,
                draft_previews: options.draft_previews,
                verbosity: options.verbosity,
                rendering: options.rendering,
                thread_id: options.thread_id,
                now: options.now,
                sleep: options.sleep.unwrap_or_else(system_deadline),
                native_draft_id,
                runtime: Handle::try_current().ok(),
                state: Mutex::new(ActivityState::default()),
                idle: Notify::new(),
            }),
        }
    }

    pub fn draft_message_id(&self) -> Option<i64> {
        self.inner.state().draft_message_id
    }

    /// Queue one step behind everything already queued, and start the worker if none runs.
    fn enqueue(&self, state: &mut ActivityState, delivery: Delivery) {
        state.deliveries.push_back(delivery);
        if !state.delivering {
            state.delivering = true;
            if !self.inner.spawn(DeliveryWorker { inner: Arc::clone(&self.inner), finished: false }.run()) {
                state.deliveries.clear();
                state.delivering = false;
            }
        }
    }

    async fn update_draft(inner: &ActivityInner) {
        let (draft_snapshot, last_sent, draft_msg_id) = {
            let st = inner.state();
            if st.finished || st.draft.trim().is_empty() {
                return;
            }
            (st.draft.clone(), st.last_draft_sent.clone(), st.draft_message_id)
        };
        let visible = strip_telegram_action_markup_for_preview(&draft_snapshot);
        if visible.is_empty() || visible == last_sent {
            return;
        }
        if inner.rendering == TelegramRenderingMode::Rich {
            let Some(safe_draft) = safe_rich_draft_prefix(&visible) else {
                return;
            };
            if safe_draft == last_sent {
                return;
            }
            if inner
                .api
                .send_rich_message_draft(SendRichMessageDraftParams {
                    chat_id: inner.chat_id,
                    thread_id: inner.thread_id,
                    draft_id: inner.native_draft_id,
                    markdown: safe_draft.clone(),
                })
                .await
                .is_ok()
            {
                let mut st = inner.state();
                st.last_draft_sent = safe_draft;
            }
            return;
        }
        let chunks = chunk_for_telegram(&markdown_to_telegram_html(&visible));
        let Some(html) = chunks.into_iter().next() else {
            return;
        };
        if let Some(msg_id) = draft_msg_id {
            if inner
                .api
                .edit_message_text(EditMessageTextParams {
                    chat_id: inner.chat_id,
                    message_id: msg_id,
                    text: html,
                    parse_mode: Some("HTML".into()),
                    reply_markup: None,
                    disable_preview: false,
                })
                .await
                .is_ok()
            {
                let mut st = inner.state();
                st.last_draft_sent = visible;
            }
        } else if let Ok(msg) = inner
            .api
            .send_message(SendMessageParams {
                chat_id: inner.chat_id,
                thread_id: inner.thread_id,
                text: html,
                parse_mode: Some("HTML".into()),
                reply_markup: None,
                disable_preview: true,
            })
            .await
        {
            let mut st = inner.state();
            st.draft_message_id = Some(msg.message_id);
            st.last_draft_sent = visible;
        }
    }

    async fn update_thinking(inner: &ActivityInner) {
        let (html, msg_id) = {
            let mut st = inner.state();
            st.thinking_pending = false;
            if !st.thinking_dirty || st.finished {
                return;
            }
            st.thinking_dirty = false;
            st.last_thinking_at = Some((inner.now)());
            if st.reasoning.trim().is_empty() {
                return;
            }
            let visible = tail_utf16(&st.reasoning, THINKING_LIMIT).trim();
            let html = format!("<blockquote expandable>{}</blockquote>", escape_html(visible));
            if html == st.last_thinking_sent {
                return;
            }
            (html, st.thinking_message_id)
        };

        if let Some(msg_id) = msg_id {
            if inner
                .api
                .edit_message_text(EditMessageTextParams {
                    chat_id: inner.chat_id,
                    message_id: msg_id,
                    text: html.clone(),
                    parse_mode: Some("HTML".into()),
                    reply_markup: None,
                    disable_preview: false,
                })
                .await
                .is_ok()
            {
                let mut st = inner.state();
                st.last_thinking_sent = html;
            }
        } else if let Ok(msg) = inner
            .api
            .send_message(SendMessageParams {
                chat_id: inner.chat_id,
                thread_id: inner.thread_id,
                text: html.clone(),
                parse_mode: Some("HTML".into()),
                reply_markup: None,
                disable_preview: true,
            })
            .await
        {
            let mut st = inner.state();
            st.thinking_message_id = Some(msg.message_id);
            st.last_thinking_sent = html;
        }
    }

    fn enqueue_thinking(&self, state: &mut ActivityState) {
        if let Some(timer) = state.thinking_timer.take() {
            timer.cancel();
        }
        if !state.thinking_pending {
            state.thinking_pending = true;
            self.enqueue(state, Delivery::Thinking);
        }
    }

    /// Mark reasoning dirty; flush now if the interval has passed, else once it does.
    fn schedule_thinking(&self, state: &mut ActivityState, now: i64) {
        state.thinking_dirty = true;
        if state.thinking_pending || state.thinking_timer.is_some() {
            return;
        }
        let wait = state.last_thinking_at.map_or(0, |at| at + DRAFT_INTERVAL_MS - now);
        if wait <= 0 {
            self.enqueue_thinking(state);
            return;
        }
        let timer = CancellationToken::new();
        let elapsed = (self.inner.sleep)(wait.unsigned_abs());
        let projector = self.clone();
        let cancelled = timer.clone();
        if self.inner.spawn(async move {
            tokio::select! {
                biased;
                () = cancelled.cancelled() => return,
                () = elapsed => {}
            }
            let mut state = projector.inner.state();
            // Cancelled between the timer firing and this lock: someone else has flushed.
            if !cancelled.is_cancelled() {
                state.thinking_timer = None;
                projector.enqueue_thinking(&mut state);
            }
        }) {
            state.thinking_timer = Some(timer);
        }
    }

    /// Observe one generation event from the Aiden runtime.
    pub fn observe(&self, event: TelegramActivityEvent) {
        let inner = &self.inner;
        match event {
            TelegramActivityEvent::Delta(delta) => {
                if delta.is_empty() {
                    return;
                }
                let now = (inner.now)();
                let mut state = inner.state();
                state.draft.push_str(&delta);
                if inner.draft_previews && now - state.last_draft_at >= DRAFT_INTERVAL_MS {
                    state.last_draft_at = now;
                    self.enqueue(&mut state, Delivery::Draft);
                }
            }
            TelegramActivityEvent::ReasoningDelta(delta) => {
                if !matches!(inner.verbosity, TelegramActivityLevel::Thinking | TelegramActivityLevel::Verbose)
                    || delta.is_empty()
                {
                    return;
                }
                let now = (inner.now)();
                let mut state = inner.state();
                state.reasoning.push_str(&delta);
                self.schedule_thinking(&mut state, now);
            }
            TelegramActivityEvent::Tool { tool_name, phase } => {
                if !matches!(inner.verbosity, TelegramActivityLevel::Tools | TelegramActivityLevel::Verbose)
                    || tool_name.is_empty()
                    || phase.is_empty()
                    || phase == "call"
                {
                    return;
                }
                let icon = match phase.as_str() {
                    "result" => "✅",
                    "blocked" => "⛔️",
                    _ => "⚠️",
                };
                let text = format!(
                    "{icon} <b>{}</b>: <code>{}</code>",
                    escape_html(&title_case(&tool_name)),
                    escape_html(&phase)
                );
                self.enqueue(&mut inner.state(), Delivery::Message(text));
            }
        }
    }

    /// Flush any pending thinking/draft updates and wait for all queued deliveries to complete.
    pub async fn settle(&self) {
        {
            let mut state = self.inner.state();
            if state.thinking_dirty {
                self.enqueue_thinking(&mut state);
            }
            if self.inner.draft_previews && !state.draft.trim().is_empty() {
                self.enqueue(&mut state, Delivery::Draft);
            }
        }
        loop {
            let idle = self.inner.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            {
                let mut state = self.inner.state();
                if !state.delivering && state.deliveries.is_empty() {
                    state.finished = true;
                    if let Some(timer) = state.thinking_timer.take() {
                        timer.cancel();
                    }
                    return;
                }
            }
            idle.await;
        }
    }
}
