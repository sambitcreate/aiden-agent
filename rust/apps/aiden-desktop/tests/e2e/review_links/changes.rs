//! Review → Changes: the reply filter, the diff's actions and the pull request footer.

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

/// A turn's diff opens Review on that reply's files only, until Show all.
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
            && a.state().environment_ui.active_tab == aiden_desktop::environment_ui::EnvironmentTab::Files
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
            && a.state().environment_ui.active_tab == aiden_desktop::environment_ui::EnvironmentTab::Files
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
    assert!(app.state().git.diff_error.is_some(), "the frozen snapshot no longer matches");
    app.h.rt.frame(0.0);
    assert!(app.button("Retry diff").is_some(), "the diff offers Retry");
    let read_at = app.state().git.last_review_ms;
    std::fs::write(dir.join("notes.md"), "notes\n").expect("put it back");
    app.click_button("Retry diff");
    app.wait_until("the diff", |a| diff_text(a).contains("+fn app() {}"));
    assert_eq!(app.state().git.last_review_ms, read_at, "Retry reads the diff, not the whole review");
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
