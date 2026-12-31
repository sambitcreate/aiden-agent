//! port-of: renderer/components/composer-context-bar.test.tsx
//!
//! The composer's workspace bar over real Git folders. GitHub answers come from the in-process
//! fake; a chip's "mode" is what the bar shows: the workspace chip only in the full setup strip.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aiden_core::Clock as _;
use aiden_desktop::github_pr::{PR_ANNOUNCEMENT_KEY, PR_CHIP_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, ComposerHost as _, PICKER_TRIGGER_KEY, SendMode, SubmittedDraft};
use aiden_github::chat_pull_requests::{ChatPullRequestRef, ChatPullRequestSource};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::fake_server::{FakeGitHub, FakePullRequest};

const BAR: &str = "Composer workspace bar";
const GITHUB: &str = "https://github.com/acme/app.git";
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
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

/// The app on a draft in a plain folder, or in a repository on `branch` with `remote`.
fn open(repository: Option<(&str, Option<&str>)>, changes: usize) -> (AppHarness, Arc<FakeGitHub>) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Project"));
    let dir = app.workspace_dir().to_path_buf();
    if let Some((branch, remote)) = repository {
        git(&dir, &["init", "-q", "-b", branch]);
        if let Some(remote) = remote {
            git(&dir, &["remote", "add", "origin", remote]);
        }
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        for i in 0..changes {
            std::fs::write(dir.join(format!("change-{i}.txt")), "new").expect("write a change");
        }
    }
    app.finish_lm_studio_onboarding();
    // The folder is a checkout before Aiden opens it (the Git probe caches per folder).
    let mut app = app.relaunch();
    let now = app.clock.now_ms();
    let github = FakeGitHub::new(
        "github.com",
        vec!["acme/app".into()],
        vec![FakePullRequest {
            repository: "acme/app".into(),
            number: 7,
            title: PROMPT.into(),
            state: "OPEN".into(),
            is_draft: false,
            head_ref_name: "fix/login".into(),
            base_ref_name: "main".into(),
            head_ref_oid: "0123456789abcdef0123456789abcdef01234567".into(),
            head_owner: "acme".into(),
            checks: vec![],
            created_at: now,
            updated_at: now,
        }],
        Some(app.clock.clone()),
    );
    let transport = github.clone();
    app.h.update(move |s, _| s.services.github.rebind_for_test(Arc::new(TestCredentials), transport));
    app.pump();
    (app, github)
}

fn start(app: &mut AppHarness) {
    app.send(PROMPT);
    app.wait_for_reply(PROMPT);
    settle(app);
}

/// Lets the bar's motion and the background PR reads finish.
fn settle(app: &mut AppHarness) {
    app.try_wait_until(3_000, &|a| a.state().github_pr.current_loaded());
    app.advance_clock(400);
}

fn chat_id(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("an open chat").to_owned()
}

fn link(app: &mut AppHarness) {
    let chat = chat_id(app);
    let pr = ChatPullRequestRef { host: "github.com".into(), repository: "acme/app".into(), number: 7 };
    let service = Arc::clone(&app.state().services.github.pr_service);
    service.link_existing(&chat, &pr, ChatPullRequestSource::Manual).expect("link the pull request");
    app.h.update(|s, _| aiden_desktop::github_pr::chat_links_changed(s));
}

fn bar(app: &AppHarness) -> bool {
    app.role("group", BAR).is_some()
}

fn workspace_chip(app: &AppHarness) -> bool {
    app.h.by_key(PICKER_TRIGGER_KEY).is_some()
}

fn pr_chip(app: &AppHarness) -> bool {
    app.starting_with("button", "Pull requests for this chat").is_some()
}

fn announced(app: &AppHarness) -> String {
    let inside = format!("{PR_ANNOUNCEMENT_KEY}/");
    let texts = app.h.elements().into_iter().filter(|e| !e.inert && e.path.contains(&inside));
    texts.filter_map(|e| e.text).collect()
}

fn blur(app: &AppHarness) -> f32 {
    app.h.by_key("composer-context-content").map_or(0.0, |n| n.info.backdrop_blur)
}

/// Starts the chat without touching the focus, as a send from elsewhere does.
fn start_keeping_focus(app: &mut AppHarness) {
    app.h.update(|s, _| {
        let draft = SubmittedDraft::text_only(PROMPT);
        s.send(draft, SendMode::Send).expect("the message is sent");
    });
    app.wait_until("the summary bar", |a| a.state().composer_snap.has_messages && !workspace_chip(a));
    app.advance_clock(400);
}

/// ts: a plain folder draft shows the workspace only: no Local label and no PR chip
#[test]
fn a_plain_folder_draft_shows_the_workspace_only_no_local_label_and_no_pr_chip() {
    let (app, github) = open(None, 0);
    assert!(bar(&app) && workspace_chip(&app));
    assert!(!app.has_text("Local"));
    assert!(!pr_chip(&app));
    assert_eq!(github.served_count(), 0, "a draft reads no PR state");
}

/// ts: a git draft shows the branch with its uncommitted change count
#[test]
fn a_git_draft_shows_the_branch_with_its_uncommitted_change_count() {
    let (app, _github) = open(Some(("main", Some(GITHUB))), 3);
    assert!(app.button("main, 3 uncommitted changes").is_some());
    assert!(!pr_chip(&app));
}

/// ts: a clean git draft shows the branch without a change count
#[test]
fn a_clean_git_draft_shows_the_branch_without_a_change_count() {
    let (app, _github) = open(Some(("main", Some(GITHUB))), 0);
    assert!(app.button("main").is_some());
}

/// ts: a paired Mac's machine picker replaces nothing and shows on the draft
#[test]
fn a_paired_macs_machine_picker_replaces_nothing_and_shows_on_the_draft() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = crate::peers_remote_new_chat::launch("Studio project");
    let mut mac_a = crate::peers_remote_new_chat::launch("Laptop project");
    assert!(mac_a.starting_with("button", "Runs on ").is_none());
    crate::peers_remote_new_chat::new_chat_on_mac_b(&mut mac_a, &mut mac_b);
    mac_a.h.update(|s, _| s.new_chat(None));
    mac_a.wait_until("the machine picker", |a| a.starting_with("button", "Runs on ").is_some());
    assert!(workspace_chip(&mac_a), "the workspace chip stays beside it");
}

/// ts: after the first message a GitHub repo with a linked PR collapses to branch and PR
#[test]
fn after_the_first_message_a_github_repo_with_a_linked_pr_collapses_to_branch_and_pr() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    start(&mut app);
    link(&mut app);
    // Leave the chat and open it again: it now opens with its pull request.
    let chat = chat_id(&app);
    app.h.update(|s, _| s.new_chat(None));
    app.wait_until("a draft", |a| a.state().open_chat_id().is_none());
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &chat, tx));
    app.wait_until("the PR chip", pr_chip);
    settle(&mut app);
    assert!(bar(&app));
    assert!(!workspace_chip(&app), "the window header already names the workspace");
    assert!(app.button("main").is_some());
    assert_eq!(announced(&app), "", "opening a chat whose PR chip qualifies announces nothing");
}

/// ts: after the first message a repository with nothing to open shows the branch only
#[test]
fn after_the_first_message_a_repository_with_nothing_to_open_shows_the_branch_only() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    start(&mut app);
    assert!(bar(&app) && !workspace_chip(&app));
    assert!(app.button("main").is_some());
    assert!(!pr_chip(&app));
}

/// ts: after the first message a repository without a GitHub remote never shows the PR chip
#[test]
fn after_the_first_message_a_repository_without_a_github_remote_never_shows_the_pr_chip() {
    let (mut app, github) = open(Some(("fix/login", None)), 0);
    start(&mut app);
    assert!(!pr_chip(&app));
    assert_eq!(github.served_count(), 0);
}

/// ts: after the first message a plain folder hides the bar
#[test]
fn after_the_first_message_a_plain_folder_hides_the_bar() {
    let (mut app, _github) = open(None, 0);
    start(&mut app);
    assert!(!bar(&app));
    assert_eq!(blur(&app), 0.0, "a collapsed bar blurs nothing");
}

/// ts: visible composer context bar uses the opaque sidebar-canvas surface without backdrop blur
/// rust-only: a case main had until v0.75.0, "visible composer context bar keeps backdrop-blur-md in full and summary modes"
#[test]
fn visible_composer_context_bar_keeps_backdrop_blur_md_in_full_and_summary_modes() {
    // Owner Q1 / W1-3 documented macOS Metal performance deviation: persistent `.backdrop_blur()`
    // on `composer-context-content` disables `CAMetalLayer.framebufferOnly` and pins AGX blit
    // slabs, so Rune renders an opaque semantic surface mix (`opaque_over(p.context_bar,
    // p.window_base)`) with `backdrop_blur == 0.0` in both full and summary modes.
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    assert!(workspace_chip(&app));
    assert_eq!(blur(&app), 0.0, "persistent composer-context-content blur removed (Owner Q1 / W1-3)");
    let full_fill = app.h.by_key("composer-context-content").map(|n| n.info.fill);
    assert!(full_fill.is_some_and(|c| c.a >= 0.99), "expected opaque fill in full mode, got {full_fill:?}");
    start(&mut app);
    assert!(bar(&app) && !workspace_chip(&app));
    assert_eq!(blur(&app), 0.0, "persistent composer-context-content blur removed in summary mode");
    let summary_fill = app.h.by_key("composer-context-content").map(|n| n.info.fill);
    assert!(summary_fill.is_some_and(|c| c.a >= 0.99), "expected opaque fill in summary mode, got {summary_fill:?}");
}

/// ts: focus on a chip that leaves with the first message returns to the composer input
#[test]
fn focus_on_a_chip_that_leaves_with_the_first_message_returns_to_the_composer_input() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    app.h.focus(PICKER_TRIGGER_KEY);
    assert!(app.h.focused().is_some_and(|key| key.ends_with(PICKER_TRIGGER_KEY)));
    start_keeping_focus(&mut app);
    assert!(app.h.focused().is_some_and(|key| key.ends_with(COMPOSER_INPUT_KEY)), "{:?}", app.h.focused());
}

/// ts: the changes count follows Git status after the branch menu has been opened and closed
#[test]
fn the_changes_count_follows_git_status_after_the_branch_menu_has_been_opened_and_closed() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 3);
    app.click_button("main, 3 uncommitted changes");
    app.wait_until("the branch menu", |a| a.state().workspace_folder.branch_menu_open);
    app.press("Escape");
    app.wait_until("the menu closed", |a| !a.state().workspace_folder.branch_menu_open);
    // The working tree is committed; the closed menu's branches read is now stale.
    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "changes"]);
    // Past the second that one Git status read stands for, the repository watcher reports the commit.
    app.advance_clock(1_100);
    app.h.update(|s, _| {
        let workspace = s.composer_snap.active_workspace_id.clone().expect("the draft's workspace");
        s.git_changed(&workspace);
    });
    app.wait_until("the trigger without a count", |a| a.button("main").is_some());
    assert!(app.starting_with("button", "main, ").is_none());
}

/// ts: a never-pushed feature branch on a self-hosted remote offers the PR chip
#[test]
fn a_never_pushed_feature_branch_on_a_self_hosted_remote_offers_the_pr_chip() {
    let (mut app, _github) = open(Some(("fix/login", Some("https://git.example.com/acme/app.git"))), 0);
    start(&mut app);
    assert!(pr_chip(&app), "linking an existing PR stays reachable");
}

/// ts: a known non-GitHub forge never shows the PR chip
#[test]
fn a_known_non_github_forge_never_shows_the_pr_chip() {
    let (mut app, _github) = open(Some(("fix/login", Some("https://gitlab.com/acme/app.git"))), 0);
    start(&mut app);
    assert!(!pr_chip(&app));
}

/// ts: the default branch with nothing linked shows no PR chip
#[test]
fn the_default_branch_with_nothing_linked_shows_no_pr_chip() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&dir, &["config", "branch.main.remote", "origin"]);
    git(&dir, &["config", "branch.main.merge", "refs/heads/main"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
    app.h.update(|s, _| s.refresh_workspace_git_probe());
    start(&mut app);
    assert!(!pr_chip(&app));
}

/// ts: a PR chip that appears mid-chat is announced with its label
#[test]
fn a_pr_chip_that_appears_mid_chat_is_announced_with_its_label() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    start(&mut app);
    assert!(!pr_chip(&app));
    assert_eq!(announced(&app), "");
    link(&mut app);
    app.wait_until("the PR chip", pr_chip);
    assert_eq!(announced(&app), "1 open · 1 linked available");
    assert!(!app.h.focused().is_some_and(|key| key.ends_with(PR_CHIP_KEY)), "the chip takes no focus");
}

/// ts: focus the user moved off the strip stays put when chips change
#[test]
fn focus_the_user_moved_off_the_strip_stays_put_when_chips_change() {
    let (mut app, _github) = open(Some(("main", Some(GITHUB))), 0);
    app.h.focus(PICKER_TRIGGER_KEY);
    app.h.update(|_, tx| tx.blur());
    app.pump();
    assert_eq!(app.h.focused(), None);
    start_keeping_focus(&mut app);
    assert_eq!(app.h.focused(), None, "focus is not pulled into the composer");
}
