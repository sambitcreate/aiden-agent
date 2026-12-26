//! Long files in the panel's Library.

use super::{open_file, open_library, planner, write_files};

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
