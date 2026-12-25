//! Bot issue service: `main/services/bot-issues/service.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};

use serde_json::{Value, json};

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = (getrandom::fill(&mut b)).ok();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

use crate::issues::store::{
    BOT_ISSUE_ENTRY_KIND, BOT_ISSUE_LIMIT_BODY_CHARS, BOT_ISSUE_LIMIT_OPEN_PER_BOT, BOT_ISSUE_LIMIT_TITLE_CHARS,
    BOT_ISSUE_STATUS_ENTRY_KIND, BotAccessAuthorization, BotIssue, BotIssueAccess, BotIssueAction, BotIssueKind,
    BotIssueResolution, BotIssueStore, StoredBotIssue, bot_issue_of,
};

/// How long an ask waits on the person before its one reminder (4 hours).
pub const BOT_ISSUE_REMIND_AFTER_MS: i64 = 4 * 60 * 60_000;

/// Reminder title helper (`botIssueReminderTitle`).
pub fn bot_issue_reminder_title(title: &str) -> String {
    format!("Reminder: {title}")
}

/// Result of `act`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotIssueActResult {
    /// Action ran / card answered.
    Done,
    /// Issue is no longer open (or already in flight).
    NotOpen,
    /// Action is not offered or invalid for this issue.
    Invalid,
}

/// Result of `resume_routine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotIssueResumeResult {
    /// Routine was resumed.
    Resumed,
    /// Routine no longer exists.
    Missing,
}

/// Stale access request error (`BotAccessRequestStaleError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BotAccessRequestStaleError(pub String);

/// Stale folder grant replay error (`BotFolderGrantReplayStaleError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BotFolderGrantReplayStaleError(pub String);

/// Error returned by `allow_folder`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotIssueAllowFolderError {
    /// Policy or request became stale.
    #[error(transparent)]
    Stale(#[from] BotAccessRequestStaleError),
    /// Journal replay detected stale operation.
    #[error(transparent)]
    ReplayStale(#[from] BotFolderGrantReplayStaleError),
    /// Any other failure.
    #[error("{0}")]
    Other(String),
}

/// Input to `BotIssueService::raise`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueRaise {
    /// Bot id.
    pub bot_id: String,
    /// Issue kind.
    pub kind: BotIssueKind,
    /// Dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Optional routine id.
    pub routine_id: Option<String>,
    /// Optional private access metadata.
    pub access: Option<BotIssueAccess>,
    /// Actions (0..=2).
    pub actions: Vec<BotIssueAction>,
    /// Heads-up only (quiet).
    pub quiet: bool,
}

/// Minimal delivery payload emitted by `BotIssueService`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueDeliveryInput {
    /// Bot id.
    pub bot_id: String,
    /// Always `"issue"`.
    pub class: String,
    /// Optional audience gate (`"bot:access-requests"` for `access_needed`).
    pub required_capability: Option<String>,
    /// Dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Always `"info"`.
    pub status: String,
    /// Quiet flag.
    pub quiet: Option<bool>,
}

/// Funnel port used by `BotIssueService`.
pub trait BotIssueDeliveryFunnel: Send + Sync {
    /// Deliver an issue notification.
    fn deliver(&self, input: BotIssueDeliveryInput) -> Result<String, String>;
}

/// Folder grant request passed to `BotIssueServiceActions::allow_folder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueAllowFolderRequest {
    /// Folder path.
    pub folder_path: String,
    /// Optional root id.
    pub root_id: Option<String>,
    /// Captured authorization.
    pub authorization: BotAccessAuthorization,
}

/// Host actions invoked when a person answers an issue card.
pub struct BotIssueServiceActions {
    /// Optional persistent folder grant callback.
    pub allow_folder: Option<
        Arc<dyn Fn(&str, BotIssueAllowFolderRequest, &str) -> Result<String, BotIssueAllowFolderError> + Send + Sync>,
    >,
    /// Turn a Bot's routine back on.
    pub resume_routine: Arc<dyn Fn(&str, &str) -> Result<BotIssueResumeResult, String> + Send + Sync>,
    /// Stop a stalled run.
    pub stop_run: Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>,
    /// Snooze a stall.
    pub snooze_stall: Arc<dyn Fn(&str) + Send + Sync>,
    /// Open Bot settings.
    pub open_settings: Arc<dyn Fn(&str, &str) + Send + Sync>,
}

/// Dependencies for `BotIssueService`.
pub struct BotIssueServiceDeps {
    /// Backing store.
    pub store: BotIssueStore,
    /// Append a durable chat entry.
    pub append_entry: Arc<dyn Fn(&str, &str, Value) -> Result<(), String> + Send + Sync>,
    /// Delivery funnel.
    pub funnel: Arc<dyn BotIssueDeliveryFunnel>,
    /// Host actions.
    pub actions: BotIssueServiceActions,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Optional background repair error reporter.
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

fn bound(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= limit {
        return trimmed.to_owned();
    }
    let prefix: String = chars[..limit.saturating_sub(1)].iter().collect();
    format!("{}…", prefix.trim_end())
}

fn same_action(left: &BotIssueAction, right: &BotIssueAction) -> bool {
    left == right
}

fn is_open(issue: &BotIssue) -> bool {
    issue.resolved_at.is_none()
}

fn access_identity(access: Option<&BotIssueAccess>) -> String {
    match access {
        None => "null".to_owned(),
        Some(a) => {
            let auth = &a.authorization;
            json!([
                a.folder_path,
                a.root_id,
                auth.policy_revision,
                auth.target,
                auth.root,
                auth.identity.as_ref().map(|i| &i.device),
                auth.identity.as_ref().map(|i| &i.inode),
                auth.root_id,
                auth.inventory_revision,
                auth.choices,
            ])
            .to_string()
        }
    }
}

fn published(stored: &StoredBotIssue) -> BotIssue {
    let mut issue = stored.issue.clone();
    issue.access = None;
    issue
}

fn build_issue(input: &BotIssueRaise, id: String, at: i64) -> Result<StoredBotIssue, String> {
    let collapsed: String = input.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded_title = bound(&collapsed, BOT_ISSUE_LIMIT_TITLE_CHARS);
    let title = if bounded_title.is_empty() { "Needs you".to_owned() } else { bounded_title };
    let body = bound(&input.body, BOT_ISSUE_LIMIT_BODY_CHARS);
    let actions: Vec<BotIssueAction> = input.actions.iter().take(2).cloned().collect();

    let issue = BotIssue {
        id,
        bot_id: input.bot_id.clone(),
        kind: input.kind,
        dedupe_key: input.dedupe_key.clone(),
        title,
        body,
        routine_id: input.routine_id.clone(),
        access: input.access.clone(),
        actions,
        created_at: at,
        resolved_at: None,
        resolution: None,
    };
    if bot_issue_of(&issue, Some(&input.bot_id)).is_none() {
        return Err("This issue can’t be stored.".to_owned());
    }
    if issue.kind != BotIssueKind::AccessNeeded
        && issue.actions.iter().any(|a| matches!(a, BotIssueAction::DismissAccess))
    {
        return Err("Only access issues can offer Not now.".to_owned());
    }
    if issue.actions.iter().any(|a| matches!(a, BotIssueAction::AllowFolder))
        && issue.access.as_ref().and_then(|a| a.folder_path.as_deref()).is_none()
    {
        return Err("Only a persistable folder can offer Allow this folder.".to_owned());
    }
    Ok(StoredBotIssue {
        issue,
        entry_appended: None,
        delivered: None,
        status_appended: None,
        quiet: if input.quiet { Some(true) } else { None },
        reminded: None,
    })
}

fn status_entry(issue: &BotIssue) -> Value {
    let res = issue.resolution.unwrap_or(BotIssueResolution::Dismissed);
    let res_str = match res {
        BotIssueResolution::Fixed => "fixed",
        BotIssueResolution::Dismissed => "dismissed",
        BotIssueResolution::Superseded => "superseded",
    };
    let effect_id = format!("bot-issue-status:{}", json!([issue.id, res_str, issue.resolved_at]));
    let mut map = serde_json::Map::new();
    map.insert("effectId".into(), json!(effect_id));
    map.insert("issueId".into(), json!(issue.id));
    map.insert("resolution".into(), json!(res_str));
    if let Some(at) = issue.resolved_at {
        map.insert("resolvedAt".into(), json!(at));
    }
    Value::Object(map)
}

fn is_heads_up(stored: &StoredBotIssue) -> bool {
    if stored.quiet == Some(true) || stored.issue.kind == BotIssueKind::RunStalled {
        return true;
    }
    stored.issue.kind == BotIssueKind::PreflightFailed
        && stored.issue.routine_id.is_none()
        && stored.issue.dedupe_key.starts_with("execution:")
}

fn remindable(stored: &StoredBotIssue, due: i64) -> bool {
    is_open(&stored.issue)
        && !is_heads_up(stored)
        && stored.reminded != Some(true)
        && stored.delivered == Some(true)
        && stored.issue.created_at <= due
}

struct InFlightRaise {
    identity: String,
    result: Mutex<Option<Result<BotIssue, String>>>,
    cvar: Condvar,
}

impl InFlightRaise {
    fn new(identity: String) -> Arc<Self> {
        Arc::new(Self { identity, result: Mutex::new(None), cvar: Condvar::new() })
    }

    fn complete(&self, res: Result<BotIssue, String>) {
        let mut g = self.result.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(res);
        self.cvar.notify_all();
    }

    fn wait(&self) -> Result<BotIssue, String> {
        let mut g = self.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(ref res) = *g {
                return res.clone();
            }
            g = self.cvar.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Bot issue service (`createBotIssueService`).
#[derive(Clone)]
pub struct BotIssueService {
    inner: Arc<ServiceInner>,
}

struct ServiceInner {
    deps: BotIssueServiceDeps,
    listeners: Mutex<(u64, Vec<(u64, ChangeListener)>)>,
    raising: Mutex<HashMap<String, Arc<InFlightRaise>>>,
    allowing_folders: Mutex<HashSet<String>>,
    repair_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    bg_repairing: Mutex<HashSet<String>>,
}

impl ServiceInner {
    fn notify(&self, bot_id: &str) {
        let ids: Vec<u64> = {
            let g = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            g.1.iter().map(|(id, _)| *id).collect()
        };
        for id in ids {
            // Called with no lock held: a listener may subscribe, or end its own subscription.
            let listener = {
                let g = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
                g.1.iter().find(|(lid, _)| *lid == id).map(|(_, listener)| Arc::clone(listener))
            };
            if let Some(listener) = listener {
                listener(bot_id);
            }
        }
    }

    fn repair_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.repair_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn remember(
        &self,
        bot_id: &str,
        issue_id: &str,
        entry_appended: Option<bool>,
        delivered: Option<bool>,
        status_appended: Option<bool>,
        reminded: Option<bool>,
    ) -> Result<(), String> {
        self.deps.store.change(bot_id, |issues| {
            let next: Vec<StoredBotIssue> = issues
                .iter()
                .map(|row| {
                    if row.issue.id == issue_id {
                        let mut r = row.clone();
                        if let Some(v) = entry_appended {
                            r.entry_appended = Some(v);
                        }
                        if let Some(v) = delivered {
                            r.delivered = Some(v);
                        }
                        if let Some(v) = status_appended {
                            r.status_appended = Some(v);
                        }
                        if let Some(v) = reminded {
                            r.reminded = Some(v);
                        }
                        r
                    } else {
                        row.clone()
                    }
                })
                .collect();
            Ok((next, ()))
        })
    }

    fn repair_statuses(&self, bot_id: &str, issue_id: Option<&str>) -> Result<(), String> {
        let lock = self.repair_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let rows = self.deps.store.read(bot_id)?;
        for row in rows {
            if is_open(&row.issue)
                || row.status_appended != Some(false)
                || issue_id.is_some_and(|id| row.issue.id != id)
            {
                continue;
            }
            (self.deps.append_entry)(bot_id, BOT_ISSUE_STATUS_ENTRY_KIND, status_entry(&row.issue))?;
            self.remember(bot_id, &row.issue.id, None, None, Some(true), None)?;
            self.notify(bot_id);
        }
        Ok(())
    }

    fn repair_statuses_in_background(self: &Arc<Self>, bot_id: &str) {
        if !self
            .deps
            .store
            .read(bot_id)
            .is_ok_and(|rows| rows.iter().any(|r| !is_open(&r.issue) && r.status_appended == Some(false)))
        {
            return;
        }
        {
            let mut bg = self.bg_repairing.lock().unwrap_or_else(|e| e.into_inner());
            if !bg.insert(bot_id.to_owned()) {
                return;
            }
        }
        let me = self.clone();
        let bid = bot_id.to_owned();
        std::thread::spawn(move || {
            let res = me.repair_statuses(&bid, None);
            me.bg_repairing.lock().unwrap_or_else(|e| e.into_inner()).remove(&bid);
            if let Err(err) = res
                && let Some(ref on_error) = me.deps.on_error
            {
                on_error(err);
            }
        });
    }

    fn settle(
        &self,
        bot_id: &str,
        dedupe_key: &str,
        resolution: BotIssueResolution,
        issue_id: Option<&str>,
    ) -> Result<bool, String> {
        let settled = self.deps.store.change(bot_id, |issues| {
            let idx = issues.iter().position(|row| {
                is_open(&row.issue)
                    && row.issue.dedupe_key == dedupe_key
                    && issue_id.is_none_or(|id| row.issue.id == id)
            });
            let Some(i) = idx else {
                return Ok((issues.to_vec(), None));
            };
            let mut next = issues.to_vec();
            next[i].issue.resolved_at = Some((self.deps.now)());
            next[i].issue.resolution = Some(resolution);
            next[i].status_appended = Some(false);
            let out = next[i].clone();
            Ok((next, Some(out)))
        })?;
        let Some(row) = settled else { return Ok(false) };
        if row.issue.kind == BotIssueKind::AccessNeeded {
            self.notify(bot_id);
        }
        self.repair_statuses(bot_id, Some(&row.issue.id))?;
        Ok(true)
    }

    fn claim(
        &self,
        bot_id: &str,
        issue_id: &str,
        action: &BotIssueAction,
        resolution: BotIssueResolution,
    ) -> Result<Result<StoredBotIssue, BotIssueActResult>, String> {
        self.deps.store.change(bot_id, |issues| {
            let idx = issues.iter().position(|r| r.issue.id == issue_id);
            let Some(i) = idx else {
                return Ok((issues.to_vec(), Err(BotIssueActResult::NotOpen)));
            };
            let row = &issues[i];
            if !is_open(&row.issue) {
                return Ok((issues.to_vec(), Err(BotIssueActResult::NotOpen)));
            }
            if !row.issue.actions.iter().any(|o| same_action(o, action)) {
                return Ok((issues.to_vec(), Err(BotIssueActResult::Invalid)));
            }
            if matches!(action, BotIssueAction::AllowFolder) {
                let valid = row.issue.access.as_ref().is_some_and(|a| {
                    a.folder_path.is_some()
                        && self.deps.actions.allow_folder.is_some()
                        && a.authorization.target == "folder"
                        && a.authorization.choices.iter().any(|c| c == "always")
                });
                if !valid {
                    return Ok((issues.to_vec(), Err(BotIssueActResult::Invalid)));
                }
            }
            let mut next = issues.to_vec();
            next[i].issue.resolved_at = Some((self.deps.now)());
            next[i].issue.resolution = Some(resolution);
            if matches!(action, BotIssueAction::DismissAccess) {
                next[i].status_appended = Some(false);
            }
            let out = next[i].clone();
            Ok((next, Ok(out)))
        })
    }

    fn release(&self, bot_id: &str, claimed: &StoredBotIssue) -> Result<(), String> {
        self.deps.store.change(bot_id, |issues| {
            let next: Vec<StoredBotIssue> = issues
                .iter()
                .map(|row| {
                    if row.issue.id == claimed.issue.id
                        && row.issue.resolved_at == claimed.issue.resolved_at
                        && row.issue.resolution == claimed.issue.resolution
                    {
                        let mut reopened = row.clone();
                        reopened.issue.resolved_at = None;
                        reopened.issue.resolution = None;
                        reopened
                    } else {
                        row.clone()
                    }
                })
                .collect();
            Ok((next, ()))
        })
    }

    fn resettle(
        &self,
        bot_id: &str,
        claimed: &StoredBotIssue,
        resolution: BotIssueResolution,
    ) -> Result<StoredBotIssue, String> {
        self.deps.store.change(bot_id, |issues| {
            let idx = issues
                .iter()
                .position(|r| r.issue.id == claimed.issue.id && r.issue.resolved_at == claimed.issue.resolved_at);
            let Some(i) = idx else {
                return Ok((issues.to_vec(), claimed.clone()));
            };
            let mut next = issues.to_vec();
            next[i].issue.resolution = Some(resolution);
            let out = next[i].clone();
            Ok((next, out))
        })
    }

    fn deliver_raise(self: &Arc<Self>, input: &BotIssueRaise) -> Result<BotIssue, String> {
        let input_ident = access_identity(input.access.as_ref());
        let (issue, _superseded) = self.deps.store.change(&input.bot_id, |issues| {
            let existing = issues.iter().find(|r| is_open(&r.issue) && r.issue.dedupe_key == input.dedupe_key);
            if let Some(ex) = existing
                && (input.kind != BotIssueKind::AccessNeeded
                    || access_identity(ex.issue.access.as_ref()) == input_ident)
            {
                return Ok((issues.to_vec(), (ex.clone(), None)));
            }
            let at = (self.deps.now)();
            let new_issue = build_issue(input, random_uuid_v4(), at)?;
            let oldest_id: Option<String> = if let Some(ex) = existing {
                Some(ex.issue.id.clone())
            } else {
                let mut open: Vec<&StoredBotIssue> = issues.iter().filter(|r| is_open(&r.issue)).collect();
                if open.len() < BOT_ISSUE_LIMIT_OPEN_PER_BOT {
                    None
                } else {
                    open.sort_by(|a, b| {
                        a.issue.created_at.cmp(&b.issue.created_at).then_with(|| a.issue.id.cmp(&b.issue.id))
                    });
                    Some(open[0].issue.id.clone())
                }
            };
            let mut next = Vec::with_capacity(issues.len() + 1);
            next.push(new_issue.clone());
            let mut sup = None;
            for row in issues {
                if oldest_id.as_deref() == Some(row.issue.id.as_str()) {
                    let mut s = row.clone();
                    s.issue.resolved_at = Some(at);
                    s.issue.resolution = Some(BotIssueResolution::Superseded);
                    s.status_appended = Some(false);
                    sup = Some(s.clone());
                    next.push(s);
                } else {
                    next.push(row.clone());
                }
            }
            Ok((next, (new_issue, sup)))
        })?;

        if issue.entry_appended != Some(true) {
            let pub_val = serde_json::to_value(published(&issue)).map_err(|e| e.to_string())?;
            (self.deps.append_entry)(&input.bot_id, BOT_ISSUE_ENTRY_KIND, pub_val)?;
            self.remember(&input.bot_id, &issue.issue.id, Some(true), None, None, None)?;
            self.notify(&input.bot_id);
        }
        if issue.delivered != Some(true) {
            self.deps.funnel.deliver(BotIssueDeliveryInput {
                bot_id: input.bot_id.clone(),
                class: "issue".to_owned(),
                required_capability: if issue.issue.kind == BotIssueKind::AccessNeeded {
                    Some("bot:access-requests".to_owned())
                } else {
                    None
                },
                dedupe_key: format!("issue:{}", issue.issue.id),
                title: issue.issue.title.clone(),
                body: issue.issue.body.clone(),
                status: "info".to_owned(),
                quiet: if issue.quiet == Some(true) { Some(true) } else { None },
            })?;
            self.remember(&input.bot_id, &issue.issue.id, None, Some(true), None, None)?;
        }
        self.repair_statuses_in_background(&input.bot_id);
        Ok(published(&issue))
    }
}

impl BotIssueService {
    /// Create a new Bot issue service.
    pub fn new(deps: BotIssueServiceDeps) -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                deps,
                listeners: Mutex::new((0, Vec::new())),
                raising: Mutex::new(HashMap::new()),
                allowing_folders: Mutex::new(HashSet::new()),
                repair_locks: Mutex::new(HashMap::new()),
                bg_repairing: Mutex::new(HashSet::new()),
            }),
        }
    }

    /// Raise an issue, deduping by `(bot_id, dedupe_key)`.
    pub fn raise(&self, input: &BotIssueRaise) -> Result<BotIssue, String> {
        let key = format!("{}\u{0000}{}", input.bot_id, input.dedupe_key);
        let identity = if input.kind == BotIssueKind::AccessNeeded {
            access_identity(input.access.as_ref())
        } else {
            "ordinary".to_owned()
        };

        let (wait_same, wait_prev, mine) = {
            let mut map = self.inner.raising.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&key).cloned() {
                if existing.identity == identity {
                    (Some(existing), None, None)
                } else {
                    let flight = InFlightRaise::new(identity);
                    map.insert(key.clone(), flight.clone());
                    (None, Some(existing), Some(flight))
                }
            } else {
                let flight = InFlightRaise::new(identity);
                map.insert(key.clone(), flight.clone());
                (None, None, Some(flight))
            }
        };

        if let Some(same) = wait_same {
            return same.wait();
        }
        if let Some(prev) = wait_prev {
            let _ = (prev.wait()).ok();
        }
        let Some(mine) = mine else {
            return Err("Missing raise flight.".into());
        };
        let res = self.inner.deliver_raise(input);
        mine.complete(res.clone());
        {
            let mut map = self.inner.raising.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&key).is_some_and(|v| Arc::ptr_eq(v, &mine)) {
                map.remove(&key);
            }
        }
        res
    }

    /// Settle the open issue under `(bot_id, dedupe_key)`.
    pub fn resolve(&self, bot_id: &str, dedupe_key: &str, resolution: BotIssueResolution) -> Result<bool, String> {
        let key = format!("{bot_id}\u{0000}{dedupe_key}");
        self.inner.raising.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        self.inner.settle(bot_id, dedupe_key, resolution, None)
    }

    /// Answer an open issue card with one of its offered actions.
    pub fn act(
        &self,
        bot_id: &str,
        issue_id: &str,
        action: &BotIssueAction,
    ) -> Result<BotIssueActResult, BotIssueAllowFolderError> {
        if matches!(action, BotIssueAction::AllowFolder | BotIssueAction::DismissAccess) {
            let key = json!([bot_id, issue_id]).to_string();
            {
                let mut set = self.inner.allowing_folders.lock().unwrap_or_else(|e| e.into_inner());
                if !set.insert(key.clone()) {
                    return Ok(BotIssueActResult::NotOpen);
                }
            }
            struct Guard<'a>(&'a Mutex<HashSet<String>>, String);
            impl Drop for Guard<'_> {
                fn drop(&mut self) {
                    self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
                }
            }
            let _guard = Guard(&self.inner.allowing_folders, key);

            self.inner.repair_statuses_in_background(bot_id);
            let rows = self.inner.deps.store.read(bot_id).map_err(BotIssueAllowFolderError::Other)?;
            let Some(row) = rows.into_iter().find(|r| r.issue.id == issue_id) else {
                return Ok(BotIssueActResult::NotOpen);
            };
            if !is_open(&row.issue) {
                return Ok(BotIssueActResult::NotOpen);
            }
            if matches!(action, BotIssueAction::DismissAccess) {
                if row.issue.kind != BotIssueKind::AccessNeeded {
                    return Ok(BotIssueActResult::Invalid);
                }
                let claimed = match self
                    .inner
                    .claim(bot_id, issue_id, action, BotIssueResolution::Dismissed)
                    .map_err(BotIssueAllowFolderError::Other)?
                {
                    Ok(c) => c,
                    Err(status) => return Ok(status),
                };
                self.inner.notify(bot_id);
                self.inner.repair_statuses(bot_id, Some(&claimed.issue.id)).map_err(BotIssueAllowFolderError::Other)?;
                return Ok(BotIssueActResult::Done);
            }

            let Some(ref access) = row.issue.access else {
                return Ok(BotIssueActResult::Invalid);
            };
            let Some(ref folder_path) = access.folder_path else {
                return Ok(BotIssueActResult::Invalid);
            };
            let Some(ref allow_fn) = self.inner.deps.actions.allow_folder else {
                return Ok(BotIssueActResult::Invalid);
            };
            if !row.issue.actions.iter().any(|o| same_action(o, action))
                || access.authorization.target != "folder"
                || !access.authorization.choices.iter().any(|c| c == "always")
            {
                return Ok(BotIssueActResult::Invalid);
            }
            let req = BotIssueAllowFolderRequest {
                folder_path: folder_path.clone(),
                root_id: access.root_id.clone(),
                authorization: access.authorization.clone(),
            };
            match allow_fn(bot_id, req, &row.issue.id) {
                Ok(_) => {}
                Err(BotIssueAllowFolderError::ReplayStale(_)) => {
                    let _ = (self.inner.settle(
                        bot_id,
                        &row.issue.dedupe_key,
                        BotIssueResolution::Superseded,
                        Some(&row.issue.id),
                    ))
                    .ok();
                    return Ok(BotIssueActResult::NotOpen);
                }
                Err(err @ BotIssueAllowFolderError::Stale(_)) => {
                    let _ = (self.inner.settle(
                        bot_id,
                        &row.issue.dedupe_key,
                        BotIssueResolution::Superseded,
                        Some(&row.issue.id),
                    ))
                    .ok();
                    return Err(err);
                }
                Err(err) => return Err(err),
            }
            let fixed = self
                .inner
                .deps
                .store
                .change(bot_id, |issues| {
                    let Some(idx) = issues.iter().position(|r| r.issue.id == issue_id) else {
                        return Ok((issues.to_vec(), None));
                    };
                    if !is_open(&issues[idx].issue) {
                        return Ok((issues.to_vec(), None));
                    }
                    let mut next = issues.to_vec();
                    next[idx].issue.resolved_at = Some((self.inner.deps.now)());
                    next[idx].issue.resolution = Some(BotIssueResolution::Fixed);
                    next[idx].status_appended = Some(false);
                    let out = next[idx].clone();
                    Ok((next, Some(out)))
                })
                .map_err(BotIssueAllowFolderError::Other)?;
            self.inner.notify(bot_id);
            if let Some(f) = fixed {
                self.inner.repair_statuses(bot_id, Some(&f.issue.id)).map_err(BotIssueAllowFolderError::Other)?;
            }
            return Ok(BotIssueActResult::Done);
        }

        if matches!(action, BotIssueAction::OpenSettings { .. } | BotIssueAction::OpenChat) {
            let rows = self.inner.deps.store.read(bot_id).map_err(BotIssueAllowFolderError::Other)?;
            let Some(row) = rows.into_iter().find(|r| r.issue.id == issue_id) else {
                return Ok(BotIssueActResult::NotOpen);
            };
            if !is_open(&row.issue) {
                return Ok(BotIssueActResult::NotOpen);
            }
            if !row.issue.actions.iter().any(|o| same_action(o, action)) {
                return Ok(BotIssueActResult::Invalid);
            }
            if let BotIssueAction::OpenSettings { section } = action {
                (self.inner.deps.actions.open_settings)(bot_id, section);
            }
            return Ok(BotIssueActResult::Done);
        }

        let initial_res = if matches!(action, BotIssueAction::KeepWaiting) {
            BotIssueResolution::Dismissed
        } else {
            BotIssueResolution::Fixed
        };
        let claimed =
            match self.inner.claim(bot_id, issue_id, action, initial_res).map_err(BotIssueAllowFolderError::Other)? {
                Ok(c) => c,
                Err(status) => return Ok(status),
            };

        let mut resolution = claimed.issue.resolution.unwrap_or(BotIssueResolution::Fixed);
        let action_res: Result<(), String> = match action {
            BotIssueAction::ResumeRoutine { routine_id } => {
                match (self.inner.deps.actions.resume_routine)(bot_id, routine_id) {
                    Ok(BotIssueResumeResult::Missing) => {
                        resolution = BotIssueResolution::Dismissed;
                        Ok(())
                    }
                    Ok(BotIssueResumeResult::Resumed) => Ok(()),
                    Err(e) => Err(e),
                }
            }
            BotIssueAction::StopRun => (self.inner.deps.actions.stop_run)(bot_id),
            BotIssueAction::KeepWaiting => {
                (self.inner.deps.actions.snooze_stall)(bot_id);
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(err) = action_res {
            let _ = (self.inner.release(bot_id, &claimed)).ok();
            return Err(BotIssueAllowFolderError::Other(err));
        }

        let settled = if Some(resolution) == claimed.issue.resolution {
            claimed
        } else {
            self.inner.resettle(bot_id, &claimed, resolution).map_err(BotIssueAllowFolderError::Other)?
        };
        self.inner
            .remember(bot_id, &settled.issue.id, None, None, Some(false), None)
            .map_err(BotIssueAllowFolderError::Other)?;
        self.inner.repair_statuses(&settled.issue.bot_id, None).map_err(BotIssueAllowFolderError::Other)?;
        self.inner.notify(bot_id);
        Ok(BotIssueActResult::Done)
    }

    /// List issues for `bot_id` (optionally open only), triggering background status repair.
    pub fn list(&self, bot_id: &str, open_only: bool) -> Result<Vec<BotIssue>, String> {
        self.inner.repair_statuses_in_background(bot_id);
        let rows = self.inner.deps.store.read(bot_id)?;
        Ok(rows.into_iter().filter(|r| !open_only || is_open(&r.issue)).map(|r| published(&r)).collect())
    }

    /// Send the one 4-hour reminder for each eligible open ask.
    pub fn remind(&self, bot_id: &str) -> Result<usize, String> {
        let due = (self.inner.deps.now)() - BOT_ISSUE_REMIND_AFTER_MS;
        let mut sent = 0usize;
        for candidate in self.inner.deps.store.read(bot_id)? {
            if !remindable(&candidate, due) {
                continue;
            }
            let confirmed = self.inner.deps.store.change(bot_id, |issues| {
                let found = issues.iter().find(|r| r.issue.id == candidate.issue.id && remindable(r, due)).cloned();
                Ok((issues.to_vec(), found))
            })?;
            let Some(row) = confirmed else { continue };
            self.inner.deps.funnel.deliver(BotIssueDeliveryInput {
                bot_id: bot_id.to_owned(),
                class: "issue".to_owned(),
                required_capability: if row.issue.kind == BotIssueKind::AccessNeeded {
                    Some("bot:access-requests".to_owned())
                } else {
                    None
                },
                dedupe_key: format!("issue-reminder:{}", row.issue.id),
                title: bot_issue_reminder_title(&row.issue.title),
                body: row.issue.body.clone(),
                status: "info".to_owned(),
                quiet: None,
            })?;
            self.inner.remember(bot_id, &row.issue.id, None, None, None, Some(true))?;
            sent += 1;
        }
        Ok(sent)
    }

    /// Subscribe to issue changes; returns an unsubscribe closure.
    pub fn on_change<F>(&self, listener: F) -> impl FnOnce() + Send + 'static
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let mut g = self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner());
        let id = g.0;
        g.0 += 1;
        g.1.push((id, Arc::new(listener)));
        let inner = self.inner.clone();
        move || {
            inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).1.retain(|(lid, _)| *lid != id);
        }
    }

    /// Remove all stored issues for `bot_id`.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.inner.deps.store.forget_bot(bot_id)
    }
}

/// Settle open issues that asked about a deleted routine (`resolveDeletedRoutineIssues`).
pub fn resolve_deleted_routine_issues(
    service: &BotIssueService,
    bot_id: &str,
    routine_id: &str,
) -> Result<usize, String> {
    let open = service.list(bot_id, true)?;
    let mut settled = 0usize;
    for issue in open {
        if issue.routine_id.as_deref() != Some(routine_id) {
            continue;
        }
        if service.resolve(bot_id, &issue.dedupe_key, BotIssueResolution::Dismissed)? {
            settled += 1;
        }
    }
    Ok(settled)
}
