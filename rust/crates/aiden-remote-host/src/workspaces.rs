//! port-of: main/services/aiden-remote-workspaces.test.ts
//! source: main/services/aiden-remote-workspaces.ts
//!
//! A workspace as a Remote client sees it, and the phone's workspace CRUD over the app's own
//! workspace store. No local path, managed-worktree identity or Git ref beyond the branch name
//! crosses the wire; the optional Git summary never changes the revision.

use std::sync::{Arc, LazyLock};

use aiden_approvals::approval_mode::{ApprovalMode, legacy_workspace_tier};
use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use regex::Regex;

use crate::error::{HostError, HostResult, ServiceError};
use crate::operations::contract::{
    ActionError, ContractCode, IdempotencyLedger, LedgerError, OperationScope, assert_revision,
};
use crate::operations::durable::{DurableOwner, PersistLedger, execute_durable};
use crate::ports::WorkspaceManagementPort;
use crate::util::{BoxFut, b64url, bounded_value, sha256};
use crate::workspace_service::DEFAULT_WORKSPACE_ID;

/// `WORKSPACE_ID_PATTERN`.
#[allow(clippy::expect_used, reason = "an invariant held by the surrounding code (constant pattern or checked state)")]
pub static WORKSPACE_ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,128}$").expect("workspace id pattern"));

/// `IDEMPOTENCY_KEY_PATTERN`.
#[allow(clippy::expect_used, reason = "an invariant held by the surrounding code (constant pattern or checked state)")]
pub static IDEMPOTENCY_KEY_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\x21-\x7e]{16,128}$").expect("idempotency key pattern"));

/// `sel_[A-Za-z0-9_-]{43}`.
#[allow(clippy::expect_used, reason = "an invariant held by the surrounding code (constant pattern or checked state)")]
pub static SELECTION_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^sel_[A-Za-z0-9_-]{43}$").expect("selection pattern"));

/// The small Git summary a Remote workspace may carry: no paths, remotes or refs beyond the
/// branch name (`AidenRemoteWorkspaceGitSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceGitSummary {
    /// Whether the folder is a repository.
    pub is_repo: bool,
    /// The branch; absent for a detached HEAD.
    pub branch: Option<String>,
    /// Uncommitted entries.
    pub uncommitted: Option<u64>,
}

impl WorkspaceGitSummary {
    /// The wire object (`{ isRepo, branch?, uncommitted? }`).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("isRepo", self.is_repo.into());
        if self.is_repo {
            if let Some(branch) = &self.branch {
                out.insert("branch", branch.as_str().into());
            }
            if let Some(uncommitted) = self.uncommitted {
                out.insert("uncommitted", Value::from(uncommitted as i64));
            }
        }
        Value::Object(out)
    }
}

/// `gitSummaries.peek(folderPath)`: the cached summary, queuing a background refresh when due.
pub trait WorkspaceGitSummaries: Send + Sync {
    /// The cached summary for a folder, if one finished cleanly.
    fn peek(&self, folder_path: &str) -> Option<WorkspaceGitSummary>;
}

/// One browser-issued selection's claims (`AidenOpaqueHandleClaims`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedSelection {
    /// Instance the selection was issued by.
    pub instance_id: String,
    /// Device it was issued to.
    pub device_id: String,
    /// Approved root.
    pub root_id: String,
    /// Root policy revision.
    pub policy_revision: String,
    /// Canonical approved root path.
    pub canonical_root_path: String,
    /// Canonical selected path.
    pub canonical_path: String,
    /// Filesystem device.
    pub filesystem_device: String,
    /// Filesystem inode.
    pub filesystem_inode: String,
    /// Expiry.
    pub expires_at: i64,
    /// `directory` or `file`.
    pub kind: String,
}

/// `AidenRemoteWorkspaceBrowserService.consumeSelection`/`revalidateConsumedSelection`.
pub trait WorkspaceSelectionPort: Send + Sync {
    /// Consumes a `sel_` token once.
    fn consume_selection(&self, device_id: &str, selection: &str) -> HostResult<ConsumedSelection>;
    /// Re-checks a consumed selection's folder identity.
    fn revalidate_consumed_selection(
        &self,
        device_id: &str,
        claims: &ConsumedSelection,
    ) -> HostResult<ConsumedSelection>;
}

/// One environment file a clone request writes into the staged project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneFile {
    /// File name.
    pub name: String,
    /// File contents.
    pub content: String,
}

/// `WorkspaceIntakeService.clone`, reduced to what a Remote workspace creation needs.
pub trait WorkspaceClonePort: Send + Sync {
    /// Clones `url` into `selection`'s folder, writes `files`, and registers the workspace.
    fn clone_project<'a>(
        &'a self,
        device_id: &'a str,
        selection: &'a ConsumedSelection,
        url: &'a str,
        files: &'a [CloneFile],
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>>;
}

/// The app's workspace store (`createWorkspaceApplicationService`'s public methods).
///
/// Mutations that only touch `config.json` are synchronous, as the desktop store's own
/// `saveWorkspace`/`removeWorkspace` are; `create*` may touch the filesystem and are futures.
pub trait WorkspaceApplicationPort: Send + Sync {
    /// Every stored workspace, in store order.
    fn list(&self) -> HostResult<Vec<Object>>;
    /// One stored workspace.
    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>>;
    /// `application.create({ name, permission })`.
    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<Object>>;
    /// `application.createScratch()`.
    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>>;
    /// `application.createFromFolder(canonicalPath, name, { assertCurrent })`.
    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>>;
    /// `application.update(id, patch, { assertCurrent })`; `patch` carries the TS field names.
    fn update(
        &self,
        workspace_id: &str,
        patch: &Object,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object>;
    /// `application.remove(id, { assertCurrent })`.
    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()>;
}

fn invalid(code: ErrorCode, message: &str, status: u16) -> HostError {
    HostError::service(code, message, status)
}

fn not_found() -> HostError {
    invalid(ErrorCode::NotFound, "This Aiden workspace no longer exists.", 404)
}

/// `safeWorkspaceId`.
pub fn safe_workspace_id(value: &str) -> HostResult<&str> {
    if !WORKSPACE_ID_PATTERN.is_match(value) {
        return Err(invalid(ErrorCode::InvalidRequest, "The workspace identifier is invalid.", 400));
    }
    Ok(value)
}

/// `workspaceRevision(workspace)`: `rev_` + base64url SHA-256 of the stored fields.
pub fn workspace_revision(workspace: &Object) -> String {
    let mut visible = Object::new();
    visible.insert("id", workspace.get("id").cloned().unwrap_or(Value::Null));
    visible.insert("name", workspace.get("name").cloned().unwrap_or(Value::Null));
    if let Some(permission) = workspace.get("permission") {
        visible.insert("permission", permission.clone());
    }
    visible.insert("memoryEnabled", (workspace.get("memoryEnabled") != Some(&Value::Bool(false))).into());
    visible.insert("hasFolder", has_folder(workspace).into());
    visible.insert(
        "managedBranch",
        workspace.get("managedWorktree").and_then(|m| m.get("branch")).cloned().unwrap_or(Value::Null),
    );
    visible.insert("createdAt", workspace.get("createdAt").cloned().unwrap_or(Value::Null));
    visible.insert("updatedAt", workspace.get("updatedAt").cloned().unwrap_or(Value::Null));
    format!("rev_{}", b64url(&sha256(aiden_json::to_string(&Value::Object(visible)).as_bytes())))
}

fn has_folder(workspace: &Object) -> bool {
    workspace.get("folderPath").and_then(Value::as_str).is_some_and(|path| !path.is_empty())
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn display_name_from_path(value: &str) -> Option<String> {
    value.split(['/', '\\']).rfind(|part| !part.is_empty()).map(|part| bounded(part, 120))
}

fn iso(workspace: &Object, key: &str) -> String {
    workspace
        .get(key)
        .and_then(Value::as_f64)
        .and_then(|ms| aiden_remote_proto::time::iso_millis(js_int(ms)))
        .unwrap_or_default()
}

/// `new Date(ms).toISOString()`'s input: whole milliseconds (dates built from stored numbers).
fn js_int(ms: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation, reason = "stored date milliseconds are whole numbers")]
    {
        ms.trunc() as i64
    }
}

/// `projectAidenRemoteWorkspace(workspace, globalMode, git?)`.
pub fn project_workspace(workspace: &Object, global: ApprovalMode, git: Option<&WorkspaceGitSummary>) -> Value {
    let mut out = Object::new();
    out.insert("id", workspace.get("id").cloned().unwrap_or(Value::Null));
    out.insert("name", workspace.get("name").cloned().unwrap_or(Value::Null));
    out.insert("permission", legacy_workspace_tier(&Value::Object(workspace.clone()), global).into());
    out.insert("memoryEnabled", (workspace.get("memoryEnabled") != Some(&Value::Bool(false))).into());
    out.insert("hasFolder", has_folder(workspace).into());
    let managed = workspace.get("managedWorktree").and_then(Value::as_object);
    out.insert("isManagedWorktree", managed.is_some().into());
    if workspace.get("noWorkspace") == Some(&Value::Bool(true)) {
        out.insert("noWorkspace", true.into());
    }
    if let Some(branch) = managed.and_then(|m| m.get("branch")).and_then(Value::as_str).filter(|b| !b.is_empty()) {
        out.insert("branchName", bounded(branch, 255).into());
    }
    if let Some(name) =
        managed.and_then(|m| m.get("repositoryPath")).and_then(Value::as_str).and_then(display_name_from_path)
    {
        out.insert("repositoryName", name.into());
    }
    if let Some(git) = git {
        out.insert("git", git.to_value());
    }
    out.insert("createdAt", iso(workspace, "createdAt").into());
    out.insert("updatedAt", iso(workspace, "updatedAt").into());
    out.insert("revision", workspace_revision(workspace).into());
    Value::Object(out)
}

/// A parsed `POST /workspaces` body.
#[derive(Debug, Clone, PartialEq)]
pub enum CreateWorkspace {
    /// `{ mode: "folderless", name }`.
    Folderless {
        /// Trimmed name.
        name: String,
    },
    /// `{ mode: "scratch" }`.
    Scratch,
    /// `{ mode: "selected-folder", selection, name? }`.
    SelectedFolder {
        /// The browser-issued selection token.
        selection: String,
        /// Trimmed name.
        name: Option<String>,
    },
    /// `{ mode: "clone", selection, url, files }`.
    Clone {
        /// The browser-issued selection token.
        selection: String,
        /// The repository URL.
        url: String,
        /// Environment files.
        files: Vec<CloneFile>,
    },
}

impl CreateWorkspace {
    /// The parsed shape the ledger digests (TS digests the `parsed` object).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        match self {
            Self::Folderless { name } => {
                out.insert("mode", "folderless".into());
                out.insert("name", name.as_str().into());
            }
            Self::Scratch => {
                out.insert("mode", "scratch".into());
            }
            Self::SelectedFolder { selection, name } => {
                out.insert("mode", "selected-folder".into());
                out.insert("selection", selection.as_str().into());
                if let Some(name) = name {
                    out.insert("name", name.as_str().into());
                }
            }
            Self::Clone { selection, url, files } => {
                out.insert("mode", "clone".into());
                out.insert("selection", selection.as_str().into());
                out.insert("url", url.as_str().into());
                let files = files
                    .iter()
                    .map(|file| {
                        let mut object = Object::new();
                        object.insert("name", file.name.as_str().into());
                        object.insert("content", file.content.as_str().into());
                        Value::Object(object)
                    })
                    .collect();
                out.insert("files", Value::Array(files));
            }
        }
        Value::Object(out)
    }
}

fn bad_creation(message: &str) -> HostError {
    invalid(ErrorCode::InvalidRequest, message, 400)
}

/// `parseCreate`.
pub fn parse_create(value: &Value) -> HostResult<CreateWorkspace> {
    let Some(record) = value.as_object() else {
        return Err(bad_creation("The workspace creation request is invalid."));
    };
    let Some(mode) = record.get("mode").and_then(Value::as_str) else {
        return Err(bad_creation("The workspace creation request is invalid."));
    };
    match mode {
        "clone" => parse_clone(record),
        "folderless" => {
            if !has_exact_keys(record, ["mode", "name"], []) || !bounded_value(record.get("name"), 120) {
                return Err(bad_creation("A folderless workspace requires a valid name."));
            }
            let name = record.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            Ok(CreateWorkspace::Folderless { name })
        }
        "scratch" => {
            if !has_exact_keys(record, ["mode"], []) {
                return Err(bad_creation("The scratch workspace request is invalid."));
            }
            Ok(CreateWorkspace::Scratch)
        }
        "selected-folder" => {
            let selection = record.get("selection").and_then(Value::as_str);
            if !has_exact_keys(record, ["mode", "selection"], ["name"])
                || !selection.is_some_and(|value| SELECTION_PATTERN.is_match(value))
                || (record.get("name").is_some() && !bounded_value(record.get("name"), 120))
            {
                return Err(bad_creation("The selected-folder workspace request is invalid."));
            }
            Ok(CreateWorkspace::SelectedFolder {
                selection: selection.unwrap_or_default().to_owned(),
                name: record.get("name").and_then(Value::as_str).map(|name| name.trim().to_owned()),
            })
        }
        _ => Err(bad_creation("The workspace creation mode is invalid.")),
    }
}

/// `parsePeerProjectClone` (`renderer/shared/peer-project-clone.ts`): every failure is the
/// route's one invalid-clone error, as `parseCreate` maps them. Only root-level `.env*` /
/// `.dev.vars*` files, at most 16 of them, 128 KiB each and 512 KiB together, no case-insensitive
/// duplicate names and no NUL in content; the URL must be a credential-free HTTPS or SSH remote.
fn parse_clone(record: &Object) -> HostResult<CreateWorkspace> {
    use crate::peer_project_file_io::{
        PEER_PROJECT_FILE_MAX_BYTES, PEER_PROJECT_FILES_MAX_BYTES, PEER_PROJECT_FILES_MAX_COUNT,
        is_peer_project_environment_file,
    };
    let invalid_clone = || bad_creation("The project clone or environment file selection is invalid.");
    if !has_exact_keys(record, ["mode", "selection", "url", "files"], []) {
        return Err(invalid_clone());
    }
    let selection = record.get("selection").and_then(Value::as_str).ok_or_else(invalid_clone)?;
    if !SELECTION_PATTERN.is_match(selection) {
        return Err(invalid_clone());
    }
    let Some(Value::Array(items)) = record.get("files") else {
        return Err(invalid_clone());
    };
    if items.len() > PEER_PROJECT_FILES_MAX_COUNT {
        return Err(invalid_clone());
    }
    let url = record.get("url").and_then(Value::as_str).and_then(parse_clone_url).ok_or_else(invalid_clone)?;
    let mut names = std::collections::HashSet::new();
    let mut bytes = 0usize;
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        let file = item.as_object().ok_or_else(invalid_clone)?;
        if file.keys().any(|key| key != "name" && key != "content") {
            return Err(invalid_clone());
        }
        let name = file.get("name").and_then(Value::as_str).ok_or_else(invalid_clone)?;
        if !is_peer_project_environment_file(name) || names.contains(&name.to_lowercase()) {
            return Err(invalid_clone());
        }
        let content = file.get("content").and_then(Value::as_str).ok_or_else(invalid_clone)?;
        if content.contains('\0') {
            return Err(invalid_clone());
        }
        bytes += content.len();
        if content.len() > PEER_PROJECT_FILE_MAX_BYTES || bytes > PEER_PROJECT_FILES_MAX_BYTES {
            return Err(invalid_clone());
        }
        names.insert(name.to_lowercase());
        files.push(CloneFile { name: name.to_owned(), content: content.to_owned() });
    }
    Ok(CreateWorkspace::Clone { selection: selection.to_owned(), url, files })
}

/// A parsed `PATCH /workspaces/{id}` body.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspacePatch {
    /// New name.
    pub name: Option<String>,
    /// New access tier.
    pub permission: Option<String>,
    /// Memory enabled.
    pub memory_enabled: Option<bool>,
    /// Set the workspace's own mode to Ask.
    pub approval_mode: Option<ApprovalMode>,
    /// Clear the workspace's Mac grants.
    pub clear_mac_grants: bool,
}

/// `parsePatch`.
pub fn parse_patch(value: &Value) -> HostResult<WorkspacePatch> {
    let confirmation = || {
        invalid(
            ErrorCode::PermissionConfirmationRequired,
            "Workspace changes require an explicit foreground confirmation.",
            409,
        )
    };
    let record = value.as_object().ok_or_else(confirmation)?;
    let name_present = record.get("name").is_some();
    let permission_present = record.get("permission").is_some();
    let memory_present = record.get("memoryEnabled").is_some();
    if !has_exact_keys(record, ["confirmedForeground"], ["name", "permission", "memoryEnabled"])
        || record.get("confirmedForeground") != Some(&Value::Bool(true))
        || (!name_present && !permission_present && !memory_present)
        || (name_present && !bounded_value(record.get("name"), 120))
        || (permission_present
            && !record
                .get("permission")
                .and_then(Value::as_str)
                .is_some_and(|permission| matches!(permission, "full" | "ask" | "none")))
        || (memory_present && record.get("memoryEnabled").and_then(Value::as_bool).is_none())
    {
        return Err(confirmation());
    }
    let permission = record.get("permission").and_then(Value::as_str).map(str::to_owned);
    Ok(WorkspacePatch {
        name: record.get("name").and_then(Value::as_str).map(|name| name.trim().to_owned()),
        permission: permission.clone(),
        memory_enabled: record.get("memoryEnabled").and_then(Value::as_bool),
        approval_mode: (permission.as_deref() == Some("ask")).then_some(ApprovalMode::Ask),
        clear_mac_grants: permission.as_deref() == Some("ask"),
    })
}

/// The patch as the application service's `Workspace` update shape, TS key order.
pub fn patch_to_application(patch: &WorkspacePatch) -> Object {
    let mut out = Object::new();
    if let Some(name) = &patch.name {
        out.insert("name", name.as_str().into());
    }
    if let Some(permission) = &patch.permission {
        out.insert("permission", permission.as_str().into());
    }
    if let Some(memory) = patch.memory_enabled {
        out.insert("memoryEnabled", memory.into());
    }
    if let Some(mode) = patch.approval_mode {
        out.insert("approvalMode", mode.as_str().into());
    }
    if patch.clear_mac_grants {
        out.insert("macGrants", Object::new().into());
    }
    out
}

fn map_operation_error(error: LedgerError, current_revision: Option<&str>) -> HostError {
    match error {
        LedgerError::Contract(ContractCode::RevisionConflict)
        | LedgerError::Replayed(ContractCode::RevisionConflict) => {
            let mut service = ServiceError::new(
                ErrorCode::RevisionConflict,
                "The workspace changed. Refresh it before trying again.",
                409,
            );
            if let Some(revision) = current_revision {
                service = service.detail("currentRevision", revision);
            }
            HostError::Service(service)
        }
        LedgerError::Contract(ContractCode::IdempotencyCapacity)
        | LedgerError::Replayed(ContractCode::IdempotencyCapacity) => HostError::Service(
            ServiceError::new(ErrorCode::IdempotencyCapacity, "This workspace request cannot be safely repeated.", 429)
                .retryable(),
        ),
        LedgerError::Contract(code) | LedgerError::Replayed(code) => {
            HostError::service(code.error_code(), "This workspace request cannot be safely repeated.", 409)
        }
        LedgerError::Action(error) => error,
    }
}

fn map_contract(code: ContractCode, current_revision: &str) -> HostError {
    map_operation_error(LedgerError::Contract(code), Some(current_revision))
}

/// `filterRemoteVisibleWorkspaces(workspaces, listChats)`: leaves out No workspace folders that hold
/// only temporary chats. The chats are read at most once, and not at all without such a folder.
pub fn filter_remote_visible_workspaces<E>(
    workspaces: &[Object],
    list_chats: impl FnOnce() -> Result<Vec<Object>, E>,
) -> Result<Vec<Object>, E> {
    fn candidate(workspace: &Object) -> Option<&str> {
        let id = workspace.get("id").and_then(Value::as_str)?;
        (workspace.get("noWorkspace") == Some(&Value::Bool(true)) && id != DEFAULT_WORKSPACE_ID).then_some(id)
    }
    if !workspaces.iter().any(|workspace| candidate(workspace).is_some()) {
        return Ok(workspaces.to_vec());
    }
    // Workspace id → every chat seen in it is temporary.
    let mut temporary_only: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    for chat in list_chats()? {
        let workspace_id = chat.get("workspaceId").and_then(Value::as_str).filter(|id| !id.is_empty());
        let temporary = chat.get("ephemeral") == Some(&Value::Bool(true));
        temporary_only
            .entry(workspace_id.unwrap_or(DEFAULT_WORKSPACE_ID).to_owned())
            .and_modify(|only| *only &= temporary)
            .or_insert(temporary);
    }
    let hidden = |workspace: &Object| candidate(workspace).is_some_and(|id| temporary_only.get(id) == Some(&true));
    Ok(workspaces.iter().filter(|workspace| !hidden(workspace)).cloned().collect())
}

/// `RemoteWorkspaceService` options.
pub struct WorkspaceServiceOptions {
    /// The app's workspace store.
    pub application: Arc<dyn WorkspaceApplicationPort>,
    /// The folder browser's selection consumer; absent on a host without browsing.
    pub selection: Option<Arc<dyn WorkspaceSelectionPort>>,
    /// The app's project clone; absent means cloning is unavailable.
    pub clone: Option<Arc<dyn WorkspaceClonePort>>,
    /// The durable idempotency ledger.
    pub idempotency: IdempotencyLedger,
    /// Where the ledger snapshot goes; absent runs the in-memory ledger.
    pub persist_idempotency: Option<PersistLedger>,
    /// The global approval mode the projected access tier reads under.
    pub approval_mode: Arc<dyn Fn() -> ApprovalMode + Send + Sync>,
    /// Notifies the app that a workspace changed.
    pub notify_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Cached Git summaries; absent means workspaces carry no summary.
    pub git_summaries: Option<Arc<dyn WorkspaceGitSummaries>>,
    /// Hides local-only workspaces (a floating chat's private folder).
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub is_workspace_hidden: Option<Arc<dyn Fn(&Object) -> bool + Send + Sync>>,
    /// Batch visibility filter, so `list` avoids N+1 lookups.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub filter_visible_workspaces: Option<Arc<dyn Fn(&[Object]) -> Vec<Object> + Send + Sync>>,
    /// Whether the host can clone a project (`supportsClone`).
    pub supports_clone: bool,
    /// The app's workspace watcher: sees a Remote create and a Remote removal.
    pub lifecycle: Option<Arc<dyn WorkspaceLifecycle>>,
}

/// What the app does when a paired device registers or removes a workspace (its Git watcher and
/// per-workspace caches). Defaulted to nothing so a headless host needs no watcher.
pub trait WorkspaceLifecycle: Send + Sync {
    /// `gitWatcher.observe(workspaceId, folderPath)`.
    fn registered(&self, _workspace_id: &str, _folder_path: &str) {}
    /// `gitWatcher.close(workspaceId)`.
    fn removed(&self, _workspace_id: &str) {}
}

/// `AidenRemoteWorkspaceService`: the phone projection and CRUD over the app's workspace store.
pub struct RemoteWorkspaceService {
    options: WorkspaceServiceOptions,
    durable: DurableOwner,
}

impl RemoteWorkspaceService {
    /// A service over the app's workspace store.
    pub fn new(options: WorkspaceServiceOptions) -> Self {
        let durable = DurableOwner::new(
            options.idempotency.clone(),
            options.persist_idempotency.clone(),
            "Aiden could not durably prepare this workspace request.",
            "The workspace change may have completed, but Aiden could not durably record its outcome.",
        );
        Self { options, durable }
    }

    /// `supportsClone`.
    pub fn supports_clone(&self) -> bool {
        self.options.supports_clone && self.options.clone.is_some()
    }

    fn global_mode(&self) -> ApprovalMode {
        (self.options.approval_mode)()
    }

    fn git_summary(&self, workspace: &Object) -> Option<WorkspaceGitSummary> {
        if !has_folder(workspace) || workspace.get("noWorkspace") == Some(&Value::Bool(true)) {
            return None;
        }
        let folder = workspace.get("folderPath").and_then(Value::as_str)?;
        self.options.git_summaries.as_ref()?.peek(folder)
    }

    fn project(&self, workspace: &Object, git: bool) -> Value {
        let summary = if git { self.git_summary(workspace) } else { None };
        project_workspace(workspace, self.global_mode(), summary.as_ref())
    }

    fn hidden(&self, workspace: &Object) -> bool {
        self.options.is_workspace_hidden.as_ref().is_some_and(|hidden| hidden(workspace))
    }

    /// `list({ git })`: the visible workspace projections.
    pub fn list(&self, git: bool) -> HostResult<Vec<Value>> {
        let workspaces = self.options.application.list()?;
        let visible = if let Some(filter) = &self.options.filter_visible_workspaces {
            filter(&workspaces)
        } else if self.options.is_workspace_hidden.is_some() {
            workspaces.into_iter().filter(|workspace| !self.hidden(workspace)).collect()
        } else {
            workspaces
        };
        Ok(visible.iter().map(|workspace| self.project(workspace, git)).collect())
    }

    /// `list()` as the route body: `{ workspaces }`.
    pub fn list_body(&self, git: bool) -> HostResult<Value> {
        let mut out = Object::new();
        out.insert("workspaces", Value::Array(self.list(git)?));
        Ok(Value::Object(out))
    }

    /// `get(workspaceId)`.
    pub fn get(&self, workspace_id: &str) -> HostResult<Value> {
        let id = safe_workspace_id(workspace_id)?;
        let workspace = self.options.application.get(id)?.ok_or_else(not_found)?;
        if self.hidden(&workspace) {
            return Err(not_found());
        }
        Ok(self.project(&workspace, true))
    }

    /// `create(deviceId, idempotencyKey, input, signal)`.
    pub async fn create(
        &self,
        device_id: &str,
        idempotency_key: &str,
        input: &Value,
        aborted: &(dyn Fn() -> bool + Send + Sync),
    ) -> HostResult<Value> {
        if !IDEMPOTENCY_KEY_PATTERN.is_match(idempotency_key) {
            return Err(invalid(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let parsed = parse_create(input)?;
        let scope = OperationScope::new(device_id, "POST /workspaces", "workspace-registry", idempotency_key);
        let digest_input = parsed.to_value();
        let outcome = execute_durable(&self.durable, &scope, &digest_input, async {
            let workspace = self.run_create(device_id, &parsed, aborted).await?;
            if let Some(lifecycle) = &self.options.lifecycle
                && let (Some(id), Some(folder)) =
                    (workspace.get("id").and_then(Value::as_str), workspace.get("folderPath").and_then(Value::as_str))
            {
                lifecycle.registered(id, folder);
            }
            if let Some(notify) = &self.options.notify_changed {
                notify();
            }
            Ok(self.project(&workspace, false))
        })
        .await;
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => Err(match error {
                LedgerError::Action(error) => error,
                other => map_operation_error(other, None),
            }),
        }
    }

    async fn run_create(
        &self,
        device_id: &str,
        parsed: &CreateWorkspace,
        aborted: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Object, ActionError> {
        let failed = ActionError::Failed;
        match parsed {
            CreateWorkspace::Folderless { name } => self.options.application.create(name, "ask").await.map_err(failed),
            CreateWorkspace::Scratch => self.options.application.create_scratch().await.map_err(failed),
            CreateWorkspace::SelectedFolder { selection, name } => {
                let browser = self.options.selection.as_ref().ok_or_else(|| {
                    failed(invalid(
                        ErrorCode::WorkspaceUnavailable,
                        "This approved folder is no longer available for remote browsing.",
                        409,
                    ))
                })?;
                let consumed = browser.consume_selection(device_id, selection).map_err(failed)?;
                let assert_current = |identity: &Object| -> HostResult<()> {
                    let current = browser.revalidate_consumed_selection(device_id, &consumed)?;
                    if identity.get("canonicalPath").and_then(Value::as_str) != Some(current.canonical_path.as_str())
                        || identity.get("filesystemDevice").and_then(Value::as_str)
                            != Some(current.filesystem_device.as_str())
                        || identity.get("filesystemInode").and_then(Value::as_str)
                            != Some(current.filesystem_inode.as_str())
                    {
                        return Err(invalid(
                            ErrorCode::FilesystemIdentityChanged,
                            "The selected folder changed before Aiden could register it.",
                            409,
                        ));
                    }
                    Ok(())
                };
                match self
                    .options
                    .application
                    .create_from_folder(&consumed.canonical_path, name.as_deref(), &assert_current)
                    .await
                {
                    Ok(workspace) => Ok(workspace),
                    Err(error) if error.to_string().contains("already registered") => Err(failed(invalid(
                        ErrorCode::AlreadyExists,
                        "That folder is already registered as an Aiden workspace.",
                        409,
                    ))),
                    Err(error) => Err(failed(error)),
                }
            }
            CreateWorkspace::Clone { selection, url, files } => {
                let Some(browser) = self.options.selection.as_ref() else {
                    return Err(failed(invalid(
                        ErrorCode::NotFound,
                        "Project cloning is not available on this computer.",
                        404,
                    )));
                };
                let Some(clone) = self.options.clone.as_ref() else {
                    return Err(failed(invalid(
                        ErrorCode::NotFound,
                        "Project cloning is not available on this computer.",
                        404,
                    )));
                };
                // A folder selection works once: a phone that already left must not use it up.
                if aborted() {
                    return Err(ActionError::NotExecuted(invalid(
                        ErrorCode::InvalidRequest,
                        "Project clone was stopped. Check the computer's project list before trying again.",
                        400,
                    )));
                }
                let consumed = browser.consume_selection(device_id, selection).map_err(failed)?;
                let parsed_url = parse_clone_url(url).ok_or_else(|| {
                    failed(invalid(ErrorCode::InvalidRequest, "The repository remote is invalid.", 400))
                })?;
                if aborted() {
                    return Err(ActionError::NotExecuted(invalid(
                        ErrorCode::OperationStale,
                        "Project clone was stopped. Check the computer's project list before trying again.",
                        409,
                    )));
                }
                let value =
                    clone.clone_project(device_id, &consumed, &parsed_url, files, aborted).await.map_err(failed)?;
                value
                    .as_object()
                    .cloned()
                    .ok_or_else(|| failed(HostError::msg("The project clone did not return a workspace.")))
            }
        }
    }

    /// `update(workspaceId, expectedRevision, input)`.
    pub fn update(&self, workspace_id: &str, expected_revision: &str, input: &Value) -> HostResult<Value> {
        let id = safe_workspace_id(workspace_id)?.to_owned();
        let current = self.options.application.get(&id)?.ok_or_else(not_found)?;
        if self.hidden(&current) {
            return Err(not_found());
        }
        let current_revision = workspace_revision(&current);
        assert_revision(expected_revision, &current_revision).map_err(|code| map_contract(code, &current_revision))?;
        let patch = parse_patch(input)?;
        let application_patch = patch_to_application(&patch);
        let assert_current = |workspace: &Object| -> HostResult<()> {
            let revision = workspace_revision(workspace);
            assert_revision(expected_revision, &revision).map_err(|code| map_contract(code, &revision))
        };
        let updated = self.options.application.update(&id, &application_patch, &assert_current)?;
        if let Some(notify) = &self.options.notify_changed {
            notify();
        }
        Ok(self.project(&updated, true))
    }

    /// `remove(workspaceId, expectedRevision)`.
    pub fn remove(&self, workspace_id: &str, expected_revision: &str) -> HostResult<()> {
        let id = safe_workspace_id(workspace_id)?.to_owned();
        let current = self.options.application.get(&id)?.ok_or_else(not_found)?;
        if self.hidden(&current) {
            return Err(not_found());
        }
        let current_revision = workspace_revision(&current);
        assert_revision(expected_revision, &current_revision).map_err(|code| map_contract(code, &current_revision))?;
        let assert_current = |workspace: &Object| -> HostResult<()> {
            let revision = workspace_revision(workspace);
            assert_revision(expected_revision, &revision).map_err(|code| map_contract(code, &revision))
        };
        match self.options.application.remove(&id, &assert_current) {
            Ok(()) => {}
            Err(error) => {
                let message = error.to_string();
                if message.contains("managed worktree") || message.contains("Delete worktree") {
                    return Err(invalid(
                        ErrorCode::WorkspaceUnavailable,
                        "Managed worktrees must be removed through Aiden's worktree workflow.",
                        409,
                    ));
                }
                return Err(error);
            }
        }
        if let Some(lifecycle) = &self.options.lifecycle {
            lifecycle.removed(&id);
        }
        if let Some(notify) = &self.options.notify_changed {
            notify();
        }
        Ok(())
    }
}

impl WorkspaceManagementPort for RemoteWorkspaceService {
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.create(device_id, key, body, aborted))
    }

    fn update(&self, workspace_id: &str, revision: &str, body: &Value) -> HostResult<Value> {
        self.update(workspace_id, revision, body)
    }

    fn supports_clone(&self) -> bool {
        RemoteWorkspaceService::supports_clone(self)
    }

    fn remove(&self, workspace_id: &str, revision: &str) -> HostResult<()> {
        self.remove(workspace_id, revision)
    }
}

/// `parseCloneUrl`'s accepted shape, reduced to the URL the clone runs with (https/ssh git
/// remotes with a repository name; a local path is refused here just as the app's intake does).
pub fn parse_clone_url(value: &str) -> Option<String> {
    let typed = value.trim();
    if typed.is_empty() || typed.chars().count() > 2_048 {
        return None;
    }
    if typed.chars().any(|c| c.is_whitespace() || (c as u32) <= 0x1f || c as u32 == 0x7f) {
        return None;
    }
    if typed.starts_with('-') || typed.contains("::") {
        return None;
    }

    let safe_repo_name = |raw: &str| -> Option<String> {
        let name = if raw.len() >= 4 && raw[raw.len() - 4..].eq_ignore_ascii_case(".git") {
            &raw[..raw.len() - 4]
        } else {
            raw
        };
        if name.is_empty()
            || name.starts_with('.')
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
        Some(name.to_owned())
    };
    let is_valid_host = |host: &str| -> bool {
        if host.is_empty() || host.starts_with('-') {
            return false;
        }
        if host.starts_with('[') && host.ends_with(']') && host.len() > 2 {
            return host[1..host.len() - 1].bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
        }
        host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    };
    let has_unsafe_path_segment = |pathname: &str| pathname.split('/').any(|seg| seg == ".." || seg.starts_with('-'));
    let repo_name_from_path = |pathname: &str| -> Option<String> {
        let last = pathname.split('/').rfind(|s| !s.is_empty())?;
        safe_repo_name(last)
    };

    // GitHub shorthand: owner/repo
    if !typed.contains(':') && !typed.contains('@') {
        let mut parts = typed.split('/');
        if let (Some(owner), Some(raw_repo), None) = (parts.next(), parts.next(), parts.next()) {
            let owner_ok = (1..=39).contains(&owner.len())
                && owner.as_bytes()[0].is_ascii_alphanumeric()
                && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if owner_ok && let Some(repo) = safe_repo_name(raw_repo) {
                return Some(format!("https://github.com/{owner}/{repo}.git"));
            }
            return None;
        }
    }

    // Scheme URLs: only https:// and ssh://
    if let Some(idx) = typed.find("://") {
        let scheme = &typed[..idx];
        let valid_scheme_syntax = !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
        if valid_scheme_syntax {
            let lower = scheme.to_ascii_lowercase();
            if lower != "https" && lower != "ssh" {
                return None;
            }
            let after_scheme = &typed[idx + 3..];
            if after_scheme.contains('?') || after_scheme.contains('#') {
                return None;
            }
            let (authority, path) = match after_scheme.find('/') {
                Some(slash) => (&after_scheme[..slash], &after_scheme[slash..]),
                None => (after_scheme, ""),
            };
            let (userinfo, hostport) = match authority.rsplit_once('@') {
                Some((u, hp)) => (Some(u), hp),
                None => (None, authority),
            };
            if let Some(u) = userinfo {
                if lower == "https" {
                    return None;
                }
                if u.contains(':') || u.starts_with('-') {
                    return None;
                }
            }
            let (host, port_opt) = if hostport.starts_with('[') {
                let end = hostport.find(']')?;
                let h = &hostport[..=end];
                let rest = &hostport[end + 1..];
                if rest.is_empty() {
                    (h, None)
                } else {
                    let p = rest.strip_prefix(':')?;
                    (h, Some(p))
                }
            } else if let Some((h, p)) = hostport.rsplit_once(':') {
                (h, Some(p))
            } else {
                (hostport, None)
            };
            if let Some(port) = port_opt
                && (port.is_empty() || port.parse::<u16>().is_err())
            {
                return None;
            }
            if !is_valid_host(host) || has_unsafe_path_segment(path) {
                return None;
            }
            repo_name_from_path(path)?;
            let normalized_host = host.to_ascii_lowercase();
            let port_suffix = match (lower.as_str(), port_opt) {
                ("https", Some("443")) | ("ssh", Some("22")) | (_, None) => String::new(),
                (_, Some(p)) => format!(":{p}"),
            };
            let user_prefix = userinfo.map(|u| format!("{u}@")).unwrap_or_default();
            return Some(format!("{lower}://{user_prefix}{normalized_host}{port_suffix}{path}"));
        }
    }

    // SCP-like: user@host:path
    if let Some((user, rest)) = typed.split_once('@')
        && !user.is_empty()
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && let Some((host, repo_path)) = rest.split_once(':')
        && !host.contains('/')
        && is_valid_host(host)
        && !repo_path.is_empty()
        && repo_path.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'/' | b'-'))
        && !has_unsafe_path_segment(repo_path)
    {
        repo_name_from_path(repo_path)?;
        return Some(typed.to_owned());
    }

    None
}
