//! port-of: renderer/components/files-panel.test.tsx
//!
//! The running app over a real folder: what the panel's index knows is what it last read, so a
//! file made since then shows whether a link read the folder again.

use std::fs;

use aiden_desktop::environment_ui::{EnvironmentTab, FILE_EDITOR_KEY};
use aiden_e2e::{AppHarness, Options};

fn open_files(app: &mut AppHarness) {
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Files, tx));
    app.wait_until("the Files panel", |a| a.role("tabpanel", "Files").is_some());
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
    app.pump();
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
