//! rust-only: a managed worktree in a repository whose Git takes its time (a large checkout, a slow
//! disk). In main Git runs in another process than the page (`git:createWorktree`,
//! `git:deleteManagedWorktree`, `workspace-worktree-application-service.ts`), so the window goes on
//! for whoever asked: the person here, or a paired phone. No real network or Keychain.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::environment_ui::{NEW_WORKTREE_NAME_KEY, WORKTREE_CREATE_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::AppHarness;
use aiden_git::executable::{ExecPlatform, GitExecutableResolver};
use aiden_git::service::{GitService, GitServiceOptions};
use aiden_json::json;

use crate::remote_restart_and_media::{Phone, launch_and_pair, text};

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=Aiden E2E", "-c", "user.email=e2e@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A repository whose Git waits before a command while this holds it. It gives up after 20 s, so a
/// window that Git holds fails its test instead of hanging it.
struct SlowGit {
    folder: PathBuf,
}

impl SlowGit {
    /// The checkout of a new worktree.
    const CHECKOUT: &'static str = "worktree add";
    /// What a removal asks first: whether anything in the worktree would be lost.
    const LOOK: &'static str = "--ignored=matching";

    fn in_repository(app: &mut AppHarness) -> Self {
        let repository = app.workspace_dir().to_path_buf();
        git(&repository, &["init", "-q", "-b", "main"]);
        std::fs::write(repository.join("README.md"), "# Slow\n").expect("a file");
        git(&repository, &["add", "-A"]);
        git(&repository, &["commit", "-q", "-m", "Initial commit"]);
        let folder = repository.join(".git").join("slow");
        std::fs::create_dir_all(&folder).expect("a folder for the slow Git");
        let program = folder.join("git");
        let at = folder.display();
        let script = format!(
            "#!/bin/sh\ntries=0\nwhile [ -e '{at}/hold' ] && [ $tries -lt 400 ]; do\n  \
             case \" $* \" in *\" $(cat '{at}/hold') \"*) ;; *) break ;; esac\n  : > '{at}/waiting'\n  \
             tries=$((tries + 1))\n  sleep 0.05\ndone\nexec git \"$@\"\n"
        );
        std::fs::write(&program, script).expect("the slow Git");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("a program");
        app.h.update(|s, _| {
            let clock = std::sync::Arc::clone(&s.env.clock);
            let slow = GitService::new(GitServiceOptions {
                git_binary: Some(program.to_string_lossy().into_owned()),
                max_buffer_bytes: None,
                read_timeout_ms: None,
                env: aiden_core::EnvSnapshot::from_pairs(s.env.child_env.iter().cloned()),
                platform: if cfg!(target_os = "macos") { ExecPlatform::Darwin } else { ExecPlatform::Linux },
                clock: std::sync::Arc::clone(&clock),
                resolver: std::sync::Arc::new(GitExecutableResolver::system(clock)),
            });
            s.services.git = std::sync::Arc::new(aiden_worktrees::git_remover::with_native_remover(slow));
        });
        Self { folder }
    }

    fn hold(&self, command: &str) {
        let _ = std::fs::remove_file(self.folder.join("waiting"));
        let next = self.folder.join("next");
        std::fs::write(&next, command).expect("the command to hold");
        std::fs::rename(next, self.folder.join("hold")).expect("Git is held");
    }

    fn waiting(&self) -> bool {
        self.folder.join("waiting").exists()
    }

    fn release(&self) {
        std::fs::remove_file(self.folder.join("hold")).expect("Git goes on");
    }
}

/// The person writes in the composer while Git is held.
fn writes_meanwhile(app: &mut AppHarness, note: &str) {
    app.fill(COMPOSER_INPUT_KEY, note);
    assert_eq!(app.state().composer.edit.text, note, "the window takes what the person types");
}

fn managed(app: &AppHarness) -> Option<(String, PathBuf)> {
    let row = app.state().workspaces.iter().find(|workspace| workspace.managed_worktree)?;
    Some((row.id.clone(), PathBuf::from(row.folder_path.clone()?)))
}

#[test]
fn the_window_goes_on_while_git_makes_and_removes_a_phones_worktree() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let slow = SlowGit::in_repository(&mut app);
    let ask = |phone: &Phone, request: Box<dyn FnOnce(Phone) -> (u16, String) + Send>| {
        let phone = phone.clone();
        std::thread::spawn(move || request(phone))
    };

    slow.hold(SlowGit::CHECKOUT);
    let make = format!("/workspaces/{}/git/worktrees", phone.workspace());
    let body = json!({ "branch": "feature/phone", "name": "Phone fix", "confirmedForeground": true });
    let made = ask(
        &phone,
        Box::new(move |phone| {
            let (status, made) = phone.post(&make, "slow-worktree-key-001", &body);
            (status, aiden_json::to_string(&made))
        }),
    );
    app.wait_until("Git is checking out", |_| slow.waiting());
    writes_meanwhile(&mut app, "While it is made");
    assert!(!made.is_finished() && managed(&app).is_none(), "the worktree is still being made");
    slow.release();
    app.wait_until("the worktree in the window", |app| made.is_finished() && managed(app).is_some());
    let (status, made) = made.join().expect("the request ends");
    assert!(status == 202 && made.contains("succeeded"), "{status}: {made}");

    let (id, checkout) = managed(&app).expect("the worktree");
    let listed = phone.listed("/workspaces", "workspaces");
    let revision =
        listed.iter().find(|workspace| text(workspace, "id") == id).map(|workspace| text(workspace, "revision"));
    let revision = revision.expect("the worktree on the phone").to_owned();
    slow.hold(SlowGit::LOOK);
    let removed = ask(
        &phone,
        Box::new(move |phone| {
            let headers = [("idempotency-key", "slow-worktree-key-002"), ("if-match", revision.as_str())];
            let body = json!({ "confirmedForeground": true });
            let (status, body) =
                phone.send("DELETE", &format!("/workspaces/{id}/git/managed-worktree"), &headers, Some(&body));
            (status, String::from_utf8_lossy(&body).into_owned())
        }),
    );
    app.wait_until("Git is looking at the checkout", |_| slow.waiting());
    writes_meanwhile(&mut app, "While it is removed");
    assert!(!removed.is_finished() && checkout.exists(), "the worktree is still being removed");
    slow.release();
    app.wait_until("the worktree leaves the window", |app| removed.is_finished() && managed(app).is_none());
    let (status, removed) = removed.join().expect("the request ends");
    assert_eq!(status, 202, "{removed}");
    assert!(!checkout.exists());
    assert_eq!(app.state().composer.edit.text, "While it is removed");
}

#[test]
fn the_window_goes_on_while_git_makes_and_removes_its_own_worktree() {
    let mut app = AppHarness::launch(aiden_e2e::Options::default().with_workspace("Slow repository"));
    let slow = SlowGit::in_repository(&mut app);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 800.0));
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();

    crate::worktree_dialog::open_environment_branch_picker(&mut app);
    app.click_key("branch-option-create-worktree");
    app.wait_until("the worktree form", |app| app.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());
    app.fill(NEW_WORKTREE_NAME_KEY, "feature/window");
    slow.hold(SlowGit::CHECKOUT);
    app.click_key(WORKTREE_CREATE_KEY);
    app.wait_until("Git is checking out", |_| slow.waiting());
    app.wait_until("the form says so", |app| app.has_text("Creating workspace\u{2026}"));
    assert!(managed(&app).is_none(), "the worktree is still being made");
    writes_meanwhile(&mut app, "While it is made");
    slow.release();
    app.wait_until("the worktree in the window", |app| managed(app).is_some());

    let (id, checkout) = managed(&app).expect("the worktree");
    let name = app.state().workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone()).expect("its name");
    let actions = format!("Actions for {name}, feature/window");
    let (x, y) = app.button(&actions).expect("the worktree's menu button").center();
    app.h.rt.pointer_move(x, y);
    app.pump();
    app.click_button(&actions);
    app.click_role("menuitem", "Delete worktree\u{2026}");
    app.wait_until("the confirmation", |app| app.button("Delete worktree").is_some());
    slow.hold(SlowGit::LOOK);
    app.click_button("Delete worktree");
    app.wait_until("Git is looking at the checkout", |_| slow.waiting());
    app.wait_until("the confirmation says so", |app| app.has_text("Deleting\u{2026}"));
    assert!(checkout.exists() && managed(&app).is_some(), "the worktree is still being removed");
    slow.release();
    app.wait_until("the worktree leaves the window", |app| managed(app).is_none());
    assert!(!checkout.exists());
}
