//! In-memory GitHub usage accounting per operation.
//!
//! Port of `main/services/github/github-usage-ledger.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, SystemClock};
use serde::Serialize;

const SUMMARY_INTERVAL_MS: i64 = 10 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GitHubRequestKind {
    Rest,
    GraphQl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubOutcomeKind {
    Ok,
    NotModified,
    RateLimited,
    Unauthorized,
    NotFound,
    Failed,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubOperationUsage {
    pub operation: String,
    pub kind: GitHubRequestKind,
    pub requests: u64,
    pub points: i64,
    pub not_modified: u64,
    pub rate_limited: u64,
    pub paused_refusals: u64,
    pub budget_refusals: u64,
    pub failures: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubScopeUsage {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUsageTotals {
    pub requests: u64,
    pub points: i64,
    pub rate_limited: u64,
    pub refusals: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUsageSnapshot {
    pub since: i64,
    pub totals: GitHubUsageTotals,
    pub operations: Vec<GitHubOperationUsage>,
    pub scopes: Vec<GitHubScopeUsage>,
}

#[derive(Debug, Clone, Default)]
pub struct ScopeUpdate {
    pub remaining: Option<i64>,
    pub limit: Option<i64>,
    pub reset_at: Option<i64>,
    pub paused_until: Option<i64>,
}

pub type UsageLogFn = Arc<dyn Fn(&str) + Send + Sync>;

struct LedgerState {
    operations: HashMap<String, GitHubOperationUsage>,
    scopes: HashMap<String, GitHubScopeUsage>,
    since: i64,
    last_summary_at: i64,
    requests_at_last_summary: u64,
}

fn lock(m: &Mutex<LedgerState>) -> MutexGuard<'_, LedgerState> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct GitHubUsageLedger {
    clock: Arc<dyn Clock>,
    log: Option<UsageLogFn>,
    state: Mutex<LedgerState>,
}

impl GitHubUsageLedger {
    pub fn new(clock: Option<Arc<dyn Clock>>, log: Option<UsageLogFn>) -> Self {
        let clock = clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
        let since = clock.now_ms();
        Self {
            clock,
            log,
            state: Mutex::new(LedgerState {
                operations: HashMap::new(),
                scopes: HashMap::new(),
                since,
                last_summary_at: since,
                requests_at_last_summary: 0,
            }),
        }
    }

    pub fn record(&self, operation: &str, kind: GitHubRequestKind, outcome: GitHubOutcomeKind, points: i64) {
        let summary_line = {
            let mut guard = lock(&self.state);
            let usage = Self::operation_mut(&mut guard.operations, operation, kind);
            usage.requests += 1;
            usage.points += points;
            match outcome {
                GitHubOutcomeKind::NotModified => usage.not_modified += 1,
                GitHubOutcomeKind::RateLimited => usage.rate_limited += 1,
                GitHubOutcomeKind::Failed | GitHubOutcomeKind::Unauthorized => usage.failures += 1,
                _ => {}
            }
            self.maybe_summarize_locked(&mut guard)
        };
        if let (Some(log), Some(line)) = (&self.log, summary_line) {
            log(&line);
        }
    }

    pub fn record_refusal(&self, operation: &str, kind: GitHubRequestKind, paused: bool) {
        let mut guard = lock(&self.state);
        let usage = Self::operation_mut(&mut guard.operations, operation, kind);
        if paused {
            usage.paused_refusals += 1;
        } else {
            usage.budget_refusals += 1;
        }
    }

    pub fn update_scope(&self, scope: &str, host: &str, update: ScopeUpdate) {
        let mut guard = lock(&self.state);
        let entry = guard.scopes.entry(scope.to_owned()).or_insert_with(|| GitHubScopeUsage {
            host: host.to_owned(),
            remaining: None,
            limit: None,
            reset_at: None,
            paused_until: None,
        });
        entry.host = host.to_owned();
        if let Some(v) = update.remaining {
            entry.remaining = Some(v);
        }
        if let Some(v) = update.limit {
            entry.limit = Some(v);
        }
        if let Some(v) = update.reset_at {
            entry.reset_at = Some(v);
        }
        if let Some(v) = update.paused_until {
            entry.paused_until = Some(v);
        }
    }

    pub fn snapshot(&self) -> GitHubUsageSnapshot {
        let guard = lock(&self.state);
        self.snapshot_locked(&guard)
    }

    fn snapshot_locked(&self, guard: &LedgerState) -> GitHubUsageSnapshot {
        let mut operations: Vec<GitHubOperationUsage> = guard.operations.values().cloned().collect();
        operations.sort_by(|a, b| b.points.cmp(&a.points).then_with(|| b.requests.cmp(&a.requests)));
        let now = self.clock.now_ms();
        let totals = GitHubUsageTotals {
            requests: operations.iter().map(|u| u.requests).sum(),
            points: operations.iter().map(|u| u.points).sum(),
            rate_limited: operations.iter().map(|u| u.rate_limited).sum(),
            refusals: operations.iter().map(|u| u.paused_refusals + u.budget_refusals).sum(),
        };
        let scopes = guard
            .scopes
            .values()
            .map(|s| GitHubScopeUsage {
                host: s.host.clone(),
                remaining: s.remaining,
                limit: s.limit,
                reset_at: s.reset_at.filter(|&ts| ts > now),
                paused_until: s.paused_until.filter(|&ts| ts > now),
            })
            .collect();
        GitHubUsageSnapshot { since: guard.since, totals, operations, scopes }
    }

    fn operation_mut<'a>(
        map: &'a mut HashMap<String, GitHubOperationUsage>,
        operation: &str,
        kind: GitHubRequestKind,
    ) -> &'a mut GitHubOperationUsage {
        let kind_str = match kind {
            GitHubRequestKind::Rest => "rest",
            GitHubRequestKind::GraphQl => "graphql",
        };
        let key = format!("{kind_str}:{operation}");
        map.entry(key).or_insert_with(|| GitHubOperationUsage {
            operation: operation.to_owned(),
            kind,
            requests: 0,
            points: 0,
            not_modified: 0,
            rate_limited: 0,
            paused_refusals: 0,
            budget_refusals: 0,
            failures: 0,
        })
    }

    fn maybe_summarize_locked(&self, guard: &mut LedgerState) -> Option<String> {
        self.log.as_ref()?;
        let now = self.clock.now_ms();
        if now - guard.last_summary_at < SUMMARY_INTERVAL_MS {
            return None;
        }
        let snapshot = self.snapshot_locked(guard);
        let requests = snapshot.totals.requests.saturating_sub(guard.requests_at_last_summary);
        guard.last_summary_at = now;
        guard.requests_at_last_summary = snapshot.totals.requests;
        let top: Vec<String> = snapshot
            .operations
            .iter()
            .take(3)
            .map(|u| format!("{}={}/{}pt", u.operation, u.requests, u.points))
            .collect();
        let scopes: Vec<String> = snapshot
            .scopes
            .iter()
            .map(|s| {
                let rem = s.remaining.map_or_else(|| "?".into(), |v| v.to_string());
                let lim = s.limit.map_or_else(|| "?".into(), |v| v.to_string());
                let paused = if s.paused_until.is_some() { " paused" } else { "" };
                format!("{}:{rem}/{lim}{paused}", s.host)
            })
            .collect();
        let top_str = if top.is_empty() { "none".to_owned() } else { top.join(" ") };
        let scopes_str = if scopes.is_empty() { "unknown".to_owned() } else { scopes.join(" ") };
        Some(format!("GitHub usage: {requests} requests in the last 10 min; top {top_str}; budget {scopes_str}"))
    }
}
