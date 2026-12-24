//! port-of: main/services/aiden-remote-new-worktree.test.ts

use std::cell::RefCell;
use std::collections::HashMap;

use aiden_git::{GitBranches, GitInfo};
use aiden_worktrees::{
    FirstMessageWorktreeBaseSource, FirstMessageWorktreeError, FirstMessageWorktreeInfo, FirstMessageWorktreeRecord,
    FirstMessageWorktreeRequest, FirstMessageWorktreeSettingsChangedError, RemoteNewWorktree,
    RemoteNewWorktreeDependencies, RemoteNewWorktreeEnsureError, RemoteNewWorktreeError, RemoteNewWorktreeOptions,
    RemoteNewWorktrees, RemoteWorktreeManaged, RemoteWorktreeWorkspace, WorktreeCapacityCause,
    create_remote_new_worktrees, phone_chat_worktree_key,
};
use pretty_assertions::assert_eq;

fn site() -> RemoteWorktreeWorkspace {
    RemoteWorktreeWorkspace {
        id: "site".to_owned(),
        folder_path: Some("/Users/sam/projects/site".to_owned()),
        permission: "ask".to_owned(),
        ..RemoteWorktreeWorkspace::default()
    }
}

fn repository() -> GitBranches {
    GitBranches {
        info: GitInfo {
            is_repo: true,
            branch: Some("feature/login".to_owned()),
            default_branch: Some("main".to_owned()),
            has_remote: true,
            uncommitted: 0,
            ..GitInfo::default()
        },
        current: Some("feature/login".to_owned()),
        branches: vec!["feature/login".to_owned(), "main".to_owned()],
        remote_branches: vec!["origin/main".to_owned()],
    }
}

type Ensure = Box<dyn Fn(&FirstMessageWorktreeRequest, &str) -> Result<(String, String), RemoteNewWorktreeEnsureError>>;

#[derive(Default)]
struct Options {
    /// `Some(None)`: the workspace is gone.
    workspace: Option<Option<RemoteWorktreeWorkspace>>,
    branches: Option<Result<GitBranches, String>>,
    ensure: Option<Ensure>,
    records: HashMap<String, (&'static str, &'static str)>,
    workspaces: Option<Vec<RemoteWorktreeWorkspace>>,
}

struct Deps {
    options: Options,
    requests: RefCell<Vec<(FirstMessageWorktreeRequest, String)>>,
    owners: RefCell<Vec<String>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Owner;

impl RemoteNewWorktreeDependencies for Deps {
    type Owner = Owner;

    fn get_workspace(&self, _workspace_id: &str) -> Option<RemoteWorktreeWorkspace> {
        match &self.options.workspace {
            Some(workspace) => workspace.clone(),
            None => Some(site()),
        }
    }

    fn branches(&self, _folder_path: &str) -> Result<GitBranches, String> {
        self.options.branches.clone().unwrap_or_else(|| Ok(repository()))
    }

    fn ensure(
        &self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        owner: &Owner,
    ) -> Result<FirstMessageWorktreeInfo, RemoteNewWorktreeEnsureError> {
        assert_eq!(owner, &Owner);
        self.requests.borrow_mut().push((request.clone(), seed.to_owned()));
        let (workspace_id, branch) = match &self.options.ensure {
            Some(ensure) => ensure(request, seed)?,
            None => ("site-worktree".to_owned(), "aiden/fix-the-login-bug".to_owned()),
        };
        Ok(FirstMessageWorktreeInfo {
            workspace_id,
            branch,
            base_ref: request.base_ref.clone(),
            start_point: request.base_ref.clone(),
            base_commit: "abc123".to_owned(),
            base_source: FirstMessageWorktreeBaseSource::Local,
            reused: false,
        })
    }

    fn owner(&self, device_id: &str) -> Owner {
        self.owners.borrow_mut().push(device_id.to_owned());
        Owner
    }

    fn record(&self, key: &str) -> Option<FirstMessageWorktreeRecord> {
        let (state, workspace_id) = self.options.records.get(key)?;
        Some(FirstMessageWorktreeRecord {
            key: key.to_owned(),
            source_workspace_id: "site".to_owned(),
            state: (*state).to_owned(),
            workspace_id: (*workspace_id).to_owned(),
            base_ref: "main".to_owned(),
            from_origin: true,
            requested_branch_name: None,
            branch: "aiden/fix".to_owned(),
            ownership_token: "token".to_owned(),
            base_commit: "abc123".to_owned(),
            start_point: "main".to_owned(),
            base_source: FirstMessageWorktreeBaseSource::Local,
            updated_at: 0,
        })
    }

    fn list_workspaces(&self) -> Option<Vec<RemoteWorktreeWorkspace>> {
        Some(self.options.workspaces.clone().unwrap_or_else(|| vec![site()]))
    }
}

fn harness(options: Options) -> RemoteNewWorktrees<Deps> {
    create_remote_new_worktrees(Deps { options, requests: RefCell::default(), owners: RefCell::default() })
}

fn requests(service: &RemoteNewWorktrees<Deps>) -> Vec<(FirstMessageWorktreeRequest, String)> {
    service.dependencies().requests.borrow().clone()
}

fn create(
    service: &RemoteNewWorktrees<Deps>,
    device: &str,
    workspace: &str,
    text: &str,
    chat: &str,
    options: RemoteNewWorktreeOptions,
) -> Result<RemoteNewWorktree, RemoteNewWorktreeError> {
    service.create(device, workspace, text, chat, &options)
}

/// `refusedWith(code, pattern)`: the code, the sentence, and never a path.
fn assert_refused(result: Result<RemoteNewWorktree, RemoteNewWorktreeError>, code: &str, pattern: &str, name: &str) {
    let error = result.expect_err(name);
    assert_eq!(error.code.as_str(), code, "{name}");
    assert_eq!(error.status, 409, "{name}");
    assert!(error.message.contains(pattern), "{name}: {}", error.message);
    assert!(!error.message.contains("/Users/"), "{name}");
}

fn request(base_ref: &str, from_origin: bool, branch_name: Option<&str>, key: &str) -> FirstMessageWorktreeRequest {
    FirstMessageWorktreeRequest {
        source_workspace_id: "site".to_owned(),
        base_ref: base_ref.to_owned(),
        from_origin,
        branch_name: branch_name.map(str::to_owned),
        idempotency_key: key.to_owned(),
    }
}

fn managed(branch: &str, token: Option<&str>) -> RemoteWorktreeManaged {
    RemoteWorktreeManaged {
        repository_path: "/r".to_owned(),
        branch: branch.to_owned(),
        ownership_token: token.map(str::to_owned),
        ..RemoteWorktreeManaged::default()
    }
}

/// ts: a phone's worktree starts where a desktop draft's would, named from the message, one per chat
#[test]
fn a_phones_worktree_starts_where_a_desktop_drafts_would() {
    let service = harness(Options::default());
    assert_eq!(
        create(&service, "phone-1", "site", "Fix the login bug", "chat-1", RemoteNewWorktreeOptions::default()),
        Ok(RemoteNewWorktree {
            workspace_id: "site-worktree".to_owned(),
            branch: "aiden/fix-the-login-bug".to_owned()
        })
    );
    // The default branch from its remote, not the branch the checkout is on.
    assert_eq!(
        requests(&service),
        vec![(request("main", true, None, &phone_chat_worktree_key("chat-1")), "Fix the login bug".to_owned())]
    );
    assert_eq!(*service.dependencies().owners.borrow(), vec!["phone-1".to_owned()]);
    assert_ne!(phone_chat_worktree_key("chat-1"), phone_chat_worktree_key("chat-2"));

    let mut branches = repository();
    branches.remote_branches = Vec::new();
    branches.info.has_remote = false;
    branches.info.default_branch = None;
    let local = harness(Options { branches: Some(Ok(branches)), ..Options::default() });
    create(&local, "phone-1", "site", "Fix", "chat-1", RemoteNewWorktreeOptions::default()).unwrap();
    let made = &requests(&local)[0].0;
    assert_eq!(
        (made.base_ref.as_str(), made.from_origin),
        ("feature/login", false),
        "without a remote: the current branch, nothing fetched"
    );
}

/// ts: a workspace that can't have a worktree is refused before anything is made
#[test]
fn a_workspace_that_cant_have_a_worktree_is_refused() {
    let with_workspace =
        |workspace: RemoteWorktreeWorkspace| Options { workspace: Some(Some(workspace)), ..Options::default() };
    let with_branches =
        |branches: Result<GitBranches, String>| Options { branches: Some(branches), ..Options::default() };
    let mut not_repo = repository();
    not_repo.info.is_repo = false;
    let mut unborn = repository();
    unborn.info.unborn = true;
    let cases: Vec<(&str, Options, &str, &str)> = vec![
        (
            "no folder",
            with_workspace(RemoteWorktreeWorkspace { folder_path: None, ..site() }),
            "workspace_unavailable",
            "no folder",
        ),
        (
            "scratch",
            with_workspace(RemoteWorktreeWorkspace { scratch: true, ..site() }),
            "workspace_unavailable",
            "no folder",
        ),
        (
            "no access",
            with_workspace(RemoteWorktreeWorkspace { permission: "none".to_owned(), ..site() }),
            "workspace_unavailable",
            "no folder access",
        ),
        ("gone", Options { workspace: Some(None), ..Options::default() }, "workspace_unavailable", "no folder"),
        (
            "already a worktree",
            with_workspace(RemoteWorktreeWorkspace { managed_worktree: Some(managed("aiden/x", None)), ..site() }),
            "git_capability_denied",
            "already in a worktree",
        ),
        ("not a repository", with_branches(Ok(not_repo)), "git_capability_denied", "isn't a Git repository"),
        ("no commits", with_branches(Ok(unborn)), "git_capability_denied", "no commits yet"),
        (
            "unreadable",
            with_branches(Err("fatal: /Users/sam/projects/site: not a git repository".to_owned())),
            "git_capability_denied",
            "branches",
        ),
    ];
    for (name, options, code, pattern) in cases {
        let service = harness(options);
        assert_refused(
            create(&service, "phone-1", "site", "Fix", "chat-1", RemoteNewWorktreeOptions::default()),
            code,
            pattern,
            name,
        );
        assert_eq!(requests(&service).len(), 0, "{name}");
    }
}

/// ts: a chat's finished setup is only the worktree New worktree made for that chat
#[test]
fn a_chats_finished_setup_is_only_the_worktree_new_worktree_made_for_that_chat() {
    let managed_worktree = managed("aiden/fix", Some("token"));
    let in_worktree = |records: HashMap<String, (&'static str, &'static str)>| Options {
        workspace: Some(Some(RemoteWorktreeWorkspace {
            id: "site-worktree".to_owned(),
            managed_worktree: Some(managed_worktree.clone()),
            ..site()
        })),
        records,
        ..Options::default()
    };
    let made = || HashMap::from([(phone_chat_worktree_key("chat-1"), ("ready", "site-worktree"))]);
    assert_eq!(
        harness(in_worktree(made())).worktree_branch("chat-1", "site-worktree", None),
        Some("aiden/fix".to_owned())
    );
    assert_eq!(
        harness(in_worktree(made())).worktree_branch("chat-2", "site-worktree", None),
        None,
        "another chat's worktree"
    );
    assert_eq!(
        harness(in_worktree(HashMap::new())).worktree_branch("chat-1", "site-worktree", None),
        None,
        "a worktree this chat never made"
    );
    assert_eq!(
        harness(in_worktree(HashMap::from([(phone_chat_worktree_key("chat-1"), ("pending", "site-worktree"))])))
            .worktree_branch("chat-1", "site-worktree", None),
        Some("aiden/fix".to_owned()),
        "saved, though its last ledger write failed"
    );
    assert_eq!(
        harness(Options {
            workspace: Some(Some(RemoteWorktreeWorkspace {
                id: "site-worktree".to_owned(),
                managed_worktree: Some(RemoteWorktreeManaged {
                    ownership_token: Some("another".to_owned()),
                    ..managed_worktree.clone()
                }),
                ..site()
            })),
            records: HashMap::from([(phone_chat_worktree_key("chat-1"), ("pending", "site-worktree"))]),
            ..Options::default()
        })
        .worktree_branch("chat-1", "site-worktree", None),
        None,
        "a worktree at that id that this attempt did not save"
    );
    assert_eq!(
        harness(in_worktree(HashMap::from([(phone_chat_worktree_key("chat-1"), ("failed", "site-worktree"))])))
            .worktree_branch("chat-1", "site-worktree", None),
        None,
        "a failed attempt"
    );
    assert_eq!(
        harness(Options { records: made(), ..Options::default() }).worktree_branch("chat-1", "site", None),
        None,
        "the chat is no longer in the worktree made for it"
    );
}

fn failed(message: &str, phase: &str, cause: Option<WorktreeCapacityCause>) -> RemoteNewWorktreeEnsureError {
    RemoteNewWorktreeEnsureError::Failed(
        FirstMessageWorktreeError { message: message.to_owned(), phase: phase.to_owned() },
        cause,
    )
}

/// ts: Git failures reach the phone as fixed sentences, never Git's own words
#[test]
fn git_failures_reach_the_phone_as_fixed_sentences() {
    let fail = |make: fn() -> RemoteNewWorktreeEnsureError| {
        let service = harness(Options { ensure: Some(Box::new(move |_, _| Err(make()))), ..Options::default() });
        create(&service, "phone-1", "site", "Fix", "chat-1", RemoteNewWorktreeOptions::default())
    };
    assert_refused(
        fail(|| failed("fatal: unable to access 'https://sam:token@github.com/x': /Users/sam", "fetching", None)),
        "git_capability_denied",
        "couldn't fetch main from its remote",
        "fetching",
    );
    assert_refused(
        fail(|| failed("disk", "creating", Some(WorktreeCapacityCause::InsufficientDiskSpace))),
        "git_capability_denied",
        "free disk space",
        "disk",
    );
    assert_refused(
        fail(|| failed("fatal: '/Users/sam/.aiden/worktrees/site-1' already exists", "creating", None)),
        "git_capability_denied",
        "couldn't make the worktree",
        "creating",
    );
}

/// ts: when the default branch moved since an earlier attempt, the chat's existing worktree is used
#[test]
fn when_the_default_branch_moved_the_chats_existing_worktree_is_used() {
    let service = harness(Options {
        ensure: Some(Box::new(|request, _| {
            if request.base_ref == "main" {
                return Err(RemoteNewWorktreeEnsureError::SettingsChanged(Box::new(
                    FirstMessageWorktreeSettingsChangedError {
                        workspace_id: "site-worktree".to_owned(),
                        branch: "aiden/fix".to_owned(),
                        base_ref: "develop".to_owned(),
                        start_point: "origin/develop".to_owned(),
                        from_origin: true,
                        requested_branch_name: None,
                    },
                )));
            }
            Ok(("site-worktree".to_owned(), "aiden/fix".to_owned()))
        })),
        ..Options::default()
    });
    assert_eq!(
        create(&service, "phone-1", "site", "Fix", "chat-1", RemoteNewWorktreeOptions::default()),
        Ok(RemoteNewWorktree { workspace_id: "site-worktree".to_owned(), branch: "aiden/fix".to_owned() })
    );
    assert_eq!(
        requests(&service)
            .iter()
            .map(|(request, _)| (request.base_ref.clone(), request.idempotency_key.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("main".to_owned(), "phone-chat:chat-1".to_owned()),
            ("develop".to_owned(), "phone-chat:chat-1".to_owned())
        ]
    );
}

fn site_folder() -> String {
    site().folder_path.unwrap()
}

fn site_worktree() -> RemoteWorktreeWorkspace {
    let checkout = "/Users/sam/.aiden/worktrees/site-1".to_owned();
    RemoteWorktreeWorkspace {
        id: "site-wt".to_owned(),
        folder_path: Some(checkout.clone()),
        managed_worktree: Some(RemoteWorktreeManaged {
            repository_path: site_folder(),
            branch: "aiden/release-prep".to_owned(),
            worktree_path: checkout,
            ..RemoteWorktreeManaged::default()
        }),
        ..site()
    }
}

/// ts: a started chat's worktree uses the key, base and branch name its lead asked for
#[test]
fn a_started_chats_worktree_uses_the_key_base_and_branch_name_its_lead_asked_for() {
    let service = harness(Options::default());
    create(
        &service,
        "chat:lead-1",
        "site",
        "Update the docs",
        "chat-9",
        RemoteNewWorktreeOptions {
            key: Some("agent-chat:lead-1:call-1:0:worktree".to_owned()),
            base_ref: Some("feature/login".to_owned()),
            branch_name: Some("docs/update".to_owned()),
            stack_on_worktree: false,
        },
    )
    .unwrap();
    assert_eq!(
        requests(&service)[0].0,
        request("feature/login", true, Some("docs/update"), "agent-chat:lead-1:call-1:0:worktree")
    );
    // A remote-tracking base is honoured too.
    let remote = harness(Options::default());
    create(
        &remote,
        "chat:lead-1",
        "site",
        "x",
        "chat-9",
        RemoteNewWorktreeOptions { base_ref: Some("origin/main".to_owned()), ..RemoteNewWorktreeOptions::default() },
    )
    .unwrap();
    assert_eq!(requests(&remote)[0].0.base_ref, "origin/main");
}

/// ts: a lead in a worktree stacks its started chat's worktree on its own branch, from the workspace it came from
#[test]
fn a_lead_in_a_worktree_stacks_its_started_chats_worktree_on_its_own_branch() {
    let mut branches = repository();
    // The worktree's branch lives in the same repository.
    branches.branches.push("aiden/release-prep".to_owned());
    let service = harness(Options {
        workspace: Some(Some(site_worktree())),
        workspaces: Some(vec![site(), site_worktree()]),
        branches: Some(Ok(branches)),
        ..Options::default()
    });
    create(
        &service,
        "chat:lead-1",
        "site-wt",
        "Split the tests",
        "chat-9",
        RemoteNewWorktreeOptions {
            key: Some("k".to_owned()),
            stack_on_worktree: true,
            ..RemoteNewWorktreeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(requests(&service)[0].0, request("aiden/release-prep", false, None, "k"));
    // Without the stacking option (a phone's New worktree) it is still refused.
    assert_refused(
        create(&service, "phone-1", "site-wt", "x", "chat-1", RemoteNewWorktreeOptions::default()),
        "git_capability_denied",
        "already in a worktree",
        "unstacked",
    );
}

/// Stacks from `worktree` with the repository root and a subfolder both saved as workspaces.
fn stacked_source(worktree: RemoteWorktreeWorkspace) -> FirstMessageWorktreeRequest {
    let web = RemoteWorktreeWorkspace {
        id: "site-subdir".to_owned(),
        folder_path: Some(format!("{}/packages/web", site_folder())),
        ..site()
    };
    let mut branches = repository();
    branches.branches.push("aiden/release-prep".to_owned());
    let id = worktree.id.clone();
    let service = harness(Options {
        workspace: Some(Some(worktree.clone())),
        workspaces: Some(vec![site(), web, worktree]),
        branches: Some(Ok(branches)),
        ..Options::default()
    });
    let options = RemoteNewWorktreeOptions {
        key: Some("k".to_owned()),
        stack_on_worktree: true,
        ..RemoteNewWorktreeOptions::default()
    };
    create(&service, "chat:lead-1", &id, "Follow-up", "chat-10", options).unwrap();
    requests(&service)[0].0.clone()
}

/// rust-only: stacking a worktree prefers managedWorktree.sourceWorkspaceId over repositoryPath matching
#[test]
fn stacking_prefers_the_saved_source_workspace() {
    let mut linked = site_worktree();
    if let Some(managed) = &mut linked.managed_worktree {
        managed.source_workspace_id = Some("site-subdir".to_owned());
    }
    let expected = request("aiden/release-prep", false, None, "k");
    let expected = FirstMessageWorktreeRequest { source_workspace_id: "site-subdir".to_owned(), ..expected };
    assert_eq!(stacked_source(linked), expected);
}

/// rust-only: stacking a legacy subdirectory-rooted worktree resolves its root workspace by canonical subfolder
#[test]
fn stacking_a_legacy_subfolder_worktree_finds_its_own_workspace() {
    let mut legacy = site_worktree();
    legacy.folder_path = legacy.folder_path.map(|checkout| format!("{checkout}/packages/web"));
    if let Some(managed) = &mut legacy.managed_worktree {
        managed.repository_path = format!("{}/", site_folder());
    }
    assert_eq!(stacked_source(legacy).source_workspace_id, "site-subdir");
}

/// ts: a started chat's worktree request that can't be met is refused with a fixed sentence before anything is made
#[test]
fn a_started_chats_worktree_request_that_cant_be_met_is_refused() {
    let base = |name: &str| RemoteNewWorktreeOptions {
        base_ref: Some(name.to_owned()),
        ..RemoteNewWorktreeOptions::default()
    };
    let cases: Vec<(&str, Options, RemoteNewWorktreeOptions, &str, &str)> = vec![
        (
            "unknown base",
            Options::default(),
            base("release/9"),
            "git_capability_denied",
            "couldn't find the branch release/9",
        ),
        (
            "invalid base",
            Options::default(),
            base("bad..name"),
            "git_capability_denied",
            "base branch name isn't valid",
        ),
        (
            "invalid branch name",
            Options::default(),
            RemoteNewWorktreeOptions {
                branch_name: Some("has space".to_owned()),
                ..RemoteNewWorktreeOptions::default()
            },
            "git_capability_denied",
            "branch name isn't valid",
        ),
        (
            "worktree with no source",
            Options {
                workspace: Some(Some(site_worktree())),
                workspaces: Some(vec![site_worktree()]),
                ..Options::default()
            },
            RemoteNewWorktreeOptions { stack_on_worktree: true, ..RemoteNewWorktreeOptions::default() },
            "workspace_unavailable",
            "couldn't find the workspace this worktree came from",
        ),
    ];
    for (name, options, request, code, pattern) in cases {
        let service = harness(options);
        assert_refused(create(&service, "chat:lead-1", "site", "Fix", "chat-1", request), code, pattern, name);
        assert_eq!(requests(&service).len(), 0, "{name}");
    }
}
