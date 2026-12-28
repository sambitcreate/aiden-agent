//! rust-only: what makes a followed pull request look again soon in the real app besides the
//! network coming back: a push from the Push dialog (`pullRequestBranchPushed`), a command of the
//! agent that may have changed it (`finished` of `runCommandLeftovers`, `follow-through-main.ts`),
//! the window coming to the front, a wake-up and an unlock (`main/index.ts:4035-4042`, where a due
//! check-back fires too). GitHub is the fake server; the push
//! goes to a bare repository on disk behind an ssh command that is a local script.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use aiden_desktop::app::{AppEvent, UiEvent};
use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_desktop::git_review_ui::{PUSH_CONFIRM_KEY, REVIEW_PUSH_KEY};
use aiden_desktop::online_signal::{PeerWakeWatcher, WakeReading};
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_github::chat_pull_requests::ChatPullRequestAvailability;
use aiden_github::follow_through::check_backs::CheckBackOutcome;
use aiden_github::follow_through::wake_up_time::WakeUpWhen;
use aiden_json::{Value, json};

use super::{following_a_pull_request, git, pending_nudges};

/// Points the workspace's `origin` at GitHub over ssh, where "ssh" is a script that runs git's
/// server side on a bare repository in the profile. Nothing leaves the computer.
fn origin_on_disk(app: &AppHarness) -> std::path::PathBuf {
    let workspace = app.workspace_dir().to_path_buf();
    let remote = app.root().join("widgets.git");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let ssh = app.root().join("fake-ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\ncase \"$2\" in\n  git-receive-pack*) exec git receive-pack '{0}' ;;\n  \
             git-upload-pack*) exec git upload-pack '{0}' ;;\nesac\nexit 1\n",
            remote.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&workspace, &["config", "ssh.variant", "simple"]);
    git(&workspace, &["config", "core.sshCommand", &format!("'{}'", ssh.display())]);
    git(&workspace, &["remote", "set-url", "origin", "git@github.com:Acme/Widgets.git"]);
    remote
}

fn run(app: &mut AppHarness, prompt: &str, command: &str, reply: &str) {
    let Value::Object(arguments) = json!({ "command": command, "description": "Runs a command" }) else {
        unreachable!("an object")
    };
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: reply.to_owned(),
        })
        .expect("enqueue the command");
    app.send(prompt);
    app.wait_for_reply(reply);
    assert_eq!(scenario.state().issued_tool_names, ["run_command"], "the command ran");
}

/// rust-only: a push from the Push dialog names the GitHub repository it went to, so the followed
/// pull request looks again and the dialog can look for one on the pushed branch.
#[test]
fn a_push_from_the_window_asks_the_repositorys_followed_pull_requests_to_look_again() {
    let mut app = following_a_pull_request();
    let remote = origin_on_disk(&app);
    app.h.update(|s, _| {
        s.environment_ui.tools_open = true;
        s.environment_ui.active_tab = EnvironmentTab::Review;
        if !s.environment_ui.open_tabs.contains(&EnvironmentTab::Review) {
            s.environment_ui.open_tabs.push(EnvironmentTab::Review);
        }
        s.git_review_refresh();
        s.git_refresh_capability();
    });
    app.pump();
    app.wait_until("an allowed push", |a| {
        a.state().git.capability.as_ref().is_some_and(|capability| capability.allowed)
    });
    app.click_key(REVIEW_PUSH_KEY);
    assert_eq!(pending_nudges(&app), 0, "nothing was pushed yet");
    app.h.click(PUSH_CONFIRM_KEY);
    app.pump();
    app.wait_until("the push to finish", |a| a.state().git.pushed.is_some() || a.state().git.push_error.is_some());
    assert_eq!(app.state().git.push_error, None);
    assert_eq!(pending_nudges(&app), 1, "the followed pull request looks again soon");
    assert!(head_of(&remote, "refs/heads/feature/online").is_some(), "the branch arrived");

    app.wait_until("the look for a pull request on the pushed branch", |a| {
        a.state().git.pushed.as_ref().is_some_and(|pushed| !pushed.detecting)
    });
    let pushed = app.state().git.pushed.as_ref().expect("still open");
    assert_eq!(pushed.result.pull_request_repository.as_deref(), Some("github.com/acme/widgets"));
    assert_eq!(
        pushed.detect.as_ref().map(|detect| detect.availability),
        Some(ChatPullRequestAvailability::Ready),
        "GitHub was asked about the repository that was pushed to: {:?}",
        pushed.detect
    );
}

fn head_of(repository: &Path, reference: &str) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(["rev-parse", "--verify", "--quiet", reference])
        .output()
        .expect("run git");
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// rust-only: only a command that may change a pull request asks its chat's follows to look again,
/// however it ended (a cancelled push may still have landed).
#[test]
fn a_push_by_the_agent_asks_the_chats_followed_pull_requests_to_look_again() {
    let mut app = following_a_pull_request();
    run(&mut app, "List the files", "ls", "Listed the files.");
    assert_eq!(pending_nudges(&app), 0, "listing files changes no pull request");
    // The destination does not exist, so git stops before it sends anything.
    run(&mut app, "Push the branch", "git push ./no-such-repository HEAD", "Tried to push.");
    assert_eq!(pending_nudges(&app), 1, "a push may have changed the pull request");
}

/// rust-only: back in front, followed pull requests may have moved while nobody looked.
#[test]
fn a_window_that_comes_to_the_front_asks_followed_pull_requests_to_look_again() {
    let mut app = following_a_pull_request();
    app.h.rt.window_focus(false);
    app.pump();
    assert_eq!(pending_nudges(&app), 0, "leaving the window asks nothing");
    app.h.rt.window_focus(true);
    app.pump();
    app.wait_until("the followed pull request is nudged", |a| pending_nudges(a) == 1);
}

/// rust-only: awake again, with the window in front all the time, followed pull requests may have
/// moved meanwhile.
#[test]
fn a_computer_that_wakes_up_asks_followed_pull_requests_to_look_again() {
    let mut app = following_a_pull_request();
    assert_eq!(pending_nudges(&app), 0);
    app.state().services.ui.send(UiEvent::App(AppEvent::PeerWake));
    app.pump();
    app.wait_until("the followed pull request is nudged", |a| pending_nudges(a) == 1);
}

/// rust-only: an unlock without a sleep counts as a wake-up: the followed pull request looks again
/// and a check-back that came due behind the lock fires, not up to an hour later.
#[test]
fn an_unlocked_screen_asks_followed_pull_requests_and_fires_a_due_check_back() {
    let mut app = following_a_pull_request();
    let chat_id = app.state().transcript.chat_id.clone();
    let check_backs = app.state().services.github.check_backs.clone();
    let set = check_backs.set(&chat_id, WakeUpWhen::InMinutes(1), "Look at the deploy.", None);
    assert!(matches!(set, CheckBackOutcome::Ok(_)), "{set:?}");

    let mut watcher = PeerWakeWatcher::new(app.state().services.ui.clone());
    let reading = |seconds: i64, locked: bool| WakeReading {
        wall_ms: seconds * 1_000,
        mono_ms: seconds * 1_000,
        fingerprint: None,
        locked,
    };
    assert!(watcher.report(reading(0, false)));
    assert!(watcher.report(reading(15, true)), "locked");
    // While the Mac slept only the wall clock went on: the timer still has its minute to run.
    let due = aiden_core::Clock::now_ms(&*app.clock) + 61_000;
    app.clock.set_now_ms(due);
    app.pump();
    assert_eq!(pending_nudges(&app), 0, "nobody came back yet");
    assert_eq!(check_backs.list(&chat_id).len(), 1, "due, but its timer has not run");

    assert!(watcher.report(reading(30, false)), "unlocked");
    app.wait_until("the followed pull request is nudged", |a| pending_nudges(a) == 1);
    app.wait_until("the check-back has fired", |_| check_backs.list(&chat_id).is_empty());
    let note = |a: &AppHarness| {
        let chat = a.state().services.chats.get(&chat_id).ok().flatten();
        chat.is_some_and(|chat| aiden_json::to_string(&chat.into()).contains("Look at the deploy."))
    };
    app.wait_until("its note is in the chat", note);
}
