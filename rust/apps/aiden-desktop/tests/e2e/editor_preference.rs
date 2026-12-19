//! port-of: renderer/lib/editor-preference.test.ts

use std::path::PathBuf;

use aiden_desktop::core::external_editors::{
    EditorLaunch, PREFERRED_EDITOR_STORAGE_KEY, ResolvedExternalEditor, resolve_preferred_editor_id,
};
use aiden_e2e::{AppHarness, Options};

fn editor(id: &str) -> ResolvedExternalEditor {
    ResolvedExternalEditor {
        id: id.to_owned(),
        label: id.to_owned(),
        app_path: PathBuf::from(format!("/Applications/{id}.app")),
        launch: EditorLaunch::Bundle { bundle_id: format!("test.{id}") },
    }
}

/// ts: uses the stored editor when it is still installed
#[test]
fn uses_the_stored_editor_when_it_is_still_installed() {
    let editors = [editor("cursor"), editor("finder")];
    assert_eq!(resolve_preferred_editor_id(&editors, Some("finder")).as_deref(), Some("finder"));
}

/// ts: falls back to the first installed editor when the preference disappeared
#[test]
fn falls_back_to_the_first_installed_editor_when_the_preference_disappeared() {
    let editors = [editor("vscode"), editor("finder")];
    assert_eq!(resolve_preferred_editor_id(&editors, Some("cursor")).as_deref(), Some("vscode"));
    assert_eq!(resolve_preferred_editor_id(&[editor("finder")], Some("cursor")).as_deref(), Some("finder"));
    assert_eq!(resolve_preferred_editor_id(&[], Some("cursor")), None);
}

/// ts: reads and writes the global preference key
#[test]
fn reads_and_writes_the_global_preference_key() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    app.set_external_editors(vec![editor("cursor"), editor("zed")]);
    let workspace_id = app.state().workspaces.iter().find(|w| !w.no_workspace).expect("workspace").id.clone();
    app.with_app(|s| s.open_workspace_in_editor("zed", &workspace_id)).expect("open in Zed");
    let saved = aiden_desktop::ui_state::load(app.state());
    assert_eq!(saved.get(PREFERRED_EDITOR_STORAGE_KEY).and_then(aiden_json::Value::as_str), Some("zed"));

    let mut app = app.relaunch();
    app.set_external_editors(vec![editor("cursor"), editor("zed")]);
    assert!(app.button("Open workspace in zed").is_some(), "the next launch reads it back");
}
