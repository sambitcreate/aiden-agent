//! port-of: main/services/workspace-worktree-application-service.test.ts
//!
//! The TS tests drive the service with in-memory host dependencies; [`Fake`] is that object. TS
//! awaits are synchronous calls here, so "Git deletion must wait for terminal exit" is checked by
//! recording the event log at the moment terminals are closed.

use std::path::{Path, PathBuf};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass, workspace_approval_policy};
use aiden_git::CancelToken;
use aiden_json::{Value, json};
use aiden_worktrees::file_io::{ManagedWorktreeFileIoCode, transfer_copy};
use aiden_worktrees::{
    CreateWorktreeOptions, GitCreatedWorktree, GitDeleteWorktreeResult, MAX_PROVISIONED_BYTES,
    ManagedWorktreeCreatedEvent, ManagedWorktreeDeletionLifecycle, ManagedWorktreeDirtyState, ManagedWorktreeRecord,
    ManagedWorktreeRootIdentity, ManagedWorktreeSnapshotCapture, ResolvedWorkspace, ServiceResult,
    WorkspaceWorktreeDependencies, WorktreeServiceError, create_workspace_worktree_application_service,
};

const OWNER: &str = "document-1";

fn expected_reserve() -> u64 {
    if cfg!(target_os = "macos") { MAX_PROVISIONED_BYTES } else { 0 }
}

fn created_mobile(branch: &str) -> GitCreatedWorktree {
    GitCreatedWorktree {
        path: PathBuf::from("/aiden/worktrees/mobile"),
        workspace_path: PathBuf::from("/aiden/worktrees/mobile"),
        repository_path: PathBuf::from("/canonical/source"),
        worktree_git_dir: PathBuf::from("/canonical/source/.git/worktrees/mobile"),
        ownership_token: "a".repeat(64),
        worktree_device: 1,
        worktree_inode: 2,
        created_from_head: "b".repeat(40),
        head: "b".repeat(40),
        branch: branch.to_owned(),
    }
}

/// `DesignGrantRegistry`: grants issued for a folder end when that folder's worktree goes.
#[derive(Default)]
struct DesignGrants {
    grants: Vec<(String, PathBuf, bool)>,
}

impl DesignGrants {
    fn issue(&mut self, chat: &str, root: &Path) -> usize {
        self.grants.push((chat.to_owned(), root.to_path_buf(), true));
        self.grants.len() - 1
    }
    fn resolve(&self, grant: usize) -> Option<&str> {
        self.grants.get(grant).filter(|grant| grant.2).map(|grant| grant.0.as_str())
    }
    fn revoke_root(&mut self, root: &Path) {
        for grant in &mut self.grants {
            if grant.1 == root {
                grant.2 = false;
            }
        }
    }
}

type Hook = Box<dyn FnMut(&ManagedWorktreeCreatedEvent) -> ServiceResult<()>>;
type Restore = Box<dyn FnMut() -> GitCreatedWorktree>;

/// The in-memory host of one TS test.
struct Fake {
    events: Vec<String>,
    /// TS `creationOnlyDeps` creates without logging; the workflow test logs each create.
    record_create: bool,
    source: Value,
    /// What `environment.resolve(source)` returns (a test may make it differ from `run`).
    resolve_source: Option<Value>,
    managed: Option<Value>,
    run_folder: PathBuf,
    run_workspace: Value,
    worktree_root: PathBuf,
    snapshot_root: PathBuf,
    create_admissions: Vec<(PathBuf, u64)>,
    create_reserves: Vec<Option<i64>>,
    fail_create_capacity: bool,
    fail_provisioning: bool,
    provisioned: usize,
    created_template: Option<GitCreatedWorktree>,
    dirty: ManagedWorktreeDirtyState,
    expand_calls: usize,
    fail_expansion: bool,
    capture_snapshots: bool,
    deleted_refs: Vec<(String, String)>,
    fail_ref_delete: bool,
    lifecycle_seen: Option<Option<ManagedWorktreeDeletionLifecycle>>,
    fail_git_deletion: bool,
    jobs_still_running: bool,
    /// Another change holds the workspace.
    already_changing: bool,
    capacity_paths: Vec<PathBuf>,
    workspace_path_exists: bool,
    /// `resolveRootSourceWorkspaceId`: `None` keeps the trait's own answer.
    root_source: Option<Option<String>>,
    fail_clock: bool,
    now: i64,
    on_created: Option<Hook>,
    analytics: Vec<String>,
    design_grants: DesignGrants,
    events_at_close_terminals: Option<Vec<String>>,
    restore: Option<Restore>,
    saved: Option<Value>,
    logged: Vec<String>,
    workspace_id: String,
    snapshot_ids: usize,
}

impl Fake {
    fn new(source: Value) -> Self {
        let folder = PathBuf::from(source.get("folderPath").and_then(Value::as_str).unwrap_or_default());
        Self {
            events: Vec::new(),
            record_create: true,
            run_workspace: source.clone(),
            source,
            resolve_source: None,
            managed: None,
            run_folder: folder,
            worktree_root: PathBuf::from("/aiden/worktrees"),
            snapshot_root: PathBuf::from("/aiden/worktree-snapshots"),
            create_admissions: Vec::new(),
            create_reserves: Vec::new(),
            fail_create_capacity: false,
            fail_provisioning: false,
            provisioned: 0,
            created_template: None,
            dirty: ManagedWorktreeDirtyState { head: "b".repeat(40), ..ManagedWorktreeDirtyState::default() },
            expand_calls: 0,
            fail_expansion: false,
            capture_snapshots: false,
            deleted_refs: Vec::new(),
            fail_ref_delete: false,
            lifecycle_seen: None,
            fail_git_deletion: false,
            jobs_still_running: false,
            already_changing: false,
            capacity_paths: Vec::new(),
            workspace_path_exists: false,
            root_source: None,
            fail_clock: false,
            now: 3,
            on_created: None,
            analytics: Vec::new(),
            design_grants: DesignGrants::default(),
            events_at_close_terminals: None,
            restore: None,
            saved: None,
            logged: Vec::new(),
            workspace_id: "workspace-managed".to_owned(),
            snapshot_ids: 0,
        }
    }

    fn source_id(&self) -> String {
        self.source.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
    }
}

impl WorkspaceWorktreeDependencies for Fake {
    fn resolve(&mut self, workspace_id: &str, _for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>> {
        if workspace_id == self.source_id() {
            let workspace = self.resolve_source.clone().unwrap_or_else(|| self.source.clone());
            return Ok(Some(ResolvedWorkspace { folder_path: self.run_folder.clone(), workspace }));
        }
        Ok(self.managed.clone().map(|managed| ResolvedWorkspace {
            folder_path: PathBuf::from(managed.get("folderPath").and_then(Value::as_str).unwrap_or_default()),
            workspace: managed,
        }))
    }

    fn environment_run(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)> {
        assert_eq!(workspace_id, self.source_id());
        Ok((
            ResolvedWorkspace { folder_path: self.run_folder.clone(), workspace: self.run_workspace.clone() },
            CancelToken::new(),
        ))
    }

    fn environment_run_record(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(Value, CancelToken)> {
        let managed = self.managed.clone().expect("runRecord needs a managed workspace");
        assert_eq!(Some(workspace_id), managed.get("id").and_then(Value::as_str));
        Ok((managed, CancelToken::new()))
    }

    fn root_source_workspace_id(&mut self, workspace_id: &str, workspace: &Value) -> Option<String> {
        self.root_source.clone().unwrap_or_else(|| {
            let saved = ManagedWorktreeRecord::from_workspace(workspace)?.source_workspace_id?;
            (saved != workspace_id).then_some(saved)
        })
    }

    fn ensure_worktree_root(&mut self) -> ServiceResult<PathBuf> {
        Ok(self.worktree_root.clone())
    }

    fn ensure_snapshot_root(&mut self) -> ServiceResult<PathBuf> {
        Ok(self.snapshot_root.clone())
    }

    fn create_worktree(
        &mut self,
        folder_path: &Path,
        root: &Path,
        branch: &str,
        _cancel: &CancelToken,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree> {
        if self.record_create {
            self.events.push(format!("create:{}:{}:{branch}", folder_path.display(), root.display()));
        }
        self.create_reserves.push(options.and_then(|options| options.additional_allocation_bytes));
        let mut created = self.created_template.clone().unwrap_or_else(|| created_mobile(branch));
        created.branch = branch.to_owned();
        Ok(created)
    }

    fn rollback_worktree(
        &mut self,
        _folder: &Path,
        _created: &GitCreatedWorktree,
        _provisioned: &[String],
    ) -> ServiceResult<()> {
        self.events.push("rollback".to_owned());
        Ok(())
    }

    fn delete_managed_worktree(
        &mut self,
        _managed: &ManagedWorktreeRecord,
        _cancel: &CancelToken,
        lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        self.lifecycle_seen = Some(lifecycle.cloned());
        self.events.push("delete-git".to_owned());
        if self.fail_git_deletion {
            return Err("git worktree remove failed".into());
        }
        Ok(GitDeleteWorktreeResult { branch_deleted: true })
    }

    fn managed_worktree_deletion_pending(&mut self, _managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        Ok(false)
    }

    fn managed_worktree_registered(&mut self, _managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        Ok(false)
    }

    fn managed_worktree_usable(&mut self, _managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        Ok(false)
    }

    fn finalize_managed_worktree_deletion(&mut self, _managed: &ManagedWorktreeRecord) -> ServiceResult<()> {
        self.events.push("finalize".to_owned());
        Ok(())
    }

    fn workspace_path_exists(&mut self, _path: &Path) -> ServiceResult<bool> {
        Ok(self.workspace_path_exists)
    }

    fn check_create_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()> {
        self.create_admissions.push((root.to_path_buf(), estimated_bytes));
        if self.fail_create_capacity {
            return Err("Disk capacity could not be verified.".into());
        }
        Ok(())
    }

    fn check_snapshot_capacity(&mut self, root: &Path, _estimated_bytes: u64) -> ServiceResult<()> {
        self.capacity_paths.push(root.to_path_buf());
        Ok(())
    }

    fn provision_included_files(
        &mut self,
        _source_root: &Path,
        _worktree_path: &Path,
        _cancel: &CancelToken,
        _on_provisioned: &mut dyn FnMut(&str),
    ) -> ServiceResult<Vec<String>> {
        self.provisioned += 1;
        if self.fail_provisioning {
            return Err("provisioning failed".into());
        }
        Ok(Vec::new())
    }

    fn repository_paths(&mut self, folder_path: &Path) -> ServiceResult<(PathBuf, PathBuf)> {
        Ok((folder_path.to_path_buf(), PathBuf::from(format!("{}/.git", folder_path.display()))))
    }

    fn dirty_state(&mut self, _repository: &Path, _worktree: &Path) -> ServiceResult<ManagedWorktreeDirtyState> {
        Ok(self.dirty.clone())
    }

    fn expand_ignored_paths(
        &mut self,
        _repository: &Path,
        _worktree: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        self.expand_calls += 1;
        // Mirrors a large ignored tree exceeding Git's bounded output buffer.
        if self.fail_expansion {
            return Err("git output limit exceeded".into());
        }
        Ok(Some(ignored_paths.to_vec()))
    }

    fn snapshot_content_bytes(&mut self, _repository: &Path, _worktree: &Path) -> ServiceResult<u64> {
        Ok(0)
    }

    fn capture_worktree_snapshot(
        &mut self,
        _repository: &Path,
        _worktree: &Path,
        snapshot_id: &str,
        _cancel: &CancelToken,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture> {
        if !self.capture_snapshots {
            return Err("unexpected snapshot".into());
        }
        self.events.push("capture".to_owned());
        Ok(ManagedWorktreeSnapshotCapture {
            snapshot_ref: format!("refs/aiden/snapshots/{snapshot_id}"),
            commit: "c".repeat(40),
            tree: "d".repeat(40),
            head: "b".repeat(40),
        })
    }

    fn delete_snapshot_ref(
        &mut self,
        _repository: &Path,
        snapshot_id: &str,
        expected_commit: &str,
    ) -> ServiceResult<bool> {
        self.deleted_refs.push((snapshot_id.to_owned(), expected_commit.to_owned()));
        Ok(!self.fail_ref_delete)
    }

    fn supports_restore_deleted_checkout(&self) -> bool {
        self.restore.is_some()
    }

    fn restore_deleted_checkout(
        &mut self,
        _managed: &ManagedWorktreeRecord,
        _root: &Path,
        _workspace_subpath: &str,
        commit: &mut dyn FnMut(&mut Self, &GitCreatedWorktree) -> ServiceResult<()>,
        _cancel: &CancelToken,
    ) -> ServiceResult<GitCreatedWorktree> {
        let restored = (self.restore.as_mut().expect("restore"))();
        commit(self, &restored)?;
        Ok(restored)
    }

    fn save_workspace(&mut self, workspace: Value) -> ServiceResult<Value> {
        self.events.push("save".to_owned());
        self.managed = Some(workspace.clone());
        self.saved = Some(workspace.clone());
        Ok(workspace)
    }

    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.events.push(format!("remove:{workspace_id}"));
        self.managed = None;
        Ok(())
    }

    fn revoke_design_grants(&mut self, workspace_root: &Path) {
        self.design_grants.revoke_root(workspace_root);
    }

    fn begin_workspace_mutation(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        if self.already_changing {
            return Err("The workspace is already changing.".into());
        }
        self.events.push("begin-mutation".to_owned());
        Ok(())
    }

    fn finish_workspace_mutation(&mut self, _workspace_id: &str) {
        self.events.push("finish-mutation".to_owned());
    }

    fn workspace_is_changing(&mut self, _workspace_id: &str) -> bool {
        false
    }

    fn cancel_workspace_operations(&mut self, _workspace_id: &str, _except: &CancelToken) -> ServiceResult<()> {
        self.events.push("cancel-operations".to_owned());
        Ok(())
    }

    fn close_workspace_terminals(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        self.events.push("close-terminals".to_owned());
        self.events_at_close_terminals = Some(self.events.clone());
        Ok(())
    }

    fn close_workspace_git_watcher(&mut self, workspace_id: &str) {
        self.events.push(format!("close-git-watcher:{workspace_id}"));
    }

    fn cancel_workspace_generation(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        self.events.push("cancel-generation".to_owned());
        Ok(())
    }

    fn close_workspace_follow_through(&mut self, _workspace_id: &str) -> ServiceResult<bool> {
        self.events.push("stop-jobs".to_owned());
        if self.jobs_still_running {
            return Err("A job is still running".into());
        }
        Ok(false)
    }

    fn cancel_workspace_schedules(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        self.events.push("cancel-schedules".to_owned());
        Ok(())
    }

    fn resume_workspace_schedules(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        self.events.push("resume-schedules".to_owned());
        Ok(())
    }

    fn create_workspace_id(&mut self) -> String {
        self.workspace_id.clone()
    }

    fn random_uuid(&mut self) -> String {
        self.snapshot_ids += 1;
        format!("00000000-0000-4000-8000-{:012}", self.snapshot_ids)
    }

    fn now(&mut self) -> ServiceResult<i64> {
        if self.fail_clock {
            return Err("clock unavailable".into());
        }
        Ok(self.now)
    }

    fn notify_changed(&mut self, _created: Option<&Value>) {
        self.events.push("notify".to_owned());
    }

    fn log_error(&mut self, area: &str, message: &str, _error: &str) {
        self.logged.push(message.to_owned());
        self.events.push(format!("log:{area}"));
    }

    fn on_worktree_created(&mut self, event: &ManagedWorktreeCreatedEvent) -> ServiceResult<()> {
        match self.on_created.as_mut() {
            Some(hook) => hook(event),
            None => Ok(()),
        }
    }

    fn report_analytics_event(&mut self, event: &str) {
        self.analytics.push(event.to_owned());
    }
}

fn source_workspace() -> Value {
    json!({
        "id": "workspace-source",
        "name": "Source",
        "folderPath": "/canonical/source",
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 2,
    })
}

fn id_of(workspace: &Value) -> String {
    workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// ts: shared managed-worktree workflow preserves creation rollback gates and destructive deletion ordering
#[test]
fn shared_managed_worktree_workflow_preserves_creation_rollback_gates_and_destructive_deletion_ordering() {
    let source = source_workspace();
    let mut service = create_workspace_worktree_application_service(Fake::new(source.clone()));

    let created = service.create(OWNER, "workspace-source", "feature/mobile", Some("Mobile Workspace")).unwrap();
    assert_eq!(service.dependencies.analytics, vec!["worktree_created".to_owned()]);
    assert_eq!(id_of(&created), "workspace-managed");
    assert_eq!(created.get("name").and_then(Value::as_str), Some("Mobile Workspace"));
    assert_eq!(created.get("permission"), source.get("permission"));
    assert_eq!(
        service.dependencies.events,
        vec!["create:/canonical/source:/aiden/worktrees:feature/mobile", "save", "notify"]
    );

    service.dependencies.events.clear();
    let created_folder = PathBuf::from(created.get("folderPath").and_then(Value::as_str).unwrap());
    let worktree_grant = service.dependencies.design_grants.issue("chat-in-worktree", &created_folder);
    let source_grant = service.dependencies.design_grants.issue("chat-in-source", Path::new("/canonical/source"));
    let mut validated: Vec<String> = Vec::new();
    let mut validate_recording = |workspace: &Value| -> ServiceResult<()> {
        validated.push(format!("validate:{}", id_of(workspace)));
        Ok(())
    };
    let removed = service.remove(OWNER, &id_of(&created), Some(&mut validate_recording), false).unwrap();
    let mut events = validated.clone();
    events.extend(service.dependencies.events.iter().cloned());
    let mut at_terminals = validated.clone();
    at_terminals.extend(service.dependencies.events_at_close_terminals.clone().unwrap());
    assert_eq!(
        at_terminals,
        vec!["validate:workspace-managed", "begin-mutation", "cancel-operations", "close-terminals"],
        "Git deletion must wait for terminal exit"
    );
    assert!(removed.branch_deleted);
    assert_eq!(
        events,
        vec![
            "validate:workspace-managed",
            "begin-mutation",
            "cancel-operations",
            "close-terminals",
            "cancel-generation",
            "stop-jobs",
            "cancel-schedules",
            "delete-git",
            "remove:workspace-managed",
            "finalize",
            "notify",
            "finish-mutation",
            "close-git-watcher:workspace-managed",
        ]
    );
    assert_eq!(
        service.dependencies.design_grants.resolve(worktree_grant),
        None,
        "deleting the worktree ends its design grants"
    );
    assert!(service.dependencies.design_grants.resolve(source_grant).is_some());
    let reserve = expected_reserve();
    assert_eq!(
        service.dependencies.create_reserves,
        vec![(reserve > 0).then_some(reserve as i64)],
        "create delegates combined allocation admission to createWorktree"
    );
    assert_eq!(service.dependencies.create_admissions, vec![(PathBuf::from("/aiden/worktrees/mobile"), reserve)]);

    // A deletion that fails still closes the watcher; the next read re-observes.
    let again = service.create(OWNER, "workspace-source", "feature/retry", Some("Retry Workspace")).unwrap();
    service.dependencies.events.clear();
    service.dependencies.jobs_still_running = true;
    let error = service.remove(OWNER, &id_of(&again), None, false).unwrap_err();
    assert!(error.message.contains("job is still running"));
    assert!(!service.dependencies.events.contains(&"delete-git".to_owned()), "a live job keeps its checkout");
    service.dependencies.jobs_still_running = false;
    service.dependencies.fail_git_deletion = true;
    let error = service.remove(OWNER, &id_of(&again), None, false).unwrap_err();
    assert!(error.message.contains("git worktree remove failed"));
    assert!(
        !service.dependencies.events.contains(&format!("remove:{}", id_of(&again))),
        "the record stays when Git deletion fails"
    );
    assert_eq!(service.dependencies.events.last(), Some(&format!("close-git-watcher:{}", id_of(&again))));

    service.dependencies.analytics.clear();
    service.dependencies.fail_provisioning = true;
    let error = service.create(OWNER, "workspace-source", "feature/rolled-back", None).unwrap_err();
    assert!(error.message.contains("provisioning failed"));
    assert!(service.dependencies.analytics.is_empty(), "a rolled-back checkout was never created");
}

fn read_dir_names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// ts: dirty removal snapshots before deletion, admits Git objects on the object store volume, and lets force skip the advisory ignored scan
#[test]
fn dirty_removal_snapshots_before_deletion_admits_git_objects_on_the_object_store_volume_and_lets_force_skip_the_advisory_ignored_scan()
 {
    let base = tempfile::Builder::new().prefix("aiden-svc-test-").tempdir().unwrap();
    let base_path = std::fs::canonicalize(base.path()).unwrap();
    let worktree_path = base_path.join("managed");
    let repository_path = base_path.join("repository");
    let snapshot_root = base_path.join("snapshots");
    std::fs::create_dir_all(repository_path.join(".git").join("worktrees").join("managed")).unwrap();
    std::fs::create_dir(&worktree_path).unwrap();
    std::fs::create_dir(&snapshot_root).unwrap();
    std::fs::write(worktree_path.join(".env"), "SECRET=1\n").unwrap();
    let (device, inode) = aiden_worktrees::directory_identity(&worktree_path).unwrap();

    let managed = json!({
        "id": "workspace-managed",
        "name": "Managed",
        "folderPath": worktree_path.to_string_lossy(),
        "permission": "ask",
        "createdAt": 3,
        "updatedAt": 3,
        "managedWorktree": {
            "repositoryPath": repository_path.to_string_lossy(),
            "worktreePath": worktree_path.to_string_lossy(),
            "worktreeGitDir": repository_path.join(".git").join("worktrees").join("managed").to_string_lossy(),
            "branch": "codex/managed",
            "ownershipToken": "a".repeat(64),
            "worktreeDevice": device as f64,
            "worktreeInode": inode as f64,
            "createdFromHead": "b".repeat(40),
            "provisionedFiles": [".env"],
        },
    });
    let mut fake = Fake::new(json!({ "id": "workspace-source", "folderPath": repository_path.to_string_lossy() }));
    fake.managed = Some(managed.clone());
    fake.snapshot_root = snapshot_root.clone();
    fake.capture_snapshots = true;
    fake.workspace_path_exists = true;
    fake.now = 4;
    fake.dirty = ManagedWorktreeDirtyState {
        head: "b".repeat(40),
        uncommitted: 1,
        ignored: 1,
        ignored_paths: vec![".env".to_owned()],
    };
    let mut service = create_workspace_worktree_application_service(fake);
    let keep_record = |service: &mut aiden_worktrees::WorkspaceWorktreeApplicationService<Fake>| {
        service.dependencies.managed = Some(managed.clone());
    };
    let interesting = |events: &[String]| -> Vec<String> {
        events
            .iter()
            .filter(|event| {
                ["capture", "delete-git", "finalize"].contains(&event.as_str()) || event.starts_with("remove:")
            })
            .map(|event| if event.starts_with("remove:") { "remove".to_owned() } else { event.clone() })
            .collect()
    };

    let removed = service.remove(OWNER, "workspace-managed", None, false).unwrap();
    assert!(removed.branch_deleted);
    assert_eq!(interesting(&service.dependencies.events), vec!["capture", "delete-git", "remove", "finalize"]);
    // The safe path classifies ignored records before deleting.
    assert_eq!(service.dependencies.expand_calls, 1);
    // Git objects are written through the repository's common directory, so the object-byte share
    // is admitted against that filesystem, not the checkout's.
    assert!(
        service.dependencies.capacity_paths.contains(&PathBuf::from(format!("{}/.git", repository_path.display())))
    );
    assert!(!service.dependencies.capacity_paths.contains(&repository_path));

    let lifecycle = service.dependencies.lifecycle_seen.clone().unwrap().unwrap();
    let snapshot = lifecycle.snapshot.clone().unwrap();
    assert_eq!(snapshot.snapshot_ref, format!("refs/aiden/snapshots/{}", snapshot.id));
    assert_eq!(snapshot.tree, "d".repeat(40));
    assert_eq!(lifecycle.provisioned_ignored, vec![".env".to_owned()]);

    // The durable manifest was written before deletion ran.
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(snapshot_root.join(&snapshot.id).join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["state"], "ready");
    assert_eq!(manifest["workspaceId"], "workspace-managed");
    let provisioned: Vec<&str> = manifest["provisionedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["relativePath"].as_str().unwrap())
        .collect();
    assert_eq!(provisioned, vec![".env"]);

    // An unknown ignored file blocks safe removal before any snapshot work.
    keep_record(&mut service);
    service.dependencies.dirty = ManagedWorktreeDirtyState {
        head: "b".repeat(40),
        uncommitted: 0,
        ignored: 1,
        ignored_paths: vec!["unknown.env".to_owned()],
    };
    service.dependencies.lifecycle_seen = None;
    let error = service.remove(OWNER, "workspace-managed", None, false).unwrap_err();
    assert!(error.message.contains("ignored files Aiden did not provision"));
    assert_eq!(service.dependencies.lifecycle_seen, None);

    // Force still snapshots when it can, and it must not run the advisory ignored-path expansion at
    // all: a confirmed destructive removal cannot be blocked by a scan whose failure mode is an
    // output-limit error.
    keep_record(&mut service);
    service.dependencies.dirty = ManagedWorktreeDirtyState {
        head: "b".repeat(40),
        uncommitted: 1,
        ignored: 1,
        ignored_paths: vec!["unknown.env".to_owned()],
    };
    let expansions_before_force = service.dependencies.expand_calls;
    service.dependencies.fail_expansion = true;
    service.remove(OWNER, "workspace-managed", None, true).unwrap();
    assert_eq!(service.dependencies.expand_calls, expansions_before_force);
    let forced = service.dependencies.lifecycle_seen.clone().unwrap();
    assert_eq!(forced.as_ref().map(|lifecycle| lifecycle.force), Some(true));
    assert!(forced.and_then(|lifecycle| lifecycle.snapshot).is_some());

    // A snapshot that cannot publish its manifest must not leave the synthetic ref or its private
    // blobs behind.
    keep_record(&mut service);
    service.dependencies.dirty = ManagedWorktreeDirtyState {
        head: "b".repeat(40),
        uncommitted: 1,
        ignored: 1,
        ignored_paths: vec![".env".to_owned()],
    };
    service.dependencies.fail_expansion = false;
    service.dependencies.deleted_refs.clear();
    let snapshots_before = read_dir_names(&snapshot_root);
    service.dependencies.fail_clock = true;
    let error = service.remove(OWNER, "workspace-managed", None, false).unwrap_err();
    assert!(error.message.contains("clock unavailable"));
    assert_eq!(service.dependencies.deleted_refs.len(), 1);
    assert_eq!(service.dependencies.deleted_refs[0].1, "c".repeat(40));
    let new_entries: Vec<String> =
        read_dir_names(&snapshot_root).into_iter().filter(|entry| !snapshots_before.contains(entry)).collect();
    assert_eq!(new_entries, Vec::<String>::new());

    // A failed CAS rollback preserves the private directory and stops even a forced deletion, so an
    // orphaned ref cannot be mistaken for a clean retry.
    let deletions_before = service.dependencies.events.iter().filter(|event| *event == "delete-git").count();
    service.dependencies.fail_ref_delete = true;
    let error = service.remove(OWNER, "workspace-managed", None, true).unwrap_err();
    assert!(error.message.contains("left artifacts requiring review"));
    assert_eq!(service.dependencies.events.iter().filter(|event| *event == "delete-git").count(), deletions_before);
    assert_eq!(read_dir_names(&snapshot_root).len(), snapshots_before.len() + 1);
}

fn identity_of(path: &Path) -> ManagedWorktreeRootIdentity {
    let (device, inode) = aiden_worktrees::directory_identity(&std::fs::canonicalize(path).unwrap()).unwrap();
    ManagedWorktreeRootIdentity { path: path.to_path_buf(), device: device.to_string(), inode: inode.to_string() }
}

/// ts: snapshot copies canonicalize aliased identity paths without accepting replacement roots
#[test]
fn snapshot_copies_canonicalize_aliased_identity_paths_without_accepting_replacement_roots() {
    let base = tempfile::Builder::new().prefix("aiden-transfer-alias-").tempdir_in("/tmp").unwrap();
    let base = std::fs::canonicalize(base.path()).unwrap();
    let original = base.join("original");
    let alias = base.join("alias");
    let snapshot = base.join("snapshot");
    std::fs::create_dir(&original).unwrap();
    std::fs::create_dir(&snapshot).unwrap();
    std::os::unix::fs::symlink(&original, &alias).unwrap();
    std::fs::write(original.join(".env"), "SECRET=1\n").unwrap();
    let identity = identity_of(&original);
    let snapshot_identity = identity_of(&snapshot);
    transfer_copy(&identity, ".env", &snapshot_identity, "blob", 1024, Some(0o600)).unwrap();
    assert_eq!(std::fs::read_to_string(snapshot.join("blob")).unwrap(), "SECRET=1\n");
    transfer_copy(&snapshot_identity, "blob", &identity, "copied.env", 1024, Some(0o600)).unwrap();
    assert_eq!(std::fs::read_to_string(original.join("copied.env")).unwrap(), "SECRET=1\n");
    // An arbitrary alias to the SAME inode must fail in the wrapper too.
    let ancestor = base.join("ancestor");
    std::os::unix::fs::symlink(&base, &ancestor).unwrap();
    for unsafe_path in [alias.clone(), ancestor.join("original")] {
        let unsafe_identity = ManagedWorktreeRootIdentity { path: unsafe_path.clone(), ..identity.clone() };
        let error =
            transfer_copy(&unsafe_identity, ".env", &snapshot_identity, "unsafe", 1024, Some(0o600)).unwrap_err();
        assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeSource);
        let error =
            transfer_copy(&snapshot_identity, "blob", &unsafe_identity, "unsafe.env", 1024, Some(0o600)).unwrap_err();
        assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeDestination);
    }
    std::fs::rename(&original, base.join("held")).unwrap();
    std::fs::create_dir(&original).unwrap();
    std::fs::write(original.join(".env"), "OUTSIDE=1\n").unwrap();
    let error = transfer_copy(&identity, ".env", &snapshot_identity, "outside", 1024, Some(0o600)).unwrap_err();
    assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeSource);
    let error = transfer_copy(&snapshot_identity, "blob", &identity, "outside.env", 1024, Some(0o600)).unwrap_err();
    assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeDestination);
    assert_eq!(read_dir_names(&original), vec![".env".to_owned()]);
    assert_eq!(read_dir_names(&snapshot), vec!["blob".to_owned()]);
    std::fs::remove_dir_all(&original).unwrap();
    let error = transfer_copy(&identity, ".env", &snapshot_identity, "missing", 1024, Some(0o600)).unwrap_err();
    assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeSource);
    let error = transfer_copy(&snapshot_identity, "blob", &identity, "missing.env", 1024, Some(0o600)).unwrap_err();
    assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeDestination);
}

fn hook_source() -> Value {
    source_workspace()
}

fn with_fields(mut workspace: Value, fields: Value) -> Value {
    let object = workspace.as_object_mut().unwrap();
    for (key, value) in fields.as_object().unwrap().iter() {
        object.insert(key.clone(), value.clone());
    }
    workspace
}

/// ts: a new worktree keeps its workspace's approval settings, and an uncustomized one follows the global mode
#[test]
fn a_new_worktree_keeps_its_workspaces_approval_settings_and_an_uncustomized_one_follows_the_global_mode() {
    let ask_source = with_fields(
        hook_source(),
        json!({ "approvalMode": "ask", "macGrants": { "shell": true, "computer-use": true } }),
    );
    let created = create_workspace_worktree_application_service(Fake::new(ask_source))
        .create(OWNER, "workspace-source", "feature/ask", Some("Ask Workspace"))
        .unwrap();
    assert_eq!(created.get("approvalMode").and_then(Value::as_str), Some("ask"));
    let grants = created.get("macGrants").and_then(Value::as_object).unwrap();
    assert_eq!(grants.get("shell"), Some(&Value::Bool(true)));
    assert_eq!(grants.get("computer-use"), Some(&Value::Bool(true)));
    assert_eq!(grants.len(), 2);
    // On a Mac set to Never ask, the worktree of an Ask workspace still asks.
    let policy = workspace_approval_policy(Some(&created), ApprovalMode::Never);
    assert_eq!(policy.mode, ApprovalMode::Ask);
    assert!(policy.customized);
    let mut classes: Vec<&str> = policy.mac_grants.iter().map(|grant| grant.as_str()).collect();
    classes.sort_unstable();
    assert_eq!(classes, vec![MacGrantClass::ComputerUse.as_str(), MacGrantClass::Shell.as_str()]);

    let plain = create_workspace_worktree_application_service(Fake::new(hook_source()))
        .create(OWNER, "workspace-source", "feature/plain", Some("Plain Workspace"))
        .unwrap();
    assert!(plain.get("approvalMode").is_none());
    assert!(plain.get("macGrants").is_none());
    assert_eq!(workspace_approval_policy(Some(&plain), ApprovalMode::Never).mode, ApprovalMode::Never);
    assert_eq!(workspace_approval_policy(Some(&plain), ApprovalMode::Auto).mode, ApprovalMode::Auto);
}

/// ts: a source workspace whose approval mode changes mid-create rolls the worktree back
#[test]
fn a_source_workspace_whose_approval_mode_changes_mid_create_rolls_the_worktree_back() {
    let ask_source = with_fields(hook_source(), json!({ "approvalMode": "ask" }));
    let mut fake = Fake::new(ask_source.clone());
    // The re-read just before saving sees the person switch to Never ask.
    fake.resolve_source = Some(with_fields(ask_source, json!({ "approvalMode": "never" })));
    let mut service = create_workspace_worktree_application_service(fake);
    let error = service.create(OWNER, "workspace-source", "feature/raced", None).unwrap_err();
    assert!(error.message.contains("source workspace changed"));
    assert!(!service.dependencies.events.contains(&"save".to_owned()), "the stale approval settings are never saved");
}

/// One recorded hook run: payload, scopes, workspace root, and session.
type RecordedHookRun = (aiden_hooks::types::HookPayload, Vec<aiden_hooks::types::HookScope>, String, Option<String>);

/// A recording `HookDispatcher` (TS test's `dispatcher`).
struct RecordingDispatcher {
    runs: std::sync::Mutex<Vec<RecordedHookRun>>,
    events: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl aiden_hooks::types::HookDispatcher for RecordingDispatcher {
    async fn dispatch(
        &self,
        _event: aiden_hooks::types::HookEvent,
        payload: aiden_hooks::types::HookPayload,
        context: aiden_hooks::types::HookDispatchContext,
    ) -> Result<aiden_hooks::types::HookOutcome, String> {
        self.events.lock().unwrap().push("hook".to_owned());
        self.runs.lock().unwrap().push((
            payload,
            context.scopes.clone(),
            context.cwd.clone(),
            context.idempotency_key.clone(),
        ));
        Ok(aiden_hooks::types::HookOutcome {
            ran_hooks: vec!["install".to_owned()],
            system_messages: Some(vec!["dependencies installed".to_owned()]),
            ..Default::default()
        })
    }

    fn has_hooks(
        &self,
        event: aiden_hooks::types::HookEvent,
        _scopes: &[aiden_hooks::types::HookScope],
        _tool_name: Option<&str>,
    ) -> bool {
        event == aiden_hooks::types::HookEvent::WorktreeSetup
    }
}

/// ts: a new managed worktree runs the source workspace's WorktreeSetup hooks inside the new checkout
#[test]
fn a_new_managed_worktree_runs_the_source_workspaces_worktree_setup_hooks_inside_the_new_checkout() {
    use std::sync::Arc;
    let dispatcher = Arc::new(RecordingDispatcher { runs: Default::default(), events: Default::default() });
    let notices = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mut fake = Fake::new(hook_source());
    fake.record_create = false;
    let hook_dispatcher = Arc::clone(&dispatcher);
    let hook_notices = Arc::clone(&notices);
    fake.on_created = Some(Box::new(move |event: &ManagedWorktreeCreatedEvent| {
        let input = aiden_hooks::surface::WorktreeSetupHookInput {
            source_folder_path: event.source_folder_path.to_string_lossy().into_owned(),
            source_root: event.source_root.to_string_lossy().into_owned(),
            worktree_path: event.worktree_path.to_string_lossy().into_owned(),
            workspace_path: event.workspace_path.to_string_lossy().into_owned(),
            workspace_id: id_of(&event.workspace),
            branch: event.branch.clone(),
        };
        let source: Arc<dyn aiden_hooks::types::HookDispatcher> = hook_dispatcher.clone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let lines = runtime
            .block_on(aiden_hooks::surface::run_worktree_setup_hooks(&input, Arc::new(move || Arc::clone(&source))));
        hook_notices.lock().unwrap().extend(lines);
        Ok(())
    }));
    let mut service = create_workspace_worktree_application_service(fake);

    let created = service.create(OWNER, "workspace-source", "feature/mobile", Some("Mobile Workspace")).unwrap();
    assert_eq!(id_of(&created), "workspace-managed");
    let mut events = service.dependencies.events.clone();
    events.extend(dispatcher.events.lock().unwrap().iter().cloned());
    assert_eq!(
        events,
        vec!["save", "notify", "hook"],
        "the hook runs once the worktree is saved, before create returns"
    );
    let runs = dispatcher.runs.lock().unwrap();
    let (payload, scopes, cwd, _key) = &runs[0];
    assert_eq!(cwd, "/aiden/worktrees/mobile");
    assert_eq!(
        scopes,
        &vec![
            aiden_hooks::types::HookScope::Global,
            aiden_hooks::types::HookScope::Workspace { workspace_root: "/canonical/source".to_owned() },
        ]
    );
    assert_eq!(payload.extra.get("worktree_path").and_then(|v| v.as_str()), Some("/aiden/worktrees/mobile"));
    assert_eq!(payload.extra.get("branch").and_then(|v| v.as_str()), Some("feature/mobile"));
    assert_eq!(payload.extra.get("source_root").and_then(|v| v.as_str()), Some("/canonical/source"));
    assert_eq!(payload.session_id, "workspace-managed");
    assert_eq!(*notices.lock().unwrap(), vec!["Hook install: dependencies installed".to_owned()]);
}

/// ts: a WorktreeSetup hook that fails never rolls back the new worktree
#[test]
fn a_worktree_setup_hook_that_fails_never_rolls_back_the_new_worktree() {
    let mut fake = Fake::new(hook_source());
    fake.record_create = false;
    fake.on_created =
        Some(Box::new(|_: &ManagedWorktreeCreatedEvent| Err(WorktreeServiceError::new("npm install failed"))));
    let mut service = create_workspace_worktree_application_service(fake);
    let created = service.create(OWNER, "workspace-source", "feature/mobile", Some("Mobile Workspace")).unwrap();
    assert_eq!(id_of(&created), "workspace-managed");
    assert_eq!(service.dependencies.events, vec!["save", "notify", "log:hooks"]);
}

/// ts: restoring a deleted worktree on a nearly full disk brings the checkout back without the .worktreeinclude copies
#[test]
fn restoring_a_deleted_worktree_on_a_nearly_full_disk_brings_the_checkout_back_without_the_worktreeinclude_copies() {
    let worktree_path = "/aiden/worktrees/fix";
    let workspace = json!({
        "id": "workspace-fix",
        "name": "Fix",
        "folderPath": worktree_path,
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 2,
        "managedWorktree": {
            "repositoryPath": "/canonical/source",
            "worktreePath": worktree_path,
            "branch": "aiden/fix",
            "worktreeGitDir": "/canonical/source/.git/worktrees/fix",
            "ownershipToken": "a".repeat(64),
            "worktreeDevice": 1,
            "worktreeInode": 2,
            "createdFromHead": "b".repeat(40),
        },
    });
    let mut fake = Fake::new(hook_source());
    fake.managed = Some(workspace);
    fake.now = 5;
    fake.fail_create_capacity = true;
    fake.restore = Some(Box::new(move || GitCreatedWorktree {
        path: PathBuf::from(worktree_path),
        workspace_path: PathBuf::from(worktree_path),
        repository_path: PathBuf::from("/canonical/source"),
        worktree_git_dir: PathBuf::from("/canonical/source/.git/worktrees/fix"),
        ownership_token: "c".repeat(64),
        worktree_device: 3,
        worktree_inode: 4,
        created_from_head: "b".repeat(40),
        head: "b".repeat(40),
        branch: "aiden/fix".to_owned(),
    }));
    let mut service = create_workspace_worktree_application_service(fake);

    let restored = service.restore_deleted(OWNER, "workspace-fix").unwrap();
    let token = |workspace: &Value| {
        ManagedWorktreeRecord::from_workspace(workspace).and_then(|managed| managed.ownership_token).unwrap_or_default()
    };
    assert_eq!(token(&restored), "c".repeat(64), "the checkout is back under its new identity");
    assert_eq!(token(service.dependencies.saved.as_ref().unwrap()), "c".repeat(64));
    assert_eq!(service.dependencies.create_admissions, vec![(PathBuf::from(worktree_path), expected_reserve())]);
    assert_eq!(service.dependencies.provisioned, 0, "nothing is copied without room for it");
    assert_eq!(service.dependencies.logged.len(), 1, "the skipped copies are logged");
}

/// rust-only: main's `beginWorkspaceMutation` throws while another change holds the workspace, before anything is touched
#[test]
fn a_worktree_another_change_holds_is_neither_deleted_nor_restored() {
    let mut service = create_workspace_worktree_application_service(Fake::new(hook_source()));
    let created = service.create(OWNER, "workspace-source", "feature/mobile", Some("Mobile")).unwrap();
    service.dependencies.events.clear();
    service.dependencies.already_changing = true;
    service.dependencies.restore = Some(Box::new(|| created_mobile("feature/mobile")));

    for force in [false, true] {
        let refused = service.remove(OWNER, &id_of(&created), None, force).unwrap_err();
        assert_eq!(refused.message, "The workspace is already changing.");
    }
    let refused = service.restore_deleted(OWNER, &id_of(&created)).unwrap_err();
    assert_eq!(refused.message, "The workspace is already changing.");
    // No work stopped, no snapshot, no deletion, and the other change's paused schedules stay paused.
    assert_eq!(service.dependencies.events, Vec::<String>::new());
}

fn source_of(workspace: &Value) -> Option<String> {
    ManagedWorktreeRecord::from_workspace(workspace)?.source_workspace_id
}

/// The source workspace as a managed worktree, with an optional saved root.
fn worktree_source(root: Option<&str>) -> Value {
    let mut managed = json!({
        "repositoryPath": "/canonical/source",
        "worktreePath": "/aiden/worktrees/legacy",
        "branch": "feat/legacy",
        "createdFromHead": "b".repeat(40),
    });
    if let (Some(root), Some(fields)) = (root, managed.as_object_mut()) {
        fields.insert("sourceWorkspaceId", Value::from(root));
    }
    with_fields(hook_source(), json!({ "folderPath": "/aiden/worktrees/legacy", "managedWorktree": managed }))
}

/// rust-only: worktree creation records root sourceWorkspaceId and restoration preserves it
#[test]
fn creation_records_the_root_source_and_restoring_keeps_it() {
    let create = |source: Value| {
        create_workspace_worktree_application_service(Fake::new(source))
            .create(OWNER, "workspace-source", "feat-one", None)
            .unwrap()
    };
    assert_eq!(source_of(&create(hook_source())).as_deref(), Some("workspace-source"));
    // From a worktree, the root stays the source.
    let nested = create(worktree_source(Some("ws-root")));
    assert_eq!(source_of(&nested).as_deref(), Some("ws-root"));

    let mut fake = Fake::new(hook_source());
    let id = id_of(&nested);
    fake.managed = Some(nested);
    fake.restore = Some(Box::new(|| created_mobile("feat-one")));
    let mut service = create_workspace_worktree_application_service(fake);
    let restored = service.restore_deleted(OWNER, &id).unwrap();
    assert_eq!(source_of(&restored).as_deref(), Some("ws-root"));
}

/// rust-only: creating a worktree from a legacy nested worktree records the resolved root, never the parent worktree id
#[test]
fn a_worktree_of_a_legacy_worktree_records_the_resolved_root_never_its_parent() {
    let create = |root: Option<&str>| {
        let mut fake = Fake::new(worktree_source(None));
        fake.root_source = Some(root.map(str::to_owned));
        create_workspace_worktree_application_service(fake)
            .create(OWNER, "workspace-source", "feat/child", None)
            .unwrap()
    };
    assert_eq!(source_of(&create(Some("ws-root"))).as_deref(), Some("ws-root"));
    assert!(create(None).get("managedWorktree").unwrap().get("sourceWorkspaceId").is_none());
}
