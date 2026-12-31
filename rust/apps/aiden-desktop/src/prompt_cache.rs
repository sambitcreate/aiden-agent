//! The window's side of chat prompt caches: the settings and the shown chat the cache warmer reads,
//! the countdown and last miss of the context meter, and what returning to a chat whose cache
//! lapsed does (`renderer/lib/use-expired-cache-return.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::cache_telemetry::chat_prompt_cache_telemetry;
use aiden_agent_runtime::cache_warming::{SettledChatState, release_chat_cache_warmer};
use aiden_chat_orchestration::generation::prompt_cache_window;
use aiden_chat_orchestration::turn_prompt_cache::{ChatPromptCacheHost, prompt_cache_countdown_records};
use aiden_chats::ChatStore;
use aiden_composer_core::context_pressure::{ChatContextPressure, PromptCacheMiss, PromptCacheWindow};
use aiden_composer_core::expired_cache_return::{
    ExpiredCacheInput, ExpiredCacheReturns, HANDLED_STORAGE_KEY, HandledReturns, HandledStore, ReturnEngine,
    format_handled, parse_handled, prompt_cache_expires_at,
};
use aiden_generation_core::compaction::{CompactionEngine, compaction_engine_from};
use aiden_generation_core::contracts::GenerationOwner;
use aiden_json::Value;
use aiden_pi_ai::types::UserMessage;
use aiden_pi_ai::{Content, MessageContent, Model};
use aiden_settings_service::ConfigStore;

use crate::app::{App, AppEvent, UiEvent, UiSender};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the next request of a chat starts from. The visible messages leave out what tools gave back,
/// and still hold everything a summary took the place of.
#[derive(Clone)]
pub(crate) struct JournalContext {
    /// The journal's messages: after a compaction the summary and what came after it. Images and PDFs
    /// are there without their bytes.
    messages: Arc<Vec<AgentMessage>>,
    /// The same for a model that is sent the text of a PDF. The text itself is not read for this.
    pdfs_as_text: Arc<Vec<AgentMessage>>,
    /// How much there is to count in them.
    pub(crate) weight: usize,
    /// The last visible message they cover.
    pub(crate) through: Option<String>,
}

impl JournalContext {
    fn new(messages: Vec<AgentMessage>, through: Option<String>) -> Self {
        use aiden_agent_runtime::media::projection::{estimate_pdfs, without_media_bytes};
        let has_pdf = |part: &Content| matches!(part, Content::Image(file) if file.is_pdf());
        let any_pdf = messages.iter().any(|message| match message {
            AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => {
                blocks.iter().any(has_pdf)
            }
            AgentMessage::ToolResult(result) => result.content.iter().any(has_pdf),
            _ => false,
        });
        let as_text = any_pdf.then(|| Arc::new(without_media_bytes(estimate_pdfs(messages.clone()))));
        let messages = Arc::new(without_media_bytes(messages));
        let weight = crate::hosts::transcript::weight(&messages);
        Self { pdfs_as_text: as_text.unwrap_or_else(|| Arc::clone(&messages)), weight, messages, through }
    }

    /// The messages as a request to a model that does or doesn't take PDFs counts them.
    pub(crate) fn priced(&self, supports_pdf: bool) -> &Arc<Vec<AgentMessage>> {
        if supports_pdf { &self.messages } else { &self.pdfs_as_text }
    }
}

/// The newest journal replies of one chat, back to the last one that used the cache: all the
/// countdown reads.
#[derive(Default)]
struct JournalTail {
    /// The saved chat revision the replies were read at.
    revision: Option<String>,
    /// A read is running.
    reading: bool,
    replies: Arc<Vec<AgentMessage>>,
    /// Only while a window shows the chat.
    context: Option<JournalContext>,
}

/// What one read of a journal found.
#[derive(Default)]
struct JournalRead {
    replies: Vec<AgentMessage>,
    context: Option<JournalContext>,
}

/// What the running turns and the window share about prompt caches.
pub struct DesktopPromptCaches {
    config: Arc<ConfigStore>,
    chats: Arc<ChatStore>,
    ui: UiSender,
    /// The chats a window shows now.
    shown: Mutex<HashSet<String>>,
    tails: Mutex<HashMap<String, JournalTail>>,
}

impl DesktopPromptCaches {
    /// Reads `config` and `chats`; `ui` is woken when a countdown changes.
    pub fn new(config: Arc<ConfigStore>, chats: Arc<ChatStore>, ui: UiSender) -> Self {
        Self { config, chats, ui, shown: Mutex::default(), tails: Mutex::default() }
    }

    fn setting(&self, key: &str) -> bool {
        self.config.get_settings().is_ok_and(|settings| settings.get(key).and_then(Value::as_bool) == Some(true))
    }

    fn revision(&self, chat_id: &str) -> Option<String> {
        self.chats.get_meta(chat_id).ok().flatten()?.get("summaryRevision")?.as_str().map(str::to_owned)
    }

    fn changed(&self) {
        self.ui.send(UiEvent::App(AppEvent::PromptCacheChanged));
    }

    /// The window shows `chat_id` (or no chat) now. A chat that left it stops its idle warming.
    pub fn show(&self, chat_id: Option<&str>) {
        let left: Vec<String> = {
            let mut shown = lock(&self.shown);
            let left = shown.iter().filter(|id| Some(id.as_str()) != chat_id).cloned().collect();
            shown.clear();
            shown.extend(chat_id.map(str::to_owned));
            left
        };
        for id in left {
            // A whole context is kept only while its chat is shown; the chat reads it again.
            if let Some(tail) = lock(&self.tails).get_mut(&id)
                && tail.context.take().is_some()
            {
                tail.revision = None;
            }
            release_chat_cache_warmer(&id, None);
        }
    }

    /// The id of the chat's last saved message.
    fn last_message(&self, chat_id: &str) -> Option<String> {
        let chat = self.chats.get(chat_id).ok().flatten()?;
        chat.get("messages")?.as_array()?.last()?.get("id")?.as_str().map(str::to_owned)
    }

    /// The deleted chat's replies are forgotten.
    pub fn forget(&self, chat_id: &str) {
        lock(&self.shown).remove(chat_id);
        lock(&self.tails).remove(chat_id);
    }
}

impl ChatPromptCacheHost for DesktopPromptCaches {
    fn cache_warming_enabled(&self) -> bool {
        self.setting("cacheWarmingEnabled")
    }
    fn long_prompt_cache_retention(&self) -> bool {
        self.setting("longPromptCacheRetention")
    }
    fn window_shows_chat(&self, _owner: &GenerationOwner, chat_id: &str) -> bool {
        lock(&self.shown).contains(chat_id)
    }
    fn settled_chat(&self, chat_id: &str) -> Result<Option<SettledChatState>, String> {
        let meta = self.chats.get_meta(chat_id).map_err(|error| error.to_string())?;
        Ok(meta.map(|meta| {
            let field = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
            SettledChatState {
                summary_revision: field("summaryRevision"),
                provider_id: field("providerId"),
                model: field("model"),
            }
        }))
    }
    fn prompt_cache_changed(&self, _chat_id: &str) {
        self.changed();
    }
    fn log_miss(&self, line: &str) {
        eprintln!("aiden: {line}");
    }
}

/// The replies [`prompt_cache_window`] reads: it walks back to the newest one that used the cache.
fn cache_replies(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let mut replies = Vec::new();
    for message in messages.iter().rev() {
        let AgentMessage::Assistant(reply) = message else { continue };
        let cached = reply.usage.cache_read + reply.usage.cache_write > 0.0;
        replies.push(message.clone());
        if cached {
            break;
        }
    }
    replies.reverse();
    replies
}

/// The answered windows in this window's saved layout state (`localStorage`).
pub struct HandledFile(std::path::PathBuf);

impl HandledStore for HandledFile {
    fn load(&self) -> HandledReturns {
        parse_handled(crate::ui_state::load_from(&self.0).get(HANDLED_STORAGE_KEY).and_then(Value::as_str))
    }
    fn save(&mut self, handled: &HandledReturns) {
        crate::ui_state::persist_to(&self.0, HANDLED_STORAGE_KEY, &format_handled(handled));
    }
}

/// The composer's expired-cache returns.
pub struct ExpiredCacheUi {
    returns: ExpiredCacheReturns<HandledFile>,
    /// The chat the composer showed at the last frame's sync: a new one was just opened.
    opened: Option<String>,
    /// That composer had a typed draft.
    typed: bool,
    /// The running compaction nobody asked for, by chat.
    automatic: HashSet<String>,
}

impl ExpiredCacheUi {
    /// Answered windows are kept under `user_data`.
    pub fn new(user_data: &std::path::Path) -> Self {
        Self {
            returns: ExpiredCacheReturns::new(HandledFile(user_data.to_path_buf())),
            opened: None,
            typed: false,
            automatic: HashSet::new(),
        }
    }

    /// The chat's running compaction started on its own.
    pub fn is_automatic(&self, chat_id: &str) -> bool {
        self.automatic.contains(chat_id)
    }

    /// The chat's compaction ended; whether it had started on its own.
    pub fn take_automatic_run(&mut self, chat_id: &str) -> bool {
        self.automatic.remove(chat_id)
    }
}

/// What a compaction nobody asked for says while it runs.
pub fn automatic_compaction_status(engine: CompactionEngine) -> String {
    let label = aiden_generation_core::compaction::compaction_engine_label(engine);
    format!("The prompt cache expired, so Aiden is compacting with {label}…")
}

/// Starting to type is a return: the first character of a draft settles it without waiting for the
/// next refresh.
pub(crate) fn poll(s: &mut App) -> bool {
    let typed = !s.composer.edit.text.trim().is_empty();
    if s.composer.history.open || typed == s.expired_cache.typed {
        return false;
    }
    s.sync_expired_cache_return();
    true
}

impl App {
    /// The open chat's countdown, from the newest journal replies. They are read in the background
    /// after each chat write, so the first reading of a chat has none and arrives a moment later.
    pub(crate) fn chat_prompt_cache_window(&self, chat_id: &str, model: &Model) -> Option<PromptCacheWindow> {
        self.refresh_journal_tail(chat_id);
        let replies = lock(&self.services.prompt_caches.tails).get(chat_id).map(|tail| Arc::clone(&tail.replies))?;
        let (refresh, retention) = prompt_cache_countdown_records(chat_id);
        let window = prompt_cache_window(&model.into(), &replies, refresh.as_ref(), retention.as_ref())?;
        Some(PromptCacheWindow { ttl_ms: window.ttl_ms, last_request_at: window.last_request_at })
    }

    /// The chat's journal (`journalMessages`, context-pressure.ts:256-276), read like the countdown.
    pub(crate) fn chat_journal_context(&self, chat_id: &str) -> Option<JournalContext> {
        self.refresh_journal_tail(chat_id);
        lock(&self.services.prompt_caches.tails).get(chat_id)?.context.clone()
    }

    fn refresh_journal_tail(&self, chat_id: &str) {
        let caches = &self.services.prompt_caches;
        let revision = caches.revision(chat_id);
        let stale = {
            let mut tails = lock(&caches.tails);
            let tail = tails.entry(chat_id.to_owned()).or_default();
            let stale = !tail.reading && (tail.revision != revision || tail.revision.is_none());
            // A live turn writes the journal all along; it is read once the reply is saved.
            let stale = stale && !self.turns.live.contains_key(chat_id) && revision.is_some();
            tail.reading |= stale;
            stale
        };
        if stale {
            self.read_journal_tail(chat_id, revision);
        }
    }

    fn read_journal_tail(&self, chat_id: &str, revision: Option<String>) {
        let caches = Arc::clone(&self.services.prompt_caches);
        let finish = {
            let (caches, chat_id) = (Arc::clone(&caches), chat_id.to_owned());
            move |read: Option<JournalRead>| {
                let shown = lock(&caches.shown).contains(&chat_id);
                let mut tails = lock(&caches.tails);
                // The chat was deleted while its journal was read.
                let Some(tail) = tails.get_mut(&chat_id) else { return };
                tail.reading = false;
                tail.revision = revision;
                let read = read.unwrap_or_default();
                tail.replies = Arc::new(read.replies);
                tail.context = read.context.filter(|_| shown);
                if !shown {
                    // Left meanwhile: the chat reads its context again when it comes back.
                    tail.revision = None;
                }
                drop(tails);
                caches.changed();
            }
        };
        let (Some(background), Some(store)) = (&self.services.background, self.services.sessions.pi_store()) else {
            // Nothing to read from yet: the next frame asks again.
            if let Some(tail) = lock(&caches.tails).get_mut(chat_id) {
                tail.reading = false;
            }
            return;
        };
        let chat_id = chat_id.to_owned();
        background.runtime.spawn(async move {
            // Looking at a chat never creates its journal.
            let read = async {
                if !store.has_chat_history(&chat_id).await.ok()? {
                    return None;
                }
                // Taken first: a message saved while the journal is read has a read of its own.
                let through = caches.last_message(&chat_id);
                let session = store.open_chat(&chat_id).await.ok()?;
                let context = aiden_agent_runtime::SessionPort::build_context(session.as_ref()).await.ok()?;
                Some(JournalRead {
                    replies: cache_replies(&context.messages),
                    context: Some(JournalContext::new(context.messages, through)),
                })
            }
            .await;
            finish(read);
        });
    }

    /// The chat's last unexplained cache miss, as a section label.
    pub(crate) fn chat_last_cache_miss(chat_id: &str) -> Option<PromptCacheMiss> {
        let miss = chat_prompt_cache_telemetry().last_miss(chat_id)?;
        Some(PromptCacheMiss { source: miss.source.to_string(), at: miss.at })
    }

    /// Opening a chat and starting to type are returns; then a lapsed cache compacts or is offered.
    pub(crate) fn sync_expired_cache_return(&mut self) {
        let chat_id = self.open_chat_id().map(str::to_owned);
        self.services.prompt_caches.show(chat_id.as_deref());
        let now = self.now() as f64;
        let draft = self.composer.edit.text.as_str();
        let typed = !draft.trim().is_empty();
        let slash = draft.trim_start().starts_with('/');
        let opened = self.expired_cache.opened != chat_id;
        // Walking through earlier messages is not typing.
        let browsing = self.composer.history.open;
        let started_typing = !browsing && typed && !self.expired_cache.typed && !slash;
        if opened || !browsing {
            self.expired_cache.typed = typed;
        }
        self.expired_cache.opened.clone_from(&chat_id);
        let Some(chat_id) = chat_id else {
            self.composer_snap.expired_cache_offer = None;
            return;
        };
        if opened || started_typing {
            self.expired_cache.returns.returned(&chat_id, now);
        }
        let pressure = self.history_pressure(&chat_id);
        let engine = self.saved_compaction_engine();
        let input = ExpiredCacheInput {
            pressure: pressure.as_ref(),
            engine: match engine {
                CompactionEngine::Vcc => ReturnEngine::Vcc,
                CompactionEngine::Llm => ReturnEngine::Llm,
            },
            idle: self.may_compact_expired_cache(&chat_id),
            now,
        };
        let automatic = self.expired_cache.returns.take_automatic(&chat_id, input);
        self.composer_snap.expired_cache_offer = self.expired_cache.returns.offer(&chat_id, input);
        if automatic {
            self.expired_cache.automatic.insert(chat_id.clone());
            // One that could not start leaves nothing to report: nobody asked for it.
            if self.compact_chat(&chat_id, Some(CompactionEngine::Vcc)).is_err() {
                self.expired_cache.automatic.remove(&chat_id);
            }
        }
    }

    /// The window came back to the front.
    pub(crate) fn expired_cache_window_focused(&mut self) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            let now = self.now() as f64;
            self.expired_cache.returns.returned(&chat_id, now);
            self.sync();
        }
    }

    /// "Compact first?" (`accept`): the offer is answered, then the model writes the summary.
    pub(crate) fn accept_expired_cache_offer(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else { return };
        self.settle_expired_cache(&chat_id);
        if let Err(error) = self.compact_chat(&chat_id, Some(CompactionEngine::Llm)) {
            self.toast_error_now(&error, None);
        }
    }

    /// "Dismiss compaction suggestion", and any compaction that ran: this expiry is answered.
    pub(crate) fn settle_expired_cache(&mut self, chat_id: &str) {
        let pressure = self.history_pressure(chat_id);
        let now = self.now() as f64;
        self.expired_cache.returns.settle(chat_id, pressure.as_ref(), now);
        self.composer_snap.expired_cache_offer = None;
    }

    /// The open chat's reading without the composer draft, only once its cache has lapsed: nothing
    /// is decided before that.
    fn history_pressure(&self, chat_id: &str) -> Option<ChatContextPressure> {
        let with_draft = match &self.composer_snap.context {
            // Nothing is decided by a reading from before the last change either.
            Some(_) if self.context_reading_is_behind(chat_id) => return None,
            Some(context) if self.composer_snap.chat_id == chat_id => Some(context.clone()),
            _ => None,
        };
        let expired =
            |p: &ChatContextPressure| prompt_cache_expires_at(Some(p)).is_some_and(|at| at <= self.now() as f64);
        match with_draft {
            Some(reading) if !expired(&reading) => None,
            Some(reading) if self.composer.edit.text.trim().is_empty() => Some(reading),
            // The meter is hidden, or its reading counts the draft.
            _ => self.project_chat_history_context(chat_id).filter(expired),
        }
    }

    fn saved_compaction_engine(&self) -> CompactionEngine {
        let settings = self.services.config.get_settings().ok();
        compaction_engine_from(settings.as_ref().and_then(|settings| settings.get("compactionEngine")))
    }

    /// Nothing is running, queued, held, recorded or being sent in this chat.
    fn may_compact_expired_cache(&self, chat_id: &str) -> bool {
        use aiden_feature_voice::composer_dictation::ComposerDictationPhase;
        let snap = &self.composer_snap;
        snap.ready
            && !snap.is_generating
            && !snap.compacting
            && snap.queued.is_empty()
            && snap.session_command_status.is_none()
            && snap.workspace_busy_reason.is_none()
            && snap.question.is_none()
            && self.approvals.pending.is_none()
            && !self
                .services
                .chats
                .get_meta(chat_id)
                .ok()
                .flatten()
                .is_some_and(|meta| aiden_chats::contracts::fork_summary_holds_send(meta.get("forkedFrom")))
            && !self.composer.sending
            && !self.composer.attach_op.is_busy()
            && !self.detached_sends.contains_key(chat_id)
            && !matches!(
                self.composer_dictation.phase,
                ComposerDictationPhase::Recording | ComposerDictationPhase::Transcribing
            )
    }
}
