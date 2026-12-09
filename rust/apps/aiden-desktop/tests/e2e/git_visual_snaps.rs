//! Rust-only visual artefacts (no TS spec): the Commit and Push dialogs over Environment →
//! Review and the composer's Work in / Start from worktree menu, drawn by the real app offscreen.
//! Each case asserts the surface is open; with `AIDEN_SNAP_DIR` set it also writes a PNG for the
//! side-by-side comparison with `git-commit-dialog.tsx`, `git-push-dialog.tsx` and the composer
//! branch control.

use std::path::Path;
use std::process::Command;

use aiden_desktop::git_review_ui::{COMMIT_CONFIRM_KEY, COMMIT_DIALOG_KEY, COMMIT_MESSAGE_KEY, PUSH_DIALOG_KEY};
use aiden_desktop::git_review_ui::{REVIEW_COMMIT_KEY, REVIEW_FILE_ROW_PREFIX, REVIEW_PUSH_KEY};
use aiden_e2e::{AppHarness, Options};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    git(&ws, &["commit", "--allow-empty", "-m", "Fixture"]);
    std::fs::write(ws.join("reviewed.txt"), "reviewed contents\n").unwrap();
    app.resize((1280.0, 800.0));
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.sync();
    });
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    app
}

fn settle(app: &mut AppHarness) {
    for _ in 0..200 {
        app.pump();
    }
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

fn open_review(app: &mut AppHarness) {
    app.h.update(|s, _| {
        s.environment_ui.tools_open = true;
        s.environment_ui.active_tab = aiden_desktop::environment_ui::EnvironmentTab::Review;
        if !s.environment_ui.open_tabs.contains(&aiden_desktop::environment_ui::EnvironmentTab::Review) {
            s.environment_ui.open_tabs.push(aiden_desktop::environment_ui::EnvironmentTab::Review);
        }
        s.git_review_refresh();
    });
    app.pump();
    app.wait_until("the reviewed file list", |app| {
        app.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt")).is_some()
    });
}

/// The Commit dialog and then the Push dialog, opened from Review.
#[test]
fn commit_and_push_dialogs_snapshot_for_visual_review() {
    let mut app = launched();
    let root = app.root().to_path_buf();
    let remote = root.join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    assert!(
        Command::new("git").arg("-C").arg(&remote).args(["init", "--bare", "-b", "main"]).status().unwrap().success()
    );
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["remote", "add", "origin", remote.to_str().unwrap()]);
    open_review(&mut app);

    app.click_key(REVIEW_COMMIT_KEY);
    app.wait_until("the Commit dialog", |a| a.h.by_key(COMMIT_DIALOG_KEY).is_some());
    app.fill(COMMIT_MESSAGE_KEY, "Describe the reviewed change");
    settle(&mut app);
    snap(&mut app, "git-commit-dialog.png");
    app.h.click(COMMIT_CONFIRM_KEY);
    app.pump();
    app.wait_until("the commit to land", |a| {
        !a.state().git.commit_dialog.open
            && a.state().git.review.as_ref().is_some_and(|review| review.summary.file_count == 0)
    });

    app.h.update(|s, _| s.git_refresh_capability());
    app.pump();
    app.wait_until("an allowed push", |a| a.state().git.capability.as_ref().is_some_and(|c| c.allowed));
    app.click_key(REVIEW_PUSH_KEY);
    app.wait_until("the Push dialog", |a| a.h.by_key(PUSH_DIALOG_KEY).is_some());
    settle(&mut app);
    snap(&mut app, "git-push-dialog.png");
    app.press("Escape");
    app.wait_until("the Push dialog to close", |a| a.h.by_key(PUSH_DIALOG_KEY).is_none());
    settle(&mut app);
    snap(&mut app, "git-review-panel.png");
}

/// The composer's branch menu with New worktree chosen (Work in / Start from / Branch name).
#[test]
fn composer_worktree_rows_snapshot_for_visual_review() {
    let mut app = launched();
    for _ in 0..30 {
        app.pump();
    }
    let find = |a: &AppHarness| {
        let bar = a.role("group", "Composer workspace bar")?;
        // The fixture leaves `reviewed.txt` uncommitted, so the chip reads "main, 1 uncommitted change".
        a.within(&bar.info.path, "button").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with("main")))
    };
    app.wait_until("the main branch button", |a| find(a).is_some_and(|n| a.hittable(&n)));
    let main = find(&app).unwrap();
    app.h.click_node(&main);
    app.pump();
    app.wait_until("the Work in radios", |a| a.role("radiogroup", "Work in").is_some());
    let group = app.role("radiogroup", "Work in").unwrap();
    let new_worktree = app
        .within(&group.info.path, "radio")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("New worktree")))
        .expect("the New worktree radio");
    app.h.click_node(&new_worktree);
    app.pump();
    app.wait_until("the Start from radios", |a| a.role("radiogroup", "Start from").is_some());
    settle(&mut app);
    snap(&mut app, "composer-worktree-menu.png");
}
