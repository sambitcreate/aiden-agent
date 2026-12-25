//! Adversarial safety checks of the Git mutation surface against `main/services/git.ts` and
//! `main/shared/process-group.ts`. These are not ports of TS test cases: each one pins a TS
//! behaviour (cited above the test) that the Rust port had diverged from.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_git::{CommitInput, CommitMode, GitErrorCode, GitServiceTuning, PushInput};
use aiden_testkit::TempRoot;
use aiden_testkit::git::Repo;

use crate::support::{fixture_git, fixture_service, wait_for_file, write_script};

fn initial_repository() -> Repo {
    let repo = Repo::init();
    repo.write("README.md", "initial\n");
    repo.git(&["add", "README.md"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Initial commit"]);
    repo
}

fn write_hook(repo: &Repo, name: &str, body: &str) {
    let hooks = repo.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    write_script(&hooks.join(name), &format!("#!/bin/sh\n{body}\n"));
}

fn review_snapshot(service: &aiden_git::GitService, repo: &Repo) -> String {
    service.review(repo.path(), None).unwrap().commit.snapshot.expect("a complete review snapshot")
}

fn commit_all(
    service: &aiden_git::GitService,
    repo: &Repo,
    snapshot: &str,
    message: &str,
    cancel: Option<&aiden_git::CancelToken>,
) -> Result<aiden_git::CommitResult, aiden_git::GitError> {
    service.commit(
        repo.path(),
        &CommitInput { expected_snapshot: snapshot.to_owned(), message: message.to_owned(), mode: CommitMode::All },
        cancel,
    )
}

fn make_remote(root: &TempRoot, name: &str) -> PathBuf {
    let dir = root.dir(name);
    fixture_git(&dir, &root.home(), &["init", "-q", "--bare", "--initial-branch=main"]);
    dir
}

fn push_input(capability: &aiden_git::PushCapability, remote: &str, destination: &str) -> PushInput {
    PushInput {
        destination_branch: destination.to_owned(),
        expected_branch: capability.branch.clone().unwrap(),
        expected_head: capability.expected_head.clone().unwrap(),
        expected_remote_identity: capability.remote_identities.get(remote).unwrap().clone(),
        remote: remote.to_owned(),
        set_upstream: false,
    }
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.display())
}

/// `createProcessGroupTerminator`: a timed-out command's process group gets SIGTERM first and
/// SIGKILL only after `KILL_GRACE_MS`, so Git and its hooks can release their lock files.
#[test]
fn a_timed_out_hook_receives_sigterm_before_sigkill() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("terminated-gracefully");
    write_hook(
        &repo,
        "pre-commit",
        &format!(
            "trap 'echo term > {}; exit 1' TERM\nwhile [ -d \"$PWD\" ]; do sleep 0.05; done",
            shell_quote(&marker)
        ),
    );
    repo.write("README.md", "changed\n");
    let service = fixture_service(root, None, None)
        .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(600), ..GitServiceTuning::default() });
    let snapshot = review_snapshot(&service, &repo);

    let error = commit_all(&service, &repo, &snapshot, "Timed out", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::Timeout, "{}", error.message);
    assert!(marker.exists(), "the hook's process group must get SIGTERM before it is killed");
    assert!(!repo.path().join(".git/index.lock").exists());
}

/// A group that ignores SIGTERM is still killed once the grace period ends.
#[test]
fn a_hook_that_ignores_sigterm_is_still_killed_after_the_grace_period() {
    let repo = initial_repository();
    let root = repo.root();
    write_hook(&repo, "pre-commit", "trap '' TERM\nsleep 30");
    repo.write("README.md", "changed\n");
    let service = fixture_service(root, None, None)
        .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(300), ..GitServiceTuning::default() });
    let snapshot = review_snapshot(&service, &repo);

    let (tx, rx) = std::sync::mpsc::channel();
    let path = repo.path().to_path_buf();
    std::thread::spawn(move || {
        let result = service.commit(
            &path,
            &CommitInput { expected_snapshot: snapshot, message: "Stuck".to_owned(), mode: CommitMode::All },
            None,
        );
        let _ignored = tx.send(result.map_err(|error| error.code));
    });
    let outcome = rx.recv_timeout(Duration::from_secs(15)).expect("the stuck hook must be killed");
    assert_eq!(outcome.map(|_| ()), Err(GitErrorCode::Timeout));
}

/// `run`: a timeout names the budget that was active (`activeTimeoutMs`), so a stuck pre-push
/// hook reports `prePushHookTimeoutMs`, not the transport's `pushTimeoutMs`.
#[test]
fn a_pre_push_hook_timeout_reports_the_hook_budget() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    write_hook(&repo, "pre-push", "sleep 30");
    let service = fixture_service(root, None, None).with_tuning(GitServiceTuning {
        push_timeout_ms: Some(60_000),
        pre_push_hook_timeout_ms: Some(1_000),
        ..GitServiceTuning::default()
    });
    let capability = service.push_capability(repo.path(), None).unwrap();

    let error = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::Timeout);
    assert_eq!(error.message, "Git did not finish within 1 seconds.");
}

/// `GitService` constructor: `prePushHookTimeoutMs ?? pushTimeoutMs ?? 300s`. A shorter
/// `mutationTimeoutMs` never shortens the reviewed pre-push hook's budget.
#[test]
fn a_short_mutation_timeout_does_not_shorten_the_pre_push_hook_budget() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    write_hook(&repo, "pre-push", "sleep 1");
    let service = fixture_service(root, None, None)
        .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(300), ..GitServiceTuning::default() });
    let capability = service.push_capability(repo.path(), None).unwrap();

    let result = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();
    assert_eq!(result.warning, None);
    assert_eq!(
        fixture_git(&remote, &root.home(), &["rev-parse", "refs/heads/main"]).trim(),
        capability.expected_head.clone().unwrap()
    );
}

/// `settleClosed`: a signal-ended Git reports `Git exited with code 1 (SIGKILL).` the way Node's
/// `code ?? 1` and the close signal name do.
#[test]
fn a_signal_killed_git_reports_its_exit_like_node() {
    let repo = initial_repository();
    let root = repo.root();
    let wrapper = write_script(
        &root.path().join("git-commit-tree-killed"),
        "#!/bin/sh\nif [ \"$1\" = commit-tree ]; then kill -KILL $$; fi\nexec git \"$@\"\n",
    );
    repo.write("README.md", "killed\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let error = commit_all(&service, &repo, &snapshot, "Killed", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert_eq!(
        error.message,
        "Git exited with code 1 (SIGKILL). No commit was created, and Aiden left the real Git index unchanged. Refresh Review before retrying because a hook or external editor may have changed files."
    );
}

/// `beginIndexTransaction`: the isolated index and message live in a fresh `mkdtemp` folder
/// (mode 0700) and the message is written with mode 0600.
#[test]
fn the_isolated_index_and_commit_message_are_private() {
    let repo = initial_repository();
    let root = repo.root();
    let listing = root.path().join("message-permissions");
    write_hook(
        &repo,
        "prepare-commit-msg",
        &format!("ls -ld \"$(dirname \"$1\")\" \"$1\" \"$GIT_INDEX_FILE\" > {}", shell_quote(&listing)),
    );
    repo.write("README.md", "private\n");
    let service = fixture_service(root, None, None);
    let snapshot = review_snapshot(&service, &repo);

    commit_all(&service, &repo, &snapshot, "Private", None).unwrap();
    let listed = std::fs::read_to_string(&listing).unwrap();
    let modes: Vec<&str> = listed.lines().filter_map(|line| line.split_whitespace().next()).collect();
    assert_eq!(modes.len(), 3, "{listed}");
    let folder = modes.iter().find(|mode| mode.starts_with('d')).unwrap();
    assert!(folder.starts_with("drwx------"), "temporary folder: {listed}");
    for mode in modes.iter().filter(|mode| !mode.starts_with('d')) {
        assert!(mode.starts_with("-rw-------") || mode.starts_with("-rw-r--r--"), "{listed}");
    }
    let message = listed.lines().find(|line| line.ends_with("COMMIT_EDITMSG")).unwrap();
    assert!(message.starts_with("-rw-------"), "commit message: {message}");
}

/// `commit` catch: a cancelled commit still explains that no commit was created and the real
/// index was left unchanged (the TS wraps every error, `aborted` included).
#[test]
fn a_cancelled_commit_explains_the_untouched_index() {
    let repo = initial_repository();
    let root = repo.root();
    let started = root.path().join("pre-commit-started");
    write_hook(&repo, "pre-commit", &format!(": > {}\nsleep 30", shell_quote(&started)));
    repo.write("README.md", "cancelled\n");
    let service = std::sync::Arc::new(
        fixture_service(root, None, None)
            .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(60_000), ..GitServiceTuning::default() }),
    );
    let snapshot = review_snapshot(&service, &repo);
    let cancel = aiden_git::CancelToken::new();
    let run = {
        let (service, path, cancel) = (std::sync::Arc::clone(&service), repo.path().to_path_buf(), cancel.clone());
        std::thread::spawn(move || {
            service.commit(
                &path,
                &CommitInput { expected_snapshot: snapshot, message: "Cancelled".to_owned(), mode: CommitMode::All },
                Some(&cancel),
            )
        })
    };
    assert!(wait_for_file(&started, Duration::from_secs(15)));
    cancel.cancel();
    let error = run.join().unwrap().unwrap_err();
    assert_eq!(error.code, GitErrorCode::Aborted);
    assert_eq!(
        error.message,
        "Git operation was cancelled. No commit was created, and Aiden left the real Git index unchanged. Refresh Review before retrying because a hook or external editor may have changed files."
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
}

/// `commit`: an unverifiable ref update throws exactly "Git stopped responding … could not be
/// verified." and the outer catch appends the unknown-outcome advice; no Git detail in between.
#[test]
fn an_unverifiable_ref_update_reports_the_ts_message() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("ref-update-ran");
    let wrapper = write_script(
        &root.path().join("git-unknown-ref-outcome"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = show-ref ] && [ -f {m} ]; then exit 2; fi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then\n  : > {m}\n  echo 'fatal: lost connection' >&2\n  exit 2\nfi\nexit $status\n",
            m = shell_quote(&marker)
        ),
    );
    repo.write("README.md", "outcome unknown\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let error = commit_all(&service, &repo, &snapshot, "Unknown ref outcome", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert_eq!(
        error.message,
        "Git stopped responding while Aiden updated the branch, and the commit outcome could not be verified. Aiden could not determine whether the branch was updated. The real Git index was left unchanged; refresh Review and inspect the branch before retrying."
    );
}

/// `reviewSnapshot`: only ENOENT hashes as `missing`; any other lstat failure (here ENOTDIR,
/// a deleted file whose parent folder became a file) makes the snapshot incomplete.
#[test]
fn review_refuses_a_path_whose_parent_folder_became_a_file() {
    let repo = initial_repository();
    repo.write("dir/file.txt", "tracked\n");
    repo.git(&["add", "dir/file.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Add dir"]);
    std::fs::remove_dir_all(repo.path().join("dir")).unwrap();
    std::fs::write(repo.path().join("dir"), "now a file\n").unwrap();
    let service = fixture_service(repo.root(), None, None);

    let review = service.review(repo.path(), None).unwrap();
    assert!(review.files.iter().any(|file| file.path == "dir/file.txt"), "{:?}", review.files);
    assert!(!review.commit.snapshot_complete);
    assert!(!review.commit.allowed);
    assert_eq!(
        review.commit.reason.as_deref(),
        Some("These changes are too large or contain an unsupported path for a safe Aiden commit.")
    );
}

/// `push`: when the reviewed remote disappears between inspection and freezing, the error names
/// the remote (`Remote “x” changed while Aiden prepared the push.`).
#[test]
fn a_remote_that_vanishes_while_the_push_is_prepared_is_named() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let armed = root.path().join("armed");
    let count = root.path().join("get-url-count");
    let wrapper = write_script(
        &root.path().join("git-remote-vanishes"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = remote ] && [ \"$2\" = get-url ] && [ -f {a} ]; then\n  n=$(cat {c} 2>/dev/null || echo 0)\n  n=$((n + 1))\n  echo $n > {c}\n  if [ $n -ge 2 ]; then echo 'error: No such remote' >&2; exit 2; fi\nfi\nexec git \"$@\"\n",
            a = shell_quote(&armed),
            c = shell_quote(&count)
        ),
    );
    let service = fixture_service(root, Some(&wrapper), None);
    let capability = service.push_capability(repo.path(), None).unwrap();
    std::fs::write(&armed, "").unwrap();

    let error = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::StaleSnapshot);
    assert_eq!(
        error.message,
        "Remote \u{201c}origin\u{201d} changed while Aiden prepared the push. Refresh before pushing."
    );
    assert!(!fixture_git(&remote, &root.home(), &["for-each-ref"]).contains("refs/heads/main"));
}

/// `commit`: `message.length > 10_000` counts UTF-16 code units, so 5,001 emoji (10,002 units)
/// are refused before anything runs.
#[test]
fn commit_message_length_counts_utf16_code_units() {
    let repo = initial_repository();
    repo.write("README.md", "emoji\n");
    let service = fixture_service(repo.root(), None, None);
    let snapshot = review_snapshot(&service, &repo);

    let error = commit_all(&service, &repo, &snapshot, &"\u{1f600}".repeat(5_001), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::InvalidInput);
    assert_eq!(error.message, "Enter a commit message between 1 and 10,000 characters.");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
}
