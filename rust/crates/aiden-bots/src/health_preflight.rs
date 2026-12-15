//! Pre-fire Bot routine health checks: `main/services/bot-health/preflight.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::capability::abort::BotAbortSignal;
use crate::health::{BotHealthCheckId, BotHealthCheckStatus, BotHealthReport};

/// Lead time before a routine fire to run preflight (30 minutes).
pub const BOT_ROUTINE_PREFLIGHT_LEAD_MS: i64 = 30 * 60_000;
/// Minimum lead time before a fire; closer than this is skipped (2 minutes).
pub const BOT_ROUTINE_PREFLIGHT_MIN_LEAD_MS: i64 = 2 * 60_000;
/// Maximum horizon ahead to arm a timer (60 minutes).
pub const BOT_ROUTINE_PREFLIGHT_HORIZON_MS: i64 = 60 * 60_000;
/// Timeout for an unattended preflight check (60 seconds).
pub const BOT_ROUTINE_PREFLIGHT_TIMEOUT_MS: i64 = 60_000;
const CHECKED_KEPT: usize = 500;

/// Minimal routine view required by preflight scheduling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightRoutine {
    /// Routine id.
    pub id: String,
    /// Owning Bot id (if any).
    pub bot_id: Option<String>,
    /// Optional routine display name.
    pub name: Option<String>,
    /// Whether the routine is enabled.
    pub enabled: bool,
    /// Next scheduled fire timestamp (ms).
    pub next_run_at: Option<i64>,
}

/// Issue action offered for a failed preflight check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightIssueAction {
    /// Open settings to a section.
    OpenSettings(&'static str),
    /// Open the Bot chat.
    OpenChat,
}

/// Issue payload raised by preflight reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightIssueRaise {
    /// Bot id.
    pub bot_id: String,
    /// Issue kind (`"preflight_failed"`).
    pub kind: String,
    /// Dedupe key (`preflight:<check>`).
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Optional routine id.
    pub routine_id: Option<String>,
    /// Actions.
    pub actions: Vec<PreflightIssueAction>,
}

/// Issue sink required by preflight.
pub trait PreflightIssueSink: Send + Sync {
    /// Raise an issue.
    fn raise(&self, input: PreflightIssueRaise) -> Result<(), String>;
    /// Resolve an open issue by dedupe key.
    fn resolve(&self, bot_id: &str, dedupe_key: &str, resolution: &str) -> Result<bool, String>;
}

/// Listener callback id for `BotHealthReports`.
type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

/// In-memory latest health report map per Bot.
#[derive(Clone, Default)]
pub struct BotHealthReports {
    inner: Arc<Mutex<ReportsInner>>,
}

#[derive(Default)]
struct ReportsInner {
    reports: HashMap<String, BotHealthReport>,
    listeners: Vec<(u64, ChangeListener)>,
    next_id: u64,
}

impl BotHealthReports {
    /// Create an empty report store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a report and notify listeners.
    pub fn set(&self, report: BotHealthReport) {
        let bot_id = report.bot_id.clone();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.reports.insert(bot_id.clone(), report);
        let listeners: Vec<ChangeListener> = guard.listeners.iter().map(|(_, listener)| listener.clone()).collect();
        // A listener reads the new report back, so the lock is released first.
        drop(guard);
        for listener in listeners {
            listener(&bot_id);
        }
    }

    /// Get the latest report for a Bot.
    pub fn get(&self, bot_id: &str) -> Option<BotHealthReport> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).reports.get(bot_id).cloned()
    }

    /// Subscribe to report changes; returns an unsubscribe closure.
    pub fn on_change<F>(&self, listener: F) -> impl FnOnce() + Send + 'static
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = guard.next_id;
        guard.next_id += 1;
        guard.listeners.push((id, Arc::new(listener)));
        let inner = self.inner.clone();
        move || {
            inner.lock().unwrap_or_else(|e| e.into_inner()).listeners.retain(|(lid, _)| *lid != id);
        }
    }
}

/// Issue key for one failed check of one Bot; one card per problem, not per routine.
pub fn preflight_issue_key(id: BotHealthCheckId) -> String {
    format!("preflight:{}", id.as_str())
}

fn issue_body(id: BotHealthCheckId, label: &str) -> String {
    match id {
        BotHealthCheckId::BotState => "This Bot needs a working AI model.".to_owned(),
        BotHealthCheckId::Model => "This Bot's AI model changed. Choose it again in its settings.".to_owned(),
        BotHealthCheckId::ProviderAuth => "Sign in to your AI provider again before it runs.".to_owned(),
        BotHealthCheckId::Connections => format!("{label}. Reconnect it so the routine can use it."),
        BotHealthCheckId::Computer => "This Bot's computer needs attention before it runs.".to_owned(),
    }
}

fn issue_action(id: BotHealthCheckId) -> PreflightIssueAction {
    match id {
        BotHealthCheckId::BotState | BotHealthCheckId::Model => PreflightIssueAction::OpenSettings("model"),
        BotHealthCheckId::ProviderAuth => PreflightIssueAction::OpenSettings("providers"),
        BotHealthCheckId::Connections => PreflightIssueAction::OpenSettings("connections"),
        BotHealthCheckId::Computer => PreflightIssueAction::OpenChat,
    }
}

/// Raise one issue per failed check and resolve the issues of checks that now pass.
pub fn reconcile_health_issues(
    issues: &dyn PreflightIssueSink,
    report: &BotHealthReport,
    routine_name: Option<&str>,
    raise: bool,
) -> Result<(), String> {
    for result in &report.results {
        let dedupe_key = preflight_issue_key(result.id);
        if matches!(result.status, BotHealthCheckStatus::Ok | BotHealthCheckStatus::Repaired) {
            issues.resolve(&report.bot_id, &dedupe_key, "fixed")?;
            continue;
        }
        if result.status != BotHealthCheckStatus::NeedsYou || !raise {
            continue;
        }
        if result.failure.as_ref().is_some_and(|f| f.code == "unavailable") {
            continue;
        }
        let title = match routine_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => format!("{name} may not run"),
            None => "This Bot needs you".to_owned(),
        };
        issues.raise(PreflightIssueRaise {
            bot_id: report.bot_id.clone(),
            kind: "preflight_failed".to_owned(),
            dedupe_key,
            title,
            body: issue_body(result.id, &result.label),
            routine_id: report.routine_id.clone(),
            actions: vec![issue_action(result.id)],
        })?;
    }
    Ok(())
}

/// Cancel handle for an armed preflight timer.
pub trait PreflightTimerHandle: Send + Sync {
    /// Cancel this timer.
    fn cancel(&self);
}

/// Dependencies for `BotRoutinePreflight`.
pub struct BotRoutinePreflightDeps {
    /// Load current routines.
    pub routines: Arc<dyn Fn() -> Result<Vec<PreflightRoutine>, String> + Send + Sync>,
    /// Run health checks for `(bot_id, routine_id, abort_signal)`.
    pub run: Arc<dyn Fn(&str, &str, &BotAbortSignal) -> Result<BotHealthReport, String> + Send + Sync>,
    /// Issue sink.
    pub issues: Arc<dyn PreflightIssueSink>,
    /// Report store.
    pub reports: BotHealthReports,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Arm a timer with `(callback, delay_ms)`.
    pub set_timer: Arc<dyn Fn(Box<dyn FnOnce() + Send>, i64) -> Box<dyn PreflightTimerHandle> + Send + Sync>,
    /// Optional error callback.
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

struct PreflightState {
    timers: HashMap<String, Box<dyn PreflightTimerHandle>>,
    checked: HashSet<String>,
    checked_order: VecDeque<String>,
    bot_locks: HashMap<String, Arc<Mutex<()>>>,
}

impl PreflightState {
    fn new() -> Self {
        Self {
            timers: HashMap::new(),
            checked: HashSet::new(),
            checked_order: VecDeque::new(),
            bot_locks: HashMap::new(),
        }
    }

    fn remember(&mut self, fire_key: String) {
        if self.checked.insert(fire_key.clone()) {
            self.checked_order.push_back(fire_key);
            while self.checked.len() > CHECKED_KEPT {
                if let Some(oldest) = self.checked_order.pop_front() {
                    self.checked.remove(&oldest);
                }
            }
        }
    }

    fn bot_lock(&mut self, bot_id: &str) -> Arc<Mutex<()>> {
        self.bot_locks.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }
}

/// Pre-fire routine health check scheduler.
#[derive(Clone)]
pub struct BotRoutinePreflight {
    inner: Arc<PreflightInner>,
}

struct PreflightInner {
    deps: BotRoutinePreflightDeps,
    state: Mutex<PreflightState>,
    disposed: AtomicBool,
    rearms: AtomicU64,
    abort: BotAbortSignal,
}

impl BotRoutinePreflight {
    /// Create a new preflight scheduler.
    pub fn new(deps: BotRoutinePreflightDeps) -> Self {
        Self {
            inner: Arc::new(PreflightInner {
                deps,
                state: Mutex::new(PreflightState::new()),
                disposed: AtomicBool::new(false),
                rearms: AtomicU64::new(0),
                abort: BotAbortSignal::new(),
            }),
        }
    }

    /// Re-read routines and arm/re-arm preflight timers.
    pub fn rearm(&self) -> Result<(), String> {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let my_rearm = self.inner.rearms.fetch_add(1, Ordering::SeqCst) + 1;
        let routines = (self.inner.deps.routines)()?;

        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.disposed.load(Ordering::SeqCst) || my_rearm != self.inner.rearms.load(Ordering::SeqCst) {
            return Ok(());
        }
        let now = (self.inner.deps.now)();
        for (_, timer) in state.timers.drain() {
            timer.cancel();
        }
        for task in routines {
            let Some(ref bot_id) = task.bot_id else { continue };
            if bot_id.is_empty() || !task.enabled {
                continue;
            }
            let Some(next_run_at) = task.next_run_at else { continue };
            let fire_key = format!("{}:{next_run_at}", task.id);
            if state.checked.contains(&fire_key) {
                continue;
            }
            let until_fire = next_run_at - now;
            if until_fire < BOT_ROUTINE_PREFLIGHT_MIN_LEAD_MS {
                continue;
            }
            let delay = (until_fire - BOT_ROUTINE_PREFLIGHT_LEAD_MS).max(0);
            if delay > BOT_ROUTINE_PREFLIGHT_HORIZON_MS {
                continue;
            }
            let inner = self.inner.clone();
            let task_clone = task.clone();
            let fk = fire_key.clone();
            let task_id = task.id.clone();
            let timer = (self.inner.deps.set_timer)(
                Box::new(move || {
                    {
                        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.timers.remove(&task_id);
                    }
                    run_check(&inner, &task_clone, &fk);
                }),
                delay,
            );
            state.timers.insert(task.id, timer);
        }
        Ok(())
    }

    /// Cancel all timers and stop future checks.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        self.inner.abort.abort("disposed");
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        for (_, timer) in state.timers.drain() {
            timer.cancel();
        }
    }
}

fn run_check(inner: &Arc<PreflightInner>, task: &PreflightRoutine, fire_key: &str) {
    if inner.disposed.load(Ordering::SeqCst) {
        return;
    }
    let Some(bot_id) = task.bot_id.as_deref() else { return };
    let Some(next_run_at) = task.next_run_at else { return };
    let bot_lock = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.checked.contains(fire_key) {
            return;
        }
        if next_run_at - (inner.deps.now)() < BOT_ROUTINE_PREFLIGHT_MIN_LEAD_MS {
            return;
        }
        st.remember(fire_key.to_owned());
        st.bot_lock(bot_id)
    };
    let _bot_guard = bot_lock.lock().unwrap_or_else(|e| e.into_inner());
    if inner.disposed.load(Ordering::SeqCst) {
        return;
    }
    let limit = Duration::from_millis(BOT_ROUTINE_PREFLIGHT_TIMEOUT_MS.unsigned_abs());
    let signal = BotAbortSignal::any(&[inner.abort.clone(), BotAbortSignal::timeout(limit)]);
    match (inner.deps.run)(bot_id, &task.id, &signal) {
        Ok(report) => {
            inner.deps.reports.set(report.clone());
            let name = task.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if let Err(err) = reconcile_health_issues(inner.deps.issues.as_ref(), &report, name, true)
                && let Some(ref on_error) = inner.deps.on_error
            {
                on_error(err);
            }
        }
        Err(err) => {
            if let Some(ref on_error) = inner.deps.on_error {
                on_error(err);
            }
        }
    }
}
