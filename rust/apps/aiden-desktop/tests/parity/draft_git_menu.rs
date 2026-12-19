//! port-of: renderer/lib/draft-git-menu.test.ts

use aiden_desktop::worktree_send::{
    BranchChip, DraftWorktreeSendState, WorkInOptions, branch_chip_state, draft_work_in_options, draft_worktree_hint,
    draft_worktree_send_blocker, worktree_base_note, worktree_progress_text,
};
use aiden_json::{Value, json};
use aiden_shell_core::drafts::git_memory::ChatDraftGitMode;
use aiden_worktrees::{FirstMessageWorktreeBaseSource, FirstMessageWorktreeRequest, WorktreeSendProgress};

fn checkout(id: &str, folder: &str) -> Value {
    json!({ "id": id, "name": "app", "folderPath": folder, "permission": "full", "createdAt": 1.0, "updatedAt": 1.0 })
}

fn repo() -> Value {
    checkout("repo", "/projects/app")
}

fn worktree(id: &str, repository: &str, branch: &str, updated_at: f64) -> Value {
    let folder = format!("/worktrees/{id}");
    json!({
        "id": id,
        "name": branch,
        "folderPath": folder.clone(),
        "permission": "full",
        "managedWorktree": {
            "repositoryPath": repository,
            "worktreePath": folder,
            "branch": branch,
            "createdFromHead": "abc"
        },
        "createdAt": 1.0,
        "updatedAt": updated_at
    })
}

fn source_id(options: &WorkInOptions) -> Option<&str> {
    options.source.as_ref().map(|(id, _)| id.as_str())
}

fn ids(options: &WorkInOptions) -> Vec<&str> {
    options.worktrees.iter().map(|(id, _)| id.as_str()).collect()
}

/// ts: Work in lists only this repository's managed worktrees, most recently used first
#[test]
fn work_in_lists_only_this_repositorys_managed_worktrees_most_recently_used_first() {
    let workspaces = [
        repo(),
        checkout("other", "/projects/other"),
        worktree("a", "/projects/app", "aiden/a", 10.0),
        worktree("b", "/projects/app", "aiden/b", 30.0),
        worktree("c", "/projects/other", "aiden/c", 50.0),
    ];
    let options = draft_work_in_options(&workspaces, Some("repo"));
    assert_eq!(source_id(&options), Some("repo"));
    assert_eq!(options.selected_worktree_id, None);
    let branches: Vec<_> = options.worktrees.iter().map(|(_, branch)| branch.as_str()).collect();
    assert_eq!(branches, ["aiden/b", "aiden/a"]);
    assert!(draft_work_in_options(&[repo()], Some("repo")).worktrees.is_empty(), "no worktrees, no rows");
}

/// ts: a workspace in a subfolder of the repository still finds the repository's worktrees
#[test]
fn a_workspace_in_a_subfolder_of_the_repository_still_finds_the_repositorys_worktrees() {
    let workspaces = [
        checkout("sub", "/projects/app/packages/web"),
        checkout("look", "/projects/app-old"),
        worktree("a", "/projects/app", "aiden/a", 1.0),
    ];
    assert_eq!(ids(&draft_work_in_options(&workspaces, Some("sub"))), ["a"]);
    assert!(
        draft_work_in_options(&workspaces, Some("look")).worktrees.is_empty(),
        "a sibling folder is not the repository"
    );
}

/// ts: a draft in a managed worktree selects it, with its registered repository as the checkout
#[test]
fn a_draft_in_a_managed_worktree_selects_it_with_its_registered_repository_as_the_checkout() {
    let workspaces =
        [repo(), worktree("a", "/projects/app", "aiden/a", 10.0), worktree("b", "/projects/app", "aiden/b", 5.0)];
    let options = draft_work_in_options(&workspaces, Some("a"));
    assert_eq!(source_id(&options), Some("repo"));
    assert_eq!(options.selected_worktree_id.as_deref(), Some("a"));
    assert_eq!(ids(&options), ["a", "b"]);

    let orphan = draft_work_in_options(&[worktree("a", "/projects/gone", "aiden/a", 1.0)], Some("a"));
    assert_eq!(orphan.source, None, "no registered repository to go back to");
}

/// ts: a folder-less or unknown workspace has no Work in choices
#[test]
fn a_folder_less_or_unknown_workspace_has_no_work_in_choices() {
    let folder_less = json!({ "id": "repo", "name": "app", "permission": "full", "createdAt": 1.0, "updatedAt": 1.0 });
    assert_eq!(draft_work_in_options(&[folder_less], Some("repo")), WorkInOptions::default());
    assert_eq!(draft_work_in_options(&[repo()], Some("missing")), WorkInOptions::default());
}

/// ts: the branch chip reads the checkout, a new worktree, or an existing worktree
#[test]
fn the_branch_chip_reads_the_checkout_a_new_worktree_or_an_existing_worktree() {
    let chip = |kind, label: &str, aria: Option<&str>, changes| BranchChip {
        kind,
        label: label.to_owned(),
        aria_label: aria.map(str::to_owned),
        changes,
    };
    let new_worktree = Some(ChatDraftGitMode::Worktree);
    assert_eq!(branch_chip_state("main", 0, None, None, false), chip("checkout", "main", None, 0));
    assert_eq!(
        branch_chip_state("main", 1, None, None, false),
        chip("checkout", "main", Some("main, 1 uncommitted change"), 1)
    );
    // A new worktree starts clean: this checkout's changes are not its changes.
    assert_eq!(
        branch_chip_state("main", 4, new_worktree, Some("develop"), false),
        chip("new-worktree", "New worktree · from develop", Some("Branch: new worktree from develop"), 0)
    );
    assert_eq!(
        branch_chip_state("main", 0, new_worktree, None, false).label,
        "New worktree",
        "the base is not known yet"
    );
    assert_eq!(
        branch_chip_state("aiden/fix", 2, None, None, true),
        chip("worktree", "aiden/fix", Some("aiden/fix, worktree, 2 uncommitted changes"), 2)
    );
}

/// ts: the headline hint and the progress row describe the worktree being created
#[test]
fn the_headline_hint_and_the_progress_row_describe_the_worktree_being_created() {
    assert_eq!(draft_worktree_hint(Some("main")), "A new worktree from main will be created when you send");
    let request = |from_origin| FirstMessageWorktreeRequest {
        source_workspace_id: "repo".to_owned(),
        base_ref: "main".to_owned(),
        from_origin,
        branch_name: None,
        idempotency_key: "draft".to_owned(),
    };
    let progress = |phase: Option<&str>, branch: Option<&str>, start: Option<&str>| WorktreeSendProgress {
        phase: phase.map(str::to_owned),
        branch: branch.map(str::to_owned),
        start_point: start.map(str::to_owned),
    };
    let idle = progress(None, None, None);
    let fix = Some("aiden/fix-login");
    let origin = Some("origin/main");
    assert_eq!(worktree_progress_text(&idle, &request(true)), "Fetching origin…");
    assert_eq!(worktree_progress_text(&idle, &request(false)), "Creating worktree from main…");
    assert_eq!(worktree_progress_text(&progress(Some("fetching"), None, origin), &request(true)), "Fetching origin…");
    assert_eq!(
        worktree_progress_text(&progress(Some("creating"), fix, origin), &request(true)),
        "Creating worktree aiden/fix-login from origin/main…"
    );
    assert_eq!(
        worktree_progress_text(&progress(Some("ready"), fix, origin), &request(true)),
        "Worktree aiden/fix-login ready"
    );
}

/// ts: a quiet note appears only when From origin found no upstream
#[test]
fn a_quiet_note_appears_only_when_from_origin_found_no_upstream() {
    use FirstMessageWorktreeBaseSource::{Fetched, Local, NoUpstream};
    assert_eq!(
        worktree_base_note(NoUpstream, "main").as_deref(),
        Some("No upstream for main; started from local main")
    );
    assert_eq!(worktree_base_note(Fetched, "main"), None);
    assert_eq!(worktree_base_note(Local, "main"), None);
}

/// ts: a New worktree draft waits for Git status and a resolved base before it can send
#[test]
fn a_new_worktree_draft_waits_for_git_status_and_a_resolved_base_before_it_can_send() {
    let waiting = DraftWorktreeSendState {
        git_mode: ChatDraftGitMode::Worktree,
        sending: false,
        base_ref: None,
        in_managed_worktree: false,
        git_loading: false,
        is_repo: true,
        unborn: false,
        access_off: false,
    };
    let reading = Some("Reading Git status…");
    let blocker = |state: DraftWorktreeSendState<'_>| draft_worktree_send_blocker(&state);
    assert_eq!(blocker(DraftWorktreeSendState { base_ref: Some("main"), ..waiting }), None);
    assert_eq!(blocker(DraftWorktreeSendState { base_ref: Some("main"), git_loading: true, ..waiting }), reading);
    // Git status is in, but the base branch has not been filled in yet.
    assert_eq!(blocker(waiting), reading);
    // Nothing to wait for where no worktree can be made, or none is wanted.
    assert_eq!(blocker(DraftWorktreeSendState { is_repo: false, ..waiting }), None);
    assert_eq!(blocker(DraftWorktreeSendState { unborn: true, ..waiting }), None);
    assert_eq!(blocker(DraftWorktreeSendState { access_off: true, ..waiting }), None);
    let checkout = DraftWorktreeSendState { git_mode: ChatDraftGitMode::Checkout, git_loading: true, ..waiting };
    assert_eq!(blocker(checkout), None);
    assert_eq!(blocker(DraftWorktreeSendState { in_managed_worktree: true, ..waiting }), None);
    assert_eq!(blocker(DraftWorktreeSendState { sending: true, ..waiting }), None, "a send in flight is not blocked");
}
