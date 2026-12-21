//! Rust-only: overlays registered with the window's kernel, through the real app. The kernel's
//! open stack and what is on screen change together, and typing over one never reaches the chat.

use aiden_desktop::workspace_remove::{REMOVE_WORKSPACE_DIALOG_KEY, REMOVE_WORKSPACE_TITLE};
use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

fn kernel_open(app: &AppHarness) -> Vec<&'static str> {
    app.state().kernel.overlays.open_topmost_first()
}

#[test]
fn the_remove_confirmation_and_whats_new_stack_and_close_in_step_with_the_kernel() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let second = app.root().join("second");
    std::fs::create_dir_all(&second).unwrap();
    let record = json!({
        "id": "second-workspace", "name": "Second", "folderPath": second.to_string_lossy().as_ref(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    });
    app.h.update(move |s, _| {
        s.services.stores.save_workspace(&record, None).expect("save the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    assert_eq!(kernel_open(&app), Vec::<&str>::new());

    app.h.update(|s, tx| aiden_desktop::workspace_remove::open(s, "second-workspace", tx));
    app.wait_until("the confirmation", |a| a.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_some());
    assert_eq!(kernel_open(&app), [REMOVE_WORKSPACE_DIALOG_KEY]);
    app.type_text("not for the composer");
    assert_eq!(app.state().composer.edit.text, "", "typing over the confirmation stays out of the chat");

    // What's New opens above it and closes on its own.
    app.h.update(|s, _| {
        aiden_desktop::ui_state::persist(s, aiden_updater::LAST_SEEN_WHATS_NEW_VERSION_KEY, "0.71.0");
        aiden_desktop::updates_ui::maybe_open_whats_new_for_version(s, "0.72.0");
    });
    app.pump();
    assert_eq!(kernel_open(&app), ["whats-new", REMOVE_WORKSPACE_DIALOG_KEY]);
    assert!(app.state().modal_open(), "What's New is modal");
    app.h.update(|s, _| aiden_desktop::updates_ui::dismiss_whats_new(s));
    app.pump();
    assert_eq!(kernel_open(&app), [REMOVE_WORKSPACE_DIALOG_KEY]);
    assert!(!app.state().modal_open());

    app.h.focus("remove-workspace-cancel");
    app.press("Escape");
    app.wait_until("the confirmation closes", |a| a.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_none());
    assert_eq!(kernel_open(&app), Vec::<&str>::new());
    assert!(app.state().workspaces.iter().any(|w| w.id == "second-workspace"), "Escape removes nothing");
}
