//! port-of: renderer/lib/chat-draft-git-mode.test.ts

use aiden_shell_core::drafts::git_memory::{
    CHAT_DRAFT_GIT_MEMORY_KEY, CHAT_DRAFT_GIT_MEMORY_LIMIT, ChatDraftGitMemory, ChatDraftGitMode,
    DraftWorktreeRepositoryState, WorktreeDefaults, read_chat_draft_git_memory, remember_chat_draft_git_memory,
    resolve_draft_worktree_defaults,
};
use aiden_shell_core::drafts::{
    ChatDraftWorktree, ChatDrafts, CreateDraftOptions, DraftError, FirstMessageWorktreeRequest,
};
use aiden_shell_core::storage::{KeyValueStorage, MemoryStorage, StorageError};

use crate::drafts_support::{Fixture, fixture};

fn memory(git_mode: ChatDraftGitMode, base_ref: Option<&str>, from_origin: Option<bool>) -> ChatDraftGitMemory {
    ChatDraftGitMemory { git_mode, base_ref: base_ref.map(Into::into), from_origin }
}

fn checkout() -> ChatDraftGitMemory {
    ChatDraftGitMemory::default()
}

fn worktree() -> ChatDraftGitMemory {
    memory(ChatDraftGitMode::Worktree, None, None)
}

struct Throwing;

impl KeyValueStorage for Throwing {
    fn get_item(&self, _: &str) -> Result<Option<String>, StorageError> {
        Err(StorageError("denied".into()))
    }
    fn set_item(&self, _: &str, _: &str) -> Result<(), StorageError> {
        Err(StorageError("denied".into()))
    }
    fn remove_item(&self, _: &str) -> Result<(), StorageError> {
        Err(StorageError("denied".into()))
    }
}

/// ts: workspace git memory defaults to This checkout and survives bad or missing storage
#[test]
fn memory_defaults_and_survives_bad_storage() {
    let storage = MemoryStorage::new();
    let s: Option<&dyn KeyValueStorage> = Some(&storage);
    assert_eq!(read_chat_draft_git_memory("ws-a", s), checkout());
    remember_chat_draft_git_memory("ws-a", &memory(ChatDraftGitMode::Worktree, Some("main"), Some(true)), s);
    remember_chat_draft_git_memory("ws-b", &checkout(), s);
    assert_eq!(read_chat_draft_git_memory("ws-a", s), memory(ChatDraftGitMode::Worktree, Some("main"), Some(true)));
    assert_eq!(read_chat_draft_git_memory("ws-b", s), checkout());

    storage.set_item(CHAT_DRAFT_GIT_MEMORY_KEY, "{not json").unwrap();
    assert_eq!(read_chat_draft_git_memory("ws-a", s), checkout());
    storage
        .set_item(
            CHAT_DRAFT_GIT_MEMORY_KEY,
            r#"[["ws-a",{"gitMode":"elsewhere"}],["ws-b",{"gitMode":"worktree","baseRef":7}]]"#,
        )
        .unwrap();
    assert_eq!(read_chat_draft_git_memory("ws-a", s), checkout());
    assert_eq!(read_chat_draft_git_memory("ws-b", s), worktree());

    let throwing: Option<&dyn KeyValueStorage> = Some(&Throwing);
    assert_eq!(read_chat_draft_git_memory("ws-a", throwing), checkout());
    remember_chat_draft_git_memory("ws-a", &worktree(), throwing);
    assert_eq!(read_chat_draft_git_memory("ws-a", None), checkout());
}

/// ts: workspace git memory keeps only the most recently used workspaces
#[test]
fn memory_keeps_most_recent() {
    let storage = MemoryStorage::new();
    let s: Option<&dyn KeyValueStorage> = Some(&storage);
    for index in 0..=CHAT_DRAFT_GIT_MEMORY_LIMIT {
        remember_chat_draft_git_memory(&format!("ws-{index}"), &worktree(), s);
    }
    assert_eq!(read_chat_draft_git_memory("ws-0", s), checkout(), "the oldest is forgotten");
    assert_eq!(read_chat_draft_git_memory("ws-1", s).git_mode, ChatDraftGitMode::Worktree);
    assert_eq!(
        read_chat_draft_git_memory(&format!("ws-{CHAT_DRAFT_GIT_MEMORY_LIMIT}"), s).git_mode,
        ChatDraftGitMode::Worktree
    );
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

fn defaults(base_ref: &str, from_origin: bool) -> Option<WorktreeDefaults> {
    Some(WorktreeDefaults { base_ref: base_ref.into(), from_origin })
}

/// ts: new-worktree defaults prefer a remembered base that still exists, then the default branch
#[test]
fn worktree_defaults() {
    let repository = DraftWorktreeRepositoryState {
        branches: strings(&["feature", "main"]),
        remote_branches: Some(strings(&["origin/main"])),
        current: Some("feature".into()),
        default_branch: Some("main".into()),
        has_remote: Some(true),
        unborn: false,
    };
    let cases: Vec<(&str, ChatDraftGitMemory, DraftWorktreeRepositoryState, Option<WorktreeDefaults>)> = vec![
        ("nothing remembered", checkout(), repository.clone(), defaults("main", true)),
        (
            "remembered base",
            memory(ChatDraftGitMode::Worktree, Some("feature"), Some(false)),
            repository.clone(),
            defaults("feature", false),
        ),
        (
            "remembered remote base",
            memory(ChatDraftGitMode::Worktree, Some("origin/main"), None),
            repository.clone(),
            defaults("origin/main", true),
        ),
        (
            "remembered base deleted",
            memory(ChatDraftGitMode::Worktree, Some("gone"), None),
            repository.clone(),
            defaults("main", true),
        ),
        (
            "no remote",
            memory(ChatDraftGitMode::Worktree, None, Some(true)),
            DraftWorktreeRepositoryState {
                branches: strings(&["trunk"]),
                current: Some("trunk".into()),
                has_remote: Some(false),
                ..Default::default()
            },
            defaults("trunk", false),
        ),
        (
            "default branch only on the remote",
            checkout(),
            DraftWorktreeRepositoryState { branches: strings(&["feature"]), ..repository.clone() },
            defaults("feature", true),
        ),
        (
            "no commits yet",
            worktree(),
            DraftWorktreeRepositoryState { branches: strings(&["main"]), unborn: true, ..Default::default() },
            None,
        ),
    ];
    for (name, memory, repository, expected) in cases {
        assert_eq!(resolve_draft_worktree_defaults(&memory, &repository), expected, "{name}");
    }
}

fn mounted(f: &mut Fixture, workspace: &str, options: CreateDraftOptions) -> String {
    let id = f.drafts.create(workspace, options).unwrap().chat.id;
    // A mounted draft, so creating the next one does not sweep it (the hold is never released).
    let _mounted = f.drafts.retain(&id);
    id
}

fn stored_memory(f: &Fixture, workspace: &str) -> ChatDraftGitMemory {
    read_chat_draft_git_memory(workspace, Some(f.storage.as_ref()))
}

/// ts: a draft starts in the workspace's remembered git mode and resets it when it moves
#[test]
fn draft_starts_in_remembered_mode() {
    let mut f = fixture();
    remember_chat_draft_git_memory(
        "ws-worktree",
        &memory(ChatDraftGitMode::Worktree, Some("main"), Some(true)),
        Some(f.storage.as_ref()),
    );

    let plain = mounted(&mut f, "ws-plain", CreateDraftOptions::default());
    let plain_draft = f.drafts.get(&plain).unwrap().clone();
    assert_eq!(plain_draft.git_mode, ChatDraftGitMode::Checkout);
    assert_eq!(plain_draft.worktree, None);
    assert_eq!(ChatDrafts::worktree_request(&plain_draft), Ok(None));

    let remembered = mounted(&mut f, "ws-worktree", CreateDraftOptions::default());
    let remembered_draft = f.drafts.get(&remembered).unwrap();
    assert_eq!(remembered_draft.git_mode, ChatDraftGitMode::Worktree);
    assert_eq!(
        remembered_draft.worktree,
        Some(ChatDraftWorktree { base_ref: "main".into(), from_origin: true, branch_name: None })
    );

    // An entry point (⌥↵ in New chat in…) can ask for New worktree explicitly.
    let explicit = mounted(
        &mut f,
        "ws-plain",
        CreateDraftOptions { git_mode: Some(ChatDraftGitMode::Worktree), ..Default::default() },
    );
    let explicit_draft = f.drafts.get(&explicit).unwrap();
    assert_eq!(explicit_draft.git_mode, ChatDraftGitMode::Worktree);
    let error = ChatDrafts::worktree_request(explicit_draft).unwrap_err();
    assert!(error.to_string().contains("base branch"));

    f.drafts.update(&remembered, Some("ws-plain"), None).unwrap();
    assert_eq!(f.drafts.get(&remembered).unwrap().git_mode, ChatDraftGitMode::Checkout);
    assert_eq!(f.drafts.get(&remembered).unwrap().worktree, None);
    f.drafts.update(&remembered, None, Some("Renamed")).unwrap();
    assert_eq!(f.drafts.get(&remembered).unwrap().git_mode, ChatDraftGitMode::Checkout);

    for id in [plain, remembered, explicit] {
        f.drafts.discard(&id);
    }
}

/// ts: worktree choices are remembered per workspace and become the first-message request
#[test]
fn worktree_choices_remembered() {
    let mut f = fixture();
    let draft = mounted(&mut f, "ws-a", CreateDraftOptions::default());
    let error = f.drafts.update_worktree(&draft, None, Some(true), None).unwrap_err();
    assert_eq!(error, DraftError::ChooseBase);
    assert!(error.to_string().contains("base branch"));
    f.drafts.set_git_mode(&draft, ChatDraftGitMode::Worktree).unwrap();
    f.drafts.update_worktree(&draft, Some("develop"), Some(true), Some(Some("  aiden/custom "))).unwrap();

    assert_eq!(
        ChatDrafts::worktree_request(f.drafts.get(&draft).unwrap()),
        Ok(Some(FirstMessageWorktreeRequest {
            source_workspace_id: "ws-a".into(),
            base_ref: "develop".into(),
            from_origin: true,
            branch_name: Some("aiden/custom".into()),
            idempotency_key: draft.clone(),
        }))
    );
    // The branch name is this draft's own; the mode and base carry to the next draft.
    assert_eq!(stored_memory(&f, "ws-a"), memory(ChatDraftGitMode::Worktree, Some("develop"), Some(true)));
    let next = mounted(&mut f, "ws-a", CreateDraftOptions::default());
    assert_eq!(
        f.drafts.get(&next).unwrap().worktree,
        Some(ChatDraftWorktree { base_ref: "develop".into(), from_origin: true, branch_name: None })
    );

    f.drafts.update_worktree(&draft, None, None, Some(Some(""))).unwrap();
    assert_eq!(
        f.drafts.get(&draft).unwrap().worktree.as_ref().and_then(|w| w.branch_name.clone()),
        None,
        "blank goes back to Auto"
    );
    f.drafts.set_git_mode(&draft, ChatDraftGitMode::Checkout).unwrap();
    assert_eq!(ChatDrafts::worktree_request(f.drafts.get(&draft).unwrap()), Ok(None));
    assert_eq!(
        f.drafts.get(&draft).unwrap().worktree,
        Some(ChatDraftWorktree { base_ref: "develop".into(), from_origin: true, branch_name: None }),
        "settings survive the toggle"
    );
    assert_eq!(stored_memory(&f, "ws-a").git_mode, ChatDraftGitMode::Checkout);

    for id in [draft, next] {
        f.drafts.discard(&id);
    }
}
