//! Environment → Files through the running app (`renderer/components/files-panel.tsx`): the tree's
//! search and index states, drafts that follow their workspace, Save from the keyboard, the narrow
//! panel and long lines.

use std::fs;
use std::path::{Path, PathBuf};

use aiden_desktop::environment_ui::{
    EnvironmentTab, FILE_BACK_KEY, FILE_EDITOR_KEY, FILE_REFRESH_KEY, FILE_SAVE_KEY, FILE_WRAP_KEY,
};
use aiden_e2e::{AppHarness, Options};

pub(super) const WORKSPACE: &str = "Aiden E2E workspace";
const SEARCH: &str = "files-search-input";

pub(super) fn launch(options: Options, seed: impl FnOnce(&Path)) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    seed(app.workspace_dir());
    open_files(&mut app);
    app
}

pub(super) fn open_files(app: &mut AppHarness) {
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Files, tx));
    app.wait_until("the listing", |a| a.state().file_index().is_some_and(|index| !index.loading));
    app.pump();
}

fn row(app: &AppHarness, path: &str) -> bool {
    app.h.by_key(&format!("file-row-{path}")).is_some()
}

pub(super) fn open(app: &mut AppHarness, path: &str) {
    app.click_key(&format!("file-row-{path}"));
    app.wait_until("the editor", |a| a.state().environment_ui.open_file.as_deref() == Some(path));
    app.pump();
}

pub(super) fn editor_text(app: &AppHarness) -> &str {
    &app.state().environment_ui.file_editor.text
}

/// Opens `workspace`'s draft chat and its own Files tab.
pub(super) fn select(app: &mut AppHarness, workspace: &str) {
    let id = app.state().workspaces.iter().find(|w| w.name == workspace).expect("workspace").id.clone();
    app.h.update(move |s, _| s.enter_workspace(&id));
    app.pump();
    open_files(app);
}

pub(super) fn folder(app: &AppHarness, workspace: &str) -> PathBuf {
    let entry = app.state().workspaces.iter().find(|w| w.name == workspace).expect("workspace");
    PathBuf::from(entry.folder_path.as_deref().expect("folder"))
}

/// `sessionCacheRef`: another workspace has its own Files; coming back finds the search, the open
/// folders and the unsaved edit as they were, and Save writes the file it belongs to.
#[test]
fn an_unsaved_edit_waits_for_its_workspace() {
    let options = Options::default().with_workspace(WORKSPACE).with_workspace("Second");
    let mut app = launch(options, |dir| {
        fs::create_dir(dir.join("docs")).expect("docs");
        fs::write(dir.join("docs/notes.md"), "first\n").expect("notes");
    });
    let (home, second) = (folder(&app, WORKSPACE), folder(&app, "Second"));
    fs::create_dir_all(second.join("docs")).expect("docs");
    fs::write(second.join("docs/notes.md"), "second\n").expect("notes");
    app.click_key("file-row-docs");
    open(&mut app, "docs/notes.md");
    app.fill(FILE_EDITOR_KEY, "first, edited\n");

    select(&mut app, "Second");
    app.wait_until("the second workspace's files", |a| row(a, "docs"));
    assert!(!row(&app, "docs/notes.md"), "its folders are closed");
    assert_eq!(app.state().environment_ui.open_file, None);
    assert!(!app.state().environment_ui.file_dirty, "this workspace has no unsaved edit");
    app.click_key("file-row-docs");
    open(&mut app, "docs/notes.md");
    assert_eq!(editor_text(&app), "second\n");

    select(&mut app, WORKSPACE);
    app.wait_until("the draft", |a| editor_text(a) == "first, edited\n");
    assert!(app.state().environment_ui.file_dirty && row(&app, "docs/notes.md"));
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    assert_eq!(fs::read_to_string(home.join("docs/notes.md")).expect("saved"), "first, edited\n");
    assert_eq!(fs::read_to_string(second.join("docs/notes.md")).expect("untouched"), "second\n");
    assert!(app.has_text("Saved docs/notes.md"), "the save says which file");

    // Without an edit the file is read again.
    select(&mut app, "Second");
    fs::write(home.join("docs/notes.md"), "changed outside\n").expect("change");
    select(&mut app, WORKSPACE);
    app.wait_until("the file on disk", |a| editor_text(a) == "changed outside\n");
}

/// Another chat, a new one and Settings wait until the open file is saved (`openChat`,
/// `chat-sidebar.tsx`); the edit stays.
#[test]
fn an_unsaved_edit_keeps_the_person_in_this_chat() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("notes.md"), "first\n").expect("notes");
    });
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "edited\n");
    app.pump();
    assert!(app.is_disabled("button", "Settings"), "Settings waits");
    app.press("mod+n");
    assert!(app.has_text("Save or discard the open file's edits first"));
    assert_eq!(editor_text(&app), "edited\n");
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("Settings again", |a| !a.is_disabled("button", "Settings"));
}

#[test]
fn search_finds_files_in_closed_folders_and_says_when_nothing_matches() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::create_dir_all(dir.join("src/deep")).expect("folders");
        fs::write(dir.join("src/deep/Widget.tsx"), "x").expect("widget");
        fs::write(dir.join("readme.md"), "x").expect("readme");
    });
    app.fill(SEARCH, " widget ");
    app.wait_until("the match", |a| row(a, "src/deep/Widget.tsx"));
    assert!(!row(&app, "readme.md") && !row(&app, "src"), "only matching files, no folders");
    assert!(app.button("src/deep/Widget.tsx").is_some(), "a match shows where it is");
    app.fill(SEARCH, "nothing-like-it");
    app.wait_until("the empty search", |a| a.has_text("No matching files"));
    app.click_button("Clear workspace files search");
    app.wait_until("the tree again", |a| row(a, "src") && row(a, "readme.md"));
}

#[test]
fn the_tree_says_how_its_index_stands() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |_| {});
    assert!(app.has_text("Empty workspace"));
    let dir = app.workspace_dir().to_path_buf();
    app.h.update(|s, _| {
        let index = s.environment_ui.files.indexes.values_mut().next().expect("the index");
        (index.entries, index.loading) = (None, true);
    });
    app.pump();
    assert!(app.role("status", "Loading workspace files").is_some());
    assert!(app.is_disabled("button", "Refresh files"), "one listing at a time");
    app.h.update(|s, _| s.environment_ui.files.indexes.clear());

    fs::write(dir.join("kept.txt"), "x").expect("file");
    app.h.update(|s, _| s.refresh_workspace_files());
    app.wait_until("the file", |a| row(a, "kept.txt"));
    let away = dir.with_extension("away");
    fs::rename(&dir, &away).expect("move the folder away");
    app.click_key(FILE_REFRESH_KEY);
    app.wait_until("the failed refresh", |a| a.has_text("Refresh failed. Showing the last file index."));
    assert!(row(&app, "kept.txt"), "the last index stays");
    fs::rename(&away, &dir).expect("put it back");

    for index in 0..4_000 {
        fs::write(dir.join(format!("file-{index:04}.txt")), "").expect("file");
    }
    app.click_key(FILE_REFRESH_KEY);
    let limit = "Large workspace: showing the first 4,000 entries. Search is limited to this index.";
    app.wait_until("the limit", |a| a.has_text(limit));
}

/// `useCommandHandler("file.save")`: ⌘S in the editor writes the file; nowhere else.
#[test]
fn command_s_saves_the_open_file() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("notes.md"), "first\n").expect("notes");
    });
    let file = app.workspace_dir().join("notes.md");
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "one");
    app.press("Enter");
    app.h.type_text("two");
    app.pump();
    assert_eq!(editor_text(&app), "one\ntwo", "Return starts a new line");
    app.click_key(SEARCH);
    app.press("mod+s");
    assert_eq!(fs::read_to_string(&file).expect("read"), "first\n", "the search field has no file to save");
    app.click_key(FILE_EDITOR_KEY);
    app.press("mod+s");
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    assert_eq!(fs::read_to_string(&file).expect("read"), "one\ntwo");
    let status = |a: &AppHarness| a.h.by_key("environment-file-status").and_then(|n| n.info.text.clone());
    assert_eq!(status(&app).as_deref(), Some("Saved"));
    app.advance_clock(1_700);
    app.wait_until("Saved to leave", |a| status(a).unwrap_or_default().is_empty());
}

/// `saving`: the write and the look for programs that hold the old file happen beside the window.
#[test]
fn the_window_goes_on_while_a_file_is_saved() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("notes.md"), "first\n").expect("notes");
        fs::write(dir.join("other.md"), "other\n").expect("other");
    });
    let file = app.workspace_dir().join("notes.md");
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "second\n");
    // Its answer lands with a later frame, so what one update does happens during the save.
    app.h.update(|s, tx| {
        s.save_open_workspace_file();
        assert!(s.environment_ui.file_saving(), "the save has not held up the window");
        s.open_workspace_file("other.md", tx);
        assert_eq!(s.environment_ui.open_file.as_deref(), Some("notes.md"));
        s.environment_ui.file_editor = rune::TextEdit::new("second and third\n");
    });
    let saving = |a: &AppHarness| a.state().environment_ui.file_saving();
    app.wait_until("the save", |a| !saving(a));
    assert!(app.has_text("Wait for the current save to finish before opening another file."));
    assert_eq!(fs::read_to_string(&file).expect("saved"), "second\n");
    assert_eq!(editor_text(&app), "second and third\n", "what was typed meanwhile stays");
    assert!(app.state().environment_ui.file_dirty, "and is still unsaved");
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the second save", |a| !a.state().environment_ui.file_dirty);
    assert_eq!(fs::read_to_string(&file).expect("saved"), "second and third\n");
    assert_eq!(app.state().environment_ui.file_save_error, None);
}

/// The person may go to another workspace while a file is written.
#[test]
fn a_save_lands_in_the_workspace_it_began_in() {
    let options = Options::default().with_workspace(WORKSPACE).with_workspace("Second");
    let mut app = launch(options, |dir| fs::write(dir.join("notes.md"), "first\n").expect("notes"));
    let (home, second) = (folder(&app, WORKSPACE), folder(&app, "Second"));
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "edited\n");
    app.h.update(|s, _| s.save_open_workspace_file());
    select(&mut app, "Second");
    app.wait_until("the save", |a| {
        a.has_text("Saved notes.md") && a.state().environment_ui.unsaved_file_in(&home).is_none()
    });
    assert_eq!(app.state().environment_ui.files_workspace_folder.as_deref(), Some(&*second));
    assert_eq!(fs::read_to_string(home.join("notes.md")).expect("saved"), "edited\n");
    select(&mut app, WORKSPACE);
    app.wait_until("the saved file", |a| editor_text(a) == "edited\n");
    assert!(!app.state().environment_ui.file_dirty);
}

/// A file that changed on disk is only replaced once the person agrees to lose the edits.
#[test]
fn reloading_a_file_that_changed_on_disk_asks_first() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("notes.md"), "first\n").expect("notes");
    });
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "mine\n");
    fs::write(app.workspace_dir().join("notes.md"), "theirs\n").expect("change");
    app.click_key(FILE_SAVE_KEY);
    app.click_button("Reload");
    app.wait_until("the question", |a| a.role("alertdialog", "Reload from disk?").is_some());
    app.click_button("Cancel");
    app.wait_until("the answer", |a| a.role("alertdialog", "Reload from disk?").is_none());
    assert_eq!(editor_text(&app), "mine\n");
    app.click_button("Reload");
    app.click_button("Reload file");
    app.wait_until("the file on disk", |a| editor_text(a) == "theirs\n");
    assert!(!app.state().environment_ui.file_dirty);
}

/// `panelWidth < 540`: the tree gives way to the editor, and Back returns to the file's row.
#[test]
fn a_narrow_panel_shows_the_tree_or_the_editor() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("a.md"), "a\n").expect("a");
        fs::write(dir.join("b.md"), "b\n").expect("b");
    });
    open(&mut app, "a.md");
    assert!(row(&app, "b.md") && app.h.by_key(FILE_BACK_KEY).is_none(), "both fit side by side");
    app.h.update(|s, _| s.environment_ui.width = 500.0);
    app.wait_until("Back", |a| a.h.by_key(FILE_BACK_KEY).is_some());
    assert!(app.role("region", "Workspace files").is_none());

    app.fill(FILE_EDITOR_KEY, "edited\n");
    app.click_key(FILE_BACK_KEY);
    app.wait_until("the question", |a| a.role("alertdialog", "Discard unsaved edits?").is_some());
    app.click_button("Cancel");
    app.wait_until("the edit", |a| a.role("alertdialog", "Discard unsaved edits?").is_none());
    assert_eq!(editor_text(&app), "edited\n");
    app.click_key(FILE_BACK_KEY);
    app.click_button("Discard edits");
    app.wait_until("the tree", |a| row(a, "b.md"));
    app.wait_until("the row's focus", |a| a.h.focused().as_deref() == Some("file-row-a.md"));
    assert!(app.role("region", "File editor").is_none());
    assert_eq!(fs::read_to_string(app.workspace_dir().join("a.md")).expect("read"), "a\n");
    open(&mut app, "b.md");
    assert_eq!(app.h.focused().as_deref(), Some(FILE_BACK_KEY));
}

/// The line numbers follow the text; wrapped lines have none.
#[test]
fn long_lines_scroll_beside_their_numbers_or_wrap() {
    let long = "word ".repeat(400);
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("long.txt"), format!("{long}\nsecond\n")).expect("long");
    });
    open(&mut app, "long.txt");
    let height = |a: &AppHarness| a.h.by_key(FILE_EDITOR_KEY).expect("editor").info.rect[3];
    let width = |a: &AppHarness| a.h.by_key(FILE_EDITOR_KEY).expect("editor").info.rect[2];
    let pane = app.h.by_key("environment-file-scroll").expect("pane").info.rect;
    assert!(app.h.by_key("environment-file-gutter").is_some());
    assert!(width(&app) > pane[2] * 2.0, "the long line runs on: {} in {}", width(&app), pane[2]);
    let unwrapped = height(&app);
    app.click_button("Wrap long lines");
    assert!(app.has_state("button", "Turn off line wrapping", "checked"));
    assert!(app.h.by_key("environment-file-gutter").is_none());
    assert!(width(&app) <= pane[2] && height(&app) >= unwrapped, "the text fits the pane");
    app.click_key(FILE_WRAP_KEY);
    assert!(app.h.by_key("environment-file-gutter").is_some());
}

/// `permission === "none"`.
#[test]
fn a_workspace_without_access_shows_no_files() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        fs::write(dir.join("notes.md"), "first\n").expect("notes");
    });
    assert!(row(&app, "notes.md"));
    let id = aiden_e2e::E2E_WORKSPACE_ID;
    app.h.update(move |s, _| {
        s.set_workspace_permission(id, "none");
        s.sync();
    });
    app.wait_until("no access", |a| a.has_text("File access is off"));
    assert!(!row(&app, "notes.md"));
}
