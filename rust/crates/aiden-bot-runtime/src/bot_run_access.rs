//! Per-run grants from access cards and plans (`main/services/bot-runtime/bot-run-access.ts`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation, PinnedWorkspaceRootIdentity};
use aiden_bots::ingress::bot_run_unattended;

use crate::contracts::{
    BOT_RUN_ACCESS_LOCATION_ID, BOT_RUN_ACCESS_LOCATION_LABEL, BOT_RUN_SAVED_LOCATION_ID, BOT_RUN_SAVED_LOCATION_LABEL,
    BotAccessTarget,
};
use crate::error::{BotError, BotResult, BotSignal};

/// `BotRunAccessGrant.identity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccessIdentity {
    /// Device number as decimal string.
    pub device: String,
    /// Inode number as decimal string.
    pub inode: String,
}

/// `BotRunAccessGrant.owner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccessOwner {
    /// `"access"` or `"plan"`.
    pub kind: String,
    /// Owner id.
    pub id: String,
}

/// `BotRunAccessGrant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRunAccessGrant {
    /// Host input ids the grant belongs to.
    pub request_ids: Vec<String>,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Dedup key.
    pub key: String,
    /// Root path.
    pub root: String,
    /// Label.
    pub label: String,
    /// Pinned identity.
    pub identity: Option<RunAccessIdentity>,
    /// Policy revision.
    pub policy_revision: String,
    /// Access mode.
    pub access: BotFileToolAccess,
    /// Owner.
    pub owner: RunAccessOwner,
    /// Expiry.
    pub expires_at: i64,
    /// Grant time.
    pub granted_at: i64,
}

/// `BotRunAccessOwner` (live owner passed to `recordPublication`).
#[derive(Clone)]
pub struct BotRunAccessOwner {
    /// Signal.
    pub signal: BotSignal,
    /// Deadline.
    pub deadline: i64,
}

/// `BotRunAccessCurrentCall`.
#[derive(Clone)]
pub struct BotRunAccessCurrentCall {
    /// Signal.
    pub signal: BotSignal,
    /// Live validation.
    pub validate: crate::bot_approvals::AssertCurrent,
}

#[derive(Clone)]
struct PublicationRecord {
    grant: BotRunAccessGrant,
    owner: BotRunAccessOwner,
}

#[derive(Default)]
struct State {
    grants: HashMap<String, Vec<BotRunAccessGrant>>,
    publications: HashMap<String, PublicationRecord>,
    declines: HashMap<String, Vec<DeclineRecord>>,
}

#[derive(Clone)]
struct DeclineRecord {
    request_ids: Vec<String>,
    key: String,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn joined(left: &[String], right: &[Option<String>]) -> bool {
    left.iter().any(|id| right.iter().any(|candidate| candidate.as_deref() == Some(id.as_str())))
}

fn decimal_identity(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some('0') => chars.next().is_none(),
        Some(c) if c.is_ascii_digit() && c != '0' => chars.all(|c| c.is_ascii_digit()),
        _ => false,
    }
}

fn checked_grant(grant: &BotRunAccessGrant) -> BotResult<BotRunAccessGrant> {
    if grant.request_ids.is_empty() || grant.granted_at < 0 || grant.expires_at < 0 {
        return Err(BotError::new("A run grant needs an owner and a bounded lifetime."));
    }
    if grant.request_ids.iter().any(|id| id.trim().is_empty())
        || grant.owner.id.is_empty()
        || !matches!(grant.owner.kind.as_str(), "access" | "plan")
        || grant.policy_revision.is_empty()
        || !Path::new(&grant.root).is_absolute()
    {
        return Err(BotError::new("A run grant needs its exact target, pinned identity, policy and owner."));
    }
    match grant.target {
        BotAccessTarget::WholeMac => {
            if grant.root != "/" || grant.key != "whole_mac" {
                return Err(BotError::new("A run grant needs its exact target, pinned identity, policy and owner."));
            }
        }
        BotAccessTarget::Folder => {
            let Some(identity) = &grant.identity else {
                return Err(BotError::new("A run grant needs its exact target, pinned identity, policy and owner."));
            };
            if grant.root == "/"
                || grant.key != grant.root
                || !decimal_identity(&identity.device)
                || !decimal_identity(&identity.inode)
            {
                return Err(BotError::new("A run grant needs its exact target, pinned identity, policy and owner."));
            }
        }
    }
    let mut copy = grant.clone();
    copy.expires_at = copy.expires_at.min(copy.granted_at + crate::contracts::BOT_RUN_ACCESS_MAX_AGE_MS);
    Ok(copy)
}

/// `createBotRunAccess({ now })`.
#[derive(Clone)]
pub struct BotRunAccess {
    now: std::sync::Arc<dyn Fn() -> i64 + Send + Sync>,
    state: std::sync::Arc<Mutex<State>>,
}

impl BotRunAccess {
    /// Build a run access store.
    pub fn new(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self { now: std::sync::Arc::new(now), state: std::sync::Arc::new(Mutex::new(State::default())) }
    }

    /// Install a grant, replacing grants that share a request id.
    pub fn grant(&self, bot_id: &str, grant: BotRunAccessGrant) -> BotResult<()> {
        let copy = checked_grant(&grant)?;
        let request_ids = copy.request_ids.clone();
        let mut state = lock(&self.state);
        let existing = state.grants.remove(bot_id).unwrap_or_default();
        let mut kept: Vec<BotRunAccessGrant> =
            existing.into_iter().filter(|old| !old.request_ids.iter().any(|id| request_ids.contains(id))).collect();
        kept.push(copy);
        state.grants.insert(bot_id.to_owned(), kept);
        Ok(())
    }

    /// Host-only: record the exact validated Always publication.
    pub fn record_publication(
        &self,
        bot_id: &str,
        grant: BotRunAccessGrant,
        owner: BotRunAccessOwner,
    ) -> BotResult<()> {
        let mut copy = checked_grant(&grant)?;
        if copy.target != BotAccessTarget::Folder
            || copy.owner.kind != "access"
            || copy.access != BotFileToolAccess::Write
            || owner.signal.aborted()
            || owner.deadline < 0
        {
            return Err(BotError::new("A saved task location needs a live validated folder publication."));
        }
        copy.expires_at = copy.expires_at.min(owner.deadline);
        let mut state = lock(&self.state);
        state.publications.insert(bot_id.to_owned(), PublicationRecord { grant: copy, owner });
        Ok(())
    }

    /// The saved publication for a call, validated live.
    pub async fn saved_location(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        policy_revision: &str,
        current: BotRunAccessCurrentCall,
    ) -> BotResult<Option<BotFileToolLocation>> {
        let record = lock(&self.state).publications.get(bot_id).cloned();
        let Some(record) = record else { return Ok(None) };
        // Read on every check: validation below can outlast the grant.
        let valid = || {
            let now = (self.now)();
            record.grant.policy_revision == policy_revision
                && !record.owner.signal.aborted()
                && !current.signal.aborted()
                && now >= record.grant.granted_at
                && now < record.grant.expires_at.min(record.owner.deadline)
        };
        if !valid() {
            lock(&self.state).publications.remove(bot_id);
            return Ok(None);
        }
        if !joined(&record.grant.request_ids, request_ids) {
            return Ok(None);
        }
        if let Err(error) = (current.validate)().await {
            if error.is_stale() || !valid() {
                let mut state = lock(&self.state);
                if state.publications.get(bot_id).is_some_and(|existing| {
                    existing.grant == record.grant
                        && existing.owner.deadline == record.owner.deadline
                        && existing.grant.granted_at == record.grant.granted_at
                }) {
                    state.publications.remove(bot_id);
                }
                return Ok(None);
            }
            return Err(error);
        }
        let still_same = lock(&self.state).publications.get(bot_id).is_some_and(|existing| {
            existing.grant == record.grant
                && existing.owner.deadline == record.owner.deadline
                && existing.grant.granted_at == record.grant.granted_at
        });
        if !still_same {
            return Ok(None);
        }
        if !valid() {
            lock(&self.state).publications.remove(bot_id);
            return Ok(None);
        }
        let identity = record
            .grant
            .identity
            .clone()
            .ok_or_else(|| BotError::new("A saved task location needs a live validated folder publication."))?;
        Ok(Some(BotFileToolLocation {
            id: BOT_RUN_SAVED_LOCATION_ID.to_owned(),
            label: BOT_RUN_SAVED_LOCATION_LABEL.to_owned(),
            root: std::path::PathBuf::from(&record.grant.root),
            expected_identity: Some(PinnedWorkspaceRootIdentity { device: identity.device, inode: identity.inode }),
            access: Some(record.grant.access),
        }))
    }

    /// The usable location for a run's request ids.
    pub fn location(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        policy_revision: &str,
    ) -> Option<BotFileToolLocation> {
        let now = (self.now)();
        let mut state = lock(&self.state);
        let grants = state.grants.remove(bot_id).unwrap_or_default();
        let valid: Vec<BotRunAccessGrant> = grants
            .into_iter()
            .filter(|grant| {
                grant.policy_revision == policy_revision
                    && now >= grant.granted_at
                    && now < grant.expires_at
                    && now - grant.granted_at < crate::contracts::BOT_RUN_ACCESS_MAX_AGE_MS
            })
            .collect();
        let unattended = bot_run_unattended(request_ids);
        let found = valid
            .iter()
            .find(|grant| joined(&grant.request_ids, request_ids) && (grant.owner.kind == "plan" || !unattended))
            .map(|grant| BotFileToolLocation {
                id: BOT_RUN_ACCESS_LOCATION_ID.to_owned(),
                label: BOT_RUN_ACCESS_LOCATION_LABEL.to_owned(),
                root: std::path::PathBuf::from(&grant.root),
                expected_identity: grant.identity.as_ref().map(|identity| PinnedWorkspaceRootIdentity {
                    device: identity.device.clone(),
                    inode: identity.inode.clone(),
                }),
                access: Some(grant.access),
            });
        if !valid.is_empty() {
            state.grants.insert(bot_id.to_owned(), valid);
        }
        found
    }

    /// Record a decline for a key on those inputs.
    pub fn decline(&self, bot_id: &str, request_ids: &[String], key: &str) {
        let mut state = lock(&self.state);
        let records = state.declines.entry(bot_id.to_owned()).or_default();
        let as_options: Vec<Option<String>> = request_ids.iter().map(|id| Some(id.clone())).collect();
        if !records.iter().any(|entry| entry.key == key && joined(&entry.request_ids, &as_options)) {
            records.push(DeclineRecord { request_ids: request_ids.to_vec(), key: key.to_owned() });
        }
    }

    /// Whether a key was declined for those inputs.
    pub fn declined(&self, bot_id: &str, request_ids: &[Option<String>], key: &str) -> bool {
        let state = lock(&self.state);
        state.declines.get(bot_id).is_some_and(|records| {
            records.iter().any(|entry| entry.key == key && joined(&entry.request_ids, request_ids))
        })
    }

    /// Revoke grants owned by an owner.
    pub fn revoke_owner(&self, bot_id: &str, owner: RunAccessOwner) {
        let mut state = lock(&self.state);
        if state.publications.get(bot_id).is_some_and(|publication| publication.grant.owner == owner) {
            state.publications.remove(bot_id);
        }
        if let Some(grants) = state.grants.get_mut(bot_id) {
            grants.retain(|grant| grant.owner != owner);
        }
    }

    /// Forget a Bot's grants, publication and declines.
    pub fn clear_bot(&self, bot_id: &str) {
        let mut state = lock(&self.state);
        state.grants.remove(bot_id);
        state.publications.remove(bot_id);
        state.declines.remove(bot_id);
    }

    /// A Bot's run is over: forget what it was given, but not what belongs to the inputs of `going_on`,
    /// which run beside it.
    pub fn end_run(&self, bot_id: &str, going_on: &[String]) {
        self.keep(bot_id, |ids| ids.iter().any(|id| going_on.contains(id)));
    }

    /// Forget what was given to the run of these inputs.
    pub fn clear_inputs(&self, bot_id: &str, request_ids: &[String]) {
        self.keep(bot_id, |ids| !ids.iter().any(|id| request_ids.contains(id)));
    }

    fn keep(&self, bot_id: &str, keep: impl Fn(&[String]) -> bool) {
        let mut state = lock(&self.state);
        if let Some(grants) = state.grants.get_mut(bot_id) {
            grants.retain(|grant| keep(&grant.request_ids));
        }
        if state.publications.get(bot_id).is_some_and(|publication| !keep(&publication.grant.request_ids)) {
            state.publications.remove(bot_id);
        }
        if let Some(declines) = state.declines.get_mut(bot_id) {
            declines.retain(|decline| keep(&decline.request_ids));
        }
    }

    /// Clear every Bot's grants, publications and declines.
    pub fn clear_all(&self) {
        let mut state = lock(&self.state);
        state.grants.clear();
        state.publications.clear();
        state.declines.clear();
    }
}

/// Whether a Bot session state ends the run its grants belong to (`botRunEnded`): every state but
/// `running`, `interrupted`, and `paused` with an interrupted submission.
pub fn bot_run_ended(kind: &str, has_interrupted_submission: bool) -> bool {
    !matches!(kind, "running" | "interrupted") && !(kind == "paused" && has_interrupted_submission)
}

/// Helper to build a run access grant with common fields.
pub fn run_access_grant(
    request_ids: Vec<String>,
    target: BotAccessTarget,
    key: impl Into<String>,
    root: impl Into<String>,
    label: impl Into<String>,
    identity: Option<RunAccessIdentity>,
    policy_revision: impl Into<String>,
    access: BotFileToolAccess,
    owner_kind: impl Into<String>,
    owner_id: impl Into<String>,
    granted_at: i64,
    expires_at: i64,
) -> BotRunAccessGrant {
    BotRunAccessGrant {
        request_ids,
        target,
        key: key.into(),
        root: root.into(),
        label: label.into(),
        identity,
        policy_revision: policy_revision.into(),
        access,
        owner: RunAccessOwner { kind: owner_kind.into(), id: owner_id.into() },
        expires_at,
        granted_at,
    }
}
