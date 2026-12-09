//! `reportAnalyticsEvent("git_commit")` for a commit recovered by reconciliation
//! (`main/services/git.ts` `commit`). Its own test binary: the analytics reporter is process-wide,
//! and the parity binary's `a commit counts once` port installs and clears it concurrently.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::path::Path;
use std::sync::Arc;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::{CommitInput, CommitMode, ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_testkit::git::{Repo, hardened_env};

fn write_script(path: &Path, contents: &str) -> String {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.display())
}

fn service(repo: &Repo, git_binary: &str) -> GitService {
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
    GitService::new(GitServiceOptions {
        git_binary: Some(git_binary.to_owned()),
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: EnvSnapshot::from_pairs(hardened_env(&repo.root().home())),
        platform: ExecPlatform::current(),
        resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
        clock,
    })
    .with_tuning(aiden_git::GitServiceTuning { cache_ttl_ms: Some(0), ..aiden_git::GitServiceTuning::default() })
}

/// `commit`: `reportAnalyticsEvent("git_commit")` runs once the mutation resolves, including a
/// commit recovered by the outer reconciliation.
#[test]
fn a_commit_recovered_by_reconciliation_still_counts_once() {
    use std::cell::RefCell;

    thread_local! {
        static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(|event: &str, _props: Option<&aiden_json::Object>| {
            CAPTURED.with(|captured| {
                if let Some(events) = captured.borrow_mut().as_mut() {
                    events.push(event.to_owned());
                }
            });
        })),
        None,
    );
    CAPTURED.with(|captured| *captured.borrow_mut() = Some(Vec::new()));

    let repo = Repo::init();
    repo.write("README.md", "initial\n");
    repo.git(&["add", "README.md"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Initial commit"]);
    let root = repo.root();
    let updated = root.path().join("ref-updated");
    let failed_once = root.path().join("show-ref-failed-once");
    // update-ref succeeds but reports failure; the first verification fails too, so the inner
    // reconciliation is unknown and the outer catch recovers the exact commit.
    let wrapper = write_script(
        &root.path().join("git-recovered-commit"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = show-ref ] && [ -f {u} ] && [ ! -f {f} ]; then : > {f}; exit 2; fi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then : > {u}; exit 2; fi\nexit $status\n",
            u = shell_quote(&updated),
            f = shell_quote(&failed_once)
        ),
    );
    repo.write("README.md", "recovered\n");
    let service = service(&repo, &wrapper);
    let snapshot = service.review(repo.path(), None).unwrap().commit.snapshot.expect("a complete review snapshot");

    let result = service
        .commit(
            repo.path(),
            &CommitInput { expected_snapshot: snapshot, message: "Recovered".to_owned(), mode: CommitMode::All },
            None,
        )
        .unwrap();
    assert!(
        result.warning.as_deref().unwrap_or_default().contains("could not finish reconciling its result"),
        "{:?}",
        result.warning
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Recovered");
    let sent = CAPTURED.with(|captured| captured.borrow_mut().take().unwrap());
    aiden_analytics::report::set_analytics_reporter(None, None);
    assert_eq!(sent, vec!["git_commit".to_owned()]);
}
