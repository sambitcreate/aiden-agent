//! port-of: tests/e2e/worktree-folder-deleted.spec.ts

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::workspace_folder::{DRAFT_WORKTREE_HINT_KEY, MISSING_FOLDER_NOTICE_KEY};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Node, Options};

fn run_git(args: &[&str]) -> String {
    let out = Command::new("git").args(args).output().expect("git command should execute");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn worktree_path(repository: &Path, branch: &str) -> PathBuf {
    let stdout = run_git(&["-C", &repository.to_string_lossy(), "worktree", "list", "--porcelain"]);
    let entries = aiden_git::parse_worktree_list_porcelain(&stdout);
    entries
        .into_iter()
        .find(|e| e.branch.as_deref() == Some(branch))
        .map(|e| e.path)
        .unwrap_or_else(|| panic!("No worktree on {branch} in {stdout}"))
}

fn reply_count(app: &AppHarness) -> usize {
    app.state().transcript.messages.iter().filter(|m| m.content.contains(E2E_ASSISTANT_RESPONSE)).count()
}

fn texts_under(app: &AppHarness, path: &str) -> String {
    let prefix = format!("{path}/");
    app.h
        .elements()
        .into_iter()
        .filter(|n| n.path == path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn notice_text(app: &AppHarness) -> Option<String> {
    let notice = app.h.by_key(MISSING_FOLDER_NOTICE_KEY)?;
    Some(texts_under(app, &notice.info.path))
}

/// Clicks what `find` returns once a click at its centre lands on it (Playwright actionability).
#[track_caller]
fn click_when_hittable(app: &mut AppHarness, what: &str, find: impl Fn(&AppHarness) -> Option<Node>) {
    app.wait_until(what, |a| find(a).is_some_and(|n| a.hittable(&n)));
    let node = find(app).expect(what);
    app.h.click_node(&node);
    app.pump();
}

/// The `role` named `name` inside the live status callout `notice`.
fn in_notice(app: &AppHarness, notice: &str, role: &str, name: &str) -> Option<Node> {
    let callout = app.role("status", notice)?;
    app.within(&callout.info.path, role).into_iter().find(|n| n.name() == Some(name))
}

/// ts: a chat whose worktree folder was deleted waits, then restores the worktree or carries the message to the main checkout
#[test]
fn a_chat_whose_worktree_folder_was_deleted_waits_then_restores_the_worktree_or_carries_the_message_to_the_main_checkout()
 {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    let repo_arg = workspace_dir.to_string_lossy().into_owned();
    run_git(&["init", "-b", "main", &repo_arg]);
    run_git(&[
        "-C",
        &repo_arg,
        "-c",
        "user.email=e2e@example.com",
        "-c",
        "user.name=Aiden E2E",
        "commit",
        "--allow-empty",
        "-m",
        "init",
    ]);
    // The repository is made after launch; drop the branch the bar cached for the plain folder
    // (TS's composer bar first asks Git when it mounts after onboarding).
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.sync();
    });
    app.finish_lm_studio_onboarding();

    click_when_hittable(&mut app, "the main branch button", |a| {
        let bar = a.role("group", "Composer workspace bar")?;
        a.within(&bar.info.path, "button").into_iter().find(|n| n.name() == Some("main"))
    });
    click_when_hittable(&mut app, "the New worktree radio", |a| {
        let work_in = a.role("radiogroup", "Work in")?;
        a.within(&work_in.info.path, "radio")
            .into_iter()
            .find(|n| n.name().is_some_and(|name| name.starts_with("New worktree")))
    });
    app.press("Escape");

    app.send("Fix the login bug");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("first response settled", |a| reply_count(a) == 1 && a.button("Stop generating").is_none());

    // The worktree folder is deleted outside Aiden; its branch stays.
    let checkout = worktree_path(&workspace_dir, "aiden/fix-the-login-bug");
    std::fs::remove_dir_all(&checkout).expect("delete worktree folder");
    let next = "Now add a test for it";
    app.send(next);

    app.wait_until("Worktree folder missing notice visible", |a| a.role("status", "Worktree folder missing").is_some());
    let text = notice_text(&app).expect("notice text");
    assert!(text.contains("restore it from its branch aiden/fix-the-login-bug"), "notice should name branch: {text}");
    assert!(
        in_notice(&app, "Worktree folder missing", "button", "Check again").is_some(),
        "Check again button visible"
    );
    assert_eq!(app.state().composer.edit.text, next);
    assert_eq!(reply_count(&app), 1);

    // A new chat in the main checkout takes the unsent message along; this chat is left as it was.
    click_when_hittable(&mut app, "New chat in main checkout", |a| {
        in_notice(a, "Worktree folder missing", "button", "New chat in main checkout")
    });
    app.wait_until("the notice leaves", |a| a.role("status", "Worktree folder missing").is_none());
    assert_eq!(app.state().composer.edit.text, next);
    // It runs in the main checkout, not in another new worktree.
    assert!(app.h.by_key(DRAFT_WORKTREE_HINT_KEY).is_none());
    assert_eq!(reply_count(&app), 0);

    // Back in the worktree chat, Restore puts the folder back on its branch and the message can go.
    let wt_expand = format!(
        "Expand {} · aiden/fix-the-login-bug",
        workspace_dir.file_name().and_then(|n| n.to_str()).unwrap_or("workspace")
    );
    click_when_hittable(&mut app, &wt_expand, |a| a.starting_with("button", &wt_expand));
    click_when_hittable(&mut app, "the worktree chat row", |a| {
        a.all("button")
            .into_iter()
            .find(|n| n.name().is_some_and(|name| name.ends_with("Worktree on aiden/fix-the-login-bug")))
    });
    app.wait_until("Worktree folder missing notice returns", |a| a.role("status", "Worktree folder missing").is_some());

    // A folder that came back in the meantime refuses the restore, and the
    // notice follows the disk instead of still offering Restore.
    std::fs::create_dir_all(&checkout).expect("recreate empty checkout dir");
    click_when_hittable(&mut app, "Restore worktree", |a| {
        in_notice(a, "Worktree folder missing", "button", "Restore worktree")
    });
    app.wait_until("the already-there toast", |a| a.has_text_containing("The worktree folder is already there"));
    app.wait_until("notice follows disk and clears", |a| a.role("status", "Worktree folder missing").is_none());
    std::fs::remove_dir_all(&checkout).expect("remove recreated checkout dir");
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("Worktree folder missing notice reappears", |a| {
        a.role("status", "Worktree folder missing").is_some()
    });

    click_when_hittable(&mut app, "Restore worktree", |a| {
        in_notice(a, "Worktree folder missing", "button", "Restore worktree")
    });
    app.wait_until("notice cleared after restore", |a| a.role("status", "Worktree folder missing").is_none());
    assert!(checkout.is_dir(), "worktree directory restored on disk");
    let current_branch = run_git(&["-C", &checkout.to_string_lossy(), "branch", "--show-current"]);
    assert_eq!(current_branch.trim(), "aiden/fix-the-login-bug");
    assert_eq!(app.state().composer.edit.text, next);
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("second reply arrives after worktree restore", |a| reply_count(a) == 2);
}
