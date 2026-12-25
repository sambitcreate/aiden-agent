//! port-of: main/services/aiden-remote-files.test.ts
//! source: main/services/aiden-remote-files.ts, aiden-remote-file-helpers.ts
//!
//! Workspace Files as a Remote client sees them: a snapshot index of opaque `file_` handles, a
//! lazy approved-root-confined folder page with `cur_` continuation cursors, and version-checked
//! reads and saves. Every handle is bound to the device, workspace, root policy revision and
//! filesystem identity it was issued under; a replaced folder, a multiply-linked file or a
//! swapped ancestor fails closed instead of authorizing something the phone never saw.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource as _;
use aiden_remote_proto::ErrorCode;
use aiden_worktrees::file_io::{
    ConfinedRead, ManagedWorktreeFileIoCode, ManagedWorktreeRootIdentity, capture_managed_worktree_root_identity,
    edit_confined_file, read_confined_file,
};

use crate::error::{HostError, HostResult};
use crate::handles::{
    FileStat, FilesystemIdentity, HandleClaims, HandleCode, HandleError, HandleFilesystem, HandleKind, HandleResource,
    HandleStore, IssueOptions, ResolveOptions, inspect_filesystem_identity, rebind_file_handle_to_saved_file,
};
use crate::workspace_files::{
    FileIdentity, METADATA_CONCURRENCY, MetadataSlot, WorkspaceFileEntry, WorkspaceFileError,
    WorkspaceFileIndexOptions, WorkspaceFileWriteOptions, WorkspaceFileWriteTarget, decode_workspace_file_text,
    has_workspace_git_segment, list_workspace_directory, list_workspace_files_with, map_snapshot_write_error,
    read_workspace_file, write_workspace_file_installing,
};
use crate::workspaces::workspace_revision;

/// `FILE_HANDLE_TTL_MS`.
pub const FILE_HANDLE_TTL_MS: i64 = 10 * 60_000;
/// `MAX_DISPLAY_PATH_LENGTH`.
pub const MAX_DISPLAY_PATH_LENGTH: usize = 4_096;
/// `MAX_WIRE_FILE_SIZE`.
pub const MAX_WIRE_FILE_SIZE: u64 = 5 * 1_048_576;
/// `REMOTE_PROTECTED_FILE_WRITE_MESSAGE`.
pub const REMOTE_PROTECTED_FILE_WRITE_MESSAGE: &str =
    "Hook, agent, and Git configuration files can only be edited directly on your computer.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `AidenRemoteFileScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileScope {
    /// A Bot's files.
    Bot,
    /// A workspace's files.
    Workspace,
}

/// `languageFor`: the language shown beside a file name.
pub fn language_for(entry: &WorkspaceFileEntry) -> Option<&'static str> {
    if entry.kind != crate::workspace_files::WorkspaceFileKind::File {
        return None;
    }
    let extension = entry.name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase())?;
    Some(match extension.as_str() {
        "c" => "C",
        "cc" | "cpp" => "C++",
        "css" => "CSS",
        "go" => "Go",
        "h" => "C Header",
        "html" => "HTML",
        "java" => "Java",
        "js" | "mjs" => "JavaScript",
        "json" => "JSON",
        "jsx" => "JSX",
        "kt" => "Kotlin",
        "md" => "Markdown",
        "py" => "Python",
        "rb" => "Ruby",
        "rs" => "Rust",
        "sh" => "Shell",
        "swift" => "Swift",
        "ts" => "TypeScript",
        "tsx" => "TSX",
        "yaml" | "yml" => "YAML",
        _ => return None,
    })
}

/// `safeDisplayPath`: a bounded, relative, control-free display path.
pub fn safe_display_path(value: &str, scope: FileScope) -> HostResult<String> {
    let invalid = value.is_empty()
        || value.chars().count() > MAX_DISPLAY_PATH_LENGTH
        || Path::new(value).is_absolute()
        || value.split('/').any(|part| part == "..")
        || value.chars().any(|character| (character as u32) <= 0x1f || character as u32 == 0x7f);
    if invalid {
        return Err(HostError::service(
            ErrorCode::WorkspaceUnavailable,
            match scope {
                FileScope::Bot => "A Bot file could not be projected safely.",
                FileScope::Workspace => "A workspace file could not be projected safely.",
            },
            409,
        ));
    }
    Ok(value.to_owned())
}

/// `parseWrite`: exactly `{ content, expectedVersion }`, 1.5 MB, lowercase sha256.
pub fn parse_write(value: &Value) -> HostResult<(String, String)> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The file save request is invalid.", 400);
    let Some(record) = value.as_object() else { return Err(invalid()) };
    if record.len() != 2 {
        return Err(invalid());
    }
    let content = record.get("content").and_then(Value::as_str).ok_or_else(invalid)?;
    let version = record.get("expectedVersion").and_then(Value::as_str).ok_or_else(invalid)?;
    if content.len() > 1_500_000
        || version.len() != 64
        || !version.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid());
    }
    Ok((content.to_owned(), version.to_owned()))
}

/// `projectedFileEntry`.
pub fn projected_file_entry(id: &str, display_path: &str, entry: &WorkspaceFileEntry) -> Value {
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("displayPath", display_path.into());
    let name: String = entry.name.chars().take(255).collect();
    out.insert("name", name.as_str().into());
    out.insert("kind", entry.kind.as_str().into());
    if let Some(size) = entry.size.filter(|size| *size <= MAX_WIRE_FILE_SIZE) {
        out.insert("size", (size as f64).into());
    }
    if let Some(language) = language_for(entry) {
        out.insert("language", language.into());
    }
    Value::Object(out)
}

/// `projectedFileIndex`.
pub fn projected_file_index(snapshot_id: &str, entries: Vec<Value>, truncated: bool) -> Value {
    let mut out = Object::new();
    out.insert("snapshotId", snapshot_id.into());
    out.insert("entries", Value::Array(entries));
    out.insert("truncated", truncated.into());
    out.insert("maxEntries", (crate::workspace_files::MAX_INDEX_ENTRIES as f64).into());
    out.insert("maxDepth", (crate::workspace_files::MAX_INDEX_DEPTH as f64).into());
    Value::Object(out)
}

/// `projectedDocument`.
pub fn projected_document(
    file_id: &str,
    display_path: &str,
    document: &crate::workspace_files::WorkspaceFileDocument,
) -> Value {
    let mut out = Object::new();
    out.insert("id", file_id.into());
    out.insert("displayPath", display_path.into());
    out.insert("content", document.content.as_str().into());
    out.insert("version", document.version.as_str().into());
    out.insert("truncated", false.into());
    if let Some(warning) = &document.warning {
        let bounded: String = warning.chars().take(500).collect();
        out.insert("warning", bounded.as_str().into());
    }
    Value::Object(out)
}

/// `isRemoteWritableTarget`: no `.git` segment and no protected agent config.
pub fn is_remote_writable_target(candidates: &[&str]) -> bool {
    !candidates.iter().any(|candidate| {
        has_workspace_git_segment(candidate) || aiden_tools::coding::is_protected_agent_config_path(candidate)
    })
}

/// `assertRemoteMayWriteTarget`.
pub fn assert_remote_may_write_target(candidates: &[&str]) -> HostResult<()> {
    if !is_remote_writable_target(candidates) {
        return Err(HostError::service(ErrorCode::CapabilityDenied, REMOTE_PROTECTED_FILE_WRITE_MESSAGE, 403));
    }
    Ok(())
}

/// `AidenRemoteWorkspaceOwner`: one device's workspace operations.
#[derive(Default)]
pub struct WorkspaceOwner {
    destroyed: AtomicBool,
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    listeners: Arc<Mutex<HashMap<u64, Arc<dyn Fn() + Send + Sync>>>>,
    next_listener: AtomicU64,
}

impl WorkspaceOwner {
    /// `isDestroyed()`.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn destroy(&self) {
        if self.destroyed.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> =
            lock(&self.listeners).drain().map(|(_, listener)| listener).collect();
        for listener in listeners {
            listener();
        }
    }
}

impl aiden_chats::application::WorkspaceOperationDocumentOwner for WorkspaceOwner {
    fn is_destroyed(&self) -> bool {
        WorkspaceOwner::is_destroyed(self)
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.listeners).insert(id, Arc::from(listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            lock(&listeners).remove(&id);
        })
    }
}

/// `AidenRemoteWorkspaceOwnerRegistry`.
#[derive(Default)]
pub struct WorkspaceOwnerRegistry {
    owners: Mutex<HashMap<String, Arc<WorkspaceOwner>>>,
}

impl WorkspaceOwnerRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// `owner(deviceId)`: the device's live owner, reused across operations.
    pub fn owner(&self, device_id: &str) -> Arc<WorkspaceOwner> {
        lock(&self.owners).entry(device_id.to_owned()).or_default().clone()
    }

    /// `revokeDevice(deviceId)`: destroys the live owner and its operations.
    pub fn revoke_device(&self, device_id: &str) {
        let owner = lock(&self.owners).remove(device_id);
        if let Some(owner) = owner {
            owner.destroy();
        }
    }

    /// Stops the running operations of every device: the host is stopping.
    pub fn revoke_all(&self) {
        let owners = std::mem::take(&mut *lock(&self.owners));
        for owner in owners.into_values() {
            owner.destroy();
        }
    }
}

/// The workspace the environment service resolved.
pub struct WorkspaceDirectory {
    /// Canonical folder.
    pub folder_path: String,
    /// The workspace record.
    pub workspace: Object,
}

/// Run one operation with the resolved workspace (`createWorkspaceEnvironmentApplicationService.run`).
pub trait FilesApplication: Send + Sync {
    /// Resolves, admits and runs `action`; the predicate reports the operation's cancellation.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    fn run(
        &self,
        owner: &dyn aiden_chats::application::WorkspaceOperationDocumentOwner,
        device_id: &str,
        workspace_id: &str,
        action: &mut dyn FnMut(&WorkspaceDirectory, &(dyn Fn() -> bool + Send + Sync)) -> HostResult<Value>,
    ) -> HostResult<Value> {
        self.run_cancellable(owner, device_id, workspace_id, Box::new(|| ()), action)
    }

    /// [`Self::run`] for work that cannot ask the predicate, such as a running program: `cancel`
    /// is called once, from any thread, when the operation is cancelled.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    fn run_cancellable(
        &self,
        owner: &dyn aiden_chats::application::WorkspaceOperationDocumentOwner,
        device_id: &str,
        workspace_id: &str,
        cancel: Box<dyn FnOnce() + Send>,
        action: &mut dyn FnMut(&WorkspaceDirectory, &(dyn Fn() -> bool + Send + Sync)) -> HostResult<Value>,
    ) -> HostResult<Value>;
}

/// `createWorkspaceEnvironmentApplicationService`, reduced to what Remote Files needs.
pub struct WorkspaceEnvironmentService {
    store: Arc<dyn WorkspaceEnvironmentStore>,
    operations: Arc<aiden_chats::application::WorkspaceOperationRegistry>,
    changing: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    assert_admission: Arc<dyn Fn(&Object) -> HostResult<()> + Send + Sync>,
    filesystem: Arc<dyn HandleFilesystem>,
    /// A deterministic seam after admission and resolution, before the operation.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    before_run: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

/// The app's workspace records.
pub trait WorkspaceEnvironmentStore: Send + Sync {
    /// `configStore.getWorkspace(id)`.
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<Object>>;
}

impl WorkspaceEnvironmentService {
    /// A service over the app's stores.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub fn new(
        store: Arc<dyn WorkspaceEnvironmentStore>,
        operations: Arc<aiden_chats::application::WorkspaceOperationRegistry>,
        changing: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        assert_admission: Arc<dyn Fn(&Object) -> HostResult<()> + Send + Sync>,
        filesystem: Arc<dyn HandleFilesystem>,
    ) -> Self {
        Self { store, operations, changing, assert_admission, filesystem, before_run: None }
    }

    /// A deterministic seam for tests (the TS suite wraps `application.run`).
    #[must_use]
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub fn with_before_run(mut self, hook: Arc<dyn Fn(&str, &str) + Send + Sync>) -> Self {
        self.before_run = Some(hook);
        self
    }

    /// `resolve(workspaceId, required=true)`.
    pub fn resolve(&self, workspace_id: &str) -> HostResult<WorkspaceDirectory> {
        let workspace = self
            .store
            .get_workspace(workspace_id)?
            .ok_or_else(|| HostError::msg(format!("Workspace {workspace_id} was not found.")))?;
        if workspace.get("permission").and_then(Value::as_str) == Some("none") {
            let name = workspace.get("name").and_then(Value::as_str).unwrap_or_default();
            return Err(HostError::msg(format!("{name} does not allow local file access.")));
        }
        let Some(folder) = workspace.get("folderPath").and_then(Value::as_str) else {
            let name = workspace.get("name").and_then(Value::as_str).unwrap_or_default();
            return Err(HostError::msg(format!("{name} does not have a folder.")));
        };
        (self.assert_admission)(&workspace)?;
        let real = self.filesystem.realpath(Path::new(folder)).map_err(|_| {
            HostError::msg(format!(
                "{}'s folder is no longer available.",
                workspace.get("name").and_then(Value::as_str).unwrap_or_default()
            ))
        })?;
        let metadata = self.filesystem.stat(&real).map_err(|_| {
            HostError::msg(format!(
                "{}'s folder is no longer available.",
                workspace.get("name").and_then(Value::as_str).unwrap_or_default()
            ))
        })?;
        if !metadata.is_directory {
            return Err(HostError::msg(format!(
                "{}'s folder is no longer available.",
                workspace.get("name").and_then(Value::as_str).unwrap_or_default()
            )));
        }
        Ok(WorkspaceDirectory { folder_path: real.to_string_lossy().into_owned(), workspace })
    }
}

/// `workspaceId(value)`: `^[A-Za-z0-9_-]{1,128}$`.
fn require_workspace_id(value: &str) -> HostResult<()> {
    let known = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    if (1..=128).contains(&value.len()) && value.bytes().all(known) {
        return Ok(());
    }
    Err(HostError::msg("The workspace identifier is invalid."))
}

impl FilesApplication for WorkspaceEnvironmentService {
    fn run_cancellable(
        &self,
        owner: &dyn aiden_chats::application::WorkspaceOperationDocumentOwner,
        _device_id: &str,
        workspace_id: &str,
        cancel: Box<dyn FnOnce() + Send>,
        action: &mut dyn FnMut(&WorkspaceDirectory, &(dyn Fn() -> bool + Send + Sync)) -> HostResult<Value>,
    ) -> HostResult<Value> {
        require_workspace_id(workspace_id)?;
        if (self.changing)(workspace_id) {
            return Err(HostError::msg("The workspace is changing. Try again in a moment."));
        }
        let admission =
            aiden_chats::application::admit_owned_workspace_operation(&self.operations, owner, workspace_id);
        // A cancellation before this line is seen below, before `action` starts.
        admission.on_abort(cancel);
        let result = (|| {
            let resolved = self.resolve(workspace_id)?;
            if owner.is_destroyed() || admission.aborted() || (self.changing)(workspace_id) {
                return Err(HostError::msg("The workspace changed before the operation could start."));
            }
            if let Some(hook) = &self.before_run {
                hook(workspace_id, &resolved.folder_path);
            }
            let aborted = || admission.aborted();
            action(&resolved, &aborted)
        })();
        // The operation's signal carries why it ended: its owner went away.
        let invalidated = admission.aborted() && owner.is_destroyed();
        admission.release();
        if result.is_err() && invalidated {
            return Err(HostError::msg("The renderer document is no longer active."));
        }
        result
    }
}

struct Page {
    scope: String,
    claims: HandleClaims,
    entries: Vec<WorkspaceFileEntry>,
    truncated: bool,
}

/// `AidenRemoteFileService`.
pub struct AidenRemoteFileService {
    instance_id: String,
    application: Arc<dyn FilesApplication>,
    owners: Arc<WorkspaceOwnerRegistry>,
    handles: Arc<HandleStore>,
    filesystem: Arc<dyn HandleFilesystem>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pages: Mutex<indexmap::IndexMap<String, Page>>,
}

impl AidenRemoteFileService {
    /// A service over the app's workspace environment.
    pub fn new(
        instance_id: impl Into<String>,
        application: Arc<dyn FilesApplication>,
        owners: Arc<WorkspaceOwnerRegistry>,
        handles: Arc<HandleStore>,
        filesystem: Arc<dyn HandleFilesystem>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            application,
            owners,
            handles,
            filesystem,
            now,
            pages: Mutex::new(indexmap::IndexMap::new()),
        }
    }

    /// The opaque handle store (the router's revoke path retires handles through it).
    pub fn handles(&self) -> Arc<HandleStore> {
        Arc::clone(&self.handles)
    }

    fn snapshot_id(&self) -> String {
        let mut bytes = [0_u8; 24];
        drop(aiden_remote_crypto::OsRandom.fill(&mut bytes));
        format!("files_{}", crate::util::b64url(&bytes))
    }

    fn assert_root(&self, workspace: &Object, folder_path: &str) -> Result<ManagedWorktreeRootIdentity, HostError> {
        let configured = workspace
            .get("folderPath")
            .and_then(Value::as_str)
            .ok_or_else(|| HandleError(HandleCode::RootPolicyChanged).map(HandleResource::File))?;
        let configured = fixed_alias_path(configured);
        if configured != folder_path {
            return Err(HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File));
        }
        let configured_stat = self
            .filesystem
            .lstat(Path::new(&configured))
            .map_err(|_| HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File))?;
        let current = self
            .filesystem
            .stat(Path::new(folder_path))
            .map_err(|_| HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File))?;
        if !configured_stat.is_directory
            || configured_stat.device != current.device
            || configured_stat.inode != current.inode
        {
            return Err(HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File));
        }
        Ok(ManagedWorktreeRootIdentity {
            path: std::path::PathBuf::from(folder_path),
            device: current.device.to_string(),
            inode: current.inode.to_string(),
        })
    }

    fn claims(
        &self,
        device_id: &str,
        workspace_id: &str,
        folder_path: &str,
        revision: &str,
        display_path: &str,
        snapshot_id: &str,
    ) -> Result<HandleClaims, HandleError> {
        let identity = inspect_filesystem_identity(
            self.filesystem.as_ref(),
            folder_path,
            &Path::new(folder_path).join(display_path).to_string_lossy(),
        )?;
        Ok(HandleClaims {
            instance_id: self.instance_id.clone(),
            device_id: device_id.to_owned(),
            workspace_id: Some(workspace_id.to_owned()),
            root_id: workspace_id.to_owned(),
            policy_revision: revision.to_owned(),
            canonical_root_path: identity.canonical_root_path,
            canonical_path: identity.canonical_path,
            filesystem_device: identity.filesystem_device,
            filesystem_inode: identity.filesystem_inode,
            confined_root_device: None,
            confined_root_inode: None,
            expires_at: (self.now)() + FILE_HANDLE_TTL_MS,
            depth: None,
            snapshot_id: Some(snapshot_id.to_owned()),
            cursor_offset: None,
            parent_handle_digest: None,
            display_path: Some(display_path.to_owned()),
            kind: Some(identity.kind),
        })
    }

    /// `list(deviceId, workspaceId)`.
    pub fn list(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        let owner = self.owners.owner(device_id);
        let result = self.application.run(owner.as_ref(), device_id, workspace_id, &mut |resolved, aborted| {
            if aborted() {
                return Err(HostError::msg("The workspace operation was cancelled."));
            }
            let options = WorkspaceFileIndexOptions { is_cancelled: Some(&|| aborted()), stat: None };
            let index = list_workspace_files_with(Path::new(&resolved.folder_path), &options).map_err(|_| {
                if aborted() {
                    return HostError::msg("The workspace operation was cancelled.");
                }
                HostError::service(
                    ErrorCode::WorkspaceUnavailable,
                    "This workspace's files are not currently available on your computer.",
                    409,
                )
            })?;
            let listing = format!("{device_id}\u{0}{workspace_id}");
            self.handles.supersede_listing(&listing);
            let snapshot_id = self.snapshot_id();
            let revision = workspace_revision(&resolved.workspace);
            let mut entries = Vec::new();
            let mut omitted = false;
            // Only metadata runs concurrently (at most four); handles are issued in index order
            // after the whole batch settles and cancellation has been checked.
            for chunk in index.entries.chunks(METADATA_CONCURRENCY) {
                if aborted() {
                    return Err(HostError::msg("The workspace operation was cancelled."));
                }
                let inspected: Vec<Result<(String, FilesystemIdentity), HandleError>> = std::thread::scope(|scope| {
                    let workers: Vec<_> = chunk
                        .iter()
                        .map(|entry| {
                            scope.spawn(|| {
                                let display_path = safe_display_path(&entry.path, FileScope::Workspace)
                                    .map_err(|_| HandleError(HandleCode::FilesystemIdentityChanged))?;
                                let _slot = MetadataSlot::acquire();
                                let identity = inspect_filesystem_identity(
                                    self.filesystem.as_ref(),
                                    &resolved.folder_path,
                                    &Path::new(&resolved.folder_path).join(&display_path).to_string_lossy(),
                                )?;
                                Ok((display_path, identity))
                            })
                        })
                        .collect();
                    workers
                        .into_iter()
                        .map(|worker| worker.join().unwrap_or(Err(HandleError(HandleCode::Invalid))))
                        .collect()
                });
                if aborted() {
                    return Err(HostError::msg("The workspace operation was cancelled."));
                }
                for (entry, inspected) in chunk.iter().zip(inspected) {
                    let (display_path, identity) = match inspected {
                        Ok(value) => value,
                        Err(_) => {
                            omitted = true;
                            continue;
                        }
                    };
                    let claims = HandleClaims {
                        instance_id: self.instance_id.clone(),
                        device_id: device_id.to_owned(),
                        workspace_id: Some(workspace_id.to_owned()),
                        root_id: workspace_id.to_owned(),
                        policy_revision: revision.clone(),
                        canonical_root_path: identity.canonical_root_path,
                        canonical_path: identity.canonical_path,
                        filesystem_device: identity.filesystem_device,
                        filesystem_inode: identity.filesystem_inode,
                        confined_root_device: None,
                        confined_root_inode: None,
                        expires_at: (self.now)() + FILE_HANDLE_TTL_MS,
                        depth: None,
                        snapshot_id: Some(snapshot_id.clone()),
                        cursor_offset: None,
                        parent_handle_digest: None,
                        display_path: Some(display_path.clone()),
                        kind: Some(identity.kind),
                    };
                    match self.handles.issue(
                        HandleKind::File,
                        &claims,
                        &IssueOptions { listing: Some(listing.clone()), ..IssueOptions::default() },
                    ) {
                        Ok(handle) => entries.push(projected_file_entry(&handle, &display_path, entry)),
                        Err(HandleError(HandleCode::Capacity)) => {
                            return Err(HandleError(HandleCode::Capacity).map(HandleResource::File));
                        }
                        Err(_) => omitted = true,
                    }
                }
            }
            Ok(projected_file_index(&snapshot_id, entries, index.truncated || omitted))
        });
        result.map_err(|error| match error.code() {
            Some(_) => error,
            None => HostError::service(
                ErrorCode::WorkspaceUnavailable,
                "This workspace's files are not currently available on your computer.",
                409,
            ),
        })
    }

    /// `children(deviceId, workspaceId, directoryId?, cursor?)`.
    pub fn children(
        &self,
        device_id: &str,
        workspace_id: &str,
        directory_id: Option<&str>,
        cursor: Option<&str>,
    ) -> HostResult<Value> {
        if !cfg!(target_os = "macos") {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Lazy workspace files require the Mac directory helper.",
                404,
            ));
        }
        let owner = self.owners.owner(device_id);
        let mut batch = self.handles.begin_batch(vec![directory_id.map(str::to_owned), cursor.map(str::to_owned)]);
        let result = self.application.run(owner.as_ref(), device_id, workspace_id, &mut |resolved, aborted| {
            if aborted() {
                return Err(HostError::msg("The workspace operation was cancelled."));
            }
            let folder = resolved.folder_path.clone();
            let root_identity = self.assert_root(&resolved.workspace, &folder)?;
            let revision = workspace_revision(&resolved.workspace);
            let mut directory_path = String::new();
            let mut directory_claims: Option<HandleClaims> = None;
            if let Some(directory_id) = directory_id {
                let stored = self
                    .handles
                    .claims_for(directory_id, HandleKind::File)
                    .map_err(|error| error.map(HandleResource::File))?;
                if stored.workspace_id.as_deref() != Some(workspace_id)
                    || stored.kind.as_deref() != Some("directory")
                    || stored.display_path.is_none()
                {
                    return Err(HandleError(HandleCode::Invalid).map(HandleResource::File));
                }
                let display_path = stored.display_path.clone().unwrap_or_default();
                let mut current = self
                    .claims(
                        device_id,
                        workspace_id,
                        &folder,
                        &revision,
                        &display_path,
                        stored.snapshot_id.as_deref().unwrap_or(""),
                    )
                    .map_err(|error| error.map(HandleResource::File))?;
                current.confined_root_device = Some(root_identity.device.clone());
                current.confined_root_inode = Some(root_identity.inode.clone());
                self.handles
                    .resolve(
                        directory_id,
                        HandleKind::File,
                        &current,
                        ResolveOptions { navigation: true, ..ResolveOptions::default() },
                    )
                    .map_err(|error| error.map(HandleResource::File))?;
                directory_path = display_path;
                directory_claims = Some(stored);
            }
            let directory_identity = directory_claims
                .as_ref()
                .map(|claims| (claims.filesystem_device.clone(), claims.filesystem_inode.clone()))
                .unwrap_or_else(|| (root_identity.device.clone(), root_identity.inode.clone()));
            let lazy_scope = format!(
                "lazy\u{0}{device_id}\u{0}{workspace_id}\u{0}{}:{}\u{0}{}:{}",
                root_identity.device, root_identity.inode, directory_identity.0, directory_identity.1
            );
            let now = (self.now)();
            {
                let mut pages = lock(&self.pages);
                let expired: Vec<String> = pages
                    .iter()
                    .filter(|(_, page)| page.claims.expires_at <= now)
                    .map(|(key, _)| key.clone())
                    .collect();
                for key in expired {
                    pages.shift_remove(&key);
                    self.handles.retire_generation(&key);
                }
            }
            let mut offset = 0_usize;
            let snapshot_claims: HandleClaims;
            let snapshot_entries: Vec<WorkspaceFileEntry>;
            let snapshot_truncated: bool;
            let mut fresh = false;
            let snapshot_id: String;
            if let Some(cursor) = cursor {
                let stored = self
                    .handles
                    .claims_for(cursor, HandleKind::Cursor)
                    .map_err(|error| error.map(HandleResource::File))?;
                if stored.workspace_id.as_deref() != Some(workspace_id)
                    || stored.display_path.as_deref() != Some(directory_path.as_str())
                {
                    return Err(HandleError(HandleCode::Invalid).map(HandleResource::File));
                }
                let mut current = self
                    .claims(
                        device_id,
                        workspace_id,
                        &folder,
                        &revision,
                        &directory_path,
                        stored.snapshot_id.as_deref().unwrap_or(""),
                    )
                    .map_err(|error| error.map(HandleResource::File))?;
                current.cursor_offset = stored.cursor_offset;
                current.confined_root_device = Some(root_identity.device.clone());
                current.confined_root_inode = Some(root_identity.inode.clone());
                self.handles
                    .resolve(
                        cursor,
                        HandleKind::Cursor,
                        &current,
                        ResolveOptions { navigation: true, ..ResolveOptions::default() },
                    )
                    .map_err(|error| error.map(HandleResource::File))?;
                snapshot_id = stored.snapshot_id.clone().unwrap_or_default();
                let cached = {
                    let mut pages = lock(&self.pages);
                    if pages.get(&snapshot_id).is_some_and(|page| page.claims.expires_at <= now) {
                        pages.shift_remove(&snapshot_id);
                        self.handles.retire_generation(&snapshot_id);
                    }
                    pages.get(&snapshot_id).map(|page| (page.claims.clone(), page.entries.clone(), page.truncated))
                };
                let Some((claims, entries, truncated)) = cached else {
                    return Err(HandleError(HandleCode::Expired).map(HandleResource::File));
                };
                snapshot_claims = claims;
                snapshot_entries = entries;
                snapshot_truncated = truncated;
                offset = usize::try_from(stored.cursor_offset.unwrap_or(0)).unwrap_or(0);
            } else {
                snapshot_id = self.snapshot_id();
                snapshot_claims = match &directory_claims {
                    Some(claims) => {
                        let mut claims = claims.clone();
                        claims.snapshot_id = Some(snapshot_id.clone());
                        claims.expires_at = now + FILE_HANDLE_TTL_MS;
                        claims
                    }
                    None => {
                        let mut claims = self
                            .claims(device_id, workspace_id, &folder, &revision, &directory_path, &snapshot_id)
                            .map_err(|error| error.map(HandleResource::File))?;
                        claims.canonical_root_path = root_identity.path.to_string_lossy().into_owned();
                        claims.canonical_path = root_identity.path.to_string_lossy().into_owned();
                        claims.filesystem_device = root_identity.device.clone();
                        claims.filesystem_inode = root_identity.inode.clone();
                        claims.confined_root_device = Some(root_identity.device.clone());
                        claims.confined_root_inode = Some(root_identity.inode.clone());
                        claims
                    }
                };
                let index = list_workspace_directory(
                    Path::new(&folder),
                    &directory_path,
                    Some((&root_identity, (directory_identity.0.as_str(), directory_identity.1.as_str()))),
                )
                .map_err(|_| {
                    HostError::service(
                        ErrorCode::WorkspaceUnavailable,
                        "This folder cannot currently be listed. Refresh Files and try again.",
                        409,
                    )
                })?;
                if aborted() {
                    return Err(HostError::msg("The workspace operation was cancelled."));
                }
                {
                    let mut pages = lock(&self.pages);
                    let superseded: Vec<String> =
                        pages.iter().filter(|(_, page)| page.scope == lazy_scope).map(|(key, _)| key.clone()).collect();
                    for key in superseded {
                        pages.shift_remove(&key);
                        self.handles.retire_generation(&key);
                    }
                }
                self.handles.supersede_listing(&lazy_scope);
                snapshot_entries = index.entries;
                snapshot_truncated = index.truncated;
                fresh = true;
            }
            let mut entries = Vec::new();
            let mut omitted = false;
            for entry in snapshot_entries.iter().skip(offset).take(200) {
                if aborted() {
                    return Err(HostError::msg("The workspace operation was cancelled."));
                }
                let (display_path, claims) = match (|| -> Result<(String, HandleClaims), HandleError> {
                    let display_path = safe_display_path(&entry.path, FileScope::Workspace)
                        .map_err(|_| HandleError(HandleCode::Invalid))?;
                    let (Some(device), Some(inode)) = (entry.filesystem_device.clone(), entry.filesystem_inode.clone())
                    else {
                        return Err(HandleError(HandleCode::Invalid));
                    };
                    let claims = HandleClaims {
                        instance_id: self.instance_id.clone(),
                        device_id: device_id.to_owned(),
                        workspace_id: Some(workspace_id.to_owned()),
                        root_id: workspace_id.to_owned(),
                        policy_revision: revision.clone(),
                        canonical_root_path: root_identity.path.to_string_lossy().into_owned(),
                        canonical_path: Path::new(&root_identity.path)
                            .join(&display_path)
                            .to_string_lossy()
                            .into_owned(),
                        filesystem_device: device,
                        filesystem_inode: inode,
                        confined_root_device: Some(root_identity.device.clone()),
                        confined_root_inode: Some(root_identity.inode.clone()),
                        kind: Some(if entry.kind == crate::workspace_files::WorkspaceFileKind::Directory {
                            "directory".into()
                        } else {
                            "file".into()
                        }),
                        display_path: Some(display_path.clone()),
                        snapshot_id: Some(snapshot_id.clone()),
                        expires_at: snapshot_claims.expires_at,
                        depth: None,
                        cursor_offset: None,
                        parent_handle_digest: None,
                    };
                    Ok((display_path, claims))
                })() {
                    Ok(value) => value,
                    Err(HandleError(HandleCode::Capacity)) => {
                        return Err(HandleError(HandleCode::Capacity).map(HandleResource::File));
                    }
                    Err(_) => {
                        omitted = true;
                        continue;
                    }
                };
                match batch.issue(
                    HandleKind::File,
                    &claims,
                    &IssueOptions {
                        listing: Some(lazy_scope.clone()),
                        generation: Some(snapshot_id.clone()),
                        lazy_page: true,
                        ..IssueOptions::default()
                    },
                ) {
                    Ok(handle) => {
                        let mut projected = Object::new();
                        projected.insert("id", handle.as_str().into());
                        projected.insert("displayPath", display_path.as_str().into());
                        projected.insert("name", entry.name.as_str().into());
                        projected.insert("kind", entry.kind.as_str().into());
                        if let Some(language) = language_for(entry) {
                            projected.insert("language", language.into());
                        }
                        entries.push(Value::Object(projected));
                    }
                    Err(HandleError(HandleCode::Capacity)) => {
                        return Err(HandleError(HandleCode::Capacity).map(HandleResource::File));
                    }
                    Err(_) => omitted = true,
                }
            }
            let next_offset = offset + 200;
            let next_cursor = if next_offset < snapshot_entries.len() {
                let mut claims = snapshot_claims.clone();
                claims.cursor_offset = Some(u32::try_from(next_offset).unwrap_or(u32::MAX));
                Some(
                    batch
                        .issue(
                            HandleKind::Cursor,
                            &claims,
                            &IssueOptions {
                                listing: Some(lazy_scope.clone()),
                                generation: Some(snapshot_id.clone()),
                                lazy_page: true,
                                ..IssueOptions::default()
                            },
                        )
                        .map_err(|error| error.map(HandleResource::File))?,
                )
            } else {
                None
            };
            let after = self.assert_root(&resolved.workspace, &folder)?;
            if after.device != root_identity.device || after.inode != root_identity.inode {
                return Err(HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File));
            }
            if next_cursor.is_some() {
                if fresh {
                    let mut pages = lock(&self.pages);
                    if pages.len() >= 16
                        && let Some(evicted) = pages.keys().next().cloned()
                    {
                        pages.shift_remove(&evicted);
                        self.handles.retire_generation(&evicted);
                    }
                    pages.insert(
                        snapshot_id.clone(),
                        Page {
                            scope: lazy_scope.clone(),
                            claims: snapshot_claims.clone(),
                            entries: snapshot_entries.clone(),
                            truncated: snapshot_truncated,
                        },
                    );
                }
            } else {
                lock(&self.pages).shift_remove(&snapshot_id);
            }
            batch.commit();
            let mut out = Object::new();
            out.insert("snapshotId", snapshot_id.as_str().into());
            out.insert("entries", Value::Array(entries));
            out.insert("truncated", (snapshot_truncated || omitted).into());
            out.insert("maxEntries", (crate::workspace_files::MAX_INDEX_ENTRIES as f64).into());
            out.insert("maxDepth", (crate::workspace_files::MAX_INDEX_DEPTH as f64).into());
            out.insert("directoryPath", directory_path.as_str().into());
            if let Some(cursor) = next_cursor {
                out.insert("nextCursor", cursor.as_str().into());
            }
            Ok(Value::Object(out))
        });
        let result = result.map_err(|error| match error.code() {
            Some(_) => error,
            None => HostError::service(
                ErrorCode::WorkspaceUnavailable,
                "This folder cannot currently be listed. Refresh Files and try again.",
                409,
            ),
        });
        batch.dispose();
        result
    }

    fn with_resolved_file(
        &self,
        device_id: &str,
        workspace_id: &str,
        file_id: &str,
        mut operation: impl FnMut(
            &WorkspaceDirectory,
            &str,
            Option<&ManagedWorktreeRootIdentity>,
            &FileIdentity,
            &HandleClaims,
            &(dyn Fn() -> bool + Send + Sync),
        ) -> HostResult<Value>,
    ) -> HostResult<Value> {
        let release = self.handles.pin(Some(file_id));
        let result = (|| {
            let stored =
                self.handles.claims_for(file_id, HandleKind::File).map_err(|error| error.map(HandleResource::File))?;
            let owner = self.owners.owner(device_id);
            self.application.run(owner.as_ref(), device_id, workspace_id, &mut |resolved, aborted| {
                let Some(display_path) = stored.display_path.clone() else {
                    return Err(HandleError(HandleCode::WrongDevice).map(HandleResource::File));
                };
                if stored.workspace_id.as_deref() != Some(workspace_id) {
                    return Err(HandleError(HandleCode::WrongDevice).map(HandleResource::File));
                }
                let revision = workspace_revision(&resolved.workspace);
                let mut confinement: Option<ManagedWorktreeRootIdentity> = None;
                if let (Some(device), Some(inode)) =
                    (stored.confined_root_device.clone(), stored.confined_root_inode.clone())
                {
                    let root = self.assert_root(&resolved.workspace, &resolved.folder_path)?;
                    if root.device != device
                        || root.inode != inode
                        || root.path.to_string_lossy() != stored.canonical_root_path
                    {
                        return Err(HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::File));
                    }
                    confinement = Some(root);
                }
                let mut current = if confinement.is_some() {
                    let mut claims = stored.clone();
                    claims.instance_id = self.instance_id.clone();
                    claims.device_id = device_id.to_owned();
                    claims.workspace_id = Some(workspace_id.to_owned());
                    claims.policy_revision = revision;
                    claims
                } else {
                    self.claims(
                        device_id,
                        workspace_id,
                        &resolved.folder_path,
                        &revision,
                        &display_path,
                        stored.snapshot_id.as_deref().unwrap_or(""),
                    )
                    .map_err(|error| error.map(HandleResource::File))?
                };
                current.expires_at = stored.expires_at;
                self.handles
                    .resolve(file_id, HandleKind::File, &current, ResolveOptions::default())
                    .map_err(|error| error.map(HandleResource::File))?;
                let identity =
                    FileIdentity { device: stored.filesystem_device.clone(), inode: stored.filesystem_inode.clone() };
                operation(resolved, &display_path, confinement.as_ref(), &identity, &stored, aborted)
            })
        })();
        release.release();
        result
    }

    /// `read(deviceId, workspaceId, fileId)`.
    pub fn read(&self, device_id: &str, workspace_id: &str, file_id: &str) -> HostResult<Value> {
        self.with_resolved_file(
            device_id,
            workspace_id,
            file_id,
            |resolved, display_path, confinement, identity, _claims, aborted| match confinement {
                Some(root) => {
                    let read: ConfinedRead =
                        read_confined_file(root, display_path, Some(&identity.device), Some(&identity.inode))
                            .map_err(|error| map_confined_read_error(&error))?;
                    let content = decode_workspace_file_text(&read.content, display_path)
                        .map_err(|_| crate::workspace_files::map_snapshot_read_error())?;
                    let mut out = Object::new();
                    out.insert("id", file_id.into());
                    out.insert("displayPath", display_path.into());
                    out.insert("content", content.as_str().into());
                    out.insert("version", read.digest.as_str().into());
                    out.insert("truncated", false.into());
                    Ok(Value::Object(out))
                }
                None => {
                    let document =
                        read_workspace_file(Path::new(&resolved.folder_path), display_path, Some(identity), None)
                            .map_err(|_| crate::workspace_files::map_snapshot_read_error())?;
                    if aborted() {
                        return Err(crate::workspace_files::map_snapshot_read_error());
                    }
                    Ok(projected_document(file_id, display_path, &document))
                }
            },
        )
    }

    /// `write(deviceId, workspaceId, fileId, value)`.
    pub fn write(&self, device_id: &str, workspace_id: &str, file_id: &str, value: &Value) -> HostResult<Value> {
        let (content, expected_version) = parse_write(value)?;
        self.with_resolved_file(device_id, workspace_id, file_id, |resolved, display_path, confinement, identity, claims, aborted| {
            let lexical_target = Path::new(&resolved.folder_path).join(display_path);
            let canonical_target = std::fs::canonicalize(&lexical_target).unwrap_or_else(|_| std::path::PathBuf::from(&claims.canonical_path));
            assert_remote_may_write_target(&[
                display_path,
                &lexical_target.to_string_lossy(),
                &canonical_target.to_string_lossy(),
                &claims.canonical_path,
            ])?;
            if let Some(root) = confinement {
                let bytes = content.as_bytes();
                decode_workspace_file_text(bytes, display_path).map_err(|_| crate::workspace_files::map_snapshot_read_error())?;
                let mut reserved = claims.clone();
                reserved.expires_at = (self.now)() + FILE_HANDLE_TTL_MS;
                let new_id = self
                    .handles
                    .issue(HandleKind::File, &reserved, &IssueOptions { protected_document: true, ..IssueOptions::default() })
                    .map_err(|error| error.map(HandleResource::File))?;
                let saved = edit_confined_file(
                    root,
                    display_path,
                    bytes,
                    &expected_version,
                    Some(&identity.device),
                    Some(&identity.inode),
                );
                match saved {
                    Ok(saved) => {
                        self.handles
                            .update_reserved_file_identity(&new_id, &saved.device, &saved.inode)
                            .map_err(|error| error.map(HandleResource::File))?;
                        let mut out = Object::new();
                        out.insert("id", new_id.as_str().into());
                        out.insert("displayPath", display_path.into());
                        out.insert("content", content.as_str().into());
                        out.insert("version", aiden_fs::sha256::sha256_hex(bytes).as_str().into());
                        out.insert("truncated", false.into());
                        out.insert(
                            "warning",
                            format!(
                                "Saved your draft. The previous version remains at {}. Up to 16 recovery copies are retained per folder; review and remove them on your computer when no longer needed.",
                                saved.recovery_name
                            )
                            .as_str()
                            .into(),
                        );
                        Ok(Value::Object(out))
                    }
                    Err(error) => {
                        self.handles.discard(&new_id);
                        Err(map_confined_write_error(&error))
                    }
                }
            } else {
                let authorized = WorkspaceFileWriteTarget {
                    canonical_root_path: claims.canonical_root_path.clone(),
                    canonical_path: claims.canonical_path.clone(),
                    exclusive_identity: identity.clone(),
                    is_target_allowed: Some(Arc::new(|candidates: &[&str]| is_remote_writable_target(candidates))),
                };
                let options =
                    WorkspaceFileWriteOptions { authorized_target: Some(authorized), is_cancelled: Some(aborted) };
                let (document, installed) = write_workspace_file_installing(
                    Path::new(&resolved.folder_path),
                    display_path,
                    &content,
                    &expected_version,
                    None,
                    Some(&options),
                )
                .map_err(map_snapshot_write_error)?;
                rebind_file_handle_to_saved_file(
                    &self.handles,
                    self.filesystem.as_ref(),
                    file_id,
                    &resolved.folder_path,
                    display_path,
                    (&installed.device, &installed.inode),
                );
                Ok(projected_document(file_id, display_path, &document))
            }
        })
    }
}

fn fixed_alias_path(value: &str) -> String {
    for prefix in ["/tmp", "/var", "/etc"] {
        if value == prefix || value.starts_with(&format!("{prefix}/")) {
            return format!("/private{value}");
        }
    }
    value.to_owned()
}

fn map_confined_read_error(_error: &aiden_worktrees::file_io::ManagedWorktreeFileIoError) -> HostError {
    crate::workspace_files::map_snapshot_read_error()
}

fn map_confined_write_error(error: &aiden_worktrees::file_io::ManagedWorktreeFileIoError) -> HostError {
    match error.code {
        ManagedWorktreeFileIoCode::RecoveryLimit => HostError::service(
            ErrorCode::WorkspaceUnavailable,
            "Review and remove unneeded .aiden-recovery files in this folder on your computer before saving again.",
            409,
        ),
        ManagedWorktreeFileIoCode::SourceChanged => HostError::service(
            ErrorCode::RevisionConflict,
            "This file changed on your computer. Reload it before saving.",
            409,
        ),
        ManagedWorktreeFileIoCode::DestinationExists => HostError::service(
            ErrorCode::RevisionConflict,
            "This file changed on your computer. Reload it before saving.",
            409,
        ),
        ManagedWorktreeFileIoCode::UnsafeSource
        | ManagedWorktreeFileIoCode::UnsafeDestination
        | ManagedWorktreeFileIoCode::TooManyBytes => HostError::service(
            ErrorCode::WorkspaceUnavailable,
            "Aiden could not safely save this file on your computer.",
            409,
        ),
        _ => HostError::service(
            ErrorCode::WorkspaceUnavailable,
            "Aiden could not safely save this file on your computer.",
            409,
        ),
    }
}

/// A filesystem whose `stat`/`lstat` can be observed by tests (the TS suite patches `fs`).
pub struct HookedFilesystem<F> {
    inner: F,
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    before_stat: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
}

impl<F> HookedFilesystem<F> {
    /// Wraps `inner` with a hook that runs before every `stat`/`lstat`.
    pub fn new(inner: F, before_stat: Arc<dyn Fn(&Path) + Send + Sync>) -> Self {
        Self { inner, before_stat: Some(before_stat) }
    }
}

impl<F: HandleFilesystem> HandleFilesystem for HookedFilesystem<F> {
    fn realpath(&self, path: &Path) -> Result<std::path::PathBuf, String> {
        self.inner.realpath(path)
    }

    fn stat(&self, path: &Path) -> Result<FileStat, String> {
        if let Some(hook) = &self.before_stat {
            hook(path);
        }
        self.inner.stat(path)
    }

    fn lstat(&self, path: &Path) -> Result<FileStat, String> {
        if let Some(hook) = &self.before_stat {
            hook(path);
        }
        self.inner.lstat(path)
    }
}

/// `AidenRemoteServiceError`-shaped projection helper for the FilesPort trait (below).
pub fn projected_files_error(error: WorkspaceFileError) -> HostError {
    map_snapshot_write_error(error)
}

impl crate::ports::FilesPort for AidenRemoteFileService {
    fn list(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        self.list(device_id, workspace_id)
    }

    fn children(
        &self,
        device_id: &str,
        workspace_id: &str,
        directory: Option<&str>,
        cursor: Option<&str>,
    ) -> HostResult<Value> {
        self.children(device_id, workspace_id, directory, cursor)
    }

    fn read(&self, device_id: &str, workspace_id: &str, file_id: &str) -> HostResult<Value> {
        self.read(device_id, workspace_id, file_id)
    }

    fn write(&self, device_id: &str, workspace_id: &str, file_id: &str, body: &Value) -> HostResult<Value> {
        self.write(device_id, workspace_id, file_id, body)
    }
}

/// The `AidenRemoteWorkspaceOwnerRegistry` file surface exposed to revocation.
pub fn revoke_workspace_device(files: &AidenRemoteFileService, device_id: &str) {
    files.owners.revoke_device(device_id);
}

/// The current identity for a path through the service's filesystem (`inspectAidenFilesystemIdentity`).
pub fn inspect_identity(
    filesystem: &dyn HandleFilesystem,
    root: &str,
    candidate: &str,
) -> Result<FilesystemIdentity, HandleError> {
    inspect_filesystem_identity(filesystem, root, candidate)
}

/// Keep the capture helper available to callers that only have a path.
pub fn capture_root(path: &str) -> Result<ManagedWorktreeRootIdentity, String> {
    capture_managed_worktree_root_identity(Path::new(path)).map_err(|error| error.to_string())
}
