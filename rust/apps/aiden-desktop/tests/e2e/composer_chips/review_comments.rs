//! port-of: renderer/components/composer-review-comments.test.tsx
//!
//! The case that switches chats; the composer's own cases are in
//! `features/composer/tests/parity/review_comments.rs`.

use super::{answered, chips, comment, launched, open_chat};

/// ts: Composer preserves review comment chips per chat across chat switches without writing to localStorage
#[test]
fn review_comments_stay_with_their_chat_and_are_not_saved_with_its_draft() {
    let mut app = launched();
    let a = answered(&mut app, "First chat");
    assert!(comment(&mut app, "rc-chat-a"));
    app.click_button("New Agent");
    app.wait_until("a draft", |a| a.state().open_chat_id().is_none());
    assert_eq!(chips(&app), (0, 0));

    // A new chat that holds nothing but a comment is a draft of its own: another New Agent leaves it.
    assert!(comment(&mut app, "rc-draft"));
    let left = app.state().composer_chat_id();
    app.click_button("New Agent");
    app.pump();
    assert_ne!(app.state().composer_chat_id(), left);
    assert_eq!(chips(&app), (0, 0));
    app.h.update(|s, _| s.open_draft(&left));
    app.pump();
    assert_eq!(chips(&app), (1, 0));

    open_chat(&mut app, &a);
    assert_eq!(chips(&app), (1, 0));
    app.advance_clock(5_000);
    let user_data = app.paths().user_data.clone();
    let files = walk(&user_data);
    assert!(!files.is_empty() && files.iter().all(|file| !holds(file, "Rename a")), "a comment was written to disk");
}

fn walk(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let paths = entries.flatten().map(|entry| entry.path());
    paths.flat_map(|path| if path.is_dir() { walk(&path) } else { vec![path] }).collect()
}

fn holds(file: &std::path::Path, text: &str) -> bool {
    std::fs::read(file).is_ok_and(|bytes| bytes.windows(text.len()).any(|window| window == text.as_bytes()))
}
