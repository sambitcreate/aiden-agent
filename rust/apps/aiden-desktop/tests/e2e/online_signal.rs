//! Rust-only (no TS e2e twin): the follow chip's window `online` listener
//! (`renderer/components/follow-through-chips.tsx`, "Back online after a drop: followed pull
//! requests may have moved meanwhile") in the real app. The OS source (macOS reachability, Linux
//! links) is replaced by readings the test reports through the same `OnlineWatcher` the binary
//! uses; GitHub answers come from `aiden_github::fake_server::FakeGitHub`, never the network.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aiden_core::Clock as _;
use aiden_desktop::online_signal::OnlineWatcher;
use aiden_e2e::{AppHarness, Options};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};

mod looks_again;

struct TestCredentials;

impl GitHubCredentialProvider for TestCredentials {
    fn resolve(&self, host: &str) -> GitHubCredentialResult {
        GitHubCredentialResult::Ok(GitHubCredential {
            host: host.to_owned(),
            token: "e2e-token".into(),
            fingerprint: format!("{host}:e2e"),
            source: GitHubCredentialSourceKind::Gh,
        })
    }

    fn invalidate(&self, _host: &str, _fingerprint: Option<&str>) {}
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

fn pending_nudges(app: &AppHarness) -> usize {
    app.state().services.github.pr_follows.pending_nudges()
}

/// A chat on a GitHub checkout whose branch has pull request #7, followed from the chat.
fn following_a_pull_request() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("PR workspace"));
    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["init", "-q", "-b", "feature/online"]);
    git(&dir, &["remote", "add", "origin", "https://github.com/acme/widgets.git"]);
    git(
        &dir,
        &["-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid", "commit", "-q", "--allow-empty", "-m", "init"],
    );
    app.finish_lm_studio_onboarding();
    let mut app = app.relaunch();
    let now = app.clock.now_ms();
    let github = FakeGitHub::new(
        "github.com",
        vec!["acme/widgets".into()],
        vec![FakePullRequest {
            repository: "acme/widgets".into(),
            number: 7,
            title: "Add the widget picker".into(),
            state: "OPEN".into(),
            is_draft: false,
            head_ref_name: "feature/online".into(),
            base_ref_name: "main".into(),
            head_ref_oid: "0123456789abcdef0123456789abcdef01234567".into(),
            head_owner: "acme".into(),
            checks: vec![FakeCheck {
                name: "ci".into(),
                status: "COMPLETED".into(),
                conclusion: Some("SUCCESS".into()),
            }],
            created_at: now,
            updated_at: now,
        }],
        Some(app.clock.clone()),
    );
    let transport = github.clone();
    app.h.update(move |s, _| s.services.github.rebind_for_test(Arc::new(TestCredentials), transport));
    app.send("Review my branch");
    app.wait_for_reply("Review my branch");
    app.wait_until("the Pull requests chip", |a| a.starting_with("button", "Pull requests for this chat").is_some());
    let chat_id = app.state().transcript.chat_id.clone();
    app.h.update(move |s, _| {
        aiden_desktop::github_pr::follow_current_pull_request(s, &chat_id).expect("the chat follows its pull request");
    });
    let chip = |a: &AppHarness| a.role("button", "Following pull request 7").is_some();
    if !app.try_wait_until(aiden_e2e::DEFAULT_WAIT_MS, &chip) {
        let s = app.state();
        panic!(
            "timed out waiting for the Following chip\nfollows of {}: {:?}\nchips read chat {:?}: {:?}\ntree: {}",
            app.state().transcript.chat_id,
            s.services.github.pr_follows.list(&s.transcript.chat_id),
            s.follow_through_chips.chat_id,
            s.follow_through_chips.state.as_ref().map(|state| &state.pull_requests),
            app.h.tree()
        );
    }
    assert!(github.served_count() > 0, "the follow read the fake GitHub, never the network");
    app
}

#[test]
fn coming_back_online_after_a_drop_asks_every_followed_pull_request_to_look_again() {
    let mut app = following_a_pull_request();
    assert_eq!(pending_nudges(&app), 0);
    let watcher = OnlineWatcher::new(app.state().services.ui.clone());

    // The first reading and staying online are not the `online` event.
    watcher.report(true);
    watcher.report(true);
    for _ in 0..5 {
        app.pump();
    }
    assert_eq!(pending_nudges(&app), 0, "no drop, no nudge");

    // A drop, then back online: the followed pull request looks again soon.
    watcher.report(false);
    for _ in 0..5 {
        app.pump();
    }
    assert_eq!(pending_nudges(&app), 0, "going offline asks nothing");
    watcher.report(true);
    app.wait_until("the followed pull request is nudged", |a| pending_nudges(a) == 1);
}
