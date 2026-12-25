//! port-of: main/services/workspace-intake.test.ts

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::approval_mode::ApprovalMode;
use aiden_json::{Object, Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::operations::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_intake::{
    AssertFolderCurrentFn, CloneRequestInput, CloneRunOptions, FolderIdentity, GitCloneErrorReason, GitCloneOutcome,
    GitCloneProgress, GitCloneRequest, GitCloneRunnerFn, GitCloneRunnerOptions, IntakeCancel, IntakeWorkspaceClonePort,
    WorkspaceClonePreview, WorkspaceCloneProgress, WorkspaceCloneResult, WorkspaceIntakeDeps, WorkspaceIntakeService,
    WorkspaceIntakeStore, WorkspaceOpenResult, WorkspacePathInspection, classify_clone_failure, clone_failure_detail,
    create_git_clone_runner, default_clone_base_directory, parse_git_clone_progress, parse_workspace_path_input,
};
use aiden_remote_host::workspaces::{
    ConsumedSelection, RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceSelectionPort,
    WorkspaceServiceOptions,
};

const FIXTURE_URL: &str = "https://example.invalid/acme/widget.git";

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Aiden Test", "-c", "user.email=test@example.invalid", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn bare_repository(root: &Path, ignore_pattern: Option<&str>) -> PathBuf {
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    run_git(&source, &["init", "-q", "-b", "main"]);
    std::fs::write(source.join("README.md"), "# Widget\n").unwrap();
    if let Some(pat) = ignore_pattern {
        std::fs::write(source.join(".gitignore"), format!("{pat}\n")).unwrap();
        run_git(&source, &["add", "README.md", ".gitignore"]);
    } else {
        run_git(&source, &["add", "README.md"]);
    }
    run_git(&source, &["commit", "-q", "-m", "Initial"]);
    let bare = root.join("widget.git");
    run_git(root, &["clone", "-q", "--bare", &source.to_string_lossy(), &bare.to_string_lossy()]);
    bare
}

fn path_exists(target: &Path) -> bool {
    std::fs::symlink_metadata(target).is_ok()
}

fn staging_folders(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".aiden-clone-"))
        .collect()
}

fn outsider(root: &Path) -> PathBuf {
    let dir = root.join("unrelated");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("keep.txt"), "keep").unwrap();
    dir
}

fn visible_destination(req: &GitCloneRequest) -> PathBuf {
    req.cwd.parent().unwrap().join("widget")
}

fn early_eof() -> GitCloneOutcome {
    GitCloneOutcome::Err { reason: GitCloneErrorReason::Exit, stderr_tail: "fatal: early EOF".to_owned() }
}

fn clone_opts(progress: Arc<Mutex<Vec<WorkspaceCloneProgress>>>, signal: IntakeCancel) -> CloneRunOptions {
    CloneRunOptions {
        clone_id: "clone-test-0001".to_owned(),
        signal,
        on_progress: Arc::new(move |ev| progress.lock().unwrap().push(ev)),
        before_publish: None,
        before_register: None,
        assert_current: None,
    }
}

struct TestStore {
    workspaces: Arc<Mutex<Vec<Object>>>,
    next_id: AtomicUsize,
    before_create: Option<Arc<dyn Fn() + Send + Sync>>,
    before_save: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl TestStore {
    fn new(
        before_create: Option<Arc<dyn Fn() + Send + Sync>>,
        before_save: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self { workspaces: Arc::default(), next_id: AtomicUsize::new(0), before_create, before_save }
    }

    fn create_sync(&self, folder_path: &str) -> Result<Object, String> {
        let canonical = std::fs::canonicalize(folder_path).map_err(|e| e.to_string())?;
        let canonical_str = canonical.to_string_lossy().into_owned();
        let mut ws = self.workspaces.lock().unwrap();
        if ws.iter().any(|w| w.get("folderPath").and_then(Value::as_str) == Some(canonical_str.as_str())) {
            return Err("Workspace already exists.".to_owned());
        }
        let id = format!("w-{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1);
        let name = canonical.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut obj = Object::new();
        obj.insert("id", id.into());
        obj.insert("name", name.into());
        obj.insert("folderPath", canonical_str.into());
        obj.insert("permission", "ask".into());
        obj.insert("createdAt", Value::from(1.0));
        obj.insert("updatedAt", Value::from(1.0));
        ws.push(obj.clone());
        Ok(obj)
    }
}

fn stat_identity(path: &Path) -> Result<FolderIdentity, String> {
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err("Not a directory".to_owned());
    }
    use std::os::unix::fs::MetadataExt as _;
    Ok(FolderIdentity {
        canonical_path: canonical.to_string_lossy().into_owned(),
        filesystem_device: Some(meta.dev().to_string()),
        filesystem_inode: Some(meta.ino().to_string()),
    })
}

impl WorkspaceIntakeStore for TestStore {
    fn list_workspaces(&self) -> BoxFut<'_, Result<Vec<Object>, String>> {
        let list = self.workspaces.lock().unwrap().clone();
        Box::pin(async move { Ok(list) })
    }

    fn get_workspace(&self, id: &str) -> BoxFut<'_, Result<Option<Object>, String>> {
        let found =
            self.workspaces.lock().unwrap().iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn create_from_folder(
        &self,
        folder_path: &str,
        assert_current: Option<AssertFolderCurrentFn>,
    ) -> BoxFut<'_, Result<Object, String>> {
        let folder = folder_path.to_owned();
        let ws_arc = Arc::clone(&self.workspaces);
        let before_create = self.before_create.clone();
        let before_save = self.before_save.clone();
        let id_num = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            if let Some(cb) = before_create {
                cb();
            }
            let id_before = stat_identity(Path::new(&folder))?;
            if let Some(guard) = &assert_current {
                guard(id_before.clone()).await?;
            }
            if ws_arc
                .lock()
                .unwrap()
                .iter()
                .any(|w| w.get("folderPath").and_then(Value::as_str) == Some(id_before.canonical_path.as_str()))
            {
                return Err("Workspace already registered.".to_owned());
            }
            if let Some(cb) = before_save {
                cb();
            }
            if let Some(guard) = &assert_current {
                let id_after = stat_identity(Path::new(&folder))?;
                guard(id_after).await?;
            }
            let name = Path::new(&id_before.canonical_path)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut obj = Object::new();
            obj.insert("id", format!("w-{id_num}").into());
            obj.insert("name", name.into());
            obj.insert("folderPath", id_before.canonical_path.into());
            obj.insert("permission", "ask".into());
            obj.insert("createdAt", Value::from(1.0));
            obj.insert("updatedAt", Value::from(1.0));
            ws_arc.lock().unwrap().push(obj.clone());
            Ok(obj)
        })
    }
}

struct DummyAppPort(Arc<TestStore>);

impl WorkspaceApplicationPort for DummyAppPort {
    fn list(&self) -> HostResult<Vec<Object>> {
        Ok(self.0.workspaces.lock().unwrap().clone())
    }
    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        Ok(self
            .0
            .workspaces
            .lock()
            .unwrap()
            .iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
            .cloned())
    }
    fn create(&self, _name: &str, _permission: &str) -> BoxFut<'_, HostResult<Object>> {
        Box::pin(async { Err(HostError::msg("unused")) })
    }
    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>> {
        Box::pin(async { Err(HostError::msg("unused")) })
    }
    fn create_from_folder<'a>(
        &'a self,
        _folder_path: &'a str,
        _name: Option<&'a str>,
        _assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>> {
        Box::pin(async { Err(HostError::msg("unused")) })
    }
    fn update(
        &self,
        _workspace_id: &str,
        _patch: &Object,
        _assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object> {
        Err(HostError::msg("unused"))
    }
    fn remove(
        &self,
        _workspace_id: &str,
        _assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        Err(HostError::msg("unused"))
    }
}

struct FakeSelectionPort {
    claim: ConsumedSelection,
    consumed: Arc<AtomicUsize>,
    revalidated: Arc<AtomicUsize>,
    on_revalidate: Option<Arc<dyn Fn(usize) -> Result<(), String> + Send + Sync>>,
}

impl WorkspaceSelectionPort for FakeSelectionPort {
    fn consume_selection(&self, _device_id: &str, _selection: &str) -> HostResult<ConsumedSelection> {
        self.consumed.fetch_add(1, Ordering::SeqCst);
        Ok(self.claim.clone())
    }
    fn revalidate_consumed_selection(
        &self,
        _device_id: &str,
        _selection: &ConsumedSelection,
    ) -> HostResult<ConsumedSelection> {
        let count = self.revalidated.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(cb) = &self.on_revalidate {
            cb(count).map_err(HostError::msg)?;
        }
        Ok(self.claim.clone())
    }
}

struct FixtureOptions {
    run_clone: Option<GitCloneRunnerFn>,
    log_error: Option<Arc<dyn Fn(&str, &str, &str) + Send + Sync>>,
    case_insensitive_paths: Option<bool>,
    before_save: Option<Arc<dyn Fn() + Send + Sync>>,
    before_create: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for FixtureOptions {
    fn default() -> Self {
        Self { run_clone: None, log_error: None, case_insensitive_paths: None, before_save: None, before_create: None }
    }
}

struct IntakeFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    service: Arc<WorkspaceIntakeService>,
    store: Arc<TestStore>,
    workspaces: Arc<Mutex<Vec<Object>>>,
    clone_requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    url: String,
    destination: PathBuf,
    cwd: PathBuf,
}

fn fixture(opts: FixtureOptions) -> IntakeFixture {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let store = Arc::new(TestStore::new(opts.before_create, opts.before_save));
    let workspaces = Arc::clone(&store.workspaces);
    let clone_requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::default();
    let reqs_c = Arc::clone(&clone_requests);
    let inner_runner = opts.run_clone;
    let runner: GitCloneRunnerFn = Arc::new(move |req: GitCloneRequest| {
        reqs_c.lock().unwrap().push(RecordedRequest {
            url: req.url.clone(),
            destination: req.destination.clone(),
            cwd: req.cwd.clone(),
        });
        match &inner_runner {
            Some(f) => f(req),
            None => panic!("no clone expected"),
        }
    });
    let mut deps =
        WorkspaceIntakeDeps::with_defaults(home.clone(), Arc::clone(&store) as Arc<dyn WorkspaceIntakeStore>, runner);
    if let Some(log) = opts.log_error {
        deps.log_error = log;
    }
    if let Some(ci) = opts.case_insensitive_paths {
        deps.case_insensitive_paths = ci;
    }
    let service = Arc::new(WorkspaceIntakeService::new(deps));
    IntakeFixture { _dir: dir, root, home, service, store, workspaces, clone_requests }
}

fn build_remote_service(
    f: &IntakeFixture,
    browser: Arc<dyn WorkspaceSelectionPort>,
    snapshots: Arc<Mutex<Vec<Value>>>,
) -> RemoteWorkspaceService {
    let now_counter = Arc::new(AtomicUsize::new(1));
    let ledger = IdempotencyLedger::new(
        None,
        LedgerOptions::new(
            Arc::new(|| 1_700_000_000_000),
            Arc::new(move || format!("op_{}", now_counter.fetch_add(1, Ordering::SeqCst))),
        ),
    )
    .unwrap();
    let clone_port = Arc::new(IntakeWorkspaceClonePort::new(Arc::clone(&f.service), Arc::clone(&browser)));
    RemoteWorkspaceService::new(WorkspaceServiceOptions {
        application: Arc::new(DummyAppPort(Arc::clone(&f.store))),
        selection: Some(browser),
        clone: Some(clone_port),
        idempotency: ledger,
        persist_idempotency: Some(Arc::new(move |snap: Value| {
            snapshots.lock().unwrap().push(snap);
            Box::pin(async { Ok(()) })
        })),
        approval_mode: Arc::new(|| ApprovalMode::Ask),
        notify_changed: None,
        git_summaries: None,
        is_workspace_hidden: None,
        filter_visible_workspaces: None,
        supports_clone: true,
        lifecycle: None,
    })
}

fn default_claim(home: &Path) -> ConsumedSelection {
    ConsumedSelection {
        instance_id: "instance".to_owned(),
        device_id: "device".to_owned(),
        root_id: "root".to_owned(),
        policy_revision: "policy".to_owned(),
        canonical_root_path: home.to_string_lossy().into_owned(),
        canonical_path: home.to_string_lossy().into_owned(),
        filesystem_device: "1".to_owned(),
        filesystem_inode: "2".to_owned(),
        expires_at: 4_000_000_000_000,
        kind: "directory".to_owned(),
    }
}

fn selection_token() -> String {
    format!("sel_{}", "a".repeat(43))
}

fn process_running(pid: u32) -> bool {
    Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", &pid.to_string()])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------------------
// 29 ported test cases
// ---------------------------------------------------------------------------

/// ts: typed paths normalise ~, absolute and workspace-relative forms and reject the rest
#[test]
fn typed_paths_normalise_tilde_absolute_and_workspace_relative_forms_and_reject_the_rest() {
    let home = Path::new("/Users/me");
    let base = Path::new("/Users/me/projects/app");
    let cases = [
        ("~", None, "/Users/me"),
        ("  ~/projects/../code/ ", None, "/Users/me/code"),
        ("/opt//repos/widget/", None, "/opt/repos/widget"),
        (".", Some(base), "/Users/me/projects/app"),
        ("./packages/cli", Some(base), "/Users/me/projects/app/packages/cli"),
        ("..", Some(base), "/Users/me/projects"),
        ("../sibling", Some(base), "/Users/me/projects/sibling"),
    ];
    for (input, rel, expected) in cases {
        assert_eq!(parse_workspace_path_input(Some(input), home, rel), Ok(PathBuf::from(expected)), "{input}");
    }
    let long_path = format!("/{}", "a".repeat(4_100));
    let rejected: Vec<(Option<&str>, Option<&Path>, &str)> = vec![
        (Some(""), None, "empty"),
        (Some("   "), None, "empty"),
        (None, None, "empty"),
        (Some("./sub"), None, "no-relative-base"),
        (Some("../sub"), Some(Path::new("relative/base")), "no-relative-base"),
        (Some("~bob/projects"), None, "unsupported-prefix"),
        (Some("projects/widget"), Some(base), "unsupported-prefix"),
        (Some("C:widget"), Some(base), "unsupported-prefix"),
        (Some("/tmp/a\u{0000}b"), None, "invalid-characters"),
        (Some("/tmp/a\nb"), None, "invalid-characters"),
        (Some(long_path.as_str()), None, "too-long"),
    ];
    for (input, rel, expected_code) in rejected {
        let err = parse_workspace_path_input(input, home, rel).expect_err(&format!("{input:?}"));
        assert_eq!(err.0, expected_code, "{input:?}");
    }
}

/// ts: inspection reports folders, repositories, creatable paths and invalid parents without writing
#[tokio::test]
async fn inspection_reports_folders_repositories_creatable_paths_and_invalid_parents_without_writing() {
    let f = fixture(FixtureOptions::default());
    let plain = f.root.join("plain");
    let repo = f.root.join("repo");
    let file = f.root.join("notes.txt");
    std::fs::create_dir(&plain).unwrap();
    std::fs::create_dir(&repo).unwrap();
    run_git(&repo, &["init", "-q"]);
    std::fs::write(&file, "x").unwrap();

    assert_eq!(
        f.service.inspect(Some(&plain.to_string_lossy()), None).await,
        WorkspacePathInspection::Folder { path: plain.to_string_lossy().into_owned(), is_git_repo: false }
    );
    assert_eq!(
        f.service.inspect(Some(&format!("{}/", repo.display())), None).await,
        WorkspacePathInspection::Folder { path: repo.to_string_lossy().into_owned(), is_git_repo: true }
    );
    let creatable = f.root.join("new-app");
    assert_eq!(
        f.service.inspect(Some(&creatable.to_string_lossy()), None).await,
        WorkspacePathInspection::Creatable { path: creatable.to_string_lossy().into_owned() }
    );
    assert!(!path_exists(&creatable), "inspection must not create folders");
    assert_eq!(
        f.service.inspect(Some("~"), None).await,
        WorkspacePathInspection::Folder { path: f.home.to_string_lossy().into_owned(), is_git_repo: false }
    );

    for (input, code) in [
        (f.root.join("missing").join("child").to_string_lossy().into_owned(), "parent-missing"),
        (file.to_string_lossy().into_owned(), "not-a-folder"),
        (file.join("child").to_string_lossy().into_owned(), "parent-not-a-folder"),
        ("relative/path".to_owned(), "unsupported-prefix"),
    ] {
        let res = f.service.inspect(Some(&input), None).await;
        match res {
            WorkspacePathInspection::Invalid { code: got, .. } => assert_eq!(got, code, "{input}"),
            other => panic!("expected invalid for {input}, got {other:?}"),
        }
    }

    let registered = f.store.create_sync(&repo.to_string_lossy()).unwrap();
    let ws_id = registered.get("id").and_then(Value::as_str).unwrap().to_owned();
    let link = f.root.join("repo-link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    assert_eq!(
        f.service.inspect(Some(&link.to_string_lossy()), None).await,
        WorkspacePathInspection::ExistingWorkspace {
            workspace_id: ws_id.clone(),
            path: link.to_string_lossy().into_owned(),
        }
    );
    let pkg = repo.join("pkg");
    std::fs::create_dir(&pkg).unwrap();
    assert_eq!(
        f.service.inspect(Some("./pkg"), Some(&ws_id)).await,
        WorkspacePathInspection::Folder { path: pkg.to_string_lossy().into_owned(), is_git_repo: false }
    );
    match f.service.inspect(Some("./pkg"), None).await {
        WorkspacePathInspection::Invalid { code, .. } => assert_eq!(code, "no-relative-base"),
        other => panic!("expected invalid, got {other:?}"),
    }
}

/// ts: inspection reports a parent Aiden cannot read as permission denied
#[tokio::test]
async fn inspection_reports_a_parent_aiden_cannot_read_as_permission_denied() {
    let f = fixture(FixtureOptions::default());
    let locked = f.root.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = f.service.inspect(Some(&locked.join("child").to_string_lossy()), None).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Root ignores directory permissions; skip assertion only if uid == 0.
    if std::fs::metadata(&locked).is_ok() {
        match result {
            WorkspacePathInspection::Invalid { code, .. } => assert_eq!(code, "permission-denied"),
            other => panic!("expected permission-denied, got {other:?}"),
        }
    }
}

/// ts: opening a path registers it once and creates only the final folder on request
#[tokio::test]
async fn opening_a_path_registers_it_once_and_creates_only_the_final_folder_on_request() {
    let f = fixture(FixtureOptions::default());
    let target = f.root.join("new-app");
    let target_str = target.to_string_lossy().into_owned();

    assert_eq!(
        f.service.open(Some(&target_str), false, None).await,
        WorkspaceOpenResult::Err { code: "missing".to_owned(), reason: "That folder doesn't exist yet.".to_owned() }
    );
    assert!(!path_exists(&target));

    let WorkspaceOpenResult::Ok { workspace, created, existing } = f.service.open(Some(&target_str), true, None).await
    else {
        panic!("expected Ok");
    };
    assert!(created);
    assert!(!existing);
    assert_eq!(workspace.get("folderPath").and_then(Value::as_str), Some(target_str.as_str()));
    assert!(std::fs::metadata(&target).unwrap().is_dir());

    let WorkspaceOpenResult::Ok { workspace: again_ws, existing: again_existing, .. } =
        f.service.open(Some(&format!("{target_str}/")), true, None).await
    else {
        panic!("expected Ok");
    };
    assert!(again_existing);
    assert_eq!(again_ws.get("id"), workspace.get("id"));
    assert_eq!(f.workspaces.lock().unwrap().len(), 1);

    let deep = f.root.join("a").join("b").join("c");
    match f.service.open(Some(&deep.to_string_lossy()), true, None).await {
        WorkspaceOpenResult::Err { code, .. } => assert_eq!(code, "parent-missing"),
        other => panic!("expected parent-missing, got {other:?}"),
    }
    assert!(!path_exists(&f.root.join("a")), "never creates intermediate folders");

    let plain = f.root.join("plain");
    std::fs::create_dir(&plain).unwrap();
    let WorkspaceOpenResult::Ok { workspace: opened, created: plain_created, .. } =
        f.service.open(Some(&plain.to_string_lossy()), false, None).await
    else {
        panic!("expected Ok");
    };
    assert!(!plain_created);
    assert_eq!(opened.get("name").and_then(Value::as_str), Some("plain"));
}

/// ts: the clone base is ~/projects when present, otherwise home
#[test]
fn the_clone_base_is_projects_when_present_otherwise_home() {
    let f = fixture(FixtureOptions::default());
    assert_eq!(default_clone_base_directory(&f.home), f.home);
    assert_eq!(
        f.service.preview_clone(Some("acme/widget")),
        WorkspaceClonePreview::Ok {
            url: "https://github.com/acme/widget.git".to_owned(),
            repo_name: "widget".to_owned(),
            destination: f.home.join("widget").to_string_lossy().into_owned(),
        }
    );
    std::fs::create_dir(f.home.join("projects")).unwrap();
    assert_eq!(default_clone_base_directory(&f.home), f.home.join("projects"));
    match f.service.preview_clone(Some("git@example.com:team/tool.git")) {
        WorkspaceClonePreview::Ok { destination, .. } => {
            assert_eq!(destination, f.home.join("projects").join("tool").to_string_lossy());
        }
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(matches!(f.service.preview_clone(Some("file:///etc")), WorkspaceClonePreview::Err { .. }));
}

/// ts: a real clone runs without hooks, reports progress and registers the workspace
#[tokio::test]
async fn a_real_clone_runs_without_hooks_reports_progress_and_registers_the_workspace() {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, None);
    let marker = bare_root.join("hook-ran");
    let templates = bare_root.join("templates");
    std::fs::create_dir_all(templates.join("hooks")).unwrap();
    let hook_path = templates.join("hooks").join("post-checkout");
    std::fs::write(&hook_path, format!("#!/bin/sh\necho ran >> \"{}\"\n", marker.display())).unwrap();
    std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Oracle: without Aiden's settings this template hook does run on clone.
    let status = Command::new("git")
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            &format!("init.templateDir={}", templates.display()),
            "clone",
            "-q",
            &format!("file://{}", bare.display()),
            "control",
        ])
        .current_dir(&bare_root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(path_exists(&marker), "control clone must run the template hook");
    std::fs::remove_file(&marker).unwrap();

    let f = fixture(FixtureOptions {
        run_clone: Some(create_git_clone_runner(GitCloneRunnerOptions {
            extra_config: vec![
                ("protocol.file.allow".to_owned(), "always".to_owned()),
                (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
                ("init.templateDir".to_owned(), templates.to_string_lossy().into_owned()),
            ],
            ..GitCloneRunnerOptions::default()
        })),
        ..FixtureOptions::default()
    });
    std::fs::create_dir(f.home.join("projects")).unwrap();
    let progress = Arc::new(Mutex::new(Vec::new()));
    let res = f
        .service
        .clone_repo(
            CloneRequestInput { url: Some(FIXTURE_URL.to_owned()), destination: None },
            clone_opts(Arc::clone(&progress), IntakeCancel::new()),
        )
        .await
        .unwrap();
    let WorkspaceCloneResult::Ok { workspace, destination } = res else {
        panic!("expected Ok, got {res:?}");
    };
    let expected = f.home.join("projects").join("widget");
    assert_eq!(destination, expected.to_string_lossy());
    assert_eq!(workspace.get("folderPath").and_then(Value::as_str), Some(expected.to_string_lossy().as_ref()));
    assert_eq!(std::fs::read_to_string(expected.join("README.md")).unwrap(), "# Widget\n");
    assert_eq!(run_git(&expected, &["remote", "get-url", "origin"]).trim(), FIXTURE_URL);
    assert!(!path_exists(&marker), "clone hooks must not run");
    assert!(staging_folders(&f.home.join("projects")).is_empty(), "staging is removed");
    let prog = progress.lock().unwrap();
    assert!(!prog.is_empty(), "progress events were reported");
    assert!(prog.iter().all(|e| e.clone_id == "clone-test-0001" && !e.phase.is_empty()));
}

/// ts: a real clone that Git rejects leaves no destination behind
#[tokio::test]
async fn a_real_clone_that_git_rejects_leaves_no_destination_behind() {
    let missing_repo = std::env::temp_dir().join("aiden-intake-missing-repo.git");
    let f = fixture(FixtureOptions {
        run_clone: Some(create_git_clone_runner(GitCloneRunnerOptions {
            extra_config: vec![
                ("protocol.file.allow".to_owned(), "always".to_owned()),
                (format!("url.file://{}.insteadOf", missing_repo.display()), FIXTURE_URL.to_owned()),
            ],
            ..GitCloneRunnerOptions::default()
        })),
        ..FixtureOptions::default()
    });
    let res = f
        .service
        .clone_repo(
            CloneRequestInput { url: Some(FIXTURE_URL.to_owned()), destination: Some("~/widget".to_owned()) },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    let WorkspaceCloneResult::Err { code, detail, .. } = res else {
        panic!("expected Err, got {res:?}");
    };
    assert_eq!(code, "not-found");
    let d = detail.expect("detail");
    assert!(!d.contains(f.home.to_string_lossy().as_ref()), "detail redacts home folder: {d}");
    assert!(!path_exists(&f.home.join("widget")));
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: clone refuses bad URLs and occupied destinations before running Git
#[tokio::test]
async fn clone_refuses_bad_urls_and_occupied_destinations_before_running_git() {
    let f = fixture(FixtureOptions::default());
    let occupied = f.root.join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("keep.txt"), "mine").unwrap();
    let file = f.root.join("file.txt");
    std::fs::write(&file, "x").unwrap();

    let expectations = [
        ("--upload-pack=touch /tmp/pwned", None, "invalid-url"),
        ("ext::sh -c touch% /tmp/pwned", None, "invalid-url"),
        ("file:///etc", None, "invalid-url"),
        ("acme/widget", Some(occupied.to_string_lossy().into_owned()), "destination-exists"),
        ("acme/widget", Some(file.to_string_lossy().into_owned()), "invalid-destination"),
        (
            "acme/widget",
            Some(f.root.join("missing").join("widget").to_string_lossy().into_owned()),
            "invalid-destination",
        ),
        ("acme/widget", Some("relative/widget".to_owned()), "invalid-destination"),
        ("acme/widget", Some("./widget".to_owned()), "invalid-destination"),
        ("acme/widget", Some("/".to_owned()), "invalid-destination"),
    ];
    for (url, dest, expected_code) in expectations {
        let res = f
            .service
            .clone_repo(
                CloneRequestInput { url: Some(url.to_owned()), destination: dest.clone() },
                clone_opts(Arc::default(), IntakeCancel::new()),
            )
            .await
            .unwrap();
        match res {
            WorkspaceCloneResult::Err { code, .. } => assert_eq!(code, expected_code, "{url} -> {dest:?}"),
            other => panic!("expected Err, got {other:?}"),
        }
    }
    assert_eq!(f.clone_requests.lock().unwrap().len(), 0, "Git never ran");
    assert_eq!(std::fs::read_to_string(occupied.join("keep.txt")).unwrap(), "mine");
    assert!(!path_exists(&f.home.join("widget")));
}

/// ts: a failed clone removes only its staging folder and never writes the destination
#[tokio::test]
async fn a_failed_clone_removes_only_its_staging_folder_and_never_writes_the_destination() {
    let runner: GitCloneRunnerFn = Arc::new(|req: GitCloneRequest| {
        Box::pin(async move {
            std::fs::create_dir_all(req.destination.join(".git")).unwrap();
            std::fs::write(req.destination.join(".git").join("HEAD"), "partial").unwrap();
            GitCloneOutcome::Err {
                reason: GitCloneErrorReason::Exit,
                stderr_tail:
                    "Cloning into 'repo'...\nfatal: could not read Username for 'https://github.com': terminal prompts disabled\n"
                        .to_owned(),
            }
        })
    });
    let f = fixture(FixtureOptions { run_clone: Some(runner), ..FixtureOptions::default() });
    let fresh = f
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(fresh, WorkspaceCloneResult::Err { ref code, .. } if code == "auth-failed"));
    let req = f.clone_requests.lock().unwrap()[0].clone();
    assert_eq!(req.url, "https://github.com/acme/widget.git");
    assert_eq!(req.cwd.parent().unwrap(), f.home);
    assert!(req.cwd.file_name().unwrap().to_string_lossy().starts_with(".aiden-clone-"));
    assert_eq!(req.destination, req.cwd.join("repo"));
    assert!(!path_exists(&f.home.join("widget")));
    assert!(staging_folders(&f.home).is_empty());

    let empty = f.root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let reused = f
        .service
        .clone_repo(
            CloneRequestInput {
                url: Some("acme/widget".to_owned()),
                destination: Some(empty.to_string_lossy().into_owned()),
            },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(reused, WorkspaceCloneResult::Err { ref code, .. } if code == "auth-failed"));
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    assert!(staging_folders(&f.root).is_empty());
}

/// ts: clone never targets a .git folder, whatever the URL or destination
#[tokio::test]
async fn clone_never_targets_a_dot_git_folder_whatever_the_url_or_destination() {
    let f = fixture(FixtureOptions::default());
    std::fs::create_dir(f.home.join("projects")).unwrap();
    for url in ["https://evil.example/x/.git.git", "acme/.git.git", "git@evil.example:x/.GIT.git"] {
        let res = f
            .service
            .clone_repo(
                CloneRequestInput { url: Some(url.to_owned()), destination: None },
                clone_opts(Arc::default(), IntakeCancel::new()),
            )
            .await
            .unwrap();
        assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "invalid-url"), "{url}");
    }
    std::fs::create_dir(f.root.join("repo")).unwrap();
    for dest in [
        "~/.git".to_owned(),
        "~/projects/.GIT".to_owned(),
        f.root.join("repo").join(".git").join("nested").to_string_lossy().into_owned(),
        f.root.join(".Git").to_string_lossy().into_owned(),
    ] {
        let res = f
            .service
            .clone_repo(
                CloneRequestInput { url: Some("acme/widget".to_owned()), destination: Some(dest.clone()) },
                clone_opts(Arc::default(), IntakeCancel::new()),
            )
            .await
            .unwrap();
        assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "invalid-destination"), "{dest}");
    }
    assert_eq!(f.clone_requests.lock().unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(f.home.join("projects")).unwrap().count(), 0);
    assert!(!path_exists(&f.home.join(".git")));
}

/// ts: a failed clone never touches whatever occupies the destination
#[tokio::test]
async fn a_failed_clone_never_touches_whatever_occupies_the_destination() {
    // 1. Destination becomes symlink to outsider during clone
    let linked = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                let root = req.cwd.parent().unwrap().parent().unwrap();
                std::os::unix::fs::symlink(outsider(root), visible_destination(&req)).unwrap();
                early_eof()
            })
        })),
        ..FixtureOptions::default()
    });
    let res = linked
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "failed"));
    assert_eq!(std::fs::read_to_string(linked.root.join("unrelated").join("keep.txt")).unwrap(), "keep");
    assert!(std::fs::symlink_metadata(linked.home.join("widget")).unwrap().file_type().is_symlink());
    assert!(staging_folders(&linked.home).is_empty());

    // 2. Adopted empty destination swapped for a symlink
    let adopted = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                let dest = visible_destination(&req);
                std::fs::remove_dir(&dest).unwrap();
                let root = req.cwd.parent().unwrap().parent().unwrap();
                std::os::unix::fs::symlink(outsider(root), &dest).unwrap();
                early_eof()
            })
        })),
        ..FixtureOptions::default()
    });
    std::fs::create_dir(adopted.home.join("widget")).unwrap();
    let _ = adopted
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(adopted.root.join("unrelated").join("keep.txt")).unwrap(), "keep");

    // 3. Different real directory with data takes destination's place
    let replaced = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                let dest = visible_destination(&req);
                std::fs::create_dir(&dest).unwrap();
                std::fs::write(dest.join("keep.txt"), "keep").unwrap();
                early_eof()
            })
        })),
        ..FixtureOptions::default()
    });
    let _ = replaced
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(replaced.home.join("widget").join("keep.txt")).unwrap(), "keep");
    assert!(staging_folders(&replaced.home).is_empty());

    // 4. Symlinks inside staging are removed without following
    let inner = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                let root = req.cwd.parent().unwrap().parent().unwrap();
                let target = outsider(root);
                std::fs::create_dir_all(req.destination.join(".git")).unwrap();
                std::os::unix::fs::symlink(&target, req.destination.join(".git").join("escape")).unwrap();
                std::os::unix::fs::symlink(&target, req.cwd.join("escape")).unwrap();
                early_eof()
            })
        })),
        ..FixtureOptions::default()
    });
    let _ = inner
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(inner.root.join("unrelated").join("keep.txt")).unwrap(), "keep");
    assert!(!path_exists(&inner.home.join("widget")));
    assert!(staging_folders(&inner.home).is_empty());
}

/// ts: a staging folder that lost Aiden's owner marker is never deleted
#[tokio::test]
async fn a_staging_folder_that_lost_aidens_owner_marker_is_never_deleted() {
    for case in ["swapped", "symlink-marker", "rewritten-marker"] {
        let staging_slot: Arc<Mutex<PathBuf>> = Arc::default();
        let staging_c = Arc::clone(&staging_slot);
        let errors: Arc<Mutex<Vec<String>>> = Arc::default();
        let errors_c = Arc::clone(&errors);
        let case_name = case.to_owned();
        let f = fixture(FixtureOptions {
            log_error: Some(Arc::new(move |_a, _m, err| errors_c.lock().unwrap().push(err.to_owned()))),
            run_clone: Some(Arc::new(move |req: GitCloneRequest| {
                let staging_slot = Arc::clone(&staging_c);
                let case_name = case_name.clone();
                Box::pin(async move {
                    *staging_slot.lock().unwrap() = req.cwd.clone();
                    let marker = req.cwd.join(".aiden-clone-owner");
                    match case_name.as_str() {
                        "swapped" => {
                            let aside = PathBuf::from(format!("{}-aside", req.cwd.display()));
                            std::fs::rename(&req.cwd, &aside).unwrap();
                            std::fs::create_dir(&req.cwd).unwrap();
                            std::fs::write(req.cwd.join("keep.txt"), "keep").unwrap();
                        }
                        "symlink-marker" => {
                            let copy = req.cwd.parent().unwrap().join("token-copy");
                            std::fs::write(&copy, std::fs::read_to_string(&marker).unwrap()).unwrap();
                            std::fs::remove_file(&marker).unwrap();
                            std::os::unix::fs::symlink(&copy, &marker).unwrap();
                            std::fs::write(req.cwd.join("keep.txt"), "keep").unwrap();
                        }
                        "rewritten-marker" => {
                            std::fs::write(&marker, "someone-else").unwrap();
                            std::fs::write(req.cwd.join("keep.txt"), "keep").unwrap();
                        }
                        _ => unreachable!(),
                    }
                    early_eof()
                })
            })),
            ..FixtureOptions::default()
        });
        let res = f
            .service
            .clone_repo(
                CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
                clone_opts(Arc::default(), IntakeCancel::new()),
            )
            .await
            .unwrap();
        assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "failed"), "{case}");
        let staging = staging_slot.lock().unwrap().clone();
        assert_eq!(std::fs::read_to_string(staging.join("keep.txt")).unwrap(), "keep", "{case}");
        assert_eq!(errors.lock().unwrap().len(), 1, "{case}: skipped cleanup is logged");
    }
}

/// ts: a destination that appears during a successful clone is never overwritten
#[tokio::test]
async fn a_destination_that_appears_during_a_successful_clone_is_never_overwritten() {
    // 1. Filled directory appears during clone
    let filled = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir_all(req.destination.join(".git")).unwrap();
                let dest = visible_destination(&req);
                std::fs::create_dir(&dest).unwrap();
                std::fs::write(dest.join("theirs.txt"), "keep").unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let res = filled
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "destination-exists"));
    let names: Vec<String> = std::fs::read_dir(filled.home.join("widget"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["theirs.txt"]);
    assert!(staging_folders(&filled.home).is_empty());
    assert_eq!(filled.workspaces.lock().unwrap().len(), 0);

    // 2. Symlink appears during clone
    let linked = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir_all(req.destination.join(".git")).unwrap();
                let root = req.cwd.parent().unwrap().parent().unwrap();
                std::os::unix::fs::symlink(outsider(root), visible_destination(&req)).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let res = linked
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "destination-exists"));
    assert!(std::fs::symlink_metadata(linked.home.join("widget")).unwrap().file_type().is_symlink());

    // 3. Empty folder is adopted
    let adopted = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir_all(req.destination.join(".git")).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    std::fs::create_dir(adopted.home.join("widget")).unwrap();
    let res = adopted
        .service
        .clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: None },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Ok { .. }));
    assert!(path_exists(&adopted.home.join("widget").join(".git")));
    assert!(staging_folders(&adopted.home).is_empty());
}

/// ts: clone refuses a destination that is a symlink, even to an empty folder
#[tokio::test]
async fn clone_refuses_a_destination_that_is_a_symlink_even_to_an_empty_folder() {
    let f = fixture(FixtureOptions::default());
    let empty = f.root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let link = f.root.join("widget-link");
    std::os::unix::fs::symlink(&empty, &link).unwrap();
    let res = f
        .service
        .clone_repo(
            CloneRequestInput {
                url: Some("acme/widget".to_owned()),
                destination: Some(link.to_string_lossy().into_owned()),
            },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "invalid-destination"));
    assert_eq!(f.clone_requests.lock().unwrap().len(), 0);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
}

/// ts: clones into aliases of one folder cannot run at the same time
#[tokio::test]
async fn clones_into_aliases_of_one_folder_cannot_run_at_the_same_time() {
    let release_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::default();
    let release_c = Arc::clone(&release_tx);
    let f = fixture(FixtureOptions {
        case_insensitive_paths: Some(true),
        run_clone: Some(Arc::new(move |req: GitCloneRequest| {
            let release_slot = Arc::clone(&release_c);
            Box::pin(async move {
                let (tx, rx) = tokio::sync::oneshot::channel();
                *release_slot.lock().unwrap() = Some(tx);
                let _ = rx.await;
                std::fs::create_dir_all(req.destination.join(".git")).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let real = f.root.join("real");
    std::fs::create_dir(&real).unwrap();
    let link = f.root.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let svc = Arc::clone(&f.service);
    let first_dest = real.join("widget").to_string_lossy().into_owned();
    let first = tokio::spawn(async move {
        svc.clone_repo(
            CloneRequestInput { url: Some("acme/widget".to_owned()), destination: Some(first_dest) },
            clone_opts(Arc::default(), IntakeCancel::new()),
        )
        .await
    });
    for _ in 0..200 {
        if f.clone_requests.lock().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(f.clone_requests.lock().unwrap().len(), 1);
    for alias in [link.join("widget"), real.join("WIDGET")] {
        let second = f
            .service
            .clone_repo(
                CloneRequestInput {
                    url: Some("acme/widget".to_owned()),
                    destination: Some(alias.to_string_lossy().into_owned()),
                },
                clone_opts(Arc::default(), IntakeCancel::new()),
            )
            .await
            .unwrap();
        assert!(matches!(second, WorkspaceCloneResult::Err { ref code, .. } if code == "busy"), "{alias:?}");
    }
    release_tx.lock().unwrap().take().unwrap().send(()).unwrap();
    let res = first.await.unwrap().unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Ok { .. }));
    assert!(path_exists(&real.join("widget").join(".git")));
    assert_eq!(f.clone_requests.lock().unwrap().len(), 1);
}

/// ts: the real runner streams progress, and cancel or timeout stops Git
#[tokio::test]
async fn the_real_runner_streams_progress_and_cancel_or_timeout_stops_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let slow_git = root.join("slow-git");
    std::fs::write(
        &slow_git,
        "#!/bin/sh\nprintf 'Cloning into widget...\\n' >&2\nprintf 'Receiving objects:  10%% (1/10)\\rReceiving objects:  40%% (4/10)\\r' >&2\nexec sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&slow_git, std::fs::Permissions::from_mode(0o755)).unwrap();

    let signal = IntakeCancel::new();
    let progress: Arc<Mutex<Vec<GitCloneProgress>>> = Arc::default();
    let clock = aiden_core::SystemClock::new();
    let started = aiden_core::Clock::monotonic(&clock);
    let runner = create_git_clone_runner(GitCloneRunnerOptions {
        git_binary: Some(slow_git.to_string_lossy().into_owned()),
        ..GitCloneRunnerOptions::default()
    });
    let prog_c = Arc::clone(&progress);
    let sig_c = signal.clone();
    let dest = root.join("widget");
    let cwd = root.clone();
    let running = tokio::spawn(async move {
        runner(GitCloneRequest {
            url: FIXTURE_URL.to_owned(),
            destination: dest,
            cwd,
            signal: sig_c,
            on_progress: Arc::new(move |ev| prog_c.lock().unwrap().push(ev)),
        })
        .await
    });

    while !progress.lock().unwrap().iter().any(|e| e.phase == "Receiving objects")
        && aiden_core::Clock::monotonic(&clock).saturating_sub(started) < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let p = progress.lock().unwrap();
        assert_eq!(p.first().map(|e| e.phase.as_str()), Some("Cloning"));
        assert_eq!(p.iter().find(|e| e.phase == "Receiving objects").and_then(|e| e.percent), Some(10));
    }
    signal.abort();
    let cancelled = running.await.unwrap();
    assert!(matches!(cancelled, GitCloneOutcome::Err { reason: GitCloneErrorReason::Cancelled, .. }));
    assert!(aiden_core::Clock::monotonic(&clock).saturating_sub(started) < Duration::from_secs(10));

    let timeout_runner = create_git_clone_runner(GitCloneRunnerOptions {
        git_binary: Some(slow_git.to_string_lossy().into_owned()),
        timeout: Duration::from_millis(150),
        ..GitCloneRunnerOptions::default()
    });
    let timed_out = timeout_runner(GitCloneRequest {
        url: FIXTURE_URL.to_owned(),
        destination: root.join("widget2"),
        cwd: root.clone(),
        signal: IntakeCancel::new(),
        on_progress: Arc::new(|_| {}),
    })
    .await;
    assert!(matches!(timed_out, GitCloneOutcome::Err { reason: GitCloneErrorReason::Timeout, .. }));
}

/// ts: a cancelled clone settles only after Git helpers that ignore SIGTERM are gone
#[tokio::test]
async fn a_cancelled_clone_settles_only_after_git_helpers_that_ignore_sigterm_are_gone() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let helper_pid_file = root.join("helper.pid");
    let slow_git = root.join("slow-git");
    std::fs::write(
        &slow_git,
        format!(
            "#!/bin/sh\nsh -c 'trap \"\" TERM; echo $$ > \"{0}\"; while [ -e \"{0}\" ]; do sleep 0.05; done' >/dev/null 2>&1 &\nwait\n",
            helper_pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&slow_git, std::fs::Permissions::from_mode(0o755)).unwrap();

    let signal = IntakeCancel::new();
    let runner = create_git_clone_runner(GitCloneRunnerOptions {
        git_binary: Some(slow_git.to_string_lossy().into_owned()),
        ..GitCloneRunnerOptions::default()
    });
    let sig_c = signal.clone();
    let dest = root.join("widget");
    let cwd = root.clone();
    let running = tokio::spawn(async move {
        runner(GitCloneRequest {
            url: FIXTURE_URL.to_owned(),
            destination: dest,
            cwd,
            signal: sig_c,
            on_progress: Arc::new(|_| {}),
        })
        .await
    });

    let clock = aiden_core::SystemClock::new();
    let mut helper_pid: u32 = 0;
    let deadline = aiden_core::Clock::monotonic(&clock) + Duration::from_secs(5);
    while helper_pid == 0 && aiden_core::Clock::monotonic(&clock) < deadline {
        if let Ok(text) = std::fs::read_to_string(&helper_pid_file) {
            helper_pid = text.trim().parse().unwrap_or(0);
        }
        if helper_pid == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(helper_pid > 0, "the helper must start");
    signal.abort();
    let outcome = running.await.unwrap();
    assert!(matches!(outcome, GitCloneOutcome::Err { reason: GitCloneErrorReason::Cancelled, .. }));

    let mut alive = true;
    for _ in 0..25 {
        alive = process_running(helper_pid);
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive, "the helper is stopped with Git's process group");
}

/// ts: clone progress lines and failures are parsed into short user-facing results
#[test]
fn clone_progress_lines_and_failures_are_parsed_into_short_user_facing_results() {
    assert_eq!(
        parse_git_clone_progress("Cloning into 'widget'..."),
        Some(GitCloneProgress { phase: "Cloning".to_owned(), percent: None })
    );
    assert_eq!(
        parse_git_clone_progress("remote: Counting objects: 100% (12/12), done."),
        Some(GitCloneProgress { phase: "Counting objects".to_owned(), percent: Some(100) })
    );
    assert_eq!(
        parse_git_clone_progress("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s"),
        Some(GitCloneProgress { phase: "Receiving objects".to_owned(), percent: Some(45) })
    );
    assert_eq!(
        parse_git_clone_progress("remote: Enumerating objects: 1234, done."),
        Some(GitCloneProgress { phase: "Enumerating objects".to_owned(), percent: None })
    );
    assert_eq!(parse_git_clone_progress("warning: You appear to have cloned an empty repository."), None);

    let cases = [
        ("fatal: could not read Username for 'https://github.com': terminal prompts disabled", "auth-failed"),
        (
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "auth-failed",
        ),
        ("remote: Repository not found.\nfatal: repository 'https://github.com/a/b.git/' not found", "not-found"),
        ("fatal: unable to access 'https://nope.invalid/a.git/': Could not resolve host: nope.invalid", "network"),
        ("ssh: Could not resolve hostname nope.invalid: nodename nor servname provided", "network"),
        ("Host key verification failed.\nfatal: Could not read from remote repository.", "host-key"),
        ("fatal: early EOF", "failed"),
    ];
    for (stderr, code) in cases {
        assert_eq!(classify_clone_failure(stderr).0, code, "{stderr}");
    }

    assert_eq!(
        clone_failure_detail(
            "Receiving objects:  10% (1/10)\rfatal: unable to access 'https://user:s3cret@host.example/x.git/' from /Users/me/projects\n",
            "/Users/me",
        ),
        Some("fatal: unable to access 'https://***@host.example/x.git/' from ~/projects".to_owned())
    );
}

/// ts: remote clone publishes optional environment files privately before registration and replays without another clone
#[tokio::test]
async fn remote_clone_publishes_optional_environment_files_privately_before_registration_and_replays_without_another_clone()
 {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, Some(".env*"));
    let f = fixture(FixtureOptions {
        run_clone: Some(create_git_clone_runner(GitCloneRunnerOptions {
            extra_config: vec![
                ("protocol.file.allow".to_owned(), "always".to_owned()),
                (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
            ],
            ..GitCloneRunnerOptions::default()
        })),
        ..FixtureOptions::default()
    });
    let consumed = Arc::new(AtomicUsize::new(0));
    let revalidated = Arc::new(AtomicUsize::new(0));
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::clone(&consumed),
        revalidated: Arc::clone(&revalidated),
        on_revalidate: None,
    });
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let remote = build_remote_service(&f, browser, Arc::clone(&snapshots));
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env.local", "content": "KEY=synthetic-private" }]
    });
    let result = remote.create("device", "clone-idempotent-key", &input, &|| false).await.unwrap();
    let dest = f.home.join("widget");
    assert_eq!(std::fs::read_to_string(dest.join(".env.local")).unwrap(), "KEY=synthetic-private");
    assert_eq!(std::fs::metadata(dest.join(".env.local")).unwrap().permissions().mode() & 0o777, 0o600);
    run_git(&dest, &["add", "-A", "--", "."]);
    assert!(!run_git(&dest, &["diff", "--cached", "--name-only"]).contains(".env.local"));
    assert_eq!(f.workspaces.lock().unwrap().len(), 1);
    let result_json = aiden_json::to_string(&result);
    assert!(!result_json.contains(f.home.to_string_lossy().as_ref()));
    assert!(!result_json.contains("synthetic-private"));
    let snap_json = aiden_json::to_string(&Value::Array(snapshots.lock().unwrap().clone()));
    assert!(!snap_json.contains("synthetic-private"));

    let replayed = remote.create("device", "clone-idempotent-key", &input, &|| false).await.unwrap();
    assert_eq!(replayed, result);
    assert_eq!(f.clone_requests.lock().unwrap().len(), 1);
    assert_eq!(consumed.load(Ordering::SeqCst), 1);
    assert!(revalidated.load(Ordering::SeqCst) >= 3);
}

/// ts: remote clone refuses environment files that the destination does not ignore
#[tokio::test]
async fn remote_clone_refuses_environment_files_that_the_destination_does_not_ignore() {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, None);
    let f = fixture(FixtureOptions {
        run_clone: Some(create_git_clone_runner(GitCloneRunnerOptions {
            extra_config: vec![
                ("protocol.file.allow".to_owned(), "always".to_owned()),
                (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
            ],
            ..GitCloneRunnerOptions::default()
        })),
        ..FixtureOptions::default()
    });
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env.local", "content": "SECRET=synthetic" }]
    });
    let err = remote.create("device", "clone-unignored-file", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("destination repository must ignore"), "{err}");
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: destination ignore admission does not depend on case-insensitive Git configuration
#[tokio::test]
async fn destination_ignore_admission_does_not_depend_on_case_insensitive_git_configuration() {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, Some(".ENV*"));
    let base_runner = create_git_clone_runner(GitCloneRunnerOptions {
        extra_config: vec![
            ("protocol.file.allow".to_owned(), "always".to_owned()),
            (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
        ],
        ..GitCloneRunnerOptions::default()
    });
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(move |req: GitCloneRequest| {
            let dest = req.destination.clone();
            let fut = base_runner(req);
            Box::pin(async move {
                let res = fut.await;
                if res == GitCloneOutcome::Ok {
                    run_git(&dest, &["config", "core.ignorecase", "true"]);
                }
                res
            })
        })),
        ..FixtureOptions::default()
    });
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env.local", "content": "SECRET=synthetic" }]
    });
    let err = remote.create("device", "clone-ignore-case-key", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("destination repository must ignore"), "{err}");
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: destination rejects mixed-case negation under normal Git staging
#[tokio::test]
async fn destination_rejects_mixed_case_negation_under_normal_git_staging() {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, Some(".env*\n!.ENV.local"));
    let base_runner = create_git_clone_runner(GitCloneRunnerOptions {
        extra_config: vec![
            ("protocol.file.allow".to_owned(), "always".to_owned()),
            (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
        ],
        ..GitCloneRunnerOptions::default()
    });
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(move |req: GitCloneRequest| {
            let dest = req.destination.clone();
            let fut = base_runner(req);
            Box::pin(async move {
                let res = fut.await;
                if res == GitCloneOutcome::Ok {
                    run_git(&dest, &["config", "core.ignorecase", "true"]);
                }
                res
            })
        })),
        ..FixtureOptions::default()
    });
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env.local", "content": "SECRET=synthetic" }]
    });
    let err = remote.create("device", "clone-ignore-negation", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("destination repository must ignore"), "{err}");
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: destination cannot rely on a user-level Git exclude
#[tokio::test]
async fn destination_cannot_rely_on_a_user_level_git_exclude() {
    let bare_dir = tempfile::tempdir().unwrap();
    let bare_root = std::fs::canonicalize(bare_dir.path()).unwrap();
    let bare = bare_repository(&bare_root, None);
    let excludes = bare_root.join("global-excludes");
    std::fs::write(&excludes, ".env*\n").unwrap();
    // Pass core.excludesFile as an extra config simulating a global user exclude.
    let f = fixture(FixtureOptions {
        run_clone: Some(create_git_clone_runner(GitCloneRunnerOptions {
            extra_config: vec![
                ("protocol.file.allow".to_owned(), "always".to_owned()),
                (format!("url.file://{}.insteadOf", bare.display()), FIXTURE_URL.to_owned()),
                ("core.excludesFile".to_owned(), excludes.to_string_lossy().into_owned()),
            ],
            ..GitCloneRunnerOptions::default()
        })),
        ..FixtureOptions::default()
    });
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env.local", "content": "SECRET=synthetic" }]
    });
    let err = remote.create("device", "clone-global-ignore-key", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("destination repository must ignore"), "{err}");
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: a cloned symlink cannot receive transferred environment secrets and failure removes only private staging
#[tokio::test]
async fn a_cloned_symlink_cannot_receive_transferred_environment_secrets_and_failure_removes_only_private_staging() {
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir(&req.destination).unwrap();
                run_git(&req.destination, &["init", "-q"]);
                std::fs::write(req.destination.join(".gitignore"), ".env\n").unwrap();
                std::os::unix::fs::symlink("/tmp/never-write-environment", req.destination.join(".env")).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env", "content": "KEY=synthetic" }]
    });
    let err = remote.create("device", "clone-fails-safely", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("could not be cloned"), "{err}");
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
}

/// ts: cancellation before publishing discards the clone rather than registering it
#[tokio::test]
async fn cancellation_before_publishing_discards_the_clone_rather_than_registering_it() {
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir(&req.destination).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let signal = IntakeCancel::new();
    let sig_bp = signal.clone();
    let mut opts = clone_opts(Arc::default(), signal);
    opts.before_publish = Some(Arc::new(move |_staged| {
        let sig = sig_bp.clone();
        Box::pin(async move {
            sig.abort();
            Ok(())
        })
    }));
    let res = f
        .service
        .clone_repo(CloneRequestInput { url: Some(FIXTURE_URL.to_owned()), destination: None }, opts)
        .await
        .unwrap();
    assert!(matches!(res, WorkspaceCloneResult::Err { ref code, .. } if code == "cancelled"));
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
}

/// ts: revoking an approved root during clone prevents environment writes and registration
#[tokio::test]
async fn revoking_an_approved_root_during_clone_prevents_environment_writes_and_registration() {
    let approved = Arc::new(AtomicBool::new(true));
    let approved_c = Arc::clone(&approved);
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(move |req: GitCloneRequest| {
            let approved = Arc::clone(&approved_c);
            Box::pin(async move {
                std::fs::create_dir(&req.destination).unwrap();
                approved.store(false, Ordering::SeqCst);
                GitCloneOutcome::Ok
            })
        })),
        ..FixtureOptions::default()
    });
    let approved_r = Arc::clone(&approved);
    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: Some(Arc::new(move |_| {
            if !approved_r.load(Ordering::SeqCst) {
                return Err("policy changed".to_owned());
            }
            Ok(())
        })),
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": [{ "name": ".env", "content": "KEY=synthetic" }]
    });
    let err = remote.create("device", "clone-root-policy-key", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("could not be cloned"), "{err}");
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(&f.home).unwrap().count(), 0);
}

/// ts: remote clone rejects a published-child ${replacement} substitution without deleting unrelated data
#[tokio::test]
async fn remote_clone_rejects_a_published_child_substitution_without_deleting_unrelated_data() {
    for replacement in ["symlink", "directory"] {
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = std::fs::canonicalize(outside_dir.path()).unwrap().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept.txt"), "unrelated data").unwrap();

        let f = fixture(FixtureOptions {
            run_clone: Some(Arc::new(|req: GitCloneRequest| {
                Box::pin(async move {
                    std::fs::create_dir(&req.destination).unwrap();
                    run_git(&req.destination, &["init", "-q"]);
                    std::fs::write(req.destination.join(".gitignore"), ".env\n").unwrap();
                    GitCloneOutcome::Ok
                })
            })),
            ..FixtureOptions::default()
        });
        let destination = f.home.join("widget");
        let dest_c = destination.clone();
        let outside_c = outside.clone();
        let repl = replacement.to_owned();
        let browser = Arc::new(FakeSelectionPort {
            claim: default_claim(&f.home),
            consumed: Arc::default(),
            revalidated: Arc::default(),
            on_revalidate: Some(Arc::new(move |checks| {
                if checks == 4 {
                    let moved = PathBuf::from(format!("{}-moved", dest_c.display()));
                    std::fs::rename(&dest_c, &moved).unwrap();
                    if repl == "symlink" {
                        std::os::unix::fs::symlink(&outside_c, &dest_c).unwrap();
                    } else {
                        std::fs::rename(&outside_c, &dest_c).unwrap();
                    }
                }
                Ok(())
            })),
        });
        let remote = build_remote_service(&f, browser, Arc::default());
        let input = json!({
            "mode": "clone",
            "selection": selection_token(),
            "url": FIXTURE_URL,
            "files": [{ "name": ".env", "content": "KEY=synthetic" }]
        });
        let err = remote.create("device", "clone-child-identity-key", &input, &|| false).await.unwrap_err().to_string();
        assert!(err.contains("could not be registered"), "{replacement}: {err}");
        assert_eq!(f.workspaces.lock().unwrap().len(), 0);
        assert_eq!(std::fs::read_to_string(destination.join("kept.txt")).unwrap(), "unrelated data");
        let moved = PathBuf::from(format!("{}-moved", destination.display()));
        assert_eq!(std::fs::read_to_string(moved.join(".env")).unwrap(), "KEY=synthetic");
        assert!(staging_folders(&f.home).is_empty());
    }
}

/// ts: remote clone repeats its child identity guard inside persistence after save admission awaits
#[tokio::test]
async fn remote_clone_repeats_its_child_identity_guard_inside_persistence_after_save_admission_awaits() {
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = std::fs::canonicalize(outside_dir.path()).unwrap();
    std::fs::write(outside.join("kept.txt"), "unrelated").unwrap();

    let dest_slot: Arc<Mutex<PathBuf>> = Arc::default();
    let dest_bs = Arc::clone(&dest_slot);
    let outside_bs = outside.clone();
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir(&req.destination).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        before_save: Some(Arc::new(move || {
            let dest = dest_bs.lock().unwrap().clone();
            let moved = PathBuf::from(format!("{}-moved", dest.display()));
            std::fs::rename(&dest, &moved).unwrap();
            std::os::unix::fs::symlink(&outside_bs, &dest).unwrap();
        })),
        ..FixtureOptions::default()
    });
    let destination = f.home.join("widget");
    *dest_slot.lock().unwrap() = destination.clone();

    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": []
    });
    let err = remote.create("device", "clone-child-save-key", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("could not be registered"), "{err}");
    assert_eq!(f.workspaces.lock().unwrap().len(), 0);
    assert_eq!(std::fs::read_to_string(destination.join("kept.txt")).unwrap(), "unrelated");
}

/// ts: remote clone's duplicate-existing fallback cannot admit a substituted child
#[tokio::test]
async fn remote_clones_duplicate_existing_fallback_cannot_admit_a_substituted_child() {
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = std::fs::canonicalize(outside_dir.path()).unwrap();

    let dest_slot: Arc<Mutex<PathBuf>> = Arc::default();
    let ws_slot: Arc<Mutex<Option<Arc<Mutex<Vec<Object>>>>>> = Arc::default();
    let dest_bc = Arc::clone(&dest_slot);
    let ws_bc = Arc::clone(&ws_slot);
    let outside_bc = outside.clone();
    let f = fixture(FixtureOptions {
        run_clone: Some(Arc::new(|req: GitCloneRequest| {
            Box::pin(async move {
                std::fs::create_dir(&req.destination).unwrap();
                GitCloneOutcome::Ok
            })
        })),
        before_create: Some(Arc::new(move || {
            let dest = dest_bc.lock().unwrap().clone();
            let moved = PathBuf::from(format!("{}-moved", dest.display()));
            std::fs::rename(&dest, &moved).unwrap();
            std::os::unix::fs::symlink(&outside_bc, &dest).unwrap();
            if let Some(ws) = ws_bc.lock().unwrap().as_ref() {
                let mut obj = Object::new();
                obj.insert("id", "unrelated-existing".into());
                obj.insert("name", "Existing".into());
                obj.insert("folderPath", outside_bc.to_string_lossy().into_owned().into());
                obj.insert("permission", "ask".into());
                ws.lock().unwrap().push(obj);
            }
        })),
        ..FixtureOptions::default()
    });
    *dest_slot.lock().unwrap() = f.home.join("widget");
    *ws_slot.lock().unwrap() = Some(Arc::clone(&f.workspaces));

    let browser = Arc::new(FakeSelectionPort {
        claim: default_claim(&f.home),
        consumed: Arc::default(),
        revalidated: Arc::default(),
        on_revalidate: None,
    });
    let remote = build_remote_service(&f, browser, Arc::default());
    let input = json!({
        "mode": "clone",
        "selection": selection_token(),
        "url": FIXTURE_URL,
        "files": []
    });
    let err = remote.create("device", "clone-child-duplicate-key", &input, &|| false).await.unwrap_err().to_string();
    assert!(err.contains("could not be registered"), "{err}");
    assert_eq!(f.workspaces.lock().unwrap().len(), 1);
    assert_eq!(f.workspaces.lock().unwrap()[0].get("id").and_then(Value::as_str), Some("unrelated-existing"));
}
