//! One durable harness per Bot, hosted under `<profile>/bots/<dir>/session.sqlite`
//! (`main/services/bot-runtime/harness-host.ts`).
//!
//! Recovery is explicit: opening and inspecting a harness NEVER starts scheduled work.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tokio::task::JoinHandle;

use crate::durable_harness::{
    DurableAgentConfig, DurableConversation, DurableError, DurableHarness, DurableHarnessOptions, DurableModelProvider,
    DurableRegistry, HarnessInspection, SqliteDurableStorage,
};
use crate::profile_lock::{
    BOT_PROFILE_GUARD_FILE, BOT_PROFILE_LOCK_FILE, BotProfileLock, ProfileLockResult, acquire_bot_profile_lock,
};

/// Pi attribution headers stripped from Bot requests to OpenRouter (`OPENROUTER_ATTRIBUTION_HEADERS`).
pub const OPENROUTER_ATTRIBUTION_HEADERS: [&str; 4] =
    ["HTTP-Referer", "X-Title", "X-OpenRouter-Title", "X-OpenRouter-Categories"];

/// Remove all pi attribution headers from an outgoing OpenRouter request header map (case-insensitive).
pub fn strip_openrouter_attribution_headers(headers: &mut HashMap<String, String>) {
    headers.retain(|key, _| !OPENROUTER_ATTRIBUTION_HEADERS.iter().any(|h| h.eq_ignore_ascii_case(key)));
}

/// SQLite session database filename inside each Bot directory.
pub const BOT_SESSION_FILE: &str = "session.sqlite";
/// Default idle close timeout (10 minutes).
pub const DEFAULT_BOT_IDLE_CLOSE_MS: u64 = 600_000;
/// Default suspend timeout (5 seconds).
pub const DEFAULT_BOT_SUSPEND_TIMEOUT_MS: u64 = 5_000;
const DESTROY_ABORT_TIMEOUT_MS: u64 = 10_000;
const MAX_BOT_ID_LENGTH: usize = 200;

/// Options for [`create_bot_harness_host`].
pub struct BotHarnessHostOptions {
    pub profile_dir: PathBuf,
    pub build_registry: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>,
    pub models: Arc<dyn Fn(&str) -> Arc<dyn DurableModelProvider> + Send + Sync>,
    pub idle_close_ms: Option<u64>,
    pub max_retries: Option<u32>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub on_report: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

/// Result of [`BotHarnessHost::open`].
#[derive(Clone)]
pub struct BotHarnessOpenResult {
    pub harness: DurableHarness,
    pub conversation: DurableConversation,
    /// Set once when an unreadable `session.sqlite` was moved aside.
    pub recovered_corrupt_file: Option<String>,
}

/// One Bot with unfinished work found by [`BotHarnessHost::interrupted_bots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInterruption {
    pub bot_id: String,
    pub submission_id: String,
}

/// Outcome of [`BotHarnessHost::suspend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSuspendOutcome {
    Closed,
    TimedOut,
    NotOpen,
}

/// Outcome of [`create_bot_harness_host`].
pub enum BotHarnessHostCreateResult {
    Host(BotHarnessHost),
    Unavailable { reason: &'static str, pid: i64 },
}

/// Errors returned by [`BotHarnessHost`].
#[derive(Debug, Clone, thiserror::Error)]
pub enum BotHarnessHostError {
    #[error("Invalid Bot id: {0:?}")]
    InvalidBotId(String),
    #[error("Bot {0} was deleted")]
    Deleted(String),
    #[error("The Bot runtime is shut down")]
    Closed,
    #[error("{0}")]
    Durable(#[from] DurableError),
    #[error("{0}")]
    Io(String),
}

/// Validate a Bot id is a single safe printable token (no control chars, `/`, or `\`).
pub fn assert_bot_id(bot_id: &str) -> Result<(), BotHarnessHostError> {
    let unsafe_char = bot_id.chars().any(|c| {
        let code = c as u32;
        code < 0x20 || code == 0x7f || c == '/' || c == '\\'
    });
    if bot_id.is_empty() || bot_id.encode_utf16().count() > MAX_BOT_ID_LENGTH || unsafe_char {
        return Err(BotHarnessHostError::InvalidBotId(bot_id.to_owned()));
    }
    Ok(())
}

/// Encode `bot_id` as a safe single path segment (`[A-Za-z0-9_-]` verbatim, others `~xx` UTF-8).
pub fn bot_directory_name(bot_id: &str) -> Result<String, BotHarnessHostError> {
    assert_bot_id(bot_id)?;
    let mut name = String::with_capacity(bot_id.len());
    for ch in bot_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            name.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                name.push_str(&format!("~{b:02x}"));
            }
        }
    }
    Ok(name)
}

/// Inverse of [`bot_directory_name`], or `None` for any name it would never produce.
pub fn bot_id_from_directory_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'~' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if !hex.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
                return None;
            }
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            out.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    let bot_id = String::from_utf8(out).ok()?;
    if bot_directory_name(&bot_id).ok().as_deref() == Some(name) { Some(bot_id) } else { None }
}

fn remove_dir(dir: &Path) -> Result<(), BotHarnessHostError> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(BotHarnessHostError::Io(error.to_string())),
        _ => Ok(()),
    }
}

struct OpenEntry {
    harness: DurableHarness,
    conversation: DurableConversation,
    idle_timer: Option<JoinHandle<()>>,
    pending_notice: Option<String>,
    needs_teardown: bool,
}

struct HostInner {
    bots_dir: PathBuf,
    opts: BotHarnessHostOptions,
    idle_close_ms: u64,
    lock: Mutex<Option<BotProfileLock>>,
    open: Mutex<HashMap<String, OpenEntry>>,
    deleted: Mutex<HashSet<String>>,
    bot_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    active_inspections: AsyncRwLock<()>,
    on_open: Mutex<Option<Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>>>,
    shut_down: AtomicBool,
    /// Held for the whole shutdown; `true` once it finished.
    shutdown_done: AsyncMutex<bool>,
}

/// Manages per-Bot durable harnesses under one exclusive profile lock.
#[derive(Clone)]
pub struct BotHarnessHost {
    inner: Arc<HostInner>,
}

/// Acquire the profile lock and create a [`BotHarnessHost`].
pub fn create_bot_harness_host(opts: BotHarnessHostOptions) -> Result<BotHarnessHostCreateResult, BotHarnessHostError> {
    let bots_dir = opts.profile_dir.join("bots");
    let lock = match acquire_bot_profile_lock(&bots_dir).map_err(|e| BotHarnessHostError::Io(e.to_string()))? {
        ProfileLockResult::Ok(lock) => lock,
        ProfileLockResult::Refused { pid } => {
            return Ok(BotHarnessHostCreateResult::Unavailable { reason: "held_by_live_process", pid });
        }
    };
    let idle_close_ms = opts.idle_close_ms.unwrap_or(DEFAULT_BOT_IDLE_CLOSE_MS);
    Ok(BotHarnessHostCreateResult::Host(BotHarnessHost {
        inner: Arc::new(HostInner {
            bots_dir,
            opts,
            idle_close_ms,
            lock: Mutex::new(Some(lock)),
            open: Mutex::new(HashMap::new()),
            deleted: Mutex::new(HashSet::new()),
            bot_locks: Mutex::new(HashMap::new()),
            active_inspections: AsyncRwLock::new(()),
            on_open: Mutex::new(None),
            shut_down: AtomicBool::new(false),
            shutdown_done: AsyncMutex::new(false),
        }),
    }))
}

impl BotHarnessHost {
    /// Register a hook run whenever a Bot's harness is opened from disk.
    pub fn set_on_open(&self, hook: Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>) {
        *self.inner.on_open.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    fn now(&self) -> i64 {
        match &self.inner.opts.now {
            Some(f) => f(),
            None => aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        }
    }

    fn bot_dir(&self, bot_id: &str) -> Result<PathBuf, BotHarnessHostError> {
        Ok(self.inner.bots_dir.join(bot_directory_name(bot_id)?))
    }

    fn session_file(&self, bot_id: &str) -> Result<PathBuf, BotHarnessHostError> {
        Ok(self.bot_dir(bot_id)?.join(BOT_SESSION_FILE))
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.inner.bot_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
    }

    fn open_harness_sync(&self, bot_id: &str) -> Result<(DurableHarness, DurableConversation), DurableError> {
        if let Some(hook) = self.inner.on_open.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            hook(bot_id).map_err(DurableError::Other)?;
        }
        let session = self.session_file(bot_id).map_err(|e| DurableError::Other(e.to_string()))?;
        let storage = SqliteDurableStorage::open_file(&session)?;
        let _ = storage.reclaim_pages();
        let host_for_err = self.clone();
        let bot_id_for_err = bot_id.to_owned();
        storage.set_on_storage_error(Arc::new(move |err| {
            host_for_err.report(&bot_id_for_err, err);
            let removed = host_for_err.inner.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&bot_id_for_err);
            if let Some(mut entry) = removed
                && let Some(timer) = entry.idle_timer.take()
            {
                timer.abort();
            }
        }));
        let registry = (self.inner.opts.build_registry)(bot_id);
        let models = (self.inner.opts.models)(bot_id);
        let harness = DurableHarness::open(
            storage,
            DurableHarnessOptions { models, registry, max_retries: self.inner.opts.max_retries },
        );
        let conversation = harness.root(DurableAgentConfig::default())?;
        Ok((harness, conversation))
    }

    fn move_corrupt_aside(&self, bot_id: &str) -> Result<String, BotHarnessHostError> {
        let dir = self.bot_dir(bot_id)?;
        let session = self.session_file(bot_id)?;
        let stamp = self.now();
        let moved = format!("{BOT_SESSION_FILE}.corrupt-{stamp}");
        for suffix in ["", "-wal", "-shm"] {
            let src = PathBuf::from(format!("{}{}", session.display(), suffix));
            let dst = dir.join(format!("{moved}{suffix}"));
            if src.exists() {
                std::fs::rename(&src, &dst).map_err(|e| BotHarnessHostError::Io(e.to_string()))?;
            }
        }
        Ok(moved)
    }

    fn schedule_idle(&self, bot_id: &str) {
        let host = self.clone();
        let bot_id_owned = bot_id.to_owned();
        let delay = Duration::from_millis(self.inner.idle_close_ms);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            host.close_if_idle(&bot_id_owned).await;
        });
        let mut open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = open.get_mut(bot_id) {
            if let Some(prev) = entry.idle_timer.take() {
                prev.abort();
            }
            entry.idle_timer = Some(handle);
        } else {
            handle.abort();
        }
    }

    async fn close_if_idle(&self, bot_id: &str) {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return;
        }
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;
        let harness = {
            let mut open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = open.get_mut(bot_id) else { return };
            // This task is that timer: closing must not cancel itself halfway.
            entry.idle_timer = None;
            entry.harness.clone()
        };
        if let Ok(insp) = harness.inspect()
            && (!insp.active_submissions.is_empty()
                || !insp.queued_submissions.is_empty()
                || !insp.interrupted_submissions.is_empty())
        {
            self.schedule_idle(bot_id);
            return;
        }
        if let Err(error) = self.close_entry_locked(bot_id).await {
            self.report(bot_id, &error.to_string());
        }
    }

    fn report(&self, bot_id: &str, message: &str) {
        if let Some(on_report) = &self.inner.opts.on_report {
            on_report(bot_id, message);
        }
    }

    async fn ensure_open(
        &self,
        bot_id: &str,
        take_notice: bool,
    ) -> Result<(DurableHarness, DurableConversation, Option<String>), BotHarnessHostError> {
        assert_bot_id(bot_id)?;
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        if self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Err(BotHarnessHostError::Deleted(bot_id.to_owned()));
        }
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        if self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Err(BotHarnessHostError::Deleted(bot_id.to_owned()));
        }
        let needs_teardown = {
            let mut open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = open.get_mut(bot_id) {
                if !entry.needs_teardown {
                    let notice = if take_notice { entry.pending_notice.take() } else { None };
                    let res = (entry.harness.clone(), entry.conversation.clone(), notice);
                    drop(open);
                    self.schedule_idle(bot_id);
                    return Ok(res);
                }
                true
            } else {
                false
            }
        };
        if needs_teardown {
            self.close_entry_locked(bot_id).await?;
        }
        let dir = self.bot_dir(bot_id)?;
        std::fs::create_dir_all(&dir).map_err(|e| BotHarnessHostError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }

        let mut notice = None;
        let (harness, conversation) = match self.open_harness_sync(bot_id) {
            Ok(pair) => pair,
            Err(err) if err.is_corrupt_database() => {
                notice = Some(self.move_corrupt_aside(bot_id)?);
                self.open_harness_sync(bot_id)?
            }
            Err(err) => return Err(BotHarnessHostError::Durable(err)),
        };

        {
            let mut open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
            open.insert(
                bot_id.to_owned(),
                OpenEntry {
                    harness: harness.clone(),
                    conversation: conversation.clone(),
                    idle_timer: None,
                    // Kept until a caller that reports it opens the Bot; a state read never drops it.
                    pending_notice: if take_notice { None } else { notice.clone() },
                    needs_teardown: false,
                },
            );
        }
        self.schedule_idle(bot_id);
        Ok((harness, conversation, if take_notice { notice } else { None }))
    }

    async fn close_entry_locked(&self, bot_id: &str) -> Result<(), BotHarnessHostError> {
        let harness = {
            let mut open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = open.get_mut(bot_id) else { return Ok(()) };
            if let Some(timer) = entry.idle_timer.take() {
                timer.abort();
            }
            entry.harness.clone()
        };
        // Listed as open until its turn has really stopped; an open waits behind the Bot's lock.
        if let Err(error) = harness.close().await {
            if let Some(entry) = self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).get_mut(bot_id) {
                entry.needs_teardown = true;
            }
            return Err(BotHarnessHostError::Durable(error));
        }
        self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
        Ok(())
    }

    fn list_bot_directories(&self) -> Result<Vec<String>, BotHarnessHostError> {
        let entries = match std::fs::read_dir(&self.inner.bots_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(BotHarnessHostError::Io(e.to_string())),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == BOT_PROFILE_LOCK_FILE || name == BOT_PROFILE_GUARD_FILE || name.starts_with('.') {
                continue;
            }
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// Lazily open a Bot's durable harness and root conversation.
    pub async fn open(&self, bot_id: &str) -> Result<BotHarnessOpenResult, BotHarnessHostError> {
        let (harness, conversation, recovered_corrupt_file) = self.ensure_open(bot_id, true).await?;
        Ok(BotHarnessOpenResult { harness, conversation, recovered_corrupt_file })
    }

    /// The Bot's conversation, opened if needed, leaving a damaged session's notice for [`Self::open`].
    pub async fn peek(&self, bot_id: &str) -> Result<DurableConversation, BotHarnessHostError> {
        Ok(self.ensure_open(bot_id, false).await?.1)
    }

    /// Restart the idle close timer for `bot_id`.
    pub fn touch(&self, bot_id: &str) -> Result<(), BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        if self.is_open(bot_id) {
            self.schedule_idle(bot_id);
        }
        Ok(())
    }

    /// Inspect an open (or openable) Bot without starting its scheduler.
    pub async fn inspect(&self, bot_id: &str) -> Result<HarnessInspection, BotHarnessHostError> {
        let _inspect_guard = self.inner.active_inspections.read().await;
        let (harness, _, _) = self.ensure_open(bot_id, false).await?;
        Ok(harness.inspect_async().await?)
    }

    /// Startup scan: find every Bot with unfinished input submissions without resuming anything.
    pub async fn interrupted_bots(&self) -> Result<Vec<BotInterruption>, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        let mut result = Vec::new();
        for name in self.list_bot_directories()? {
            let Some(bot_id) = bot_id_from_directory_name(&name) else {
                continue;
            };
            if self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner()).contains(&bot_id) {
                continue;
            }
            let session = self.session_file(&bot_id)?;
            if !session.exists() {
                continue;
            }
            let (harness, _, _) = self.ensure_open(&bot_id, false).await?;
            let insp = harness.inspect()?;
            if let Some(sub_id) = insp.interrupted_submissions.first().or(insp.active_submissions.first()) {
                result.push(BotInterruption { bot_id, submission_id: sub_id.clone() });
            } else if insp.queued_submissions.is_empty() {
                let _ = self.close(&bot_id).await;
            }
        }
        Ok(result)
    }

    /// Close a Bot's harness.
    pub async fn close(&self, bot_id: &str) -> Result<(), BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;
        self.close_entry_locked(bot_id).await
    }

    /// Suspend a Bot's harness (close while keeping any active turn `placed`/interrupted).
    pub async fn suspend(
        &self,
        bot_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<BotSuspendOutcome, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        assert_bot_id(bot_id)?;
        if !self.is_open(bot_id) {
            return Ok(BotSuspendOutcome::NotOpen);
        }
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_BOT_SUSPEND_TIMEOUT_MS));
        let host = self.clone();
        let bot_owned = bot_id.to_owned();
        let closing = tokio::spawn(async move {
            let lock = host.bot_lock(&bot_owned);
            let _guard = lock.lock().await;
            host.close_entry_locked(&bot_owned).await
        });
        match tokio::time::timeout(timeout, closing).await {
            Ok(Ok(Ok(()))) => Ok(BotSuspendOutcome::Closed),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(error)) => Err(BotHarnessHostError::Io(format!("The Bot's session did not close: {error}"))),
            Err(_) => {
                self.report(
                    bot_id,
                    &format!("The Bot's session did not close within {} ms; it keeps closing.", timeout.as_millis()),
                );
                Ok(BotSuspendOutcome::TimedOut)
            }
        }
    }

    /// Abort any live run, close the harness, and remove `bots/<dir>/`.
    pub async fn destroy(&self, bot_id: &str) -> Result<(), BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        assert_bot_id(bot_id)?;
        self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;
        let conv =
            self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).map(|e| e.conversation.clone());
        if let Some(conv) = conv {
            // Both waits are bounded: a tool that ignores its signal cannot block deletion.
            let bound = Duration::from_millis(DESTROY_ABORT_TIMEOUT_MS);
            if tokio::time::timeout(bound, conv.abort()).await.is_err() {
                self.report(bot_id, "A tool did not stop while its Bot was deleted.");
            }
            let closed = tokio::time::timeout(bound, self.close_entry_locked(bot_id)).await;
            if !matches!(closed, Ok(Ok(()))) {
                self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
            }
        }
        remove_dir(&self.bot_dir(bot_id)?)
    }

    /// Remove Bot directories with no known Bot record. Returns removed directory names.
    pub async fn sweep_orphans(&self, known_bot_ids: &HashSet<String>) -> Result<Vec<String>, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        let mut removed = Vec::new();
        for name in self.list_bot_directories()? {
            let bot_id = bot_id_from_directory_name(&name);
            if let Some(ref id) = bot_id
                && known_bot_ids.contains(id)
            {
                continue;
            }
            if let Some(ref id) = bot_id {
                let lock = self.bot_lock(id);
                let _guard = lock.lock().await;
                if let Err(error) = self.close_entry_locked(id).await {
                    self.report(id, &error.to_string());
                }
            }
            remove_dir(&self.inner.bots_dir.join(&name))?;
            removed.push(name);
        }
        Ok(removed)
    }

    /// Whether `bot_id` currently has an open harness.
    pub fn is_open(&self, bot_id: &str) -> bool {
        self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).contains_key(bot_id)
    }

    /// Path to `<profileDir>/bots`.
    pub fn bots_dir(&self) -> &Path {
        &self.inner.bots_dir
    }

    /// Close all open harnesses and release the profile lock.
    pub async fn shutdown(&self) -> Result<(), BotHarnessHostError> {
        self.inner.shut_down.store(true, Ordering::SeqCst);
        let mut done = self.inner.shutdown_done.lock().await;
        if *done {
            return Ok(());
        }
        // Every Bot that ever took its lock, not only the open ones: an open admitted just before the
        // flag was set still holds its lock and is closed here once it lets go.
        let locks: Vec<(String, Arc<AsyncMutex<()>>)> = self
            .inner
            .bot_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(bot_id, lock)| (bot_id.clone(), Arc::clone(lock)))
            .collect();
        let mut failed = None;
        for (bot_id, lock) in locks {
            let _guard = lock.lock().await;
            if let Err(error) = self.close_entry_locked(&bot_id).await {
                failed.get_or_insert(error);
            }
        }
        if let Some(error) = failed {
            return Err(error);
        }
        // Wait for every admitted inspection to finish before releasing the profile guard.
        let _drain_inspections = self.inner.active_inspections.write().await;
        if let Some(lock) = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner()).take() {
            lock.release().map_err(|error| BotHarnessHostError::Io(error.to_string()))?;
        }
        *done = true;
        Ok(())
    }
}
