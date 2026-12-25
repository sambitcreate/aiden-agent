//! port-of: renderer/components/files-panel.test.tsx
//!
//! The running app over a real folder: what the panel's index knows is what it last read, so a
//! file made since then shows whether a link read the folder again.

use std::fs;

use aiden_desktop::environment_ui::files::session::{count_text_lines, format_line_numbers};
use aiden_desktop::environment_ui::{EnvironmentTab, FILE_EDITOR_KEY};
use aiden_e2e::{AppHarness, Options};

fn open_files(app: &mut AppHarness) {
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Files, tx));
    app.wait_until("the listing", |a| {
        a.role("tabpanel", "Files").is_some() && a.state().file_index().is_some_and(|index| !index.loading)
    });
    app.pump();
}

fn launch(seed: impl FnOnce(&std::path::Path)) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("prompt-lab"));
    app.finish_lm_studio_onboarding();
    let root = app.workspace_dir().to_path_buf();
    seed(&root);
    open_files(&mut app);
    app
}

fn listed(app: &AppHarness, path: &str) -> bool {
    app.h.by_key(&format!("file-row-{path}")).is_some()
}

/// ts: a link to a folder newer than the loaded index expands it once the refreshed index lists it
#[test]
fn a_link_to_a_newer_folder_expands_it() {
    let mut app = launch(|root| fs::write(root.join("README.md"), "# Lab").expect("seed"));
    assert!(listed(&app, "README.md"));
    let root = app.workspace_dir().to_path_buf();
    fs::create_dir(root.join("new-folder")).expect("folder");
    fs::write(root.join("new-folder/a.css"), "a {}").expect("file");
    assert!(!listed(&app, "new-folder"), "the index is older than the folder");

    app.h.update(|s, tx| s.reveal_workspace_path("new-folder", tx));
    app.wait_until("the refreshed index", |a| listed(a, "new-folder/a.css"));
    let folder = app.h.by_key("file-row-new-folder").expect("the folder's row");
    assert_eq!(folder.info.expanded, Some(true));
    assert!(listed(&app, "new-folder/a.css"));
    assert_eq!(app.state().environment_ui.open_file, None, "a folder is never read as a file");
    assert_eq!(app.state().environment_ui.file_load_error, None);
}

/// ts: a link to a file the index lists opens it in the editor without another refresh
#[test]
fn a_link_to_a_listed_file_opens_it_at_once() {
    let mut app = launch(|root| {
        fs::create_dir(root.join("thermostat")).expect("folder");
        fs::write(root.join("thermostat/style.css"), "h1 { color: tomato; }").expect("file");
    });
    assert!(listed(&app, "thermostat"));
    fs::write(app.workspace_dir().join("later.txt"), "later").expect("file");

    app.h.update(|s, tx| s.reveal_workspace_path("thermostat/style.css", tx));
    app.pump();
    let editor = app.role("textbox", "Edit thermostat/style.css").expect("the editor");
    assert_eq!(editor.key(), FILE_EDITOR_KEY);
    assert_eq!(app.state().environment_ui.file_editor.text, "h1 { color: tomato; }");
    assert!(!listed(&app, "later.txt"), "the folder was not read again");
}

/// main f50cd3847e: “countTextLines and formatLineNumbers avoid redundant work across same-line edits”.
#[test]
fn line_numbers_are_one_more_than_the_line_breaks() {
    assert_eq!(count_text_lines(""), 1);
    assert_eq!(count_text_lines("single line"), 1);
    assert_eq!(count_text_lines("a\nb\nc"), 3);
    assert_eq!(count_text_lines("a\nb\n"), 3);
    assert_eq!(format_line_numbers(3), "1\n2\n3");
    assert_eq!(format_line_numbers(0), "1");
}

/// main f50cd3847e: “reopening the Files tab reuses the React Query file index without an extra IPC read”.
#[test]
fn reopening_the_files_tab_reuses_the_index() {
    let mut app = launch(|root| fs::write(root.join("README.md"), "# Lab").expect("seed"));
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Context, tx));
    app.pump();
    fs::write(app.workspace_dir().join("later.txt"), "later").expect("file");
    open_files(&mut app);
    assert!(listed(&app, "README.md") && !listed(&app, "later.txt"), "the folder was not read again");

    // `staleTime`: half a minute later it is.
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Context, tx));
    app.advance_clock(31_000);
    open_files(&mut app);
    app.wait_until("the newer file", |a| listed(a, "later.txt"));
}

/// main f50cd3847e: “virtualized file tree renders only visible slice for 4,000 entries and scrolls revealed off-screen folders into view”.
#[test]
fn a_big_tree_builds_only_the_rows_on_screen_and_reveals_the_rest() {
    let mut app = launch(|root| {
        for index in 0..4_000 {
            fs::create_dir(root.join(format!("part-{index:04}"))).expect("folder");
        }
    });
    let rows = |a: &AppHarness| {
        let tree = a.role("region", "Workspace files").expect("tree");
        a.within(&tree.info.path, "button").iter().filter(|b| b.name().is_some_and(|n| n.starts_with("part-"))).count()
    };
    assert!((1..100).contains(&rows(&app)), "{} rows", rows(&app));
    assert!(!listed(&app, "part-3500"));

    app.h.update(|s, tx| s.reveal_workspace_path("part-3500", tx));
    app.wait_until("the folder far down", |a| listed(a, "part-3500"));
    assert_eq!(app.h.by_key("file-row-part-3500").expect("row").info.expanded, Some(true));
    app.wait_until("its focus", |a| a.h.focused().as_deref() == Some("file-row-part-3500"));
    assert!((1..100).contains(&rows(&app)), "{} rows", rows(&app));
}

/// main f50cd3847e: “typing in the file editor updates draft state without rebuilding or clearing file search results”.
#[test]
fn typing_in_the_editor_does_not_walk_the_index_again() {
    let mut app = launch(|root| {
        fs::write(root.join("a.ts"), "const x = 1;\n").expect("a");
        fs::write(root.join("b.ts"), "").expect("b");
    });
    app.h.update(|s, tx| s.open_workspace_file("a.ts", tx));
    app.pump();
    let before = app.state().environment_ui.files.rows.clone();
    app.fill(FILE_EDITOR_KEY, "const x = 42;\n");
    app.wait_until("Edited", |a| a.has_text("Edited"));
    assert!(std::sync::Arc::ptr_eq(&app.state().environment_ui.files.rows.shown, &before.shown));
    assert!(listed(&app, "a.ts") && listed(&app, "b.ts"));
}
