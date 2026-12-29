//! port-of: main/services/aiden-remote-git.test.ts
//! source: main/services/aiden-remote-git.ts
//!
//! Workspace Git as a paired device sees it: a reviewed snapshot of changed files with opaque
//! `file_` links, per-file diffs, branches, compare, push capability and the confirmed
//! commit/push/branch/worktree mutations. Paths, remotes and snapshot internals never cross the
//! wire; every mutation is idempotent and refuses a stale or unreviewed repository.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_git::{
    CommitInput, CommitMode, CommitResult, Comparison, ComparisonDiffInput, DiffInput, FileDiff, GitBranches, GitError,
    GitErrorCode, GitReview, PushCapability, PushInput, PushResult,
};
use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource as _;
use aiden_remote_proto::ErrorCode;

use crate::error::{HostError, HostResult, ServiceError};
use crate::files::{WorkspaceOwner, WorkspaceOwnerRegistry};
use crate::operations::contract::assert_revision;
use crate::operations::contract::{ActionError, IdempotencyLedger, LedgerError, OperationScope};
use crate::operations::durable::{DurableOwner, PersistLedger, execute_durable};
use crate::util::sha256;
use crate::workspaces::workspace_revision;

/// `SNAPSHOT_TTL_MS`.
pub const SNAPSHOT_TTL_MS: i64 = 10 * 60_000;
/// `MAX_SNAPSHOTS`.
pub const MAX_SNAPSHOTS: usize = 4_096;
/// `MAX_FILES`.
pub const MAX_FILES: usize = 4_000;
/// `MAX_DIFF_CHARACTERS`.
pub const MAX_DIFF_CHARACTERS: usize = 2_000_000;
/// `HIDDEN_CHANGES_REASON`.
pub const HIDDEN_CHANGES_REASON: &str =
    "Some changed file names cannot be shown on this device. Commit them on your computer.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn digest(value: &str) -> String {
    crate::util::b64url(&sha256(value.as_bytes()))
}

fn operation_id() -> String {
    let mut bytes = [0_u8; 24];
    drop(aiden_remote_crypto::OsRandom.fill(&mut bytes));
    format!("op_{}", crate::util::b64url(&bytes))
}

fn token(prefix: &str) -> String {
    let mut bytes = [0_u8; 32];
    drop(aiden_remote_crypto::OsRandom.fill(&mut bytes));
    format!("{prefix}_{}", crate::util::b64url(&bytes))
}

fn safe_display_path(value: &str) -> Option<String> {
    let valid = !value.is_empty()
        && value.chars().count() <= 4_096
        && !std::path::Path::new(value).is_absolute()
        && !value.split('/').any(|part| part == "..")
        && !value.chars().any(|character| (character as u32) <= 0x1f || character as u32 == 0x7f);
    valid.then(|| value.to_owned())
}

/// `^<prefix>[A-Za-z0-9_-]{43}$`.
fn is_handle(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|token| {
        token.len() == 43 && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

/// `boundedString(record[key], maximum)`: some text, at most `maximum` characters.
fn field(record: &Object, key: &str, maximum: usize) -> Option<String> {
    let value = record.get(key).and_then(Value::as_str)?;
    (!value.is_empty() && value.chars().nth(maximum).is_none()).then(|| value.to_owned())
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn git_status(status: aiden_git::ReviewFileStatus) -> &'static str {
    match status {
        aiden_git::ReviewFileStatus::Copied => "renamed",
        other => other.as_str(),
    }
}

fn branches_digest(branches: &GitBranches) -> String {
    let mut value = Object::new();
    value.insert("isRepo", branches.info.is_repo.into());
    value.insert("current", branches.current.as_ref().map_or(Value::Null, |current| current.as_str().into()));
    value.insert("branches", Value::Array(branches.branches.iter().map(|branch| branch.as_str().into()).collect()));
    value.insert(
        "remoteBranches",
        Value::Array(branches.remote_branches.iter().map(|branch| branch.as_str().into()).collect()),
    );
    value.insert("uncommitted", (branches.info.uncommitted as f64).into());
    value.insert("detached", branches.info.detached.into());
    value.insert("unborn", branches.info.unborn.into());
    digest(&aiden_json::to_string(&Value::Object(value)))
}

fn require_confirmation(record: &Object) -> HostResult<()> {
    if record.get("confirmedForeground") != Some(&Value::Bool(true)) {
        return Err(HostError::service(
            ErrorCode::PermissionConfirmationRequired,
            "This Git change requires an explicit foreground confirmation.",
            409,
        ));
    }
    Ok(())
}

/// `mapGitError`.
pub fn map_git_error(error: &GitError) -> HostError {
    match error.code {
        GitErrorCode::StaleSnapshot | GitErrorCode::DirtyWorktree | GitErrorCode::Conflicted => {
            HostError::service(ErrorCode::OperationStale, "The repository changed. Refresh Git and try again.", 409)
        }
        GitErrorCode::InvalidInput | GitErrorCode::InvalidRef => {
            HostError::service(ErrorCode::InvalidRequest, "The Git request is invalid.", 400)
        }
        GitErrorCode::Aborted => HostError::Service(
            ServiceError::new(ErrorCode::OperationStale, "The Git operation was cancelled.", 409).retryable(),
        ),
        GitErrorCode::NotRepo => {
            HostError::service(ErrorCode::GitCapabilityDenied, "This workspace is not a Git repository.", 409)
        }
        _ => HostError::service(
            ErrorCode::GitCapabilityDenied,
            "This Git operation is not available for the current workspace state.",
            409,
        ),
    }
}

/// Refuses a branch change when the branches are not the ones the device saw.
pub type CheckBranches<'a> = &'a dyn Fn(&GitBranches) -> HostResult<()>;

/// The Git operations the Remote surface projects, run against the resolved workspace folder.
pub trait GitApplication: Send + Sync {
    /// `git.review`.
    fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<GitReview>;
    /// `git.diff`.
    fn diff(&self, device_id: &str, workspace_id: &str, input: &DiffInput) -> HostResult<FileDiff>;
    /// `git.branches`.
    fn branches(&self, device_id: &str, workspace_id: &str) -> HostResult<GitBranches>;
    /// `git.checkout`, right after `check` passed on the current branches.
    fn checkout(&self, device_id: &str, workspace_id: &str, branch: &str, check: CheckBranches<'_>) -> HostResult<()>;
    /// `git.createBranch`, right after `check` passed on the current branches.
    fn create_branch(
        &self,
        device_id: &str,
        workspace_id: &str,
        name: &str,
        check: CheckBranches<'_>,
    ) -> HostResult<()>;
    /// `git.commit`.
    fn commit(&self, device_id: &str, workspace_id: &str, input: &CommitInput) -> HostResult<CommitResult>;
    /// `git.pushCapability`.
    fn push_capability(&self, device_id: &str, workspace_id: &str) -> HostResult<PushCapability>;
    /// `git.push`.
    fn push(&self, device_id: &str, workspace_id: &str, input: &PushInput) -> HostResult<PushResult>;
    /// `git.compare`.
    fn compare(&self, device_id: &str, workspace_id: &str, base_ref: &str) -> HostResult<Comparison>;
    /// `git.comparisonDiff`.
    fn comparison_diff(&self, device_id: &str, workspace_id: &str, input: &ComparisonDiffInput)
    -> HostResult<FileDiff>;
    /// `git.worktrees`.
    fn worktrees(&self, device_id: &str, workspace_id: &str) -> HostResult<Vec<aiden_git::WorktreeListEntry>>;
}

/// Refuses a deletion whose workspace changed after the device last read it.
pub type ValidateWorktree = Arc<dyn Fn(&Object) -> HostResult<()> + Send + Sync>;

/// The managed-worktree application surface (`WorkspaceWorktreeApplicationService`).
pub trait RemoteWorktreesPort: Send + Sync {
    /// `worktrees.create(owner, sourceWorkspaceId, branch, name)`.
    fn create(&self, owner: &WorkspaceOwner, source_workspace_id: &str, branch: &str, name: &str) -> HostResult<Value>;
    /// `worktrees.remove(owner, workspaceId, validate)`. [`ActionError::NotExecuted`] forgets the
    /// request's key, so the same request can be sent again.
    fn remove(
        &self,
        owner: &WorkspaceOwner,
        workspace_id: &str,
        validate: ValidateWorktree,
    ) -> Result<Value, ActionError>;
}

/// `AidenRemoteGitService` options.
pub struct RemoteGitOptions {
    /// The app's Git environment.
    pub application: Arc<dyn GitApplication>,
    /// Device owners.
    pub owners: Arc<WorkspaceOwnerRegistry>,
    /// Managed worktrees; absent means unavailable.
    pub worktrees: Option<Arc<dyn RemoteWorktreesPort>>,
    /// The app's workspaces for the worktree projection.
    pub list_workspaces: Arc<dyn Fn() -> HostResult<Vec<Object>> + Send + Sync>,
    /// The durable idempotency ledger.
    pub idempotency: IdempotencyLedger,
    /// Where the ledger snapshot goes.
    pub persist_idempotency: Option<PersistLedger>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// A push from a paired device landed (`onPushed`).
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub on_pushed: Option<Arc<dyn Fn(&PushResult) + Send + Sync>>,
}

struct Snapshot {
    kind: SnapshotKind,
    device_id: String,
    workspace_id: String,
    expires_at: i64,
    files: HashMap<String, String>,
    data: SnapshotData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotKind {
    Review,
    Branches,
    Comparison,
    Push,
}

#[derive(Clone)]
struct SnapshotData {
    expected_snapshot: Option<String>,
    branches_digest: Option<String>,
    comparison: Option<Comparison>,
    capability: Option<PushCapability>,
    omitted_files: bool,
}

/// `AidenRemoteGitService`.
pub struct RemoteGitService {
    options: RemoteGitOptions,
    snapshots: Mutex<HashMap<String, Snapshot>>,
    durable: DurableOwner,
}

impl RemoteGitService {
    /// A service over the app's Git environment.
    pub fn new(options: RemoteGitOptions) -> Self {
        let durable = DurableOwner::new(
            options.idempotency.clone(),
            options.persist_idempotency.clone(),
            "Aiden could not durably prepare this Git operation.",
            "The Git operation may have completed, but Aiden could not durably record its outcome.",
        );
        Self { options, snapshots: Mutex::new(HashMap::new()), durable }
    }

    fn now(&self) -> i64 {
        (self.options.now)()
    }

    fn prune(&self) {
        let now = self.now();
        lock(&self.snapshots).retain(|_, snapshot| snapshot.expires_at > now);
    }

    #[allow(clippy::too_many_arguments)]
    fn issue_snapshot(
        &self,
        kind: SnapshotKind,
        device_id: &str,
        workspace_id: &str,
        files: &[aiden_git::ReviewEntry],
        expected_snapshot: Option<String>,
        branches_digest: Option<String>,
        comparison: Option<Comparison>,
        capability: Option<PushCapability>,
    ) -> HostResult<(String, Vec<Value>, bool)> {
        self.prune();
        if lock(&self.snapshots).len() >= MAX_SNAPSHOTS {
            return Err(HostError::Service(
                ServiceError::new(ErrorCode::HandleCapacity, "Aiden's Git snapshot capacity is temporarily full.", 429)
                    .retryable(),
            ));
        }
        let snapshot_id = token("snap");
        let mut mapped = HashMap::new();
        let projectable: Vec<&aiden_git::ReviewEntry> =
            files.iter().filter(|file| safe_display_path(&file.path).is_some()).collect();
        let omitted = projectable.len() < files.len();
        let projected: Vec<Value> = projectable
            .into_iter()
            .take(MAX_FILES)
            .map(|file| {
                let handle = token("file");
                mapped.insert(digest(&handle), file.path.clone());
                let mut out = Object::new();
                out.insert("id", handle.as_str().into());
                out.insert("displayPath", file.path.as_str().into());
                out.insert("status", git_status(file.status).into());
                out.insert("staged", file.staged.into());
                if let Some(additions) = file.additions {
                    out.insert("additions", (additions as f64).into());
                }
                if let Some(deletions) = file.deletions {
                    out.insert("deletions", (deletions as f64).into());
                }
                Value::Object(out)
            })
            .collect();
        lock(&self.snapshots).insert(
            digest(&snapshot_id),
            Snapshot {
                kind,
                device_id: device_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                expires_at: self.now() + SNAPSHOT_TTL_MS,
                files: mapped,
                data: SnapshotData {
                    expected_snapshot,
                    branches_digest,
                    comparison,
                    capability,
                    omitted_files: omitted,
                },
            },
        );
        Ok((snapshot_id, projected, omitted))
    }

    fn snapshot(
        &self,
        device_id: &str,
        workspace_id: &str,
        snapshot_id: &str,
        kind: SnapshotKind,
    ) -> HostResult<SnapshotData> {
        self.prune();
        if !is_handle(snapshot_id, "snap_") {
            return Err(HostError::service(ErrorCode::HandleInvalid, "This Git snapshot is invalid.", 400));
        }
        let snapshots = lock(&self.snapshots);
        let Some(snapshot) = snapshots.get(&digest(snapshot_id)) else {
            return Err(HostError::service(
                ErrorCode::HandleExpired,
                "This Git snapshot expired. Refresh Git and try again.",
                410,
            ));
        };
        if snapshot.device_id != device_id {
            return Err(HostError::service(
                ErrorCode::HandleWrongDevice,
                "This Git snapshot belongs to another paired device.",
                403,
            ));
        }
        if snapshot.workspace_id != workspace_id || snapshot.kind != kind {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This Git snapshot does not match the workspace operation.",
                409,
            ));
        }
        Ok(snapshot.data.clone())
    }

    fn file_path(&self, snapshot_id: &str, file_id: &str) -> HostResult<String> {
        if !is_handle(file_id, "file_") {
            return Err(HostError::service(ErrorCode::HandleInvalid, "This Git file link is invalid.", 400));
        }
        let snapshots = lock(&self.snapshots);
        snapshots
            .get(&digest(snapshot_id))
            .and_then(|snapshot| snapshot.files.get(&digest(file_id)).cloned())
            .ok_or_else(|| {
                HostError::service(ErrorCode::OperationStale, "This file is not part of the Git snapshot.", 409)
            })
    }

    #[allow(clippy::type_complexity)]
    fn execute_idempotent<F>(
        &self,
        device_id: &str,
        route: &str,
        workspace_id: &str,
        key: &str,
        input: &Value,
        action: F,
    ) -> HostResult<Value>
    where
        F: std::future::Future<Output = Result<Value, ActionError>>,
    {
        if !(16..=128).contains(&key.len()) || !key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let scope = OperationScope::new(device_id, route, workspace_id, key);
        let outcome = block_on(execute_durable(&self.durable, &scope, input, action));
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => Err(match error {
                LedgerError::Action(error) => error,
                other => map_ledger_error(other),
            }),
        }
    }

    /// The first answer to a change whose review is no longer known here: reviews end with the
    /// server and after ten minutes, but its saved requests stay, and a phone that lost the answer
    /// must learn that the change was made. Without a saved answer, `refusal`.
    fn answer_again(
        &self,
        device_id: &str,
        route: &str,
        workspace_id: &str,
        key: &str,
        input: &Value,
        refusal: HostError,
    ) -> HostResult<Value> {
        if !self.options.idempotency.holds(&OperationScope::new(device_id, route, workspace_id, key)) {
            return Err(refusal);
        }
        let not_again = async move { Err(ActionError::NotExecuted(refusal)) };
        self.execute_idempotent(device_id, route, workspace_id, key, input, not_again)
    }

    /// The changes this device reviewed and may commit.
    fn reviewed_changes(&self, device_id: &str, workspace_id: &str, snapshot_id: &str) -> HostResult<String> {
        let data = self.snapshot(device_id, workspace_id, snapshot_id, SnapshotKind::Review)?;
        let Some(expected_snapshot) = data.expected_snapshot else {
            return Err(HostError::service(
                ErrorCode::GitCapabilityDenied,
                "Commit is unavailable for this review.",
                409,
            ));
        };
        if data.omitted_files {
            return Err(HostError::service(ErrorCode::GitCapabilityDenied, HIDDEN_CHANGES_REASON, 409));
        }
        Ok(expected_snapshot)
    }

    /// The push the computer offered this device, when `remote` and `branch` are still its target.
    fn offered_push(
        &self,
        device_id: &str,
        workspace_id: &str,
        snapshot_id: &str,
        remote: &str,
        branch: &str,
    ) -> HostResult<PushInput> {
        let data = self.snapshot(device_id, workspace_id, snapshot_id, SnapshotKind::Push)?;
        let Some(capability) = data.capability.filter(|capability| capability.allowed) else {
            return Err(HostError::service(
                ErrorCode::GitCapabilityDenied,
                "Push is not available for this workspace state.",
                409,
            ));
        };
        let known = |value: Option<String>| value.filter(|value| !value.is_empty());
        let same_target = capability.suggested_remote.as_deref() == Some(remote)
            && capability.destination_branch.as_deref() == Some(branch);
        let identity = known(capability.remote_identities.get(remote).cloned());
        match (known(capability.branch), known(capability.expected_head), identity) {
            (Some(expected_branch), Some(expected_head), Some(expected_remote_identity)) if same_target => {
                Ok(PushInput {
                    destination_branch: branch.to_owned(),
                    expected_branch,
                    expected_head,
                    expected_remote_identity,
                    remote: remote.to_owned(),
                    set_upstream: capability.upstream.is_none(),
                })
            }
            _ => Err(HostError::service(
                ErrorCode::OperationStale,
                "The reviewed push destination changed. Refresh Git and try again.",
                409,
            )),
        }
    }

    fn result_body(
        operation: &str,
        status: &str,
        snapshot_id: Option<&str>,
        result: Value,
        capability: Option<Value>,
    ) -> Value {
        let mut out = Object::new();
        out.insert("operationId", operation.into());
        out.insert("status", status.into());
        if let Some(snapshot_id) = snapshot_id {
            out.insert("snapshotId", snapshot_id.into());
        }
        if let Some(capability) = capability {
            out.insert("capability", capability);
        }
        out.insert("result", result);
        Value::Object(out)
    }

    fn mutation(message: &str, fields: &[(&str, &str)]) -> Value {
        let mut out = Object::new();
        out.insert("kind", "mutation".into());
        out.insert("message", message.into());
        for (key, value) in fields {
            out.insert(*key, (*value).into());
        }
        Value::Object(out)
    }

    fn json_record(value: &Value) -> HostResult<Object> {
        value
            .as_object()
            .cloned()
            .ok_or_else(|| HostError::service(ErrorCode::InvalidRequest, "The Git request is invalid.", 400))
    }

    fn exact_keys(record: &Object, keys: &[&str]) -> bool {
        record.len() == keys.len() && keys.iter().all(|key| record.contains_key(key))
    }

    /// `review(deviceId, workspaceId)`.
    pub fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        let review = self.options.application.review(device_id, workspace_id)?;
        let (snapshot_id, files, omitted) = self.issue_snapshot(
            SnapshotKind::Review,
            device_id,
            workspace_id,
            &review.files,
            review.commit.snapshot.clone(),
            None,
            None,
            None,
        )?;
        let capability = if review.commit.allowed && omitted {
            let mut out = Object::new();
            out.insert("allowed", false.into());
            out.insert("reason", HIDDEN_CHANGES_REASON.into());
            Value::Object(out)
        } else {
            let mut out = Object::new();
            out.insert("allowed", review.commit.allowed.into());
            if let Some(reason) = &review.commit.reason {
                out.insert("reason", bounded(reason, 500).as_str().into());
            }
            Value::Object(out)
        };
        let mut result = Object::new();
        result.insert("kind", "review".into());
        result.insert("branch", bounded(review.branch.as_deref().unwrap_or("HEAD"), 500).as_str().into());
        result.insert("uncommitted", (review.summary.file_count as f64).into());
        result.insert("files", Value::Array(files));
        Ok(Self::result_body(&operation_id(), "snapshot", Some(&snapshot_id), Value::Object(result), Some(capability)))
    }

    /// `diff(deviceId, workspaceId, value)`.
    pub fn diff(&self, device_id: &str, workspace_id: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["snapshotId", "fileId"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git diff request is invalid.", 400));
        }
        let Some(snapshot_id) = field(&record, "snapshotId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git diff request is invalid.", 400));
        };
        let Some(file_id) = field(&record, "fileId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git diff request is invalid.", 400));
        };
        let data = self.snapshot(device_id, workspace_id, &snapshot_id, SnapshotKind::Review)?;
        let Some(expected_snapshot) = data.expected_snapshot else {
            return Err(HostError::service(
                ErrorCode::GitCapabilityDenied,
                "A diff is unavailable for this review.",
                409,
            ));
        };
        let display_path = self.file_path(&snapshot_id, &file_id)?;
        let diff = self.options.application.diff(
            device_id,
            workspace_id,
            &DiffInput { expected_snapshot, path: display_path },
        )?;
        let characters: Vec<char> = diff.patch.chars().collect();
        let truncated = diff.truncated || characters.len() > MAX_DIFF_CHARACTERS;
        let mut result = Object::new();
        result.insert("kind", "diff".into());
        result.insert(
            "displayPath",
            safe_display_path(&diff.path)
                .ok_or_else(|| {
                    HostError::service(
                        ErrorCode::WorkspaceUnavailable,
                        "A Git path could not be projected safely.",
                        409,
                    )
                })?
                .as_str()
                .into(),
        );
        result.insert("diff", characters.into_iter().take(MAX_DIFF_CHARACTERS).collect::<String>().as_str().into());
        result.insert("truncated", truncated.into());
        Ok(Self::result_body(&operation_id(), "snapshot", Some(&snapshot_id), Value::Object(result), None))
    }

    /// `branches(deviceId, workspaceId)`.
    pub fn branches(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        let branches = self.options.application.branches(device_id, workspace_id)?;
        let digest = branches_digest(&branches);
        let (snapshot_id, _, _) =
            self.issue_snapshot(SnapshotKind::Branches, device_id, workspace_id, &[], None, Some(digest), None, None)?;
        let mut capability = Object::new();
        capability.insert("allowed", (branches.info.is_repo && !branches.info.detached).into());
        if !branches.info.is_repo {
            capability.insert("reason", "This workspace is not a Git repository.".into());
        } else if branches.info.detached {
            capability.insert("reason", "Checkout is unavailable while HEAD is detached.".into());
        }
        let mut result = Object::new();
        result.insert("kind", "branches".into());
        result.insert("current", bounded(branches.current.as_deref().unwrap_or("HEAD"), 500).as_str().into());
        result.insert(
            "branches",
            Value::Array(branches.branches.iter().take(4_000).map(|branch| bounded(branch, 500).into()).collect()),
        );
        if branches.info.unborn {
            result.insert("unborn", true.into());
        }
        Ok(Self::result_body(
            &operation_id(),
            "snapshot",
            Some(&snapshot_id),
            Value::Object(result),
            Some(Value::Object(capability)),
        ))
    }

    /// `checkout(deviceId, workspaceId, key, value)`.
    pub fn checkout(&self, device_id: &str, workspace_id: &str, key: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["branch", "snapshotId", "confirmedForeground"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch checkout request is invalid.", 400));
        }
        let Some(branch) = field(&record, "branch", 500) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch checkout request is invalid.", 400));
        };
        let Some(snapshot_id) = field(&record, "snapshotId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch checkout request is invalid.", 400));
        };
        require_confirmation(&record)?;
        let input = Value::Object(record);
        let route = "POST /git/checkout";
        let data = match self.snapshot(device_id, workspace_id, &snapshot_id, SnapshotKind::Branches) {
            Ok(data) => data,
            Err(refusal) => return self.answer_again(device_id, route, workspace_id, key, &input, refusal),
        };
        let application = Arc::clone(&self.options.application);
        self.execute_idempotent(device_id, route, workspace_id, key, &input, async move {
            let unchanged = |current: &GitBranches| -> HostResult<()> {
                if data.branches_digest.as_deref() == Some(branches_digest(current).as_str()) {
                    return Ok(());
                }
                Err(HostError::service(
                    ErrorCode::OperationStale,
                    "The branch list changed. Refresh Git and try again.",
                    409,
                ))
            };
            application.checkout(device_id, workspace_id, &branch, &unchanged).map_err(ActionError::Failed)?;
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation("Checked out branch.", &[("branch", &branch)]),
                None,
            ))
        })
    }

    /// `createBranch(deviceId, workspaceId, key, value)`.
    pub fn create_branch(&self, device_id: &str, workspace_id: &str, key: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["name", "startPoint", "confirmedForeground"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch creation request is invalid.", 400));
        }
        let Some(name) = field(&record, "name", 200) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch creation request is invalid.", 400));
        };
        let Some(start_point) = field(&record, "startPoint", 500) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The branch creation request is invalid.", 400));
        };
        require_confirmation(&record)?;
        let input = Value::Object(record.clone());
        let application = Arc::clone(&self.options.application);
        self.execute_idempotent(device_id, "POST /git/branches", workspace_id, key, &input, async move {
            let unchanged = |branches: &GitBranches| -> HostResult<()> {
                if start_point == branches.current.as_deref().unwrap_or("HEAD") {
                    return Ok(());
                }
                Err(HostError::service(
                    ErrorCode::OperationStale,
                    "The branch start point changed. Refresh Git and try again.",
                    409,
                ))
            };
            application.create_branch(device_id, workspace_id, &name, &unchanged).map_err(ActionError::Failed)?;
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation("Created and checked out branch.", &[("branch", &name)]),
                None,
            ))
        })
    }

    /// `commit(deviceId, workspaceId, key, value)`.
    pub fn commit(&self, device_id: &str, workspace_id: &str, key: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["snapshotId", "message", "scope", "confirmedForeground"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git commit request is invalid.", 400));
        }
        let Some(snapshot_id) = field(&record, "snapshotId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git commit request is invalid.", 400));
        };
        let Some(message) = field(&record, "message", 20_000) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git commit request is invalid.", 400));
        };
        let Some(scope) = record.get("scope").and_then(Value::as_str).map(str::to_owned) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git commit request is invalid.", 400));
        };
        if scope != "all-reviewed" && scope != "staged-reviewed" {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git commit request is invalid.", 400));
        }
        require_confirmation(&record)?;
        let input = Value::Object(record);
        let route = "POST /git/commit";
        let expected_snapshot = match self.reviewed_changes(device_id, workspace_id, &snapshot_id) {
            Ok(expected_snapshot) => expected_snapshot,
            Err(refusal) => return self.answer_again(device_id, route, workspace_id, key, &input, refusal),
        };
        let application = Arc::clone(&self.options.application);
        self.execute_idempotent(device_id, route, workspace_id, key, &input, async move {
            let result = application
                .commit(
                    device_id,
                    workspace_id,
                    &CommitInput {
                        expected_snapshot,
                        message,
                        mode: if scope == "all-reviewed" { CommitMode::All } else { CommitMode::Staged },
                    },
                )
                .map_err(ActionError::Failed)?;
            let branch = bounded(&result.branch, 500);
            let commit = bounded(&result.commit, 128);
            let mut fields: Vec<(&str, &str)> = vec![("branch", &branch), ("commitId", &commit)];
            let warning =
                result.warning.as_deref().filter(|warning| !warning.is_empty()).map(|warning| bounded(warning, 500));
            if let Some(warning) = &warning {
                fields.push(("warning", warning));
            }
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation(&bounded(&result.subject, 500), &fields),
                None,
            ))
        })
    }

    /// `pushCapability(deviceId, workspaceId)`.
    pub fn push_capability(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        let capability = self.options.application.push_capability(device_id, workspace_id)?;
        let (snapshot_id, _, _) = self.issue_snapshot(
            SnapshotKind::Push,
            device_id,
            workspace_id,
            &[],
            None,
            None,
            None,
            Some(capability.clone()),
        )?;
        let mut result = Object::new();
        result.insert("kind", "push-capability".into());
        result.insert("allowed", capability.allowed.into());
        if let Some(reason) = &capability.reason {
            result.insert("reason", bounded(reason, 500).as_str().into());
        }
        if let Some(remote) = &capability.suggested_remote {
            result.insert("remote", bounded(remote, 200).as_str().into());
        }
        if let Some(branch) = &capability.destination_branch {
            result.insert("branch", bounded(branch, 500).as_str().into());
        }
        let mut projected = Object::new();
        projected.insert("allowed", capability.allowed.into());
        if let Some(reason) = &capability.reason {
            projected.insert("reason", bounded(reason, 500).as_str().into());
        }
        Ok(Self::result_body(
            &operation_id(),
            "snapshot",
            Some(&snapshot_id),
            Value::Object(result),
            Some(Value::Object(projected)),
        ))
    }

    /// `push(deviceId, workspaceId, key, value)`.
    pub fn push(&self, device_id: &str, workspace_id: &str, key: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["snapshotId", "remote", "branch", "confirmedForeground"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git push request is invalid.", 400));
        }
        let Some(snapshot_id) = field(&record, "snapshotId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git push request is invalid.", 400));
        };
        let Some(remote) = field(&record, "remote", 200) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git push request is invalid.", 400));
        };
        let Some(branch) = field(&record, "branch", 500) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git push request is invalid.", 400));
        };
        require_confirmation(&record)?;
        let input = Value::Object(record);
        let route = "POST /git/push";
        let push = match self.offered_push(device_id, workspace_id, &snapshot_id, &remote, &branch) {
            Ok(push) => push,
            Err(refusal) => return self.answer_again(device_id, route, workspace_id, key, &input, refusal),
        };
        let application = Arc::clone(&self.options.application);
        let on_pushed = self.options.on_pushed.clone();
        self.execute_idempotent(device_id, route, workspace_id, key, &input, async move {
            let result = application.push(device_id, workspace_id, &push).map_err(ActionError::Failed)?;
            if let Some(on_pushed) = &on_pushed {
                on_pushed(&result);
            }
            let branch = bounded(&result.branch, 500);
            let commit = bounded(&result.commit, 128);
            let mut fields: Vec<(&str, &str)> = vec![("branch", &branch), ("commitId", &commit)];
            let warning =
                result.warning.as_deref().filter(|warning| !warning.is_empty()).map(|warning| bounded(warning, 500));
            if let Some(warning) = &warning {
                fields.push(("warning", warning));
            }
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation("Pushed reviewed commits.", &fields),
                None,
            ))
        })
    }

    /// `compare(deviceId, workspaceId, value)`.
    pub fn compare(&self, device_id: &str, workspace_id: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["baseRef"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git comparison request is invalid.", 400));
        }
        let Some(base_ref) = field(&record, "baseRef", 500) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The Git comparison request is invalid.", 400));
        };
        let comparison = self.options.application.compare(device_id, workspace_id, &base_ref)?;
        let (snapshot_id, files, _) = self.issue_snapshot(
            SnapshotKind::Comparison,
            device_id,
            workspace_id,
            &comparison.files,
            None,
            None,
            Some(comparison.clone()),
            None,
        )?;
        let mut result = Object::new();
        result.insert("kind", "comparison".into());
        result.insert("comparisonId", snapshot_id.as_str().into());
        result.insert("base", bounded(&comparison.target_label, 500).as_str().into());
        result.insert("head", bounded(comparison.current_branch.as_deref().unwrap_or("HEAD"), 500).as_str().into());
        result.insert("files", Value::Array(files));
        Ok(Self::result_body(&operation_id(), "snapshot", Some(&snapshot_id), Value::Object(result), None))
    }

    /// `comparisonDiff(deviceId, workspaceId, value)`.
    pub fn comparison_diff(&self, device_id: &str, workspace_id: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["comparisonId", "fileId"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The comparison diff request is invalid.", 400));
        }
        let Some(comparison_id) = field(&record, "comparisonId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The comparison diff request is invalid.", 400));
        };
        let Some(file_id) = field(&record, "fileId", 128) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The comparison diff request is invalid.", 400));
        };
        let data = self.snapshot(device_id, workspace_id, &comparison_id, SnapshotKind::Comparison)?;
        let Some(comparison) = data.comparison else {
            return Err(HostError::service(ErrorCode::OperationStale, "This comparison is stale.", 409));
        };
        let display_path = self.file_path(&comparison_id, &file_id)?;
        let diff = self.options.application.comparison_diff(
            device_id,
            workspace_id,
            &ComparisonDiffInput {
                expected_head: comparison.expected_head,
                expected_target: comparison.expected_target,
                merge_base: comparison.merge_base,
                path: display_path,
                target_ref: comparison.target_ref,
            },
        )?;
        let characters: Vec<char> = diff.patch.chars().collect();
        let truncated = diff.truncated || characters.len() > MAX_DIFF_CHARACTERS;
        let mut result = Object::new();
        result.insert("kind", "diff".into());
        result.insert(
            "displayPath",
            safe_display_path(&diff.path)
                .ok_or_else(|| {
                    HostError::service(
                        ErrorCode::WorkspaceUnavailable,
                        "A Git path could not be projected safely.",
                        409,
                    )
                })?
                .as_str()
                .into(),
        );
        result.insert("diff", characters.into_iter().take(MAX_DIFF_CHARACTERS).collect::<String>().as_str().into());
        result.insert("truncated", truncated.into());
        Ok(Self::result_body(&operation_id(), "snapshot", Some(&comparison_id), Value::Object(result), None))
    }

    /// `worktrees(deviceId, workspaceId)`.
    pub fn worktrees(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        let worktrees = self.options.application.worktrees(device_id, workspace_id)?;
        let registered = (self.options.list_workspaces)()?;
        let mut projected = Vec::new();
        for worktree in worktrees {
            let Some(workspace) = registered.iter().find(|workspace| {
                let folder = workspace.get("folderPath").and_then(Value::as_str);
                folder.and_then(|folder| std::fs::canonicalize(folder).ok()).is_some_and(|real| real == worktree.path)
            }) else {
                continue;
            };
            let mut out = Object::new();
            out.insert("id", workspace.get("id").cloned().unwrap_or(Value::Null));
            out.insert(
                "name",
                bounded(workspace.get("name").and_then(Value::as_str).unwrap_or_default(), 120).as_str().into(),
            );
            out.insert("branch", bounded(worktree.branch.as_deref().unwrap_or("detached"), 500).as_str().into());
            out.insert("managed", workspace.get("managedWorktree").is_some().into());
            projected.push(Value::Object(out));
        }
        let mut result = Object::new();
        result.insert("kind", "worktrees".into());
        result.insert("worktrees", Value::Array(projected));
        Ok(Self::result_body(&operation_id(), "snapshot", None, Value::Object(result), None))
    }

    /// `createWorktree(deviceId, workspaceId, key, value)`.
    pub fn create_worktree(&self, device_id: &str, workspace_id: &str, key: &str, value: &Value) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["branch", "name", "confirmedForeground"]) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The managed-worktree request is invalid.", 400));
        }
        let Some(branch) = field(&record, "branch", 500) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The managed-worktree request is invalid.", 400));
        };
        let Some(name) = field(&record, "name", 120) else {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The managed-worktree request is invalid.", 400));
        };
        require_confirmation(&record)?;
        let Some(worktrees) = self.options.worktrees.clone() else {
            return Err(HostError::service(ErrorCode::NotFound, "Managed worktrees are unavailable.", 404));
        };
        let input = Value::Object(record.clone());
        let owners = Arc::clone(&self.options.owners);
        self.execute_idempotent(device_id, "POST /git/worktrees", workspace_id, key, &input, async move {
            let owner = owners.owner(device_id);
            let workspace =
                worktrees.create(owner.as_ref(), workspace_id, &branch, &name).map_err(ActionError::Failed)?;
            let projected_branch = workspace
                .get("managedWorktree")
                .and_then(|managed| managed.get("branch"))
                .and_then(Value::as_str)
                .map(|branch| bounded(branch, 500))
                .unwrap_or_else(|| bounded(&branch, 500));
            let workspace_id_out = workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation(
                    "Created managed worktree.",
                    &[("branch", &projected_branch), ("workspaceId", &workspace_id_out)],
                ),
                None,
            ))
        })
    }

    /// `deleteManagedWorktree(deviceId, workspaceId, revision, key, value)`.
    pub fn delete_managed_worktree(
        &self,
        device_id: &str,
        workspace_id: &str,
        revision: &str,
        key: &str,
        value: &Value,
    ) -> HostResult<Value> {
        let record = Self::json_record(value)?;
        if !Self::exact_keys(&record, &["confirmedForeground"]) {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                "The managed-worktree deletion request is invalid.",
                400,
            ));
        }
        require_confirmation(&record)?;
        let Some(worktrees) = self.options.worktrees.clone() else {
            return Err(HostError::service(ErrorCode::NotFound, "Managed worktrees are unavailable.", 404));
        };
        let mut input = record.clone();
        input.insert("revision", revision.into());
        let input = Value::Object(input);
        let revision = revision.to_owned();
        let workspace_id = workspace_id.to_owned();
        let workspace_id_for_action = workspace_id.clone();
        let owners = Arc::clone(&self.options.owners);
        self.execute_idempotent(device_id, "DELETE /git/managed-worktree", &workspace_id, key, &input, async move {
            let workspace_id = workspace_id_for_action;
            let owner = owners.owner(device_id);
            let validate: ValidateWorktree = Arc::new(move |workspace: &Object| {
                let current = workspace_revision(workspace);
                assert_revision(&revision, &current).map_err(|_| {
                    HostError::Service(
                        ServiceError::new(
                            ErrorCode::RevisionConflict,
                            "The workspace changed. Refresh it before trying again.",
                            409,
                        )
                        .detail("currentRevision", current.as_str()),
                    )
                })
            });
            let result = match worktrees.remove(owner.as_ref(), &workspace_id, validate) {
                Ok(result) => result,
                Err(ActionError::Failed(error)) if error.as_service_error().message.contains("terminal process") => {
                    // The terminal drain refused before Git or workspace metadata changed: forget
                    // this admission so the same key can retry after the process exits.
                    return Err(ActionError::NotExecuted(error));
                }
                Err(error) => return Err(error),
            };
            let branch_deleted = result.get("branchDeleted").and_then(Value::as_bool).unwrap_or(false);
            Ok(Self::result_body(
                &operation_id(),
                "succeeded",
                None,
                Self::mutation(
                    if branch_deleted { "Removed managed worktree and branch." } else { "Removed managed worktree." },
                    &[("workspaceId", &workspace_id)],
                ),
                None,
            ))
        })
    }
}

/// Wakes the thread that waits in [`block_on`].
struct Unpark(std::thread::Thread);

impl std::task::Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `future` to its end on this thread, which sleeps while the ledger is being written.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(value) => return value,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

fn map_ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Contract(code) | LedgerError::Replayed(code) => {
            HostError::service(code.error_code(), "This Git request cannot be safely repeated.", 409)
        }
        LedgerError::Action(error) => error,
    }
}

impl crate::ports::GitPort for RemoteGitService {
    fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        RemoteGitService::review(self, device_id, workspace_id)
    }

    fn worktrees(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        RemoteGitService::worktrees(self, device_id, workspace_id)
    }

    fn create_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { RemoteGitService::create_worktree(self, device_id, workspace_id, key, body) })
    }

    fn delete_managed_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        revision: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            RemoteGitService::delete_managed_worktree(self, device_id, workspace_id, revision, key, body)
        })
    }

    fn diff(&self, device_id: &str, workspace_id: &str, body: &Value) -> HostResult<Value> {
        RemoteGitService::diff(self, device_id, workspace_id, body)
    }

    fn branches(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        RemoteGitService::branches(self, device_id, workspace_id)
    }

    fn checkout<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { RemoteGitService::checkout(self, device_id, workspace_id, key, body) })
    }

    fn create_branch<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { RemoteGitService::create_branch(self, device_id, workspace_id, key, body) })
    }

    fn commit<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { RemoteGitService::commit(self, device_id, workspace_id, key, body) })
    }

    fn push_capability(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        RemoteGitService::push_capability(self, device_id, workspace_id)
    }

    fn push<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> crate::util::BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { RemoteGitService::push(self, device_id, workspace_id, key, body) })
    }

    fn compare(&self, device_id: &str, workspace_id: &str, body: &Value) -> HostResult<Value> {
        RemoteGitService::compare(self, device_id, workspace_id, body)
    }

    fn comparison_diff(&self, device_id: &str, workspace_id: &str, body: &Value) -> HostResult<Value> {
        RemoteGitService::comparison_diff(self, device_id, workspace_id, body)
    }
}
