//! Create the managed worktree a draft asked for, at most once per draft
//! (`main/services/first-message-worktree.ts`).
//!
//! The draft id is the idempotency key. A key's attempts run one at a time, so a double send or a
//! retry waits for the earlier attempt and then reuses its worktree. Before Git creates anything,
//! the attempt is recorded as `pending` with the identity its worktree will carry: the workspace id
//! it will be saved under and the ownership token written into its Git registration. Once the
//! workspace is saved the record becomes `ready`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::application_service::WorktreeFromBaseAttempt;

/// Where a first-message worktree's base came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirstMessageWorktreeBaseSource {
    /// From origin was not requested.
    Local,
    /// The base branch was fetched from `remote`; the worktree starts at `<remote>/<branch>`.
    Fetched,
    /// From origin was requested but the base has no upstream remote.
    NoUpstream,
}

impl FirstMessageWorktreeBaseSource {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Fetched => "fetched",
            Self::NoUpstream => "no-upstream",
        }
    }
}

/// One durable attempt record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstMessageWorktreeRecord {
    /// The draft id.
    pub key: String,
    /// The draft's workspace.
    pub source_workspace_id: String,
    /// `pending` (Git may be creating it), `failed` (kept for rollback), `ready` (saved).
    pub state: String,
    /// The base ref the draft sent.
    pub base_ref: String,
    /// The origin choice the draft sent.
    pub from_origin: bool,
    /// The explicit name the draft sent, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_branch_name: Option<String>,
    /// The resolved branch.
    pub branch: String,
    /// The workspace id the worktree was saved under.
    pub workspace_id: String,
    /// The ownership token written into the Git registration.
    pub ownership_token: String,
    /// The base commit.
    pub base_commit: String,
    /// The ref the worktree started from.
    pub start_point: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
    /// Updated at (epoch ms).
    pub updated_at: i64,
}

/// Reports a ledger problem (`message`, `error`).
pub type LedgerErrorLogger = Box<dyn FnMut(&str, &str)>;

/// The ledger version persisted on disk.
pub const LEDGER_VERSION: u32 = 2;
/// Default retained records.
pub const DEFAULT_MAX_RECORDS: usize = 500;
/// Default record age (30 days).
pub const DEFAULT_MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// The durable attempt ledger.
pub trait FirstMessageWorktreeLedger {
    /// The record for `key`.
    fn get(&mut self, key: &str) -> Option<FirstMessageWorktreeRecord>;
    /// Persist `record` durably before returning.
    fn put(&mut self, record: FirstMessageWorktreeRecord) -> Result<(), String>;
    /// Delete `key`.
    fn delete(&mut self, key: &str) -> Result<(), String>;
}

/// A small JSON ledger in userData. Records older than `maxAgeMs`, or beyond the newest
/// `maxRecords`, are dropped on write: a draft is retried within minutes, not months.
pub struct FileFirstMessageWorktreeLedger {
    file_path: PathBuf,
    now: Box<dyn Fn() -> i64>,
    max_records: usize,
    max_age_ms: i64,
    /// Insertion-ordered (a JS `Map`): pruning drops the oldest first.
    records: Vec<FirstMessageWorktreeRecord>,
    loaded: bool,
    log_error: LedgerErrorLogger,
}

impl std::fmt::Debug for FileFirstMessageWorktreeLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileFirstMessageWorktreeLedger").field("file", &self.file_path).finish()
    }
}

/// `createFileFirstMessageWorktreeLedger(options)`.
pub fn create_file_first_message_worktree_ledger(
    file_path: impl Into<PathBuf>,
    now: Box<dyn Fn() -> i64>,
    max_records: usize,
    max_age_ms: i64,
    log_error: LedgerErrorLogger,
) -> FileFirstMessageWorktreeLedger {
    FileFirstMessageWorktreeLedger {
        file_path: file_path.into(),
        now,
        max_records,
        max_age_ms,
        records: Vec::new(),
        loaded: false,
        log_error,
    }
}

impl FileFirstMessageWorktreeLedger {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let text = match std::fs::read_to_string(&self.file_path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                (self.log_error)(
                    "The first-message worktree ledger was unreadable; starting empty.",
                    &error.to_string(),
                );
                return;
            }
        };
        let parsed = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(parsed) => parsed,
            Err(error) => {
                (self.log_error)(
                    "The first-message worktree ledger was unreadable; starting empty.",
                    &error.to_string(),
                );
                return;
            }
        };
        if parsed.get("version").and_then(serde_json::Value::as_u64) != Some(u64::from(LEDGER_VERSION)) {
            return;
        }
        let Some(list) = parsed.get("records").and_then(serde_json::Value::as_array) else {
            return;
        };
        for value in list {
            // `isRecord`: a malformed record is skipped, never the whole ledger.
            if let Some(record) = parse_record(value) {
                self.records.retain(|existing| existing.key != record.key);
                self.records.push(record);
            }
        }
    }

    fn persist(&mut self) -> Result<(), String> {
        let snapshot = serde_json::json!({ "version": LEDGER_VERSION, "records": self.records });
        let value = aiden_json::Value::from(snapshot);
        aiden_fs::durable::write_json_atomic(
            &self.file_path,
            &value,
            aiden_fs::durable::WriteJson {
                space: None,
                trailing_newline: false,
                write: aiden_fs::durable::WriteAtomic { mode: Some(0o600), ..Default::default() },
            },
        )
        .map_err(|error| error.to_string())
    }
}

/// `isRecord`: every field present with its TS type.
fn parse_record(value: &serde_json::Value) -> Option<FirstMessageWorktreeRecord> {
    let object = value.as_object()?;
    let text = |key: &str| object.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    let state = text("state")?;
    if !matches!(state.as_str(), "pending" | "failed" | "ready") {
        return None;
    }
    let requested_branch_name = match object.get("requestedBranchName") {
        None => None,
        Some(serde_json::Value::String(name)) => Some(name.clone()),
        Some(_) => return None,
    };
    let base_source = match text("baseSource")?.as_str() {
        "local" => FirstMessageWorktreeBaseSource::Local,
        "fetched" => FirstMessageWorktreeBaseSource::Fetched,
        "no-upstream" => FirstMessageWorktreeBaseSource::NoUpstream,
        _ => return None,
    };
    Some(FirstMessageWorktreeRecord {
        key: text("key")?,
        source_workspace_id: text("sourceWorkspaceId")?,
        state,
        base_ref: text("baseRef")?,
        from_origin: object.get("fromOrigin")?.as_bool()?,
        requested_branch_name,
        branch: text("branch")?,
        workspace_id: text("workspaceId")?,
        ownership_token: text("ownershipToken")?,
        base_commit: text("baseCommit")?,
        start_point: text("startPoint")?,
        base_source,
        updated_at: object.get("updatedAt")?.as_f64()? as i64,
    })
}

impl FirstMessageWorktreeLedger for FileFirstMessageWorktreeLedger {
    fn get(&mut self, key: &str) -> Option<FirstMessageWorktreeRecord> {
        self.load();
        self.records.iter().find(|record| record.key == key).cloned()
    }

    fn put(&mut self, record: FirstMessageWorktreeRecord) -> Result<(), String> {
        self.load();
        self.records.retain(|existing| existing.key != record.key);
        self.records.push(record.clone());
        let cutoff = (self.now)() - self.max_age_ms;
        let mut index = 0;
        while index < self.records.len() {
            if self.records.len() <= self.max_records && self.records[index].updated_at >= cutoff {
                break;
            }
            if self.records[index].key != record.key {
                self.records.remove(index);
            } else {
                index += 1;
            }
        }
        self.persist()
    }

    fn delete(&mut self, key: &str) -> Result<(), String> {
        self.load();
        let before = self.records.len();
        self.records.retain(|record| record.key != key);
        if self.records.len() != before {
            self.persist()?;
        }
        Ok(())
    }
}

/// A first-message worktree failure with the phase it failed in.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct FirstMessageWorktreeError {
    /// The message.
    pub message: String,
    /// `preparing`, `fetching`, `creating` or `ready`.
    pub phase: String,
}

/// A retry asked for different settings than the worktree this draft already created.
#[derive(Debug, Error)]
#[error(
    "This draft already created worktree {branch} from {start_point}. Send again with those settings, or start a \
     new chat to use different ones."
)]
pub struct FirstMessageWorktreeSettingsChangedError {
    /// The existing worktree.
    pub workspace_id: String,
    /// Its branch.
    pub branch: String,
    /// The base ref its attempt was sent with.
    pub base_ref: String,
    /// The origin choice its attempt was sent with.
    pub from_origin: bool,
    /// The explicit name its attempt asked for.
    pub requested_branch_name: Option<String>,
    /// The start point its attempt used.
    pub start_point: String,
}

/// What a worktree creation reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFromBaseResolved {
    /// The resolved branch.
    pub branch: String,
    /// The workspace id the record will be saved under.
    pub workspace_id: String,
    /// The ownership token written into the Git registration.
    pub ownership_token: String,
    /// The base commit.
    pub base_commit: String,
}

/// A created-from-base result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFromBaseResult {
    /// The resolved branch.
    pub branch: String,
    /// The saved workspace id.
    pub workspace_id: String,
    /// The ref the worktree started from.
    pub start_point: String,
    /// The base commit.
    pub base_commit: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
}

/// What a send shows while its worktree is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstMessageWorktreeProgress {
    /// The draft id.
    pub draft_id: String,
    /// `fetching`, `creating` or `ready`.
    pub phase: String,
    /// Set once the branch is resolved.
    pub branch: Option<String>,
    /// `origin/main` while fetching, the start point afterwards.
    pub start_point: Option<String>,
}

/// The worktree a send may reuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstMessageWorktreeInfo {
    /// The workspace the chat is saved in.
    pub workspace_id: String,
    /// The branch.
    pub branch: String,
    /// The base ref as requested.
    pub base_ref: String,
    /// The ref it actually started from.
    pub start_point: String,
    /// The base commit.
    pub base_commit: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
    /// A retry returned an earlier attempt's worktree.
    pub reused: bool,
}

/// The request fields a draft sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstMessageWorktreeRequest {
    /// The draft's workspace.
    pub source_workspace_id: String,
    /// Base ref.
    pub base_ref: String,
    /// Fetch the base first.
    pub from_origin: bool,
    /// Explicit branch name.
    pub branch_name: Option<String>,
    /// The draft id.
    pub idempotency_key: String,
}

/// The steps the coordinator needs.
#[allow(clippy::type_complexity, reason = "callback signatures shared with existing implementors")]
pub trait FirstMessageWorktreeDependencies {
    /// Create (or adopt) the worktree and save its workspace.
    fn create_from_base(
        &mut self,
        source_workspace_id: &str,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_branch_resolved: &mut dyn FnMut(WorktreeFromBaseResolved) -> Result<(), String>,
        on_progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>),
    ) -> Result<WorktreeFromBaseResult, (String, String)>;
    /// `createFromBase` with the full attempt identity (`WorktreeFromBaseAttempt`): the pending
    /// record is written with the start point and base source the worktree will use. The default
    /// adapts [`Self::create_from_base`], whose callback carries no start point (the requested base
    /// ref and `local` stand in until the result arrives).
    fn create_from_base_attempt(
        &mut self,
        source_workspace_id: &str,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_attempt: &mut dyn FnMut(WorktreeFromBaseAttempt) -> Result<(), String>,
        on_progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>),
    ) -> Result<WorktreeFromBaseResult, (String, String)> {
        let base_ref = request.base_ref.clone();
        self.create_from_base(
            source_workspace_id,
            request,
            seed,
            &mut |resolved| {
                on_attempt(WorktreeFromBaseAttempt {
                    branch: resolved.branch,
                    workspace_id: resolved.workspace_id,
                    ownership_token: resolved.ownership_token,
                    base_commit: resolved.base_commit,
                    start_point: base_ref.clone(),
                    base_source: FirstMessageWorktreeBaseSource::Local,
                })
            },
            on_progress,
        )
    }
    /// Roll back an unsaved registration left by an interrupted attempt.
    fn discard_interrupted_worktree(
        &mut self,
        source_workspace_id: &str,
        record: &FirstMessageWorktreeRecord,
    ) -> Result<String, String>;
    /// The saved workspace's branch and ownership token, when it exists.
    fn saved_workspace(&mut self, workspace_id: &str) -> Option<(String, String)>;
    /// Whether a workspace exists.
    fn workspace_exists(&mut self, workspace_id: &str) -> bool;
    /// Report a log-worthy problem.
    fn log_error(&mut self, message: &str, error: &str);
}

fn info(record: &FirstMessageWorktreeRecord, reused: bool) -> FirstMessageWorktreeInfo {
    FirstMessageWorktreeInfo {
        workspace_id: record.workspace_id.clone(),
        branch: record.branch.clone(),
        base_ref: record.base_ref.clone(),
        start_point: record.start_point.clone(),
        base_commit: record.base_commit.clone(),
        base_source: record.base_source,
        reused,
    }
}

fn settings_differ(record: &FirstMessageWorktreeRecord, request: &FirstMessageWorktreeRequest) -> bool {
    record.base_ref != request.base_ref
        || record.from_origin != request.from_origin
        || record.requested_branch_name != request.branch_name
}

/// `createFirstMessageWorktreeCoordinator`: returns `ensure(request, seed, onProgress)`.
pub fn create_first_message_worktree_coordinator<'a, D: FirstMessageWorktreeDependencies>(
    dependencies: &'a mut D,
    ledger: &'a mut dyn FirstMessageWorktreeLedger,
) -> FirstMessageWorktreeCoordinator<'a, D> {
    FirstMessageWorktreeCoordinator { dependencies, ledger, now: Arc::new(|| 0) }
}

/// The coordinator handle.
pub struct FirstMessageWorktreeCoordinator<'a, D: FirstMessageWorktreeDependencies> {
    dependencies: &'a mut D,
    ledger: &'a mut dyn FirstMessageWorktreeLedger,
    now: Arc<dyn Fn() -> i64>,
}

impl<D: FirstMessageWorktreeDependencies> FirstMessageWorktreeCoordinator<'_, D> {
    /// Override the clock.
    pub fn with_now(mut self, now: Arc<dyn Fn() -> i64>) -> Self {
        self.now = now;
        self
    }

    /// The ledger's record for a key.
    pub fn record(&mut self, key: &str) -> Option<FirstMessageWorktreeRecord> {
        self.ledger.get(key)
    }

    /// Return this draft's worktree, creating it if no earlier attempt did.
    #[allow(clippy::result_large_err, reason = "the public failure type is part of the existing coordinator API")]
    pub fn ensure(
        &mut self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure> {
        let key = request.idempotency_key.clone();
        let existing = self.ledger.get(&key);
        if let Some(existing) = existing {
            let saved_matches = self
                .dependencies
                .saved_workspace(&existing.workspace_id)
                .is_some_and(|(branch, token)| branch == existing.branch && token == existing.ownership_token);
            if saved_matches {
                // `pending` here means the workspace was saved but the attempt stopped before
                // recording it: this draft's worktree after all.
                let ready = if existing.state != "ready" {
                    let ready = FirstMessageWorktreeRecord {
                        state: "ready".to_owned(),
                        updated_at: (self.now)(),
                        ..existing.clone()
                    };
                    self.ledger.put(ready.clone()).map_err(|message| {
                        FirstMessageWorktreeFailure::Failed(FirstMessageWorktreeError {
                            message,
                            phase: "preparing".to_owned(),
                        })
                    })?;
                    ready
                } else {
                    existing.clone()
                };
                return self.reuse(&ready, request, on_progress);
            }
            if existing.state != "ready" {
                if !self.dependencies.workspace_exists(&existing.source_workspace_id) {
                    self.dependencies.log_error(
                        "Skipped rolling back an interrupted first-message worktree: its source workspace was removed.",
                        &format!("Branch {} was left in place.", existing.branch),
                    );
                } else {
                    match self.dependencies.discard_interrupted_worktree(&existing.source_workspace_id, &existing) {
                        Ok(outcome) => {
                            if outcome == "preserved" {
                                self.dependencies.log_error(
                                    "Left an interrupted first-message worktree in place because it changed after creation.",
                                    &format!("Branch {} was preserved.", existing.branch),
                                );
                            }
                        }
                        Err(error) => {
                            self.dependencies
                                .log_error("Could not roll back an interrupted first-message worktree.", &error);
                            return Err(FirstMessageWorktreeFailure::Failed(FirstMessageWorktreeError {
                                message: "Could not roll back this draft's interrupted worktree. Try sending again."
                                    .to_owned(),
                                phase: "preparing".to_owned(),
                            }));
                        }
                    }
                }
            }
            self.ledger.delete(&key).map_err(|message| {
                FirstMessageWorktreeFailure::Failed(FirstMessageWorktreeError {
                    message,
                    phase: "preparing".to_owned(),
                })
            })?;
        }

        let mut phase = "preparing".to_owned();
        let mut pending: Option<FirstMessageWorktreeRecord> = None;
        let mut resolved_record: Option<WorktreeFromBaseAttempt> = None;
        let now = Arc::clone(&self.now);
        let updated_at = (self.now)();
        let result = self.dependencies.create_from_base_attempt(
            &request.source_workspace_id,
            request,
            seed,
            &mut |attempt| {
                let record = FirstMessageWorktreeRecord {
                    key: key.clone(),
                    source_workspace_id: request.source_workspace_id.clone(),
                    state: "pending".to_owned(),
                    base_ref: request.base_ref.clone(),
                    from_origin: request.from_origin,
                    requested_branch_name: request.branch_name.clone(),
                    branch: attempt.branch.clone(),
                    workspace_id: attempt.workspace_id.clone(),
                    ownership_token: attempt.ownership_token.clone(),
                    base_commit: attempt.base_commit.clone(),
                    start_point: attempt.start_point.clone(),
                    base_source: attempt.base_source,
                    updated_at: (now)(),
                };
                resolved_record = Some(attempt);
                pending = Some(record.clone());
                self.ledger.put(record)
            },
            &mut |next_phase, branch, start_point| {
                phase = next_phase.to_owned();
                on_progress(FirstMessageWorktreeProgress {
                    draft_id: key.clone(),
                    phase: next_phase.to_owned(),
                    branch: branch.map(str::to_owned),
                    start_point: start_point.map(str::to_owned),
                });
            },
        );
        let result = match result {
            Ok(result) => result,
            Err((message, error_phase)) => {
                if let Some(pending) = pending {
                    let failed =
                        FirstMessageWorktreeRecord { state: "failed".to_owned(), updated_at: (self.now)(), ..pending };
                    if let Err(error) = self.ledger.put(failed) {
                        self.dependencies.log_error("Could not record a failed first-message worktree.", &error);
                    }
                }
                let phase = if error_phase.is_empty() { phase } else { error_phase };
                return Err(FirstMessageWorktreeFailure::Failed(FirstMessageWorktreeError { message, phase }));
            }
        };
        // The ledger's pending record is written through `on_branch_resolved`; when the
        // implementation could not run that callback, derive it from the result.
        let mut pending = pending.or_else(|| {
            resolved_record.map(|resolved| FirstMessageWorktreeRecord {
                key: key.clone(),
                source_workspace_id: request.source_workspace_id.clone(),
                state: "pending".to_owned(),
                base_ref: request.base_ref.clone(),
                from_origin: request.from_origin,
                requested_branch_name: request.branch_name.clone(),
                branch: resolved.branch,
                workspace_id: resolved.workspace_id,
                ownership_token: resolved.ownership_token,
                base_commit: resolved.base_commit,
                start_point: resolved.start_point,
                base_source: resolved.base_source,
                updated_at,
            })
        });
        let ready = FirstMessageWorktreeRecord {
            state: "ready".to_owned(),
            branch: result.branch.clone(),
            workspace_id: result.workspace_id.clone(),
            start_point: result.start_point.clone(),
            base_commit: result.base_commit.clone(),
            base_source: result.base_source,
            updated_at: (self.now)(),
            ..pending.take().unwrap_or(FirstMessageWorktreeRecord {
                key: key.clone(),
                source_workspace_id: request.source_workspace_id.clone(),
                state: "pending".to_owned(),
                base_ref: request.base_ref.clone(),
                from_origin: request.from_origin,
                requested_branch_name: request.branch_name.clone(),
                branch: result.branch.clone(),
                workspace_id: result.workspace_id.clone(),
                ownership_token: String::new(),
                base_commit: result.base_commit.clone(),
                start_point: result.start_point.clone(),
                base_source: result.base_source,
                updated_at,
            })
        };
        if let Err(error) = self.ledger.put(ready.clone()) {
            // The pending record already names this workspace id and token, so a retry adopts the
            // saved workspace instead of creating another.
            self.dependencies.log_error("Could not record a created first-message worktree.", &error);
        }
        on_progress(FirstMessageWorktreeProgress {
            draft_id: key.clone(),
            phase: "ready".to_owned(),
            branch: Some(ready.branch.clone()),
            start_point: Some(ready.start_point.clone()),
        });
        Ok(info(&ready, false))
    }

    #[allow(clippy::result_large_err, reason = "the public failure type is part of the existing coordinator API")]
    fn reuse(
        &mut self,
        record: &FirstMessageWorktreeRecord,
        request: &FirstMessageWorktreeRequest,
        on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure> {
        if record.source_workspace_id != request.source_workspace_id {
            return Err(FirstMessageWorktreeFailure::Failed(FirstMessageWorktreeError {
                message: "This draft already created a worktree in another workspace.".to_owned(),
                phase: "preparing".to_owned(),
            }));
        }
        if settings_differ(record, request) {
            return Err(FirstMessageWorktreeFailure::SettingsChanged(FirstMessageWorktreeSettingsChangedError {
                workspace_id: record.workspace_id.clone(),
                branch: record.branch.clone(),
                base_ref: record.base_ref.clone(),
                from_origin: record.from_origin,
                requested_branch_name: record.requested_branch_name.clone(),
                start_point: record.start_point.clone(),
            }));
        }
        on_progress(FirstMessageWorktreeProgress {
            draft_id: record.key.clone(),
            phase: "ready".to_owned(),
            branch: Some(record.branch.clone()),
            start_point: Some(record.start_point.clone()),
        });
        Ok(info(record, true))
    }
}

/// Why [`FirstMessageWorktreeCoordinator::ensure`] failed.
#[derive(Debug, Error)]
pub enum FirstMessageWorktreeFailure {
    /// The worktree could not be made.
    #[error("{0}")]
    Failed(FirstMessageWorktreeError),
    /// The draft already has a worktree with other settings.
    #[error("{0}")]
    SettingsChanged(FirstMessageWorktreeSettingsChangedError),
}

/// A base adopter is a directory whose name identifies the checkout in crash logs.
pub fn comparable_dirname(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}
