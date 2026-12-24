//! port-of: main/services/aiden-remote-workspaces.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::{ApprovalMode, workspace_approval_policy};
use aiden_json::{Object, Value, json};
use aiden_remote_host::operations::contract::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::operations::durable::PersistLedger;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspaces::{
    CloneFile, ConsumedSelection, RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceClonePort,
    WorkspaceGitSummaries, WorkspaceGitSummary, WorkspaceSelectionPort, WorkspaceServiceOptions, project_workspace,
    workspace_revision,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

fn workspace(overrides: Value) -> Object {
    let mut object = json!({
        "id": "workspace-1",
        "name": "Workspace",
        "permission": "ask",
        "createdAt": 1_000,
        "updatedAt": 2_000,
    })
    .as_object()
    .cloned()
    .unwrap();
    if let Some(extra) = overrides.as_object() {
        for (key, value) in extra {
            object.insert(key.as_str(), value.clone());
        }
    }
    object
}

fn revision_ledger() -> IdempotencyLedger {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    IdempotencyLedger::new(
        None,
        LedgerOptions::new(Arc::new(|| 0), Arc::new(|| format!("op_{:032}", NEXT.fetch_add(1, Ordering::SeqCst)))),
    )
    .unwrap()
}

pub(super) struct FakeApplication {
    workspaces: Mutex<Vec<Object>>,
    create_calls: AtomicUsize,
}

impl FakeApplication {
    fn new(initial: Vec<Object>) -> Arc<Self> {
        Arc::new(Self { workspaces: Mutex::new(initial), create_calls: AtomicUsize::new(0) })
    }

    fn list(&self) -> Vec<Object> {
        self.workspaces.lock().unwrap().clone()
    }
}

fn count(app: &FakeApplication) -> usize {
    app.create_calls.load(Ordering::SeqCst)
}

impl WorkspaceApplicationPort for FakeApplication {
    fn list(&self) -> HostResult<Vec<Object>> {
        Ok(self.list())
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        Ok(self.list().into_iter().find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(workspace_id)))
    }

    fn create(&self, name: &str, _permission: &str) -> BoxFut<'_, HostResult<Object>> {
        let call = self.create_calls.fetch_add(1, Ordering::SeqCst) + 2;
        let mut saved = workspace(json!({ "id": format!("workspace-{call}"), "name": name }));
        saved.insert("createdAt", 1_000.into());
        saved.insert("updatedAt", 2_000.into());
        self.workspaces.lock().unwrap().push(saved.clone());
        Box::pin(async move { Ok(saved) })
    }

    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>> {
        let call = self.create_calls.fetch_add(1, Ordering::SeqCst) + 2;
        let mut saved = workspace(json!({
            "id": format!("workspace-{call}"),
            "name": "Scratch",
            "folderPath": "/private/scratch",
        }));
        saved.insert("createdAt", 1_000.into());
        saved.insert("updatedAt", 2_000.into());
        self.workspaces.lock().unwrap().push(saved.clone());
        Box::pin(async move { Ok(saved) })
    }

    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>> {
        let identity = json!({
            "canonicalPath": folder_path,
            "filesystemDevice": "1",
            "filesystemInode": "2",
        });
        let result = match assert_current(identity.as_object().unwrap()) {
            Ok(()) => {
                let call = self.create_calls.fetch_add(1, Ordering::SeqCst) + 2;
                let mut saved = workspace(json!({
                    "id": format!("workspace-{call}"),
                    "name": name.unwrap_or("Selected"),
                    "folderPath": folder_path,
                }));
                saved.insert("createdAt", 1_000.into());
                saved.insert("updatedAt", 2_000.into());
                self.workspaces.lock().unwrap().push(saved.clone());
                Ok(saved)
            }
            Err(error) => Err(error),
        };
        Box::pin(async move { result })
    }

    fn update(
        &self,
        workspace_id: &str,
        patch: &Object,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object> {
        let mut workspaces = self.workspaces.lock().unwrap();
        let index = workspaces
            .iter()
            .position(|workspace| workspace.get("id").and_then(Value::as_str) == Some(workspace_id))
            .ok_or_else(|| HostError::msg("missing"))?;
        assert_current(&workspaces[index])?;
        let updated_at = workspaces[index].get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
        let current = &mut workspaces[index];
        for (key, value) in patch {
            current.insert(key.as_str(), value.clone());
        }
        current.insert("updatedAt", (updated_at + 1.0).into());
        Ok(current.clone())
    }

    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        let mut workspaces = self.workspaces.lock().unwrap();
        if let Some(existing) =
            workspaces.iter().find(|value| value.get("id").and_then(Value::as_str) == Some(workspace_id))
        {
            assert_current(existing)?;
            if existing.get("managedWorktree").is_some() {
                return Err(HostError::msg("Delete worktree through the managed worktree workflow."));
            }
        }
        workspaces.retain(|value| value.get("id").and_then(Value::as_str) != Some(workspace_id));
        Ok(())
    }
}

struct FakeBrowser;

fn consumed_selection() -> ConsumedSelection {
    ConsumedSelection {
        instance_id: "instance-1".into(),
        device_id: "device-1".into(),
        root_id: "root-1".into(),
        policy_revision: "policy-1".into(),
        canonical_root_path: "/approved".into(),
        canonical_path: "/approved/Selected".into(),
        filesystem_device: "1".into(),
        filesystem_inode: "2".into(),
        expires_at: 60_000,
        kind: "directory".into(),
    }
}

impl WorkspaceSelectionPort for FakeBrowser {
    fn consume_selection(&self, _device_id: &str, _selection: &str) -> HostResult<ConsumedSelection> {
        Ok(consumed_selection())
    }

    fn revalidate_consumed_selection(
        &self,
        _device_id: &str,
        claims: &ConsumedSelection,
    ) -> HostResult<ConsumedSelection> {
        Ok(claims.clone())
    }
}

#[derive(Default)]
struct ManualGit {
    reads: Mutex<Vec<String>>,
    summaries: Mutex<Vec<(String, WorkspaceGitSummary)>>,
}

impl ManualGit {
    fn answer(&self, folder: &str, summary: Option<WorkspaceGitSummary>) {
        let mut summaries = self.summaries.lock().unwrap();
        summaries.retain(|(path, _)| path != folder);
        if let Some(summary) = summary {
            summaries.push((folder.to_owned(), summary));
        }
    }

    fn reads(&self) -> Vec<String> {
        self.reads.lock().unwrap().clone()
    }
}

impl WorkspaceGitSummaries for ManualGit {
    fn peek(&self, folder_path: &str) -> Option<WorkspaceGitSummary> {
        self.reads.lock().unwrap().push(folder_path.to_owned());
        self.summaries
            .lock()
            .unwrap()
            .iter()
            .find(|(folder, _)| folder == folder_path)
            .map(|(_, summary)| summary.clone())
    }
}

#[derive(Default)]
pub(super) struct FixtureOptions {
    hidden: Option<Arc<dyn Fn(&Object) -> bool + Send + Sync>>,
    idempotency: Option<IdempotencyLedger>,
    persist: Option<PersistLedger>,
    git_summaries: Option<Arc<dyn WorkspaceGitSummaries>>,
}

impl FixtureOptions {
    /// Workspaces `hidden` answers true for are left out of what a phone sees.
    pub(super) fn hiding(hidden: impl Fn(&Object) -> bool + Send + Sync + 'static) -> Self {
        Self { hidden: Some(Arc::new(hidden)), ..Self::default() }
    }
}

pub(super) fn fixture(
    initial: Vec<Object>,
    options: FixtureOptions,
) -> (RemoteWorkspaceService, Arc<FakeApplication>, Arc<AtomicUsize>) {
    let application = FakeApplication::new(initial);
    let application_port: Arc<dyn WorkspaceApplicationPort> = application.clone();
    let git = options.git_summaries.clone();
    let persist = options.persist.clone();
    let idempotency = options.idempotency.clone().unwrap_or_else(revision_ledger);
    let notifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&notifications);
    let service = RemoteWorkspaceService::new(WorkspaceServiceOptions {
        application: application_port,
        selection: Some(Arc::new(FakeBrowser)),
        clone: None,
        idempotency,
        persist_idempotency: persist,
        approval_mode: Arc::new(|| ApprovalMode::Ask),
        notify_changed: Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
        git_summaries: git,
        is_workspace_hidden: options.hidden.clone(),
        filter_visible_workspaces: None,
        supports_clone: false,
        lifecycle: None,
    });
    (service, application, notifications)
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or_else(|| panic!("missing {key}"))
}

fn code(error: &HostError) -> Option<ErrorCode> {
    error.code()
}

/// ts: workspace projections omit local paths and internal managed-worktree identity
#[test]
fn workspace_projections_omit_local_paths_and_internal_managed_worktree_identity() {
    let projected = project_workspace(
        &workspace(json!({
            "folderPath": "/private/repository/worktree",
            "managedWorktree": {
                "repositoryPath": "/private/repository",
                "worktreePath": "/private/repository/worktree",
                "branch": "feature/mobile",
                "worktreeGitDir": "/private/repository/.git/worktrees/mobile",
                "ownershipToken": "secret-token",
                "createdFromHead": "abc123",
            },
        })),
        ApprovalMode::Ask,
        None,
    );
    let serialized = aiden_json::to_string(&projected);
    assert_eq!(field(&projected, "hasFolder"), &Value::Bool(true));
    assert_eq!(field(&projected, "isManagedWorktree"), &Value::Bool(true));
    assert_eq!(field(&projected, "branchName"), &Value::from("feature/mobile"));
    assert_eq!(field(&projected, "repositoryName"), &Value::from("repository"));
    assert!(!serialized.contains("/private/"));
    assert!(!serialized.contains("secret-token"));
    assert!(workspace_revision(&workspace(json!({}))).starts_with("rev_"));
    let revision = field(&projected, "revision").as_str().unwrap();
    assert_eq!(revision.len(), 4 + 43);
    assert!(revision[4..].chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
}

/// ts: a hidden No workspace folder is marked for phones and ordinary workspaces are not (revision 51)
#[test]
fn a_hidden_no_workspace_folder_is_marked_for_phones_and_ordinary_workspaces_are_not() {
    let hidden = project_workspace(
        &workspace(json!({
            "name": "No workspace",
            "folderPath": "/private/app-data/chat-folders/quiet-otter",
            "noWorkspace": true,
        })),
        ApprovalMode::Ask,
        None,
    );
    assert_eq!(field(&hidden, "noWorkspace"), &Value::Bool(true));
    assert_eq!(field(&hidden, "hasFolder"), &Value::Bool(true));
    assert!(!aiden_json::to_string(&hidden).contains("/private/"));
    assert!(
        project_workspace(&workspace(json!({ "folderPath": "/code/project" })), ApprovalMode::Ask, None)
            .get("noWorkspace")
            .is_none()
    );
}

/// ts: workspace reads answer without waiting on Git, and carry the summary once a background read finishes
#[test]
fn workspace_reads_answer_without_waiting_on_git_and_carry_the_summary_once_a_background_read_finishes() {
    let git = Arc::new(ManualGit::default());
    let (service, _, _) = fixture(
        vec![
            workspace(json!({ "id": "repo", "folderPath": "/private/code/repo" })),
            workspace(json!({ "id": "plain", "folderPath": "/private/notes" })),
            workspace(json!({ "id": "folderless", "folderPath": Value::Null })),
            workspace(
                json!({ "id": "hidden", "folderPath": "/private/app-data/chat-folders/otter", "noWorkspace": true }),
            ),
            workspace(json!({ "id": "broken", "folderPath": "/private/broken" })),
        ],
        FixtureOptions { git_summaries: Some(git.clone()), ..Default::default() },
    );
    let first = service.list(true).unwrap();
    assert!(!first.iter().any(|workspace| workspace.get("git").is_some()));
    let mut reads = git.reads();
    reads.sort();
    assert_eq!(reads, vec!["/private/broken", "/private/code/repo", "/private/notes"]);

    git.answer(
        "/private/code/repo",
        Some(WorkspaceGitSummary { is_repo: true, branch: Some("feature/mobile".into()), uncommitted: Some(3) }),
    );
    git.answer("/private/notes", Some(WorkspaceGitSummary { is_repo: false, ..Default::default() }));

    let workspaces = service.list(true).unwrap();
    let by_id =
        |id: &str| workspaces.iter().find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id)).unwrap();
    assert_eq!(
        by_id("repo").get("git").unwrap(),
        &json!({ "isRepo": true, "branch": "feature/mobile", "uncommitted": 3 })
    );
    assert_eq!(by_id("plain").get("git").unwrap(), &json!({ "isRepo": false }));
    for id in ["folderless", "hidden", "broken"] {
        assert!(by_id(id).get("git").is_none(), "{id} has no Git summary");
    }
    let serialized = aiden_json::to_string(&Value::Array(workspaces.clone()));
    for leak in ["/private/", "origin/", "fatal"] {
        assert!(!serialized.contains(leak), "the list leaks {leak}");
    }
    let before = first.iter().find(|workspace| workspace.get("id").and_then(Value::as_str) == Some("repo")).unwrap();
    assert_eq!(by_id("repo").get("revision"), before.get("revision"));
    assert_eq!(
        service.get("repo").unwrap().get("git").unwrap(),
        &json!({ "isRepo": true, "branch": "feature/mobile", "uncommitted": 3 })
    );
}

/// ts: MCP's workspace list and workspace creation never start a Git read
#[tokio::test]
async fn mcp_workspace_list_and_workspace_creation_never_start_a_git_read() {
    let git = Arc::new(ManualGit::default());
    let (service, _, _) = fixture(
        vec![workspace(json!({ "id": "repo", "folderPath": "/code/repo" }))],
        FixtureOptions { git_summaries: Some(git.clone()), ..Default::default() },
    );
    let workspaces = service.list(false).unwrap();
    assert_eq!(workspaces.len(), 1);
    assert!(workspaces[0].get("git").is_none());
    assert!(git.reads().is_empty());

    let created = service
        .create("device-1", "workspace-create-git-0001", &json!({ "mode": "scratch" }), &|| false)
        .await
        .unwrap();
    assert!(created.get("git").is_none(), "a create answers before any Git read");
    assert!(git.reads().is_empty(), "Git never runs inside the durable create");
}

/// ts: a host without Git summaries lists workspaces as before
#[test]
fn a_host_without_git_summaries_lists_workspaces_as_before() {
    let (service, _, _) = fixture(vec![workspace(json!({ "folderPath": "/code/project" }))], FixtureOptions::default());
    let workspaces = service.list(true).unwrap();
    assert!(workspaces[0].get("git").is_none());
}

/// ts: workspace creates are exact, idempotent per device, and notify Electron once
#[tokio::test]
async fn workspace_creates_are_exact_idempotent_per_device_and_notify_electron_once() {
    let (service, application, notifications) = fixture(vec![], FixtureOptions::default());
    let key = "workspace-create-key-0001";
    let body = json!({ "mode": "folderless", "name": "Remote Project" });
    let first = service.create("device-1", key, &body, &|| false).await.unwrap();
    let replay = service.create("device-1", key, &body, &|| false).await.unwrap();
    assert_eq!(replay, first);
    assert_eq!(count(&application), 1);
    assert_eq!(notifications.load(Ordering::SeqCst), 1);

    let conflict = service.create("device-1", key, &json!({ "mode": "scratch" }), &|| false).await.unwrap_err();
    assert_eq!(code(&conflict), Some(ErrorCode::IdempotencyConflict));
    service.create("device-2", key, &json!({ "mode": "scratch" }), &|| false).await.unwrap();
    assert_eq!(count(&application), 2);
}

/// ts: workspace idempotency is persisted before mutation and replays after restart
#[tokio::test]
async fn workspace_idempotency_is_persisted_before_mutation_and_replays_after_restart() {
    let persisted: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let states: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_writer = Arc::clone(&persisted);
    let states_writer = Arc::clone(&states);
    let persist: PersistLedger = Arc::new(move |snapshot: Value| {
        *persisted_writer.lock().unwrap() = Some(snapshot.clone());
        let state = snapshot
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|entries| entries.first())
            .and_then(|entry| entry.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("missing")
            .to_owned();
        states_writer.lock().unwrap().push(state);
        Box::pin(async { Ok(()) })
    });
    let (service, application, _) = fixture(vec![], FixtureOptions { persist: Some(persist), ..Default::default() });
    let key = "durable-create-key-0001";
    let body = json!({ "mode": "folderless", "name": "Durable" });
    let created = service.create("device-1", key, &body, &|| false).await.unwrap();
    assert_eq!(*states.lock().unwrap(), vec!["in_flight", "fulfilled"]);
    assert_eq!(count(&application), 1);
    let snapshot = persisted.lock().unwrap().clone().expect("persisted snapshot");

    let restarted_ledger = IdempotencyLedger::new(
        Some(&snapshot),
        LedgerOptions::new(Arc::new(|| 0), Arc::new(|| "op_restarted_0000000000000000000".to_owned())),
    )
    .unwrap();
    let (restarted, restarted_application, restarted_notifications) =
        fixture(vec![], FixtureOptions { idempotency: Some(restarted_ledger), ..Default::default() });
    let replay = restarted.create("device-1", key, &body, &|| false).await.unwrap();
    assert_eq!(replay, created);
    assert_eq!(count(&restarted_application), 0);
    assert_eq!(restarted_notifications.load(Ordering::SeqCst), 0);
}

/// ts: a request whose durable admission failed never ran, so the same key can still execute
#[tokio::test]
async fn a_request_whose_durable_admission_failed_never_ran_so_the_same_key_can_still_execute() {
    let saves = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&saves);
    let persist: PersistLedger = Arc::new(move |_snapshot: Value| {
        let save = counter.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { if save == 1 { Err(HostError::msg("disk full")) } else { Ok(()) } })
    });
    let (service, application, _) = fixture(vec![], FixtureOptions { persist: Some(persist), ..Default::default() });
    let key = "durable-retry-key-0001";
    let body = json!({ "mode": "folderless", "name": "Retried" });
    let error = service.create("device-1", key, &body, &|| false).await.unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::InternalError));
    assert_eq!(count(&application), 0);

    let created = service.create("device-1", key, &body, &|| false).await.unwrap();
    assert_eq!(field(&created, "name"), &Value::from("Retried"));
    assert_eq!(count(&application), 1);
}

/// ts: a replay answers from the ledger even while the disk refuses writes
#[tokio::test]
async fn a_replay_answers_from_the_ledger_even_while_the_disk_refuses_writes() {
    let fail_saves = Arc::new(Mutex::new(false));
    let flag = Arc::clone(&fail_saves);
    let persist: PersistLedger = Arc::new(move |_snapshot: Value| {
        let fail = *flag.lock().unwrap();
        Box::pin(async move { if fail { Err(HostError::msg("disk full")) } else { Ok(()) } })
    });
    let (service, application, _) = fixture(vec![], FixtureOptions { persist: Some(persist), ..Default::default() });
    let key = "durable-replay-key-0001";
    let body = json!({ "mode": "folderless", "name": "Replayed" });
    let created = service.create("device-1", key, &body, &|| false).await.unwrap();
    *fail_saves.lock().unwrap() = true;
    let replay = service.create("device-1", key, &body, &|| false).await.unwrap();
    assert_eq!(replay, created);
    assert_eq!(count(&application), 1);
}

/// ts: selected-folder creation consumes only a browser-issued path and never accepts raw paths
#[tokio::test]
async fn selected_folder_creation_consumes_only_a_browser_issued_path_and_never_accepts_raw_paths() {
    let (service, _, _) = fixture(vec![], FixtureOptions::default());
    let created = service
        .create(
            "device-1",
            "selected-folder-key-01",
            &json!({ "mode": "selected-folder", "selection": format!("sel_{}", "a".repeat(43)), "name": "Chosen" }),
            &|| false,
        )
        .await
        .unwrap();
    assert_eq!(field(&created, "name"), &Value::from("Chosen"));
    assert_eq!(field(&created, "hasFolder"), &Value::Bool(true));
    assert!(!aiden_json::to_string(&created).contains("/approved/"));

    let error = service
        .create(
            "device-1",
            "selected-folder-key-02",
            &json!({
                "mode": "selected-folder",
                "selection": format!("sel_{}", "b".repeat(43)),
                "folderPath": "/private/escape",
            }),
            &|| false,
        )
        .await
        .unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::InvalidRequest));
}

/// ts: workspace update and removal require the exact current revision
#[test]
fn workspace_update_and_removal_require_the_exact_current_revision() {
    let (service, _, notifications) = fixture(vec![workspace(json!({}))], FixtureOptions::default());
    let current = service.get("workspace-1").unwrap();
    let current_revision = field(&current, "revision").as_str().unwrap().to_owned();
    let error = service
        .update("workspace-1", "rev_stale", &json!({ "confirmedForeground": true, "name": "Changed" }))
        .unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::RevisionConflict));
    let service_error = error.as_service_error();
    assert_eq!(
        service_error.details.as_ref().and_then(|details| details.get("currentRevision")),
        Some(&Value::from(current_revision.as_str()))
    );

    let updated = service
        .update(
            "workspace-1",
            &current_revision,
            &json!({ "confirmedForeground": true, "permission": "full", "memoryEnabled": false }),
        )
        .unwrap();
    assert_eq!(field(&updated, "permission"), &Value::from("full"));
    assert_eq!(field(&updated, "memoryEnabled"), &Value::Bool(false));
    let updated_revision = field(&updated, "revision").as_str().unwrap().to_owned();
    assert_ne!(updated_revision, current_revision);
    service.remove("workspace-1", &updated_revision).unwrap();
    assert_eq!(notifications.load(Ordering::SeqCst), 2);
    assert_eq!(code(&service.get("workspace-1").unwrap_err()), Some(ErrorCode::NotFound));
}

/// ts: managed worktrees cannot be unregistered through generic workspace CRUD
#[test]
fn managed_worktrees_cannot_be_unregistered_through_generic_workspace_crud() {
    let (service, _, _) = fixture(
        vec![workspace(json!({
            "managedWorktree": {
                "repositoryPath": "/repo",
                "worktreePath": "/repo/worktree",
                "branch": "feature",
                "createdFromHead": "abc123",
            },
        }))],
        FixtureOptions::default(),
    );
    let current = service.get("workspace-1").unwrap();
    let revision = field(&current, "revision").as_str().unwrap().to_owned();
    let error = service.remove("workspace-1", &revision).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::WorkspaceUnavailable));
}

/// ts: a phone sees the access tier that never reads narrower than what runs
#[test]
fn a_phone_sees_the_access_tier_that_never_reads_narrower_than_what_runs() {
    let tier = |fields: Value, mode: ApprovalMode| {
        field(&project_workspace(&workspace(fields), mode, None), "permission").as_str().unwrap().to_owned()
    };
    assert_eq!(tier(json!({}), ApprovalMode::Ask), "ask");
    assert_eq!(tier(json!({}), ApprovalMode::Auto), "full");
    assert_eq!(tier(json!({}), ApprovalMode::Never), "full");
    assert_eq!(tier(json!({ "approvalMode": "never" }), ApprovalMode::Ask), "full");
    assert_eq!(tier(json!({ "approvalMode": "ask" }), ApprovalMode::Never), "ask");
    assert_eq!(tier(json!({ "approvalMode": "ask", "macGrants": { "shell": true } }), ApprovalMode::Ask), "full");
    assert_eq!(tier(json!({ "permission": "full" }), ApprovalMode::Ask), "full");
    assert_eq!(tier(json!({ "permission": "none" }), ApprovalMode::Never), "none");
    assert_eq!(
        field(&project_workspace(&workspace(json!({})), ApprovalMode::Auto, None), "revision"),
        field(&project_workspace(&workspace(json!({})), ApprovalMode::Ask, None), "revision")
    );
}

/// ts: a phone choosing Ask on a customized workspace makes it Ask with nothing allowed
#[tokio::test]
async fn a_phone_choosing_ask_on_a_customized_workspace_makes_it_ask_with_nothing_allowed() {
    let (service, application, _) = fixture(
        vec![workspace(json!({
            "folderPath": "/work/p",
            "approvalMode": "never",
            "macGrants": { "shell": true, "files": true },
        }))],
        FixtureOptions::default(),
    );
    let before = service.get("workspace-1").unwrap();
    assert_eq!(field(&before, "permission"), &Value::from("full"));
    let updated = service
        .update(
            "workspace-1",
            field(&before, "revision").as_str().unwrap(),
            &json!({ "confirmedForeground": true, "permission": "ask" }),
        )
        .unwrap();
    assert_eq!(field(&updated, "permission"), &Value::from("ask"));
    let stored = application.get("workspace-1").unwrap().unwrap();
    let policy = workspace_approval_policy(Some(&Value::Object(stored)), ApprovalMode::Auto);
    assert_eq!(policy.mode, ApprovalMode::Ask);
    assert!(policy.mac_grants.is_empty());
}

/// A folder selection that works once, counting its uses, and a clone that must never start.
#[derive(Default)]
struct OneShotClone {
    consumed: AtomicUsize,
    clones: AtomicUsize,
}

impl WorkspaceSelectionPort for OneShotClone {
    fn consume_selection(&self, _device_id: &str, _selection: &str) -> HostResult<ConsumedSelection> {
        self.consumed.fetch_add(1, Ordering::SeqCst);
        Ok(consumed_selection())
    }

    fn revalidate_consumed_selection(
        &self,
        _device_id: &str,
        claims: &ConsumedSelection,
    ) -> HostResult<ConsumedSelection> {
        Ok(claims.clone())
    }
}

impl WorkspaceClonePort for OneShotClone {
    fn clone_project<'a>(
        &'a self,
        _device_id: &'a str,
        _selection: &'a ConsumedSelection,
        _url: &'a str,
        _files: &'a [CloneFile],
        _aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        self.clones.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(HostError::msg("must not clone")) })
    }
}

// rust-only: main's "an already-aborted project clone does not consume the one-shot folder selection"
#[tokio::test]
async fn an_already_aborted_project_clone_does_not_consume_the_one_shot_folder_selection() {
    let port = Arc::new(OneShotClone::default());
    let application: Arc<dyn WorkspaceApplicationPort> = FakeApplication::new(Vec::new());
    let service = RemoteWorkspaceService::new(WorkspaceServiceOptions {
        application,
        selection: Some(port.clone()),
        clone: Some(port.clone()),
        idempotency: revision_ledger(),
        persist_idempotency: None,
        approval_mode: Arc::new(|| ApprovalMode::Ask),
        notify_changed: None,
        git_summaries: None,
        is_workspace_hidden: None,
        filter_visible_workspaces: None,
        supports_clone: true,
        lifecycle: None,
    });
    let error = service
        .create(
            "device-1",
            "clone-aborted-selection-key",
            &json!({
                "mode": "clone",
                "selection": format!("sel_{}", "a".repeat(43)),
                "url": "https://example.invalid/widget.git",
                "files": [],
            }),
            &|| true,
        )
        .await
        .unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::InvalidRequest));
    assert!(error.to_string().contains("Project clone was stopped"), "{error}");
    assert_eq!(port.consumed.load(Ordering::SeqCst), 0);
    assert_eq!(port.clones.load(Ordering::SeqCst), 0);
}
