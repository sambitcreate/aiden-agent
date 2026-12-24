//! Control lock for each computer: Take over, Give back, waitForBot, and unattended give-back budget
//! (`main/services/bot-computers/control.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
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
    bot_id: String,
    cancel: CancelToken,
    taken_over: Arc<AtomicBool>,
}

struct ControlWaiter {
    id: u64,
    bot_id: String,
    done: oneshot::Sender<Result<(), BotComputerError>>,
}

struct ControlEntry {
    controller: BotComputerController,
    by: Option<BotComputerTakeOverSource>,
    actions: Vec<ActiveAction>,
    waiters: Vec<ControlWaiter>,
}

impl Default for ControlEntry {
    fn default() -> Self {
        Self { controller: BotComputerController::Bot, by: None, actions: Vec::new(), waiters: Vec::new() }
    }
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;
type ScopeOf = Arc<dyn Fn(&str) -> String + Send + Sync>;
type MembersOf = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

struct Inner {
    entries: HashMap<String, ControlEntry>,
    listeners: Vec<(u64, ChangeListener)>,
    next_id: u64,
    /// The computer a Bot is on, and the Bots on a computer.
    scopes: Option<(ScopeOf, MembersOf)>,
}

impl Inner {
    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

/// Who drives each computer (`createBotComputerControl`). Bots that share one are held off it
/// together: control belongs to the scope [`Self::set_scope_resolver`] names, or to the Bot itself
/// until that is set.
#[derive(Clone, Default)]
pub struct BotComputerControlRegistry {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self { entries: HashMap::new(), listeners: Vec::new(), next_id: 1, scopes: None }
    }
}

fn cancelled(message: &str) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, message)
}

impl BotComputerControlRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// `scope_of` maps a Bot to its computer, and `members_of` a computer to its Bots. Neither may
    /// call back into this registry.
    pub fn set_scope_resolver(
        &self,
        scope_of: impl Fn(&str) -> String + Send + Sync + 'static,
        members_of: impl Fn(&str) -> Vec<String> + Send + Sync + 'static,
    ) {
        self.inner.lock().unwrap().scopes = Some((Arc::new(scope_of), Arc::new(members_of)));
    }

    fn scope_of(&self, bot_id: &str) -> String {
        let scopes = self.inner.lock().unwrap().scopes.clone();
        scopes.map_or_else(|| bot_id.to_owned(), |(scope_of, _)| scope_of(bot_id))
    }

    pub fn controller(&self, bot_id: &str) -> BotComputerController {
        self.controller_for_scope(&self.scope_of(bot_id))
    }

    pub fn controller_for_scope(&self, scope: &str) -> BotComputerController {
        self.inner.lock().unwrap().entries.get(scope).map_or(BotComputerController::Bot, |e| e.controller)
    }

    pub fn taken_over_by(&self, bot_id: &str) -> Option<BotComputerTakeOverSource> {
        self.taken_over_by_scope(&self.scope_of(bot_id))
    }

    pub fn taken_over_by_scope(&self, scope: &str) -> Option<BotComputerTakeOverSource> {
        self.inner
            .lock()
            .unwrap()
            .entries
            .get(scope)
            .filter(|e| e.controller == BotComputerController::Person)
            .and_then(|e| e.by)
    }

    pub fn active_actions(&self, bot_id: &str) -> usize {
        self.active_actions_for_scope(&self.scope_of(bot_id))
    }

    pub fn active_actions_for_scope(&self, scope: &str) -> usize {
        self.inner.lock().unwrap().entries.get(scope).map_or(0, |e| e.actions.len())
    }

    /// Tell every Bot on the computer, and the one that asked.
    fn emit_scope(&self, scope: &str, origin_bot_id: Option<&str>) {
        let (listeners, scopes) = {
            let inner = self.inner.lock().unwrap();
            let listeners: Vec<ChangeListener> = inner.listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect();
            (listeners, inner.scopes.clone())
        };
        let mut targets = scopes.map_or_else(Vec::new, |(_, members_of)| members_of(scope));
        if let Some(origin) = origin_bot_id
            && !targets.iter().any(|bot_id| bot_id == origin)
        {
            targets.push(origin.to_owned());
        }
        if targets.is_empty() {
            targets.push(scope.to_owned());
        }
        for bot_id in &targets {
            for cb in &listeners {
                cb(bot_id);
            }
        }
    }

    pub fn take_over(&self, bot_id: &str, by: BotComputerTakeOverSource) {
        let scope = self.scope_of(bot_id);
        let changed = {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.entries.entry(scope.clone()).or_default();
            let changed = entry.controller != BotComputerController::Person;
            entry.controller = BotComputerController::Person;
            entry.by = Some(by);
            for action in &entry.actions {
                action.taken_over.store(true, Ordering::SeqCst);
                action.cancel.cancel();
            }
            changed
        };
        if changed {
            self.emit_scope(&scope, Some(bot_id));
        }
    }

    pub fn give_back(&self, bot_id: &str) {
        self.give_scope_back(&self.scope_of(bot_id), Some(bot_id));
    }

    pub fn give_back_scope(&self, scope: &str) {
        self.give_scope_back(scope, None);
    }

    fn give_scope_back(&self, scope: &str, origin_bot_id: Option<&str>) {
        let waiters = {
            let mut inner = self.inner.lock().unwrap();
            let Some(entry) = inner.entries.get_mut(scope).filter(|e| e.controller == BotComputerController::Person)
            else {
                return;
            };
            entry.controller = BotComputerController::Bot;
            entry.by = None;
            std::mem::take(&mut entry.waiters)
        };
        for waiter in waiters {
            let _ = waiter.done.send(Ok(()));
        }
        self.emit_scope(scope, origin_bot_id);
    }

    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> impl FnOnce() + Send + 'static {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id();
            inner.listeners.push((id, Arc::new(listener)));
            id
        };
        let inner = Arc::clone(&self.inner);
        move || {
            inner.lock().unwrap().listeners.retain(|(lid, _)| *lid != id);
        }
    }

    /// The Bot left its computer. Other Bots on it keep their actions, and the person keeps control.
    pub fn forget(&self, bot_id: &str) {
        let scope = self.scope_of(bot_id);
        if scope == bot_id {
            self.forget_scope(&scope);
            return;
        }
        let gone: Vec<ControlWaiter> = {
            let mut inner = self.inner.lock().unwrap();
            let Some(entry) = inner.entries.get_mut(&scope) else {
                return;
            };
            entry.actions.retain(|action| {
                let gone = action.bot_id == bot_id;
                if gone {
                    action.cancel.cancel();
                }
                !gone
            });
            let (gone, kept) = std::mem::take(&mut entry.waiters).into_iter().partition(|w| w.bot_id == bot_id);
            entry.waiters = kept;
            gone
        };
        for waiter in gone {
            let _ = waiter.done.send(Err(cancelled("The Bot's computer was changed or removed.")));
        }
    }

    /// The computer is gone: end every action and wait on it.
    pub fn forget_scope(&self, scope: &str) {
        let removed = self.inner.lock().unwrap().entries.remove(scope);
        if let Some(entry) = removed {
            for action in &entry.actions {
                action.cancel.cancel();
            }
            for waiter in entry.waiters {
                let _ = waiter.done.send(Err(cancelled("The Bot's computer was removed.")));
            }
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
        let scope = self.scope_of(bot_id);
        let action_cancel = CancelToken::new();
        let taken_over = Arc::new(AtomicBool::new(false));
        let action_id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id();
            let entry = inner.entries.entry(scope.clone()).or_default();
            if entry.controller == BotComputerController::Person {
                return Err(ControlRunError::TakenOver(BotComputerTakenOverError::default()));
            }
            if caller_cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return Err(ControlRunError::Cancelled(cancelled("The computer action was cancelled.")));
            }
            entry.actions.push(ActiveAction {
                id,
                bot_id: bot_id.to_owned(),
                cancel: action_cancel.clone(),
                taken_over: Arc::clone(&taken_over),
            });
            id
        };
        // Also when the caller is dropped halfway: an action left behind would keep the computer busy.
        let _tracked = Tracked { inner: Arc::clone(&self.inner), scope, id: action_id };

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
        if taken_over.load(Ordering::SeqCst) {
            return Err(ControlRunError::TakenOver(BotComputerTakenOverError::default()));
        }
        result.map_err(ControlRunError::Action)
    }

    /// Wait until the Bot regains control (`control.waitForBot`).
    pub async fn wait_for_bot(&self, bot_id: &str, cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        const CANCELLED: &str = "Waiting for the computer was cancelled.";
        let scope = self.scope_of(bot_id);
        let (id, done) = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id();
            let entry = inner.entries.entry(scope.clone()).or_default();
            if entry.controller == BotComputerController::Bot {
                return Ok(());
            }
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return Err(cancelled(CANCELLED));
            }
            let (tx, rx) = oneshot::channel();
            entry.waiters.push(ControlWaiter { id, bot_id: bot_id.to_owned(), done: tx });
            (id, rx)
        };
        let _tracked = Tracked { inner: Arc::clone(&self.inner), scope, id };
        let cancel_fut = async {
            match &cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            result = done => result.unwrap_or_else(|_| Err(cancelled(CANCELLED))),
            () = cancel_fut => Err(cancelled(CANCELLED)),
        }
    }
}

/// Takes an action or a wait off its computer when it ends.
struct Tracked {
    inner: Arc<Mutex<Inner>>,
    scope: String,
    id: u64,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.entries.get_mut(&self.scope)
        {
            entry.actions.retain(|action| action.id != self.id);
            entry.waiters.retain(|waiter| waiter.id != self.id);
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
