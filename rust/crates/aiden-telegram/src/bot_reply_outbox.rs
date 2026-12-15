//! Telegram ingress and durable reply outbox for Bot sessions.
//! Port of `main/services/telegram/bot-reply-outbox.ts`.

use aiden_core::{Clock, SystemClock};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_fs::{WriteAtomic, write_file_atomic};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

/// Prefix prepended to the single duplicate-labelled redelivery attempt.
pub const MAY_BE_DUPLICATE_PREFIX: &str = "(may be a duplicate)";
const MAX_SETTLED_ROWS: usize = 500;

/// Durable state machine for a Bot reply outbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotReplyRowState {
    Awaiting,
    Pending,
    Sending,
    Sent,
    Interrupted,
    Dismissed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BotReplyRowEvent {
    Answered,
    TurnInterrupted,
    TurnDismissed,
    SendStarted,
    RedeliveryStarted,
    SendConfirmed,
    SendAbandoned,
}

fn advance_bot_reply_row(state: BotReplyRowState, event: BotReplyRowEvent) -> Option<BotReplyRowState> {
    use BotReplyRowEvent::*;
    use BotReplyRowState::*;
    match (event, state) {
        (Answered, Awaiting | Interrupted) => Some(Pending),
        (TurnInterrupted, Awaiting | Interrupted) => Some(Interrupted),
        (TurnDismissed, Awaiting | Interrupted) => Some(Dismissed),
        (SendStarted, Pending) => Some(Sending),
        (RedeliveryStarted, Sending) => Some(Sending),
        (SendConfirmed, Sending) => Some(Sent),
        (SendAbandoned, Pending | Sending) => Some(Failed),
        _ => None,
    }
}

/// One persisted row in the Telegram Bot reply outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotReplyRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_incarnation: Option<String>,
    pub request_id: String,
    pub bot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub submission_id: String,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub state: BotReplyRowState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redelivered: Option<bool>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OutboxFile {
    version: u32,
    rows: Vec<BotReplyRow>,
}

/// Busy policy for a Telegram Bot submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotWhenBusy {
    Steer,
    FollowUp,
}

/// An image forwarded into a Bot session submission (`type: "image"`, the only input kind Bots take).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "image", rename_all = "camelCase")]
pub struct BotInputAttachment {
    pub mime_type: String,
    /// Base64 bytes.
    pub data: String,
}

/// Inbound Telegram message targeting a bound Bot.
#[derive(Debug, Clone)]
pub struct TelegramBotMessage {
    pub bot_id: String,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub message_id: Option<i64>,
    pub callback_query_id: Option<String>,
    pub owner_user_id: i64,
    pub text: String,
    pub when_busy: Option<BotWhenBusy>,
    pub attachments: Vec<BotInputAttachment>,
}

/// Reply delivered to Telegram transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramBotReply {
    pub bot_id: Option<String>,
    pub bot_incarnation: Option<String>,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub text: String,
}

/// Publication fence checked before persisting a routine or peer-final outbox row.
#[async_trait]
pub trait OutboxPublicationFence: Send + Sync {
    async fn assert_current(&self) -> Result<(), String>;
}

/// Routine or peer-final delivery enqueued to the Bot's bound Telegram chat.
#[derive(Clone)]
pub struct TelegramBotRoutineDelivery {
    pub bot_incarnation: Option<String>,
    pub publication: Option<Arc<dyn OutboxPublicationFence>>,
    pub bot_id: String,
    pub request_id: String,
    pub routine_name: String,
    pub text: String,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
}

/// Input to `BotSessionPort::send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSessionSendInput {
    pub text: String,
    pub request_id: String,
    pub when_busy: Option<BotWhenBusy>,
    pub attachments: Vec<BotInputAttachment>,
}

/// Result of `BotSessionPort::send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSessionSendResult {
    pub submission_id: String,
    pub deduped: bool,
}

/// Refusal/error from `BotSessionPort::send`.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BotSessionSendError {
    #[error("Bot is paused by person")]
    PausedByPerson,
    #[error("{0}")]
    SpendingLimit(String),
    /// A typed `BotSessionError`: `reason` is its `BotSessionErrorReason` code.
    #[error("{message}")]
    Session { reason: String, message: String },
    #[error("{0}")]
    Other(String),
}

/// Outcome of `BotSessionPort::await_reply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotReplyOutcome {
    Completed { text: String },
    Failed { error: String },
    Interrupted { settled: bool },
}

/// The `kind` of a `BotSessionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSessionStateKind {
    Idle,
    Running,
    Interrupted,
    /// The Bot has no AI model configured.
    NeedsModel,
    /// The Bot has a model, but it cannot be used right now.
    ModelError,
    /// Another live Aiden process holds this Bot.
    Unavailable,
    Paused,
}

/// Minimal Bot session surface needed by [`TelegramBotIngress`].
#[async_trait]
pub trait BotSessionPort: Send + Sync {
    async fn send(&self, bot_id: &str, input: BotSessionSendInput)
    -> Result<BotSessionSendResult, BotSessionSendError>;

    async fn await_reply(
        &self,
        bot_id: &str,
        submission_id: &str,
        cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String>;
}

/// Delivery and policy seams for [`TelegramBotIngress`].
#[async_trait]
pub trait TelegramBotIngressHost: Send + Sync {
    async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String>;

    async fn routine_target_enabled(&self, _row: &BotReplyRow) -> bool {
        false
    }

    async fn bot_name(&self, _bot_id: &str) -> Option<String> {
        None
    }

    fn on_error(&self, _message: &str, _cause: &str) {}
}

/// Error returned when a Bot session accepted a turn but the outbox row could not be recorded.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum AdmitError {
    #[error("{0}")]
    AdmittedUnrecorded(String),
    /// The Bot refused the turn with a typed `BotSessionErrorReason`.
    #[error("{message}")]
    Session { reason: String, message: String },
    #[error("{0}")]
    Rejected(String),
}

/// Result of [`TelegramBotIngress::admit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmitResult {
    pub request_id: String,
    pub deduped: bool,
    pub paused: bool,
}

/// Format a routine row's text: bold escaped routine name + reply body.
pub fn telegram_routine_text(routine_name: &str, text: &str) -> String {
    let mut escaped = String::with_capacity(routine_name.len());
    for ch in routine_name.trim().chars() {
        if matches!(ch, '\\' | '*' | '_' | '`' | '[' | ']' | '~' | '|') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    format!("**{escaped}**\n\n{text}")
}

/// Fixed paused notice sent to Telegram when a message hits a paused Bot.
pub fn telegram_bot_paused_line(name: Option<&str>) -> String {
    let display = name.map(str::trim).filter(|s| !s.is_empty());
    format!("{} is paused. Resume it in Aiden to continue.", display.unwrap_or("This Bot"))
}

/// Build the stable request id `tg:<bot>:<chat>:<thread>:<message|cbq:id>`.
pub fn telegram_bot_request_id(
    bot_id: &str,
    chat_id: i64,
    thread_id: Option<i64>,
    message_id: Option<i64>,
    callback_query_id: Option<&str>,
) -> Result<String, String> {
    let thread = thread_id.unwrap_or(0);
    if let Some(cbq) = callback_query_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(format!("tg:{bot_id}:{chat_id}:{thread}:cbq:{cbq}"));
    }
    if let Some(mid) = message_id.filter(|&m| m > 0 && m <= 9_007_199_254_740_991) {
        return Ok(format!("tg:{bot_id}:{chat_id}:{thread}:{mid}"));
    }
    Err("Telegram Bot admission requires a positive messageId or callbackQueryId.".to_owned())
}

fn system_now_ms() -> i64 {
    SystemClock::new().now_ms()
}

struct OutboxRuntime {
    cached: Option<OutboxFile>,
}

struct TrackingSet {
    tracking: HashSet<String>,
    delivering: HashSet<String>,
    recheck: HashSet<String>,
    /// Background tasks that have not finished yet.
    active: usize,
}

/// Durable Telegram Bot ingress and reply outbox.
#[derive(Clone)]
pub struct TelegramBotIngress {
    inner: Arc<IngressInner>,
}

/// Clears one background task's marks even when the task panics, so a later event can retry the row.
struct TaskGuard {
    inner: Arc<IngressInner>,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        let remaining = {
            let mut sets = self.inner.lock_sets();
            sets.active -= 1;
            sets.active
        };
        if remaining == 0 {
            self.inner.settled.notify_waiters();
        }
    }
}

#[derive(Clone, Copy)]
enum MarkKind {
    Tracking,
    Delivering,
}

struct MarkGuard {
    inner: Arc<IngressInner>,
    kind: MarkKind,
    request_id: String,
    armed: bool,
}

impl MarkGuard {
    /// The mark was already cleared by hand.
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for MarkGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut sets = self.inner.lock_sets();
        match self.kind {
            MarkKind::Tracking => sets.tracking.remove(&self.request_id),
            MarkKind::Delivering => sets.delivering.remove(&self.request_id),
        };
    }
}

struct IngressInner {
    file: PathBuf,
    session: Arc<dyn BotSessionPort>,
    host: Arc<dyn TelegramBotIngressHost>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    stopper: CancellationToken,
    file_lock: AsyncMutex<OutboxRuntime>,
    sets: std::sync::Mutex<TrackingSet>,
    settled: Notify,
    runtime: Option<Handle>,
}

impl IngressInner {
    fn lock_sets(&self) -> std::sync::MutexGuard<'_, TrackingSet> {
        self.sets.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn report(&self, cause: &str) {
        self.host.on_error("Telegram Bot reply delivery failed.", cause);
    }
}

impl TelegramBotIngress {
    pub fn new(
        file: PathBuf,
        session: Arc<dyn BotSessionPort>,
        host: Arc<dyn TelegramBotIngressHost>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        Self {
            inner: Arc::new(IngressInner {
                file,
                session,
                host,
                now: now.unwrap_or_else(|| Arc::new(system_now_ms)),
                stopper: CancellationToken::new(),
                file_lock: AsyncMutex::new(OutboxRuntime { cached: None }),
                sets: std::sync::Mutex::new(TrackingSet {
                    tracking: HashSet::new(),
                    delivering: HashSet::new(),
                    recheck: HashSet::new(),
                    active: 0,
                }),
                settled: Notify::new(),
                runtime: Handle::try_current().ok(),
            }),
        }
    }

    fn load_file_from_disk(path: &PathBuf) -> Result<OutboxFile, String> {
        match fs::read_to_string(path) {
            Ok(raw) => {
                let parsed: OutboxFile =
                    serde_json::from_str(&raw).map_err(|_| "Unreadable Telegram Bot outbox.".to_owned())?;
                if parsed.version != 1 {
                    return Err("Unreadable Telegram Bot outbox.".to_owned());
                }
                Ok(parsed)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(OutboxFile { version: 1, rows: Vec::new() }),
            Err(e) => Err(e.to_string()),
        }
    }

    fn persist_file(path: &Path, file: &mut OutboxFile) -> Result<(), String> {
        let settled_indices: Vec<usize> = file
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                matches!(r.state, BotReplyRowState::Sent | BotReplyRowState::Failed | BotReplyRowState::Dismissed)
            })
            .map(|(i, _)| i)
            .collect();
        if settled_indices.len() > MAX_SETTLED_ROWS {
            let drop_count = settled_indices.len() - MAX_SETTLED_ROWS;
            let drop_set: HashSet<usize> = settled_indices.into_iter().take(drop_count).collect();
            let mut idx = 0;
            file.rows.retain(|_| {
                let keep = !drop_set.contains(&idx);
                idx += 1;
                keep
            });
        }
        let bytes = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
        write_file_atomic(
            path,
            &bytes,
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn with_file<R, F>(&self, action: F) -> Result<R, String>
    where
        F: FnOnce(&mut OutboxFile) -> Result<R, String>,
    {
        let mut guard = self.inner.file_lock.lock().await;
        if guard.cached.is_none() {
            guard.cached = Some(Self::load_file_from_disk(&self.inner.file)?);
        }
        let Some(file) = guard.cached.as_mut() else {
            return Err("Outbox cache not initialized.".to_owned());
        };
        match action(file) {
            Ok(val) => Ok(val),
            Err(err) => {
                guard.cached = None;
                Err(err)
            }
        }
    }

    async fn advance<F>(
        &self,
        request_id: &str,
        event: BotReplyRowEvent,
        change: F,
    ) -> Result<Option<BotReplyRow>, String>
    where
        F: FnOnce(&mut BotReplyRow),
    {
        let now = (self.inner.now)();
        let path = self.inner.file.clone();
        self.with_file(|file| {
            let Some(row) = file.rows.iter_mut().find(|r| r.request_id == request_id) else {
                return Ok(None);
            };
            let Some(next) = advance_bot_reply_row(row.state, event) else {
                return Ok(None);
            };
            row.state = next;
            change(row);
            row.updated_at = now;
            let cloned = row.clone();
            Self::persist_file(&path, file)?;
            Ok(Some(cloned))
        })
        .await
    }

    /// Run background work on the runtime this ingress was built on: state
    /// changes may arrive from a thread that is not a runtime worker.
    fn spawn_bg(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let Some(runtime) = Handle::try_current().ok().or_else(|| self.inner.runtime.clone()) else {
            self.inner.report("The Telegram Bot outbox is not running on a Tokio runtime.");
            return;
        };
        self.inner.lock_sets().active += 1;
        let guard = TaskGuard { inner: Arc::clone(&self.inner) };
        runtime.spawn(async move {
            let _guard = guard;
            fut.await;
        });
    }

    async fn attempt_delivery(&self, request_id: &str, duplicate: bool) -> Result<(), String> {
        let expected_state = if duplicate { BotReplyRowState::Sending } else { BotReplyRowState::Pending };
        let queued = self
            .with_file(|file| {
                Ok(file.rows.iter().find(|r| r.request_id == request_id && r.state == expected_state).cloned())
            })
            .await?;
        let Some(queued) = queued else {
            return Ok(());
        };
        if queued.kind.as_deref() == Some("routine") && !self.inner.host.routine_target_enabled(&queued).await {
            self.advance(request_id, BotReplyRowEvent::SendAbandoned, |_| {}).await?;
            return Ok(());
        }
        let row = if duplicate {
            self.advance(request_id, BotReplyRowEvent::RedeliveryStarted, |r| {
                r.redelivered = Some(true);
            })
            .await?
        } else {
            self.advance(request_id, BotReplyRowEvent::SendStarted, |_| {}).await?
        };
        let Some(row) = row else {
            return Ok(());
        };
        let Some(ref raw_text) = row.text else {
            return Ok(());
        };
        if row.kind.as_deref() == Some("routine") && !self.inner.host.routine_target_enabled(&row).await {
            self.advance(request_id, BotReplyRowEvent::SendAbandoned, |_| {}).await?;
            return Ok(());
        }
        let text = if duplicate { format!("{MAY_BE_DUPLICATE_PREFIX} {raw_text}") } else { raw_text.clone() };
        let reply = TelegramBotReply {
            bot_id: row.bot_incarnation.as_ref().map(|_| row.bot_id.clone()),
            bot_incarnation: row.bot_incarnation.clone(),
            chat_id: row.chat_id,
            thread_id: row.thread_id,
            owner_user_id: row.owner_user_id,
            text,
        };
        if let Err(cause) = self.inner.host.deliver(reply).await {
            if !duplicate {
                return Box::pin(self.attempt_delivery(request_id, true)).await;
            }
            self.advance(request_id, BotReplyRowEvent::SendAbandoned, |_| {}).await?;
            return Err(cause);
        }
        self.advance(request_id, BotReplyRowEvent::SendConfirmed, |_| {}).await?;
        Ok(())
    }

    async fn deliver_row(&self, request_id: &str, duplicate: bool) {
        if !self.inner.lock_sets().delivering.insert(request_id.to_owned()) {
            return;
        }
        let mark = MarkGuard {
            inner: Arc::clone(&self.inner),
            kind: MarkKind::Delivering,
            request_id: request_id.to_owned(),
            armed: true,
        };
        let result = self.attempt_delivery(request_id, duplicate).await;
        drop(mark);
        if let Err(cause) = result {
            self.inner.report(&cause);
        }
    }

    /// Wait for one submission's answer and record what it came to.
    async fn settle_reply(&self, row: &BotReplyRow) -> Result<(), String> {
        let outcome =
            match self.inner.session.await_reply(&row.bot_id, &row.submission_id, self.inner.stopper.clone()).await {
                Ok(outcome) => outcome,
                Err(_) if self.inner.stopper.is_cancelled() => return Ok(()),
                Err(cause) => return Err(cause),
            };
        let text = match outcome {
            BotReplyOutcome::Interrupted { settled } => {
                let event = if settled { BotReplyRowEvent::TurnDismissed } else { BotReplyRowEvent::TurnInterrupted };
                self.advance(&row.request_id, event, |_| {}).await?;
                return Ok(());
            }
            BotReplyOutcome::Completed { text } => text,
            BotReplyOutcome::Failed { error } => format!("⚠️ Error: {error}"),
        };
        if self.advance(&row.request_id, BotReplyRowEvent::Answered, |r| r.text = Some(text)).await?.is_some() {
            self.deliver_row(&row.request_id, false).await;
        }
        Ok(())
    }

    fn track_once(&self, row: BotReplyRow) {
        if !self.inner.lock_sets().tracking.insert(row.request_id.clone()) {
            return;
        }
        let mark = MarkGuard {
            inner: Arc::clone(&self.inner),
            kind: MarkKind::Tracking,
            request_id: row.request_id.clone(),
            armed: true,
        };
        let ingress = self.clone();
        self.spawn_bg(async move {
            if let Err(cause) = ingress.settle_reply(&row).await {
                ingress.inner.report(&cause);
            }
            let recheck = {
                let mut sets = ingress.inner.lock_sets();
                sets.tracking.remove(&row.request_id);
                sets.recheck.remove(&row.request_id) && !ingress.inner.stopper.is_cancelled()
            };
            // The mark was cleared together with the recheck flag above, so a
            // state change from here on starts its own wait.
            mark.disarm();
            if !recheck {
                return;
            }
            match ingress.row(&row.request_id).await {
                Ok(Some(current)) if current.state == BotReplyRowState::Interrupted => ingress.track_once(current),
                Ok(_) => {}
                Err(cause) => ingress.inner.report(&cause),
            }
        });
    }

    async fn row(&self, request_id: &str) -> Result<Option<BotReplyRow>, String> {
        self.with_file(|file| Ok(file.rows.iter().find(|r| r.request_id == request_id).cloned())).await
    }

    /// Tell the chat why its Bot took nothing; the refusal itself is the answer.
    async fn deliver_refusal(&self, message: &TelegramBotMessage, text: String) {
        let reply = TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: message.chat_id,
            thread_id: message.thread_id,
            owner_user_id: message.owner_user_id,
            text,
        };
        if let Err(cause) = self.inner.host.deliver(reply).await {
            self.inner.host.on_error("Telegram could not tell a chat its Bot is paused.", &cause);
        }
    }

    /// Durably admit one Telegram message for a bound Bot.
    pub async fn admit(&self, message: TelegramBotMessage) -> Result<AdmitResult, AdmitError> {
        let request_id = telegram_bot_request_id(
            &message.bot_id,
            message.chat_id,
            message.thread_id,
            message.message_id,
            message.callback_query_id.as_deref(),
        )
        .map_err(AdmitError::Rejected)?;

        let known = self.row(&request_id).await.map_err(AdmitError::Rejected)?;

        if let Some(row) = known {
            if row.state == BotReplyRowState::Awaiting {
                self.track_once(row);
            }
            return Ok(AdmitResult { request_id, deduped: true, paused: false });
        }

        let sent = self
            .inner
            .session
            .send(
                &message.bot_id,
                BotSessionSendInput {
                    text: message.text.clone(),
                    request_id: request_id.clone(),
                    when_busy: message.when_busy,
                    attachments: message.attachments.clone(),
                },
            )
            .await;
        let admitted = match sent {
            Ok(admitted) => admitted,
            Err(BotSessionSendError::PausedByPerson) => {
                let name = self.inner.host.bot_name(&message.bot_id).await;
                self.deliver_refusal(&message, telegram_bot_paused_line(name.as_deref())).await;
                return Ok(AdmitResult { request_id, deduped: false, paused: true });
            }
            Err(BotSessionSendError::SpendingLimit(line)) => {
                self.deliver_refusal(&message, line).await;
                return Ok(AdmitResult { request_id, deduped: false, paused: true });
            }
            Err(BotSessionSendError::Session { reason, message }) => {
                return Err(AdmitError::Session { reason, message });
            }
            Err(BotSessionSendError::Other(cause)) => return Err(AdmitError::Rejected(cause)),
        };

        let now = (self.inner.now)();
        let path = self.inner.file.clone();
        let row_res = self
            .with_file(|file| {
                if file.rows.iter().any(|r| r.request_id == request_id) {
                    return Ok(None);
                }
                let created = BotReplyRow {
                    bot_incarnation: None,
                    request_id: request_id.clone(),
                    bot_id: message.bot_id.clone(),
                    kind: None,
                    submission_id: admitted.submission_id.clone(),
                    chat_id: message.chat_id,
                    thread_id: message.thread_id,
                    owner_user_id: message.owner_user_id,
                    state: BotReplyRowState::Awaiting,
                    text: None,
                    redelivered: None,
                    updated_at: now,
                };
                file.rows.push(created.clone());
                Self::persist_file(&path, file)?;
                Ok(Some(created))
            })
            .await;

        let created = match row_res {
            Ok(opt) => opt,
            Err(cause) => return Err(AdmitError::AdmittedUnrecorded(cause)),
        };
        let deduped = admitted.deduped || created.is_none();
        if let Some(row) = created {
            self.track_once(row);
        }
        Ok(AdmitResult { request_id, deduped, paused: false })
    }

    /// Durably queue a routine result for the bound chat and send it in the background.
    pub async fn enqueue_routine_delivery(&self, delivery: TelegramBotRoutineDelivery) -> Result<bool, String> {
        if self.inner.stopper.is_cancelled() {
            return Ok(false);
        }
        let mut guard = self.inner.file_lock.lock().await;
        if guard.cached.is_none() {
            guard.cached = Some(Self::load_file_from_disk(&self.inner.file)?);
        }
        if let Some(ref pub_fence) = delivery.publication
            && let Err(e) = pub_fence.assert_current().await
        {
            guard.cached = None;
            return Err(e);
        }
        let Some(file) = guard.cached.as_mut() else {
            return Err("Outbox cache not initialized.".to_owned());
        };
        if file.rows.iter().any(|r| r.request_id == delivery.request_id) {
            return Ok(false);
        }
        file.rows.push(BotReplyRow {
            bot_incarnation: delivery.bot_incarnation.clone(),
            request_id: delivery.request_id.clone(),
            bot_id: delivery.bot_id.clone(),
            kind: Some("routine".to_owned()),
            submission_id: String::new(),
            chat_id: delivery.chat_id,
            thread_id: delivery.thread_id,
            owner_user_id: delivery.owner_user_id,
            state: BotReplyRowState::Pending,
            text: Some(telegram_routine_text(&delivery.routine_name, &delivery.text)),
            redelivered: None,
            updated_at: (self.inner.now)(),
        });
        if let Some(ref pub_fence) = delivery.publication
            && let Err(e) = pub_fence.assert_current().await
        {
            guard.cached = None;
            return Err(e);
        }
        if let Err(e) = Self::persist_file(&self.inner.file, file) {
            guard.cached = None;
            return Err(e);
        }
        drop(guard);

        let ingress = self.clone();
        let req_id = delivery.request_id;
        self.spawn_bg(async move {
            ingress.deliver_row(&req_id, false).await;
        });
        Ok(true)
    }

    /// Startup recovery: resume waiting, deliver saved replies, redeliver ambiguous sends once.
    pub async fn recover(&self) -> Result<(), String> {
        let rows = self.rows().await?;
        for row in rows {
            if self.inner.lock_sets().delivering.contains(&row.request_id) {
                continue;
            }
            match row.state {
                BotReplyRowState::Awaiting | BotReplyRowState::Interrupted => {
                    self.track_once(row);
                }
                BotReplyRowState::Pending => {
                    let ingress = self.clone();
                    let req_id = row.request_id;
                    self.spawn_bg(async move {
                        ingress.deliver_row(&req_id, false).await;
                    });
                }
                BotReplyRowState::Sending => {
                    if row.redelivered == Some(true) {
                        self.advance(&row.request_id, BotReplyRowEvent::SendAbandoned, |_| {}).await?;
                    } else {
                        let ingress = self.clone();
                        let req_id = row.request_id;
                        self.spawn_bg(async move {
                            ingress.deliver_row(&req_id, true).await;
                        });
                    }
                }
                BotReplyRowState::Sent | BotReplyRowState::Dismissed | BotReplyRowState::Failed => {}
            }
        }
        Ok(())
    }

    /// Notify the outbox when a Bot's session state changes (e.g. Resume or Dismiss).
    pub fn bot_state_changed(&self, bot_id: &str, kind: BotSessionStateKind) {
        if matches!(kind, BotSessionStateKind::Interrupted | BotSessionStateKind::Paused)
            || self.inner.stopper.is_cancelled()
        {
            return;
        }
        let ingress = self.clone();
        let bot_id = bot_id.to_owned();
        self.spawn_bg(async move {
            let rows = match ingress.rows().await {
                Ok(rows) => rows,
                Err(cause) => return ingress.inner.report(&cause),
            };
            for row in rows {
                if row.bot_id != bot_id
                    || !matches!(row.state, BotReplyRowState::Interrupted | BotReplyRowState::Awaiting)
                {
                    continue;
                }
                let is_tracking = {
                    let mut sets = ingress.inner.lock_sets();
                    let tracking = sets.tracking.contains(&row.request_id);
                    if tracking {
                        sets.recheck.insert(row.request_id.clone());
                    }
                    tracking
                };
                if !is_tracking && row.state == BotReplyRowState::Interrupted {
                    ingress.track_once(row);
                }
            }
        });
    }

    pub async fn rows(&self) -> Result<Vec<BotReplyRow>, String> {
        self.with_file(|file| Ok(file.rows.clone())).await
    }

    /// Wait until all background tracking and delivery tasks have completed.
    pub async fn idle(&self) {
        loop {
            let settled = self.inner.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if self.inner.lock_sets().active == 0 {
                return;
            }
            settled.await;
        }
    }

    pub fn stop(&self) {
        self.inner.stopper.cancel();
    }
}
