//! rust-only: "Create pull request" opens with the pushed branch as its title before Git has said
//! which branches it can merge into (`useGitBranches(workspaceId, open)`, chat-pull-requests.tsx).

use aiden_desktop::git_review_ui::{PR_CREATE_DIALOG_KEY, PR_CREATE_TITLE_KEY};

use super::held_git::hold;
use super::{git, pushed_from_a_chat};

#[test]
fn the_dialog_opens_before_git_has_listed_the_branches() {
    let (mut app, _remote) = pushed_from_a_chat();
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["branch", "release"]);
    let gate = hold(&mut app, Some("for-each-ref"));
    app.h.update(|s, tx| s.open_pr_create(tx));
    app.pump();
    assert!(!gate.is_open(), "Git is still held");
    assert!(app.h.by_key(PR_CREATE_DIALOG_KEY).is_some(), "the dialog shows");
    assert_eq!(app.state().git.pr_create.title.text, "main");
    assert!(app.state().git.pr_create.base.is_empty());
    app.fill(PR_CREATE_TITLE_KEY, "Typed while Git answers");

    gate.open();
    app.wait_until("the branches", |a| !a.state().git.pr_create.base.is_empty());
    let form = &app.state().git.pr_create;
    assert_eq!(form.base, "main");
    assert_eq!(form.base_options, ["main", "release"]);
    assert_eq!(form.title.text, "Typed while Git answers");

    // An answer for a dialog that was closed meanwhile goes nowhere.
    let gate = hold(&mut app, Some("for-each-ref"));
    app.h.update(|s, tx| s.open_pr_create(tx));
    app.pump();
    app.press("Escape");
    app.wait_until("the dialog to close", |a| !a.state().git.pr_create.dialog.open);
    gate.open();
    assert!(!app.try_wait_until(500, &|a| !a.state().git.pr_create.base.is_empty()));
}
