//! The workspace service over an in-memory store that records what it stopped, in order. Shared
//! with the desktop's parity tests, which add the stores that live above this crate.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Object, Value, json};
use aiden_remote_host::scratch_workspace::{ScratchDirectory, create_scratch_workspace_directory};
use aiden_remote_host::workspace_service::{
    FinishFollowThrough, FinishMemoryMove, FolderStat, NoWorkspaceHost, SaveGuard, WorkspaceEvent, WorkspaceHost,
    WorkspaceService,
};

/// A step of a change that a test can act on or fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    CancelGenerations,
    RemoveRecord,
    RemoveArtifacts(String),
    ForgetApprovalRules(String),
    ForgetToolApprovals(String),
    RevokeDesignGrants(String),
    RemoveDesignCanvas(String, Option<String>),
    ForgetDesignApps(String, String),
    AfterFolderChanged { id: String, folder: String, previous: String },
    BeginMemoryMove,
}

type Hook = Box<dyn Fn(&Step) -> Result<(), String> + Send + Sync>;
type FollowThrough = Box<dyn Fn(&str) -> Result<Option<FinishFollowThrough>, String> + Send + Sync>;
type Track = Box<dyn Fn() -> Box<dyn Send> + Send + Sync>;

/// What a test sets before it starts the service.
pub struct Setup {
    pub existing: Vec<Object>,
    pub save_error: Option<&'static str>,
    pub hook: Hook,
    pub follow_through: FollowThrough,
    pub track: Track,
    pub folder_missing: Box<dyn Fn(&Object) -> bool + Send + Sync>,
    pub realpath: fn(&str) -> String,
    pub is_directory: bool,
    pub moves_memory: bool,
    pub bumps_updated_at: bool,
    /// Real hidden folders under this directory; `None` for the plain fixture.
    pub hidden_root: Option<PathBuf>,
}

impl Setup {
    pub fn new(existing: impl IntoIterator<Item = Object>) -> Self {
        Self {
            existing: existing.into_iter().collect(),
            save_error: None,
            hook: Box::new(|_| Ok(())),
            follow_through: Box::new(|_| Ok(None)),
            track: Box::new(|| Box::new(())),
            folder_missing: Box::new(|_| false),
            realpath: str::to_owned,
            is_directory: true,
            moves_memory: false,
            bumps_updated_at: false,
            hidden_root: None,
        }
    }

    pub fn hook(mut self, hook: impl Fn(&Step) -> Result<(), String> + Send + Sync + 'static) -> Self {
        self.hook = Box::new(hook);
        self
    }

    pub fn start(self) -> (WorkspaceService, FakeHost) {
        let registry = self.existing.iter().map(|entry| (id_of(entry), entry.clone())).collect();
        let state = Arc::new(Mutex::new(State { registry, ..State::default() }));
        let host = FakeHost { setup: Arc::new(self), state };
        (WorkspaceService::new(Arc::new(host.clone())), host)
    }
}

/// A change to a record.
pub type RecordChange = Box<dyn FnOnce(&mut Object) + Send>;

#[derive(Default)]
pub struct State {
    pub registry: Vec<(String, Object)>,
    pub events: Vec<String>,
    pub saved: Vec<Object>,
    pub reported: Vec<Value>,
    pub changed: usize,
    pub trashed: Vec<PathBuf>,
    pub chat_owners: HashSet<String>,
    pub chats_in: HashMap<String, Vec<String>>,
    /// Run once each, right after a read returned what was there before.
    pub after_read: VecDeque<RecordChange>,
    changing: HashSet<String>,
    ids: usize,
}

/// A handle on the fixture, so a change can end itself.
#[derive(Clone)]
pub struct FakeHost {
    setup: Arc<Setup>,
    state: Arc<Mutex<State>>,
}

pub fn workspace(overrides: Value) -> Object {
    let mut workspace = json!({
        "id": "workspace-1", "name": "Workspace", "permission": "ask", "createdAt": 1, "updatedAt": 1,
    })
    .as_object()
    .cloned()
    .unwrap();
    for (key, value) in overrides.as_object().unwrap().iter() {
        workspace.insert(key.clone(), value.clone());
    }
    workspace
}

pub fn text(workspace: &Object, key: &str) -> Option<String> {
    workspace.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn id_of(workspace: &Object) -> String {
    text(workspace, "id").unwrap()
}

impl FakeHost {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn events(&self) -> Vec<String> {
        self.state().events.clone()
    }

    pub fn get(&self, id: &str) -> Option<Object> {
        self.state().registry.iter().find(|(known, _)| known == id).map(|(_, workspace)| workspace.clone())
    }

    fn event(&self, event: impl Into<String>) {
        self.state().events.push(event.into());
    }
}

/// Ends a change when dropped, as the app's gate does.
struct Change(FakeHost, String);

impl Drop for Change {
    fn drop(&mut self) {
        self.0.state().changing.remove(&self.1);
    }
}

impl WorkspaceHost for FakeHost {
    fn list_workspaces(&self) -> Result<Vec<Object>, String> {
        Ok(self.state().registry.iter().map(|(_, workspace)| workspace.clone()).collect())
    }

    fn get_workspace(&self, workspace_id: &str) -> Result<Option<Object>, String> {
        let read = self.get(workspace_id);
        let mut state = self.state();
        if let Some(race) = state.after_read.pop_front()
            && let Some((_, current)) = state.registry.iter_mut().find(|(id, _)| id == workspace_id)
        {
            race(current);
        }
        Ok(read)
    }

    fn save_workspace(&self, workspace: &Object, guard: Option<SaveGuard<'_>>) -> Result<Object, String> {
        let id = id_of(workspace);
        let current = self.get(&id);
        if let Some(guard) = guard {
            guard(current.as_ref())?;
        }
        let mut state = self.state();
        state.events.push("save".to_owned());
        if let Some(error) = self.setup.save_error {
            return Err(error.to_owned());
        }
        let mut saved = workspace.clone();
        if self.setup.bumps_updated_at {
            let updated = current.as_ref().and_then(|current| current.get("updatedAt")).and_then(Value::as_f64);
            saved.insert("updatedAt", (updated.unwrap_or_default() + 1.0).into());
        }
        match state.registry.iter_mut().find(|(known, _)| *known == id) {
            Some((_, stored)) => *stored = saved.clone(),
            None => state.registry.push((id, saved.clone())),
        }
        state.saved.push(saved.clone());
        Ok(saved)
    }

    fn remove_workspace(&self, workspace_id: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::RemoveRecord).inspect_err(|_| self.event("remove-record-fail"))?;
        self.event("remove-record");
        self.state().registry.retain(|(id, _)| id != workspace_id);
        Ok(())
    }

    fn begin_mutation(&self, workspace_id: &str) -> Result<Box<dyn Send>, String> {
        if !self.state().changing.insert(workspace_id.to_owned()) {
            return Err("The workspace is already changing.".to_owned());
        }
        Ok(Box::new(Change(self.clone(), workspace_id.to_owned())))
    }

    fn settle_operations(&self, _workspace_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn cancel_generations(&self, _workspace_id: &str) -> Result<(), String> {
        self.event("cancel-generations");
        (self.setup.hook)(&Step::CancelGenerations)
    }

    fn cancel_schedules(&self, _workspace_id: &str) -> Result<(), String> {
        self.event("cancel-schedules");
        Ok(())
    }

    fn resume_schedules(&self, _workspace_id: &str) -> Result<(), String> {
        self.event("resume-schedules");
        Ok(())
    }

    fn close_terminals(&self, _workspace_id: &str) {
        self.event("close-terminal");
    }

    fn close_browser(&self, _workspace_id: &str) {
        self.event("close-browser");
    }

    fn close_follow_through(&self, workspace_id: &str) -> Result<Option<FinishFollowThrough>, String> {
        (self.setup.follow_through)(workspace_id)
    }

    fn remove_artifacts(&self, workspace_id: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::RemoveArtifacts(workspace_id.to_owned()))
    }

    fn forget_approval_rules(&self, workspace_id: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::ForgetApprovalRules(workspace_id.to_owned()))
    }

    fn forget_tool_approvals(&self, workspace_id: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::ForgetToolApprovals(workspace_id.to_owned()))
    }

    fn revoke_design_grants(&self, workspace_root: &str) {
        (self.setup.hook)(&Step::RevokeDesignGrants(workspace_root.to_owned())).unwrap();
    }

    fn remove_design_canvas(&self, workspace_id: &str, folder: Option<&str>) -> Result<(), String> {
        (self.setup.hook)(&Step::RemoveDesignCanvas(workspace_id.to_owned(), folder.map(str::to_owned)))
    }

    fn forget_design_apps(&self, workspace_id: &str, folder: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::ForgetDesignApps(workspace_id.to_owned(), folder.to_owned()))
    }

    fn track_design_operation(&self) -> Box<dyn Send> {
        (self.setup.track)()
    }

    fn create_scratch_directory(&self) -> Result<ScratchDirectory, String> {
        Ok(ScratchDirectory { name: "Scratch".to_owned(), folder_path: "/tmp/aiden-scratch-test".into() })
    }

    fn realpath(&self, path: &str) -> Result<String, String> {
        Ok((self.setup.realpath)(path))
    }

    fn stat(&self, _path: &str) -> Result<FolderStat, String> {
        Ok(FolderStat { is_directory: self.setup.is_directory, ..FolderStat::default() })
    }

    fn remove_empty_directory(&self, path: &Path) -> Result<(), String> {
        self.event("remove-empty-directory");
        if self.setup.hidden_root.is_none() {
            return Ok(());
        }
        std::fs::remove_dir(path).map_err(|error| error.to_string())
    }

    fn no_workspace(&self) -> Option<&dyn NoWorkspaceHost> {
        self.setup.hidden_root.is_some().then_some(self as &dyn NoWorkspaceHost)
    }

    fn folder_missing(&self, workspace: &Object) -> Result<bool, String> {
        Ok((self.setup.folder_missing)(workspace))
    }

    fn after_folder_changed(&self, workspace: &Object, previous_folder: &str) -> Result<(), String> {
        (self.setup.hook)(&Step::AfterFolderChanged {
            id: id_of(workspace),
            folder: text(workspace, "folderPath").unwrap(),
            previous: previous_folder.to_owned(),
        })
    }

    fn begin_folder_memory_move(
        &self,
        workspace_id: &str,
        previous_folder: &str,
        next_folder: &str,
    ) -> Result<Option<FinishMemoryMove>, String> {
        (self.setup.hook)(&Step::BeginMemoryMove)?;
        if !self.setup.moves_memory {
            return Ok(None);
        }
        self.event(format!("memory-intent {workspace_id} {previous_folder} -> {next_folder}"));
        let host = self.clone();
        Ok(Some(Box::new(move |saved| host.event(format!("memory-finish saved={saved}")))))
    }

    fn create_id(&self) -> String {
        if self.setup.hidden_root.is_none() {
            return "workspace-new".to_owned();
        }
        let mut state = self.state();
        state.ids += 1;
        format!("hidden-{}", state.ids)
    }

    fn now(&self) -> i64 {
        123
    }

    fn changed(&self) {
        self.state().changed += 1;
    }

    fn report(&self, event: WorkspaceEvent) {
        self.state().reported.push(match event {
            WorkspaceEvent::Added(kind) => {
                json!({ "event": "workspace_added", "props": { "kind": kind.as_str() } })
            }
            WorkspaceEvent::ApprovalModeChanged(mode) => json!({
                "event": "approval_mode_changed",
                "props": { "mode": mode.map_or("global", |mode| mode.as_str()), "scope": "workspace" },
            }),
        });
    }

    fn log_error(&self, _area: &str, _message: &str, _error: &str) {}
}

impl NoWorkspaceHost for FakeHost {
    fn create_directory(&self) -> Result<PathBuf, String> {
        let root = self.setup.hidden_root.as_ref().unwrap().join("chat-folders");
        let mut turn = self.state().ids;
        let created = create_scratch_workspace_directory(&root, &mut |max| {
            turn += 1;
            turn % max
        })?;
        Ok(created.folder_path)
    }

    fn workspace_ids_with_chats(&self) -> Result<HashSet<String>, String> {
        Ok(self.state().chat_owners.clone())
    }

    fn chat_ids_in(&self, workspace_id: &str) -> Result<Vec<String>, String> {
        Ok(self.state().chats_in.get(workspace_id).cloned().unwrap_or_default())
    }

    fn trash(&self, folder: &Path) -> Result<(), String> {
        self.state().trashed.push(folder.to_owned());
        std::fs::remove_dir_all(folder).map_err(|error| error.to_string())
    }
}
