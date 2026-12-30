//! Runs every active hook that matches an event and merges their answers
//! (`main/services/hooks/hook-dispatcher.ts`).

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use indexmap::IndexMap;
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::aliases::{aiden_tool_name, claude_tool_input, claude_tool_name};
use crate::config::clamp_hook_timeout;
use crate::matcher::{CompiledHookMatcher, compile_hook_matcher, matcher_matches_tool, matcher_matches_value};
use crate::merge::{HookMergeEntry, merge_hook_results};
use crate::runner::{HookRawRun, HookRunInput, interpret_hook_run, run_hook_command};
use crate::trust_store::HOOK_FAILURE_LIMIT;
use crate::types::{
    HookDefinition, HookDispatchContext, HookDispatcher, HookEvent, HookMatchTarget, HookOutcome, HookPayload,
    HookPermissionDecision, HookRunRecord, HookRunResultKind, HookScope, fence_as_data,
};

pub const HOOK_RUN_CONCURRENCY: usize = 4;
pub const HOOK_ASYNC_CONCURRENCY: usize = 4;
pub const HOOK_ASYNC_QUEUE_LIMIT: usize = 32;
pub const HOOK_RUN_LOG_SIZE: usize = 20;
const MAX_ASYNC_MESSAGE_CHARS: usize = 1_000;
const IDEMPOTENCY_CACHE_SIZE: usize = 256;
const MATCHER_CACHE_SIZE: usize = 256;

tokio::task_local! {
    static IN_HOOK_RUN: bool;
}

/// True while code runs on behalf of a hook; such code never dispatches hooks.
pub fn is_inside_hook_run() -> bool {
    IN_HOOK_RUN.try_with(|v| *v).unwrap_or(false)
}

/// Run an async block inside a hook-run scope (used internally and in tests).
pub async fn with_hook_run_scope<F: Future>(fut: F) -> F::Output {
    IN_HOOK_RUN.scope(true, fut).await
}

/// A hook to run, or, with `refusal`, a guard whose hook can't run: matching calls are refused.
#[derive(Debug, Clone)]
pub struct ActiveHook {
    pub definition: HookDefinition,
    pub refusal: Option<String>,
}

impl ActiveHook {
    pub fn runnable(definition: HookDefinition) -> Self {
        Self { definition, refusal: None }
    }

    pub fn guard_refusal(definition: HookDefinition, refusal: String) -> Self {
        Self { definition, refusal: Some(refusal) }
    }
}

/// Supplies active hooks for dispatch.
#[async_trait]
pub trait HookDispatcherSource: Send + Sync {
    async fn active_hooks(&self, event: HookEvent, scopes: &[HookScope], cwd: &str) -> Result<Vec<ActiveHook>, String>;

    fn may_have_active_hooks(&self, event: HookEvent, scopes: &[HookScope], tool_name: Option<&str>) -> bool;
}

/// Failure / success health tracker for hooks.
#[async_trait]
pub trait HookHealth: Send + Sync {
    async fn record_success(&self, hook: &HookDefinition) -> Result<(), String>;
    async fn record_failure(&self, hook: &HookDefinition, can_disable: bool) -> Result<(bool, u32), String>;
}

/// Async hook runner function.
pub type HookRunFn = Arc<
    dyn Fn(HookDefinition, HookPayload, HookDispatchContext) -> Pin<Box<dyn Future<Output = HookRawRun> + Send>>
        + Send
        + Sync,
>;

pub type OnHookRunFn = Arc<dyn Fn(&HookDefinition, &HookRunRecord) + Send + Sync>;
pub type OnAutoDisabledFn = Arc<dyn Fn(&HookDefinition) + Send + Sync>;

pub struct HookDispatcherOptions {
    pub source: Arc<dyn HookDispatcherSource>,
    pub health: Option<Arc<dyn HookHealth>>,
    pub run: Option<HookRunFn>,
    pub on_run: Option<OnHookRunFn>,
    pub on_auto_disabled: Option<OnAutoDisabledFn>,
    pub concurrency: usize,
    pub async_concurrency: usize,
    pub async_queue_limit: usize,
    pub failure_limit: u32,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl HookDispatcherOptions {
    pub fn new(source: Arc<dyn HookDispatcherSource>) -> Self {
        Self {
            source,
            health: None,
            run: None,
            on_run: None,
            on_auto_disabled: None,
            concurrency: HOOK_RUN_CONCURRENCY,
            async_concurrency: HOOK_ASYNC_CONCURRENCY,
            async_queue_limit: HOOK_ASYNC_QUEUE_LIMIT,
            failure_limit: HOOK_FAILURE_LIMIT,
            now: HookRunInput::default_now(),
        }
    }
}

fn handler_key(hook: &HookDefinition) -> String {
    let mut env_allow = hook.handler.env_allow.clone().unwrap_or_default();
    env_allow.sort();
    serde_json::json!([
        hook.event.as_str(),
        &hook.matcher,
        &hook.handler.command,
        clamp_hook_timeout(hook.handler.timeout, hook.handler.runs_async),
        hook.handler.runs_async == Some(true),
        hook.handler.fail_closed == Some(true),
        env_allow,
    ])
    .to_string()
}

/// Keep the first of each identical handler, in scope order.
pub fn dedupe_hooks(hooks: &[HookDefinition]) -> Vec<HookDefinition> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for hook in hooks {
        let key = handler_key(hook);
        if seen.insert(key) {
            out.push(hook.clone());
        }
    }
    out
}

/// Fill in Claude spellings so Claude Code scripts read Aiden's payloads unchanged.
pub fn normalize_hook_payload(event: HookEvent, payload: &HookPayload, context: &HookDispatchContext) -> HookPayload {
    let mut normalized = payload.clone();
    normalized.hook_event_name = event;
    if normalized.session_id.is_empty() {
        normalized.session_id = context.session_id.clone();
    }
    if normalized.cwd.is_empty() {
        normalized.cwd = context.cwd.clone();
    }
    let name = payload.aiden_tool_name.clone().or_else(|| payload.tool_name.as_deref().map(aiden_tool_name));
    if let Some(ref input) = payload.tool_input {
        normalized.tool_input = claude_tool_input(name.as_deref().unwrap_or_default(), Some(input));
    }
    if let Some(name) = name {
        normalized.tool_name = Some(claude_tool_name(&name));
        normalized.aiden_tool_name = Some(name);
    }
    normalized
}

fn match_target(event: HookEvent, payload: &HookPayload) -> (Option<&str>, Option<&str>) {
    match event {
        HookEvent::PreToolUse | HookEvent::PostToolUse => {
            (payload.aiden_tool_name.as_deref().or(payload.tool_name.as_deref()), None)
        }
        HookEvent::SessionStart => (None, payload.source.as_deref()),
        HookEvent::PreCompact => (None, payload.trigger.as_deref()),
        HookEvent::Notification => (None, payload.extra.get("notification_type").and_then(serde_json::Value::as_str)),
        _ => (None, None),
    }
}

fn cap(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let prefix: String = text.chars().take(max).collect();
        format!("{prefix}…")
    } else {
        text.to_owned()
    }
}

fn blocks_when_failing(hook: &HookDefinition) -> bool {
    hook.event == HookEvent::PreToolUse
        && hook.handler.fail_closed == Some(true)
        && hook.handler.runs_async != Some(true)
}

struct BoundedCache<K, V> {
    map: IndexMap<K, V>,
    limit: usize,
}

impl<K: Eq + std::hash::Hash, V: Clone> BoundedCache<K, V> {
    fn new(limit: usize) -> Self {
        Self { map: IndexMap::new(), limit }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        if let Some((k, v)) = self.map.shift_remove_entry(key) {
            let ret = v.clone();
            self.map.insert(k, v);
            Some(ret)
        } else {
            None
        }
    }

    fn set(&mut self, key: K, value: V) {
        self.map.shift_remove(&key);
        self.map.insert(key, value);
        while self.map.len() > self.limit {
            self.map.shift_remove_index(0);
        }
    }

    fn remove(&mut self, key: &K) {
        self.map.shift_remove(key);
    }

    fn clear(&mut self) {
        self.map.clear();
    }
}

struct BackgroundJob {
    hook: HookDefinition,
    event: HookEvent,
    payload: HookPayload,
    context: HookDispatchContext,
}

struct BackgroundState {
    next_id: u64,
    queue: VecDeque<BackgroundJob>,
    running: Vec<RunningJob>,
    idle_notify: Arc<Notify>,
    /// One background hook ended.
    ended: Arc<Notify>,
    /// No background hook starts any more: the app quits.
    shut_down: bool,
    /// The folders being deleted, by the id of their [`ClosedFolder`].
    closed: Vec<(u64, PathBuf)>,
}

impl BackgroundState {
    fn admits(&self, cwd: &str) -> bool {
        !self.shut_down && !self.closed.iter().any(|(_, folder)| works_in(cwd, folder))
    }
}

/// While this is held no background hook starts in the folder ([`AidenHookDispatcher::close_folder`]).
#[must_use = "background hooks may start in the folder again once this is dropped"]
pub struct ClosedFolder {
    inner: Arc<DispatcherInner>,
    id: u64,
}

impl Drop for ClosedFolder {
    fn drop(&mut self) {
        if let Ok(mut bg) = self.inner.bg.lock() {
            bg.closed.retain(|(id, _)| *id != self.id);
        }
    }
}

impl std::fmt::Debug for ClosedFolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosedFolder").finish_non_exhaustive()
    }
}

struct RunningJob {
    id: u64,
    cwd: String,
    token: CancellationToken,
}

/// Whether a hook started in `cwd` works in `folder` or below it.
fn works_in(cwd: &str, folder: &Path) -> bool {
    let cwd = Path::new(cwd);
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    cwd.starts_with(folder) || real(cwd).starts_with(real(folder))
}

#[derive(Clone)]
enum CachedEntry {
    InFlight(u64, Arc<tokio::sync::watch::Receiver<Option<Result<HookOutcome, String>>>>),
    Done(Box<HookOutcome>),
}

struct DispatcherInner {
    source: Arc<dyn HookDispatcherSource>,
    health: Option<Arc<dyn HookHealth>>,
    run: HookRunFn,
    on_run: Option<OnHookRunFn>,
    on_auto_disabled: Option<OnAutoDisabledFn>,
    concurrency: usize,
    async_concurrency: usize,
    async_queue_limit: usize,
    failure_limit: u32,
    next_flight_id: std::sync::atomic::AtomicU64,
    outcomes: Mutex<BoundedCache<String, CachedEntry>>,
    matchers: Mutex<BoundedCache<String, Option<CompiledHookMatcher>>>,
    run_logs: Mutex<BTreeMap<String, Vec<HookRunRecord>>>,
    bg: Mutex<BackgroundState>,
}

/// Full Aiden hook dispatcher.
#[derive(Clone)]
pub struct AidenHookDispatcher {
    inner: Arc<DispatcherInner>,
}

impl AidenHookDispatcher {
    pub fn new(options: HookDispatcherOptions) -> Self {
        let now = options.now.clone();
        let run: HookRunFn = options.run.unwrap_or_else(|| {
            Arc::new(move |hook, payload, context| {
                let now = now.clone();
                Box::pin(async move {
                    run_hook_command(HookRunInput {
                        event: hook.event,
                        handler: hook.handler,
                        payload,
                        cwd: context.cwd,
                        session_id: context.session_id,
                        signal: context.signal,
                        base_env: BTreeMap::new(),
                        shell: None,
                        now,
                        clock: HookRunInput::default_clock(),
                    })
                    .await
                })
            })
        });
        Self {
            inner: Arc::new(DispatcherInner {
                source: options.source,
                health: options.health,
                run,
                on_run: options.on_run,
                on_auto_disabled: options.on_auto_disabled,
                concurrency: options.concurrency.max(1),
                async_concurrency: options.async_concurrency.max(1),
                async_queue_limit: options.async_queue_limit,
                failure_limit: options.failure_limit,
                next_flight_id: std::sync::atomic::AtomicU64::new(1),
                outcomes: Mutex::new(BoundedCache::new(IDEMPOTENCY_CACHE_SIZE)),
                matchers: Mutex::new(BoundedCache::new(MATCHER_CACHE_SIZE)),
                run_logs: Mutex::new(BTreeMap::new()),
                bg: Mutex::new(BackgroundState {
                    next_id: 1,
                    queue: VecDeque::new(),
                    running: Vec::new(),
                    idle_notify: Arc::new(Notify::new()),
                    ended: Arc::new(Notify::new()),
                    shut_down: false,
                    closed: Vec::new(),
                }),
            }),
        }
    }

    pub fn get_run_log(&self, hook_id: &str) -> Vec<HookRunRecord> {
        self.inner.run_logs.lock().ok().and_then(|g| g.get(hook_id).cloned()).unwrap_or_default()
    }

    pub fn last_run(&self, hook_id: &str) -> Option<HookRunRecord> {
        self.inner.run_logs.lock().ok().and_then(|g| g.get(hook_id).and_then(|v| v.last().cloned()))
    }

    pub fn clear_idempotency_cache(&self) {
        if let Ok(mut guard) = self.inner.outcomes.lock() {
            guard.clear();
        }
    }

    pub fn stop_background_hooks(&self) {
        let notify = {
            let Ok(mut bg) = self.inner.bg.lock() else {
                return;
            };
            bg.queue.clear();
            for job in &bg.running {
                job.token.cancel();
            }
            bg.idle_notify.clone()
        };
        if self.background_hook_count() == 0 {
            notify.notify_waiters();
        }
    }

    /// [`Self::stop_background_hooks`] for the end of the app: none starts afterwards either, so
    /// what a reply that is still ending starts does not outlive it.
    pub fn shut_down_background_hooks(&self) {
        if let Ok(mut bg) = self.inner.bg.lock() {
            bg.shut_down = true;
        }
        self.stop_background_hooks();
    }

    /// Stops the background hooks started in `folder` and waits until none works there, so the
    /// folder can be deleted. None starts there until the answer is dropped, whatever a reply that
    /// ends meanwhile asks for. Hooks elsewhere go on.
    pub async fn close_folder(&self, folder: &Path) -> ClosedFolder {
        let id = self.inner.next_flight_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut bg) = self.inner.bg.lock() {
            bg.closed.push((id, folder.to_path_buf()));
        }
        let closed = ClosedFolder { inner: Arc::clone(&self.inner), id };
        self.stop_background_hooks_in(folder).await;
        closed
    }

    async fn stop_background_hooks_in(&self, folder: &Path) {
        loop {
            let ended = {
                let Ok(mut bg) = self.inner.bg.lock() else {
                    return;
                };
                bg.queue.retain(|job| !works_in(&job.context.cwd, folder));
                let mut working = false;
                for job in bg.running.iter().filter(|job| works_in(&job.cwd, folder)) {
                    job.token.cancel();
                    working = true;
                }
                if !working {
                    if bg.running.is_empty() && bg.queue.is_empty() {
                        bg.idle_notify.notify_waiters();
                    }
                    return;
                }
                bg.ended.clone().notified_owned()
            };
            ended.await;
        }
    }

    pub fn background_hook_count(&self) -> usize {
        self.inner.bg.lock().map(|bg| bg.running.len() + bg.queue.len()).unwrap_or(0)
    }

    pub async fn when_background_idle(&self) {
        loop {
            let notified = {
                let Ok(bg) = self.inner.bg.lock() else {
                    return;
                };
                if bg.running.is_empty() && bg.queue.is_empty() {
                    return;
                }
                bg.idle_notify.clone().notified_owned()
            };
            notified.await;
        }
    }

    fn compiled(&self, matcher: &str) -> Option<CompiledHookMatcher> {
        if let Ok(mut guard) = self.inner.matchers.lock()
            && let Some(cached) = guard.get(&matcher.to_owned())
        {
            return cached;
        }
        let compiled = compile_hook_matcher(Some(matcher)).ok();
        if let Ok(mut guard) = self.inner.matchers.lock() {
            guard.set(matcher.to_owned(), compiled.clone());
        }
        compiled
    }

    fn matches(&self, hook: &HookDefinition, event: HookEvent, payload: &HookPayload) -> bool {
        let Some(matcher) = self.compiled(&hook.matcher) else {
            return false;
        };
        let (tool, value) = match_target(event, payload);
        match event.match_target() {
            Some(HookMatchTarget::Tool) => {
                matches!(matcher, CompiledHookMatcher::All) || tool.is_some_and(|t| matcher_matches_tool(&matcher, t))
            }
            Some(HookMatchTarget::Value) => matcher_matches_value(&matcher, value),
            None => true,
        }
    }

    fn record_run(&self, hook: &HookDefinition, entry: HookRunRecord) {
        if let Ok(mut guard) = self.inner.run_logs.lock() {
            let log = guard.entry(hook.id.clone()).or_default();
            log.push(entry.clone());
            if log.len() > HOOK_RUN_LOG_SIZE {
                let drop_count = log.len() - HOOK_RUN_LOG_SIZE;
                log.drain(0..drop_count);
            }
        }
        if let Some(ref on_run) = self.inner.on_run {
            on_run(hook, &entry);
        }
    }

    async fn run_one(
        &self,
        hook: HookDefinition,
        event: HookEvent,
        payload: HookPayload,
        context: HookDispatchContext,
    ) -> HookMergeEntry {
        let raw = (self.inner.run)(hook.clone(), payload, context).await;
        let mut result = interpret_hook_run(event, &raw, hook.handler.fail_closed == Some(true));
        self.record_run(
            &hook,
            HookRunRecord {
                hook_id: hook.id.clone(),
                event,
                started_at: raw.started_at,
                duration_ms: raw.duration_ms,
                exit_code: raw.exit_code,
                timed_out: raw.timed_out,
                output_excerpt: result.excerpt.clone(),
                result: result.result,
            },
        );
        if let Some(ref health) = self.inner.health
            && !raw.aborted
        {
            if result.result == HookRunResultKind::Error {
                let fail_closed = blocks_when_failing(&hook);
                if let Ok((auto_disabled, consecutive)) = health.record_failure(&hook, !fail_closed).await {
                    if auto_disabled && let Some(ref cb) = self.inner.on_auto_disabled {
                        cb(&hook);
                    }
                    if fail_closed
                        && consecutive >= self.inner.failure_limit
                        && let Some(err) = result.error.as_deref()
                    {
                        result.error = Some(format!(
                            "{err} ({consecutive} failures in a row; it stays on because it blocks when it fails, so fix it or turn it off in Settings → Skills & Connectors → Hooks)"
                        ));
                    }
                }
            } else {
                drop(health.record_success(&hook).await);
            }
        }
        HookMergeEntry { hook_id: hook.id, hook_name: hook.name, result }
    }

    fn report_lines(context: &HookDispatchContext, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        if let Some(ref report) = context.report_async {
            report(lines);
        }
    }

    fn enqueue_background(&self, jobs: Vec<BackgroundJob>) {
        for job in jobs {
            let mut rejected: Option<BackgroundJob> = None;
            {
                let Ok(mut bg) = self.inner.bg.lock() else {
                    return;
                };
                if !bg.admits(&job.context.cwd) {
                    continue;
                }
                if bg.running.len() >= self.inner.async_concurrency && bg.queue.len() >= self.inner.async_queue_limit {
                    rejected = Some(job);
                } else {
                    bg.queue.push_back(job);
                }
            }
            if let Some(job) = rejected {
                Self::report_lines(
                    &job.context,
                    vec![format!(
                        "Hook \"{}\" was skipped: too many background hooks are already waiting.",
                        job.hook.name
                    )],
                );
            } else {
                self.pump_background();
            }
        }
    }

    fn pump_background(&self) {
        loop {
            let next_job = {
                let Ok(mut bg) = self.inner.bg.lock() else {
                    return;
                };
                if bg.running.len() >= self.inner.async_concurrency {
                    return;
                }
                let Some(job) = bg.queue.pop_front() else {
                    return;
                };
                let job_id = bg.next_id;
                bg.next_id += 1;
                let token = CancellationToken::new();
                bg.running.push(RunningJob { id: job_id, cwd: job.context.cwd.clone(), token: token.clone() });
                (job, job_id, token)
            };
            let (job, job_id, token) = next_job;
            let this = self.clone();
            tokio::spawn(async move {
                let bg_ctx = HookDispatchContext {
                    scopes: job.context.scopes.clone(),
                    cwd: job.context.cwd.clone(),
                    session_id: job.context.session_id.clone(),
                    idempotency_key: None,
                    signal: Some(token.clone()),
                    report_async: job.context.report_async.clone(),
                };
                let entry = with_hook_run_scope(this.run_one(job.hook.clone(), job.event, job.payload, bg_ctx)).await;
                if !token.is_cancelled() {
                    let mut lines = Vec::new();
                    if let Some(ref msg) = entry.result.system_message {
                        lines.push(format!("{}: {}", job.hook.name, cap(msg, MAX_ASYNC_MESSAGE_CHARS)));
                    }
                    if entry.result.result == HookRunResultKind::Error
                        && let Some(ref err) = entry.result.error
                    {
                        lines.push(format!("Hook \"{}\" {err} in the background.", job.hook.name));
                    }
                    Self::report_lines(&job.context, lines);
                }
                let idle_notify = {
                    let Ok(mut bg) = this.inner.bg.lock() else {
                        return;
                    };
                    bg.running.retain(|running| running.id != job_id);
                    bg.ended.notify_waiters();
                    if bg.running.is_empty() && bg.queue.is_empty() { Some(bg.idle_notify.clone()) } else { None }
                };
                this.pump_background();
                if let Some(notify) = idle_notify {
                    notify.notify_waiters();
                }
            });
        }
    }

    async fn execute(
        &self,
        event: HookEvent,
        payload: HookPayload,
        context: HookDispatchContext,
    ) -> (HookOutcome, bool) {
        let hooks = match self.inner.source.active_hooks(event, &context.scopes, &context.cwd).await {
            Ok(h) => h,
            Err(error) => {
                let outcome = if event == HookEvent::PreToolUse {
                    let reason = format!("Aiden could not load your hooks, so it blocked this tool call: {error}");
                    HookOutcome {
                        ran_hooks: Vec::new(),
                        decision: Some(HookPermissionDecision::Deny),
                        reason_for_model: Some(fence_as_data("Hook result", &reason)),
                        notices: Some(vec![format!("{reason}.")]),
                        reason: Some(reason),
                        ..HookOutcome::default()
                    }
                } else {
                    HookOutcome {
                        ran_hooks: Vec::new(),
                        notices: Some(vec![format!(
                            "Aiden could not load your hooks and continued without them: {error}."
                        )]),
                        ..HookOutcome::default()
                    }
                };
                return (outcome, false);
            }
        };

        let normalized = normalize_hook_payload(event, &payload, &context);
        let matched: Vec<ActiveHook> = hooks
            .into_iter()
            .filter(|h| h.definition.event == event && self.matches(&h.definition, event, &normalized))
            .collect();
        let defs: Vec<HookDefinition> = matched.iter().map(|h| h.definition.clone()).collect();
        let selected = dedupe_hooks(&defs);
        if selected.is_empty() || context.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return (HookOutcome::default(), true);
        }

        if let Some(refusal) = matched.iter().find_map(|h| h.refusal.as_ref()) {
            let outcome = HookOutcome {
                ran_hooks: Vec::new(),
                decision: Some(HookPermissionDecision::Deny),
                reason: Some(refusal.clone()),
                reason_for_model: Some(fence_as_data("Hook result", refusal)),
                notices: Some(vec![format!("{refusal}.")]),
                ..HookOutcome::default()
            };
            return (outcome, false);
        }

        let mut background = Vec::new();
        let mut waited = Vec::new();
        for hook in selected {
            if hook.handler.runs_async == Some(true) {
                background.push(BackgroundJob { hook, event, payload: normalized.clone(), context: context.clone() });
            } else {
                waited.push(hook);
            }
        }

        if !background.is_empty() {
            self.enqueue_background(background);
        }
        if waited.is_empty() {
            return (HookOutcome::default(), true);
        }

        let sem = Arc::new(Semaphore::new(self.inner.concurrency));
        let entries = with_hook_run_scope(async {
            let mut handles = Vec::with_capacity(waited.len());
            for hook in waited {
                let sem = sem.clone();
                let this = self.clone();
                let payload = normalized.clone();
                let ctx = context.clone();
                let (tx, rx) = oneshot::channel();
                tokio::spawn(async move {
                    let _permit = sem.acquire_owned().await;
                    let entry = with_hook_run_scope(this.run_one(hook, event, payload, ctx)).await;
                    drop(tx.send(entry));
                });
                handles.push(rx);
            }
            let mut out = Vec::with_capacity(handles.len());
            for rx in handles {
                if let Ok(entry) = rx.await {
                    out.push(entry);
                }
            }
            out
        })
        .await;

        (merge_hook_results(event, &entries, Some(&normalized)), true)
    }
}

#[async_trait]
impl HookDispatcher for AidenHookDispatcher {
    async fn dispatch(
        &self,
        event: HookEvent,
        payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        if is_inside_hook_run() {
            return Ok(HookOutcome::default());
        }
        let Some(ref idem) = context.idempotency_key else {
            let (outcome, _) = self.execute(event, payload, context).await;
            return Ok(outcome);
        };
        let key = format!("{}\u{0000}{idem}", event.as_str());

        let existing = {
            let Ok(mut guard) = self.inner.outcomes.lock() else {
                let (outcome, _) = self.execute(event, payload, context).await;
                return Ok(outcome);
            };
            guard.get(&key)
        };
        if let Some(entry) = existing {
            match entry {
                CachedEntry::Done(outcome) => return Ok(*outcome),
                CachedEntry::InFlight(_, rx) => {
                    let mut rx = (*rx).clone();
                    loop {
                        if let Some(res) = rx.borrow().clone() {
                            return res;
                        }
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                }
            }
        }

        let flight_id = self.inner.next_flight_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = tokio::sync::watch::channel(None);
        {
            if let Ok(mut guard) = self.inner.outcomes.lock() {
                guard.set(key.clone(), CachedEntry::InFlight(flight_id, Arc::new(rx)));
            }
        }

        let aborted_before = context.signal.as_ref().is_some_and(CancellationToken::is_cancelled);
        let (outcome, cacheable) = self.execute(event, payload, context.clone()).await;
        let aborted = aborted_before || context.signal.as_ref().is_some_and(CancellationToken::is_cancelled);

        if let Ok(mut guard) = self.inner.outcomes.lock() {
            let still_ours = matches!(
                guard.map.get(&key),
                Some(CachedEntry::InFlight(id, _)) if *id == flight_id
            );
            if still_ours {
                if aborted || !cacheable {
                    guard.remove(&key);
                } else {
                    guard.set(key, CachedEntry::Done(Box::new(outcome.clone())));
                }
            }
        }
        drop(tx.send(Some(Ok(outcome.clone()))));
        Ok(outcome)
    }

    fn has_hooks(&self, event: HookEvent, scopes: &[HookScope], tool_name: Option<&str>) -> bool {
        if is_inside_hook_run() {
            return false;
        }
        self.inner.source.may_have_active_hooks(event, scopes, tool_name)
    }
}
