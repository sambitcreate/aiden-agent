//! port-of: main/services/generation-git-context.test.ts

use std::cell::Cell;

use aiden_git::{CancelToken, GitError, GitErrorCode, GitInfo, generation_git_context};

use crate::support::{fixture_service, write_script};

fn info(branch: &str, uncommitted: u64) -> GitInfo {
    GitInfo { is_repo: true, branch: Some(branch.into()), uncommitted, ..GitInfo::default() }
}

/// ts: optional Git failure does not abort prompt preparation
#[test]
fn optional_git_failure_does_not_abort_prompt_preparation() {
    for error in [
        GitError::new(GitErrorCode::CommandFailed, "spawn git ENOENT"),
        GitError::new(
            GitErrorCode::CommandFailed,
            "xcode-select: note: No developer tools were found, requesting install.",
        ),
        GitError::new(GitErrorCode::Timeout, "Git timed out"),
    ] {
        let lookup = move |_: &str, _: &CancelToken| Err(error.clone());
        assert_eq!(generation_git_context(Some("/workspace"), &CancelToken::new(), &lookup), Ok(GitInfo::not_repo()));
    }
}

/// ts: no authorized folder skips lookup; available metadata is preserved with cancellation signal
#[test]
fn no_authorized_folder_skips_lookup_available_metadata_is_preserved() {
    let never = |_: &str, _: &CancelToken| -> Result<GitInfo, GitError> { panic!("must not probe") };
    assert_eq!(generation_git_context(None, &CancelToken::new(), &never), Ok(GitInfo::not_repo()));

    let active = CancelToken::new();
    let probed = Cell::new(false);
    let lookup = |folder: &str, passed: &CancelToken| {
        assert_eq!(folder, "/workspace");
        // The same token reaches the lookup: cancelling it is seen by the caller's token.
        assert!(!passed.is_cancelled());
        probed.set(true);
        Ok(info("main", 2))
    };
    assert_eq!(generation_git_context(Some("/workspace"), &active, &lookup), Ok(info("main", 2)));
    assert!(probed.get());
}

/// ts: cancellation is never swallowed before, during, or after lookup
#[test]
fn cancellation_is_never_swallowed_before_during_or_after_lookup() {
    let token = CancelToken::new();
    let cancel_during = |_: &str, passed: &CancelToken| {
        passed.cancel();
        Ok(GitInfo::not_repo())
    };
    let during = generation_git_context(Some("/workspace"), &token, &cancel_during);
    assert_eq!(during.map_err(|e| e.code), Err(GitErrorCode::Aborted));
    let never = |_: &str, _: &CancelToken| -> Result<GitInfo, GitError> { panic!("must not probe") };
    assert_eq!(generation_git_context(None, &token, &never).map_err(|e| e.code), Err(GitErrorCode::Aborted));
    let aborted = |_: &str, _: &CancelToken| Err(GitError::new(GitErrorCode::Aborted, "cancelled"));
    assert_eq!(
        generation_git_context(Some("/workspace"), &CancelToken::new(), &aborted).map_err(|e| e.code),
        Err(GitErrorCode::Aborted)
    );
}

/// ts: real subprocess failure is optional only for generation, not explicit Git operations
#[test]
fn real_subprocess_failure_is_optional_only_for_generation_not_explicit_git_operations() {
    let root = aiden_testkit::TempRoot::new();
    let binary = write_script(
        &root.path().join("git"),
        "#!/bin/sh\necho \"xcode-select: note: No developer tools were found, requesting install.\" >&2\nexit 1\n",
    );
    let git = fixture_service(&root, Some(&binary), None);
    let error = git.info(root.path(), None).unwrap_err();
    assert!(error.message.contains("No developer tools were found"), "{error:?}");
    let lookup = |folder: &str, cancel: &CancelToken| git.info(std::path::Path::new(folder), Some(cancel));
    let folder = root.path().to_string_lossy().into_owned();
    assert_eq!(generation_git_context(Some(&folder), &CancelToken::new(), &lookup), Ok(GitInfo::not_repo()));
    let error = git.branches(root.path(), None).unwrap_err();
    assert!(error.message.contains("No developer tools were found"), "{error:?}");
}
