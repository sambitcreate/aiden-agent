//! A Bot's reply that has gone silent after its words arrived
//! (`main/services/bot-runtime/bot-reply-silence.ts`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use aiden_core::AwakeTimerHandle as SilenceTimerHandle;
use aiden_core::{AwakeTimeSource, AwakeTimeoutOptions, AwakeTimerScheduler, SystemClock, set_awake_timeout};
use aiden_pi_ai::event::{AbortHandle, AssistantMessageEvent};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ThinkingContent};
use tokio::sync::{mpsc, oneshot};

/// Silence after the reply's words before the reply is treated as finished (2 minutes).
pub const BOT_REPLY_SILENCE_MS: u64 = 2 * 60_000;

/// Timer factory for [`with_bot_reply_silence_limit`].
pub type SilenceTimerFactory = AwakeTimerScheduler;

/// Options for [`with_bot_reply_silence_limit`].
#[derive(Default)]
pub struct BotReplySilenceOptions {
    /// Silence threshold in milliseconds (defaults to [`BOT_REPLY_SILENCE_MS`]).
    pub silence_ms: Option<u64>,
    /// Optional custom timer factory (defaults to a timer that counts awake time only).
    pub set_timer: Option<SilenceTimerFactory>,
    /// How the default timer measures time; unused with `set_timer`.
    pub timer_options: Option<AwakeTimeoutOptions>,
    /// Optional callback invoked when the reply is ended due to silence.
    pub on_silenced: Option<Arc<dyn Fn(&AssistantMessage) + Send + Sync>>,
}

/// A push-based async stream of [`AssistantMessageEvent`]s with a final [`AssistantMessage`] result.
pub struct BotReplyEventStream {
    events_rx: mpsc::UnboundedReceiver<AssistantMessageEvent>,
    result_rx: oneshot::Receiver<AssistantMessage>,
}

/// Sender half of a [`BotReplyEventStream`].
#[derive(Clone)]
pub struct BotReplyEventSender {
    events_tx: mpsc::UnboundedSender<AssistantMessageEvent>,
    result_tx: Arc<Mutex<Option<oneshot::Sender<AssistantMessage>>>>,
}

impl BotReplyEventStream {
    /// Create a connected `(sender, stream)` pair.
    pub fn channel() -> (BotReplyEventSender, Self) {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (result_tx, result_rx) = oneshot::channel();
        (
            BotReplyEventSender { events_tx, result_tx: Arc::new(Mutex::new(Some(result_tx))) },
            Self { events_rx, result_rx },
        )
    }

    /// Receive the next event, or `None` once the stream ends.
    pub async fn next(&mut self) -> Option<AssistantMessageEvent> {
        self.events_rx.recv().await
    }

    /// Resolve the final [`AssistantMessage`] once the stream ends.
    pub async fn result(self) -> Option<AssistantMessage> {
        self.result_rx.await.ok()
    }
}

impl BotReplyEventSender {
    /// Push an event onto the stream.
    pub fn push(&self, event: AssistantMessageEvent) {
        let _ = self.events_tx.send(event);
    }

    /// Complete the stream with an optional final message.
    pub fn end(&self, message: Option<AssistantMessage>) {
        if let Some(msg) = message
            && let Ok(mut guard) = self.result_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(msg);
        }
    }
}

fn has_words_and_no_tool_call(message: Option<&AssistantMessage>) -> bool {
    let Some(msg) = message else {
        return false;
    };
    let mut words = false;
    for block in &msg.content {
        match block {
            Content::ToolCall(_) => return false,
            Content::Text(text) if !text.text.trim().is_empty() => words = true,
            _ => {}
        }
    }
    words
}

fn apply_event(partial: &mut AssistantMessage, event: &AssistantMessageEvent) {
    match event {
        AssistantMessageEvent::Start => {}
        AssistantMessageEvent::TextStart { content_index } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Text(TextContent { text: String::new(), text_signature: None })
            });
        }
        AssistantMessageEvent::TextDelta { content_index, delta } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Text(TextContent { text: String::new(), text_signature: None })
            });
            if let Some(Content::Text(t)) = partial.content.get_mut(*content_index) {
                t.text.push_str(delta);
            }
        }
        AssistantMessageEvent::TextEnd { content_index, content } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Text(TextContent { text: String::new(), text_signature: None })
            });
            if let Some(Content::Text(t)) = partial.content.get_mut(*content_index) {
                t.text.clone_from(content);
            }
        }
        AssistantMessageEvent::ThinkingStart { content_index } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Thinking(ThinkingContent { thinking: String::new(), thinking_signature: None, redacted: None })
            });
        }
        AssistantMessageEvent::ThinkingDelta { content_index, delta } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Thinking(ThinkingContent { thinking: String::new(), thinking_signature: None, redacted: None })
            });
            if let Some(Content::Thinking(t)) = partial.content.get_mut(*content_index) {
                t.thinking.push_str(delta);
            }
        }
        AssistantMessageEvent::ThinkingEnd { content_index, content } => {
            ensure_slot(&mut partial.content, *content_index, || {
                Content::Thinking(ThinkingContent { thinking: String::new(), thinking_signature: None, redacted: None })
            });
            if let Some(Content::Thinking(t)) = partial.content.get_mut(*content_index) {
                t.thinking.clone_from(content);
            }
        }
        AssistantMessageEvent::ToolcallStart { content_index, partial: call }
        | AssistantMessageEvent::ToolcallDelta { content_index, partial: call, .. } => {
            ensure_slot(&mut partial.content, *content_index, || Content::ToolCall(call.clone()));
            if let Some(slot) = partial.content.get_mut(*content_index) {
                *slot = Content::ToolCall(call.clone());
            }
        }
        AssistantMessageEvent::ToolcallEnd { content_index, tool_call } => {
            ensure_slot(&mut partial.content, *content_index, || Content::ToolCall(tool_call.clone()));
            if let Some(slot) = partial.content.get_mut(*content_index) {
                *slot = Content::ToolCall(tool_call.clone());
            }
        }
        AssistantMessageEvent::Done { message, .. } => {
            *partial = message.clone();
        }
        AssistantMessageEvent::Error { error, .. } => {
            *partial = error.clone();
        }
    }
}

fn ensure_slot(content: &mut Vec<Content>, index: usize, make: impl Fn() -> Content) {
    while content.len() <= index {
        content.push(make());
    }
}

struct TokioSilenceTimer {
    handle: tokio::task::JoinHandle<()>,
}

impl SilenceTimerHandle for TokioSilenceTimer {
    fn cancel(&self) {
        self.handle.abort();
    }
}

/// One tokio sleep per slice. A tokio sleep alone would do on macOS and Linux, where it pauses with
/// the computer; the slices keep a long wait honest on a host whose timers do not.
fn tokio_timer_options() -> AwakeTimeoutOptions {
    AwakeTimeoutOptions::new(
        AwakeTimeSource::Clock(Arc::new(SystemClock::new())),
        Arc::new(|callback, ms| {
            let handle = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                callback();
            });
            Box::new(TokioSilenceTimer { handle })
        }),
    )
}

fn awake_timer_factory(options: AwakeTimeoutOptions) -> SilenceTimerFactory {
    Arc::new(move |callback, ms| Box::new(set_awake_timeout(callback, ms, options.clone())))
}

struct SharedSilenceState {
    finished: bool,
    latest: Option<AssistantMessage>,
    timer: Option<Box<dyn SilenceTimerHandle>>,
    events_tx: Option<mpsc::UnboundedSender<AssistantMessageEvent>>,
    result_tx: Option<oneshot::Sender<AssistantMessage>>,
}

/// Open one model request through `open` (with an [`AbortHandle`] this wrapper can also abort)
/// and forward its events, ending the reply as finished if it goes silent after its words.
pub fn with_bot_reply_silence_limit(
    signal: Option<AbortHandle>,
    initial_partial: AssistantMessage,
    open: impl FnOnce(AbortHandle) -> BotReplyEventStream,
    options: BotReplySilenceOptions,
) -> BotReplyEventStream {
    let silence_ms = options.silence_ms.unwrap_or(BOT_REPLY_SILENCE_MS);
    let set_timer = options
        .set_timer
        .unwrap_or_else(|| awake_timer_factory(options.timer_options.unwrap_or_else(tokio_timer_options)));
    let on_silenced = options.on_silenced;

    let inner_abort = AbortHandle::new();
    if let Some(outer) = signal.as_ref() {
        if outer.is_aborted() {
            inner_abort.abort();
        } else {
            let outer_watch = outer.clone();
            let inner_watch = inner_abort.clone();
            tokio::spawn(async move {
                loop {
                    if outer_watch.is_aborted() {
                        inner_watch.abort();
                        break;
                    }
                    if inner_watch.is_aborted() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
        }
    }

    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let (result_tx, result_rx) = oneshot::channel();
    let state = Arc::new(Mutex::new(SharedSilenceState {
        finished: false,
        latest: None,
        timer: None,
        events_tx: Some(events_tx),
        result_tx: Some(result_tx),
    }));

    let mut source = open(inner_abort.clone());
    let state_task = Arc::clone(&state);
    let abort_task = inner_abort.clone();
    let mut partial = initial_partial;

    tokio::spawn(async move {
        let mut saw_event = false;
        while let Some(event) = source.next().await {
            saw_event = true;
            {
                let mut guard = state_task.lock().unwrap_or_else(|e| e.into_inner());
                if guard.finished {
                    return;
                }
                if let Some(tx) = guard.events_tx.as_ref() {
                    let _ = tx.send(event.clone());
                }
                match &event {
                    AssistantMessageEvent::Done { message, .. } => {
                        guard.finished = true;
                        if let Some(t) = guard.timer.take() {
                            t.cancel();
                        }
                        if let Some(rtx) = guard.result_tx.take() {
                            let _ = rtx.send(message.clone());
                        }
                        guard.events_tx = None;
                        return;
                    }
                    AssistantMessageEvent::Error { error, .. } => {
                        guard.finished = true;
                        if let Some(t) = guard.timer.take() {
                            t.cancel();
                        }
                        if let Some(rtx) = guard.result_tx.take() {
                            let _ = rtx.send(error.clone());
                        }
                        guard.events_tx = None;
                        return;
                    }
                    _ => {}
                }
                apply_event(&mut partial, &event);
                guard.latest = Some(partial.clone());
                if let Some(t) = guard.timer.take() {
                    t.cancel();
                }
                if has_words_and_no_tool_call(guard.latest.as_ref()) {
                    let state_cb = Arc::clone(&state_task);
                    let abort_cb = abort_task.clone();
                    let on_silenced_cb = on_silenced.clone();
                    let timer = set_timer(
                        Box::new(move || {
                            let silenced_msg = {
                                let mut g = state_cb.lock().unwrap_or_else(|e| e.into_inner());
                                if g.finished || !has_words_and_no_tool_call(g.latest.as_ref()) {
                                    return;
                                }
                                g.finished = true;
                                if let Some(t) = g.timer.take() {
                                    t.cancel();
                                }
                                let mut msg = g.latest.clone().unwrap_or_else(|| unreachable!());
                                msg.content.retain(|b| !matches!(b, Content::ToolCall(_)));
                                msg.stop_reason = StopReason::Stop;
                                if let Some(tx) = g.events_tx.as_ref() {
                                    let _ = tx.send(AssistantMessageEvent::Done {
                                        reason: StopReason::Stop,
                                        message: msg.clone(),
                                    });
                                }
                                g.events_tx = None;
                                if let Some(rtx) = g.result_tx.take() {
                                    let _ = rtx.send(msg.clone());
                                }
                                msg
                            };
                            abort_cb.abort();
                            if let Some(cb) = on_silenced_cb {
                                cb(&silenced_msg);
                            }
                        }),
                        silence_ms,
                    );
                    guard.timer = Some(timer);
                }
            }
        }
        let result_tx = {
            let mut guard = state_task.lock().unwrap_or_else(|e| e.into_inner());
            if guard.finished {
                return;
            }
            guard.finished = true;
            if let Some(t) = guard.timer.take() {
                t.cancel();
            }
            guard.events_tx = None;
            guard.result_tx.take()
        };
        if let Some(rtx) = result_tx
            && let Some(msg) = source.result().await
        {
            let _ = rtx.send(msg);
        } else if !saw_event {
            // Stream closed empty.
        }
    });

    BotReplyEventStream { events_rx, result_rx }
}
