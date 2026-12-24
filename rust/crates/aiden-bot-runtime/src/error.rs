//! Errors and abort signals shared by the Bot runtime modules.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::plans::PlanError;
use aiden_bots::runtime_authority::BotRuntimeAuthorityError;

/// A Bot runtime failure carrying the TS message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotError {
    /// A plain error with its message.
    #[error("{0}")]
    Message(String),
    /// `BotAccessRequestStaleError`: definite refusal before authority was published.
    #[error("{0}")]
    Stale(String),
    /// `BotFolderGrantJournalReadError`.
    #[error("{0}")]
    JournalRead(String),
    /// `BotFolderGrantJournalRepairError`.
    #[error("{0}")]
    JournalRepair(String),
    /// `BotRuntimeAuthorityError` with its wire classification.
    #[error("{message}")]
    RuntimeAuthority {
        /// Wire classification string.
        classification: String,
        /// Human-readable safe message.
        message: String,
    },
    /// The turn's abort reason.
    #[error("{0}")]
    Aborted(String),
}

impl BotError {
    /// A plain failure.
    pub fn new(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// A stale authorization failure.
    pub fn stale(message: impl Into<String>) -> Self {
        Self::Stale(message.into())
    }

    /// The message the user or model reads.
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message)
            | Self::Stale(message)
            | Self::JournalRead(message)
            | Self::JournalRepair(message)
            | Self::Aborted(message) => message,
            Self::RuntimeAuthority { message, .. } => message,
        }
    }

    /// Whether this is a definite stale authorization failure.
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale(_))
    }

    /// Whether this is a journal read failure.
    pub fn is_journal_read(&self) -> bool {
        matches!(self, Self::JournalRead(_))
    }

    /// Whether this is a journal repair failure.
    pub fn is_journal_repair(&self) -> bool {
        matches!(self, Self::JournalRepair(_))
    }
}

impl From<PlanError> for BotError {
    fn from(error: PlanError) -> Self {
        Self::Message(error.message)
    }
}

impl From<BotRuntimeAuthorityError> for BotError {
    fn from(error: BotRuntimeAuthorityError) -> Self {
        Self::RuntimeAuthority { classification: error.classification.as_str().to_owned(), message: error.message }
    }
}

impl From<aiden_fs::StoreError> for BotError {
    fn from(error: aiden_fs::StoreError) -> Self {
        Self::Message(error.to_string())
    }
}

/// Result alias for Bot runtime operations.
pub type BotResult<T> = Result<T, BotError>;

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct SignalInner {
    aborted: AtomicBool,
    reason: Mutex<Option<String>>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next: AtomicU64,
    notify: tokio::sync::Notify,
}

/// The abort reason of a turn its closing harness leaves for the next open, unlike a stopped one.
pub(crate) const HARNESS_CLOSING: &str = "Harness closing";

/// A cloneable `AbortController` + `AbortSignal` pair carrying an abort reason.
#[derive(Clone, Default)]
pub struct BotSignal(Arc<SignalInner>);

impl std::fmt::Debug for BotSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BotSignal").field("aborted", &self.aborted()).finish_non_exhaustive()
    }
}

impl BotSignal {
    /// A fresh, live signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Abort with a reason. Runs each listener once.
    pub fn abort(&self, reason: impl Into<String>) {
        {
            // The reason is stored before the flag, so whoever sees the abort also sees why.
            let mut slot = self.0.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.aborted() {
                return;
            }
            *slot = Some(reason.into());
            self.0.aborted.store(true, Ordering::SeqCst);
        }
        self.0.notify.notify_waiters();
        self.run_listeners();
    }

    fn run_listeners(&self) {
        let listeners =
            std::mem::take(&mut *self.0.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for (_, listener) in listeners {
            listener();
        }
    }

    /// Whether the signal is aborted.
    pub fn aborted(&self) -> bool {
        self.0.aborted.load(Ordering::SeqCst)
    }

    /// The abort reason, when aborted.
    pub fn reason(&self) -> Option<String> {
        self.0.reason.lock().ok().and_then(|slot| slot.clone())
    }

    /// `signal.reason ?? fallback`.
    pub fn reason_or(&self, fallback: impl Into<String>) -> String {
        self.reason().unwrap_or_else(|| fallback.into())
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> BotResult<()> {
        if self.aborted() {
            return Err(BotError::Aborted(self.reason_or("The operation was aborted.")));
        }
        Ok(())
    }

    /// `addEventListener("abort", listener, { once: true })`, except that a signal that is already
    /// aborted runs the listener at once: checking first and listening after would miss an abort from
    /// another thread in between.
    pub fn add_listener(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.0.next.fetch_add(1, Ordering::SeqCst);
        self.0.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((id, Arc::new(listener)));
        if self.aborted() {
            self.run_listeners();
        }
        id
    }

    /// Remove a listener.
    pub fn remove_listener(&self, id: u64) {
        if let Ok(mut listeners) = self.0.listeners.lock() {
            listeners.retain(|(entry, _)| *entry != id);
        }
    }

    /// Resolves once the signal aborts.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.0.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.aborted() {
                return;
            }
            notified.await;
        }
    }

    /// A signal that aborts when any input aborts (`AbortSignal.any`).
    pub fn any(signals: &[BotSignal]) -> BotSignal {
        let result = BotSignal::new();
        for signal in signals {
            if signal.aborted() {
                result.abort(signal.reason_or("The operation was aborted."));
                return result;
            }
        }
        for signal in signals {
            let target = result.clone();
            let source = signal.clone();
            signal.add_listener(move || {
                if !target.aborted() {
                    target.abort(source.reason_or("The operation was aborted."));
                }
            });
        }
        result
    }
}

/// Time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    use aiden_core::Clock as _;
    let clock = aiden_core::SystemClock::new();
    clock.now_ms()
}

/// `randomUUID()`.
pub fn random_uuid() -> String {
    use aiden_core::IdSource as _;
    aiden_core::RandomIds.uuid()
}
