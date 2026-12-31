//! A page's commands take as long as they take, and the window goes on meanwhile
//! (`workspaces:artifacts:refresh`, `:approve` and `:run` are asynchronous in
//! main/handlers/workspace-artifacts.ts). Files in the workspace hold the commands here.

use std::path::PathBuf;

use aiden_artifacts::store::{WorkspaceArtifactContent, WorkspaceArtifactWriteOptions};
use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_genui_core::aiden_ui::{CompileAumOptions, compile_aum};
use serde_json::json;

use super::on_e2e_thread;

/// A page that lists `pulls` and has a Merge button, under this title.
fn save_page(app: &AppHarness, title: &str) -> String {
    save_page_with(app, title, json!({ "onOpen": true }))
}

fn save_page_with(app: &AppHarness, title: &str, refresh: serde_json::Value) -> String {
    let markup = format!(
        r#"<Visual title="{title}"><Each in={{$pulls}} as="pr"><Text>{{"Pull " + $pr.number}}</Text></Each><Button action={{run("merge")}}>Merge it</Button></Visual>"#
    );
    let compiled = compile_aum(&markup, CompileAumOptions { artifact_actions: true, ..Default::default() });
    let visual = json!({
        "version": 1, "kind": "ui", "id": title, "title": title, "catalogVersion": 1,
        "tree": serde_json::to_value(compiled.tree.expect("the page compiles")).unwrap(),
        "fallbackText": compiled.fallback_text,
    });
    let held = |file: &str| format!("while [ -e {file} ]; do sleep 0.05; done");
    let source = format!("echo $$ >> reads; echo $TERM $PAGER > source-env; {}; cat pulls.json", held("hold-source"));
    let action = format!("echo $$ >> runs; {}; echo Merged it all", held("hold-action"));
    let content = WorkspaceArtifactContent {
        title: title.to_owned(),
        description: None,
        visual: serde_json::from_value(visual).unwrap(),
        markup: Some(markup),
        markup_dropped: false,
        initial_state: None,
        sources: serde_json::from_value(
            json!([{ "name": "pulls", "kind": "shell", "command": source, "parse": "json" }]),
        )
        .unwrap(),
        actions: serde_json::from_value(
            json!([{ "name": "merge", "label": "Merge", "command": action, "params": [] }]),
        )
        .unwrap(),
        refresh: serde_json::from_value(refresh).unwrap(),
    };
    let store = app.state().services.artifacts.store.clone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let saved = store.create(E2E_WORKSPACE_ID, content, WorkspaceArtifactWriteOptions::default());
    runtime.block_on(saved).expect("save the page").id
}

fn file(app: &AppHarness, name: &str) -> PathBuf {
    app.workspace_dir().join(name)
}

fn lines(app: &AppHarness, name: &str) -> Vec<String> {
    std::fs::read_to_string(file(app, name)).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// Two pages, the first of them open and not yet allowed to run its commands.
fn launch() -> (AppHarness, String, String) {
    launch_with(json!({ "onOpen": true }))
}

/// [`launch`], the first page with this `refresh`.
fn launch_with(refresh: serde_json::Value) -> (AppHarness, String, String) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Demo")
            .with_workspace_permission("ask")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_person_env("PATH", "/usr/bin:/bin")
            .with_person_env("PAGER", "less"),
    );
    app.resize((1700.0, 900.0));
    app.finish_lm_studio_onboarding();
    std::fs::write(file(&app, "pulls.json"), r#"[{ "number": 7 }]"#).unwrap();
    let (first, second) = (save_page_with(&app, "Open pulls", refresh), save_page(&app, "Other page"));
    let shown = first.clone();
    app.h.update(|s, tx| {
        use aiden_feature_transcript::artifacts_panel::ArtifactsPanelHost as _;
        s.environment_ui.tools_open = true;
        s.environment_ui.select_tab(EnvironmentTab::Artifacts);
        s.artifacts_reload(tx);
        s.artifacts_select(&shown, tx);
        s.sync();
    });
    app.wait_until("the page", |a| a.button("Merge it").is_some());
    (app, first, second)
}

/// Types a letter into the composer, which must take it at once.
fn the_window_answers(app: &mut AppHarness, letter: &str) {
    let before = app.state().composer.edit.text.clone();
    app.click_key(aiden_feature_composer::COMPOSER_INPUT_KEY);
    app.type_text(letter);
    assert_eq!(app.state().composer.edit.text, format!("{before}{letter}"));
}

fn notice(app: &AppHarness) -> Option<String> {
    app.state().artifacts_ui.notice.clone()
}

fn allow_commands(app: &mut AppHarness) {
    app.click_key("artifacts-review-btn");
    app.click_key("artifacts-approve-allow");
}

#[test]
fn the_window_answers_while_a_page_reads_its_data() {
    on_e2e_thread("artifact-held-refresh", || {
        let (mut app, first, second) = launch();
        let hold = file(&app, "hold-source");
        std::fs::write(&hold, "").unwrap();

        // Allowing the commands reads the page's data at once.
        allow_commands(&mut app);
        app.wait_until("the page to read its data", |a| lines(a, "reads").len() == 1);
        let refresh = format!("artifacts-refresh-{first}");
        assert!(app.has_state("button", "Refresh Open pulls", "disabled"), "no second refresh meanwhile");
        the_window_answers(&mut app, "a");
        assert!(!app.has_text("Pull 7"));
        std::fs::remove_file(&hold).unwrap();
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));
        // `env: agentShellCommandEnvironment` (main/services/workspace-artifacts/main.ts:85)
        assert_eq!(lines(&app, "source-env"), ["dumb cat"]);

        // Read again by hand, and answered once another page is open: nothing on it changes.
        std::fs::write(&hold, "").unwrap();
        std::fs::write(file(&app, "pulls.json"), "no list").unwrap();
        app.click_key(&refresh);
        app.wait_until("the second read", |a| lines(a, "reads").len() == 2);
        app.h.update(|s, tx| {
            use aiden_feature_transcript::artifacts_panel::ArtifactsPanelHost as _;
            s.artifacts_select(&second, tx);
        });
        app.pump();
        std::fs::remove_file(&hold).unwrap();
        app.wait_until("the read to end", |a| !a.state().artifacts_ui.work.refreshing(E2E_WORKSPACE_ID, &first));
        assert_eq!(notice(&app), None);
        assert_eq!(app.state().artifacts_ui.rendered_page.as_ref().map(|(page, _)| page), Some(&second));
    });
}

/// `useArtifactRefresh`'s interval (renderer/components/artifacts-panel.tsx:496-502).
#[test]
fn a_page_that_refreshes_every_minute_reads_its_data_again_while_it_is_shown() {
    on_e2e_thread("artifact-interval", || {
        let (mut app, _, second) = launch_with(json!({ "onOpen": true, "intervalSeconds": 60 }));
        // Until its commands are allowed, nothing runs.
        app.advance_clock(61_000);
        assert_eq!(lines(&app, "reads").len(), 0);
        allow_commands(&mut app);
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));

        std::fs::write(file(&app, "pulls.json"), r#"[{ "number": 8 }]"#).unwrap();
        app.advance_clock(50_000);
        assert_eq!(lines(&app, "reads").len(), 1, "a minute has not passed");
        app.advance_clock(11_000);
        app.wait_until("the numbers of the next minute", |a| a.has_text("Pull 8"));
        assert_eq!(lines(&app, "reads").len(), 2);
        app.advance_clock(61_000);
        app.wait_until("the minute after", |a| lines(a, "reads").len() == 3);

        // Another tab of the panel in front, then another page: neither reads it.
        app.h.update(|s, _| s.environment_ui.select_tab(EnvironmentTab::Files));
        app.advance_clock(61_000);
        app.pump();
        app.h.update(|s, tx| {
            use aiden_feature_transcript::artifacts_panel::ArtifactsPanelHost as _;
            s.environment_ui.select_tab(EnvironmentTab::Artifacts);
            s.artifacts_select(&second, tx);
        });
        app.advance_clock(61_000);
        app.pump();
        app.wait_until("nothing under way", |a| {
            a.state().artifacts_ui.work.action().is_none() && a.button("Merge it").is_some()
        });
        assert_eq!(lines(&app, "reads").len(), 3);
    });
}

/// `justApproved` reads whatever `onOpen` says (renderer/components/artifacts-panel.tsx:483).
#[test]
fn allowing_the_commands_of_a_page_that_does_not_refresh_on_open_reads_them_at_once() {
    on_e2e_thread("artifact-approved", || {
        let (mut app, _, _) = launch_with(json!({ "onOpen": false }));
        allow_commands(&mut app);
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));
        assert_eq!(lines(&app, "reads").len(), 1);
    });
}

#[test]
fn the_window_answers_while_a_page_button_runs() {
    on_e2e_thread("artifact-held-action", || {
        let (mut app, _, second) = launch();
        allow_commands(&mut app);
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));
        let hold = file(&app, "hold-action");
        std::fs::write(&hold, "").unwrap();
        let press = |app: &mut AppHarness| app.click_button("Merge it");

        press(&mut app);
        app.click_key("artifacts-action-run");
        app.wait_until("the command", |a| lines(a, "runs").len() == 1);
        let said = |app: &AppHarness, words: &str| app.state().live_toasts().iter().any(|toast| toast == words);
        assert!(said(&app, "Merge\u{2026}"));
        the_window_answers(&mut app, "a");
        press(&mut app);
        assert!(said(&app, "Another button on this page is still running."));
        assert!(app.h.by_key("artifacts-action-run").is_none(), "the second press asks nothing");
        std::fs::write(file(&app, "pulls.json"), r#"[{ "number": 8 }]"#).unwrap();
        std::fs::remove_file(&hold).unwrap();
        app.wait_until("what the command said", |a| said(a, "Merge") && a.has_text("Merged it all"));
        assert!(!said(&app, "Merge\u{2026}"));
        app.wait_until("the page's new data", |a| a.has_text("Pull 8"));
        assert_eq!(lines(&app, "runs").len(), 1);

        // Its answer shows on a page opened meanwhile too.
        app.wait_for_toasts_to_clear();
        std::fs::write(&hold, "").unwrap();
        press(&mut app);
        app.click_key("artifacts-action-run");
        app.wait_until("the command again", |a| lines(a, "runs").len() == 2);
        app.h.update(|s, tx| {
            use aiden_feature_transcript::artifacts_panel::ArtifactsPanelHost as _;
            s.artifacts_select(&second, tx);
        });
        std::fs::remove_file(&hold).unwrap();
        app.wait_until("the command to end", |a| a.state().artifacts_ui.work.action().is_none());
        app.wait_until("what the command said", |a| said(a, "Merge"));
    });
}

/// In main the window's document owns the command, so it ends with the window.
#[test]
fn quitting_stops_a_page_button_that_still_runs() {
    on_e2e_thread("artifact-action-quit", || {
        let (mut app, _, _) = launch();
        allow_commands(&mut app);
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));
        std::fs::write(file(&app, "hold-action"), "").unwrap();
        app.click_button("Merge it");
        app.click_key("artifacts-action-run");
        app.wait_until("the command", |a| lines(a, "runs").len() == 1);
        let shell = lines(&app, "runs")[0].clone();
        drop(app);
        assert!(!alive(&shell), "the command outlived Aiden");
    });
}

/// What a person changed on a page is on disk soon after, and at the latest when Aiden quits.
#[test]
fn what_was_changed_on_a_page_survives_a_restart() {
    on_e2e_thread("artifact-state-quit", || {
        let (mut app, first, _) = launch();
        let change = |app: &mut AppHarness, tab: &str| {
            let (page, state) = (first.clone(), [("tab".to_owned(), json!(tab))].into());
            app.h.update(|s, _| {
                s.transcript_ui.visual_states.insert(page, state);
            });
        };
        let kept = |app: &AppHarness| {
            let pages = app.state().services.artifacts.list_sync(E2E_WORKSPACE_ID).expect("the pages");
            let page = pages.into_iter().find(|page| page.artifact.id == first).expect("the page");
            page.artifact
                .visual
                .state
                .and_then(|state| state.get("tab").and_then(|tab| tab.as_str().map(str::to_owned)))
        };
        change(&mut app, "one");
        app.pump();
        app.advance_clock(500);
        app.wait_until("the saved state", |a| kept(a).as_deref() == Some("one"));
        change(&mut app, "two");
        let app = app.relaunch();
        assert_eq!(kept(&app).as_deref(), Some("two"));
    });
}

fn alive(shell: &str) -> bool {
    std::process::Command::new("ps").args(["-p", shell]).output().unwrap().status.success()
}

fn turn_access_off(app: &AppHarness) {
    let off: aiden_json::Value = aiden_json::json!({ "permission": "none" });
    app.state()
        .workspace_changes
        .service
        .update(E2E_WORKSPACE_ID, &off, Default::default())
        .expect("the access is saved");
}

/// `cancelAndSettle` (workspace-application-service.ts:467): the command has ended before the new
/// access is saved.
#[test]
fn turning_access_off_stops_a_page_button_that_still_runs() {
    on_e2e_thread("artifact-action-access", || {
        let (mut app, _, _) = launch();
        allow_commands(&mut app);
        app.wait_until("the page's data", |a| a.has_text("Pull 7"));
        std::fs::write(file(&app, "hold-action"), "").unwrap();
        app.click_button("Merge it");
        app.click_key("artifacts-action-run");
        app.wait_until("the command", |a| lines(a, "runs").len() == 1);
        turn_access_off(&app);
        assert!(!alive(&lines(&app, "runs")[0]), "the command went on in a workspace that is off");
        app.wait_until("the button to end", |a| a.state().artifacts_ui.work.action().is_none());
        assert!(app.state().live_toasts().contains(&"Cancelled.".to_owned()));
    });
}

#[test]
fn removing_the_workspace_stops_a_page_that_still_reads_its_data() {
    on_e2e_thread("artifact-refresh-removal", || {
        let (mut app, first, _) = launch();
        std::fs::write(file(&app, "hold-source"), "").unwrap();
        allow_commands(&mut app);
        app.wait_until("the page to read its data", |a| lines(a, "reads").len() == 1);
        let shell = lines(&app, "reads")[0].clone();
        app.state()
            .workspace_changes
            .service
            .remove(E2E_WORKSPACE_ID, Default::default())
            .expect("the workspace is removed");
        assert!(!alive(&shell), "the command went on in a workspace that is gone");
        app.wait_until("the read to end", |a| !a.state().artifacts_ui.work.refreshing(E2E_WORKSPACE_ID, &first));
    });
}
