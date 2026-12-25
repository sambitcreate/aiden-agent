//! port-of: main/services/first-message-worktree.test.ts
//!
//! The real managed-worktree service ([`WorkspaceWorktreeApplicationService`]) over a real
//! [`GitService`] ([`ManagedWorktreeGit`]), an in-memory workspace list, and the file ledger. The
//! `origin` remote is a local bare repository; nothing touches the network.
//!
//! Deviations from the TS harness, all on the chat side (the worktree side is the production code):
//! - The TS plain committer (`createFirstMessageCommitter` over the chat store and
//!   `ChatTurnAdmission`) has no Rust port yet, so [`Chats`] is an in-memory stand-in that saves
//!   the first message once per draft. The turn-admission assertions (`turns.releaseMatching`,
//!   `turns.handoff`) are replaced by the saved chat's workspace id.
//! - `parseChatFirstMessage` still refuses worktree requests in `aiden-chat-orchestration`, so a
//!   send validates its `worktree` field with `parse_first_message_worktree_request` (the same
//!   validator the TS parser calls) and the helper ties it to the draft and workspace.
//! - TS `Promise.all` double sends run one after the other (Rust calls are synchronous).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::{CancelToken, ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_json::{Value, json};
use aiden_worktrees::{
    CreateWorktreeOptions, ExistingWorktree, FirstMessageWorktreeBaseSource, FirstMessageWorktreeFailure,
    FirstMessageWorktreeInfo, FirstMessageWorktreeLedger, FirstMessageWorktreeProgress, FirstMessageWorktreeRecord,
    FirstMessageWorktreeRequest, GitCreatedWorktree, GitDeleteWorktreeResult, GitWorktreeBase, GitWorktreeBaseUpstream,
    ManagedWorktreeDeletionLifecycle, ManagedWorktreeDirtyState, ManagedWorktreeGit, ManagedWorktreeRecord,
    ManagedWorktreeSnapshotCapture, OwnedWorktreeRollback, ResolvedWorkspace, ServiceFirstMessageWorktrees,
    ServiceResult, WorkspaceLookup, WorkspaceWorktreeApplicationService, WorkspaceWorktreeDependencies,
    WorktreeCommitError, WorktreeFirstMessageDependencies, WorktreeFirstMessageResult, WorktreeFromBaseRequest,
    create_file_first_message_worktree_ledger, create_first_message_worktree_coordinator,
    create_workspace_worktree_application_service, default_worktree_directory_remover,
    parse_first_message_worktree_request, worktree_first_message_commit,
};

const OWNER: &str = "document-1";

fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn hardened_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into()),
        ("HOME".into(), home.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), "Aiden Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "aiden@example.test".into()),
        ("GIT_COMMITTER_NAME".into(), "Aiden Test".into()),
        ("GIT_COMMITTER_EMAIL".into(), "aiden@example.test".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

/// `git-test-support.ts` `git(cwd, args)`: trimmed stdout, failing loudly.
fn git(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(hardened_env(home))
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A bare `origin` and a clone of it (`repository`) on `main`, with a hook probe installed.
struct Repos {
    _temp: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    seed: PathBuf,
    repository: PathBuf,
    marker: PathBuf,
}

impl Repos {
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        git(&self.home, cwd, args)
    }

    fn commit(&self, cwd: &Path, file: &str, contents: &str, message: &str) -> String {
        std::fs::write(cwd.join(file), contents).unwrap();
        self.git(cwd, &["add", file]);
        self.git(cwd, &["-c", "core.hooksPath=/dev/null", "commit", "-m", message]);
        self.git(cwd, &["rev-parse", "HEAD"])
    }

    fn branch_of(&self, worktree: &Path) -> String {
        self.git(worktree, &["symbolic-ref", "--short", "HEAD"])
    }

    fn registered_worktrees(&self) -> usize {
        self.git(&self.repository, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count()
    }
}

fn repositories() -> Repos {
    let temp = tempfile::Builder::new().prefix("aiden-wt-send-").tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    let repository = root.join("repository");
    let repos = Repos {
        _temp: temp,
        home,
        root: root.clone(),
        seed: seed.clone(),
        repository: repository.clone(),
        marker: root.join("hook-ran"),
    };
    repos.git(&root, &["init", "--bare", "--initial-branch=main", origin.to_str().unwrap()]);
    repos.git(&root, &["init", "--initial-branch=main", seed.to_str().unwrap()]);
    repos.commit(&seed, "README.md", "initial\n", "Initial commit");
    repos.git(&seed, &["remote", "add", "origin", origin.to_str().unwrap()]);
    repos.git(&seed, &["-c", "core.hooksPath=/dev/null", "push", "origin", "main"]);
    repos.git(
        &root,
        &["-c", "core.hooksPath=/dev/null", "clone", origin.to_str().unwrap(), repository.to_str().unwrap()],
    );
    for hook in ["post-checkout", "reference-transaction", "post-merge"] {
        let path = repository.join(".git").join("hooks").join(hook);
        std::fs::write(&path, format!("#!/bin/sh\necho {hook} >> {:?}\n", repos.marker.display().to_string())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = &repos.root;
    repos
}

fn git_service(home: &Path) -> GitService {
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
    GitService::new(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: EnvSnapshot::from_pairs(hardened_env(home)),
        platform: ExecPlatform::current(),
        resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
        clock,
    })
}

/// The host side of the service: real Git, an in-memory workspace list.
struct Host {
    git: GitService,
    workspaces: BTreeMap<String, Value>,
    worktree_root: PathBuf,
    snapshot_root: PathBuf,
    next_workspace: usize,
    create_calls: Vec<String>,
    /// Fault injection inside Git's own rollback (TS `quarantineAndRemoveManagedWorktree`).
    rollback_fails: Arc<AtomicBool>,
}

impl Host {
    fn managed_git(&self) -> ManagedWorktreeGit<'_> {
        let fails = Arc::clone(&self.rollback_fails);
        let remove = default_worktree_directory_remover();
        ManagedWorktreeGit::new(&self.git).with_worktree_directory_remover(Box::new(
            move |git, repository, worktree| {
                if fails.load(Ordering::SeqCst) {
                    return Err("git worktree remove is busy".into());
                }
                remove(git, repository, worktree)
            },
        ))
    }

    fn resolve_workspace(&self, id: &str) -> ServiceResult<ResolvedWorkspace> {
        let workspace = self.workspaces.get(id).ok_or_else(|| format!("Workspace {id} was not found."))?;
        let folder = workspace.get("folderPath").and_then(Value::as_str).unwrap_or_default();
        if workspace.get("permission").and_then(Value::as_str) == Some("none") {
            return Err(format!("{id} does not allow local file access.").into());
        }
        let folder_path = std::fs::canonicalize(folder).map_err(|error| error.to_string())?;
        Ok(ResolvedWorkspace { folder_path, workspace: workspace.clone() })
    }
}

impl WorkspaceLookup for Host {
    fn get_workspace(&mut self, workspace_id: &str) -> Option<Value> {
        self.workspaces.get(workspace_id).cloned()
    }
}

impl WorkspaceWorktreeDependencies for Host {
    fn resolve(&mut self, workspace_id: &str, _for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>> {
        self.resolve_workspace(workspace_id).map(Some)
    }
    fn environment_run(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)> {
        Ok((self.resolve_workspace(workspace_id)?, CancelToken::new()))
    }
    fn environment_run_record(&mut self, _owner: &str, _workspace_id: &str) -> ServiceResult<(Value, CancelToken)> {
        Err("unexpected runRecord".into())
    }
    fn ensure_worktree_root(&mut self) -> ServiceResult<PathBuf> {
        std::fs::create_dir_all(&self.worktree_root).map_err(|error| error.to_string())?;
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
        cancel: &CancelToken,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree> {
        self.create_calls.push(branch.to_owned());
        self.managed_git().create_worktree(folder_path, root, branch, Some(cancel), options)
    }
    fn supports_create_from_base(&self) -> bool {
        true
    }
    fn resolve_worktree_base(
        &mut self,
        folder: &Path,
        base_ref: &str,
        cancel: &CancelToken,
    ) -> ServiceResult<GitWorktreeBase> {
        self.managed_git().resolve_worktree_base(folder, base_ref, Some(cancel))
    }
    fn fetch_worktree_base(
        &mut self,
        folder: &Path,
        upstream: &GitWorktreeBaseUpstream,
        cancel: &CancelToken,
    ) -> ServiceResult<String> {
        self.managed_git().fetch_worktree_base(folder, upstream, Some(cancel))
    }
    fn local_branch_names(&mut self, folder: &Path, cancel: &CancelToken) -> ServiceResult<Vec<String>> {
        self.managed_git().local_branch_names(folder, Some(cancel))
    }
    fn supports_rollback_owned_worktree(&self) -> bool {
        true
    }
    fn rollback_owned_worktree(
        &mut self,
        folder: &Path,
        branch: &str,
        token: &str,
        head: &str,
    ) -> ServiceResult<OwnedWorktreeRollback> {
        self.managed_git().rollback_owned_worktree(folder, branch, token, head)
    }
    fn rollback_worktree(
        &mut self,
        folder: &Path,
        created: &GitCreatedWorktree,
        provisioned: &[String],
    ) -> ServiceResult<()> {
        self.managed_git().rollback_worktree(folder, created, provisioned)
    }
    fn delete_managed_worktree(
        &mut self,
        _managed: &ManagedWorktreeRecord,
        _cancel: &CancelToken,
        _lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        Err("unexpected delete".into())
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
        Ok(())
    }
    fn workspace_path_exists(&mut self, _path: &Path) -> ServiceResult<bool> {
        Ok(false)
    }
    fn check_create_capacity(&mut self, _root: &Path, _bytes: u64) -> ServiceResult<()> {
        Ok(())
    }
    fn check_snapshot_capacity(&mut self, _root: &Path, _bytes: u64) -> ServiceResult<()> {
        Ok(())
    }
    fn provision_included_files(
        &mut self,
        _source_root: &Path,
        _worktree_path: &Path,
        _cancel: &CancelToken,
        _on_provisioned: &mut dyn FnMut(&str),
    ) -> ServiceResult<Vec<String>> {
        Ok(Vec::new())
    }
    fn repository_paths(&mut self, folder: &Path) -> ServiceResult<(PathBuf, PathBuf)> {
        self.managed_git().repository_paths(folder)
    }
    fn dirty_state(&mut self, _repository: &Path, _worktree: &Path) -> ServiceResult<ManagedWorktreeDirtyState> {
        Err("unexpected dirty state".into())
    }
    fn expand_ignored_paths(
        &mut self,
        _r: &Path,
        _w: &Path,
        _ignored: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        Ok(Some(Vec::new()))
    }
    fn snapshot_content_bytes(&mut self, _repository: &Path, _worktree: &Path) -> ServiceResult<u64> {
        Ok(0)
    }
    fn capture_worktree_snapshot(
        &mut self,
        _repository: &Path,
        _worktree: &Path,
        _snapshot_id: &str,
        _cancel: &CancelToken,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture> {
        Err("unexpected snapshot".into())
    }
    fn delete_snapshot_ref(&mut self, _repository: &Path, _id: &str, _commit: &str) -> ServiceResult<bool> {
        Ok(true)
    }
    fn save_workspace(&mut self, workspace: Value) -> ServiceResult<Value> {
        let id = workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.workspaces.insert(id, workspace.clone());
        Ok(workspace)
    }
    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.workspaces.remove(workspace_id);
        Ok(())
    }
    fn begin_workspace_mutation(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn finish_workspace_mutation(&mut self, _workspace_id: &str) {}
    fn workspace_is_changing(&mut self, _workspace_id: &str) -> bool {
        false
    }
    fn cancel_workspace_operations(&mut self, _workspace_id: &str, _except: &CancelToken) -> ServiceResult<()> {
        Ok(())
    }
    fn close_workspace_terminals(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn cancel_workspace_generation(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn cancel_workspace_schedules(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn resume_workspace_schedules(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn create_workspace_id(&mut self) -> String {
        self.next_workspace += 1;
        format!("workspace-worktree-{}", self.next_workspace)
    }
    fn now(&mut self) -> ServiceResult<i64> {
        Ok(5)
    }
    fn notify_changed(&mut self, _created: Option<&Value>) {}
    fn log_error(&mut self, _area: &str, _message: &str, _error: &str) {}
}

/// A message saved by [`Chats`].
#[derive(Debug, Clone, PartialEq)]
struct Message {
    id: String,
    content: String,
    skill: Option<Value>,
}

/// A chat saved by [`Chats`].
#[derive(Debug, Clone, PartialEq)]
struct Chat {
    id: String,
    workspace_id: String,
    messages: Vec<Message>,
}

/// In-memory stand-in for the plain first-message committer (see the module docs).
#[derive(Default)]
struct Chats {
    chats: BTreeMap<String, Chat>,
}

impl Chats {
    fn get(&self, draft_id: &str) -> Option<&Chat> {
        self.chats.get(draft_id)
    }

    /// Save the first message once; a replay of the same draft returns the saved chat.
    fn commit(&mut self, draft_id: &str, workspace_id: &str, content: &str, skill: Option<Value>) -> Chat {
        self.chats
            .entry(draft_id.to_owned())
            .or_insert_with(|| Chat {
                id: draft_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                messages: vec![Message { id: uuid(), content: content.to_owned(), skill }],
            })
            .clone()
    }
}

/// `RegisteredSkill` (only the fields the chat records).
#[derive(Debug, Clone)]
struct Skill {
    name: String,
    source: String,
}

type ResolveSkill = Box<dyn FnMut(&str, &str) -> Result<Skill, String>>;
type MakeLedger = Box<dyn Fn(&Path) -> Box<dyn FirstMessageWorktreeLedger>>;

fn file_ledger(file: &Path) -> aiden_worktrees::FileFirstMessageWorktreeLedger {
    create_file_first_message_worktree_ledger(
        file,
        Box::new(now_ms),
        aiden_worktrees::first_message::DEFAULT_MAX_RECORDS,
        aiden_worktrees::first_message::DEFAULT_MAX_AGE_MS,
        Box::new(|_, _| {}),
    )
}

/// The TS `firstMessage(content, worktree, draftId)` input.
#[derive(Clone)]
struct Input {
    draft_id: String,
    workspace_id: String,
    content: String,
    worktree: Value,
    skill_invocation: Option<String>,
}

fn first_message(content: &str, worktree: Value, draft_id: Option<String>) -> Input {
    let draft_id = draft_id.unwrap_or_else(uuid);
    let mut request = json!({ "sourceWorkspaceId": "workspace-source", "idempotencyKey": draft_id.clone() });
    for (key, value) in worktree.as_object().unwrap().iter() {
        request.as_object_mut().unwrap().insert(key.clone(), value.clone());
    }
    Input {
        draft_id,
        workspace_id: "workspace-source".to_owned(),
        content: content.to_owned(),
        worktree: request,
        skill_invocation: None,
    }
}

/// The worktree half of `parseChatFirstMessage`: the request must belong to this draft and workspace.
fn parse_request(input: &Input) -> Result<FirstMessageWorktreeRequest, String> {
    let parsed = parse_first_message_worktree_request(&input.worktree)?;
    if parsed.idempotency_key != input.draft_id.to_ascii_lowercase() || parsed.source_workspace_id != input.workspace_id
    {
        return Err("The worktree request does not belong to this draft.".to_owned());
    }
    Ok(FirstMessageWorktreeRequest {
        source_workspace_id: parsed.source_workspace_id,
        base_ref: parsed.base_ref,
        from_origin: parsed.from_origin,
        branch_name: parsed.branch_name,
        idempotency_key: parsed.idempotency_key,
    })
}

struct Harness {
    _user_data: tempfile::TempDir,
    worktrees: WorkspaceWorktreeApplicationService<Host>,
    chats: Chats,
    ledger_file: PathBuf,
    make_ledger: MakeLedger,
    resolve_skill: ResolveSkill,
    worktree_root: PathBuf,
    home: PathBuf,
}

fn harness(repos: &Repos, make_ledger: Option<MakeLedger>, resolve_skill: Option<ResolveSkill>) -> Harness {
    let user_data = tempfile::Builder::new().prefix("aiden-wt-send-data-").tempdir().unwrap();
    let user_path = std::fs::canonicalize(user_data.path()).unwrap();
    let worktree_root = user_path.join("worktrees");
    let source = json!({
        "id": "workspace-source",
        "name": "Repository",
        "folderPath": repos.repository.to_string_lossy(),
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 1,
    });
    let mut workspaces = BTreeMap::new();
    workspaces.insert("workspace-source".to_owned(), source.clone());
    // The same folder registered again, for a draft that moves workspace.
    let mut other = source;
    other.as_object_mut().unwrap().insert("id".to_owned(), Value::from("workspace-other"));
    other.as_object_mut().unwrap().insert("name".to_owned(), Value::from("Other"));
    workspaces.insert("workspace-other".to_owned(), other);
    let host = Host {
        git: git_service(&repos.home),
        workspaces,
        worktree_root: worktree_root.clone(),
        snapshot_root: user_path.join("snapshots"),
        next_workspace: 0,
        create_calls: Vec::new(),
        rollback_fails: Arc::new(AtomicBool::new(false)),
    };
    Harness {
        _user_data: user_data,
        worktrees: create_workspace_worktree_application_service(host),
        chats: Chats::default(),
        ledger_file: user_path.join("first-message-worktrees.json"),
        make_ledger: make_ledger.unwrap_or_else(|| Box::new(|file: &Path| Box::new(file_ledger(file)))),
        resolve_skill: resolve_skill
            .unwrap_or_else(|| Box::new(|_: &str, _: &str| Err("Skill is unavailable".to_owned()))),
        worktree_root,
        home: repos.home.clone(),
    }
}

/// One worktree first send (`createWorktreeFirstMessageCommitter`).
struct Send<'s, 'c> {
    coordinator: aiden_worktrees::FirstMessageWorktreeCoordinator<'c, ServiceFirstMessageWorktrees<'s, Host>>,
    chats: &'c mut Chats,
    resolve_skill: &'c mut ResolveSkill,
    input: &'c Input,
    skill: Option<Skill>,
}

impl WorktreeFirstMessageDependencies for Send<'_, '_> {
    type Chat = Chat;

    fn ensure_worktree(
        &mut self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure> {
        self.coordinator.ensure(request, seed, on_progress)
    }

    fn commit(&mut self, workspace_id: &str) -> Result<Chat, String> {
        let skill = self
            .skill
            .as_ref()
            .map(|skill| json!({ "version": 1, "name": skill.name.clone(), "source": skill.source.clone() }));
        Ok(self.chats.commit(&self.input.draft_id, workspace_id, &self.input.content, skill))
    }

    fn resolve_skill(&mut self, workspace_id: &str, invocation_id: &str) -> Result<(), String> {
        self.skill = Some((self.resolve_skill)(workspace_id, invocation_id)?);
        Ok(())
    }
}

impl Harness {
    fn host(&mut self) -> &mut Host {
        &mut self.worktrees.dependencies
    }

    fn file_ledger(&self) -> aiden_worktrees::FileFirstMessageWorktreeLedger {
        file_ledger(&self.ledger_file)
    }

    /// `h.coordinator.ensure(request, seed, owner)` (or `h.coordinatorFor(ledger)`).
    #[allow(clippy::result_large_err, reason = "the coordinator's own error type, returned as is")]
    fn ensure_with(
        &mut self,
        ledger: &mut dyn FirstMessageWorktreeLedger,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure> {
        let mut deps = ServiceFirstMessageWorktrees { service: &mut self.worktrees, owner: OWNER.to_owned() };
        let mut coordinator = create_first_message_worktree_coordinator(&mut deps, ledger).with_now(Arc::new(now_ms));
        coordinator.ensure(request, seed, &mut |_| {})
    }

    #[allow(clippy::result_large_err, reason = "the coordinator's own error type, returned as is")]
    fn ensure(
        &mut self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure> {
        let mut ledger = (self.make_ledger)(&self.ledger_file);
        self.ensure_with(ledger.as_mut(), request, seed)
    }

    /// `h.commitInWorktree(parseChatFirstMessage(input), owner, onProgress)`.
    fn commit_in_worktree(
        &mut self,
        input: &Input,
        on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
    ) -> WorktreeFirstMessageResult<Chat> {
        let request = parse_request(input).expect("a valid first message");
        let mut ledger = (self.make_ledger)(&self.ledger_file);
        let mut deps = ServiceFirstMessageWorktrees { service: &mut self.worktrees, owner: OWNER.to_owned() };
        let coordinator =
            create_first_message_worktree_coordinator(&mut deps, ledger.as_mut()).with_now(Arc::new(now_ms));
        let mut send =
            Send { coordinator, chats: &mut self.chats, resolve_skill: &mut self.resolve_skill, input, skill: None };
        let skill = input.skill_invocation.as_deref().map(|invocation| (input.workspace_id.as_str(), invocation));
        worktree_first_message_commit(&mut send, &request, skill, &input.content, on_progress)
    }

    fn managed_count(&mut self) -> usize {
        self.host().workspaces.values().filter(|workspace| workspace.get("managedWorktree").is_some()).count()
    }

    fn managed(&mut self, workspace_id: &str) -> ManagedWorktreeRecord {
        let workspace = self.host().workspaces.get(workspace_id).cloned().expect("workspace");
        ManagedWorktreeRecord::from_workspace(&workspace).expect("managed worktree")
    }

    /// `h.service.createWorktree(...)`: Git created and claimed a worktree outside the service.
    fn create_orphan(&mut self, repository: &Path, branch: &str, start: &str, token: &str) -> GitCreatedWorktree {
        std::fs::create_dir_all(&self.worktree_root).unwrap();
        let root = self.worktree_root.clone();
        let options = CreateWorktreeOptions {
            start_point: Some(start.to_owned()),
            ownership_token: Some(token.to_owned()),
            additional_allocation_bytes: None,
        };
        ManagedWorktreeGit::new(&self.worktrees.dependencies.git)
            .create_worktree(repository, &root, branch, None, Some(&options))
            .unwrap()
    }
}

fn base_request(base_ref: &str, from_origin: bool, seed: Option<&str>) -> WorktreeFromBaseRequest<'static> {
    let mut request = WorktreeFromBaseRequest::new(base_ref, from_origin);
    request.auto_name_seed = seed.map(str::to_owned);
    request
}

fn ok<C: std::fmt::Debug>(result: WorktreeFirstMessageResult<C>) -> (C, FirstMessageWorktreeInfo) {
    match result {
        WorktreeFirstMessageResult::Ok { chat, worktree } => (chat, worktree),
        WorktreeFirstMessageResult::Failed(error) => panic!("expected ok, got {error:?}"),
    }
}

fn failed<C: std::fmt::Debug>(result: WorktreeFirstMessageResult<C>) -> WorktreeCommitError {
    match result {
        WorktreeFirstMessageResult::Failed(error) => error,
        other @ WorktreeFirstMessageResult::Ok { .. } => panic!("expected a failure, got {other:?}"),
    }
}

fn pending_record(key: &str, branch: &str, token: &str, base_commit: &str) -> FirstMessageWorktreeRecord {
    FirstMessageWorktreeRecord {
        key: key.to_owned(),
        source_workspace_id: "workspace-source".to_owned(),
        state: "pending".to_owned(),
        base_ref: "main".to_owned(),
        from_origin: false,
        requested_branch_name: None,
        branch: branch.to_owned(),
        workspace_id: "workspace-never-saved".to_owned(),
        ownership_token: token.to_owned(),
        base_commit: base_commit.to_owned(),
        start_point: "main".to_owned(),
        base_source: FirstMessageWorktreeBaseSource::Local,
        updated_at: now_ms(),
    }
}

fn worktree_path_of(workspace: &Value) -> PathBuf {
    ManagedWorktreeRecord::from_workspace(workspace).unwrap().worktree_path
}

/// ts: a worktree from a local base starts at that base, not the checkout's HEAD, and runs no hooks
#[test]
fn a_worktree_from_a_local_base_starts_at_that_base_not_the_checkouts_head_and_runs_no_hooks() {
    let repos = repositories();
    let main_commit = repos.git(&repos.repository, &["rev-parse", "main"]);
    repos.git(&repos.repository, &["-c", "core.hooksPath=/dev/null", "switch", "-c", "feature"]);
    repos.commit(&repos.repository, "feature.txt", "feature\n", "Feature work");
    let mut h = harness(&repos, None, None);

    let result = h
        .worktrees
        .create_from_base(
            OWNER,
            "workspace-source",
            base_request("main", false, Some("Fix the Login redirect on Safari!")),
        )
        .unwrap();

    assert_eq!(result.branch, "aiden/fix-the-login-redirect-on-safari");
    assert_eq!(result.base_source, FirstMessageWorktreeBaseSource::Local);
    assert_eq!(result.start_point, "main");
    assert_eq!(result.base_commit, main_commit);
    let worktree_path = worktree_path_of(&result.workspace);
    assert_eq!(repos.git(&worktree_path, &["rev-parse", "HEAD"]), main_commit);
    assert_eq!(repos.branch_of(&worktree_path), "aiden/fix-the-login-redirect-on-safari");
    assert!(!worktree_path.join("feature.txt").exists());
    // The source checkout stays where it was.
    assert_eq!(repos.branch_of(&repos.repository), "feature");
    assert!(!repos.marker.exists());
    // The existing create path (explicit name, from HEAD) is unchanged.
    let plain = h.worktrees.create(OWNER, "workspace-source", "manual/from-head", None).unwrap();
    assert_eq!(
        repos.git(&worktree_path_of(&plain), &["rev-parse", "HEAD"]),
        repos.git(&repos.repository, &["rev-parse", "HEAD"])
    );
}

/// ts: from origin fetches only the base branch and starts at the remote commit, without hooks
#[test]
fn from_origin_fetches_only_the_base_branch_and_starts_at_the_remote_commit_without_hooks() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let local_main = repos.git(&repos.repository, &["rev-parse", "main"]);
    let remote_main = repos.commit(&repos.seed, "remote.txt", "remote\n", "Remote work");
    repos.git(&repos.seed, &["-c", "core.hooksPath=/dev/null", "push", "origin", "main"]);
    repos.git(&repos.seed, &["-c", "core.hooksPath=/dev/null", "push", "origin", "main:other"]);
    repos.git(&repos.seed, &["tag", "v1"]);
    repos.git(&repos.seed, &["-c", "core.hooksPath=/dev/null", "push", "origin", "v1"]);
    let mut progress: Vec<String> = Vec::new();
    let mut record = |event: aiden_worktrees::WorktreeFromBaseProgress| {
        progress.push(format!("{}:{}", event.phase, event.start_point.unwrap_or_default()));
    };
    let mut request = WorktreeFromBaseRequest::new("main", true);
    request.branch_name = Some("aiden/explicit".to_owned());
    request.on_progress = Some(&mut record);

    let result = h.worktrees.create_from_base(OWNER, "workspace-source", request).unwrap();

    assert_eq!(result.base_source, FirstMessageWorktreeBaseSource::Fetched);
    assert_eq!(result.start_point, "origin/main");
    assert_eq!(result.base_commit, remote_main);
    assert_eq!(result.branch, "aiden/explicit");
    assert_eq!(repos.git(&worktree_path_of(&result.workspace), &["rev-parse", "HEAD"]), remote_main);
    assert_eq!(progress, vec!["fetching:origin/main", "creating:origin/main"]);
    // Only main's tracking ref moved: no other branch, no tags, local main untouched.
    assert_eq!(repos.git(&repos.repository, &["rev-parse", "refs/remotes/origin/main"]), remote_main);
    assert_eq!(repos.git(&repos.repository, &["rev-parse", "main"]), local_main);
    assert_eq!(repos.git(&repos.repository, &["for-each-ref", "refs/remotes/origin/other", "refs/tags"]), "");
    assert!(!repos.marker.exists());
}

/// ts: from origin without an upstream falls back to the local base and says so
#[test]
fn from_origin_without_an_upstream_falls_back_to_the_local_base_and_says_so() {
    let repos = repositories();
    repos.git(&repos.repository, &["-c", "core.hooksPath=/dev/null", "branch", "local-only"]);
    let mut h = harness(&repos, None, None);
    let result =
        h.worktrees.create_from_base(OWNER, "workspace-source", base_request("local-only", true, Some(""))).unwrap();
    assert_eq!(result.base_source, FirstMessageWorktreeBaseSource::NoUpstream);
    assert_eq!(result.start_point, "local-only");
    assert_eq!(result.branch, "aiden/new-chat");
}

/// ts: auto names avoid existing branches and invalid bases are refused before anything is created
#[test]
fn auto_names_avoid_existing_branches_and_invalid_bases_are_refused_before_anything_is_created() {
    let repos = repositories();
    repos.git(&repos.repository, &["-c", "core.hooksPath=/dev/null", "branch", "aiden/fix-login"]);
    let mut h = harness(&repos, None, None);
    let first = h
        .worktrees
        .create_from_base(OWNER, "workspace-source", base_request("main", false, Some("Fix login")))
        .unwrap();
    let second = h
        .worktrees
        .create_from_base(OWNER, "workspace-source", base_request("origin/main", false, Some("fix   LOGIN")))
        .unwrap();
    assert_eq!(first.branch, "aiden/fix-login-2");
    assert_eq!(second.branch, "aiden/fix-login-3");
    assert_eq!(second.start_point, "origin/main");

    for base_ref in ["does-not-exist", "-main", "main..x", "refs/heads/main"] {
        let error = h
            .worktrees
            .create_from_base(OWNER, "workspace-source", base_request(base_ref, false, Some("x")))
            .unwrap_err();
        assert!(error.message.to_lowercase().contains("branch"), "{base_ref}: {}", error.message);
    }
    let mut explicit = WorktreeFromBaseRequest::new("main", false);
    explicit.branch_name = Some("aiden/fix-login".to_owned());
    let error = h.worktrees.create_from_base(OWNER, "workspace-source", explicit).unwrap_err();
    assert!(error.message.contains("already exists"), "{}", error.message);
    // An existing explicit name is refused before Git is asked to create anything.
    assert_eq!(h.host().create_calls, vec!["aiden/fix-login-2", "aiden/fix-login-3"]);
    assert_eq!(h.managed_count(), 2);
}

/// ts: first send in New worktree saves the chat in the new worktree workspace
#[test]
fn first_send_in_new_worktree_saves_the_chat_in_the_new_worktree_workspace() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let mut progress: Vec<FirstMessageWorktreeProgress> = Vec::new();
    let input = first_message("Fix the login redirect", json!({ "baseRef": "main", "fromOrigin": true }), None);

    let (chat, worktree) = ok(h.commit_in_worktree(&input, &mut |event| progress.push(event)));

    assert_eq!(h.managed(&worktree.workspace_id).branch, "aiden/fix-the-login-redirect");
    assert_eq!(chat.workspace_id, worktree.workspace_id);
    assert_eq!(h.chats.get(&input.draft_id).map(|chat| chat.workspace_id.clone()), Some(worktree.workspace_id.clone()));
    assert_eq!(worktree.base_source, FirstMessageWorktreeBaseSource::Fetched);
    assert!(!worktree.reused);
    assert_eq!(
        progress.iter().map(|event| event.phase.as_str()).collect::<Vec<_>>(),
        vec!["fetching", "creating", "ready"]
    );
    assert!(progress.iter().all(|event| event.draft_id == input.draft_id));
}

/// ts: a worktree failure saves no chat and a retry with a usable base succeeds
#[test]
fn a_worktree_failure_saves_no_chat_and_a_retry_with_a_usable_base_succeeds() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let draft_id = uuid();

    let failure = failed(h.commit_in_worktree(
        &first_message("Ship it", json!({ "baseRef": "gone", "fromOrigin": false }), Some(draft_id.clone())),
        &mut |_| {},
    ));
    let WorktreeCommitError::Failed { detail, .. } = failure else { panic!("expected worktree-failed") };
    assert!(detail.unwrap_or_default().contains("gone"));
    assert!(h.chats.get(&draft_id).is_none());
    assert!(h.chats.chats.is_empty());
    assert_eq!(h.managed_count(), 0);

    ok(h.commit_in_worktree(
        &first_message("Ship it", json!({ "baseRef": "main", "fromOrigin": false }), Some(draft_id.clone())),
        &mut |_| {},
    ));
    assert_eq!(h.chats.get(&draft_id).map(|chat| chat.messages.len()), Some(1));
}

/// ts: double sends and retries of one draft create exactly one worktree
#[test]
fn double_sends_and_retries_of_one_draft_create_exactly_one_worktree() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let input = first_message("Refactor the parser", json!({ "baseRef": "main", "fromOrigin": false }), None);

    let (first_chat, first) = ok(h.commit_in_worktree(&input, &mut |_| {}));
    let (_, second) = ok(h.commit_in_worktree(&input, &mut |_| {}));
    assert_eq!(first.workspace_id, second.workspace_id);
    let mut reused = vec![first.reused, second.reused];
    reused.sort_unstable();
    assert_eq!(reused, vec![false, true]);

    // A later retry (for example after a reload) returns the same worktree and chat.
    let (replay_chat, replay) = ok(h.commit_in_worktree(&input, &mut |_| {}));
    assert_eq!(replay.workspace_id, first.workspace_id);
    assert_eq!(replay_chat.messages[0].id, first_chat.messages[0].id);

    assert_eq!(h.host().create_calls, vec!["aiden/refactor-the-parser"]);
    assert_eq!(repos.registered_worktrees(), 2);
}

/// Loses every `ready` write, as if Aiden quit right after saving the workspace.
struct CrashOnReady(aiden_worktrees::FileFirstMessageWorktreeLedger);

impl FirstMessageWorktreeLedger for CrashOnReady {
    fn get(&mut self, key: &str) -> Option<FirstMessageWorktreeRecord> {
        self.0.get(key)
    }
    fn put(&mut self, record: FirstMessageWorktreeRecord) -> Result<(), String> {
        if record.state == "ready" {
            return Err("Injected crash".to_owned());
        }
        self.0.put(record)
    }
    fn delete(&mut self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
}

/// ts: after a restart, the attempt that saved its workspace but not its outcome is adopted
#[test]
fn after_a_restart_the_attempt_that_saved_its_workspace_but_not_its_outcome_is_adopted() {
    let repos = repositories();
    let mut h = harness(&repos, Some(Box::new(|file: &Path| Box::new(CrashOnReady(file_ledger(file))))), None);
    let input = first_message("Interrupted run", json!({ "baseRef": "main", "fromOrigin": false }), None);
    let (_, first) = ok(h.commit_in_worktree(&input, &mut |_| {}));
    let persisted: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&h.ledger_file).unwrap()).unwrap();
    let state = persisted["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["key"] == input.draft_id.as_str())
        .map(|record| record["state"].clone());
    assert_eq!(state, Some(serde_json::Value::from("pending")));

    // A fresh coordinator reads the ledger from disk, as after a restart.
    let mut restarted = h.file_ledger();
    let adopted = h.ensure_with(&mut restarted, &parse_request(&input).unwrap(), "Interrupted run").unwrap();
    assert_eq!(adopted.workspace_id, first.workspace_id);
    assert!(adopted.reused);
    assert_eq!(h.host().create_calls, vec!["aiden/interrupted-run"]);
}

/// ts: a retry never adopts a worktree this draft did not create
#[test]
fn a_retry_never_adopts_a_worktree_this_draft_did_not_create() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    // The user's own managed worktree on feature/x.
    let theirs = h.worktrees.create(OWNER, "workspace-source", "feature/x", None).unwrap();
    let draft_id = uuid();
    let send = |h: &mut Harness| {
        h.commit_in_worktree(
            &first_message(
                "Use feature x",
                json!({ "baseRef": "main", "fromOrigin": false, "branchName": "feature/x" }),
                Some(draft_id.clone()),
            ),
            &mut |_| {},
        )
    };

    let WorktreeCommitError::Failed { detail, .. } = failed(send(&mut h)) else { panic!("expected worktree-failed") };
    assert!(detail.unwrap_or_default().contains("already exists"));
    failed(send(&mut h));
    assert!(h.chats.get(&draft_id).is_none());
    assert_eq!(h.file_ledger().get(&draft_id), None, "nothing is recorded for an existing branch");

    // Even a record naming that branch (but not that workspace's identity) is not adopted.
    let main = repos.git(&repos.repository, &["rev-parse", "main"]);
    h.file_ledger().put(pending_record(&draft_id, "feature/x", &uuid(), &main)).unwrap();
    let (chat, auto) = ok(h.commit_in_worktree(
        &first_message("Use feature x", json!({ "baseRef": "main", "fromOrigin": false }), Some(draft_id.clone())),
        &mut |_| {},
    ));
    assert_ne!(Some(auto.workspace_id.as_str()), theirs.get("id").and_then(Value::as_str));
    assert_eq!(auto.branch, "aiden/use-feature-x");
    assert_eq!(chat.workspace_id, auto.workspace_id);
}

/// ts: an interrupted attempt's unsaved worktree is rolled back, then created again
#[test]
fn an_interrupted_attempts_unsaved_worktree_is_rolled_back_then_created_again() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let draft_id = uuid();
    let token = uuid();
    let main = repos.git(&repos.repository, &["rev-parse", "main"]);
    // Git created and claimed the worktree, then Aiden quit before saving it.
    let orphan = h.create_orphan(&repos.repository, "aiden/orphan", &main, &token);
    let mut record = pending_record(&draft_id, "aiden/orphan", &token, &main);
    record.requested_branch_name = Some("aiden/orphan".to_owned());
    h.file_ledger().put(record).unwrap();

    let (_, worktree) = ok(h.commit_in_worktree(
        &first_message(
            "Again",
            json!({ "baseRef": "main", "fromOrigin": false, "branchName": "aiden/orphan" }),
            Some(draft_id.clone()),
        ),
        &mut |_| {},
    ));

    assert_eq!(worktree.branch, "aiden/orphan");
    assert!(!orphan.path.exists());
    assert_eq!(repos.registered_worktrees(), 2, "the checkout plus exactly one managed worktree");
}

/// ts: a failed rollback keeps the interrupted attempt's record so the next send retries it
#[test]
fn a_failed_rollback_keeps_the_interrupted_attempts_record_so_the_next_send_retries_it() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let draft_id = uuid();
    let token = uuid();
    let main = repos.git(&repos.repository, &["rev-parse", "main"]);
    let orphan = h.create_orphan(&repos.repository, "aiden/orphan", &main, &token);
    let mut interrupted = pending_record(&draft_id, "aiden/orphan", &token, &main);
    interrupted.requested_branch_name = Some("aiden/orphan".to_owned());
    h.file_ledger().put(interrupted.clone()).unwrap();
    // Fault-inject an operational failure inside Git's own rollback so it goes through the
    // production preserved-vs-retryable classification.
    h.host().rollback_fails.store(true, Ordering::SeqCst);
    let request = FirstMessageWorktreeRequest {
        source_workspace_id: "workspace-source".to_owned(),
        idempotency_key: draft_id.clone(),
        base_ref: "main".to_owned(),
        from_origin: false,
        branch_name: Some("aiden/orphan".to_owned()),
    };

    let error = h.ensure(&request, "Again").unwrap_err();
    assert!(error.to_string().contains("roll back"), "{error}");
    assert_eq!(h.file_ledger().get(&draft_id), Some(interrupted), "the record still names the token to roll back");
    assert!(orphan.path.exists());

    h.host().rollback_fails.store(false, Ordering::SeqCst);
    let created = h.ensure(&request, "Again").unwrap();
    assert_eq!(created.branch, "aiden/orphan");
    assert!(!created.reused);
    assert!(!orphan.path.exists());
    assert_eq!(h.file_ledger().get(&draft_id).map(|record| record.state), Some("ready".to_owned()));
    assert_eq!(repos.registered_worktrees(), 2, "the checkout plus exactly one managed worktree");
}

/// ts: an interrupted worktree Git preserves does not block the draft: the send creates a fresh one
#[test]
fn an_interrupted_worktree_git_preserves_does_not_block_the_draft_the_send_creates_a_fresh_one() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let draft_id = uuid();
    let token = uuid();
    let main = repos.git(&repos.repository, &["rev-parse", "main"]);
    let orphan = h.create_orphan(&repos.repository, "aiden/orphan", &main, &token);
    // Work landed in the orphan after creation, so Git keeps it on every rollback.
    std::fs::write(orphan.path.join("notes.txt"), "keep me\n").unwrap();
    h.file_ledger().put(pending_record(&draft_id, "aiden/orphan", &token, &main)).unwrap();

    let (_, worktree) = ok(h.commit_in_worktree(
        &first_message("Again", json!({ "baseRef": "main", "fromOrigin": false }), Some(draft_id.clone())),
        &mut |_| {},
    ));

    assert_ne!(worktree.branch, "aiden/orphan");
    assert_eq!(
        std::fs::read_to_string(orphan.path.join("notes.txt")).unwrap(),
        "keep me\n",
        "the preserved work is untouched"
    );
    let record = h.file_ledger().get(&draft_id).unwrap();
    assert_eq!(record.state, "ready");
    assert_eq!(record.branch, worktree.branch);
}

/// ts: a removed worktree does not block the draft: the retry creates a fresh one
#[test]
fn a_removed_worktree_does_not_block_the_draft_the_retry_creates_a_fresh_one() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let input = first_message("Short lived", json!({ "baseRef": "main", "fromOrigin": false }), None);
    let (_, first) = ok(h.commit_in_worktree(&input, &mut |_| {}));
    // The user deleted the worktree before the draft sent again.
    let managed = h.managed(&first.workspace_id);
    repos.git(&repos.repository, &["worktree", "remove", "--force", managed.worktree_path.to_str().unwrap()]);
    repos.git(&repos.repository, &["branch", "-D", &managed.branch]);
    h.host().workspaces.remove(&first.workspace_id);

    let fresh = h.ensure(&parse_request(&input).unwrap(), "Short lived").unwrap();
    assert!(!fresh.reused);
    assert_ne!(fresh.workspace_id, first.workspace_id);
    assert_eq!(h.managed(&fresh.workspace_id).branch, "aiden/short-lived");
}

/// ts: a retry with different settings reports the existing worktree instead of reusing it silently
#[test]
fn a_retry_with_different_settings_reports_the_existing_worktree_instead_of_reusing_it_silently() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let draft_id = uuid();
    let first = h
        .ensure(
            &FirstMessageWorktreeRequest {
                source_workspace_id: "workspace-source".to_owned(),
                base_ref: "main".to_owned(),
                from_origin: false,
                branch_name: None,
                idempotency_key: draft_id.clone(),
            },
            "Tune it",
        )
        .unwrap();
    for changed in
        [json!({ "baseRef": "origin/main" }), json!({ "fromOrigin": true }), json!({ "branchName": "aiden/custom" })]
    {
        let mut worktree = json!({ "baseRef": "main", "fromOrigin": false });
        for (key, value) in changed.as_object().unwrap().iter() {
            worktree.as_object_mut().unwrap().insert(key.clone(), value.clone());
        }
        let result =
            failed(h.commit_in_worktree(&first_message("Tune it", worktree, Some(draft_id.clone())), &mut |_| {}));
        assert_eq!(
            result,
            WorktreeCommitError::SettingsChanged {
                reason: "This draft already created worktree aiden/tune-it from main. Send again with those settings, or start a new chat to use different ones.".to_owned(),
                worktree: ExistingWorktree {
                    workspace_id: first.workspace_id.clone(),
                    branch: "aiden/tune-it".to_owned(),
                    base_ref: "main".to_owned(),
                    from_origin: false,
                    branch_name: None,
                },
            },
            "{changed:?}"
        );
    }
    assert!(h.chats.get(&draft_id).is_none());
    assert_eq!(h.host().create_calls, vec!["aiden/tune-it"]);
}

/// ts: a draft that failed in one workspace can send from another; a created worktree pins it
#[test]
fn a_draft_that_failed_in_one_workspace_can_send_from_another_a_created_worktree_pins_it() {
    let repos = repositories();
    let mut h = harness(&repos, None, None);
    let main = repos.git(&repos.repository, &["rev-parse", "main"]);
    for state in ["pending", "failed"] {
        let draft_id = uuid();
        // An attempt in the first workspace that never saved a worktree.
        let mut record = pending_record(&draft_id, &format!("aiden/moved-{state}"), &uuid(), &main);
        record.state = state.to_owned();
        h.file_ledger().put(record).unwrap();
        let mut request = FirstMessageWorktreeRequest {
            source_workspace_id: "workspace-other".to_owned(),
            base_ref: "main".to_owned(),
            from_origin: false,
            branch_name: None,
            idempotency_key: draft_id.clone(),
        };
        let moved = h.ensure(&request, &format!("Moved {state}")).unwrap();
        assert_eq!(moved.branch, format!("aiden/moved-{state}"), "{state}");

        request.source_workspace_id = "workspace-source".to_owned();
        let error = h.ensure(&request, "Moved").unwrap_err();
        assert!(error.to_string().contains("another workspace"), "{state}: {error}");
    }
}

/// ts: a slash skill chosen in the draft's workspace runs in the new worktree chat
#[test]
fn a_slash_skill_chosen_in_the_drafts_workspace_runs_in_the_new_worktree_chat() {
    let repos = repositories();
    let invocation_id = format!("sk1_{}", "a".repeat(43));
    let resolved = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&resolved);
    let expected = invocation_id.clone();
    // Like the registry: an invocation id is valid only in the workspace that minted it.
    let resolve: ResolveSkill = Box::new(move |workspace_id: &str, invocation: &str| {
        seen.lock().unwrap().push(workspace_id.to_owned());
        if workspace_id != "workspace-source" || invocation != expected {
            return Err("Skill selection expired or changed.".to_owned());
        }
        Ok(Skill { name: "Review".to_owned(), source: "configured".to_owned() })
    });
    let mut h = harness(&repos, None, Some(resolve));
    let mut input = first_message("Review the diff", json!({ "baseRef": "main", "fromOrigin": false }), None);
    input.skill_invocation = Some(invocation_id);

    let (chat, worktree) = ok(h.commit_in_worktree(&input, &mut |_| {}));

    assert_eq!(chat.messages[0].skill, Some(json!({ "version": 1, "name": "Review", "source": "configured" })));
    assert!(resolved.lock().unwrap().iter().all(|workspace_id| workspace_id == "workspace-source"));
    // Generation runs in the worktree chat (TS checks the turn handoff's prepared workspace).
    assert_eq!(chat.workspace_id, worktree.workspace_id);

    // A stale selection fails before any worktree is created.
    let mut stale = first_message("Review again", json!({ "baseRef": "main", "fromOrigin": false }), None);
    stale.skill_invocation = Some(format!("sk1_{}", "b".repeat(43)));
    let WorktreeCommitError::Failed { detail, .. } = failed(h.commit_in_worktree(&stale, &mut |_| {})) else {
        panic!("expected worktree-failed")
    };
    assert!(detail.unwrap_or_default().contains("expired"));
    assert_eq!(h.host().create_calls, vec!["aiden/review-the-diff"]);
    let _ = &h.home;
}
