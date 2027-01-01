//! End-to-end desktop tests for v0.4 Workspace Artifacts (`EnvironmentTab::Artifacts`,
//! `workspace_artifact` tool, Keep in Artifacts) and Composer Context Breakdown popover
//! via [`aiden_e2e::AppHarness`].

use std::path::Path;

use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

mod agent_calls;
mod held_commands;

const MARKUP: &str = r#"<Visual title="Release metrics">
  <Stat label="Open PRs" value={4} />
  <Text>Ready for release.</Text>
</Visual>"#;

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

#[test]
fn artifacts_panel_opens_in_environment_panel_and_persists_keep_in_artifacts() {
    let run = std::thread::Builder::new()
        .name("workspace-artifacts-e2e".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_artifacts_panel_e2e)
        .expect("spawn e2e thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

fn run_artifacts_panel_e2e() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Demo").with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    keep_release_metrics(&mut app);

    app.wait_for_toasts_to_clear();
    app.advance_clock(600);
    app.pump();
    snap(&mut app, "artifacts-panel-light.png");
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = aiden_theme::AppearanceMode::Dark;
        drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
    });
    app.advance_clock(600);
    app.pump();
    snap(&mut app, "artifacts-panel-dark.png");

    // Verify the saved page lives on disk in WorkspaceArtifactStore for the active workspace.
    let ws_id = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    let listed = app.state().services.artifacts.list_sync(&ws_id).expect("list workspace artifacts");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].artifact.visual.title, "Release metrics");
}

/// Runs a `render_ui` turn and keeps its settled visual in Artifacts through the caption menu, which
/// opens Environment → Artifacts on the saved page.
fn keep_release_metrics(app: &mut AppHarness) {
    // Run a turn that produces a native `render_ui` visual so the transcript settles with a real visual.
    let prompt = "Show release metrics.";
    let mut ui_args = Object::new();
    ui_args.insert("title", json!("Release metrics"));
    ui_args.insert("markup", json!(MARKUP));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "render_ui".to_owned(), arguments: ui_args }],
            final_text: "Here are the release metrics.".to_owned(),
        })
        .expect("enqueue render_ui scenario");
    app.send(prompt);
    app.wait_for_reply("Here are the release metrics.");
    assert_eq!(scenario.state().error, None);
    app.wait_until("settled visual in transcript", |a| {
        !a.state().composer_snap.is_generating && a.has_text("Release metrics") && a.has_text("Ready for release.")
    });

    // Save the settled visual into Workspace Artifacts through the real caption Actions menu.
    app.click_button("Actions for Release metrics");
    app.pump();
    app.wait_until("Keep in Artifacts menu item", |a| a.role("menuitem", "Keep in Artifacts").is_some());
    app.click_role("menuitem", "Keep in Artifacts");
    app.pump();
    app.wait_until("Artifacts tab auto-opens and displays saved page", |a| {
        a.state().environment_ui.tools_open
            && a.state().environment_ui.active_tab == EnvironmentTab::Artifacts
            && a.role("tabpanel", "Artifacts").is_some()
            && a.has_text("Release metrics")
            && a.has_text("Ready for release.")
    });
}

fn on_e2e_thread(name: &str, run: fn()) {
    let run = std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(run)
        .expect("spawn e2e thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn export_page_and_import_page_go_through_the_native_file_dialogs() {
    on_e2e_thread("artifacts-import-export-e2e", run_import_export_e2e);
}

fn run_import_export_e2e() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Demo").with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    keep_release_metrics(&mut app);
    app.wait_for_toasts_to_clear();
    let ws_id = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    let kept = app.state().services.artifacts.list_sync(&ws_id).expect("list")[0].artifact.id.clone();
    let actions = format!("artifacts-actions-{kept}");
    let folder = tempfile::tempdir().expect("export folder");
    let exported = folder.path().join("release-metrics.aiden-page.json");

    // Export page…: the save dialog ("Export page", an Aiden page .json) writes the page file.
    app.click_key(&actions);
    app.advance_clock(600);
    snap(&mut app, "artifacts-actions-menu-light.png");
    app.click_key("artifacts-menu-export");
    app.wait_until("the Export page save dialog", |a| a.h.rt.file_dialog().is_some());
    {
        let (kind, options) = app.h.rt.file_dialog().expect("save dialog");
        assert_eq!(kind, rune::FileDialogKind::Save);
        assert_eq!(options.title, "Export page");
        assert!(options.file_name.as_deref().is_some_and(|name| name.ends_with(".json")), "{options:?}");
        assert_eq!(options.filters, vec![("Aiden page".to_owned(), vec!["json".to_owned()])]);
    }
    app.answer_file_dialog(Some(exported.clone()));
    app.wait_until("Exported toast", |a| a.has_text("Exported \u{201c}Release metrics\u{201d}"));
    let text = std::fs::read_to_string(&exported).expect("the page file was written");
    let page: serde_json::Value = serde_json::from_str(&text).expect("the page file is JSON");
    assert_eq!(page["title"], "Release metrics", "{text}");
    assert!(text.ends_with('\n'));
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&exported).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the page file is private to this user");
    }
    app.wait_for_toasts_to_clear();

    // Import page… with the dialog cancelled opens no preview and adds nothing.
    app.click_key(&actions);
    app.click_key("artifacts-menu-import");
    app.answer_file_dialog(None);
    assert!(app.role("dialog", "Import \u{201c}Release metrics\u{201d}?").is_none());
    assert_eq!(app.state().services.artifacts.list_sync(&ws_id).unwrap().len(), 1);

    // Import page… reads the chosen file and previews it; Import adds it unapproved and shows it.
    app.click_key(&actions);
    app.click_key("artifacts-menu-import");
    app.wait_until("the Import page open dialog", |a| a.h.rt.file_dialog().is_some());
    {
        let (kind, options) = app.h.rt.file_dialog().expect("open dialog");
        assert_eq!(kind, rune::FileDialogKind::Open);
        assert_eq!(options.title, "Import page");
    }
    app.answer_file_dialog(Some(exported.clone()));
    app.wait_until("the import preview", |a| a.role("dialog", "Import \u{201c}Release metrics\u{201d}?").is_some());
    assert!(app.has_text("Adds this page to Demo."));
    app.advance_clock(600);
    snap(&mut app, "artifacts-import-preview-light.png");
    app.click_key("artifacts-import-confirm");
    app.wait_until("the imported page", |a| a.state().services.artifacts.list_sync(&ws_id).unwrap().len() == 2);
    let listed = app.state().services.artifacts.list_sync(&ws_id).unwrap();
    let imported = listed.iter().find(|view| view.artifact.id != kept).expect("the imported page");
    assert_ne!(imported.artifact.visual.title, "Release metrics", "an imported copy gets a unique title");
    assert_eq!(imported.artifact.approved_digest, None, "importing approves nothing");
    let toast = format!("Imported \u{201c}{}\u{201d}", imported.artifact.visual.title);
    app.wait_until("Imported toast and the page shown", |a| {
        a.has_text(&toast)
            && a.state().artifacts_tab.selected_artifact_id.as_deref() == Some(imported.artifact.id.as_str())
    });
}

#[test]
fn removing_a_workspace_drops_its_artifacts() {
    on_e2e_thread("artifacts-workspace-removal-e2e", run_workspace_removal_e2e);
}

fn run_workspace_removal_e2e() {
    use aiden_remote_host::workspaces::WorkspaceApplicationPort as _;

    let mut app = AppHarness::launch(Options::default().with_workspace("Demo").with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    keep_release_metrics(&mut app);
    let ws_id = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    let user_data = app.state().paths.user_data.clone();
    let on_disk = || {
        let store = aiden_artifacts::store::WorkspaceArtifactStore::new(
            aiden_artifacts::store::WorkspaceArtifactStoreOptions::new(user_data.join("workspace-artifacts")),
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(store.list(&ws_id))
            .unwrap()
    };
    assert_eq!(on_disk().len(), 1);

    // The app's workspace application (`remove(id, { assertCurrent })`) drops the record, then its pages.
    let application = aiden_desktop::remote_workspaces::DesktopWorkspaceApplication::new(
        app.state().services.stores.clone(),
        app.state().env.ids.clone(),
        app.state().env.clock.clone(),
        app.state().paths.home.clone(),
        user_data.clone(),
    );
    application.remove(&ws_id, &|_| Ok(())).expect("remove the workspace");
    assert!(app.state().services.stores.get_workspace(&ws_id).unwrap().is_none(), "the record is gone");
    assert!(on_disk().is_empty(), "the workspace's artifacts are gone");
}

/// `EnvironmentArtifactsProvider` (renderer/components/environment-panel.tsx:470 at v0.75.0): every
/// workspace offers Artifacts, a closed tab reads no list, an empty workspace keeps the tab a person
/// opens there, and coming back to it later closes the tab.
#[test]
fn the_artifacts_tab_follows_the_workspace() {
    on_e2e_thread("artifacts-tab-workspaces-e2e", run_artifacts_tab_e2e);
}

fn run_artifacts_tab_e2e() {
    use aiden_shell_core::route::Route;

    let options = Options::default().with_workspace("Demo").with_workspace("Second").with_env("AIDEN_ANALYTICS", "0");
    let mut app = AppHarness::launch(options);
    app.resize((1600.0, 900.0));
    app.finish_lm_studio_onboarding();
    let in_strip = |a: &AppHarness| a.state().environment_ui.open_tabs.contains(&EnvironmentTab::Artifacts);
    let shows_page = |a: &AppHarness| {
        a.role("tabpanel", "Artifacts").is_some_and(|panel| {
            a.within(&panel.info.path, "button").iter().any(|b| b.name() == Some("Actions for Release metrics"))
        })
    };

    keep_release_metrics(&mut app);
    let demo = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    let demo_chat = app.state().open_chat_id().expect("the sent chat").to_owned();
    app.wait_until("the kept page", shows_page);

    // A chat in the other workspace has its own tabs: no Artifacts tab, and nothing read for one.
    let second = app.state().workspaces.iter().find(|w| w.name == "Second").expect("workspace").id.clone();
    let target = second.clone();
    app.h.update(move |s, _| s.new_chat(Some(&target)));
    app.send("Hello there.");
    app.wait_for_reply("Deterministic E2E response received");
    app.wait_until("the turn to end", |a| !a.state().composer_snap.is_generating);
    let second_chat = app.state().open_chat_id().expect("the sent chat").to_owned();
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(second.as_str()));
    assert!(!in_strip(&app));
    assert!(!app.state().artifacts_tab.artifacts.loaded, "a closed tab reads no list");

    // The launcher offers Artifacts all the same, and the tab stays on the empty workspace.
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::NewTab, tx));
    app.click_key("env-launch-artifacts");
    app.wait_until("the empty state", |a| a.has_text("No artifacts yet") && a.button("Import page\u{2026}").is_some());
    app.advance_clock(600);
    app.h.update(|s, _| s.sync());
    app.pump();
    assert!(in_strip(&app) && app.has_text("No artifacts yet"), "it stays to show how to start a page");
    app.wait_for_toasts_to_clear();
    snap(&mut app, "artifacts-empty-workspace.png");

    // Each chat still has its own tab when it is opened again; on the empty workspace it closes.
    app.h.update(move |s, _| s.navigate(Route::Chat { chat_id: demo_chat }));
    app.wait_until("the first workspace's page", |a| {
        a.state().composer_snap.active_workspace_id.as_deref() == Some(demo.as_str()) && shows_page(a)
    });
    // Git work in the panel does not keep it.
    app.h.update(move |s, _| {
        s.navigate(Route::Chat { chat_id: second_chat });
        s.environment_ui.git_busy = true;
    });
    app.wait_until("the tab to close on the workspace without pages", |a| {
        a.state().composer_snap.active_workspace_id.as_deref() == Some(second.as_str()) && !in_strip(a)
    });
    app.h.update(|s, _| s.environment_ui.git_busy = false);
    app.pump();
    assert!(app.role("tabpanel", "Artifacts").is_none());
    assert_ne!(app.state().environment_ui.active_tab, EnvironmentTab::Artifacts);
}

/// A turn's tools hold the artifacts service too, and a turn runs on an async worker.
#[test]
fn a_turn_may_be_the_last_to_let_go_of_the_artifacts() {
    let app = AppHarness::launch(Options::default().with_workspace("Demo"));
    let artifacts = std::sync::Arc::clone(&app.state().services.artifacts);
    artifacts.list_sync("none").ok();
    drop(app);
    let last = std::sync::Arc::into_inner(artifacts).expect("the closed app holds none");
    tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async move { drop(last) });
}

#[test]
fn composer_context_breakdown_popover_opens_and_displays_categories() {
    let run = std::thread::Builder::new()
        .name("context-breakdown-e2e".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_context_breakdown_e2e)
        .expect("spawn e2e thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

fn run_context_breakdown_e2e() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Demo").with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    app.send("Show context breakdown.");
    app.wait_for_reply("Deterministic E2E response received");
    app.h.update(|s, _| {
        s.appearance.show_composer_context_usage = true;
        s.sync();
    });
    app.pump();
    app.wait_until("context meter visible", |a| a.starting_with("button", "Context usage,").is_some());

    // Open the composer Context usage popover and verify its projection terms.
    app.click_starting("button", "Context usage,");
    app.pump();
    app.wait_until("context usage popover shows projection terms", |a| {
        a.role("dialog", "Context usage").is_some() && a.has_text("conversation") && a.has_text("system + tools")
    });
    // Close the popover before opening the full Context breakdown panel in Environment.
    app.press("Escape");
    app.pump();

    // Open Environment → Context tab where `ContextBreakdown` renders the category breakdown & tile grid.
    app.click_button("Show Environment");
    app.pump();
    app.click_button("Context");
    app.pump();
    app.wait_until("Context tab shows ContextBreakdown", |a| {
        a.state().environment_ui.tools_open
            && a.state().environment_ui.active_tab == EnvironmentTab::Context
            && a.has_text("Free space")
    });
    app.wait_for_toasts_to_clear();
    app.advance_clock(600);
    app.pump();
    snap(&mut app, "context-breakdown-light.png");
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = aiden_theme::AppearanceMode::Dark;
        drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
    });
    app.advance_clock(600);
    app.pump();
    snap(&mut app, "context-breakdown-dark.png");
}
