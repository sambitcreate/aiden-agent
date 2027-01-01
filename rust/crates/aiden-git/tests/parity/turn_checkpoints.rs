//! port-of: main/services/git-turn-checkpoints.test.ts

use std::path::Path;

use aiden_git::{
    CancelToken, GitErrorCode, GitService, RestoreTurnCheckpoint, ReviewFileStatus, TurnCheckpointCapture,
    TurnDiffInput, TurnStage, turn_checkpoint_chat_ref_prefix, turn_checkpoint_ref,
};
use aiden_json::{Object, Value, json};
use aiden_shared::turn_checkpoints::{TurnCheckpointSummary, parse_turn_checkpoint_summary_v1};
use aiden_testkit::git::{Repo, hardened_env};
use pretty_assertions::assert_eq;

use crate::support::{fixture_git, fixture_service, write_script};

const README: &str = "# Demo\ninitial line\n";

/// `initTempRepo`.
fn demo() -> (Repo, GitService) {
    let repo = Repo::init();
    repo.write("README.md", README);
    repo.write(".gitignore", "ignored.log\n");
    repo.commit_all("Initial commit");
    let service = fixture_service(repo.root(), None, None);
    (repo, service)
}

fn read(repo: &Repo, path: &str) -> String {
    std::fs::read_to_string(repo.path().join(path)).unwrap()
}

fn capture(service: &GitService, repo: &Repo, chat: &str, turn: &str, stage: TurnStage) -> TurnCheckpointCapture {
    service.capture_turn_checkpoint(repo.path(), chat, turn, stage, None).unwrap()
}

fn between(pre: &TurnCheckpointCapture, post: &TurnCheckpointCapture) -> TurnDiffInput {
    TurnDiffInput {
        pre_ref: pre.reference.clone(),
        post_ref: post.reference.clone(),
        pre_head: pre.head.clone(),
        post_head: post.head.clone(),
        ..TurnDiffInput::default()
    }
}

/// `capturePreTurnCheckpoint`, one edit, and `capturePostTurnCheckpointAndPrune`.
fn turn(service: &GitService, repo: &Repo, chat: &str, turn: &str, readme: &str) -> TurnCheckpointSummary {
    let pre = service.capture_pre_turn_checkpoint(repo.path(), chat, turn, None).unwrap().unwrap();
    repo.write("README.md", readme);
    service.capture_post_turn_checkpoint(repo.path(), chat, turn, &pre, None).unwrap()
}

fn checkpoint_refs(repo: &Repo, chat: &str) -> Vec<String> {
    let prefix = turn_checkpoint_chat_ref_prefix(chat).unwrap();
    repo.git(&["for-each-ref", "--format=%(refname)", &prefix]).lines().map(str::to_owned).collect()
}

fn restore(service: &GitService, repo: &Repo, summary: &TurnCheckpointSummary) -> RestoreTurnCheckpoint {
    service
        .restore_turn_checkpoint(
            repo.path(),
            &summary.pre_ref,
            Some(&summary.post_ref),
            summary.post_head.as_deref(),
            &|| true,
            None,
        )
        .unwrap()
}

/// ts: clean-HEAD fast path skips staging and records pre/post refs without altering git status or branches
#[test]
fn a_clean_checkout_is_recorded_as_its_head_and_nothing_of_the_persons_moves() {
    let (repo, service) = demo();
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();

    let pre = capture(&service, &repo, "chat-1", "turn-1", TurnStage::Pre);
    assert!(pre.used_clean_head_fast_path);
    assert_eq!(pre.commit, head);
    assert_eq!(pre.reference, turn_checkpoint_ref("chat-1", "turn-1", TurnStage::Pre).unwrap());
    assert_eq!(repo.git(&["status", "--porcelain"]), "");

    repo.write("README.md", "# Demo\ninitial line\nedited by turn\n");
    repo.write("new-file.ts", "export const answer = 42;\n");
    let post = capture(&service, &repo, "chat-1", "turn-1", TurnStage::Post);
    assert!(!post.used_clean_head_fast_path);
    assert_ne!(post.commit, head);
    assert_eq!(post.reference, turn_checkpoint_ref("chat-1", "turn-1", TurnStage::Post).unwrap());
    assert_eq!(repo.git(&["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s|%P", &post.reference]).trim(),
        format!("aiden checkpoint chat-1 turn-1 post|{head}")
    );

    let diff = service.diff_turn_checkpoints(repo.path(), &between(&pre, &post), None).unwrap();
    assert_eq!(diff.summary.file_count, 2);
    assert!(!diff.truncated);
    assert!(diff.patch.contains("edited by turn") && diff.patch.contains("export const answer = 42;"));
}

/// ts: capture preserves existing user staged changes in real index
#[test]
fn staged_changes_stay_staged() {
    let (repo, service) = demo();
    repo.write("staged.txt", "staged content\n");
    repo.git(&["add", "staged.txt"]);
    let staged = repo.git(&["diff", "--cached"]);
    let pre = capture(&service, &repo, "chat-staged", "turn-1", TurnStage::Pre);
    assert!(!pre.used_clean_head_fast_path);
    assert_eq!(repo.git(&["diff", "--cached"]), staged);
}

/// ts: diffTurnCheckpoints enforces byte cap and supports reverse patch output
#[test]
fn a_patch_is_cut_at_its_limit_and_can_be_reversed() {
    let (repo, service) = demo();
    let pre = capture(&service, &repo, "chat-cap", "turn-1", TurnStage::Pre);
    let big: String = (0..400).map(|n| format!("line-{n}-{}\n", "x".repeat(40))).collect();
    repo.write("big.txt", &big);
    let post = capture(&service, &repo, "chat-cap", "turn-1", TurnStage::Post);

    let with = |change: &dyn Fn(&mut TurnDiffInput)| {
        let mut input = between(&pre, &post);
        change(&mut input);
        service.diff_turn_checkpoints(repo.path(), &input, None).unwrap()
    };
    for asked in [0, 1_024] {
        let cut = with(&|input| input.max_bytes = Some(asked));
        assert!(cut.truncated && cut.patch.len() == 1_024, "{asked}");
        assert_eq!(cut.summary.additions, 400, "the counts are of the whole turn");
    }
    let reverse = with(&|input| {
        input.reverse = true;
        input.max_bytes = Some(4_096);
    });
    assert!(reverse.patch.contains("\n-line-0-"));

    // However much is asked for, 256 KiB is the end.
    repo.write("big.txt", &big.repeat(20));
    capture(&service, &repo, "chat-cap", "turn-1", TurnStage::Post);
    let most = with(&|input| input.max_bytes = Some(usize::MAX));
    assert!(most.truncated && most.patch.len() == 256 * 1024);
}

/// ts: diffTurnCheckpoints excludes unrelated Git imports when HEAD switches to a non-descendant commit
#[test]
fn files_that_came_with_another_branch_are_left_out() {
    let (repo, service) = demo();
    repo.git(&["checkout", "-b", "other"]);
    repo.write("imported-from-other-branch.txt", "branch content\n");
    repo.commit_all("Other branch commit");
    repo.git(&["checkout", "main"]);
    repo.write("main-only.txt", "main content\n");
    repo.commit_all("Main commit");

    let pre = capture(&service, &repo, "chat-import", "turn-1", TurnStage::Pre);
    repo.git(&["checkout", "other"]);
    repo.write("turn-local.txt", "local edit\n");
    let post = capture(&service, &repo, "chat-import", "turn-1", TurnStage::Post);

    let mut input = between(&pre, &post);
    let diff = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap();
    assert!(diff.head_changed);
    assert_eq!(diff.excluded_import_file_count, 2, "one file came and one went");
    assert_eq!(diff.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["turn-local.txt"]);
    assert!(diff.patch.contains("local edit") && !diff.patch.contains("branch content"));
    input.path = Some("main-only.txt".to_owned());
    let left_out = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap();
    assert_eq!(left_out.patch, "");
}

/// ts: restoreTurnCheckpoint restores tracked and untracked non-ignored files while preserving ignored files
#[test]
fn a_restore_brings_the_files_back_and_leaves_ignored_ones() {
    let (repo, service) = demo();
    repo.write("ignored.log", "keep ignored\n");
    let pre = capture(&service, &repo, "chat-restore", "turn-1", TurnStage::Pre);
    repo.write("README.md", "corrupted by agent\n");
    repo.write("nested/dir/created.ts", "export {};\n");
    capture(&service, &repo, "chat-restore", "turn-1", TurnStage::Post);

    let restored = service.restore_turn_checkpoint(repo.path(), &pre.reference, None, None, &|| true, None).unwrap();
    assert_eq!(restored, RestoreTurnCheckpoint::Restored { tree: pre.tree });
    assert_eq!(read(&repo, "README.md"), README);
    assert!(!repo.path().join("nested").exists(), "the folders the turn made go too");
    assert_eq!(read(&repo, "ignored.log"), "keep ignored\n");
}

/// ts: pruneTurnCheckpoints enforces retention count and removes all refs on chat deletion
#[test]
fn only_the_newest_turns_keep_their_refs_and_a_deleted_chat_keeps_none() {
    let (repo, service) = demo();
    for n in 1..=4 {
        turn(&service, &repo, "chat-prune", &format!("turn-{n}"), &format!("# Demo\niteration {n}\n"));
        service.prune_turn_checkpoints(repo.path(), "chat-prune", &[], 2, None).unwrap();
    }
    assert!(checkpoint_refs(&repo, "chat-prune").len() <= 4);
    turn(&service, &repo, "chat-other", "turn-1", "# Demo\nother chat\n");

    service.prune_turn_checkpoints(repo.path(), "chat-prune", &[], 0, None).unwrap();
    assert_eq!(checkpoint_refs(&repo, "chat-prune"), Vec::<String>::new());
    assert_eq!(checkpoint_refs(&repo, "chat-other").len(), 2);
}

/// ts: restoreTurnCheckpoint preserves real .git/index byte-for-byte including staged new files
#[test]
fn a_restore_leaves_the_index_byte_for_byte() {
    let (repo, service) = demo();
    repo.write("staged-before.txt", "keep staged\n");
    repo.git(&["add", "staged-before.txt"]);
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat-idx", "turn-1", None).unwrap().unwrap();
    repo.write("turn-added.txt", "added in turn\n");
    repo.git(&["add", "turn-added.txt"]);
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat-idx", "turn-1", &pre, None).unwrap();

    let index = repo.path().join(".git/index");
    let before = std::fs::read(&index).unwrap();
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(std::fs::read(&index).unwrap(), before);
    assert!(!repo.path().join("turn-added.txt").exists());
    assert_eq!(read(&repo, "staged-before.txt"), "keep staged\n");
}

/// ts: rollbackChatTurnCheckpoint blocks when worktree or HEAD diverges after turn and preserves user edits
#[test]
fn a_restore_refuses_once_anything_changed_after_the_turn() {
    let (repo, service) = demo();
    let summary = turn(&service, &repo, "chat-diverge", "turn-1", "# Demo\nchanged by turn 1\n");

    repo.write("user-work.txt", "precious user work\n");
    assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged);
    assert_eq!(read(&repo, "user-work.txt"), "precious user work\n");
    assert_eq!(read(&repo, "README.md"), "# Demo\nchanged by turn 1\n");

    std::fs::remove_file(repo.path().join("user-work.txt")).unwrap();
    repo.git(&["commit", "--allow-empty", "-m", "The person's own commit"]);
    assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged, "HEAD moved");

    repo.git(&["reset", "--soft", "HEAD~1"]);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, "README.md"), README);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }), "twice is no harm");
}

/// main's reverse patch only names a binary file, and Git then refuses all of it.
#[test]
fn a_reverse_patch_takes_a_whole_turn_back_its_binary_files_included() {
    let (repo, service) = demo();
    let picture = repo.path().join("logo.png");
    std::fs::write(&picture, [0_u8, 159, 146, 150, 1]).unwrap();
    repo.commit_all("A picture");
    let pre = capture(&service, &repo, "chat", "turn", TurnStage::Pre);
    std::fs::write(&picture, [0_u8, 159, 146, 150, 2, 3]).unwrap();
    repo.write("README.md", "# Demo\nby the turn\n");
    repo.write("new.txt", "new\n");
    let post = capture(&service, &repo, "chat", "turn", TurnStage::Post);

    let input = TurnDiffInput { reverse: true, ..between(&pre, &post) };
    let diff = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap();
    assert!(!diff.truncated);
    let patch = repo.root().path().join("reverse.patch");
    std::fs::write(&patch, diff.patch).unwrap();
    repo.git(&["apply", &patch.to_string_lossy()]);
    assert_eq!(std::fs::read(&picture).unwrap(), [0_u8, 159, 146, 150, 1]);
    assert_eq!(read(&repo, "README.md"), README);
    assert!(!repo.path().join("new.txt").exists());
}

/// The race between the comparison and the write: the person saves a file at every moment of a
/// rollback up to the write itself, and what they saved is still there afterwards. main compares
/// once and then writes.
#[test]
fn an_edit_at_any_moment_before_the_write_refuses_and_survives() {
    let mut moment = 0;
    loop {
        let (repo, _) = demo();
        let state = |name: &str| repo.root().path().join(name);
        let (at, commands, hit) = (state("at"), state("commands"), state("hit"));
        let script = format!(
            "#!/bin/sh\nif [ -f '{at}' ]; then\n  if [ \"$(grep -c . '{commands}')\" = \"$(cat '{at}')\" ]; then\n    \
             printf 'saved by the person\\n' > '{file}'\n    echo \"$*\" > '{hit}'\n  fi\n  echo x >> '{commands}'\nfi\n\
             exec git \"$@\"\n",
            at = at.display(),
            commands = commands.display(),
            hit = hit.display(),
            file = repo.path().join("README.md").display(),
        );
        let wrapper = write_script(&state("git-wrapper"), &script);
        let service = fixture_service(repo.root(), Some(&wrapper), None);
        let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
        repo.write("README.md", "# Demo\nby the turn\n");
        let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
        std::fs::write(&commands, "").unwrap();
        std::fs::write(&at, moment.to_string()).unwrap();

        let restored = restore(&service, &repo, &summary);
        let command = std::fs::read_to_string(&hit).expect("the restore ran a command at this moment");
        if command.contains("checkout-index") {
            break;
        }
        assert_eq!(restored, RestoreTurnCheckpoint::Diverged, "before command {moment}: {command}");
        assert_eq!(read(&repo, "README.md"), "saved by the person\n", "before command {moment}: {command}");
        moment += 1;
    }
    assert!(moment > 10, "the edit was made at only {moment} moments");
}

/// The caller's check runs last, when the write is ready, and its refusal leaves every file.
#[test]
fn a_restore_the_caller_refuses_writes_nothing() {
    let (repo, service) = demo();
    let summary = turn(&service, &repo, "chat", "turn", "# Demo\nby the turn\n");
    let head = summary.post_head.as_deref();
    let ask = |may_write: &dyn Fn() -> bool| {
        service
            .restore_turn_checkpoint(repo.path(), &summary.pre_ref, Some(&summary.post_ref), head, may_write, None)
            .unwrap()
    };
    assert_eq!(ask(&|| false), RestoreTurnCheckpoint::Refused);
    assert_eq!(read(&repo, "README.md"), "# Demo\nby the turn\n");
    // An edit made during the check itself is seen.
    let edits = || {
        repo.write("README.md", "saved by the person\n");
        true
    };
    assert_eq!(ask(&edits), RestoreTurnCheckpoint::Diverged);
    assert_eq!(read(&repo, "README.md"), "saved by the person\n");
    // A refusal by the comparison never asks the caller.
    assert_eq!(ask(&|| panic!("asked")), RestoreTurnCheckpoint::Diverged);
}

/// The same files under another commit are not the state the turn left, also when it is the first.
#[test]
fn a_commit_since_the_turn_refuses() {
    let (repo, service) = demo();
    let fresh = repo.root().dir("fresh");
    let home = repo.root().home();
    fixture_git(&fresh, &home, &["init", "-b", "main"]);
    for (folder, has_commits) in [(repo.path(), true), (fresh.as_path(), false)] {
        let file = folder.join("README.md");
        let pre = service.capture_pre_turn_checkpoint(folder, "chat", "turn", None).unwrap().unwrap();
        std::fs::write(&file, "by the turn\n").unwrap();
        let summary = service.capture_post_turn_checkpoint(folder, "chat", "turn", &pre, None).unwrap();
        assert_eq!(summary.post_head.is_some(), has_commits);
        fixture_git(folder, &home, &["add", "-A"]);
        fixture_git(folder, &home, &["commit", "-m", "By the person"]);
        let (pre_ref, post_ref, head) = (&summary.pre_ref, &summary.post_ref, summary.post_head.as_deref());
        let restored =
            service.restore_turn_checkpoint(folder, pre_ref, Some(post_ref), head, &|| panic!("asked"), None);
        assert_eq!(restored, Ok(RestoreTurnCheckpoint::Diverged));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "by the turn\n");
    }
}

/// ts: listChatTurnCheckpoints omits pruned refs and enforces workspace binding
#[test]
fn a_chat_lists_only_the_turns_whose_refs_exist() {
    let (repo, service) = demo();
    let mut messages = Vec::new();
    for n in 1..=3 {
        let id = format!("turn-{n}");
        let summary = turn(&service, &repo, "chat-list", &id, &format!("# Demo\nturn {n}\n"));
        service.prune_turn_checkpoints(repo.path(), "chat-list", &[id], 0, None).unwrap();
        messages.push(json!({
            "id": format!("msg-{n}"), "role": "assistant", "content": "Turn", "createdAt": n + 1,
            "turnCheckpoint": summary.to_value()
        }));
    }
    let chat = json!({ "id": "chat-list", "workspaceId": "ws-owner", "messages": messages });
    let list = |folder: &Path, workspace| {
        service.list_chat_turn_checkpoints(folder, "chat-list", Some(&chat), Some(workspace), None).unwrap()
    };
    let listed = list(repo.path(), "ws-owner");
    assert!(listed.is_repo);
    assert_eq!(listed.checkpoints.iter().map(|item| item.message_id.as_str()).collect::<Vec<_>>(), ["msg-3"]);
    assert_eq!(listed.checkpoints[0].created_at, 4.0);
    assert_eq!(list(repo.path(), "ws-other").checkpoints, []);
    assert!(!list(&repo.root().dir("plain"), "ws-owner").is_repo);
}

/// Everything under the repository except where Git keeps objects and refs.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(folder).unwrap().to_string_lossy().into_owned();
            if name == ".git/objects" || name == ".git/refs/aiden" {
                continue;
            }
            if path.is_dir() { folders.push(path) } else { found.push((name, std::fs::read(&path).unwrap())) }
        }
    }
    found.sort();
    found
}

#[test]
fn recording_a_turn_changes_no_file_no_index_no_branch_and_no_head() {
    let (repo, service) = demo();
    repo.write("README.md", "# Demo\nstaged version\n");
    repo.write("staged new.txt", "staged\n");
    repo.git(&["add", "README.md", "staged new.txt"]);
    repo.write("README.md", "# Demo\nstaged version\nand unstaged\n");
    repo.write("untracked/\"quoted\" ü.txt", "untracked\n");
    repo.write("ignored.log", "ignored\n");
    // A hook of the repository would hear of every ref that moves.
    repo.write(".git/hooks/reference-transaction", "#!/bin/sh\necho ran >> \"$GIT_DIR/hook-ran\"\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let hook = repo.path().join(".git/hooks/reference-transaction");
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before = files(repo.path());
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    assert_eq!(files(repo.path()), before);
    assert_eq!((summary.file_count, pre.used_clean_head_fast_path), (0, false));

    let recorded = repo.git(&["ls-tree", "-r", "-z", "--name-only", &pre.reference]);
    let names: Vec<&str> = recorded.split('\0').filter(|name| !name.is_empty()).collect();
    assert_eq!(names, [".gitignore", "README.md", "staged new.txt", "untracked/\"quoted\" ü.txt"]);
    assert_eq!(repo.git(&["show", &format!("{}:README.md", pre.reference)]), read(&repo, "README.md"));
}

#[test]
fn a_ref_that_points_at_a_branch_never_moves_the_branch() {
    let (repo, service) = demo();
    let reference = turn_checkpoint_ref("chat", "turn", TurnStage::Pre).unwrap();
    repo.git(&["symbolic-ref", &reference, "refs/heads/main"]);
    let head = repo.git(&["rev-parse", "main"]);
    repo.write("README.md", "dirty\n");
    let pre = capture(&service, &repo, "chat", "turn", TurnStage::Pre);
    assert_eq!(repo.git(&["rev-parse", "main"]), head);
    assert_eq!(repo.git(&["rev-parse", &reference]).trim(), pre.commit);
    repo.git(&["symbolic-ref", &reference, "refs/heads/main"]);
    service.prune_turn_checkpoints(repo.path(), "chat", &[], 0, None).unwrap();
    assert_eq!(repo.git(&["rev-parse", "main"]), head);
}

#[test]
fn a_plain_folder_a_new_repository_and_the_home_folder() {
    let (repo, service) = demo();
    let plain = repo.root().dir("plain");
    assert_eq!(service.capture_pre_turn_checkpoint(&plain, "chat", "turn", None), Ok(None));
    assert_eq!(service.prune_turn_checkpoints(&plain, "chat", &[], 0, None), Ok(0));
    assert_eq!(std::fs::read_dir(&plain).unwrap().count(), 0);

    // No commit yet: the checkpoint has no parent and no head.
    let fresh = repo.root().dir("fresh");
    let home = repo.root().home();
    fixture_git(&fresh, &home, &["init", "-b", "main"]);
    let pre = service.capture_pre_turn_checkpoint(&fresh, "chat", "turn", None).unwrap().unwrap();
    std::fs::write(fresh.join("first.txt"), "one\ntwo\n").unwrap();
    let summary = service.capture_post_turn_checkpoint(&fresh, "chat", "turn", &pre, None).unwrap();
    assert_eq!((summary.file_count, summary.additions, &summary.pre_head, &summary.post_head), (1, 2, &None, &None));
    let record = summary.to_value();
    assert_eq!(parse_turn_checkpoint_summary_v1(&record), Some(record), "the stored form is the shared one");

    // Someone who keeps their dot files in Git: a turn there would read the whole home folder.
    fixture_git(&home, &home, &["init", "-b", "main"]);
    let inside = home.join("notes");
    std::fs::create_dir_all(&inside).unwrap();
    assert_eq!(service.capture_pre_turn_checkpoint(&inside, "chat", "turn", None), Ok(None));
}

#[test]
fn a_worktree_shares_its_refs_with_its_repository() {
    let (repo, service) = demo();
    let worktree = repo.root().join("linked");
    repo.git(&["worktree", "add", "-b", "linked", worktree.to_str().unwrap()]);
    let pre = service.capture_pre_turn_checkpoint(&worktree, "chat", "turn", None).unwrap().unwrap();
    std::fs::write(worktree.join("README.md"), "changed\n").unwrap();
    let summary = service.capture_post_turn_checkpoint(&worktree, "chat", "turn", &pre, None).unwrap();
    assert_eq!((summary.file_count, summary.additions, summary.deletions), (1, 1, 2));
    assert_eq!(read(&repo, "README.md"), README);
    std::fs::remove_dir_all(&worktree).unwrap();
    // The folder is gone; the repository still lets the chat go.
    assert_eq!(checkpoint_refs(&repo, "chat").len(), 2);
    assert_eq!(service.prune_turn_checkpoints(repo.path(), "chat", &[], 0, None), Ok(2));
    assert_eq!(checkpoint_refs(&repo, "chat"), Vec::<String>::new());
}

#[test]
fn a_workspace_below_the_repositorys_root_is_compared_by_root_paths() {
    let (repo, service) = demo();
    repo.write("app/src/main.rs", "fn main() {}\n");
    repo.commit_all("App");
    let folder = repo.path().join("app");
    let pre = service.capture_pre_turn_checkpoint(&folder, "chat", "turn", None).unwrap().unwrap();
    repo.write("app/src/main.rs", "fn main() { run() }\n");
    std::fs::remove_file(repo.path().join("README.md")).unwrap();
    let post = service.capture_turn_checkpoint(&folder, "chat", "turn", TurnStage::Post, None).unwrap();
    let mut input = between(&pre, &post);
    input.path = Some("app/src/main.rs".to_owned());
    let diff = service.diff_turn_checkpoints(&folder, &input, None).unwrap();
    let changed: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.status)).collect();
    assert_eq!(changed, [("README.md", ReviewFileStatus::Deleted), ("app/src/main.rs", ReviewFileStatus::Modified)]);
    assert!(diff.patch.contains("+fn main() { run() }") && !diff.patch.contains("README"));
    // Taking a turn back never takes the workspace folder itself away.
    std::fs::remove_dir_all(folder.join("src")).unwrap();
    let empty = service.capture_turn_checkpoint(&folder, "chat", "two", TurnStage::Pre, None).unwrap();
    std::fs::write(folder.join("new.txt"), "new\n").unwrap();
    service.restore_turn_checkpoint(&folder, &empty.reference, None, None, &|| true, None).unwrap();
    assert!(folder.is_dir() && !folder.join("new.txt").exists());
}

/// main deletes such files: with `.gitignore` gone they look like files the turn made.
#[test]
fn a_restore_keeps_files_the_turn_stopped_ignoring() {
    let (repo, service) = demo();
    repo.write(".gitignore", ".env\nnode_modules/\n");
    repo.commit_all("Ignore secrets");
    repo.write(".env", "KEY=value\n");
    repo.write("node_modules/pkg/index.js", "module\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    std::fs::remove_file(repo.path().join(".gitignore")).unwrap();
    repo.write("made.txt", "by the turn\n");
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, ".gitignore"), ".env\nnode_modules/\n");
    assert_eq!(read(&repo, ".env"), "KEY=value\n");
    assert_eq!(read(&repo, "node_modules/pkg/index.js"), "module\n");
    assert!(!repo.path().join("made.txt").exists());
}

/// A file the turn began to ignore is not in the state after it, so a later edit is not either.
#[test]
fn a_restore_refuses_to_write_over_an_edit_it_cannot_see() {
    let (repo, service) = demo();
    repo.write("local.txt", "mine\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    repo.write(".gitignore", "ignored.log\nlocal.txt\n");
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    repo.write("local.txt", "mine, and more\n");
    assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged);
    assert_eq!(read(&repo, "local.txt"), "mine, and more\n");
    repo.write("local.txt", "mine\n");
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!((read(&repo, ".gitignore"), read(&repo, "local.txt")), ("ignored.log\n".into(), "mine\n".into()));
}

/// `git update-index --skip-worktree` and `--assume-unchanged` hide a person's local copy of a
/// tracked file from `git status`; main reads it into every state that is not a clean checkout.
#[test]
fn a_file_the_person_hid_from_git_is_never_part_of_a_turn() {
    let (repo, service) = demo();
    for path in ["skipped.conf", "assumed.conf", "missing.conf"] {
        repo.write(path, "default\n");
    }
    repo.commit_all("Settings");
    repo.git(&["update-index", "--skip-worktree", "skipped.conf", "missing.conf"]);
    repo.git(&["update-index", "--assume-unchanged", "assumed.conf"]);
    repo.write("skipped.conf", "MY LOCAL SETTING\n");
    repo.write("assumed.conf", "MY LOCAL SETTING\n");
    std::fs::remove_file(repo.path().join("missing.conf")).unwrap();
    let hidden_stay = || {
        assert_eq!(read(&repo, "skipped.conf"), "MY LOCAL SETTING\n");
        assert_eq!(read(&repo, "assumed.conf"), "MY LOCAL SETTING\n");
        assert!(!repo.path().join("missing.conf").exists());
    };

    // From a clean checkout to a changed one.
    let summary = turn(&service, &repo, "chat", "edits", "# Demo\nedited\n");
    assert!(summary.used_clean_head_fast_path);
    assert_eq!((summary.file_count, summary.additions, summary.deletions), (1, 1, 1));
    let input = TurnDiffInput {
        pre_ref: summary.pre_ref.clone(),
        post_ref: summary.post_ref.clone(),
        ..TurnDiffInput::default()
    };
    let diff = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap();
    assert!(diff.patch.contains("+edited") && !diff.patch.contains("LOCAL"), "{}", diff.patch);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, "README.md"), README);
    hidden_stay();

    // From a changed checkout to a clean one, by the turn's own commit.
    repo.write("README.md", "# Demo\nby hand\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "commits", None).unwrap().unwrap();
    repo.write("README.md", "# Demo\nby the turn\n");
    repo.git(&["commit", "-qam", "All of it"]);
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "commits", &pre, None).unwrap();
    assert_eq!(summary.file_count, 1);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, "README.md"), "# Demo\nby hand\n");
    hidden_stay();
}

/// `git add -f .env` and a commit: main deletes the file with the turn, also when the person had it before.
#[test]
fn a_restore_keeps_an_ignored_file_the_turn_committed() {
    let (repo, service) = demo();
    repo.write(".gitignore", ".env\n");
    repo.write("shape", "a file\n");
    repo.commit_all("Ignore secrets");
    repo.write(".env", "KEY=value\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    repo.write("README.md", "# Demo\nby the turn\n");
    repo.write("made.txt", "by the turn\n");
    repo.git(&["add", "-f", ".env", "README.md", "made.txt"]);
    repo.git(&["commit", "-qm", "The turn's commit"]);
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    assert_eq!(summary.file_count, 3);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!((read(&repo, "README.md"), read(&repo, ".env")), (README.into(), "KEY=value\n".into()));
    assert!(!repo.path().join("made.txt").exists());

    // It makes no room for a file either.
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "folder", None).unwrap().unwrap();
    std::fs::remove_file(repo.path().join("shape")).unwrap();
    repo.write("shape/.env", "SECRET\n");
    repo.git(&["add", "-A"]);
    repo.git(&["add", "-f", "shape/.env"]);
    repo.git(&["commit", "-qm", "A folder"]);
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "folder", &pre, None).unwrap();
    assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged);
    assert_eq!(read(&repo, "shape/.env"), "SECRET\n");
}

/// Both keep main from recording the turn at all.
#[test]
fn a_file_outside_a_sparse_checkout_and_a_hidden_one_with_staged_text_are_no_reason_to_skip_a_turn() {
    let (repo, service) = demo();
    repo.write("inside/a.txt", "a\n");
    repo.write("outside/b.txt", "b\n");
    repo.commit_all("Two folders");
    repo.git(&["sparse-checkout", "set", "inside"]);
    repo.write("outside/own.txt", "mine\n");
    let summary = turn(&service, &repo, "chat", "sparse", "# Demo\nedited\n");
    assert_eq!(summary.file_count, 1);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!((read(&repo, "README.md"), read(&repo, "outside/own.txt")), (README.into(), "mine\n".into()));
    assert!(!repo.path().join("outside/b.txt").exists());

    for bit in ["--skip-worktree", "--assume-unchanged"] {
        let (repo, service) = demo();
        repo.write("local.conf", "default\n");
        repo.commit_all("Settings");
        repo.write("local.conf", "staged\n");
        repo.git(&["add", "local.conf"]);
        repo.git(&["update-index", bit, "local.conf"]);
        repo.write("local.conf", "MY LOCAL SETTING\n");
        let summary = turn(&service, &repo, "chat", "hidden", "# Demo\nedited\n");
        assert_eq!(summary.file_count, 1, "{bit}");
        assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }), "{bit}");
        assert_eq!((read(&repo, "README.md"), read(&repo, "local.conf")), (README.into(), "MY LOCAL SETTING\n".into()));
    }
}

/// The bit was set after the turn that changed the file: its local copy is the person's now.
#[test]
fn a_restore_refuses_to_write_a_file_the_person_hid_from_git() {
    for bit in ["--skip-worktree", "--assume-unchanged"] {
        let (repo, service) = demo();
        let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
        repo.write("README.md", "# Demo\nby the turn\n");
        repo.commit_all("The turn's commit");
        let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
        repo.git(&["update-index", bit, "README.md"]);
        repo.write("README.md", "MY LOCAL SETTING\n");
        assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged, "{bit}");
        assert_eq!(read(&repo, "README.md"), "MY LOCAL SETTING\n", "{bit}");
    }
}

/// Files a sparse checkout leaves out of the folder are not files the turn deleted.
#[test]
fn a_sparse_checkout_and_an_unmerged_one_are_recorded() {
    let (repo, service) = demo();
    repo.write("inside/a.txt", "a\n");
    repo.write("outside/b.txt", "b\n");
    repo.commit_all("Two folders");
    repo.git(&["sparse-checkout", "set", "inside"]);
    assert!(!repo.path().join("outside").exists());
    let summary = turn(&service, &repo, "chat", "sparse", "# Demo\nedited\n");
    assert_eq!(summary.file_count, 1);
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert!(!repo.path().join("outside").exists());

    let (repo, service) = demo();
    let branch = repo.git(&["branch", "--show-current"]).trim().to_owned();
    repo.git(&["checkout", "-qb", "other"]);
    repo.write("README.md", "theirs\n");
    repo.commit_all("Theirs");
    repo.git(&["checkout", "-q", &branch]);
    repo.write("README.md", "ours\n");
    repo.commit_all("Ours");
    let _conflict = std::process::Command::new("git")
        .args(["merge", "-q", "other"])
        .current_dir(repo.path())
        .env_clear()
        .envs(hardened_env(repo.root().path()))
        .output()
        .unwrap();
    assert!(repo.git(&["status", "--porcelain"]).starts_with("UU"));
    let summary = turn(&service, &repo, "chat", "merge", "solved\n");
    assert_eq!(summary.file_count, 1);
    assert!(repo.git(&["status", "--porcelain"]).starts_with("UU"), "the person's index stays unmerged");
}

#[test]
fn a_restore_writes_only_what_differs_and_follows_a_file_that_became_a_folder() {
    let (repo, service) = demo();
    repo.write("kept.txt", "same\n");
    repo.write("shape", "a file\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    std::fs::remove_file(repo.path().join("shape")).unwrap();
    repo.write("shape/inner.txt", "a folder\n");
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    let modified = |path: &str| std::fs::metadata(repo.path().join(path)).unwrap().modified().unwrap();
    let before = modified("kept.txt");
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, "shape"), "a file\n");
    assert_eq!(modified("kept.txt"), before);
}

/// Git deletes a whole folder to put a file in its place, and a file where a folder has to be.
/// What it would delete with them and no checkpoint holds makes the restore refuse.
#[test]
fn a_restore_never_deletes_what_no_checkpoint_holds_to_make_room_for_a_file() {
    type Change = fn(&Repo);
    fn secret(repo: &Repo, path: &str) {
        repo.write(path, "SECRET\n");
    }
    let to_folder: Change = |repo| {
        std::fs::remove_file(repo.path().join("shape")).unwrap();
        repo.write("shape/inner.txt", "a folder\n");
    };
    let cases: [(&str, Change, Change, &str); 6] = [
        ("an ignored file", to_folder, |repo| secret(repo, "shape/.env"), "shape/.env"),
        ("deeper", to_folder, |repo| secret(repo, "shape/a/b/.env"), "shape/a/b/.env"),
        (
            "a repository the turn cloned",
            |repo| {
                std::fs::remove_file(repo.path().join("shape")).unwrap();
                repo.write("shape/sub/own.txt", "own\n");
                repo.git(&["init", "-q", "shape/sub"]);
                repo.git(&["-C", "shape/sub", "add", "own.txt"]);
                repo.git(&["-C", "shape/sub", "commit", "-qm", "Own"]);
            },
            |_| {},
            "shape/sub/own.txt",
        ),
        (
            "a link that became a folder",
            |repo| {
                std::fs::remove_file(repo.path().join("link")).unwrap();
                std::fs::create_dir(repo.path().join("link")).unwrap();
            },
            |repo| secret(repo, "link/.env"),
            "link/.env",
        ),
        (
            "a folder that became an ignored file",
            |repo| std::fs::remove_dir_all(repo.path().join("folder")).unwrap(),
            |repo| {
                repo.write(".git/info/exclude", "/folder\n");
                repo.write("folder", "SECRET\n");
            },
            "folder",
        ),
        (
            "a file the turn stopped ignoring, in a new folder",
            |repo| {
                std::fs::remove_file(repo.path().join("shape")).unwrap();
                std::fs::remove_file(repo.path().join(".gitignore")).unwrap();
                repo.write("shape/.env", "SECRET\n");
            },
            |_| {},
            "shape/.env",
        ),
    ];
    for (name, change, later, survivor) in cases {
        let (repo, service) = demo();
        repo.write(".gitignore", ".env\n");
        repo.write("shape", "a file\n");
        repo.write("folder/inner.txt", "in a folder\n");
        std::os::unix::fs::symlink("README.md", repo.path().join("link")).unwrap();
        repo.commit_all("Shapes");
        let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
        change(&repo);
        let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
        later(&repo);
        let before = files(repo.path());
        assert!(before.iter().any(|(path, _)| path.ends_with(survivor)), "{name}");
        assert_eq!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Diverged, "{name}");
        assert_eq!(files(repo.path()), before, "{name}");
    }
}

/// The same once the write has begun: that one file is not put back, and the error names it.
#[test]
fn a_file_that_appears_while_files_are_put_back_stays() {
    let (repo, _) = demo();
    repo.write("shape", "a file\n");
    let env = repo.path().join("shape/.env");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *checkout-index*) echo SECRET > '{}';; esac\nexec git \"$@\"\n",
        env.display()
    );
    let wrapper = write_script(&repo.root().path().join("git-wrapper"), &script);
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    std::fs::remove_file(repo.path().join("shape")).unwrap();
    std::fs::create_dir(repo.path().join("shape")).unwrap();
    repo.write(".gitignore", ".env\n");
    repo.write("README.md", "# Demo\nby the turn\n");
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    let head = summary.post_head.as_deref();
    let error = service
        .restore_turn_checkpoint(repo.path(), &summary.pre_ref, Some(&summary.post_ref), head, &|| true, None)
        .unwrap_err();
    assert_eq!(error.message, "shape could not be put back: something else is in its place now.");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), "SECRET\n");
    assert_eq!(read(&repo, "README.md"), README);
}

/// Folders with nothing in them are no reason to refuse.
#[test]
fn a_restore_puts_a_file_back_where_only_empty_folders_are() {
    let (repo, service) = demo();
    repo.write("shape", "a file\n");
    let pre = service.capture_pre_turn_checkpoint(repo.path(), "chat", "turn", None).unwrap().unwrap();
    std::fs::remove_file(repo.path().join("shape")).unwrap();
    std::fs::create_dir_all(repo.path().join("shape/a/b")).unwrap();
    let summary = service.capture_post_turn_checkpoint(repo.path(), "chat", "turn", &pre, None).unwrap();
    assert!(matches!(restore(&service, &repo, &summary), RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!(read(&repo, "shape"), "a file\n");
}

/// The clean checkout's refs carry `HEAD`'s old date: named turns are kept whatever their dates.
#[test]
fn a_named_turn_is_kept_although_its_commit_is_old() {
    let (repo, service) = demo();
    for n in 1..=3 {
        turn(&service, &repo, "chat", &format!("turn-{n}"), &format!("# Demo\n{n}\n"));
    }
    repo.git(&["checkout", "--", "."]);
    turn(&service, &repo, "chat", "turn-clean", README);
    service.prune_turn_checkpoints(repo.path(), "chat", &["turn-clean".into(), "turn-3".into()], 0, None).unwrap();
    let mut left = checkpoint_refs(&repo, "chat");
    left.retain(|reference| reference.ends_with("/pre"));
    assert_eq!(left, ["refs/aiden/checkpoints/chat/turn-3/pre", "refs/aiden/checkpoints/chat/turn-clean/pre"]);
}

/// A repository and the reply's `turnCheckpoint` as main's `capturePreTurnCheckpoint` and
/// `capturePostTurnCheckpointAndPrune` (949c8031c2) left them for a turn that changed `README.md`
/// and added `new.txt` beside the person's untracked `un.txt`.
#[test]
fn a_checkpoint_of_the_electron_app_is_listed_compared_and_restored() {
    let repo = Repo::init();
    let service = fixture_service(repo.root(), None, None);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/electron_turn_checkpoint");
    let export = std::fs::File::open(fixture.join("repository.fast-export")).unwrap();
    let mut import = std::process::Command::new("git");
    import.current_dir(repo.path()).env_clear().envs(hardened_env(repo.root().path()));
    assert!(import.args(["fast-import", "--quiet"]).stdin(export).status().unwrap().success());
    repo.git(&["reset", "--hard", "--quiet", "main"]);
    repo.write("README.md", "electron\n");
    repo.write("new.txt", "new\n");
    repo.write("un.txt", "un\n");

    let stored = aiden_json::parse(&std::fs::read_to_string(fixture.join("turn-checkpoint.json")).unwrap()).unwrap();
    let mut message = Object::new();
    message.insert("id", "reply".into());
    message.insert("role", "assistant".into());
    message.insert("createdAt", Value::Number(2.0));
    message.insert("turnCheckpoint", stored.clone());
    let chat = json!({ "id": "chat_1", "messages": [Value::Object(message)] });
    let listed = service.list_chat_turn_checkpoints(repo.path(), "chat_1", Some(&chat), None, None).unwrap();
    assert_eq!(listed.checkpoints.iter().map(|item| &item.checkpoint).collect::<Vec<_>>(), [&stored]);

    let field = |key: &str| stored.get(key).and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(turn_checkpoint_ref("chat_1", "turn:1", TurnStage::Pre).unwrap(), field("preRef"));
    let input = TurnDiffInput { pre_ref: field("preRef"), post_ref: field("postRef"), ..TurnDiffInput::default() };
    let diff = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap();
    assert_eq!((diff.summary.file_count, diff.summary.additions, diff.summary.deletions), (2, 2, 2));
    let head = field("postHead");
    let restored = service
        .restore_turn_checkpoint(repo.path(), &input.pre_ref, Some(&input.post_ref), Some(&head), &|| true, None)
        .unwrap();
    assert!(matches!(restored, RestoreTurnCheckpoint::Restored { .. }));
    assert_eq!((read(&repo, "README.md").as_str(), read(&repo, "un.txt").as_str()), (README, "un\n"));
    assert!(!repo.path().join("new.txt").exists());
}

#[test]
fn missing_refs_and_a_stop_are_errors_that_change_nothing() {
    let (repo, service) = demo();
    let summary = turn(&service, &repo, "chat", "turn", "# Demo\nchanged\n");
    let input = TurnDiffInput {
        pre_ref: summary.pre_ref.clone(),
        post_ref: turn_checkpoint_ref("chat", "gone", TurnStage::Post).unwrap(),
        ..TurnDiffInput::default()
    };
    let error = service.diff_turn_checkpoints(repo.path(), &input, None).unwrap_err();
    assert_eq!(error.message, "The checkpoint references for this turn are no longer available.");
    let restoring = |pre: &str, post: &str| {
        service.restore_turn_checkpoint(repo.path(), pre, Some(post), None, &|| true, None).unwrap_err().message
    };
    assert_eq!(restoring(&input.post_ref, &summary.post_ref), "The checkpoint target tree no longer exists.");
    assert_eq!(restoring(&summary.pre_ref, &input.post_ref), "The post-turn checkpoint tree no longer exists.");
    assert_eq!(restoring("refs/heads/main", &summary.post_ref), "The checkpoint reference is invalid.");
    assert_eq!(restoring(&summary.pre_ref, "HEAD"), "The post-turn checkpoint reference is invalid.");
    assert_eq!(read(&repo, "README.md"), "# Demo\nchanged\n");

    let stopped = CancelToken::new();
    stopped.cancel();
    let refused = service.capture_pre_turn_checkpoint(repo.path(), "chat", "late", Some(&stopped)).unwrap_err();
    assert_eq!(refused.code, GitErrorCode::Aborted);
    assert_eq!(checkpoint_refs(&repo, "chat").len(), 2);
}
