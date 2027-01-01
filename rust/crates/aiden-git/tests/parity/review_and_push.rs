//! Rust-only: which remotes a push offers, and what one file's diff asks Git for.

use aiden_git::DiffInput;

use crate::git_mutations::{initial_repository, make_remote};
use crate::support::{fixture_service, write_script};

/// `git remote` names a remote with only a push address too; main's choices come from `remote.*.url`.
#[test]
fn a_remote_with_only_a_push_address_is_not_offered() {
    let repo = initial_repository();
    let remote = make_remote(repo.root(), "remote.git");
    repo.git(&["config", "remote.Only.Push.pushurl", remote.to_str().unwrap()]);
    let service = fixture_service(repo.root(), None, None);
    let remotes = || service.push_capability(repo.path(), None).unwrap().remotes;
    assert_eq!(remotes(), Vec::<String>::new());
    repo.git(&["remote", "add", "Up.stream", remote.to_str().unwrap()]);
    assert_eq!(remotes(), ["Up.stream"]);
}

/// One file's diff looks at the changed files before and after, not at their counts or at whether a
/// commit is possible (`reviewSnapshotOnly`).
#[test]
fn a_files_diff_does_not_run_the_whole_review() {
    let repo = initial_repository();
    std::fs::write(repo.path().join("README.md"), "changed\n").unwrap();
    let log = repo.root().path().join("git-commands.log");
    let wrapper = write_script(
        &repo.root().path().join("git-log-wrapper"),
        &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n", log.display()),
    );
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let expected_snapshot = service.review(repo.path(), None).unwrap().commit.snapshot.unwrap();
    std::fs::write(&log, "").unwrap();
    let input = DiffInput { path: "README.md".to_owned(), expected_snapshot };
    assert!(service.diff(repo.path(), &input, None).unwrap().patch.contains("+changed"));
    let commands = std::fs::read_to_string(&log).unwrap();
    assert!(commands.lines().any(|command| command.starts_with("diff ")), "{commands}");
    for more in ["--numstat", "GIT_AUTHOR_IDENT", "MERGE_HEAD"] {
        assert!(!commands.contains(more), "{more}: {commands}");
    }
}
