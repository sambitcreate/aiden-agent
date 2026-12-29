//! The chat's linked pull requests and Environment → Review over real local repositories
//! (`renderer/components/chat-pull-requests.tsx`, `review-panel.tsx`). GitHub answers come from
//! the in-process fake; nothing here reaches the network.

mod changes;
mod compare;
mod outcomes;
mod pull_requests;
mod stale_branch;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aiden_core::Clock as _;
use aiden_desktop::environment_ui::ReviewSubtab;
use aiden_e2e::{AppHarness, Options};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::fake_server::{FakeGitHub, FakePullRequest};
use aiden_shell::host::TopBarToolTab;

const GITHUB: &str = "https://github.com/acme/app.git";
const PR_URL: &str = "https://github.com/acme/app/pull/7";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const PROMPT: &str = "Fix the login";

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
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

fn commit_file(dir: &Path, name: &str, contents: &str) {
    std::fs::write(dir.join(name), contents).expect("write a file");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", name]);
}

/// The app on a workspace folder `prepare` made into a repository before Aiden opened it.
fn launch(prepare: impl FnOnce(&Path)) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Project"));
    prepare(app.workspace_dir());
    app.finish_lm_studio_onboarding();
    let mut app = app.relaunch();
    app.with_app(|s| {
        s.apply_browser_defaults(|d| d.link_opening = aiden_browser::link_routing::BrowserLinkOpening::External)
    });
    app.pump();
    app
}

fn pull(app: &AppHarness, number: u64, title: &str) -> FakePullRequest {
    let now = app.clock.now_ms();
    FakePullRequest {
        repository: "acme/app".into(),
        number,
        title: title.into(),
        state: "OPEN".into(),
        is_draft: false,
        head_ref_name: "fix/login".into(),
        base_ref_name: "main".into(),
        head_ref_oid: HEAD.into(),
        head_owner: "acme".into(),
        checks: Vec::new(),
        created_at: now,
        updated_at: now,
    }
}

/// `acme/app` on an in-process GitHub, with `pulls` open.
fn serve_github(app: &mut AppHarness, pulls: Vec<FakePullRequest>) -> Arc<FakeGitHub> {
    let github = FakeGitHub::new("github.com", vec!["acme/app".into()], pulls, Some(app.clock.clone()));
    let transport = github.clone();
    app.h.update(move |s, _| s.services.github.rebind_for_test(Arc::new(TestCredentials), transport));
    app.pump();
    github
}

fn start_chat(app: &mut AppHarness) -> String {
    app.send(PROMPT);
    app.wait_for_reply(PROMPT);
    app.try_wait_until(3_000, &|a| a.state().github_pr.current_loaded());
    app.advance_clock(400);
    app.state().open_chat_id().expect("an open chat").to_owned()
}

fn open_review(app: &mut AppHarness, mode: ReviewSubtab) {
    app.h.update(move |s, tx| s.show_environment_tools(TopBarToolTab::Review, Some(mode), None, tx));
    app.pump();
}

/// The names of the changed files the panel lists.
fn listed_files(app: &AppHarness) -> Vec<String> {
    let mut names: Vec<String> = app
        .h
        .elements()
        .into_iter()
        .filter(|e| !e.inert)
        .filter_map(|e| Some(e.path.rsplit('/').next()?.split_once("git-review-file:")?.1.replace("%2F", "/")))
        .collect();
    names.sort();
    names.dedup();
    names
}

fn diff_text(app: &AppHarness) -> String {
    app.state().git.diff.as_ref().map(|diff| diff.patch.clone()).unwrap_or_default()
}
