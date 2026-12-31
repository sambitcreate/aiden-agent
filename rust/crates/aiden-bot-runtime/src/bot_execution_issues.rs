//! Execution issue cards and quiet retry cadence
//! (`main/services/bot-runtime/bot-execution-issues.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bots::issues::service::{BotIssueRaise, BotIssueService};
use aiden_bots::issues::{BOT_ISSUE_LIMIT_BODY_CHARS, BotIssueAction, BotIssueKind, BotIssueResolution};
use aiden_bots::routine_models::{BotExecutionClaim, SpendingDispatchOwner, bot_execution_budget_owner};
use aiden_bots::routine_recovery::routine_blocked_key;
use aiden_pi_ai::types::AssistantMessage;

use crate::bot_execution::error_summary::{
    BotProviderErrorSettingsSection, classify_bot_provider_error, format_bot_provider_error,
};

/// Quiet tries before a blocked run asks the person: 20s, 40s, 60s.
pub const BOT_EXECUTION_RETRY_DELAYS_MS: [u64; 3] = [20_000, 40_000, 60_000];

/// Outcome of one quiet retry attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotExecutionRetryResult {
    /// Resume went through; if it blocks again, that counts as the next try.
    Resumed,
    /// The run is no longer waiting on this block: stop trying.
    Moot,
    /// Resume was refused: the block still stands.
    Failed,
}

/// Kind of execution block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotExecutionBlockKind {
    SpendingUnknown,
    Unavailable,
}

/// Cancellable timer handle.
pub trait ExecutionIssueTimerHandle: Send + Sync {
    fn cancel(&self);
}

/// Timer factory.
pub type ExecutionIssueTimerFactory =
    Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>, u64) -> Box<dyn ExecutionIssueTimerHandle> + Send + Sync>;

/// Issue sink port (implemented by [`BotIssueService`]).
pub trait BotExecutionIssueSink: Send + Sync {
    fn raise(&self, input: &BotIssueRaise) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
    fn resolve(
        &self,
        bot_id: &str,
        dedupe_key: &str,
        resolution: BotIssueResolution,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
}

impl BotExecutionIssueSink for BotIssueService {
    fn raise(&self, input: &BotIssueRaise) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        let res = BotIssueService::raise(self, input).map(|_| ());
        Box::pin(async move { res })
    }

    fn resolve(
        &self,
        bot_id: &str,
        dedupe_key: &str,
        resolution: BotIssueResolution,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
        let res = BotIssueService::resolve(self, bot_id, dedupe_key, resolution);
        Box::pin(async move { res })
    }
}

/// Pending spending dispatch lookup port.
pub trait BotExecutionPendingDispatchPort: Send + Sync {
    fn pending_dispatch(
        &self,
        owner: SpendingDispatchOwner,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>;
}

/// Retry callback type.
pub type BotExecutionRetryFn = Arc<
    dyn Fn(
            String,
            BotExecutionClaim,
            usize,
        ) -> Pin<Box<dyn Future<Output = Result<BotExecutionRetryResult, String>> + Send>>
        + Send
        + Sync,
>;

/// A failed chat turn to tell the person about, when no setting would fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotProviderErrorNotice {
    pub bot_id: String,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
}

/// Delivers a [`BotProviderErrorNotice`] without blocking the Bot.
pub type BotDeliverErrorFn =
    Arc<dyn Fn(BotProviderErrorNotice) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Options for [`BotExecutionIssues`].
#[derive(Default)]
pub struct BotExecutionIssueOptions {
    pub retry: Option<BotExecutionRetryFn>,
    pub set_timer: Option<ExecutionIssueTimerFactory>,
    /// Tells the person that a chat turn failed with a provider error.
    pub deliver_error: Option<BotDeliverErrorFn>,
    /// The Bot's display name, for failure notices.
    pub bot_name: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    pub on_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

fn open_settings(section: BotProviderErrorSettingsSection) -> BotIssueAction {
    BotIssueAction::OpenSettings { section: section.as_str().to_owned() }
}

fn provider_error_key(section: BotProviderErrorSettingsSection) -> String {
    format!("execution-error:{}", section.as_str())
}

struct RetryEntry {
    token: u64,
    attempts: usize,
    timer: Option<Box<dyn ExecutionIssueTimerHandle>>,
}

/// Manages quiet retries and deduplicated issue cards for blocked Bot executions.
#[derive(Clone)]
pub struct BotExecutionIssues {
    inner: Arc<Inner>,
}

struct Inner {
    issues: Arc<dyn BotExecutionIssueSink>,
    spending: Arc<dyn BotExecutionPendingDispatchPort>,
    options: BotExecutionIssueOptions,
    retries: Mutex<HashMap<String, RetryEntry>>,
    next_token: Mutex<u64>,
}

impl BotExecutionIssues {
    /// Create a new [`BotExecutionIssues`] coordinator.
    pub fn new(
        issues: Arc<dyn BotExecutionIssueSink>,
        spending: Arc<dyn BotExecutionPendingDispatchPort>,
        options: BotExecutionIssueOptions,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                issues,
                spending,
                options,
                retries: Mutex::new(HashMap::new()),
                next_token: Mutex::new(1),
            }),
        }
    }

    fn forget(&self, claim_id: &str) {
        if let Some(mut entry) = self.inner.retries.lock().unwrap_or_else(|e| e.into_inner()).remove(claim_id)
            && let Some(timer) = entry.timer.take()
        {
            timer.cancel();
        }
    }

    async fn raise(
        &self,
        bot_id: &str,
        claim: &BotExecutionClaim,
        message: &str,
        dispatch_id: Option<&str>,
        settings_section: Option<BotProviderErrorSettingsSection>,
    ) -> Result<(), String> {
        let quiet = dispatch_id.is_none() && claim.routine_id.is_none();
        let (dedupe_key, title) = match (dispatch_id, &claim.routine_id) {
            (Some(id), _) => (format!("execution-cost:{id}"), "Review this run before resuming"),
            (None, Some(routine)) => (routine_blocked_key(routine), "A routine could not run"),
            (None, None) => (format!("execution:{}", claim.id), "Review this run before resuming"),
        };
        let mut actions = Vec::new();
        // The cost decision is made in the chat, so its button stays next to the settings one.
        if settings_section.is_none() || dispatch_id.is_some() {
            actions.push(BotIssueAction::OpenChat);
        }
        actions.extend(settings_section.map(open_settings));
        let input = BotIssueRaise {
            bot_id: bot_id.to_owned(),
            kind: BotIssueKind::PreflightFailed,
            dedupe_key,
            title: title.to_owned(),
            body: message.to_owned(),
            routine_id: claim.routine_id.clone(),
            actions,
            access: None,
            quiet,
        };
        self.inner.issues.raise(&input).await
    }

    /// Record a blocked execution; schedules quiet retries when eligible, or raises the card.
    pub fn blocked<'a>(
        &'a self,
        bot_id: &'a str,
        claim: &'a BotExecutionClaim,
        message: &'a str,
        kind: BotExecutionBlockKind,
        settings_section: Option<BotProviderErrorSettingsSection>,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let pending = if kind == BotExecutionBlockKind::SpendingUnknown {
                self.inner.spending.pending_dispatch(bot_execution_budget_owner(claim)).await?
            } else {
                None
            };
            // A routine's run is over in its own conversation: a quiet Resume would answer the person's turn.
            let over = claim.routine_id.is_some();
            if pending.is_some() || over || self.inner.options.retry.is_none() || self.inner.options.set_timer.is_none()
            {
                self.forget(&claim.id);
                self.raise(bot_id, claim, message, pending.as_deref(), settings_section).await?;
                return Ok(());
            }

            let next_try = {
                let mut map = self.inner.retries.lock().unwrap_or_else(|e| e.into_inner());
                let entry = map.entry(claim.id.clone()).or_insert_with(|| {
                    let mut tok = self.inner.next_token.lock().unwrap_or_else(|e| e.into_inner());
                    let id = *tok;
                    *tok += 1;
                    RetryEntry { token: id, attempts: 0, timer: None }
                });
                if let Some(t) = entry.timer.take() {
                    t.cancel();
                }
                let attempt = entry.attempts;
                if attempt >= BOT_EXECUTION_RETRY_DELAYS_MS.len() {
                    map.remove(&claim.id);
                    None
                } else {
                    entry.attempts = attempt + 1;
                    Some((entry.token, attempt, BOT_EXECUTION_RETRY_DELAYS_MS[attempt]))
                }
            };
            let Some((token, attempt, delay)) = next_try else {
                self.raise(bot_id, claim, message, None, settings_section).await?;
                return Ok(());
            };

            let this = self.clone();
            let bot_id_owned = bot_id.to_owned();
            let claim_owned = claim.clone();
            let message_owned = message.to_owned();
            let (Some(set_timer), Some(retry_fn)) = (&self.inner.options.set_timer, &self.inner.options.retry) else {
                return Ok(());
            };
            let set_timer = Arc::clone(set_timer);
            let retry_fn = Arc::clone(retry_fn);

            let handle = set_timer(
                Box::new(move || {
                    {
                        let mut map = this.inner.retries.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(entry) = map.get_mut(&claim_owned.id) else {
                            return;
                        };
                        if entry.token != token {
                            return;
                        }
                        entry.timer = None;
                    }
                    let this_task = this.clone();
                    let retry_call = Arc::clone(&retry_fn);
                    let bot_id_task = bot_id_owned.clone();
                    let claim_task = claim_owned.clone();
                    let message_task = message_owned.clone();
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        rt.spawn(async move {
                            let res = retry_call(bot_id_task.clone(), claim_task.clone(), attempt + 1).await;
                            let untouched = || {
                                let map = this_task.inner.retries.lock().unwrap_or_else(|e| e.into_inner());
                                map.get(&claim_task.id)
                                    .is_some_and(|e| e.token == token && e.attempts == attempt + 1 && e.timer.is_none())
                            };
                            let same_entry = {
                                let map = this_task.inner.retries.lock().unwrap_or_else(|e| e.into_inner());
                                map.get(&claim_task.id).is_some_and(|e| e.token == token)
                            };
                            match res {
                                Ok(BotExecutionRetryResult::Moot) => {
                                    if same_entry {
                                        this_task.forget(&claim_task.id);
                                    }
                                }
                                Ok(BotExecutionRetryResult::Failed) => {
                                    if same_entry && untouched() {
                                        if let Err(err) = this_task
                                            .blocked(&bot_id_task, &claim_task, &message_task, kind, settings_section)
                                            .await
                                            && let Some(on_err) = this_task.inner.options.on_error.as_ref()
                                        {
                                            on_err(&bot_id_task, &err);
                                        }
                                    }
                                }
                                Ok(BotExecutionRetryResult::Resumed) => {}
                                Err(err) => {
                                    if let Some(on_err) = this_task.inner.options.on_error.as_ref() {
                                        on_err(&bot_id_task, &err);
                                    }
                                    if untouched()
                                        && let Err(e2) = this_task
                                            .blocked(&bot_id_task, &claim_task, &message_task, kind, settings_section)
                                            .await
                                        && let Some(on_err) = this_task.inner.options.on_error.as_ref()
                                    {
                                        on_err(&bot_id_task, &e2);
                                    }
                                }
                            }
                        });
                    }
                }),
                delay,
            );
            let mut map = self.inner.retries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&claim.id)
                && entry.token == token
            {
                entry.timer = Some(handle);
            } else {
                handle.cancel();
            }
            Ok(())
        })
    }

    /// Surface a settled provider error. A failure a setting can fix becomes a Needs-you card that
    /// opens that setting; any other failed chat turn is a notice with the provider's own reason.
    pub async fn provider_error(
        &self,
        bot_id: &str,
        claim: &BotExecutionClaim,
        message: &AssistantMessage,
    ) -> Result<(), String> {
        // Routines already raise and deliver their own recovery issues.
        if claim.routine_id.is_some() {
            return Ok(());
        }
        let raw = message.error_message.as_deref().unwrap_or_default();
        let body = format_bot_provider_error(raw, Some(BOT_ISSUE_LIMIT_BODY_CHARS));
        if body.is_empty() {
            return Ok(());
        }
        let category = classify_bot_provider_error(message).category;
        if let Some(section) = category.settings_section() {
            let input = BotIssueRaise {
                bot_id: bot_id.to_owned(),
                kind: BotIssueKind::PreflightFailed,
                dedupe_key: provider_error_key(section),
                title: category.issue_title().to_owned(),
                body,
                routine_id: None,
                actions: vec![open_settings(section)],
                access: None,
                quiet: false,
            };
            return self.inner.issues.raise(&input).await;
        }
        let Some(deliver) = &self.inner.options.deliver_error else {
            return Ok(());
        };
        let name = self.inner.options.bot_name.as_ref().and_then(|bot_name| bot_name(bot_id));
        let title = match name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => format!("{name}: {}", category.issue_title()),
            None => category.issue_title().to_owned(),
        };
        deliver(BotProviderErrorNotice {
            bot_id: bot_id.to_owned(),
            dedupe_key: format!("provider-error:{}", claim.request_id),
            title,
            body,
        })
        .await
    }

    /// The execution settled: cancel any pending retry and mark its issues fixed.
    pub async fn settled(&self, bot_id: &str, claim: &BotExecutionClaim) -> Result<(), String> {
        self.forget(&claim.id);
        let _ =
            self.inner.issues.resolve(bot_id, &format!("execution:{}", claim.id), BotIssueResolution::Fixed).await?;
        for section in BotProviderErrorSettingsSection::ALL {
            let _ = self.inner.issues.resolve(bot_id, &provider_error_key(section), BotIssueResolution::Fixed).await?;
        }
        Ok(())
    }

    /// The person dismissed the run: cancel any pending retry and dismiss the issue.
    pub async fn dismissed(&self, bot_id: &str, claim: &BotExecutionClaim) -> Result<(), String> {
        self.forget(&claim.id);
        let _ = self
            .inner
            .issues
            .resolve(bot_id, &format!("execution:{}", claim.id), BotIssueResolution::Dismissed)
            .await?;
        Ok(())
    }

    /// The person acknowledged the uncertain cost dispatch: resolve the cost issue.
    pub async fn acknowledged(&self, bot_id: &str, dispatch_id: &str) -> Result<(), String> {
        let _ = self
            .inner
            .issues
            .resolve(bot_id, &format!("execution-cost:{dispatch_id}"), BotIssueResolution::Fixed)
            .await?;
        Ok(())
    }
}

/// Construct a [`BotExecutionIssues`] coordinator.
pub fn create_bot_execution_issues(
    issues: Arc<dyn BotExecutionIssueSink>,
    spending: Arc<dyn BotExecutionPendingDispatchPort>,
    options: BotExecutionIssueOptions,
) -> BotExecutionIssues {
    BotExecutionIssues::new(issues, spending, options)
}
