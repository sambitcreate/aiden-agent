//! `main/services/workspace-application-service.ts`: the one set of rules for adding, changing and
//! removing a workspace, used by the window, a paired device and `aiden serve`. Whatever runs in a
//! workspace stops before its access, folder or record changes, its scheduled tasks come back if
//! the change fails, and hidden No workspace folders are handed to one chat each.
//!
//! The host supplies the stores and the things that stop ([`WorkspaceHost`]); steps a host does
//! not have keep their default of doing nothing. Everything here blocks its caller.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_approvals::approval_mode::{
    ApprovalMode, MacGrantClass, mac_grants_value, parse_approval_mode, parse_workspace_approval_change,
    workspace_approval_patch,
};
use aiden_approvals::run_approval::workspace_with_mac_grant;
use aiden_config::guards::{canonical_skill_identity, normalize_off_list};
use aiden_json::{Object, Value};

use crate::scratch_workspace::ScratchDirectory;

/// Every install's first workspace. Without a folder it becomes the shared No workspace home.
pub const DEFAULT_WORKSPACE_ID: &str = aiden_config::workspaces::DEFAULT_WORKSPACE_ID;
/// The name of every hidden No workspace record.
pub const NO_WORKSPACE_NAME: &str = "No workspace";
/// Why a managed worktree's record can't simply be removed.
pub const MANAGED_WORKTREE_REMOVAL_REFUSAL: &str =
    "Managed worktrees must be deleted with Delete worktree so Aiden can finish or recover the filesystem transaction.";
/// `createFromFolder` for a folder that is a workspace already.
pub const ALREADY_REGISTERED: &str = "That folder is already registered as an Aiden workspace.";
const FOLDER_CHANGED_MEANWHILE: &str = "This workspace changed while its folder was being replaced. Try again.";

/// Checks the stored record inside the store's own mutation; `None` when there is none.
pub type SaveGuard<'a> = &'a (dyn Fn(Option<&Object>) -> Result<(), String> + 'a);
/// Ends suspended checks and follows only after the workspace change commits.
pub type FinishFollowThrough = Box<dyn FnOnce(bool) -> Result<(), String> + Send>;
/// Moves the folder's memory once the save landed, or forgets the intent when it did not.
pub type FinishMemoryMove = Box<dyn FnOnce(bool) + Send>;

/// What a folder is, as far as a workspace cares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderStat {
    pub is_directory: bool,
    pub device: Option<String>,
    pub inode: Option<String>,
}

/// The folder a new workspace is about to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderIdentity {
    pub canonical_path: String,
    pub filesystem_device: Option<String>,
    pub filesystem_inode: Option<String>,
}

/// How a workspace was added (`workspace_added.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAddedKind {
    Folder,
    Scratch,
    Path,
}

impl WorkspaceAddedKind {
    /// The analytics value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Scratch => "scratch",
            Self::Path => "path",
        }
    }
}

/// What the service reports for usage data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceEvent {
    Added(WorkspaceAddedKind),
    /// A workspace's own mode changed; `None` follows the global mode.
    ApprovalModeChanged(Option<ApprovalMode>),
}

/// The hidden folders behind No workspace chats.
pub trait NoWorkspaceHost: Send + Sync {
    /// Makes a new, uniquely named folder in the app data's `chat-folders/`.
    fn create_directory(&self) -> Result<PathBuf, String>;
    /// Workspace ids that still own at least one chat.
    fn workspace_ids_with_chats(&self) -> Result<HashSet<String>, String>;
    /// The chats saved in one workspace.
    fn chat_ids_in(&self, workspace_id: &str) -> Result<Vec<String>, String>;
    /// Moves a released folder to the Trash.
    fn trash(&self, folder: &Path) -> Result<(), String>;
}

/// `WorkspaceApplicationDependencies`.
pub trait WorkspaceHost: Send + Sync {
    fn list_workspaces(&self) -> Result<Vec<Object>, String>;
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<Object>, String>;
    fn save_workspace(&self, workspace: &Object, guard: Option<SaveGuard<'_>>) -> Result<Object, String>;
    fn remove_workspace(&self, workspace_id: &str) -> Result<(), String>;

    /// `workspaceMutationGate.begin`: the change is over when the returned value is dropped.
    fn begin_mutation(&self, workspace_id: &str) -> Result<Box<dyn Send>, String>;
    /// `workspaceOperationRegistry.cancelAndSettle`.
    fn settle_operations(&self, workspace_id: &str) -> Result<(), String>;
    /// `llmClient.cancelWorkspaceAndSettle`.
    fn cancel_generations(&self, workspace_id: &str) -> Result<(), String>;
    fn cancel_schedules(&self, workspace_id: &str) -> Result<(), String>;
    fn resume_schedules(&self, workspace_id: &str) -> Result<(), String>;
    fn close_terminals(&self, _workspace_id: &str) {}
    fn close_browser(&self, _workspace_id: &str) {}
    fn close_git_watcher(&self, _workspace_id: &str) {}
    /// Stops background jobs and goal checks that run in the workspace folder.
    fn close_follow_through(&self, _workspace_id: &str) -> Result<Option<FinishFollowThrough>, String> {
        Ok(None)
    }
    fn remove_artifacts(&self, _workspace_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Drops the workspace's own rules on the rules page.
    fn forget_approval_rules(&self, _workspace_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Drops remembered tool approvals bound to the workspace's folder.
    fn forget_tool_approvals(&self, _workspace_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Ends design grants that serve the folder.
    fn revoke_design_grants(&self, _workspace_root: &str) {}
    /// Deletes the workspace's design canvas and its chats' views of it.
    fn remove_design_canvas(&self, _workspace_id: &str, _folder: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    /// Stops the design apps that ran in the old folder.
    fn forget_design_apps(&self, _workspace_id: &str, _folder: &str) -> Result<(), String> {
        Ok(())
    }
    /// Held from a removal's admission through its end, so quitting waits before flushing design views.
    fn track_design_operation(&self) -> Box<dyn Send> {
        Box::new(())
    }

    fn create_scratch_directory(&self) -> Result<ScratchDirectory, String>;
    fn realpath(&self, path: &str) -> Result<String, String> {
        std::fs::canonicalize(path)
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| format!("realpath: {error}"))
    }
    fn stat(&self, path: &str) -> Result<FolderStat, String> {
        let metadata = std::fs::metadata(path).map_err(|error| format!("stat: {error}"))?;
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt as _;
            (Some(metadata.dev().to_string()), Some(metadata.ino().to_string()))
        };
        #[cfg(not(unix))]
        let (device, inode) = (None, None);
        Ok(FolderStat { is_directory: metadata.is_dir(), device, inode })
    }
    fn remove_empty_directory(&self, path: &Path) -> Result<(), String> {
        std::fs::remove_dir(path).map_err(|error| error.to_string())
    }
    fn no_workspace(&self) -> Option<&dyn NoWorkspaceHost> {
        None
    }
    /// Whether the workspace's folder is checked and gone.
    fn folder_missing(&self, _workspace: &Object) -> Result<bool, String> {
        Ok(false)
    }
    /// After a missing folder was replaced: the workspace's chats learn where they run now.
    fn after_folder_changed(&self, _workspace: &Object, _previous_folder: &str) -> Result<(), String> {
        Ok(())
    }
    /// Durably records that the workspace's memory must follow it to a new folder, before the
    /// record is saved.
    fn begin_folder_memory_move(
        &self,
        _workspace_id: &str,
        _previous_folder: &str,
        _next_folder: &str,
    ) -> Result<Option<FinishMemoryMove>, String> {
        Ok(None)
    }

    fn create_id(&self) -> String;
    fn now(&self) -> i64;
    fn changed(&self) {}
    fn report(&self, _event: WorkspaceEvent) {}
    fn log_error(&self, area: &str, message: &str, error: &str);
}

/// A revision check on the stored record.
pub type AssertWorkspace<'a> = &'a (dyn Fn(&Object) -> Result<(), String> + 'a);
/// A check on the folder a workspace is about to use.
pub type AssertFolder<'a> = &'a (dyn Fn(&FolderIdentity) -> Result<(), String> + 'a);

/// `WorkspaceApplicationMutationOptions`.
#[derive(Clone, Copy, Default)]
pub struct MutationOptions<'a> {
    /// Run before anything stops, and again before the save.
    pub assert_current: Option<AssertWorkspace<'a>>,
    /// Run inside the store's mutation.
    pub before_save: Option<SaveGuard<'a>>,
}

/// `WorkspaceFolderCreationOptions`.
#[derive(Clone, Copy, Default)]
pub struct FolderCreationOptions<'a> {
    /// Added by a typed path or a clone rather than the folder picker; for usage data.
    pub from_path: bool,
    pub assert_current: Option<AssertFolder<'a>>,
}

/// A private folder that no other chat gets until this is dropped.
pub struct ChatAssignment {
    pub workspace_id: String,
    held: Option<Arc<Mutex<HashSet<String>>>>,
}

impl From<String> for ChatAssignment {
    /// A workspace any number of chats may use, so nothing is held.
    fn from(workspace_id: String) -> Self {
        Self { workspace_id, held: None }
    }
}

impl ChatAssignment {
    /// Never gives the folder to another chat: this one's saving may have gone through.
    pub fn keep(mut self) {
        self.held = None;
    }
}

impl std::fmt::Debug for ChatAssignment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatAssignment").field("workspace_id", &self.workspace_id).finish_non_exhaustive()
    }
}

impl Drop for ChatAssignment {
    fn drop(&mut self) {
        if let Some(assigned) = &self.held {
            lock(assigned).remove(&self.workspace_id);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text<'a>(workspace: &'a Object, key: &str) -> Option<&'a str> {
    workspace.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

fn is_no_workspace(workspace: &Object) -> bool {
    workspace.get("noWorkspace") == Some(&Value::Bool(true))
}

fn is_managed(workspace: &Object) -> bool {
    workspace.get("managedWorktree").is_some_and(|value| !value.is_null())
}

/// What works in a workspace stops before its access or its memory changes.
fn stops_work(existing: &Object, next: &Object) -> bool {
    text(next, "permission") != text(existing, "permission")
        || next.get("memoryEnabled") != existing.get("memoryEnabled")
}

fn require_id(value: &str, name: &str) -> Result<(), String> {
    if value.is_empty() { Err(format!("Expected non-empty string for \"{name}\".")) } else { Ok(()) }
}

/// `assertWorkspaceRecordRemovalAllowed`: a managed worktree's record is part of a filesystem
/// transaction, so removing only the record would lose what recovery needs.
pub fn assert_workspace_record_removal_allowed(workspace: Option<&Object>) -> Result<(), String> {
    if workspace.is_some_and(is_managed) { Err(MANAGED_WORKTREE_REMOVAL_REFUSAL.to_owned()) } else { Ok(()) }
}

/// The approval fields a concurrent Mac grant may change under an update.
fn approval_fields(workspace: &Object) -> [Option<Value>; 3] {
    ["permission", "approvalMode", "macGrants"].map(|key| workspace.get(key).cloned())
}

fn off_list(value: Option<&Value>, skills: bool) -> Option<Value> {
    let canonical = |name: &str| canonical_skill_identity(name);
    let list = normalize_off_list(value, if skills { Some(&canonical) } else { None })?;
    Some(Value::Array(list.into_iter().map(Value::from).collect()))
}

/// Resumes the workspace's scheduled tasks on the way out of a change that did not finish
/// (`withWorkspaceScheduleRestoration`).
struct ScheduleRestoration<'a> {
    host: &'a dyn WorkspaceHost,
    workspace_id: &'a str,
    restore: bool,
    failure: &'static str,
}

impl Drop for ScheduleRestoration<'_> {
    fn drop(&mut self) {
        if self.restore
            && let Err(error) = self.host.resume_schedules(self.workspace_id)
        {
            self.host.log_error("schedule", self.failure, &error);
        }
    }
}

/// Runs the follow-through's finish once, whatever happened.
struct FollowThroughChange {
    finish: Option<FinishFollowThrough>,
    committed: bool,
}

impl FollowThroughChange {
    fn new() -> Self {
        Self { finish: None, committed: false }
    }

    fn settle<T>(mut self, result: Result<T, String>) -> Result<T, String> {
        let finished = self.finish.take().map_or(Ok(()), |finish| finish(self.committed));
        // A failed change keeps its own reason.
        result.and_then(|value| finished.map(|()| value))
    }
}

/// `createWorkspaceApplicationService(deps)`.
pub struct WorkspaceService {
    host: Arc<dyn WorkspaceHost>,
    folder_creation: Mutex<()>,
    assignment: Mutex<()>,
    assigned: Arc<Mutex<HashSet<String>>>,
}

impl std::fmt::Debug for WorkspaceService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceService").finish_non_exhaustive()
    }
}

impl WorkspaceService {
    /// A service over `host`.
    pub fn new(host: Arc<dyn WorkspaceHost>) -> Self {
        Self { host, folder_creation: Mutex::new(()), assignment: Mutex::new(()), assigned: Arc::default() }
    }

    fn record(&self, name: &str, permission: &str) -> Object {
        let now = self.host.now() as f64;
        let mut workspace = Object::new();
        workspace.insert("id", self.host.create_id().into());
        workspace.insert("name", name.into());
        workspace.insert("permission", permission.into());
        workspace.insert("createdAt", now.into());
        workspace.insert("updatedAt", now.into());
        workspace
    }

    fn registered(&self, folder: &str, except: Option<&str>) -> Result<bool, String> {
        Ok(self
            .host
            .list_workspaces()?
            .iter()
            .any(|workspace| text(workspace, "folderPath") == Some(folder) && text(workspace, "id") != except))
    }

    /// Every stored workspace.
    pub fn list(&self) -> Result<Vec<Object>, String> {
        self.host.list_workspaces()
    }

    /// One stored workspace.
    pub fn get(&self, workspace_id: &str) -> Result<Option<Object>, String> {
        self.host.get_workspace(workspace_id)
    }

    /// `create(input)`: a named workspace with no folder. A folder is refused: it comes from the
    /// folder picker.
    pub fn create(&self, input: &Value) -> Result<Object, String> {
        if input.get("folderPath").is_some() {
            return Err("Choose workspace folders through Aiden's folder picker.".to_owned());
        }
        let name = input.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty());
        let permission = input.get("permission").and_then(Value::as_str).and_then(known_permission);
        let workspace = self.record(name.unwrap_or("Workspace"), permission.unwrap_or("ask"));
        let saved = self.host.save_workspace(&workspace, None)?;
        self.host.report(WorkspaceEvent::Added(WorkspaceAddedKind::Folder));
        Ok(saved)
    }

    /// `createFromFolder(folderPath, name, options)`.
    pub fn create_from_folder(
        &self,
        folder: &str,
        name: Option<&str>,
        options: FolderCreationOptions<'_>,
    ) -> Result<Object, String> {
        require_id(folder, "folderPath")?;
        let _one_at_a_time = lock(&self.folder_creation);
        let identify = || -> Result<(FolderIdentity, bool), String> {
            let canonical_path = self.host.realpath(folder)?;
            let stat = self.host.stat(&canonical_path)?;
            let identity =
                FolderIdentity { canonical_path, filesystem_device: stat.device, filesystem_inode: stat.inode };
            Ok((identity, stat.is_directory))
        };
        let (identity, is_directory) = identify()?;
        if !is_directory {
            return Err("Choose a folder for this workspace.".to_owned());
        }
        if let Some(assert_current) = options.assert_current {
            assert_current(&identity)?;
        }
        let canonical = identity.canonical_path.as_str();
        if self.registered(canonical, None)? {
            return Err(ALREADY_REGISTERED.to_owned());
        }
        let named = name.map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);
        let name = named
            .or_else(|| Path::new(canonical).file_name().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Workspace".to_owned());
        let mut workspace = self.record(&name, "ask");
        workspace.insert("folderPath", canonical.into());
        // Revalidated inside the storage mutation.
        let guard = |_: Option<&Object>| -> Result<(), String> {
            let Some(assert_current) = options.assert_current else { return Ok(()) };
            let (current, is_directory) = identify()?;
            if !is_directory || current.canonical_path != canonical {
                return Err("The workspace folder changed before registration.".to_owned());
            }
            assert_current(&current)
        };
        let saved = self.host.save_workspace(&workspace, Some(&guard))?;
        self.host.report(WorkspaceEvent::Added(if options.from_path {
            WorkspaceAddedKind::Path
        } else {
            WorkspaceAddedKind::Folder
        }));
        Ok(saved)
    }

    /// `createScratch()`: a workspace on a fresh private folder.
    pub fn create_scratch(&self) -> Result<Object, String> {
        let scratch = self.host.create_scratch_directory()?;
        let mut workspace = self.record(&scratch.name, "ask");
        workspace.insert("folderPath", scratch.folder_path.to_string_lossy().into_owned().into());
        workspace.insert("scratch", true.into());
        match self.host.save_workspace(&workspace, None) {
            Ok(saved) => {
                self.host.report(WorkspaceEvent::Added(WorkspaceAddedKind::Scratch));
                Ok(saved)
            }
            Err(error) => {
                drop(self.host.remove_empty_directory(&scratch.folder_path));
                Err(error)
            }
        }
    }

    fn require_no_workspace(&self) -> Result<&dyn NoWorkspaceHost, String> {
        self.host.no_workspace().ok_or_else(|| "No workspace chats are unavailable.".to_owned())
    }

    /// `createNoWorkspace()`: a fresh hidden workspace for one No workspace chat, in its own folder.
    pub fn create_no_workspace(&self) -> Result<Object, String> {
        let no_workspace = self.require_no_workspace()?;
        let _one_at_a_time = lock(&self.folder_creation);
        let folder = no_workspace.create_directory()?;
        let mut workspace = self.record(NO_WORKSPACE_NAME, "ask");
        workspace.insert("folderPath", folder.to_string_lossy().into_owned().into());
        workspace.insert("noWorkspace", true.into());
        self.host.save_workspace(&workspace, None).inspect_err(|_| {
            drop(self.host.remove_empty_directory(&folder));
        })
    }

    /// `prepareNoWorkspaceChats()`: before any window or draft exists, the folderless default
    /// workspace becomes the No workspace home of its chats, and hidden workspaces left without a
    /// chat are released.
    pub fn prepare_no_workspace_chats(&self) -> Result<(), String> {
        let no_workspace = self.require_no_workspace()?;
        let workspaces = self.host.list_workspaces()?;
        let legacy = workspaces.iter().find(|workspace| text(workspace, "id") == Some(DEFAULT_WORKSPACE_ID));
        if let Some(legacy) = legacy
            && text(legacy, "folderPath").is_none()
            && !is_no_workspace(legacy)
            && !is_managed(legacy)
        {
            let _one_at_a_time = lock(&self.folder_creation);
            let folder = no_workspace.create_directory()?;
            let mut home = legacy.clone();
            home.insert("name", NO_WORKSPACE_NAME.into());
            home.insert("folderPath", folder.to_string_lossy().into_owned().into());
            home.insert("noWorkspace", true.into());
            let guard = |current: Option<&Object>| match current {
                Some(current) if text(current, "folderPath").is_none() && !is_no_workspace(current) => Ok(()),
                _ => Err("The default workspace changed while Aiden was preparing it.".to_owned()),
            };
            if let Err(error) = self.host.save_workspace(&home, Some(&guard)) {
                drop(self.host.remove_empty_directory(&folder));
                return Err(error);
            }
        }
        let owners = no_workspace.workspace_ids_with_chats()?;
        for workspace in &workspaces {
            let Some(id) = text(workspace, "id") else { continue };
            if is_no_workspace(workspace) && id != DEFAULT_WORKSPACE_ID && !owners.contains(id) {
                self.release(workspace);
            }
        }
        Ok(())
    }

    /// Removes the record first so nothing can start in the folder, then clears the folder away.
    fn release(&self, workspace: &Object) {
        let Some(id) = text(workspace, "id") else { return };
        let hidden = |current: &Object| {
            if is_no_workspace(current) {
                Ok(())
            } else {
                Err("Only a No workspace folder is released with its chat.".to_owned())
            }
        };
        if let Err(error) = self.remove(id, MutationOptions { assert_current: Some(&hidden), before_save: None }) {
            self.host.log_error("workspace", "Could not release a No workspace record.", &error);
            return;
        }
        let Some(folder) = text(workspace, "folderPath").map(Path::new) else { return };
        if self.host.remove_empty_directory(folder).is_err()
            && let Some(no_workspace) = self.host.no_workspace()
            && let Err(error) = no_workspace.trash(folder)
        {
            self.host.log_error("workspace", "Could not move a released No workspace folder to the Trash.", &error);
        }
    }

    /// `releaseNoWorkspaceAfterChat(workspaceId)`: the hidden folder goes once no chat uses it.
    pub fn release_no_workspace_after_chat(&self, workspace_id: &str) -> Result<(), String> {
        let Some(no_workspace) = self.host.no_workspace() else { return Ok(()) };
        if workspace_id == DEFAULT_WORKSPACE_ID {
            return Ok(());
        }
        let Some(workspace) = self.host.get_workspace(workspace_id)?.filter(is_no_workspace) else { return Ok(()) };
        if !no_workspace.workspace_ids_with_chats()?.contains(workspace_id) {
            self.release(&workspace);
        }
        Ok(())
    }

    fn assign(&self, workspace_id: &str) -> ChatAssignment {
        lock(&self.assigned).insert(workspace_id.to_owned());
        ChatAssignment { workspace_id: workspace_id.to_owned(), held: Some(Arc::clone(&self.assigned)) }
    }

    /// `reserveNoWorkspaceChat(workspaceId)`: a new chat aimed at a hidden workspace that already
    /// holds a chat, is being given to one, or is gone gets a fresh one, so each chat keeps its own
    /// folder. Any other workspace is returned unchanged. Hold the assignment through the chat's
    /// commit.
    pub fn reserve_no_workspace_chat(&self, workspace_id: &str) -> Result<ChatAssignment, String> {
        let _one_at_a_time = lock(&self.assignment);
        let workspace = self.host.get_workspace(workspace_id)?;
        let no_workspace = self.host.no_workspace();
        let Some(no_workspace) = no_workspace.filter(|_| workspace.as_ref().is_none_or(is_no_workspace)) else {
            return Ok(ChatAssignment::from(workspace_id.to_owned()));
        };
        let available = workspace.is_some()
            && !lock(&self.assigned).contains(workspace_id)
            && no_workspace.chat_ids_in(workspace_id)?.is_empty();
        if available {
            return Ok(self.assign(workspace_id));
        }
        let fresh = self.create_no_workspace()?;
        Ok(self.assign(text(&fresh, "id").unwrap_or_default()))
    }

    /// `reserveNewNoWorkspace()`: a fresh hidden workspace held for one chat about to move into it.
    pub fn reserve_new_no_workspace(&self) -> Result<(Object, ChatAssignment), String> {
        let _one_at_a_time = lock(&self.assignment);
        let workspace = self.create_no_workspace()?;
        let held = self.assign(text(&workspace, "id").unwrap_or_default());
        Ok((workspace, held))
    }

    /// Saving `patch` first stops what works in the workspace, which can take seconds.
    pub fn stops_work(&self, id: &str, patch: &Value) -> Result<bool, String> {
        let Some(existing) = self.host.get_workspace(id)? else { return Ok(false) };
        Ok(stops_work(&existing, &patched(&existing, patch)?))
    }

    /// `update(id, patch, options)`.
    pub fn update(&self, id: &str, patch: &Value, options: MutationOptions<'_>) -> Result<Object, String> {
        require_id(id, "id")?;
        let _mutation = self.host.begin_mutation(id)?;
        let mut follow_through = FollowThroughChange::new();
        let result = self.update_held(id, patch, options, &mut follow_through);
        follow_through.settle(result)
    }

    fn update_held(
        &self,
        id: &str,
        patch: &Value,
        options: MutationOptions<'_>,
        follow_through: &mut FollowThroughChange,
    ) -> Result<Object, String> {
        let host = self.host.as_ref();
        host.settle_operations(id)?;
        let existing = host.get_workspace(id)?.ok_or_else(|| format!("Workspace {id} not found."))?;
        if let Some(assert_current) = options.assert_current {
            assert_current(&existing)?;
        }
        if patch.get("folderPath").is_some() {
            return Err("Workspace folders cannot be changed from renderer input.".to_owned());
        }
        let next = patched(&existing, patch)?;
        // Nothing in the patch applies: the record, its date included, stays as it is.
        if next == existing {
            return Ok(existing);
        }
        let mode = |workspace: &Object| parse_approval_mode(workspace.get("approvalMode"));
        let report_mode_change = || {
            if mode(&existing) != mode(&next) {
                host.report(WorkspaceEvent::ApprovalModeChanged(mode(&next)));
            }
        };
        // A Mac card answered "Allow in this workspace" after this update read the workspace:
        // refuse rather than save over the new grant.
        let before_save = |current: Option<&Object>| {
            if current.is_some_and(|current| approval_fields(current) != approval_fields(&existing)) {
                return Err("This workspace's approvals changed while saving. Try again.".to_owned());
            }
            options.before_save.map_or(Ok(()), |before_save| before_save(current))
        };
        let permission = text(&existing, "permission");
        let access_changed = text(&next, "permission") != permission;
        if !stops_work(&existing, &next) {
            let saved = host.save_workspace(&next, Some(&before_save))?;
            host.changed();
            report_mode_change();
            return Ok(saved);
        }
        let mut schedules = ScheduleRestoration {
            host,
            workspace_id: id,
            restore: permission != Some("none"),
            failure: "Could not restore scheduled tasks after workspace update failed.",
        };
        host.close_terminals(id);
        host.close_browser(id);
        host.cancel_generations(id)?;
        if access_changed {
            follow_through.finish = host.close_follow_through(id)?;
        }
        host.cancel_schedules(id)?;
        if let Some(assert_current) = options.assert_current {
            assert_current(&host.get_workspace(id)?.unwrap_or_else(|| existing.clone()))?;
        }
        let saved = host.save_workspace(&next, Some(&before_save))?;
        follow_through.committed = true;
        host.changed();
        report_mode_change();
        if text(&saved, "permission") != Some("none") {
            schedules.restore = true;
            host.resume_schedules(id)?;
        }
        schedules.restore = false;
        Ok(saved)
    }

    /// `assertMissingFolderReplaceable(id)`: the workspace, when its own folder is missing.
    pub fn assert_missing_folder_replaceable(&self, id: &str) -> Result<Object, String> {
        require_id(id, "id")?;
        let workspace = self.host.get_workspace(id)?.ok_or_else(|| format!("Workspace {id} not found."))?;
        if text(&workspace, "folderPath").is_none() {
            return Err("This workspace has no folder to change.".to_owned());
        }
        if is_no_workspace(&workspace) || is_managed(&workspace) {
            return Err("Aiden manages this folder, so it can't be changed.".to_owned());
        }
        if !self.host.folder_missing(&workspace)? {
            return Err("This workspace's folder is still there. Only a missing folder can be changed.".to_owned());
        }
        Ok(workspace)
    }

    /// `changeMissingFolder(id, folderPath, options)`: points a workspace whose folder went missing
    /// at another one. It keeps its id, chats, settings, access, memory and scheduled tasks. Every
    /// refusal comes before anything of the workspace's is stopped.
    pub fn change_missing_folder(
        &self,
        id: &str,
        folder: &str,
        options: MutationOptions<'_>,
    ) -> Result<Object, String> {
        require_id(folder, "folderPath")?;
        let host = self.host.as_ref();
        let before = self.assert_missing_folder_replaceable(id)?;
        if let Some(assert_current) = options.assert_current {
            assert_current(&before)?;
        }
        let previous = text(&before, "folderPath").unwrap_or_default();
        let canonical = host.realpath(folder)?;
        if !host.stat(&canonical)?.is_directory {
            return Err("Choose a folder for this workspace.".to_owned());
        }
        if canonical == previous {
            return Err("Choose a different folder: that one is still missing.".to_owned());
        }
        if self.registered(&canonical, Some(id))? {
            return Err(ALREADY_REGISTERED.to_owned());
        }
        let _mutation = host.begin_mutation(id)?;
        host.settle_operations(id)?;
        let existing = self.assert_missing_folder_replaceable(id)?;
        if let Some(assert_current) = options.assert_current {
            assert_current(&existing)?;
        }
        if text(&existing, "folderPath") != Some(previous) {
            return Err(FOLDER_CHANGED_MEANWHILE.to_owned());
        }
        // Nothing may keep running against the old path.
        host.close_terminals(id);
        host.close_browser(id);
        host.close_git_watcher(id);
        host.cancel_generations(id)?;
        let finish_follow_through = host.close_follow_through(id)?;
        // Memory is scoped by folder, so it follows the workspace. The intent is written first, so
        // a failed or interrupted move finishes later.
        let memory_move = host.begin_folder_memory_move(id, previous, &canonical);
        let (memory_move, saved) = match memory_move {
            Err(error) => (None, Err(error)),
            Ok(memory_move) => (memory_move, self.save_replaced_folder(id, &existing, previous, &canonical, options)),
        };
        if let Some(finish) = finish_follow_through {
            finish(saved.is_ok())?;
        }
        if let Some(finish) = memory_move {
            finish(saved.is_ok());
        }
        let saved = saved?;
        host.revoke_design_grants(previous);
        self.logged(
            "design",
            "Could not stop design-mode apps after replacing a missing folder.",
            host.forget_design_apps(id, previous),
        );
        self.logged(
            "workspace",
            "Could not clear remembered tool approval rules after changing a workspace folder.",
            host.forget_tool_approvals(id),
        );
        host.changed();
        self.logged(
            "workspace",
            "Could not refresh chats after replacing a missing folder.",
            host.after_folder_changed(&saved, previous),
        );
        Ok(saved)
    }

    fn save_replaced_folder(
        &self,
        id: &str,
        existing: &Object,
        previous: &str,
        canonical: &str,
        options: MutationOptions<'_>,
    ) -> Result<Object, String> {
        // With folder registration, so two workspaces never claim one folder.
        let _one_at_a_time = lock(&self.folder_creation);
        if self.registered(canonical, Some(id))? {
            return Err(ALREADY_REGISTERED.to_owned());
        }
        let mut next = existing.clone();
        next.insert("folderPath", canonical.into());
        next.insert("updatedAt", (self.host.now() as f64).into());
        let guard = |current: Option<&Object>| {
            if current.and_then(|current| text(current, "folderPath")) != Some(previous) {
                return Err(FOLDER_CHANGED_MEANWHILE.to_owned());
            }
            options.before_save.map_or(Ok(()), |before_save| before_save(current))
        };
        self.host.save_workspace(&next, Some(&guard))
    }

    /// `grantMac(id, grant)`: "Allow in this workspace" on a Mac card. It stops nothing (the chat
    /// that asked is about to run the call), and a save that lands in between is read again rather
    /// than overwritten. A workspace that no longer exists gets nothing.
    pub fn grant_mac(&self, workspace_id: &str, grant: MacGrantClass) -> Result<Option<Object>, String> {
        for _ in 0..3 {
            let Some(existing) = self.host.get_workspace(workspace_id)? else { return Ok(None) };
            let stale = std::cell::Cell::new(false);
            let guard = |current: Option<&Object>| {
                if current.is_some_and(|current| current.get("updatedAt") == existing.get("updatedAt")) {
                    return Ok(());
                }
                stale.set(true);
                Err("The workspace changed while its Mac permission was saving.".to_owned())
            };
            let next = workspace_with_mac_grant(&Value::Object(existing.clone()), grant);
            let next = next.as_object().cloned().unwrap_or_else(|| existing.clone());
            match self.host.save_workspace(&next, Some(&guard)) {
                Ok(saved) => {
                    self.host.changed();
                    return Ok(Some(saved));
                }
                Err(_) if stale.get() => {}
                Err(error) => return Err(error),
            }
        }
        Err("The workspace kept changing; its Mac permission was not saved.".to_owned())
    }

    /// `remove(id, options)`: the record goes once everything in the workspace stopped, then what
    /// belonged to it.
    pub fn remove(&self, id: &str, options: MutationOptions<'_>) -> Result<(), String> {
        let _tracked = self.host.track_design_operation();
        require_id(id, "id")?;
        let _mutation = self.host.begin_mutation(id)?;
        let mut follow_through = FollowThroughChange::new();
        let result = self.remove_held(id, options, &mut follow_through);
        let result = follow_through.settle(result);
        // Closing after a failed removal is harmless: a later display read watches again.
        self.host.close_git_watcher(id);
        result
    }

    fn remove_held(
        &self,
        id: &str,
        options: MutationOptions<'_>,
        follow_through: &mut FollowThroughChange,
    ) -> Result<(), String> {
        let host = self.host.as_ref();
        host.settle_operations(id)?;
        let existing = host.get_workspace(id)?;
        if let (Some(existing), Some(assert_current)) = (&existing, options.assert_current) {
            assert_current(existing)?;
        }
        host.close_terminals(id);
        host.close_browser(id);
        assert_workspace_record_removal_allowed(existing.as_ref())?;
        let mut schedules = ScheduleRestoration {
            host,
            workspace_id: id,
            restore: existing.as_ref().and_then(|workspace| text(workspace, "permission")) != Some("none"),
            failure: "Could not restore scheduled tasks after workspace removal failed.",
        };
        host.cancel_generations(id)?;
        follow_through.finish = host.close_follow_through(id)?;
        host.cancel_schedules(id)?;
        host.remove_workspace(id)?;
        follow_through.committed = true;
        schedules.restore = false;
        let folder = existing.as_ref().and_then(|workspace| text(workspace, "folderPath"));
        if let Some(folder) = folder {
            host.revoke_design_grants(folder);
        }
        self.logged(
            "workspace",
            "Could not remove the workspace's design canvas.",
            host.remove_design_canvas(id, folder),
        );
        self.logged("workspace", "Could not remove the workspace's artifacts.", host.remove_artifacts(id));
        self.logged("workspace", "Could not remove the workspace's approval rules.", host.forget_approval_rules(id));
        self.logged(
            "workspace",
            "Could not remove the workspace's remembered tool approval rules.",
            host.forget_tool_approvals(id),
        );
        host.changed();
        Ok(())
    }

    fn logged(&self, area: &str, message: &str, result: Result<(), String>) {
        if let Err(error) = result {
            self.host.log_error(area, message, &error);
        }
    }
}

fn known_permission(value: &str) -> Option<&'static str> {
    ["full", "ask", "none"].into_iter().find(|known| *known == value)
}

/// The record `patch` asks for.
fn patched(existing: &Object, patch: &Value) -> Result<Object, String> {
    let mut next = existing.clone();
    if let Some(name) = patch.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()) {
        next.insert("name", name.into());
    }
    let permission = patch.get("permission").and_then(Value::as_str);
    if let Some(permission) = permission.and_then(known_permission) {
        next.insert("permission", permission.into());
    }
    if let Some(enabled) = patch.get("memoryEnabled").filter(|value| value.as_bool().is_some()) {
        next.insert("memoryEnabled", enabled.clone());
    }
    // Off-lists apply from the next message, so they never stop a reply.
    for (key, skills) in [("disabledSkills", true), ("disabledMcpServerIds", false)] {
        let Some(value) = patch.get(key) else { continue };
        match off_list(Some(value), skills) {
            Some(list) => {
                next.insert(key, list);
            }
            None => {
                next.remove(key);
            }
        }
    }
    let change = parse_workspace_approval_change(patch)?;
    if permission == Some("full") {
        // An older client choosing Full: Never ask with shell and files allowed, so drop any own
        // mode or grants.
        next.remove("approvalMode");
        next.remove("macGrants");
    } else if let Some(change) = change {
        let approval = workspace_approval_patch(&Value::Object(next.clone()), change);
        if let Some(permission) = approval.permission {
            next.insert("permission", permission.into());
        }
        match approval.approval_mode {
            Some(mode) => {
                next.insert("approvalMode", mode.as_str().into());
            }
            None => {
                next.remove("approvalMode");
            }
        }
        match &approval.mac_grants {
            Some(grants) => {
                next.insert("macGrants", mac_grants_value(grants));
            }
            None => {
                next.remove("macGrants");
            }
        }
    }
    Ok(next)
}
