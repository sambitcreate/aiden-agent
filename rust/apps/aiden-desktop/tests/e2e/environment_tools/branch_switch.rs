//! Switching to a branch and creating one leave the window free while Git works
//! (`git:checkout` and `git:createBranch` are asynchronous in main/handlers/workspaces.ts). A
//! `post-checkout` hook holds Git here, as a large repository would.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::environment_ui::{BRANCH_SEARCH_KEY, QV_CARD_ENV_KEY, QV_ROW_BRANCH_KEY};
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY};

/// Git's checkouts in one repository, held until [`Self::release`].
pub struct HeldCheckout {
    held: PathBuf,
}

impl HeldCheckout {
    /// Every checkout in `repository` waits, twenty seconds at most.
    pub fn in_repository(repository: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let held = repository.join(".git/held");
        std::fs::write(&held, "").unwrap();
        let hooks = repository.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        let wait = "#!/bin/sh\necho $$ > \"$(git rev-parse --git-dir)/hook\"\nn=0\nwhile [ -e \"$(git rev-parse --git-dir)/held\" ] && [ $n -lt 400 ]; do sleep 0.05; n=$((n+1)); done\n";
        std::fs::write(&hook, wait).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { held }
    }

    pub fn release(&self) {
        std::fs::remove_file(&self.held).unwrap();
    }

    fn hold_again(&self) {
        std::fs::write(&self.held, "").unwrap();
    }
}

fn git(repository: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let output = Command::new("git").arg("-C").arg(repository).args(identity).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn busy(app: &AppHarness) -> bool {
    app.state().environment_ui.git_busy
}

/// Types a letter into the composer, which must take it while Git is held.
fn the_window_answers(app: &mut AppHarness, letter: &str) {
    let before = app.state().composer.edit.text.clone();
    app.click_key(aiden_feature_composer::COMPOSER_INPUT_KEY);
    app.type_text(letter);
    assert_eq!(app.state().composer.edit.text, format!("{before}{letter}"));
    assert!(busy(app), "Git still works");
}

/// The repository's own workspace, with a branch `other` and checkouts held.
fn launch() -> (AppHarness, PathBuf, HeldCheckout) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let repository = app.workspace_dir().to_path_buf();
    git(&repository, &["init", "-b", "main"]);
    git(&repository, &["commit", "--allow-empty", "-m", "Fixture"]);
    git(&repository, &["branch", "other"]);
    let checkouts = HeldCheckout::in_repository(&repository);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 800.0));
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    (app, repository, checkouts)
}

/// `git:checkout` is an operation of its workspace (main/handlers/workspaces.ts:396-400), which a
/// change of access stops first (workspace-application-service.ts:467).
#[test]
fn turning_access_off_stops_a_branch_switch_that_still_runs() {
    let (mut app, repository, _checkouts) = launch();
    let hook = repository.join(".git/hook");
    app.h.update(|s, _| s.checkout_branch("other"));
    app.wait_until("Git's hook", |_| std::fs::read_to_string(&hook).is_ok_and(|pid| pid.ends_with('\n')));
    let shell = std::fs::read_to_string(&hook).unwrap();
    let off = aiden_json::json!({ "permission": "none" });
    app.state()
        .workspace_changes
        .service
        .update(E2E_WORKSPACE_ID, &off, Default::default())
        .expect("the access is saved");
    let alive = Command::new("ps").args(["-p", shell.trim()]).output().unwrap().status.success();
    assert!(!alive, "Git went on in a workspace that is off");
    app.wait_until("the switch to end", |a| !busy(a));
}

#[test]
fn the_window_answers_while_git_switches_or_creates_a_branch() {
    let (mut app, repository, checkouts) = launch();
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("Quick View's button", |a| a.h.by_key(QUICK_VIEW_TOGGLE_KEY).is_some());
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.click_key(QV_CARD_ENV_KEY);

    app.click_key(QV_ROW_BRANCH_KEY);
    app.click_role("option", "other");
    assert!(busy(&app));
    // A second choice while the first one runs starts nothing.
    app.h.update(|s, _| s.create_and_checkout_branch("never"));
    the_window_answers(&mut app, "a");
    checkouts.release();
    app.wait_until("the switch to end", |a| !busy(a));
    let shown = |a: &AppHarness, name: &str| {
        a.h.by_key(QV_ROW_BRANCH_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref() == Some(name)
    };
    app.wait_until("the new branch on screen", |a| shown(a, "Branch other"));
    assert!(!app.state().environment_ui.branch_picker_open);
    assert_eq!(git(&repository, &["branch", "--show-current"]), "other");
    assert_eq!(git(&repository, &["branch", "--list", "never"]), "");

    checkouts.hold_again();
    app.click_key(QV_ROW_BRANCH_KEY);
    app.fill(BRANCH_SEARCH_KEY, "fresh");
    app.press("Enter");
    app.press("Enter");
    assert!(busy(&app));
    the_window_answers(&mut app, "b");
    checkouts.release();
    app.wait_until("the new branch", |a| !busy(a) && shown(a, "Branch fresh"));
    assert!(!app.state().environment_ui.create_branch_open);
    assert_eq!(git(&repository, &["branch", "--show-current"]), "fresh");

    // A refusal is a toast, and the picker is free again.
    app.h.update(|s, _| s.create_and_checkout_branch("other"));
    app.wait_until("Git's refusal", |a| !busy(a) && !a.state().live_toasts().is_empty());
    assert_eq!(git(&repository, &["branch", "--show-current"]), "fresh");
}

/// What the person types into the picker of the workspace they went to meanwhile stays.
#[test]
fn a_switch_that_ends_in_another_workspace_leaves_that_ones_picker_alone() {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_workspace("Second");
    let mut app = AppHarness::launch(options);
    let repository = app.workspace_dir().to_path_buf();
    git(&repository, &["init", "-b", "main"]);
    git(&repository, &["commit", "--allow-empty", "-m", "Fixture"]);
    let checkouts = HeldCheckout::in_repository(&repository);
    app.finish_lm_studio_onboarding();
    app.with_app(|s| s.enter_workspace(E2E_WORKSPACE_ID));
    app.pump();
    app.with_app(|s| s.create_and_checkout_branch("fresh"));
    assert!(busy(&app));
    app.with_app(|s| {
        s.enter_workspace(&format!("{E2E_WORKSPACE_ID}-2"));
        s.environment_ui.branch_picker_open = true;
        s.environment_ui.branch_search = rune::TextEdit::new("typed here");
    });
    checkouts.release();
    app.wait_until("the switch to end", |a| !busy(a));
    assert_eq!(git(&repository, &["branch", "--show-current"]), "fresh");
    assert!(app.state().environment_ui.branch_picker_open);
    assert_eq!(app.state().environment_ui.branch_search.text, "typed here");
}
