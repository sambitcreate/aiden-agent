//! port-of: renderer/components/review-panel.test.tsx
//!
//! Review → Changes: the reply filter, the diff's actions and the pull request footer.

use aiden_desktop::environment_ui::{EnvironmentTab, FILE_EDITOR_KEY, QV_ROW_CHANGES_KEY};
use aiden_desktop::quick_view::QuickViewSectionId;
use aiden_shell::top_bar::QUICK_VIEW_TOGGLE_KEY;

use super::*;

/// `notes.md`, `src/app.rs` and `src/lib.rs` changed in the working tree.
fn dirty_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "fix/login"]);
    git(dir, &["remote", "add", "origin", GITHUB]);
    std::fs::create_dir_all(dir.join("src")).expect("src");
    std::fs::write(dir.join("src/lib.rs"), "pub fn lib() {}\n").expect("lib");
    commit_file(dir, "base.txt", "base\n");
    std::fs::write(dir.join("notes.md"), "notes\n").expect("notes");
    std::fs::write(dir.join("src/app.rs"), "fn app() {}\n").expect("app");
    std::fs::write(dir.join("src/lib.rs"), "pub fn lib() { app() }\n").expect("lib");
}

fn from_reply(app: &mut AppHarness, paths: &[&str]) {
    let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
    app.h.update(move |s, tx| s.git_review_focus(paths.first().map(String::as_str), &paths, tx));
    app.pump();
}

/// ts: reviewRequest focuses the requested file and filters to the reply until Show all is clicked
#[test]
fn a_replys_changes_are_filtered_until_show_all() {
    let mut app = launch(dirty_repo);
    from_reply(&mut app, &["src/app.rs", "./src/lib.rs"]);
    app.wait_until("the filter", |a| a.has_text("From this reply (2)"));
    assert_eq!(listed_files(&app).len(), 2);
    app.wait_until("the focused file's diff", |a| diff_text(a).contains("+fn app() {}"));

    app.click_button("Show all");
    app.wait_until("every change", |a| listed_files(a).len() == 3);
    assert!(!app.has_text_containing("From this reply"));

    // Opening another reply's changes filters again.
    from_reply(&mut app, &["notes.md"]);
    app.wait_until("the next reply's filter", |a| a.has_text("From this reply (1)"));
    app.wait_until("its diff", |a| diff_text(a).contains("+notes"));
}

/// Changes that were committed since say so, and their file still opens.
#[test]
fn changes_no_longer_in_the_working_tree_offer_the_file() {
    let mut app = launch(dirty_repo);
    from_reply(&mut app, &["base.txt"]);
    app.wait_until("the notice", |a| a.has_text("Changes from this reply are no longer in the working tree"));
    assert_eq!(listed_files(&app).len(), 3, "the other changes stay listed");
    let banner = app.h.by_key("git-review-reply-filter-open").expect("Open file in the banner");
    app.h.click_node(&banner);
    app.wait_until("the file in Files", |a| {
        a.state().environment_ui.open_file.as_deref() == Some("base.txt")
            && a.state().environment_ui.active_tab == EnvironmentTab::Files
    });
}

/// A reply whose file changed after Review was last read is read again before it gives up.
#[test]
fn a_file_changed_since_the_last_read_is_found() {
    let mut app = launch(dirty_repo);
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the changes", |a| listed_files(a).len() == 3);
    let dir = app.workspace_dir().to_path_buf();
    std::fs::write(dir.join("fresh.txt"), "fresh\n").expect("fresh");
    from_reply(&mut app, &["fresh.txt"]);
    app.wait_until("the new file", |a| a.has_text("From this reply (1)"));
    app.wait_until("its diff", |a| diff_text(a).contains("+fresh"));
}

/// The diff's header opens the file; a deleted file has nothing to open.
#[test]
fn the_diff_header_opens_the_file_in_files() {
    let mut app = launch(|dir| {
        dirty_repo(dir);
        std::fs::remove_file(dir.join("base.txt")).expect("delete base.txt");
    });
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the first file's diff", |a| a.state().git.diff.is_some());
    app.click_key("git-review-file:base.txt");
    app.wait_until("the deleted file", |a| a.state().git.selected_path.as_deref() == Some("base.txt"));
    assert!(app.is_disabled("button", "Open file"));
    app.click_key("git-review-file:src/app.rs");
    app.wait_until("the changed file", |a| diff_text(a).contains("+fn app() {}"));
    app.click_button("Open file");
    app.wait_until("the file in Files", |a| {
        a.state().environment_ui.open_file.as_deref() == Some("src/app.rs")
            && a.state().environment_ui.active_tab == EnvironmentTab::Files
    });
}

/// A diff that could not be read says why and reads again on Retry diff.
#[test]
fn a_failed_diff_can_be_retried() {
    let mut app = launch(dirty_repo);
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the changes", |a| a.state().git.diff.is_some());
    // The file changes between the read of the list and the read of its diff.
    let dir = app.workspace_dir().to_path_buf();
    std::fs::write(dir.join("notes.md"), "rewritten\n").expect("rewrite");
    app.h.update(|s, _| s.git_review_select("src/app.rs"));
    app.wait_until("why: the frozen snapshot no longer matches", |a| a.state().git.diff_error.is_some());
    app.h.rt.frame(0.0);
    assert!(app.button("Retry diff").is_some(), "the diff offers Retry");
    std::fs::write(dir.join("notes.md"), "notes\n").expect("put it back");
    app.wait_until("the last review", |a| !a.state().git_reviewing());
    // Review rereads by itself every 1.5 s; the next one is a while off.
    app.h.update(|s, _| s.git.last_review_ms = s.now());
    app.click_button("Retry diff");
    assert!(!app.state().git_reviewing(), "Retry reads the diff, not the whole review");
    app.wait_until("the diff", |a| diff_text(a).contains("+fn app() {}"));
}

/// `git status`, its diffs and the push state take a large repository longer than a frame, so none
/// of them holds the window, and an answer that is no longer wanted never lands.
#[test]
fn the_working_tree_is_read_beside_the_window() {
    let mut app = launch(dirty_repo);
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the first diff", |a| a.state().git.diff.is_some());

    let mut waiting = (false, false);
    app.h.update(|s, _| {
        s.git.review = None;
        s.git_review_refresh();
        waiting.0 = s.git.review.is_none() && s.git_reviewing();
    });
    assert!(waiting.0, "the review waited for Git");
    app.wait_until("the review", |a| listed_files(a).len() == 3);

    app.h.update(|s, _| {
        s.git_review_select("src/lib.rs");
        waiting.1 = s.git.diff.is_none() && s.git.diff_error.is_none();
    });
    assert!(waiting.1, "the choice waited for Git");
    app.wait_until("the chosen diff", |a| diff_text(a).contains("+pub fn lib() { app() }"));

    app.h.update(|s, _| {
        s.git.capability = None;
        s.git_refresh_capability();
        waiting.0 = s.git.capability.is_none() && s.git_reading_push_state();
    });
    assert!(waiting.0, "the push state waited for Git");
    app.wait_until("the push state", |a| a.state().git.capability.is_some());

    // A read that started before the change does not bring the old list back.
    let dir = app.workspace_dir().to_path_buf();
    app.h.update(|s, _| {
        s.git_review_refresh();
        std::fs::remove_file(dir.join("notes.md")).expect("remove notes.md");
        s.git_review_refresh();
    });
    app.wait_until("the reads", |a| !a.state().git_reviewing());
    assert_eq!(listed_files(&app).len(), 2);
}

/// The chat's current pull request stands under Review and opens on GitHub.
#[test]
fn the_chats_pull_request_stands_under_review() {
    let mut app = launch(dirty_repo);
    let pull = pull(&app, 7, PROMPT);
    serve_github(&mut app, vec![pull]);
    open_review(&mut app, ReviewSubtab::Changes);
    assert!(!app.has_text_containing("PR #7"), "a draft chat has no pull request");
    start_chat(&mut app);
    app.wait_until("the footer", |a| a.has_text("PR #7 · Open"));
    app.click_button("View pull request →");
    app.wait_until("GitHub", |a| !a.opener.requests().is_empty());
    assert_eq!(app.opener.requests(), vec![aiden_core::OpenRequest::Url(PR_URL.to_owned())]);
}

/// Review through the top bar: no mode of its own.
fn show_review(app: &mut AppHarness) {
    app.h.update(|s, tx| s.show_environment_tools(TopBarToolTab::Review, None, None, tx));
    app.pump();
}

fn filtered(app: &AppHarness) -> bool {
    app.has_text_containing("From this reply")
}

/// Review opened plainly shows everything again: from the Environment overview, and through its
/// own tabs. The top bar only brings it back as it was (`openReview`, `environment-panel.tsx`).
#[test]
fn opening_changes_plainly_ends_the_reply_filter() {
    let mut app = launch(dirty_repo);
    from_reply(&mut app, &["notes.md"]);
    app.wait_until("the filter", filtered);
    app.h.update(|s, tx| s.close_environment_panel(tx));
    app.pump();
    show_review(&mut app);
    assert!(filtered(&app), "the top bar keeps the reply");

    app.click_key("review-subtab-compare");
    app.click_key("review-subtab-changes");
    app.wait_until("every change", |a| listed_files(a).len() == 3);
    assert!(!filtered(&app));

    from_reply(&mut app, &["notes.md"]);
    app.wait_until("the filter again", filtered);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    let changes = QuickViewSectionId::Changes;
    app.wait_until("the Changes card", |a| a.h.by_key(&changes.header_key()).is_some());
    if !app.state().quick_view.layout.is_expanded(changes) {
        app.click_key(&changes.header_key());
    }
    app.click_key(QV_ROW_CHANGES_KEY);
    app.wait_until("every change from the overview", |a| listed_files(a).len() == 3);
    assert!(!filtered(&app));
}

/// The filter belongs to one chat's reply and to the open Review tab.
#[test]
fn another_chat_or_a_closed_tab_ends_the_reply_filter() {
    let mut app = launch(dirty_repo);
    start_chat(&mut app);
    from_reply(&mut app, &["notes.md"]);
    app.wait_until("the filter", filtered);
    app.click_button("New Agent");
    app.wait_until("the draft", |a| a.state().open_chat_id().is_none());
    show_review(&mut app);
    app.wait_until("every change in the other chat", |a| listed_files(a).len() == 3);
    assert!(!filtered(&app));

    from_reply(&mut app, &["notes.md"]);
    app.wait_until("the filter in this chat", filtered);
    app.h.update(|s, _| s.close_environment_tab(EnvironmentTab::Review));
    app.pump();
    show_review(&mut app);
    app.wait_until("every change after the tab was closed", |a| listed_files(a).len() == 3);
    assert!(!filtered(&app));
}

/// Opens `notes.md` in Files and types `text` over it.
fn edit_notes(app: &mut AppHarness, text: &str) {
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Files, tx));
    app.click_key("file-row-notes.md");
    app.wait_until("the editor", |a| a.role("textbox", "Edit notes.md").is_some());
    app.fill(FILE_EDITOR_KEY, text);
    app.wait_until("the unsaved edit", |a| a.state().environment_ui.file_dirty);
}

fn open_from_review(app: &mut AppHarness, path: &str) {
    show_review(app);
    app.click_key(&format!("git-review-file:{path}"));
    app.wait_until("its diff", |a| a.state().git.diff.as_ref().is_some_and(|diff| diff.path == path));
    app.click_button("Open file");
}

fn asks(app: &AppHarness) -> bool {
    app.role("alertdialog", "Discard unsaved edits?").is_some()
}

fn editor_text(app: &AppHarness) -> &str {
    &app.state().environment_ui.file_editor.text
}

/// Open file never drops what was typed in Files: another file asks first, the open one stays as it
/// is (`chooseFile`, `files-panel.tsx`).
#[test]
fn open_file_asks_before_it_drops_unsaved_edits() {
    let mut app = launch(dirty_repo);
    edit_notes(&mut app, "a new paragraph");

    open_from_review(&mut app, "notes.md");
    app.wait_until("Files", |a| a.state().environment_ui.active_tab == EnvironmentTab::Files);
    assert!(!asks(&app), "the open file has nothing to ask");
    assert_eq!(editor_text(&app), "a new paragraph");

    open_from_review(&mut app, "src/app.rs");
    app.wait_until("the question", asks);
    app.click_button("Cancel");
    app.wait_until("the question to close", |a| !asks(a));
    assert_eq!(app.state().environment_ui.open_file.as_deref(), Some("notes.md"));
    assert_eq!(editor_text(&app), "a new paragraph");
    assert!(app.state().environment_ui.file_dirty);

    // The tree asks the same question.
    app.click_key("file-row-base.txt");
    app.wait_until("the tree's question", asks);
    app.press("Escape");
    app.wait_until("the tree's question to close", |a| !asks(a));
    assert_eq!(editor_text(&app), "a new paragraph");

    open_from_review(&mut app, "src/app.rs");
    app.wait_until("the question again", asks);
    app.click_button("Discard edits");
    app.wait_until("the other file", |a| a.role("textbox", "Edit src/app.rs").is_some());
    assert_eq!(editor_text(&app), "fn app() {}\n");
    assert!(!app.state().environment_ui.file_dirty);
    let kept = std::fs::read_to_string(app.workspace_dir().join("notes.md")).expect("notes.md");
    assert_eq!(kept, "notes\n", "nothing was saved");
}

/// Discarding for a file that cannot be read leaves no edit behind to ask about.
#[test]
fn an_unreadable_file_after_a_discard_holds_no_edit() {
    let mut app = launch(dirty_repo);
    edit_notes(&mut app, "a new paragraph");
    std::fs::remove_file(app.workspace_dir().join("base.txt")).expect("delete base.txt");
    app.click_key("file-row-base.txt");
    app.click_button("Discard edits");
    app.wait_until("the error", |a| a.has_text("File unavailable"));
    app.pump();
    assert!(!app.state().environment_ui.file_dirty);
    app.click_key("file-row-notes.md");
    app.wait_until("the file on disk", |a| editor_text(a) == "notes\n");
    assert!(!asks(&app));
}
