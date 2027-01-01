//! rust-only: a quit after the window closed on an unsaved file (`confirmProtectedAction` in
//! main/index.ts). Main's window takes its unsaved edits with it, so no later quit asks about them.

use aiden_core::Platform;
use aiden_desktop::app::{AppEvent, UiEvent};
use aiden_desktop::environment_ui::{FILE_EDITOR_KEY, FILE_REFRESH_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_shell::host::TopBarToolTab;
use aiden_shell::top_bar::tool_button_key;

use super::mid_turn::launch;

pub(super) const QUESTION: &str = "images-close-dialog";

/// An app with an edit in `notes.txt` that is not saved.
pub(super) fn with_an_unsaved_file() -> AppHarness {
    let mut app = launch(Options::default().with_platform(Platform::MacOs));
    std::fs::write(app.workspace_dir().join("notes.txt"), "original\n").expect("write notes.txt");
    app.resize((1280.0, 800.0));
    app.send("Say hello");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(&tool_button_key(TopBarToolTab::Files));
    app.click_key(FILE_REFRESH_KEY);
    app.click_key("file-row-notes.txt");
    app.fill(FILE_EDITOR_KEY, "an edit the person gives up\n");
    app.wait_until("the unsaved edit", |a| a.state().environment_ui.file_dirty);
    app
}

#[test]
fn a_file_edit_discarded_with_the_window_does_not_hold_up_a_later_quit() {
    let mut app = with_an_unsaved_file();
    app.h.update(|s, tx| assert_eq!(s.handle_close_request(tx), rune::CloseResponse::Defer));
    app.wait_until("the question", |a| a.h.by_key(QUESTION).is_some());
    app.click_key(&format!("{QUESTION}-confirm"));
    app.wait_until("the window to close", |a| a.state().shell_cores.window.destroyed);
    assert!(!app.state().services.quit.is_committed(), "Aiden goes on without its window");

    app.state().services.ui.send(UiEvent::App(AppEvent::QuitRequested));
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(app.state().shell_cores.window.destroyed, "nothing was asked");
    let saved = std::fs::read_to_string(app.workspace_dir().join("notes.txt")).expect("notes.txt");
    assert_eq!(saved, "original\n");
}

/// "Discard" is for the edits that were there. When the quit then does not happen, what the person
/// does next is saved again, also when the system ends Aiden before the canvas's own save.
#[cfg(target_os = "macos")]
#[test]
fn an_edit_after_a_quit_that_did_not_happen_is_saved() {
    use super::mid_turn::{NOT_SAVED, lock_settings, switch_off_that_is_not_saved};

    let mut app = with_an_unsaved_file();
    switch_off_that_is_not_saved(&mut app);
    app.state().services.ui.send(UiEvent::App(AppEvent::QuitRequested));
    app.wait_until("the question", |a| a.h.by_key(QUESTION).is_some());
    app.click_key(&format!("{QUESTION}-confirm"));
    app.wait_until("the reason Aiden stays", |a| a.has_text(NOT_SAVED));
    lock_settings(&app, "nouchg");
    assert!(!app.state().services.quit.is_committed());

    crate::design_app_server::helpers::slash(&mut app, "/design");
    app.wait_until("the canvas", |a| a.button("Note").is_some_and(|note| a.hittable(&note)));
    app.click_button("Note");
    app.wait_until("the note's focus", |a| {
        let field = a.role("textbox", "Note text");
        field.is_some_and(|node| a.h.focused().as_deref() == Some(node.key()))
    });
    app.type_text("Written after the quit");
    assert!(app.state().design_pane.shell.sync.design_dirty(), "the canvas still waits with its save");
    drop(app.relaunch_with(|profile| {
        let canvases = std::fs::read_dir(profile.paths.user_data.join("design-canvases")).expect("the canvases");
        let saved: String = canvases.flatten().filter_map(|file| std::fs::read_to_string(file.path()).ok()).collect();
        assert!(saved.contains("Written after the quit"), "{saved}");
    }));
}
