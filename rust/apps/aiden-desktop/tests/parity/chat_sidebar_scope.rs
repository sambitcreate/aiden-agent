//! port-of: renderer/components/chat-sidebar-scope.test.tsx
//!
//! The file's shell cases run in `aiden-shell`; this one is about the Design canvas a deleted chat
//! leaves behind, which belongs to the app.

use std::rc::Rc;

use aiden_design_core::schema::DesignCanvas;
use aiden_desktop::workspaces::{create_chat, create_no_workspace};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;
use aiden_json::Value;
use aiden_shell_core::route::Route;

/// `contextMenu` on the focused row.
fn open_menu(app: &mut AppHarness) {
    let mods = rune::Mods { shift: true, ..rune::Mods::default() };
    app.h.rt.key(rune::KeyEvent { key: rune::Key::Function(10), mods });
    app.pump();
}

/// ts: deleting the only chat of a hidden No workspace warns and discards its refused Design canvas and close guard
#[test]
fn deleting_the_only_chat_of_a_hidden_no_workspace_warns_and_discards_its_refused_design_canvas_and_close_guard() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Site"));
    app.finish_lm_studio_onboarding();
    let (home, chat) = app.with_app(|s| {
        let id = |record: &Value| record.get("id").and_then(Value::as_str).expect("an id").to_owned();
        let home = id(&create_no_workspace(s).expect("a hidden folder"));
        let chat = id(&Value::Object(create_chat(s, Some(&home), Some("Solo")).expect("a chat")));
        s.reload_workspaces();
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: chat.clone() });
        s.sync();
        (home, chat)
    });
    app.pump();
    let id = chat.clone();
    assert!(app.with_app(move |s| s.set_chat_design_mode(&id, true, DesignModeSource::Toggle)));
    app.wait_until("the canvas loads", |a| a.state().design_pane.shell.sync.view().doc.is_some());

    // An edit that leaves the document at another schema version: the store refuses the save, and
    // the canvas closes.
    app.with_app(|s| {
        let newer = |doc: &DesignCanvas| DesignCanvas { version: doc.version + 1, ..doc.clone() };
        s.design_pane.shell.sync.change(Rc::new(newer), true);
    });
    app.advance_clock(1_000);
    let workspace = home.clone();
    app.wait_until("the save is refused", move |a| a.state().design_pane.has_refused_canvas(&workspace));
    app.with_app(|s| {
        s.navigate(Route::Home);
        s.sync();
    });
    app.pump();
    assert!(app.state().design_pane.has_refused_canvas(&home), "leaving the chat keeps the edits");
    assert!(app.state().design_pane.shell.sync.design_dirty(), "and the window's close guard");

    app.h.focus(&aiden_shell::sidebar::chat_key(&chat));
    app.pump();
    open_menu(&mut app);
    app.click_role("menuitem", "Delete");
    app.wait_until("the confirmation", |a| a.role("alertdialog", "Delete this chat?").is_some());
    let dialog = app.role("alertdialog", "Delete this chat?").expect("the confirmation");
    assert!(
        app.has_text_containing("Unsaved Design canvas edits that couldn't be saved will be discarded."),
        "the confirmation warns about the refused edits"
    );
    let delete = app.within(&dialog.info.path, "button").into_iter().find(|n| n.name() == Some("Delete"));
    app.h.click_node(&delete.expect("Delete"));
    app.pump();
    let removed = chat.clone();
    app.wait_until("the chat is gone", move |a| !a.state().sidebar.chats.iter().any(|c| c.id == removed));
    assert!(!app.state().design_pane.has_refused_canvas(&home), "the edits went with the chat");
    assert!(!app.state().design_pane.shell.sync.design_dirty(), "nothing holds the window open");
}
