//! Per-Bot control lock: Take over, Give back, waitForBot, and unattended give-back budget
//! (`main/services/bot-computers/control.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::bounded_process::CancelToken;
use crate::shared::BotComputerController;
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerTakeOverSource, BotComputerTakenOverError};

/// Tool-result note added once the person gives the computer back.
pub const BOT_COMPUTER_GIVE_BACK_NOTE: &str = "The person used the computer; take a fresh capture first.";

/// Maximum unattended wait for Give back (5 minutes).
pub const BOT_COMPUTER_UNATTENDED_WAIT_MS: u64 = 5 * 60_000;

/// Shared give-back wait budget for one unattended turn.
#[derive(Debug, Clone)]
pub struct BotComputerGiveBackBudget {
    pub remaining_ms: u64,
}

/// One turn's budget as its `computer` and `computer_shell` tools share it (TS passes one object).
/// `None` inside waits without a limit: a person is there to give the computer back.
pub type SharedGiveBackBudget = Arc<tokio::sync::Mutex<Option<BotComputerGiveBackBudget>>>;

/// Message returned when an unattended turn stops waiting for Give back.
pub fn bot_computer_unattended_gave_up(possessive: &str) -> String {
    format!(
        "The person is still using {possessive} computer, so this run stopped waiting for it. Don't use the computer again on this run; say in your reply what's left to do."
    )
}

/// Error from [`BotComputerControlRegistry::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlRunError {
    TakenOver(BotComputerTakenOverError),
    Cancelled(BotComputerError),
    Action(String),
}

impl std::fmt::Display for ControlRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TakenOver(e) => write!(f, "{e}"),
            Self::Cancelled(e) => write!(f, "{e}"),
            Self::Action(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for ControlRunError {}

struct ActiveAction {
    id: u64,
    cancel: CancelToken,
    taken_over: Arc<std::sync::atomic::AtomicBool>,
}

struct ControlEntry {
    controller: BotComputerController,
    by: Option<BotComputerTakeOverSource>,
    actions: Vec<ActiveAction>,
    give_back_notify: Arc<Notify>,
}

impl Default for ControlEntry {
    fn default() -> Self {
        Self {
            controller: BotComputerController::Bot,
            by: None,
            actions: Vec::new(),
            give_back_notify: Arc::new(Notify::new()),
        }
    }
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

struct Inner {
    entries: HashMap<String, ControlEntry>,
    listeners: Vec<(u64, ChangeListener)>,
    next_id: u64,
}

/// Control lock registry (`createBotComputerControl`).
#[derive(Clone, Default)]
pub struct BotComputerControlRegistry {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self { entries: HashMap::new(), listeners: Vec::new(), next_id: 1 }
    }
}

impl BotComputerControlRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn controller(&self, bot_id: &str) -> BotComputerController {
        self.inner.lock().unwrap().entries.get(bot_id).map_or(BotComputerController::Bot, |e| e.controller)
    }

    pub fn taken_over_by(&self, bot_id: &str) -> Option<BotComputerTakeOverSource> {
        self.inner
            .lock()
            .unwrap()
            .entries
            .get(bot_id)
            .filter(|e| e.controller == BotComputerController::Person)
            .and_then(|e| e.by)
    }

    pub fn active_actions(&self, bot_id: &str) -> usize {
        self.inner.lock().unwrap().entries.get(bot_id).map_or(0, |e| e.actions.len())
    }

    fn emit(&self, bot_id: &str) {
        let listeners: Vec<ChangeListener> =
            self.inner.lock().unwrap().listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect();
        for cb in listeners {
            cb(bot_id);
        }
    }

    pub fn take_over(&self, bot_id: &str, by: BotComputerTakeOverSource) {
        let changed = {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.entries.entry(bot_id.to_owned()).or_default();
            let changed = entry.controller != BotComputerController::Person;
            entry.controller = BotComputerController::Person;
            entry.by = Some(by);
            for action in &entry.actions {
                action.taken_over.store(true, std::sync::atomic::Ordering::SeqCst);
                action.cancel.cancel();
            }
            changed
        };
        if changed {
            self.emit(bot_id);
        }
    }

    pub fn give_back(&self, bot_id: &str) {
        let changed = {
            let mut inner = self.inner.lock().unwrap();
            let Some(entry) = inner.entries.get_mut(bot_id) else {
                return;
            };
            if entry.controller == BotComputerController::Bot {
                return;
            }
            entry.controller = BotComputerController::Bot;
            entry.by = None;
            entry.give_back_notify.notify_waiters();
            true
        };
        if changed {
            self.emit(bot_id);
        }
    }

    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> impl FnOnce() + Send + 'static {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id;
            inner.next_id += 1;
            inner.listeners.push((id, Arc::new(listener)));
            id
        };
        let inner = Arc::clone(&self.inner);
        move || {
            inner.lock().unwrap().listeners.retain(|(lid, _)| *lid != id);
        }
    }

    pub fn forget(&self, bot_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.entries.remove(bot_id) {
            for action in &entry.actions {
                action.cancel.cancel();
            }
            entry.give_back_notify.notify_waiters();
        }
    }

    /// Run a Bot action guarded by the control lock (`control.run`).
    pub async fn run<T, F, Fut>(
        &self,
        bot_id: &str,
        caller_cancel: Option<CancelToken>,
        action: F,
    ) -> Result<T, ControlRunError>
    where
        F: FnOnce(CancelToken) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        if caller_cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err(ControlRunError::Cancelled(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "The computer action was cancelled.",
            )));
        }
        let action_cancel = CancelToken::new();
        let taken_over = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let action_id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id;
            inner.next_id += 1;
            let entry = inner.entries.entry(bot_id.to_owned()).or_default();
            if entry.controller == BotComputerController::Person {
                return Err(ControlRunError::TakenOver(BotComputerTakenOverError::default()));
            }
            entry.actions.push(ActiveAction { id, cancel: action_cancel.clone(), taken_over: Arc::clone(&taken_over) });
            id
        };

        let forward_handle = caller_cancel.as_ref().map(|caller| {
            let caller = caller.clone();
            let target = action_cancel.clone();
            tokio::spawn(async move {
                caller.cancelled().await;
                target.cancel();
            })
        });

        let result = action(action_cancel).await;

        if let Some(handle) = forward_handle {
            handle.abort();
        }
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(entry) = inner.entries.get_mut(bot_id) {
                entry.actions.retain(|a| a.id != action_id);
            }
        }

        if taken_over.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ControlRunError::TakenOver(BotComputerTakenOverError::default()));
        }
        result.map_err(ControlRunError::Action)
    }

    /// Wait until the Bot regains control (`control.waitForBot`).
    pub async fn wait_for_bot(&self, bot_id: &str, cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        let notify = {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.entries.entry(bot_id.to_owned()).or_default();
            if entry.controller == BotComputerController::Bot {
                return Ok(());
            }
            Arc::clone(&entry.give_back_notify)
        };
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Waiting for the computer was cancelled.",
            ));
        }
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.controller(bot_id) == BotComputerController::Bot {
                return Ok(());
            }
            let cancel_fut = async {
                match &cancel {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                () = notified => {
                    if self.controller(bot_id) == BotComputerController::Bot {
                        return Ok(());
                    }
                }
                () = cancel_fut => {
                    return Err(BotComputerError::new(
                        BotComputerErrorCode::Cancelled,
                        "Waiting for the computer was cancelled.",
                    ));
                }
            }
        }
    }
}

/// Wait for Give back within an optional unattended budget (`waitForBotWithin`).
pub async fn wait_for_bot_within(
    control: &BotComputerControlRegistry,
    bot_id: &str,
    cancel: Option<CancelToken>,
    budget: Option<&mut BotComputerGiveBackBudget>,
) -> Result<bool, BotComputerError> {
    let Some(budget) = budget else {
        control.wait_for_bot(bot_id, cancel).await?;
        return Ok(true);
    };
    if control.controller(bot_id) == BotComputerController::Bot {
        return Ok(true);
    }
    if budget.remaining_ms == 0 {
        return Ok(false);
    }
    let started = Instant::now();
    let timeout = tokio::time::sleep(Duration::from_millis(budget.remaining_ms));
    let wait = control.wait_for_bot(bot_id, cancel.clone());
    tokio::pin!(timeout);
    tokio::pin!(wait);
    tokio::select! {
        res = &mut wait => {
            let elapsed = started.elapsed().as_millis() as u64;
            budget.remaining_ms = budget.remaining_ms.saturating_sub(elapsed);
            res.map(|()| true)
        }
        () = &mut timeout => {
            budget.remaining_ms = 0;
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Waiting for the computer was cancelled."))
            } else {
                Ok(false)
            }
        }
    }
}
