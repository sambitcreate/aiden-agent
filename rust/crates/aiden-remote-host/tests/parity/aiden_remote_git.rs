//! port-of: main/services/aiden-remote-git.test.ts

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_host::error::HostError;
use aiden_remote_host::files::{
    WorkspaceEnvironmentService, WorkspaceEnvironmentStore, WorkspaceOwner, WorkspaceOwnerRegistry,
};
use aiden_remote_host::git::{RemoteGitOptions, RemoteGitService, RemoteWorktreesPort, map_git_error};
use aiden_remote_host::handles::SystemFilesystem;
use aiden_remote_host::operations::ActionError;
use aiden_remote_host::workspace_application::RemoteGitApplication;
use pretty_assertions::assert_eq;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .args(args)
        .current_dir(dir)
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", std::env::temp_dir().join("aiden-git-test-home"))
        .output()
        .expect("git");
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

struct Store {
    workspaces: Mutex<HashMap<String, Object>>,
}

impl WorkspaceEnvironmentStore for Store {
    fn get_workspace(&self, workspace_id: &str) -> aiden_remote_host::HostResult<Option<Object>> {
        Ok(lock(&self.workspaces).get(workspace_id).cloned())
    }
}

fn workspace_row(id: &str, folder: &Path, managed: bool) -> Object {
    let mut row = aiden_json::json!({
        "id": id,
        "name": "Project",
        "folderPath": folder.to_string_lossy(),
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 2,
    })
    .as_object()
    .cloned()
    .unwrap();
    if managed {
        let mut managed_worktree = Object::new();
        managed_worktree.insert("branch", "feature/worktree".into());
        row.insert("managedWorktree", Value::Object(managed_worktree));
    }
    row
}

struct Fixture {
    repo: PathBuf,
    bare: PathBuf,
    _temp: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repository");
    let bare = temp.path().join("remote.git");
    std::fs::create_dir_all(&repo).expect("mkdir");
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.email", "aiden@example.test"]);
    git(&repo, &["config", "user.name", "Aiden Test"]);
    std::fs::write(repo.join("App.swift"), "let value = 1\n").expect("write");
    git(&repo, &["add", "App.swift"]);
    git(&repo, &["commit", "-m", "Initial"]);
    git(temp.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["push", "-u", "origin", "main"]);
    Fixture { repo, bare, _temp: temp }
}

fn git_service() -> Arc<aiden_git::GitService> {
    git_service_running(None)
}

/// A service that runs `binary` instead of Git.
fn git_service_running(binary: Option<String>) -> Arc<aiden_git::GitService> {
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(aiden_core::SystemClock::new());
    let env = aiden_core::EnvSnapshot::from_pairs([
        ("PATH".to_owned(), "/usr/bin:/bin:/usr/local/bin".to_owned()),
        ("HOME".to_owned(), std::env::temp_dir().join("aiden-git-test-home").to_string_lossy().into_owned()),
    ]);
    Arc::new(aiden_git::GitService::new(aiden_git::GitServiceOptions {
        git_binary: binary,
        max_buffer_bytes: None,
        read_timeout_ms: Some(20_000),
        env,
        platform: aiden_git::ExecPlatform::current(),
        clock: clock.clone(),
        resolver: Arc::new(aiden_git::executable::GitExecutableResolver::system(clock)),
    }))
}

struct Built {
    service: RemoteGitService,
    workspaces: Arc<Mutex<Vec<Object>>>,
    owners: Arc<WorkspaceOwnerRegistry>,
    git: Arc<aiden_git::GitService>,
    create_count: Arc<AtomicUsize>,
    delete_count: Arc<AtomicUsize>,
}

fn build(repo: &Path, managed: Option<(Object, Arc<FakeWorktrees>)>) -> Built {
    build_over(repo, managed, git_service())
}

fn build_over(repo: &Path, managed: Option<(Object, Arc<FakeWorktrees>)>, git: Arc<aiden_git::GitService>) -> Built {
    let store = Arc::new(Store {
        workspaces: Mutex::new(HashMap::from([("workspace-1".to_owned(), workspace_row("workspace-1", repo, false))])),
    });
    let owners = Arc::new(WorkspaceOwnerRegistry::new());
    let environment: Arc<dyn aiden_remote_host::files::FilesApplication> = Arc::new(WorkspaceEnvironmentService::new(
        store,
        Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
        Arc::new(|_: &str| false),
        Arc::new(|_: &Object| Ok(())),
        Arc::new(SystemFilesystem),
    ));
    let application = Arc::new(RemoteGitApplication::new(environment, Arc::clone(&git), Arc::clone(&owners)));
    let workspaces = Arc::new(Mutex::new(vec![workspace_row("workspace-1", repo, false)]));
    let (worktrees, create_count, delete_count): (
        Option<Arc<dyn RemoteWorktreesPort>>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    ) = match managed {
        Some((row, fake)) => {
            let create = Arc::clone(&fake.creates);
            let delete = Arc::clone(&fake.deletes);
            lock(&workspaces).push(row);
            (Some(fake), create, delete)
        }
        None => (None, Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))),
    };
    let service = RemoteGitService::new(RemoteGitOptions {
        application,
        owners: Arc::clone(&owners),
        worktrees,
        list_workspaces: {
            let workspaces = Arc::clone(&workspaces);
            Arc::new(move || Ok(lock(&workspaces).clone()))
        },
        idempotency: {
            let counter = Arc::new(AtomicUsize::new(0));
            aiden_remote_host::operations::contract::IdempotencyLedger::new(
                None,
                aiden_remote_host::operations::contract::LedgerOptions::new(
                    Arc::new(|| 10_000),
                    Arc::new(move || format!("op_test_{:023}", counter.fetch_add(1, Ordering::SeqCst))),
                ),
            )
            .expect("ledger")
        },
        persist_idempotency: None,
        now: Arc::new(|| 10_000),
        on_pushed: None,
    });
    Built { service, workspaces, owners, git, create_count, delete_count }
}

#[derive(Default)]
struct FakeWorktrees {
    creates: Arc<AtomicUsize>,
    deletes: Arc<AtomicUsize>,
    create_failure: Mutex<Option<HostError>>,
    delete_failure: Mutex<Option<ActionError>>,
    managed: Object,
}

impl RemoteWorktreesPort for FakeWorktrees {
    fn create(
        &self,
        _owner: &WorkspaceOwner,
        source_workspace_id: &str,
        branch: &str,
        name: &str,
    ) -> aiden_remote_host::HostResult<Value> {
        assert_eq!(source_workspace_id, "workspace-1");
        assert_eq!(branch, "feature/worktree");
        assert_eq!(name, "Mobile Worktree");
        if let Some(failure) = lock(&self.create_failure).clone() {
            return Err(failure);
        }
        self.creates.fetch_add(1, Ordering::SeqCst);
        Ok(Value::Object(self.managed.clone()))
    }

    fn remove(
        &self,
        _owner: &WorkspaceOwner,
        workspace_id: &str,
        validate: aiden_remote_host::git::ValidateWorktree,
    ) -> Result<Value, ActionError> {
        assert_eq!(workspace_id, "workspace-managed");
        validate(&self.managed)?;
        if let Some(failure) = lock(&self.delete_failure).clone() {
            return Err(failure);
        }
        self.deletes.fetch_add(1, Ordering::SeqCst);
        let mut out = Object::new();
        out.insert("branchDeleted", true.into());
        Ok(Value::Object(out))
    }
}

fn rejected(result: aiden_remote_host::HostResult<Value>) -> HostError {
    result.expect_err("expected rejection")
}

/// ts: remote Git keeps paths and snapshot internals on the Mac and safely completes reviewed mutations
#[test]
fn remote_git_keeps_paths_and_snapshot_internals_on_the_mac_and_safely_completes_reviewed_mutations() {
    let fixture = fixture();
    let fake = Arc::new(FakeWorktrees {
        managed: workspace_row("workspace-managed", &fixture._temp.path().join("managed"), true),
        ..FakeWorktrees::default()
    });
    let built = build(
        &fixture.repo,
        Some((workspace_row("workspace-managed", &fixture._temp.path().join("managed"), true), Arc::clone(&fake))),
    );
    let service = &built.service;
    std::fs::write(fixture.repo.join("App.swift"), "let value = 2\n").expect("write");

    let review = service.review("device-1", "workspace-1").expect("review");
    assert_eq!(review.get("status").and_then(Value::as_str), Some("snapshot"));
    assert_eq!(review.get("result").and_then(|result| result.get("kind")).and_then(Value::as_str), Some("review"));
    let snapshot_id = review.get("snapshotId").and_then(Value::as_str).expect("snapshot").to_owned();
    let changed = review
        .get("result")
        .and_then(|result| result.get("files"))
        .and_then(Value::as_array)
        .and_then(|files| {
            files.iter().find(|file| file.get("displayPath").and_then(Value::as_str) == Some("App.swift"))
        })
        .cloned()
        .expect("App.swift");
    let file_id = changed.get("id").and_then(Value::as_str).expect("id").to_owned();
    assert!(file_id.starts_with("file_") && file_id.len() == 48);
    assert!(!aiden_json::to_string(&review).contains(&*fixture.repo.to_string_lossy()));

    let diff = service
        .diff("device-1", "workspace-1", &aiden_json::json!({ "snapshotId": snapshot_id, "fileId": file_id }))
        .expect("diff");
    assert_eq!(diff.get("result").and_then(|result| result.get("kind")).and_then(Value::as_str), Some("diff"));
    let patch = diff.get("result").and_then(|result| result.get("diff")).and_then(Value::as_str).expect("patch");
    assert!(patch.contains("value = 2"));
    assert!(!patch.contains(&*fixture.repo.to_string_lossy()));
    let wrong = rejected(service.diff(
        "device-2",
        "workspace-1",
        &aiden_json::json!({ "snapshotId": snapshot_id, "fileId": file_id }),
    ));
    assert_eq!(wrong.code(), Some(aiden_remote_proto::ErrorCode::HandleWrongDevice));

    let unconfirmed = rejected(service.commit(
        "device-1",
        "workspace-1",
        "commit-key-remote-0001",
        &aiden_json::json!({
            "snapshotId": snapshot_id,
            "message": "Update value",
            "scope": "all-reviewed",
            "confirmedForeground": false,
        }),
    ));
    assert_eq!(unconfirmed.code(), Some(aiden_remote_proto::ErrorCode::PermissionConfirmationRequired));

    let commit_input = aiden_json::json!({
        "snapshotId": snapshot_id,
        "message": "Update value",
        "scope": "all-reviewed",
        "confirmedForeground": true,
    });
    let committed = service.commit("device-1", "workspace-1", "commit-key-remote-0002", &commit_input).expect("commit");
    let replayed = service.commit("device-1", "workspace-1", "commit-key-remote-0002", &commit_input).expect("replay");
    assert_eq!(replayed, committed);
    assert_eq!(git(&fixture.repo, &["rev-list", "--count", "HEAD"]), "2");

    let branches = service.branches("device-1", "workspace-1").expect("branches");
    let branch_snapshot = branches.get("snapshotId").and_then(Value::as_str).expect("branch snapshot").to_owned();
    assert!(branches.get("result").and_then(|result| result.get("unborn")).is_none());
    let created = service
        .create_branch(
            "device-1",
            "workspace-1",
            "branch-key-remote-0001",
            &aiden_json::json!({ "name": "feature/mobile", "startPoint": "main", "confirmedForeground": true }),
        )
        .expect("create branch");
    assert_eq!(created.get("status").and_then(Value::as_str), Some("succeeded"));
    assert_eq!(git(&fixture.repo, &["branch", "--show-current"]), "feature/mobile");
    let stale = rejected(service.checkout(
        "device-1",
        "workspace-1",
        "checkout-key-remote-1",
        &aiden_json::json!({ "branch": "main", "snapshotId": branch_snapshot, "confirmedForeground": true }),
    ));
    assert_eq!(stale.code(), Some(aiden_remote_proto::ErrorCode::OperationStale));
    let fresh = service.branches("device-1", "workspace-1").expect("fresh branches");
    let fresh_snapshot = fresh.get("snapshotId").and_then(Value::as_str).expect("snapshot").to_owned();
    service
        .checkout(
            "device-1",
            "workspace-1",
            "checkout-key-remote-2",
            &aiden_json::json!({ "branch": "main", "snapshotId": fresh_snapshot, "confirmedForeground": true }),
        )
        .expect("checkout");
    assert_eq!(git(&fixture.repo, &["branch", "--show-current"]), "main");

    let capability = service.push_capability("device-1", "workspace-1").expect("push capability");
    let result = capability.get("result").expect("result");
    assert_eq!(result.get("kind").and_then(Value::as_str), Some("push-capability"));
    assert_eq!(result.get("allowed").and_then(Value::as_bool), Some(true));
    let push_snapshot = capability.get("snapshotId").and_then(Value::as_str).expect("snapshot").to_owned();
    let pushed = service
        .push(
            "device-1",
            "workspace-1",
            "push-key-remote-000001",
            &aiden_json::json!({
                "snapshotId": push_snapshot,
                "remote": result.get("remote").cloned().unwrap_or(Value::Null),
                "branch": result.get("branch").cloned().unwrap_or(Value::Null),
                "confirmedForeground": true,
            }),
        )
        .expect("push");
    assert_eq!(pushed.get("status").and_then(Value::as_str), Some("succeeded"));
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), git(&fixture.repo, &["rev-parse", "origin/main"]));

    let unconfirmed = rejected(service.create_worktree(
        "device-1",
        "workspace-1",
        "worktree-key-remote-0001",
        &aiden_json::json!({ "branch": "feature/worktree", "name": "Mobile Worktree", "confirmedForeground": false }),
    ));
    assert_eq!(unconfirmed.code(), Some(aiden_remote_proto::ErrorCode::PermissionConfirmationRequired));
    let create_input =
        aiden_json::json!({ "branch": "feature/worktree", "name": "Mobile Worktree", "confirmedForeground": true });
    for (index, failure) in [
        HostError::service(
            aiden_remote_proto::ErrorCode::GitCapabilityDenied,
            "Your computer could not verify disk capacity for this managed worktree.",
            409,
        ),
        HostError::service(
            aiden_remote_proto::ErrorCode::GitCapabilityDenied,
            "There is not enough free disk space on your computer for this managed worktree.",
            409,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        *lock(&fake.create_failure) = Some(failure);
        let error = rejected(service.create_worktree(
            "device-1",
            "workspace-1",
            &format!("capacity-denied-000{index}"),
            &create_input,
        ));
        assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::GitCapabilityDenied));
        assert!(error.as_service_error().message.to_lowercase().contains("disk"));
    }
    *lock(&fake.create_failure) = None;
    let created_worktree = service
        .create_worktree("device-1", "workspace-1", "worktree-key-remote-0002", &create_input)
        .expect("create worktree");
    let replayed_worktree = service
        .create_worktree("device-1", "workspace-1", "worktree-key-remote-0002", &create_input)
        .expect("replay worktree");
    assert_eq!(replayed_worktree, created_worktree);
    assert_eq!(built.create_count.load(Ordering::SeqCst), 1);

    let revision = aiden_remote_host::workspaces::workspace_revision(&workspace_row(
        "workspace-managed",
        &fixture._temp.path().join("managed"),
        true,
    ));
    let wrong_revision = rejected(service.delete_managed_worktree(
        "device-1",
        "workspace-managed",
        "rev_wrong",
        "worktree-delete-key-0001",
        &aiden_json::json!({ "confirmedForeground": true }),
    ));
    assert_eq!(wrong_revision.code(), Some(aiden_remote_proto::ErrorCode::RevisionConflict));
    // What the worktree service reports as not started leaves the key free too.
    let window_busy = HostError::service(aiden_remote_proto::ErrorCode::WorkspaceChanging, "Aiden is busy.", 409);
    *lock(&fake.delete_failure) = Some(ActionError::NotExecuted(window_busy.clone()));
    let refused = rejected(service.delete_managed_worktree(
        "device-1",
        "workspace-managed",
        &revision,
        "worktree-delete-key-busy-0001",
        &aiden_json::json!({ "confirmedForeground": true }),
    ));
    assert_eq!(refused, window_busy);
    *lock(&fake.delete_failure) = Some(ActionError::Failed(HostError::service(
        aiden_remote_proto::ErrorCode::GitCapabilityDenied,
        "The terminal process is still exiting.",
        409,
    )));
    let busy = rejected(service.delete_managed_worktree(
        "device-1",
        "workspace-managed",
        &revision,
        "worktree-delete-key-busy-0001",
        &aiden_json::json!({ "confirmedForeground": true }),
    ));
    assert_eq!(busy.code(), Some(aiden_remote_proto::ErrorCode::GitCapabilityDenied));
    assert_eq!(busy.as_service_error().status, 409);
    assert!(busy.as_service_error().message.contains("terminal process is still exiting"));
    assert_eq!(built.delete_count.load(Ordering::SeqCst), 0);
    *lock(&fake.delete_failure) = None;
    let deleted = service
        .delete_managed_worktree(
            "device-1",
            "workspace-managed",
            &revision,
            "worktree-delete-key-busy-0001",
            &aiden_json::json!({ "confirmedForeground": true }),
        )
        .expect("delete");
    assert_eq!(deleted.get("result").and_then(|result| result.get("kind")).and_then(Value::as_str), Some("mutation"));
    assert_eq!(
        service
            .delete_managed_worktree(
                "device-1",
                "workspace-managed",
                &revision,
                "worktree-delete-key-busy-0001",
                &aiden_json::json!({ "confirmedForeground": true }),
            )
            .expect("replay"),
        deleted
    );
    assert_eq!(built.delete_count.load(Ordering::SeqCst), 1);

    let worktrees = service.worktrees("device-1", "workspace-1").expect("worktrees");
    assert_eq!(
        worktrees.get("result").and_then(|result| result.get("kind")).and_then(Value::as_str),
        Some("worktrees")
    );
    let ids: Vec<String> = worktrees
        .get("result")
        .and_then(|result| result.get("worktrees"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|worktree| worktree.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(ids, vec!["workspace-1"]);
    assert!(!aiden_json::to_string(&worktrees).contains(&*fixture.repo.to_string_lossy()));
    let _ = &built.workspaces;
    let _ = &built.git;
    let _ = &fixture.bare;
}

/// ts: a changed filename that cannot be projected is omitted instead of failing Git review and comparison
#[test]
fn a_changed_filename_that_cannot_be_projected_is_omitted_instead_of_failing_git_review_and_comparison() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repository = std::fs::canonicalize(temp.path()).expect("canonical");
    git(&repository, &["init", "-b", "main"]);
    git(&repository, &["config", "user.email", "aiden@example.test"]);
    git(&repository, &["config", "user.name", "Aiden Test"]);
    std::fs::write(repository.join("ok.txt"), "one\n").expect("write");
    git(&repository, &["add", "ok.txt"]);
    git(&repository, &["commit", "-m", "Initial"]);
    git(&repository, &["switch", "-c", "feature"]);
    std::fs::write(repository.join("notes\tdraft.md"), "draft\n").expect("write");
    std::fs::write(repository.join("ok.txt"), "two\n").expect("write");
    git(&repository, &["add", "-A"]);
    git(&repository, &["commit", "-m", "Feature"]);
    std::fs::write(repository.join("more\tnotes.md"), "more\n").expect("write");
    std::fs::write(repository.join("ok.txt"), "three\n").expect("write");

    let built = build(&repository, None);
    let service = &built.service;
    let review = service.review("device-1", "workspace-1").expect("review");
    let files = review.get("result").and_then(|result| result.get("files")).and_then(Value::as_array).expect("files");
    let paths: Vec<String> =
        files.iter().filter_map(|file| file.get("displayPath").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(paths, vec!["ok.txt"]);
    assert_eq!(review.get("result").and_then(|result| result.get("uncommitted")).and_then(Value::as_f64), Some(2.0));
    let file_id = files[0].get("id").and_then(Value::as_str).expect("id").to_owned();
    let snapshot_id = review.get("snapshotId").and_then(Value::as_str).expect("snapshot").to_owned();
    let diff = service
        .diff("device-1", "workspace-1", &aiden_json::json!({ "snapshotId": snapshot_id, "fileId": file_id }))
        .expect("diff");
    assert!(
        diff.get("result")
            .and_then(|result| result.get("diff"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("+three")
    );
    assert_eq!(
        review.get("capability").and_then(|capability| capability.get("allowed")).and_then(Value::as_bool),
        Some(false)
    );
    let head = git(&repository, &["rev-parse", "HEAD"]);
    for scope in ["all-reviewed", "staged-reviewed"] {
        let error = rejected(service.commit(
            "device-1",
            "workspace-1",
            &format!("commit-key-names-{scope}"),
            &aiden_json::json!({
                "snapshotId": snapshot_id,
                "message": "Hidden",
                "scope": scope,
                "confirmedForeground": true,
            }),
        ));
        assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::GitCapabilityDenied));
    }
    assert_eq!(git(&repository, &["rev-parse", "HEAD"]), head);

    let comparison = service
        .compare("device-1", "workspace-1", &aiden_json::json!({ "baseRef": "refs/heads/main" }))
        .expect("compare");
    let comparison_result = comparison.get("result").expect("result");
    assert_eq!(comparison_result.get("kind").and_then(Value::as_str), Some("comparison"));
    let comparison_paths: Vec<String> = comparison_result
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|file| file.get("displayPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(comparison_paths, vec!["ok.txt"]);
    let comparison_id =
        comparison_result.get("comparisonId").and_then(Value::as_str).expect("comparison id").to_owned();
    let file_id = comparison_result
        .get("files")
        .and_then(Value::as_array)
        .and_then(|files| files.first())
        .and_then(|file| file.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    let diff = service
        .comparison_diff(
            "device-1",
            "workspace-1",
            &aiden_json::json!({ "comparisonId": comparison_id, "fileId": file_id }),
        )
        .expect("comparison diff");
    assert!(
        diff.get("result")
            .and_then(|result| result.get("diff"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("+two")
    );
}

/// ts: a repository with no commits says so in its branch list
#[test]
fn a_repository_with_no_commits_says_so_in_its_branch_list() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repository = std::fs::canonicalize(temp.path()).expect("canonical");
    git(&repository, &["init", "-b", "main"]);
    git(&repository, &["config", "user.email", "aiden@example.test"]);
    git(&repository, &["config", "user.name", "Aiden Test"]);
    let built = build(&repository, None);
    let branches = built.service.branches("device-1", "workspace-1").expect("branches");
    let result = branches.get("result").expect("result");
    assert_eq!(result.get("unborn").and_then(Value::as_bool), Some(true));
    let names: Vec<String> = result
        .get("branches")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|branch| branch.as_str().map(str::to_owned))
        .collect();
    assert_eq!(names, vec!["main"]);
    let _ = map_git_error;
}

/// `worktrees(cwd, signal)`: listing the worktrees stops with the phone, not at Git's own time limit.
#[cfg(unix)]
#[test]
fn a_removed_phones_worktree_list_stops() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    let fixture = fixture();
    let folder = fixture.repo.parent().unwrap();
    let (reached, binary) = (folder.join("reached"), folder.join("git"));
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *'worktree list'*) touch '{}'; exec sleep 60;; esac\nexec /usr/bin/git \"$@\"\n",
        reached.display()
    );
    std::fs::write(&binary, script).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let built = build_over(&fixture.repo, None, git_service_running(Some(binary.to_string_lossy().into_owned())));

    let service = &built.service;
    std::thread::scope(|scope| {
        let (answered, answer) = std::sync::mpsc::channel();
        scope.spawn(move || answered.send(service.worktrees("device-1", "workspace-1")).unwrap());
        let mut looks = 0;
        while !reached.exists() && looks < 1_000 {
            assert!(answer.recv_timeout(Duration::from_millis(10)).is_err(), "the listing waits for Git");
            looks += 1;
        }
        assert!(reached.exists(), "Git was asked for the worktrees");
        built.owners.revoke_device("device-1");
        // Far less than the service's own limit of 20 seconds.
        rejected(answer.recv_timeout(Duration::from_secs(10)).expect("the listing stops"));
    });
}
