//! An unsaved file in a managed worktree that goes (`environmentWorkBlockedReason`, main
//! renderer/components/chat-sidebar.tsx). rust-only where a phone or Settings > Storage removes the
//! worktree: nobody was asked about the edit there, so the worktree stays.

use std::path::PathBuf;

use aiden_desktop::environment_ui::FILE_EDITOR_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

use super::files::{WORKSPACE, editor_text, open, open_files, select};
use crate::remote_restart_and_media::{pair, text};
use crate::scheduled_storage_mcp::{open_storage, pushed_repository, seed_managed_worktree};

const WORKTREE: &str = "edited";

/// `README.md` of a managed worktree with an unsaved edit in the editor.
fn editing_in_a_worktree() -> (AppHarness, String, PathBuf) {
    let options = Options::default().with_workspace(WORKSPACE).with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    let repository = pushed_repository(&app);
    let (id, checkout) = seed_managed_worktree(&mut app, &repository, WORKTREE);
    app.h.update(|s, _| s.reload_workspaces());
    select(&mut app, WORKTREE);
    open(&mut app, "README.md");
    app.fill(FILE_EDITOR_KEY, "not saved\n");
    (app, id, checkout)
}

fn known(app: &AppHarness, id: &str) -> bool {
    app.state().services.stores.get_workspace(id).expect("workspaces").is_some()
}

#[test]
fn a_phone_cannot_remove_a_worktree_with_an_unsaved_file() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, id, checkout) = editing_in_a_worktree();
    let original = std::fs::read_to_string(checkout.join("README.md")).expect("the file");
    select(&mut app, WORKSPACE);
    let phone = pair(&mut app, "iphone", true);
    let listed = phone.listed("/workspaces", "workspaces");
    let found = listed.iter().find(|workspace| text(workspace, "id") == id).expect("the worktree on the phone");
    let revision = text(found, "revision").to_owned();
    // The window goes on meanwhile: a removal closes the worktree's terminals there.
    let remove = |app: &mut AppHarness| {
        let (phone, id, revision) = (phone.clone(), id.clone(), revision.clone());
        let request = std::thread::spawn(move || {
            let headers = [("idempotency-key", "unsaved-worktree-key-001"), ("if-match", revision.as_str())];
            let body = json!({ "confirmedForeground": true });
            phone.send("DELETE", &format!("/workspaces/{id}/git/managed-worktree"), &headers, Some(&body))
        });
        app.wait_until("the answer", |_| request.is_finished());
        let (status, body) = request.join().expect("the request ends");
        (status, String::from_utf8_lossy(&body).into_owned())
    };

    let (_, refused) = remove(&mut app);
    assert!(refused.contains("Save or discard the unsaved edits to README.md on the computer first."), "{refused}");
    assert!(known(&app, &id) && checkout.exists());
    select(&mut app, WORKTREE);
    assert_eq!(editor_text(&app), "not saved\n");

    // Nothing was done, so the phone may send the same request again.
    app.fill(FILE_EDITOR_KEY, &original);
    app.wait_until("nothing unsaved", |a| a.state().unsaved_files().is_empty());
    select(&mut app, WORKSPACE);
    let (status, removed) = remove(&mut app);
    assert_eq!(status, 202, "{removed}");
    app.wait_until("the worktree to go", |a| !known(a, &id) && !checkout.exists());
}

#[test]
fn storage_keeps_a_worktree_with_an_unsaved_file() {
    let (mut app, id, checkout) = editing_in_a_worktree();
    select(&mut app, WORKSPACE);
    app.clock.advance(20 * 24 * 60 * 60 * 1_000);
    open_storage(&mut app);
    app.wait_until("the idle worktree", |a| a.button("Remove edited").is_some());
    app.click_button("Remove edited");
    app.wait_until("the review", |a| a.starting_with("button", "Remove 1 \u{b7} ").is_some());
    app.click_starting("button", "Remove 1 \u{b7} ");
    app.wait_until("the outcome", |a| a.has_text_containing("Aiden kept edited: has changes not committed to git."));
    assert!(known(&app, &id) && checkout.exists());
    assert_eq!(app.state().environment_ui.unsaved_file_in(&checkout), Some("README.md"));
}

/// The question names the edit; the person hears about it once.
#[test]
fn the_persons_own_delete_names_the_unsaved_file_and_takes_it_along() {
    let (mut app, id, checkout) = editing_in_a_worktree();
    let target = id.clone();
    app.h.update(move |s, tx| aiden_desktop::worktree_delete::open(s, &target, tx));
    let question = "The unsaved edit to README.md will be discarded.";
    app.wait_until("the question", |a| a.has_text_containing(question));
    app.click_button("Delete worktree");
    app.wait_until("the worktree to go", |a| {
        a.state().live_toasts().iter().any(|toast| toast == "Worktree and unchanged branch deleted.")
    });
    assert!(!known(&app, &id) && !checkout.exists());
    let toasts = app.state().live_toasts();
    assert!(!toasts.iter().any(|toast| toast.contains("went with its workspace")), "{toasts:?}");
    assert!(app.state().unsaved_files().is_empty());
}
