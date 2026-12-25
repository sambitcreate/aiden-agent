//! A Git helper that outlives the clone it was started for.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::Clock as _;
use aiden_remote_host::workspace_intake::{
    GitCloneErrorReason, GitCloneOutcome, GitCloneRequest, GitCloneRunnerOptions, IntakeCancel, create_git_clone_runner,
};

/// rust-only: main waits for `close` too (git-clone-runner.ts:191), so there such a clone never settles.
#[tokio::test]
async fn a_helper_that_left_gits_group_and_holds_its_errors_does_not_hold_the_clone() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let git = root.join("git");
    let run = async |then: &str, cancel: bool| {
        // `set -m`: the helper gets a process group of its own.
        let script = format!(
            "#!/bin/bash\nset -m\nsleep 20 &\necho 'Cloning into widget...' >&2\necho 'fatal: Authentication failed' >&2\n{then}\n"
        );
        std::fs::write(&git, script).unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let signal = IntakeCancel::new();
        let started = signal.clone();
        let runner = create_git_clone_runner(GitCloneRunnerOptions {
            git_binary: Some(git.to_string_lossy().into_owned()),
            ..GitCloneRunnerOptions::default()
        });
        let clone = runner(GitCloneRequest {
            url: "https://example.invalid/acme/widget.git".to_owned(),
            destination: root.join("widget"),
            cwd: root.clone(),
            signal,
            on_progress: Arc::new(move |_| {
                if cancel {
                    started.abort();
                }
            }),
        });
        let clock = aiden_core::SystemClock::new();
        let begun = clock.monotonic();
        let outcome = clone.await;
        assert!(clock.monotonic().saturating_sub(begun) < Duration::from_secs(10), "the clone settles");
        outcome
    };
    let failed = run("exit 128", false).await;
    assert!(
        matches!(&failed, GitCloneOutcome::Err { reason: GitCloneErrorReason::Exit, stderr_tail }
            if stderr_tail.contains("Authentication failed")),
        "{failed:?}"
    );
    let cancelled = run("exec sleep 20", true).await;
    assert!(matches!(cancelled, GitCloneOutcome::Err { reason: GitCloneErrorReason::Cancelled, .. }), "{cancelled:?}");
}
