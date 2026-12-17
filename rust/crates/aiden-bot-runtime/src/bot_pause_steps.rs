//! Ordered post-pause cleanup steps (`main/services/bot-runtime/bot-pause-steps.ts`) and the
//! legacy chat-stream work a pause stops (`llmClient.stopChatWork`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aiden_protocol::GenerationCancellationOrigin;
use aiden_subagents::child_runtime::SubagentRuntimeRegistry;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One post-pause step (`BotPauseStep`).
#[derive(Clone)]
pub struct BotPauseStep {
    pub run: Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    /// When `true`, started in order after prior steps finish, but not awaited by `pause`.
    pub background: bool,
}

/// Run `steps` in order; a failing step is reported via `on_error` and later steps still run.
pub async fn run_bot_pause_steps(
    bot_id: &str,
    steps: &[BotPauseStep],
    on_error: Arc<dyn Fn(&str, &str) + Send + Sync>,
) {
    for step in steps {
        let fut = (step.run)(bot_id.to_owned());
        let bot = bot_id.to_owned();
        let on_err = Arc::clone(&on_error);
        if step.background {
            tokio::spawn(async move {
                if let Err(err) = fut.await {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_err(&bot, &err)));
                }
            });
        } else if let Err(err) = fut.await {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_err(&bot, &err)));
        }
    }
}

struct LegacyChatEntry {
    chat_id: String,
    cancel: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    cancellation: Mutex<Option<GenerationCancellationOrigin>>,
    settled: AtomicBool,
}

/// The host for a Bot's legacy chat runs (paired-device and Remote turns): the equivalent of the
/// active generation map `llmClient.stopChatWork` drains. A host registers each running stream,
/// cancels every stream of a chat with `user_stop` (first writer wins), stops that chat's
/// subagents, and waits for the streams to settle within the grace.
#[derive(Clone)]
pub struct LegacyChatWorkHost {
    entries: Arc<Mutex<HashMap<String, Arc<LegacyChatEntry>>>>,
    subagents: Arc<SubagentRuntimeRegistry>,
    settlement_grace: Duration,
}

impl LegacyChatWorkHost {
    /// A host over `subagents`, waiting up to `settlement_grace` for a stopped chat to settle.
    pub fn new(subagents: Arc<SubagentRuntimeRegistry>, settlement_grace: Duration) -> Self {
        Self { entries: Arc::default(), subagents, settlement_grace }
    }

    /// Registers a running stream of `chat_id` and returns its handle. The caller settles the
    /// handle when the stream and its tools have unwound.
    pub fn start_stream(&self, stream_id: &str, chat_id: &str) -> LegacyChatStream {
        let entry = Arc::new(LegacyChatEntry {
            chat_id: chat_id.to_owned(),
            cancel: Mutex::new(None),
            cancellation: Mutex::new(None),
            settled: AtomicBool::new(false),
        });
        lock(&self.entries).insert(stream_id.to_owned(), Arc::clone(&entry));
        LegacyChatStream { host: self.clone(), stream_id: stream_id.to_owned(), entry }
    }

    /// Whether `chat_id` still has a registered stream. Turns queued behind a chat's stream are
    /// outside this registry; a caller with a turn lease includes them in its own busy check.
    pub fn is_busy(&self, chat_id: &str) -> bool {
        lock(&self.entries).values().any(|entry| entry.chat_id == chat_id && !entry.settled.load(Ordering::Acquire))
    }

    /// Stop every stream of `chat_id` as the person's Stop (`user_stop`), stop its subagents,
    /// and wait for the chat's streams to settle. Returns `false` if the grace ran out first.
    pub async fn stop_chat_work(&self, chat_id: &str) -> Result<bool, String> {
        let targets: Vec<Arc<LegacyChatEntry>> = lock(&self.entries)
            .values()
            .filter(|entry| entry.chat_id == chat_id && !entry.settled.load(Ordering::Acquire))
            .cloned()
            .collect();
        for entry in targets {
            let hook = {
                let mut cancellation = lock(&entry.cancellation);
                if cancellation.is_some() {
                    None
                } else {
                    *cancellation = Some(GenerationCancellationOrigin::UserStop);
                    lock(&entry.cancel).clone()
                }
            };
            if let Some(hook) = hook {
                hook();
            }
        }
        self.subagents.abort_chat(chat_id).await;
        let deadline = tokio::time::Instant::now() + self.settlement_grace;
        loop {
            if !self.is_busy(chat_id) {
                return Ok(true);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(10).min(remaining)).await;
        }
    }
}

/// One running legacy chat stream registered in a [`LegacyChatWorkHost`].
#[derive(Clone)]
pub struct LegacyChatStream {
    host: LegacyChatWorkHost,
    stream_id: String,
    entry: Arc<LegacyChatEntry>,
}

impl LegacyChatStream {
    /// Sets the stream's abort hook, called once when the stream is stopped.
    pub fn on_cancel(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.entry.cancel) = Some(hook);
    }

    /// The chat this stream belongs to.
    pub fn chat_id(&self) -> &str {
        &self.entry.chat_id
    }

    /// Why the stream was cancelled, first writer wins (`active.get(streamId).cancellationOrigin`).
    pub fn cancellation_origin(&self) -> Option<GenerationCancellationOrigin> {
        *lock(&self.entry.cancellation)
    }

    /// Whether the stream has settled and left the host.
    pub fn is_settled(&self) -> bool {
        self.entry.settled.load(Ordering::Acquire)
    }

    /// Marks the stream and its tools settled, removing it from the host.
    pub fn settle(&self) {
        if self.entry.settled.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut entries = lock(&self.host.entries);
        if entries.get(&self.stream_id).is_some_and(|entry| Arc::ptr_eq(entry, &self.entry)) {
            entries.remove(&self.stream_id);
        }
    }
}
