//! port-of: renderer/components/settings/chat-check-backs-settings.test.tsx
//!
//! Settings → Scheduled tasks → "While you're away" check-backs switch (1:1 by title), plus
//! desktop E2E for the composer Pull requests chip over an in-process fake GitHub and a chat
//! check-back firing into its chat. No real network: GitHub answers come from
//! `aiden_github::fake_server::FakeGitHub` bound through `rebind_for_test`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aiden_core::Clock as _;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};
use aiden_github::follow_through::wake_up_time::WakeUpWhen;

const CHECK_BACKS: &str = "Let chats check back later";
const KEEP_AWAKE: &str = "Keep this computer awake while Aiden works";

/// Index of the first live element showing `text` in tree (document) order.
fn position(app: &AppHarness, text: &str) -> usize {
    app.h
        .elements()
        .iter()
        .position(|e| !e.inert && (e.text.as_deref() == Some(text) || e.label.as_deref() == Some(text)))
        .unwrap_or_else(|| panic!("{text:?} is not on screen"))
}

/// Offscreen screenshot for review when `AIDEN_SNAP_DIR` is set; a no-op otherwise.
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.settle();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{name}.png"))));
    }
}

fn count_text(app: &AppHarness, text: &str) -> usize {
    app.h.elements().iter().filter(|e| !e.inert && e.text.as_deref() == Some(text)).count()
}

fn open_scheduled_tasks_settings(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::ScheduledTasks);
    app.wait_until("the check-backs switch", |a| a.role("switch", CHECK_BACKS).is_some());
}

fn saved_check_backs(app: &AppHarness) -> Option<aiden_json::Value> {
    let doc = read_json(&app.paths().user_data.join("settings.json"));
    doc.get("settings").and_then(|s| s.get("chatCheckBacks")).cloned()
}

/// ts: check-backs sit in a While you're away group after Background execution, on by default
#[test]
fn check_backs_sit_in_a_while_youre_away_group_after_background_execution_on_by_default() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled_tasks_settings(&mut app);

    assert!(app.has_state("switch", CHECK_BACKS, "checked"), "check-backs are on by default");
    let background = position(&app, "Background execution");
    let away = position(&app, "While you're away");
    let current = position(&app, "Current tasks");
    assert!(background < away, "While you're away follows Background execution");
    assert!(away < current, "Current tasks follows While you're away");
    assert!(app.has_text_containing("Turning this off cancels every pending check-back"));
    // One group holds both rows: keep awake first, then check-backs.
    app.wait_until("the keep-awake switch", |a| a.role("switch", KEEP_AWAKE).is_some());
    let keep_awake = position(&app, KEEP_AWAKE);
    let check_backs = position(&app, CHECK_BACKS);
    assert!(keep_awake < check_backs, "keep awake comes before check-backs");
    assert_eq!(count_text(&app, "While you're away"), 1);
    snap(&mut app, "scheduled-tasks-check-backs");
}

/// ts: turning check-backs off saves false, and on again saves true
#[test]
fn turning_check_backs_off_saves_false_and_on_again_saves_true() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled_tasks_settings(&mut app);

    app.click_role("switch", CHECK_BACKS);
    app.wait_until("check-backs off", |a| !a.has_state("switch", CHECK_BACKS, "checked"));
    assert_eq!(saved_check_backs(&app), Some(aiden_json::Value::Bool(false)));

    app.click_role("switch", CHECK_BACKS);
    app.wait_until("check-backs on", |a| a.has_state("switch", CHECK_BACKS, "checked"));
    // TS stores only `false`; turning it back on clears the key, which reads as on.
    assert_eq!(saved_check_backs(&app), None);
}

#[test]
fn turning_check_backs_off_cancels_pending_check_backs_and_survives_relaunch() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.send("Check the deploy later");
    app.wait_for_reply("Check the deploy later");
    let chat_id = app.state().transcript.chat_id.clone();
    let set =
        app.state().services.github.check_backs.set(&chat_id, WakeUpWhen::InMinutes(30), "Look at the deploy.", None);
    assert!(matches!(set, aiden_github::follow_through::check_backs::CheckBackOutcome::Ok(_)), "{set:?}");
    assert_eq!(app.state().services.github.check_backs.list(&chat_id).len(), 1);

    open_scheduled_tasks_settings(&mut app);
    app.click_role("switch", CHECK_BACKS);
    app.wait_until("check-backs off", |a| !a.has_state("switch", CHECK_BACKS, "checked"));
    assert!(app.state().services.github.check_backs.list(&chat_id).is_empty(), "off cancels every pending check-back");

    let mut app = app.relaunch();
    open_scheduled_tasks_settings(&mut app);
    assert!(!app.has_state("switch", CHECK_BACKS, "checked"), "the saved choice survives a relaunch");
}

#[test]
fn a_due_check_back_wakes_its_idle_chat_with_the_note() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.send("Remind me about the deploy");
    app.wait_for_reply("Remind me about the deploy");
    let chat_id = app.state().transcript.chat_id.clone();
    let before = message_count(&app, &chat_id);

    let set =
        app.state().services.github.check_backs.set(&chat_id, WakeUpWhen::InMinutes(1), "Look at the deploy.", None);
    assert!(matches!(set, aiden_github::follow_through::check_backs::CheckBackOutcome::Ok(_)), "{set:?}");
    let state = read_json(&app.paths().user_data.join("follow-through").join("state.json"));
    assert_eq!(state.get("checkBacks").and_then(|c| c.as_array()).map(Vec::len), Some(1), "the check-back is saved");

    app.advance_clock(61_000);
    app.state().services.github.rearm_check_backs();
    app.wait_until("the check-back note in its chat", |a| {
        a.state().services.github.check_backs.list(&chat_id).is_empty() && message_count(a, &chat_id) > before
    });
    let chat = app.state().services.chats.get(&chat_id).expect("read chat").expect("chat exists");
    let raw = serde_json::to_string(&aiden_json::Value::Object(chat)).expect("chat json");
    assert!(raw.contains("Look at the deploy."), "the note reaches the chat");
    assert!(raw.contains("\"notice\""), "the message carries its notice");
}

fn message_count(app: &AppHarness, chat_id: &str) -> usize {
    app.state()
        .services
        .chats
        .get(chat_id)
        .ok()
        .flatten()
        .and_then(|chat| chat.get("messages").and_then(|m| m.as_array()).map(Vec::len))
        .unwrap_or(0)
}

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

#[test]
fn composer_pull_requests_chip_shows_the_branch_pull_request_and_opens_its_popover() {
    let mut app = AppHarness::launch(Options::default().with_workspace("PR workspace"));
    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["init", "-q", "-b", "feature/pr-chip"]);
    git(&dir, &["remote", "add", "origin", "https://github.com/acme/widgets.git"]);
    git(
        &dir,
        &["-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid", "commit", "-q", "--allow-empty", "-m", "init"],
    );
    app.finish_lm_studio_onboarding();
    // The folder is a GitHub checkout before Aiden opens it (the Git probe caches per folder).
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
            head_ref_name: "feature/pr-chip".into(),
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

    app.wait_until("the Pull requests chip", |a| {
        a.role("button", "Pull requests for this chat").is_some()
            || a.starting_with("button", "Pull requests for this chat").is_some()
    });
    snap(&mut app, "composer-pr-chip");
    app.click_starting("button", "Pull requests for this chat");
    app.wait_until("the popover lists PR #7", |a| {
        a.has_text("Pull requests") && a.has_text_containing("Add the widget picker")
    });
    snap(&mut app, "composer-pr-popover");
    assert!(github.served_count() > 0, "the chip asked the fake GitHub, never the network");
}
