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
