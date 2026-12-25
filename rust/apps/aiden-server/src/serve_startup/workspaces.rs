//! The server's workspaces (`packages/cli/src/workspaces.ts`, `workspace-application.ts`): the
//! records in `<agentDir>/workspaces.json` behind the shared [`WorkspaceService`]. The control
//! command and a paired phone change them through one service, so whatever runs in a workspace
//! stops before its access or record changes, and scheduled tasks come back if the change fails.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_approvals::approval_mode::ApprovalMode;
use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_chats::store::ChatStoreError;
use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_remote_host::files::WorkspaceEnvironmentStore;
use aiden_remote_host::ports::WorkspacesPort;
use aiden_remote_host::scratch_workspace::ScratchDirectory;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_service::{
    ALREADY_REGISTERED, FolderCreationOptions, FolderIdentity, MutationOptions, SaveGuard, WorkspaceHost,
    WorkspaceService,
};
use aiden_remote_host::workspaces::WorkspaceApplicationPort;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_server::chats::WorkspaceAdmission;
use aiden_skills::workspace_gate::WorkspaceMutationGate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use tokio::time::timeout;

use super::{
    CliBackgroundSubagents, CliScheduler, DaemonChats, OutputSink, WorkspaceMutationHook, atomic_json,
    ensure_private_dir_0700, read_json, remote_daemon_command, serde_to_aiden_json, with_exclusive_file_lock,
};
use crate::serve_lifetime::acquire_lease;

/// How long a workspace's replies may take to stop.
const REPLIES_SETTLEMENT: Duration = Duration::from_secs(10);
const REPLIES_DID_NOT_STOP: &str = "Aiden could not stop this workspace before changing its access.";

/// Computes the deterministic CLI workspace id `cli-<sha256(folder)[..24]>` (`workspaceId` in `workspaces.ts`).
pub fn cli_workspace_id(canonical_folder: &str) -> String {
    let hash = Sha256::digest(canonical_folder.as_bytes());
    let hex: String = hash.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("cli-{hex}")
}

fn validate_access_tier(tier: &str) -> Result<&'static str, String> {
    match tier {
        "full" => Ok("full"),
        "ask" => Ok("ask"),
        "none" => Ok("none"),
        _ => Err("Invalid workspace access tier.".to_owned()),
    }
}

/// Workspace record persisted in `<agentDir>/workspaces.json` (matches TS `CliWorkspace` and
/// `daemon_turns::CliWorkspace`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliWorkspaceRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) folder_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canonical_path: Option<String>,
    pub(crate) access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scratch: Option<bool>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed_worktree: Option<Value>,
    /// What this server does not use. It stays in the file and is never shown as if it applied.
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl CliWorkspaceRecord {
    fn to_cli_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), json!(self.id));
        obj.insert("name".to_owned(), json!(self.name));
        obj.insert("folderPath".to_owned(), json!(self.folder_path));
        obj.insert("permission".to_owned(), json!(self.access));
        obj.insert("access".to_owned(), json!(self.access));
        if self.scratch == Some(true) {
            obj.insert("scratch".to_owned(), json!(true));
        }
        obj.insert("createdAt".to_owned(), json!(self.created_at));
        obj.insert("updatedAt".to_owned(), json!(self.updated_at));
        if let Some(mem) = self.memory_enabled {
            obj.insert("memoryEnabled".to_owned(), json!(mem));
        }
        if let Some(ref wt) = self.managed_worktree {
            obj.insert("managedWorktree".to_owned(), wt.clone());
        }
        Value::Object(obj)
    }

    pub(super) fn to_remote_object(&self) -> aiden_json::Object {
        let mut obj = aiden_json::Object::new();
        obj.insert("id", self.id.as_str().into());
        obj.insert("name", self.name.as_str().into());
        if !self.folder_path.is_empty() {
            obj.insert("folderPath", self.folder_path.as_str().into());
        }
        obj.insert("permission", self.access.as_str().into());
        if self.scratch == Some(true) {
            obj.insert("scratch", true.into());
        }
        obj.insert("createdAt", (self.created_at as f64).into());
        obj.insert("updatedAt", (self.updated_at as f64).into());
        if let Some(mem) = self.memory_enabled {
            obj.insert("memoryEnabled", mem.into());
        }
        if let Some(ref wt) = self.managed_worktree {
            obj.insert("managedWorktree", serde_to_aiden_json(wt));
        }
        obj
    }

    /// The record `workspace` describes; `current` keeps what this server does not use.
    fn from_workspace(workspace: &aiden_json::Object, current: Option<&Self>, now_ms: i64) -> Result<Self, String> {
        let text = |key: &str| workspace.get(key).and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
        let access = validate_access_tier(&text("permission"))?.to_owned();
        let mut extra = current.map(|current| current.extra.clone()).unwrap_or_default();
        for (key, value) in workspace.iter() {
            const OWN: [&str; 9] = [
                "id",
                "name",
                "folderPath",
                "permission",
                "scratch",
                "createdAt",
                "updatedAt",
                "memoryEnabled",
                "managedWorktree",
            ];
            if !OWN.contains(&key.as_str()) {
                extra.insert(key.clone(), super::aiden_json_to_serde(value));
            }
        }
        // Aiden's own server writes the tier under both names.
        if let Some(permission) = extra.get_mut("permission") {
            *permission = json!(access);
        }
        Ok(Self {
            id: text("id"),
            name: text("name"),
            folder_path: text("folderPath"),
            canonical_path: current.and_then(|current| current.canonical_path.clone()),
            access,
            scratch: workspace.get("scratch").and_then(aiden_json::Value::as_bool),
            created_at: current.map_or(now_ms, |current| current.created_at),
            updated_at: now_ms,
            memory_enabled: workspace.get("memoryEnabled").and_then(aiden_json::Value::as_bool),
            managed_worktree: workspace.get("managedWorktree").map(super::aiden_json_to_serde),
            extra,
        })
    }
}

fn workspace_file(agent_dir: &Path) -> PathBuf {
    agent_dir.join("workspaces.json")
}

pub(crate) fn load_workspaces(agent_dir: &Path) -> Result<Vec<CliWorkspaceRecord>, String> {
    let records: Vec<CliWorkspaceRecord> = read_json(&workspace_file(agent_dir))?.unwrap_or_default();
    for rec in &records {
        validate_access_tier(&rec.access)?;
    }
    Ok(records)
}

fn save_workspaces(agent_dir: &Path, workspaces: &[CliWorkspaceRecord]) -> Result<(), String> {
    for rec in workspaces {
        validate_access_tier(&rec.access)?;
    }
    atomic_json(&workspace_file(agent_dir), workspaces)
}

pub(crate) fn canonical_folder_matches(folder_path: &str) -> bool {
    if folder_path.is_empty() {
        return false;
    }
    let path = Path::new(folder_path);
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    fs::canonicalize(path).ok().is_some_and(|real| real.to_string_lossy() == folder_path)
}

fn scratch_directory_name(token: &str) -> String {
    const FIRST: &[&str] = &["amber", "cedar", "coral", "ember", "fern", "harbor", "linden", "meadow"];
    const SECOND: &[&str] = &["breeze", "canyon", "cove", "glade", "ridge", "river", "summit", "trail"];
    const THIRD: &[&str] = &["atelier", "bench", "desk", "folio", "loom", "notebook", "studio", "workshop"];
    let digest = Sha256::digest(format!("{token}:scratch").as_bytes());
    format!(
        "{}-{}-{}",
        FIRST[usize::from(digest[0]) % FIRST.len()],
        SECOND[usize::from(digest[1]) % SECOND.len()],
        THIRD[usize::from(digest[2]) % THIRD.len()],
    )
}

type WorkspaceStep = Arc<dyn Fn(String) -> BoxFut<'static, Result<(), String>> + Send + Sync>;

/// What stops in a workspace before it changes, and what comes back after.
pub(super) struct WorkspaceStops {
    replies: WorkspaceStep,
    schedules: WorkspaceStep,
    resume_schedules: WorkspaceStep,
}

impl WorkspaceStops {
    /// Nothing runs: the control command without a server.
    fn none() -> Self {
        let nothing: WorkspaceStep = Arc::new(|_| Box::pin(async { Ok(()) }));
        Self { replies: Arc::clone(&nothing), schedules: Arc::clone(&nothing), resume_schedules: nothing }
    }

    /// The running server's replies, background subagents and scheduled tasks.
    pub(super) fn of(
        chats: &Arc<DaemonChats>,
        scheduler: &Arc<CliScheduler>,
        background: Option<&Arc<CliBackgroundSubagents>>,
    ) -> Self {
        let (chats, background) = (Arc::clone(chats), background.cloned());
        let (cancelled, resumed) = (Arc::clone(scheduler), Arc::clone(scheduler));
        Self {
            replies: Arc::new(move |workspace_id| {
                let (chats, background) = (Arc::clone(&chats), background.clone());
                Box::pin(async move { stop_replies(&chats, background.as_deref(), &workspace_id).await })
            }),
            schedules: Arc::new(move |workspace_id| {
                let scheduler = Arc::clone(&cancelled);
                Box::pin(async move { scheduler.service.cancel_workspace(&workspace_id).await })
            }),
            resume_schedules: Arc::new(move |workspace_id| {
                let scheduler = Arc::clone(&resumed);
                Box::pin(async move { scheduler.service.resume_workspace(&workspace_id).await })
            }),
        }
    }
}

/// `cancelGeneration`: every reply in the workspace ends before the workspace changes.
async fn stop_replies(
    chats: &DaemonChats,
    background: Option<&CliBackgroundSubagents>,
    workspace_id: &str,
) -> Result<(), String> {
    if let Some(background) = background {
        background.workspace_revoked(workspace_id).await?;
    }
    let listed = match chats.chat_store.list(Some(workspace_id)) {
        Ok(listed) => listed,
        // No chat was ever saved in this profile.
        Err(ChatStoreError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    let ids: Vec<&str> = listed.iter().filter_map(|chat| chat.get("id").and_then(aiden_json::Value::as_str)).collect();
    for id in &ids {
        chats.cancel_chat(id, "workspace_access_revoked").await;
    }
    let settled = async {
        for id in &ids {
            chats.wait_for_chat_idle(id).await;
        }
    };
    timeout(REPLIES_SETTLEMENT, settled).await.map_err(|_| REPLIES_DID_NOT_STOP.to_owned())
}

/// Runs `future` to its end from any thread, off the caller's own runtime.
pub(super) fn run_to_end<T: Send>(future: impl Future<Output = Result<T, String>> + Send) -> Result<T, String> {
    let handle = tokio::runtime::Handle::try_current().ok();
    let run = || match handle {
        Some(handle) => handle.block_on(future),
        None => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?
            .block_on(future),
    };
    std::thread::scope(|scope| {
        scope.spawn(run).join().unwrap_or_else(|_| Err("The workspace change stopped unexpectedly.".to_owned()))
    })
}

/// The records, and what the shared service stops around a change of one.
pub(super) struct CliWorkspaceHost {
    agent_dir: PathBuf,
    stops: WorkspaceStops,
    /// `workspaceMutationGate`: the one gate of everything that runs in this server's workspaces.
    pub(super) mutations: Arc<WorkspaceMutationGate>,
    /// `workspaceOperationRegistry`: the file and Git work running in them.
    pub(super) operations: Arc<WorkspaceOperationRegistry>,
    #[allow(clippy::type_complexity, reason = "the listeners of one event")]
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    stderr: OutputSink,
}

impl CliWorkspaceHost {
    /// Changes the saved records under their lock, then tells the listeners.
    fn change<T>(&self, change: impl FnOnce(&mut Vec<CliWorkspaceRecord>) -> Result<T, String>) -> Result<T, String> {
        let result = with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut records = load_workspaces(&self.agent_dir)?;
            let result = change(&mut records)?;
            save_workspaces(&self.agent_dir, &records)?;
            Ok(result)
        });
        let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener();
        }
        result
    }

    /// `aiden: ${area}: ${message}` on the server's own output.
    pub(super) fn log(&self, area: &str, message: &str) {
        (self.stderr)(&format!("aiden: {area}: {message}\n"));
    }

    /// A private folder of this server's own beside its workspaces.
    pub(super) fn private_folder(&self, name: &str) -> Result<PathBuf, String> {
        let folder = self.agent_dir.join(name);
        ensure_private_dir_0700(&folder)?;
        Ok(folder)
    }
}

impl WorkspaceHost for CliWorkspaceHost {
    fn list_workspaces(&self) -> Result<Vec<aiden_json::Object>, String> {
        Ok(load_workspaces(&self.agent_dir)?.iter().map(CliWorkspaceRecord::to_remote_object).collect())
    }
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<aiden_json::Object>, String> {
        let records = load_workspaces(&self.agent_dir)?;
        Ok(records.iter().find(|record| record.id == workspace_id).map(CliWorkspaceRecord::to_remote_object))
    }
    fn save_workspace(
        &self,
        workspace: &aiden_json::Object,
        guard: Option<SaveGuard<'_>>,
    ) -> Result<aiden_json::Object, String> {
        self.change(|records| {
            let id = workspace.get("id").and_then(aiden_json::Value::as_str).unwrap_or_default();
            let index = records.iter().position(|record| record.id == id);
            let current = index.map(|index| &records[index]);
            if let Some(guard) = guard {
                guard(current.map(CliWorkspaceRecord::to_remote_object).as_ref())?;
            }
            let record = CliWorkspaceRecord::from_workspace(workspace, current, self.now())?;
            let saved = record.to_remote_object();
            match index {
                Some(index) => records[index] = record,
                None => records.push(record),
            }
            Ok(saved)
        })
    }
    fn remove_workspace(&self, workspace_id: &str) -> Result<(), String> {
        self.change(|records| {
            records.retain(|record| record.id != workspace_id);
            Ok(())
        })
    }

    fn begin_mutation(&self, workspace_id: &str) -> Result<Box<dyn Send>, String> {
        let mutation = self.mutations.begin(workspace_id).map_err(|refusal| refusal.to_string())?;
        Ok(Box::new(mutation))
    }
    fn settle_operations(&self, workspace_id: &str) -> Result<(), String> {
        self.operations.cancel_and_settle(workspace_id, None, None)
    }
    fn cancel_generations(&self, workspace_id: &str) -> Result<(), String> {
        run_to_end((self.stops.replies)(workspace_id.to_owned()))
    }
    fn cancel_schedules(&self, workspace_id: &str) -> Result<(), String> {
        run_to_end((self.stops.schedules)(workspace_id.to_owned()))
    }
    fn resume_schedules(&self, workspace_id: &str) -> Result<(), String> {
        run_to_end((self.stops.resume_schedules)(workspace_id.to_owned()))
    }

    fn create_scratch_directory(&self) -> Result<ScratchDirectory, String> {
        let root = self.private_folder("scratch")?;
        let token = uuid::Uuid::new_v4().to_string();
        let mut name = scratch_directory_name(&token);
        if root.join(&name).exists() {
            name = format!("{name}-{}", &token[..6]);
        }
        let folder = root.join(&name);
        ensure_private_dir_0700(&folder)?;
        Ok(ScratchDirectory { name, folder_path: fs::canonicalize(&folder).unwrap_or(folder) })
    }
    fn create_id(&self) -> String {
        format!("w-{}", uuid::Uuid::new_v4())
    }
    fn now(&self) -> i64 {
        SystemClock::new().now_ms()
    }
    fn log_error(&self, area: &str, message: &str, error: &str) {
        self.log(area, &format!("{message} {error}"));
    }
}

/// The server's workspaces: the control command's and the paired phones' one way to change them.
#[derive(Clone)]
pub(crate) struct CliWorkspaceRuntime {
    pub(super) host: Arc<CliWorkspaceHost>,
    pub(super) service: Arc<WorkspaceService>,
    before_workspace_mutation: Option<WorkspaceMutationHook>,
}

impl CliWorkspaceRuntime {
    pub(super) fn new(
        agent_dir: PathBuf,
        stops: WorkspaceStops,
        before_workspace_mutation: Option<WorkspaceMutationHook>,
        stderr: OutputSink,
    ) -> Self {
        let host = Arc::new(CliWorkspaceHost {
            agent_dir,
            stops,
            mutations: Arc::default(),
            operations: Arc::default(),
            listeners: Mutex::default(),
            stderr,
        });
        let service = Arc::new(WorkspaceService::new(Arc::clone(&host) as Arc<dyn WorkspaceHost>));
        Self { host, service, before_workspace_mutation }
    }

    pub(crate) fn offline(agent_dir: PathBuf) -> Self {
        Self::new(agent_dir, WorkspaceStops::none(), None, Arc::new(|line| eprint!("{line}")))
    }

    /// `onWorkspacesChanged`: runs after every save or removal, whoever asked for it.
    pub(super) fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.host.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    /// `admitWorkspace`: a copied chat is not saved into a workspace that is changing.
    pub(super) fn fork_admission(&self) -> Arc<dyn Fn(&str) -> WorkspaceAdmission + Send + Sync> {
        let mutations = Arc::clone(&self.host.mutations);
        Arc::new(move |workspace_id| match mutations.admit(workspace_id) {
            Ok(admission) => {
                let admission = Arc::new(admission);
                let held = Arc::clone(&admission);
                WorkspaceAdmission {
                    is_aborted: Box::new(move || held.aborted()),
                    release: Box::new(move || admission.release()),
                }
            }
            Err(_) => WorkspaceAdmission { is_aborted: Box::new(|| true), release: Box::new(|| {}) },
        })
    }

    pub(super) fn list_records(&self) -> Result<Vec<CliWorkspaceRecord>, String> {
        load_workspaces(&self.host.agent_dir)
    }

    pub(super) fn get_record(&self, id: &str) -> Result<Option<CliWorkspaceRecord>, String> {
        Ok(self.list_records()?.into_iter().find(|w| w.id == id))
    }

    /// `workspace add`: a folder that is already a workspace is refused (`createFromFolder`).
    fn add_folder(&self, raw_folder: &str) -> Result<CliWorkspaceRecord, String> {
        let resolved = if Path::new(raw_folder).is_absolute() {
            PathBuf::from(raw_folder)
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(raw_folder)
        };
        let canonical = fs::canonicalize(&resolved)
            .map_err(|e| format!("Workspace folder does not exist or cannot be resolved ({raw_folder}): {e}"))?;
        let meta = fs::metadata(&canonical)
            .map_err(|e| format!("Cannot inspect workspace folder {}: {e}", canonical.display()))?;
        if !meta.is_dir() {
            return Err(format!("Workspace path is not a directory: {}", canonical.display()));
        }
        let folder_path = canonical.to_string_lossy().into_owned();
        let name = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("workspace").to_owned();
        let id = cli_workspace_id(&folder_path);
        let now_ms = self.host.now();
        self.host.change(|list| {
            if list.iter().any(|w| w.folder_path == folder_path || w.id == id) {
                return Err(ALREADY_REGISTERED.to_owned());
            }
            let record = CliWorkspaceRecord {
                id,
                name,
                folder_path: folder_path.clone(),
                canonical_path: Some(folder_path),
                access: "ask".to_owned(),
                scratch: None,
                created_at: now_ms,
                updated_at: now_ms,
                memory_enabled: None,
                managed_worktree: None,
                extra: Map::new(),
            };
            list.push(record.clone());
            Ok(record)
        })
    }

    /// Changes a workspace off the async threads: whatever runs in it stops first.
    async fn change<T: Send + 'static>(
        &self,
        change: impl FnOnce(&WorkspaceService) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let service = Arc::clone(&self.service);
        tokio::task::spawn_blocking(move || change(&service)).await.map_err(|error| error.to_string())?
    }

    async fn update_access(&self, target: &str, tier: &str) -> Result<CliWorkspaceRecord, String> {
        let tier = validate_access_tier(tier).map_err(|_| "Expected access <id> <full|ask|none>.".to_owned())?;
        let id = self.find_target(target)?.ok_or_else(|| "Workspace not found.".to_owned())?.id;
        if let Some(ref hook) = self.before_workspace_mutation {
            hook(id.clone()).await;
        }
        let changed = id.clone();
        self.change(move |service| {
            service.update(&changed, &aiden_json::json!({ "permission": tier }), MutationOptions::default())
        })
        .await?;
        self.get_record(&id)?.ok_or_else(|| "Workspace not found.".to_owned())
    }

    async fn remove_target(&self, target: &str) -> Result<CliWorkspaceRecord, String> {
        let existing = self.find_target(target)?.ok_or_else(|| "Workspace not found.".to_owned())?;
        let id = existing.id.clone();
        self.change(move |service| service.remove(&id, MutationOptions::default())).await?;
        Ok(existing)
    }

    fn find_target(&self, target: &str) -> Result<Option<CliWorkspaceRecord>, String> {
        let resolved = if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(target)
        };
        let resolved_str = fs::canonicalize(&resolved).unwrap_or(resolved).to_string_lossy().into_owned();
        Ok(self.list_records()?.into_iter().find(|entry| entry.id == target || entry.folder_path == resolved_str))
    }

    fn created(&self, workspace: &aiden_json::Object) -> Result<CliWorkspaceRecord, String> {
        let id = workspace.get("id").and_then(aiden_json::Value::as_str).unwrap_or_default();
        self.get_record(id)?.ok_or_else(|| "Workspace not found.".to_owned())
    }

    /// Executes a `workspace <subcommand>` control operation.
    pub async fn command(&self, args: &[String]) -> Result<Value, String> {
        const USAGE: &str = "Usage: workspace list | add <path> | remove <id> | access <id> <full|ask|none> | scratch";
        let action = args.first().map_or("list", String::as_str);
        match action {
            "list" => {
                if args.len() > 1 {
                    return Err(USAGE.to_owned());
                }
                let list: Vec<Value> = self.list_records()?.iter().map(CliWorkspaceRecord::to_cli_json).collect();
                Ok(Value::Array(list))
            }
            "scratch" => {
                if args.len() != 1 {
                    return Err(USAGE.to_owned());
                }
                Ok(self.created(&self.service.create_scratch()?)?.to_cli_json())
            }
            "add" => {
                if args.len() != 2 {
                    return Err(format!(
                        "Unexpected arguments for `workspace add` (use `aiden workspace access <id> <full|ask|none>` after adding). {USAGE}"
                    ));
                }
                let target = args[1].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.add_folder(target)?.to_cli_json())
            }
            "remove" => {
                if args.len() != 2 {
                    return Err(USAGE.to_owned());
                }
                let target = args[1].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.remove_target(target).await?.to_cli_json())
            }
            "access" => {
                if args.len() != 3 {
                    return Err("Expected access <id> <full|ask|none>.".to_owned());
                }
                let target = args[1].as_str();
                let tier = args[2].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.update_access(target, tier).await?.to_cli_json())
            }
            _ => Err(USAGE.to_owned()),
        }
    }
}

impl WorkspacesPort for CliWorkspaceRuntime {
    fn list(&self) -> HostResult<Vec<aiden_json::Value>> {
        let records = self.list_records().map_err(HostError::msg)?;
        Ok(records
            .iter()
            .map(|r| aiden_remote_host::workspaces::project_workspace(&r.to_remote_object(), ApprovalMode::Ask, None))
            .collect())
    }
}

impl WorkspaceEnvironmentStore for CliWorkspaceRuntime {
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<aiden_json::Object>> {
        self.service.get(workspace_id).map_err(HostError::msg)
    }
}

/// Runs a change whose checks may refuse with a [`HostError`], so a paired phone still gets the
/// refusal's own code rather than only its text.
fn checked<T>(
    assert_current: &(dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    change: impl FnOnce(&dyn Fn(&aiden_json::Object) -> Result<(), String>) -> Result<T, String>,
) -> HostResult<T> {
    let refusal = std::cell::RefCell::new(None);
    let check = |current: &aiden_json::Object| {
        assert_current(current).map_err(|error| {
            let message = error.to_string();
            *refusal.borrow_mut() = Some(error);
            message
        })
    };
    change(&check).map_err(|message| refusal.take().unwrap_or_else(|| HostError::msg(message)))
}

/// What a phone's folder choice is compared with.
fn folder_fields(folder: &FolderIdentity) -> aiden_json::Object {
    let mut fields = aiden_json::Object::new();
    fields.insert("canonicalPath", folder.canonical_path.as_str().into());
    fields.insert("filesystemDevice", folder.filesystem_device.clone().unwrap_or_default().into());
    fields.insert("filesystemInode", folder.filesystem_inode.clone().unwrap_or_default().into());
    fields
}

impl WorkspaceApplicationPort for CliWorkspaceRuntime {
    fn list(&self) -> HostResult<Vec<aiden_json::Object>> {
        self.service.list().map_err(HostError::msg)
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<aiden_json::Object>> {
        self.service.get(workspace_id).map_err(HostError::msg)
    }

    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<aiden_json::Object>> {
        let input = aiden_json::json!({ "name": name, "permission": permission });
        Box::pin(async move { self.service.create(&input).map_err(HostError::msg) })
    }

    fn create_scratch(&self) -> BoxFut<'_, HostResult<aiden_json::Object>> {
        Box::pin(async move { self.service.create_scratch().map_err(HostError::msg) })
    }

    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<aiden_json::Object>> {
        let created = checked(assert_current, |check| {
            let check_folder = |folder: &FolderIdentity| check(&folder_fields(folder));
            let options = FolderCreationOptions { from_path: true, assert_current: Some(&check_folder) };
            self.service.create_from_folder(folder_path, name, options)
        });
        Box::pin(async move { created })
    }

    fn update(
        &self,
        workspace_id: &str,
        patch: &aiden_json::Object,
        assert_current: &(dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<aiden_json::Object> {
        checked(assert_current, |check| {
            let before_save =
                |current: Option<&aiden_json::Object>| check(current.unwrap_or(&aiden_json::Object::new()));
            let options = MutationOptions { assert_current: Some(check), before_save: Some(&before_save) };
            self.service.update(workspace_id, &aiden_json::Value::Object(patch.clone()), options)
        })
    }

    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        checked(assert_current, |check| {
            self.service.remove(workspace_id, MutationOptions { assert_current: Some(check), before_save: None })
        })
    }
}

/// Offline-capable admin entry point for `aiden workspace …` (`workspaceCommand` in `workspaces.ts`).
pub async fn workspace_admin_command(agent_dir: &Path, args: &[String], env: &EnvSnapshot) -> Result<Value, String> {
    match remote_daemon_command(agent_dir, "workspace", args, env).await {
        Ok(val) => return Ok(val),
        Err(err) if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED")) => {}
        Err(err) => return Err(err.message),
    }
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let runtime = CliWorkspaceRuntime::offline(agent_dir.to_path_buf());
    let res = runtime.command(args).await;
    lease.release();
    res
}
