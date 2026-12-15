//! Telegram service core — the polling orchestrator that ties together
//! inbound handling, owner pairing, queue dispatch, durable Bot ingress,
//! operator controls, and outbound reply delivery.
//! Port of `main/services/telegram/telegram-service-core.ts`.

mod callbacks;
mod commands;
mod controls;
mod delivery;
mod dispatch;
mod help;
mod host;
mod poll;
mod updates;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::bot_api::{SendMessageParams, TelegramApiError};
use crate::bot_reply_outbox::AdmitError;
use crate::controls::{TELEGRAM_COMMANDS, telegram_bot_commands};
use crate::markdown::slice_utf16_prefix;
use crate::outbound::TelegramButtonStore;
use crate::queue::{
    QueuedTelegramTurn, TelegramBotBindingSnapshot, TelegramQueue, TelegramQueueCapacityError, TelegramQueueGates,
    assert_telegram_queue_capacity,
};
use crate::types::{PatchField, TelegramSettingsPatch};

pub use help::{TELEGRAM_DURABLE_BOT_HELP_TEXT, TELEGRAM_HELP_TEXT};
pub use host::*;

const ERROR_SLEEP_MS: u64 = 3_000;
/// Longest pause between retries of one update that keeps failing.
const MAX_UPDATE_RETRY_SLEEP_MS: u64 = 60_000;
/// Attempts one update gets before it is reported to its chat and skipped.
const MAX_UPDATE_ATTEMPTS: u32 = 5;
const MAX_DIAGNOSTICS: usize = 50;

/// Bot session failures that recur on every redelivery until the person acts.
pub const TERMINAL_BOT_SESSION_REASONS: &[&str] =
    &["needs_model", "model_error", "unavailable", "access_changed", "bot_missing", "bot_deleted"];

/// High-level lifecycle status of a Telegram profile bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelegramServiceStatus {
    Disabled,
    Idle,
    Polling,
    Error,
}

/// Diagnostic event recorded in the bounded ring buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramDiagnosticEvent {
    pub at: i64,
    /// `info`, `warning`, `error` or `recovery`.
    pub level: String,
    pub message: String,
}

/// Snapshot of a Telegram profile bridge's runtime state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramServiceState {
    pub status: TelegramServiceStatus,
    pub bot_username: Option<String>,
    pub last_error: Option<String>,
    pub queued_count: usize,
    pub recent_diagnostics: Vec<TelegramDiagnosticEvent>,
}

/// Why one update, command or turn failed. `Display` is the text shown to the person.
#[derive(Debug, Clone, Error)]
enum CoreError {
    #[error(transparent)]
    Capacity(#[from] TelegramQueueCapacityError),
    #[error(transparent)]
    Api(#[from] TelegramApiError),
    #[error(transparent)]
    Admission(#[from] AdmitError),
    #[error("{0}")]
    Other(String),
}

impl From<String> for CoreError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for CoreError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

impl CoreError {
    /// An accepted Bot turn whose reply row is not yet durable; skipping its update would lose the answer.
    fn is_admitted_unrecorded(&self) -> bool {
        matches!(self, Self::Admission(AdmitError::AdmittedUnrecorded(_)))
    }

    fn is_terminal_bot_session(&self) -> bool {
        matches!(self, Self::Admission(AdmitError::Session { reason, .. })
            if TERMINAL_BOT_SESSION_REASONS.contains(&reason.as_str()))
    }
}

/// The pause before attempt `attempts + 1` of something that keeps failing.
fn retry_pause_ms(attempts: u32) -> u64 {
    ERROR_SLEEP_MS.saturating_mul(1 << attempts.saturating_sub(1).min(16)).min(MAX_UPDATE_RETRY_SLEEP_MS)
}

/// Stable composite key for a Telegram Bot binding (or `"unbound"`).
pub fn telegram_bot_binding_key(binding: Option<&TelegramBotBindingSnapshot>) -> String {
    let Some(b) = binding else {
        return "unbound".to_owned();
    };
    let thread = b.thread_id.map_or_else(|| "dm".to_owned(), |t| t.to_string());
    format!(
        "{}:{}:{thread}:{}:{}:{}:{}:{}",
        b.profile, b.chat_id, b.owner_user_id, b.bot_id, b.workspace_id, b.backing_workspace_id, b.backing_chat_id
    )
}

/// Compaction confirmation callback data, fenced to the exact Bot binding.
pub fn telegram_compaction_callback(binding: Option<&TelegramBotBindingSnapshot>) -> String {
    let Some(b) = binding else {
        return "compact:yes".to_owned();
    };
    let payload = serde_json::json!([
        b.profile,
        b.chat_id,
        b.thread_id,
        b.owner_user_id,
        b.bot_id,
        b.backing_workspace_id,
        b.backing_chat_id,
    ]);
    let digest = Sha256::digest(payload.to_string().as_bytes());
    let hex: String = digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    format!("compact:yes:{hex}")
}

/// Dispatch gates shared with the queue. Written only while the state lock is held.
#[derive(Default)]
struct ServiceGates {
    active: AtomicBool,
    pending_dispatch: AtomicBool,
}

impl TelegramQueueGates for ServiceGates {
    fn is_active(&self) -> bool {
        ServiceGates::is_active(self)
    }
    fn has_pending_dispatch(&self) -> bool {
        self.pending_dispatch.load(Ordering::SeqCst)
    }
}

impl ServiceGates {
    fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    fn set(&self, active: bool, pending_dispatch: bool) {
        self.active.store(active, Ordering::SeqCst);
        self.pending_dispatch.store(pending_dispatch, Ordering::SeqCst);
    }
    fn busy(&self) -> bool {
        self.is_active() || self.has_pending_dispatch()
    }
}

/// The running Pi stream of the active turn.
#[derive(Clone)]
struct ActiveStream {
    stream_id: String,
    owner_document_id: String,
}

/// One dispatched turn's cancellation, identified so a command can tell it from its successor.
#[derive(Clone)]
struct DispatchCancellation {
    id: u64,
    token: CancellationToken,
}

/// An album collecting its items.
struct MediaGroup {
    turn: QueuedTelegramTurn,
    explicit_text: String,
    timer: AlbumTimer,
}

struct AlbumTimer {
    id: u64,
    cancel: CancellationToken,
}

/// An album being handed to a durable Bot session.
struct RetryingMediaGroup {
    turn: QueuedTelegramTurn,
    cancel: CancellationToken,
    admitted: bool,
}

struct CoreState {
    started: bool,
    session: Option<CancellationToken>,
    processing_updates: bool,
    active_chat_id: Option<String>,
    active_input: Option<QueuedTelegramTurn>,
    active_stream: Option<ActiveStream>,
    dispatch_cancellation: Option<DispatchCancellation>,
    bot_username: Option<String>,
    bot_topics_enabled: Option<bool>,
    last_error: Option<String>,
    queue: TelegramQueue,
    media_groups: IndexMap<String, MediaGroup>,
    retrying_media_groups: IndexMap<u64, RetryingMediaGroup>,
    diagnostics: Vec<TelegramDiagnosticEvent>,
    typing_active: bool,
    next_id: u64,
}

impl CoreState {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn clear_media_groups(&mut self) {
        for (_, group) in self.media_groups.drain(..) {
            group.timer.cancel.cancel();
        }
        for (_, group) in self.retrying_media_groups.drain(..) {
            group.cancel.cancel();
        }
    }

    /// Count everything that still waits, so albums cannot slip past the queue ceilings.
    fn check_pending_capacity(
        &self,
        turn: &QueuedTelegramTurn,
        replaced_id: Option<u64>,
        replaced_group: Option<&str>,
    ) -> Result<(), TelegramQueueCapacityError> {
        let mut turns: Vec<QueuedTelegramTurn> =
            self.queue.list().into_iter().filter(|item| replaced_id.is_none() || item.id != replaced_id).collect();
        turns.extend(
            self.media_groups
                .iter()
                .filter(|(key, _)| replaced_group != Some(key.as_str()))
                .map(|(_, group)| group.turn.clone()),
        );
        turns.extend(self.retrying_media_groups.values().map(|group| group.turn.clone()));
        turns.push(turn.clone());
        assert_telegram_queue_capacity(&turns)
    }

    fn queued_count(&self, route: &Route<'_>) -> usize {
        self.queue.list().iter().filter(|turn| route.matches(turn)).count()
            + self.media_groups.values().filter(|group| route.matches(&group.turn)).count()
    }

    fn clear_queued(&mut self, route: &Route<'_>) -> usize {
        let mut count = 0;
        for turn in self.queue.list() {
            if route.matches(&turn)
                && let Some(id) = turn.id
                && self.queue.remove(id).is_some()
            {
                count += 1;
            }
        }
        self.media_groups.retain(|_, group| {
            let cleared = route.matches(&group.turn);
            if cleared {
                group.timer.cancel.cancel();
                count += 1;
            }
            !cleared
        });
        self.retrying_media_groups.retain(|_, group| {
            let cleared = !group.admitted && route.matches(&group.turn);
            if cleared {
                group.cancel.cancel();
                count += 1;
            }
            !cleared
        });
        count
    }
}

/// The chat, topic and Bot binding a control acts on.
#[derive(Clone, Copy)]
struct Route<'a> {
    chat_id: i64,
    thread_id: Option<i64>,
    binding: Option<&'a TelegramBotBindingSnapshot>,
}

impl<'a> Route<'a> {
    fn of(message: &crate::bot_api::TelegramMessage, binding: Option<&'a TelegramBotBindingSnapshot>) -> Self {
        Self { chat_id: message.chat.id, thread_id: message.message_thread_id, binding }
    }

    fn matches(&self, turn: &QueuedTelegramTurn) -> bool {
        turn.chat_id == self.chat_id
            && turn.thread_id == self.thread_id
            && same_binding(turn.binding.as_ref(), self.binding)
    }
}

fn same_binding(left: Option<&TelegramBotBindingSnapshot>, right: Option<&TelegramBotBindingSnapshot>) -> bool {
    telegram_bot_binding_key(left) == telegram_bot_binding_key(right)
}

static BOT_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"[0-9]{5,16}:[A-Za-z0-9_-]{20,}"));

fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid static regex: {e}"))
}

struct Inner {
    host: Arc<dyn TelegramServiceHost>,
    buttons: Arc<TelegramButtonStore>,
    gates: Arc<ServiceGates>,
    /// Held across an ownership change and its state change. Taken before `state`.
    lifecycle: Mutex<()>,
    /// Never held while a host method runs or a future is awaited.
    state: Mutex<CoreState>,
    /// Serializes registrations so an older one cannot restore disabled skills.
    command_refresh: AsyncMutex<()>,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, CoreState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lifecycle(&self) -> MutexGuard<'_, ()> {
        self.lifecycle.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_durable_bot_route(&self, binding: Option<&TelegramBotBindingSnapshot>) -> bool {
        binding.is_some() && self.host.has_bot_ingress()
    }

    fn record_diagnostic(&self, level: &str, message: &str) {
        let at = self.host.now();
        let redacted = BOT_TOKEN_RE.replace_all(message, "[redacted-token]");
        let message = slice_utf16_prefix(&redacted, 500).to_owned();
        let diagnostics = &mut self.state().diagnostics;
        diagnostics.push(TelegramDiagnosticEvent { at, level: level.to_owned(), message });
        let excess = diagnostics.len().saturating_sub(MAX_DIAGNOSTICS);
        diagnostics.drain(..excess);
    }

    async fn say(&self, chat_id: i64, thread_id: Option<i64>, text: impl Into<String>) -> Result<(), TelegramApiError> {
        self.host
            .api()
            .send_message(SendMessageParams { chat_id, thread_id, text: text.into(), ..SendMessageParams::default() })
            .await
            .map(|_| ())
    }

    /// Send a notice whose own failure must not undo or repeat what already happened.
    async fn say_quietly(&self, chat_id: i64, thread_id: Option<i64>, text: impl Into<String>) {
        let _undelivered = self.say(chat_id, thread_id, text).await;
    }

    async fn answer(&self, callback_id: &str, text: Option<&str>) -> Result<(), TelegramApiError> {
        self.host.api().answer_callback_query(callback_id, text).await
    }

    async fn answer_quietly(&self, callback_id: &str, text: &str) {
        let _undelivered = self.answer(callback_id, Some(slice_utf16_prefix(text, 180))).await;
    }

    /// Cancel the active turn when `matches` accepts it. The cancellation and the chat to abort
    /// are read together, so a turn either sees the cancellation or is aborted by its chat.
    async fn abort_turn_where(
        &self,
        matches: impl Fn(&QueuedTelegramTurn) -> bool,
        expected_dispatch: Option<u64>,
    ) -> Result<bool, String> {
        let can_abort = self.host.can_abort_chat();
        let chat_id = {
            let state = self.state();
            if !self.gates.busy() || !state.active_input.as_ref().is_some_and(matches) {
                return Ok(false);
            }
            let dispatch = state.dispatch_cancellation.as_ref();
            if expected_dispatch.is_some() && expected_dispatch != dispatch.map(|d| d.id) {
                return Ok(false);
            }
            if self.gates.is_active() && !can_abort {
                return Ok(false);
            }
            if let Some(dispatch) = dispatch {
                dispatch.token.cancel();
            }
            state.active_chat_id.clone()
        };
        if can_abort && let Some(chat_id) = chat_id {
            self.host.abort_chat(&chat_id).await?;
        }
        Ok(true)
    }

    async fn abort_current_turn(&self, route: &Route<'_>) -> Result<bool, String> {
        if self.is_durable_bot_route(route.binding) {
            return Ok(false);
        }
        self.abort_turn_where(|turn| route.matches(turn), None).await
    }

    fn stop(&self) {
        let _lifecycle = self.lifecycle();
        {
            let mut state = self.state();
            state.started = false;
            state.last_error = None;
            if let Some(session) = state.session.take() {
                session.cancel();
            }
            state.queue.clear();
            state.clear_media_groups();
            // The gates belong to the in-flight turn: resetting them here would
            // allow a concurrent dispatch on the same chat.
        }
        self.host.release_ownership();
    }
}

/// Telegram polling orchestrator for one profile. Clones share the same bridge.
#[derive(Clone)]
pub struct TelegramServiceCore {
    inner: Arc<Inner>,
}

impl TelegramServiceCore {
    pub fn new(host: Arc<dyn TelegramServiceHost>) -> Self {
        let buttons = host.button_store().unwrap_or_else(|| {
            let clock = Arc::clone(&host);
            Arc::new(TelegramButtonStore::new(Arc::new(move || clock.now()), None))
        });
        let gates = Arc::new(ServiceGates::default());
        let queue = TelegramQueue::new(Arc::clone(&gates) as Arc<dyn TelegramQueueGates>);
        Self {
            inner: Arc::new(Inner {
                host,
                buttons,
                gates,
                lifecycle: Mutex::new(()),
                state: Mutex::new(CoreState {
                    started: false,
                    session: None,
                    processing_updates: false,
                    active_chat_id: None,
                    active_input: None,
                    active_stream: None,
                    dispatch_cancellation: None,
                    bot_username: None,
                    bot_topics_enabled: None,
                    last_error: None,
                    queue,
                    media_groups: IndexMap::new(),
                    retrying_media_groups: IndexMap::new(),
                    diagnostics: Vec::new(),
                    typing_active: false,
                    next_id: 0,
                }),
                command_refresh: AsyncMutex::new(()),
            }),
        }
    }

    pub fn get_status(&self) -> TelegramServiceState {
        let state = self.inner.state();
        TelegramServiceState {
            status: match (state.started, &state.last_error) {
                (false, _) => TelegramServiceStatus::Disabled,
                (true, Some(_)) => TelegramServiceStatus::Error,
                (true, None) => TelegramServiceStatus::Polling,
            },
            bot_username: state.bot_username.clone(),
            last_error: state.last_error.clone(),
            queued_count: state.queue.size(),
            recent_diagnostics: state.diagnostics.clone(),
        }
    }

    pub fn queue_size(&self) -> usize {
        self.inner.state().queue.size()
    }

    pub fn is_active(&self) -> bool {
        self.inner.gates.is_active()
    }

    /// Start polling when the profile is enabled and has a token.
    pub async fn start(&self) -> Result<(), String> {
        let inner = &self.inner;
        if inner.state().started {
            return Ok(());
        }
        let snapshot = inner.host.config().snapshot().await?;
        if !snapshot.enabled || !snapshot.has_token {
            return Ok(());
        }
        {
            let _lifecycle = inner.lifecycle();
            if inner.state().started {
                return Ok(());
            }
            let ownership = inner.host.acquire_ownership()?;
            if !ownership.acquired {
                let message = owned_elsewhere(ownership.owner_pid);
                inner.state().last_error = Some(message.clone());
                inner.record_diagnostic("warning", &message);
                return Ok(());
            }
            if ownership.recovered {
                inner.record_diagnostic("recovery", "Recovered a stale Telegram transport owner lease.");
            }
            inner.begin_polling();
        }
        inner.host.info("Telegram bridge started.");
        inner.record_diagnostic("info", "Telegram polling started.");
        Ok(())
    }

    /// Stop polling and forget the waiting work. The running turn keeps its chat until it ends.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// Polling always stops. Resolves false when the running turn could not be ended.
    pub async fn stop_and_settle(&self) -> bool {
        let inner = &self.inner;
        let chat_id = {
            let state = inner.state();
            if let Some(dispatch) = &state.dispatch_cancellation {
                dispatch.token.cancel();
            }
            state.active_chat_id.clone()
        };
        inner.stop();
        let Some(chat_id) = chat_id.filter(|_| inner.host.can_abort_chat()) else {
            return true;
        };
        match inner.host.abort_chat(&chat_id).await {
            Ok(()) => true,
            Err(cause) => {
                inner.host.warn(&format!("Telegram active turn did not settle cleanly: {cause}"));
                false
            }
        }
    }

    /// Force-start after enablement/token changes (bypasses the enabled gate).
    pub async fn connect(&self) -> Result<(), String> {
        let inner = &self.inner;
        let snapshot = inner.host.config().snapshot().await?;
        if !snapshot.has_token {
            return Err("Cannot connect without a bot token.".to_owned());
        }
        {
            let _lifecycle = inner.lifecycle();
            if inner.state().started {
                return Ok(());
            }
            let ownership = inner.host.acquire_ownership()?;
            if !ownership.acquired {
                return Err(owned_elsewhere(ownership.owner_pid));
            }
            if ownership.recovered {
                inner.record_diagnostic("recovery", "Recovered a stale Telegram transport owner lease.");
            }
            inner.begin_polling();
        }
        inner.host.info("Telegram bridge connected.");
        Ok(())
    }

    /// The person's Connect or Disconnect. It fails when the bridge didn't end up as they asked.
    pub async fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let patch = TelegramSettingsPatch { telegram_enabled: Some(enabled), ..TelegramSettingsPatch::default() };
        if enabled {
            // connect() reports a polling conflict, which start() only records, so nothing is saved as on.
            self.connect().await?;
            if let Err(cause) = self.inner.host.config().set_settings(patch).await {
                self.stop_and_settle().await;
                return Err(cause);
            }
            return Ok(());
        }
        // Turning the bridge off also ends the unattended turn it started, even if saving failed.
        let saved = self.inner.host.config().set_settings(patch).await;
        let settled = self.stop_and_settle().await;
        saved?;
        if settled { Ok(()) } else { Err("Telegram is off, but its running turn did not stop in time.".to_owned()) }
    }

    /// Disconnect and forget the polling offset (keeps the token).
    pub async fn disconnect(&self) -> Result<(), String> {
        self.inner.stop();
        self.inner.host.config().clear_offset().await?;
        self.inner.host.info("Telegram bridge disconnected.");
        Ok(())
    }

    pub async fn reset_pairing(&self) -> Result<(), String> {
        let inner = &self.inner;
        {
            let mut state = inner.state();
            if let Some(dispatch) = &state.dispatch_cancellation {
                dispatch.token.cancel();
            }
            state.queue.clear();
            state.clear_media_groups();
        }
        if let Err(cause) = inner.abort_turn_where(|_| true, None).await {
            inner.host.warn(&format!("Telegram active turn could not be aborted during pairing reset: {cause}"));
        }
        inner.host.clear_thread_targets().await?;
        inner
            .host
            .config()
            .set_settings(TelegramSettingsPatch {
                telegram_allowed_user_id: PatchField::clear(),
                ..TelegramSettingsPatch::default()
            })
            .await?;
        Ok(())
    }

    /// Register the operator and prompt commands with Telegram; failures are logged.
    pub async fn refresh_commands(&self) {
        self.inner.refresh_commands().await;
    }

    pub async fn ensure_threads(&self) -> Result<(), String> {
        let inner = &self.inner;
        let settings = inner.host.config().get_settings().await?;
        if settings.telegram_threaded_mode != Some(true) {
            return Ok(());
        }
        let known = inner.state().bot_topics_enabled;
        let topics_enabled = match known {
            Some(enabled) => enabled,
            None => {
                let me = inner.host.api().get_me(None).await.map_err(|e| e.to_string())?;
                let enabled = me.has_topics_enabled == Some(true);
                inner.state().bot_topics_enabled = Some(enabled);
                enabled
            }
        };
        if !topics_enabled {
            return Err(
                "Enable Threaded Mode for this bot in @BotFather before turning on private-chat threads.".to_owned()
            );
        }
        if let Some(owner) = settings.telegram_allowed_user_id {
            inner.host.ensure_thread_targets(owner).await?;
        }
        Ok(())
    }

    pub async fn clear_threads(&self) -> Result<(), String> {
        self.inner.host.clear_thread_targets().await
    }
}

fn owned_elsewhere(owner_pid: Option<u32>) -> String {
    let owner = owner_pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string());
    format!("Telegram profile is already owned by process {owner}.")
}

impl Inner {
    async fn refresh_commands(&self) {
        let _turn = self.command_refresh.lock().await;
        if let Err(cause) = self.register_commands().await {
            self.host.warn(&format!("Telegram command registration failed: {cause}"));
        }
    }

    async fn register_commands(&self) -> Result<(), CoreError> {
        if !self.state().started {
            return Ok(());
        }
        let settings = self.host.config().get_settings().await?;
        let templates = self.host.list_prompt_commands(settings.telegram_workspace_id.as_deref()).await?;
        if !self.state().started {
            return Ok(());
        }
        let mut commands = telegram_bot_commands();
        commands.extend(templates.into_iter().take(100_usize.saturating_sub(TELEGRAM_COMMANDS.len())).map(
            |template| crate::bot_api::TelegramBotCommand {
                command: template.command,
                description: template.description,
            },
        ));
        self.host.api().set_my_commands(&commands).await?;
        Ok(())
    }
}
