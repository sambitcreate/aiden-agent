//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! Long files in the panel's Library.

use super::{BOT_ID, is_open, open_file, open_library, planner, planner_who_wrote_groceries, write_files};

/// ts: Files opens a requested file only for its own Bot, once, and not again after a remount
#[test]
fn files_opens_a_requested_file_only_for_its_own_bot_once_and_not_again_after_a_remount() {
    let mut app = planner_who_wrote_groceries();
    app.click_button("Open groceries.md");
    app.wait_until("the file", |a| a.h.by_key("library-contents").is_some());
    app.click_button("All files");
    app.wait_until("the list", |a| a.h.by_key("library-contents").is_none());
    app.click_button("Close Bot panel");
    assert!(!is_open(&app));
    app.click_button("Show panel");
    app.wait_until("the list again", |a| a.button("groceries.md").is_some());
    for _ in 0..5 {
        app.pump();
        assert!(app.h.by_key("library-contents").is_none(), "the file was asked for once");
    }
    // The chip again is a new request.
    app.click_button("Open groceries.md");
    app.wait_until("the file again", |a| a.h.by_key("library-contents").is_some());
    assert_eq!(app.state().bots_ui.side_panel.library.state.bot_id, BOT_ID);
}

/// rust-only: main puts the whole file in the page (`bot-panel-files.tsx`), however long it is.
#[test]
fn the_last_line_of_a_long_file_can_be_reached() {
    let mut app = planner();
    let lines: Vec<String> = (1..=1_500).map(|line| format!("- item {line} of the list")).collect();
    write_files(&app, &[("lists/groceries.md", &lines.join("\n"))]);
    open_library(&mut app);
    open_file(&mut app);
    app.wait_until("its first lines", |a| a.has_text_containing("- item 1 of the list"));
    assert!(!app.has_text_containing("- item 1500 of the list"), "only what is near the view is laid out");
    // Each block of lines gets its real height as it comes by.
    for _ in 0..60 {
        if app.has_text_containing("- item 1500 of the list") {
            break;
        }
        app.h.wheel("bot-panel-body", -4_000.0);
        app.pump();
    }
    assert!(app.has_text_containing("- item 1500 of the list"));
    assert!(!app.has_text_containing("- item 1 of the list"));
}
